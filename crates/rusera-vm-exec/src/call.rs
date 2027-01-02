//! 调用栈：顶层入口、CALL 压栈、RETURN 弹栈与返回值回写。
#![forbid(unsafe_code)]

use rusera_vm_ports::BudgetClass;
use rusera_vm_types::{ErbError, ErbInt, ErbStr, ExecErrorKind, Value};

use crate::error::CallError;
use crate::source::{
    FlatStmtSource, FnId, FuncMeta, NamedVar, NamedVarLookup, ParamDefault, ParamSlot, ParamTarget,
    VarRef, NO_DST, VAR_GLOBAL_INT, VAR_GLOBAL_STR, VAR_LOCAL_INT, VAR_LOCAL_STR,
    VAR_STORE_INT, VAR_STORE_STR,
};
use crate::vm::{Awaiting, Frame, KernelExec, Phase, RefAlias, RefTarget, StepOutcome, YieldKind, MAX_CALL_DEPTH};

/// A1：`Site::CallTyped` 的一个实参位求值结果。`Omitted` 表示该位被省略
/// （`absent`/kept `present == false`），由 `push_callee_typed` 用显式默认或隐式缺省填充。
#[derive(Debug)]
pub(crate) enum ArgBinding {
    Value(Value),
    Omitted,
    /// W9-REF：REF 形参位传入的是变量名（字符串池 id），绑定时刻解析成左值别名。
    RefArg(u32),
    /// 表达式内调用（惰性求值位 `EXPR_FUNC_CALL`）的 REF 实参：名字来自表达式元数据，
    /// 不在镜像串池中，直接携带文本供 `resolve_ref_param` 解析左值别名。
    RefArgName(String),
}

/// 形参绑定预计算结果：类型转换、默认值补齐、REF 目标解析与界检全部在
/// 「释放旧帧/申请新帧预算」之前完成；实际写槽只做无界检的落位。这样尾调换帧
/// 不会出现半新半旧，也不会在绑定失败时泄漏已扣但未压帧的 Variables 预算。
pub(crate) enum BoundParam {
    LocalInt(u32, i64),
    LocalStr(u32, ErbStr),
    ArgInt(u32, i64),
    ArgStr(u32, ErbStr),
    GlobalInt(u32, i64),
    GlobalStr(u32, ErbStr),
    SysInt(u32, i64),
    SysStr(u32, ErbStr),
    Ref(RefAlias),
}

/// 被调函数的标量形状快照：帧布局/参数绑定只需要这几个数，不再每调用一次就深克隆
/// 整份 `FuncMeta`（连同 name String 与 defaults Vec）。
#[derive(Clone, Copy)]
pub(crate) struct CalleeShape {
    entry: u32,
    local_int: u32,
    local_str: u32,
    arg_int: u32,
    arg_str: u32,
}

/// 新帧在扁平 arena 中的起点/容量与已记 Variables 字节；由
/// [`KernelExec::alloc_callee_arenas`] 一次算好，压帧与 `fail()` 回收共用同一份账。
#[derive(Clone, Copy)]
struct ChargedArena {
    base_int: u32,
    base_str: u32,
    base_float: u32,
    arg_int_base: u32,
    arg_str_base: u32,
    local_float: u32,
    charged: u64,
}

impl<S: FlatStmtSource> KernelExec<S> {
    /// 三个顶层调用入口共用的重入闸：毒性错误保持优先；正在输入等待与正在运行用不同
    /// 错误形态告知调用方（输入等待必须走 resume_with/resume_timeout）。
    fn check_call_entry(&self) -> Result<(), CallError> {
        if self.poisoned {
            return Err(CallError::Erb(self.poison_error()));
        }
        if self.phase == Phase::Running {
            if self.awaiting == Some(Awaiting::Input) {
                return Err(CallError::Erb(self.exec_error(
                    ExecErrorKind::InvalidOperand,
                    "call entry while awaiting input; use resume_with or resume_timeout",
                )));
            }
            return Err(CallError::InCall);
        }
        Ok(())
    }

    /// 三个顶层具名入口共用的启动序列：重入闸 → 解析函数名 → 复位调用态 → 压帧并置
    /// `Running`。错误顺序与旧三份展开一致；`call_function`/`call_with_args` 随后 `step`，
    /// `begin_call` 只返回已压好的状态。
    fn enter_named_call(
        &mut self,
        name: &str,
        args: Vec<Value>,
        now_ms: u64,
    ) -> Result<(), CallError> {
        self.check_call_entry()?;
        let Some(fid) = self.image().resolve_function(name) else {
            return Err(CallError::NoSuchFunction(name.to_string()));
        };
        self.reset_call_state();
        self.now_ms = now_ms;
        self.push_callee(fid, args, NO_DST)?;
        self.phase = Phase::Running;
        Ok(())
    }

    /// 顶层调用（冻结签名，§4.3）：不处于运行中时按名发起一次用户函数调用并执行至多
    /// `max_instructions` 条语句。`max_instructions == 0` 立即返回 `BudgetExhausted{executed:0}`。
    pub fn call_function(
        &mut self,
        name: &str,
        max_instructions: u64,
        now_ms: u64,
    ) -> Result<StepOutcome, CallError> {
        self.enter_named_call(name, Vec::new(), now_ms)?;
        self.step(max_instructions, now_ms)
    }

    /// 带实参的顶层调用（M0 扩展面，供调试/测试；不改变冻结签名）。
    pub fn call_with_args(
        &mut self,
        name: &str,
        args: &[Value],
        max_instructions: u64,
        now_ms: u64,
    ) -> Result<StepOutcome, CallError> {
        self.enter_named_call(name, args.to_vec(), now_ms)?;
        self.step(max_instructions, now_ms)
    }

    /// 开始调用但不步进（"开始调用"面）：压好顶层帧并置 `Running`，随后用 `step` 执行。
    pub fn begin_call(&mut self, name: &str, args: &[Value], now_ms: u64) -> Result<(), CallError> {
        self.enter_named_call(name, args.to_vec(), now_ms)
    }

    /// 调用目标的第一道校验：函数 id 在册 + w7-lazy 进入函数体前完成降级并发布语句窗口。
    /// `push_callee` 与 `push_callee_typed` 共用，错误码/文案与原两份展开一致。
    fn ensure_callee_prepared(&mut self, fn_id: FnId) -> Result<(), CallError> {
        if fn_id >= self.image().function_count() {
            let e = self.exec_error(ExecErrorKind::UnknownFunction, "callee function id out of range");
            return self.fail(e);
        }
        // w7-lazy：进入函数体前确保该函数已降级并发布语句窗口（默认实现为 no-op）。
        if let Err(pe) = self.image_mut().prepare_function(fn_id) {
            let msg = format!(
                "lazy lowering failed for function id {fn_id} at erbc pc {}: {}",
                pe.erbc_pc, pe.what
            );
            let e = self.exec_error(ExecErrorKind::InvalidOperand, &msg);
            return self.fail(e);
        }
        Ok(())
    }

    /// 取已校验目标的标量形状快照并确认 `entry` 在语句表内。调用方先在旧帧上下文完成
    /// 深度/REF 预检，再取本快照，以维持原有错误优先级；快照只复制标量，零堆分配。
    fn callee_shape(&mut self, fn_id: FnId) -> Result<CalleeShape, CallError> {
        let f = self.image().func(fn_id);
        let shape = CalleeShape {
            entry: f.entry,
            local_int: f.local_int,
            local_str: f.local_str,
            arg_int: f.arg_int,
            arg_str: f.arg_str,
        };
        if shape.entry >= self.image().stmt_count() {
            let e = self.exec_error(ExecErrorKind::InvalidOperand, "function entry out of range");
            return self.fail(e);
        }
        Ok(shape)
    }

    /// 把已记账的新帧压入调用栈：Frame 布局/初值字段单源，两条压帧通路只差
    /// `ret_dst`/`ret_str`（typed 尾调沿用被替换帧的 ret_dst）。`loop_base`/`ref_base`
    /// 取压帧当下 arena 末尾；绑定失败由 `fail()` 依 `charged_vars` 回收。
    fn push_callee_frame(
        &mut self,
        fn_id: FnId,
        shape: &CalleeShape,
        arena: ChargedArena,
        ret_dst: u32,
        ret_str: bool,
    ) {
        let mut ci_lo = 0u64;
        let mut ci_hi = 0u64;
        let mut cs_lo = 0u64;
        let mut cs_hi = 0u64;
        if !self.image().private_const_locals(fn_id).is_empty() {
            for &(base, len, is_str) in self.image().private_const_locals(fn_id) {
                if base >= 128 || len == 0 {
                    continue;
                }
                let end = base.saturating_add(len).min(128);
                let (lo, hi) = if is_str {
                    (&mut cs_lo, &mut cs_hi)
                } else {
                    (&mut ci_lo, &mut ci_hi)
                };
                for slot in base..end {
                    if slot < 64 {
                        *lo |= 1u64 << slot;
                    } else {
                        *hi |= 1u64 << (slot - 64);
                    }
                }
            }
        }
        self.frames.push(Frame {
            fn_id,
            pc: shape.entry,
            int_base: arena.base_int,
            int_len: shape.local_int,
            str_base: arena.base_str,
            str_len: shape.local_str,
            arg_int_base: arena.arg_int_base,
            arg_int_len: shape.arg_int,
            arg_str_base: arena.arg_str_base,
            arg_str_len: shape.arg_str,
            ret_dst,
            ret_str,
            tail_skip: 0,
            charged_vars: arena.charged,
            loop_base: self.loops.len() as u32,
            ref_base: self.ref_aliases.len() as u32,
            ref_len: 0,
            float_base: arena.base_float,
            float_len: arena.local_float,
            const_int_lo: ci_lo,
            const_int_hi: ci_hi,
            const_str_lo: cs_lo,
            const_str_hi: cs_hi,
        });
    }

    /// 内部 CALL：`callee` 已解析，`args` 为按位置求值好的 Value 序列。
    /// 返回 `StepOutcome` 之外的错误时，调用方（run）负责走 `fail`。
    pub(crate) fn push_callee(
        &mut self,
        fn_id: FnId,
        args: Vec<Value>,
        dst: u32,
    ) -> Result<(), CallError> {
        self.ensure_callee_prepared(fn_id)?;
        if self.frames.len() >= MAX_CALL_DEPTH {
            let e = self.exec_error(ExecErrorKind::StackOverflow, "call stack overflow");
            return self.fail(e);
        }
        // W9-REF：按值传参的通路无法绑定 REF 形参，明确 fail-closed（表达式内调用/顶层调试接口）。
        if self.image().func_params(fn_id).iter().any(|p| p.is_ref) {
            let e = self.exec_error(
                ExecErrorKind::InvalidOperand,
                "REF parameter requires a variable argument; this call path passes values only",
            );
            return self.fail(e);
        }
        let shape = self.callee_shape(fn_id)?;
        let params_len = self.image().func_params(fn_id).len();
        if params_len == 0 {
            // 无位置形参表：按类型分桶直写 arena（旧路径会克隆 FuncMeta 并建两份临时 Vec）。
            let (arg_int, arg_str, int_req, str_req, int_defaults, str_defaults) = {
                let m = self.image().func(fn_id);
                (
                    m.arg_int,
                    m.arg_str,
                    m.int_required,
                    m.str_required,
                    m.int_defaults.clone(),
                    m.str_defaults.clone(),
                )
            };
            let mut have_int = 0u32;
            let mut have_str = 0u32;
            let mut ignored = 0u64;
            for a in &args {
                match a {
                    Value::Int(_) => {
                        if have_int < arg_int {
                            have_int += 1;
                        } else {
                            ignored += 1;
                        }
                    }
                    Value::Str(_) => {
                        if have_str < arg_str {
                            have_str += 1;
                        } else {
                            ignored += 1;
                        }
                    }
                    Value::Real(_) => {
                        let e = self.exec_error(
                            ExecErrorKind::InvalidOperand,
                            "real args unsupported in M0",
                        );
                        return self.fail(e);
                    }
                }
            }
            if have_int < int_req || have_str < str_req {
                let e = self.exec_error(ExecErrorKind::ArgumentCount, "too few arguments");
                return self.fail(e);
            }
            // 字符串缺省值先建好并过预算，全部校验通过后才触碰 arena。
            let mut def_strs: Vec<ErbStr> = Vec::new();
            if have_str < arg_str {
                def_strs.reserve((arg_str - have_str) as usize);
                for i in have_str..arg_str {
                    let sid = if i >= str_req {
                        str_defaults.get((i - str_req) as usize).copied().unwrap_or(0)
                    } else {
                        0
                    };
                    let s = if sid < self.image().string_count() {
                        let units = self.image().string(sid).to_vec();
                        ErbStr::from_units(&units)
                    } else {
                        ErbStr::empty()
                    };
                    if let Err(e) = self.charge_string(&s) {
                        return self.fail(e);
                    }
                    def_strs.push(s);
                }
            }
            self.counters.extra_args_ignored += ignored;
            let arena = self.alloc_callee_arenas(fn_id, &shape)?;
            let ai_base = arena.arg_int_base as usize;
            let as_base = arena.arg_str_base as usize;
            self.args_int.resize(ai_base + arg_int as usize, 0);
            self.args_str.resize(as_base + arg_str as usize, ErbStr::empty());
            let int_end = ai_base + have_int as usize;
            let str_end = as_base + have_str as usize;
            let mut ii = ai_base;
            let mut si = as_base;
            for a in args {
                match a {
                    Value::Int(v) if ii < int_end => {
                        self.args_int[ii] = v;
                        ii += 1;
                    }
                    Value::Str(s) if si < str_end => {
                        self.args_str[si] = s;
                        si += 1;
                    }
                    _ => {}
                }
            }
            for i in have_int..arg_int {
                let d = if i >= int_req {
                    int_defaults.get((i - int_req) as usize).copied().unwrap_or(0)
                } else {
                    0
                };
                self.args_int[ai_base + i as usize] = d;
            }
            for (j, s) in def_strs.into_iter().enumerate() {
                self.args_str[as_base + have_str as usize + j] = s;
            }
            self.push_callee_frame(fn_id, &shape, arena, dst, false);
            self.note_callee_pushed();
            return Ok(());
        }
        // 有形参表：只初始化整型/字符串桶，随后按位 prepare/apply 一次写入。
        let ignored = args.len().saturating_sub(params_len) as u64;
        self.counters.extra_args_ignored += ignored;
        let arena = self.alloc_callee_arenas(fn_id, &shape)?;
        self.args_int
            .resize(self.args_int.len() + shape.arg_int as usize, 0);
        self.args_str
            .resize(self.args_str.len() + shape.arg_str as usize, ErbStr::empty());
        // 先压帧再落形参：后续 prepare/apply 的任一失败都走 `self.fail`，此时
        // `release_frames()` 必须能看到本帧的 `charged_vars` 才能回收预算与 arena。
        self.push_callee_frame(fn_id, &shape, arena, dst, false);
        // 与 `push_callee_typed` 共用「目标校验/类型转换（prepare_value_param）+
        // 落槽（apply_bound_param）」；按值通路只处理实际传入位，未传位保持桶初值且
        // 不触碰 Global/Sys（等价于旧 bind_private_param 的逐位跳过）。
        for i in 0..params_len {
            let Some(bound) = args.get(i) else { continue };
            let p = self.image().func_params(fn_id)[i];
            let binding = ArgBinding::Value(bound.clone());
            let prepared = self.prepare_value_param(
                p.target,
                Some(&binding),
                None,
                &shape,
                "private parameter index out of range",
            )?;
            let _ = self.apply_bound_param(prepared, arena)?;
        }
        self.note_callee_pushed();
        Ok(())
    }

    /// 为即将压入的 `fn_id` 帧申请 Variables 预算并初始化局部 arena（INT/STR/FLOAT
    /// 扩容、私有初值、动态局部初值）。`push_callee` / `push_callee_typed` 共用，
    /// 保证预算记账与初值口径单源；`try_charge` 失败不改账，`fail()` 回收既有帧。
    fn alloc_callee_arenas(
        &mut self,
        fn_id: FnId,
        shape: &CalleeShape,
    ) -> Result<ChargedArena, CallError> {
        let base_int = self.locals_int.len() as u32;
        let base_str = self.locals_str.len() as u32;
        let base_float = self.locals_float.len() as u32;
        let local_float = self.image().func_local_float(fn_id);
        let arg_int_base = self.args_int.len() as u32;
        let arg_str_base = self.args_str.len() as u32;
        let charged: u64 = 8 * (shape.local_int as u64
            + shape.local_str as u64
            + local_float as u64
            + shape.arg_int as u64
            + shape.arg_str as u64);
        if charged > 0 {
            if let Err(be) = self.budget.try_charge(BudgetClass::Variables, charged) {
                self.record_oom(BudgetClass::Variables, &be);
                let e = self.poison_error();
                return self.fail(e);
            }
        }
        self.locals_int
            .resize(base_int as usize + shape.local_int as usize, 0);
        self.locals_str
            .resize(base_str as usize + shape.local_str as usize, None);
        self.locals_float
            .resize(base_float as usize + local_float as usize, 0.0);
        // 纯私有局部量帧初值落槽（镜像全局 dims 装载初值口径）；CONST 区间由写路径保护。
        // 热路径不复制整个初值表 Vec：空表（绝大多数函数）零分配零触碰，非空表逐项按值搬运。
        {
            let image = &self.image;
            let locals_int = &mut self.locals_int;
            let base = base_int as usize;
            for &(slot, v) in image.private_int_init(fn_id) {
                let idx = base + slot as usize;
                if idx < locals_int.len() {
                    locals_int[idx] = v;
                }
            }
        }
        {
            let image = &self.image;
            let locals_str = &mut self.locals_str;
            let base = base_str as usize;
            for (slot, s) in image.private_str_init(fn_id) {
                let idx = base + *slot as usize;
                if idx < locals_str.len() {
                    locals_str[idx] = Some(ErbStr::from_str(s));
                }
            }
        }
        self.apply_local_init(fn_id, base_int, base_str);
        Ok(ChargedArena {
            base_int,
            base_str,
            base_float,
            arg_int_base,
            arg_str_base,
            local_float,
            charged,
        })
    }

    /// 帧成功压栈后的统一计数（调用数 + 峰值深度）。
    fn note_callee_pushed(&mut self) {
        self.counters.calls += 1;
        let depth = self.frames.len() as u32;
        if depth > self.counters.max_depth {
            self.counters.max_depth = depth;
        }
    }

    /// A1：按被调形参表（`func_params(fn_id)`）逐位绑定实参。
    /// 语义锚：`ProcessRuntime.kt:3778-3860`（ARG/ARGS 写参数桶、具名形参写私有槽、
    /// str→int 拒绝、int→str 自动 `intArgToStr` TOSTR）、`:4097-4200`（省略位写显式默认/隐式 0/""）、
    /// Kotlin `Vm.kt:3335-3360`（str 返回值写 `ret_str` 槽，非 str 返回在 str 位写 ""）。
    /// A1：按被调形参表（`func_params(fn_id)`）逐位绑定实参。
    /// 语义锚：`ProcessRuntime.kt:3778-3860`（ARG/ARGS 写参数桶、具名形参写私有槽、
    /// str→int 拒绝、int→str 自动 `intArgToStr` TOSTR）、`:4097-4200`（省略位写显式默认/隐式 0/""）、
    /// Kotlin `Vm.kt:3335-3360`（str 返回值写 `ret_str` 槽，非 str 返回在 str 位写 ""）。
    pub(crate) fn push_callee_typed(
        &mut self,
        fn_id: FnId,
        bindings: &[ArgBinding],
        dst: u32,
        ret_str: bool,
        tail: bool,
    ) -> Result<(), CallError> {
        self.ensure_callee_prepared(fn_id)?;
        let shape = self.callee_shape(fn_id)?;
        // 尾调（_CALL/_CALL_BY_NAME 的 JUMP 位）：命中后直接复用当前栈深度替换本帧，
        // 不增加 depth / max_depth，也不占第二份 Variables。真正弹出并释放旧帧发生在
        // 所有实参（含 REF 目标）按旧帧上下文解析成功之后，见下方。
        let replaced = if tail {
            let Some(old) = self.frames.last().copied() else {
                let e = self.exec_error(ExecErrorKind::Internal, "tail call without caller frame");
                return self.fail(e);
            };
            Some(old)
        } else {
            if self.frames.len() >= MAX_CALL_DEPTH {
                let e = self.exec_error(ExecErrorKind::StackOverflow, "call stack overflow");
                return self.fail(e);
            }
            None
        };
        // 热路径：普通按值调用且形参/实参类型直接匹配（地图逐格 GETMAP/APPLYCOLOR 等
        // 占全部 CALL_TYPED 的绝大多数）时，跳过形参/缺省表栈拷贝、prepared Vec 与
        // BoundParam 中间层，在一次校验后直接落新帧槽；任何转换/默认/目标边角回落原路径。
        if replaced.is_none()
            && self.try_push_callee_typed_simple(fn_id, shape, bindings, dst, ret_str)?
        {
            return Ok(());
        }
        // 形参表/缺省表：绝大多数函数 ≤8 位，直接拷到栈数组；只有超长表才动
        // scratch Vec，避免每次调用 take/clear/extend/归还四步簿记。
        const STACK_PARAMS: usize = 8;
        let nparams = self.image().func_params(fn_id).len();
        let ndefaults = self.image().func_param_defaults(fn_id).len();
        if nparams <= STACK_PARAMS && ndefaults <= STACK_PARAMS {
            const EMPTY_SLOT: ParamSlot = ParamSlot {
                target: ParamTarget::ArgInt(0),
                is_str: true,
                is_ref: false,
                ref_scalar: false,
            };
            let mut pbuf = [EMPTY_SLOT; STACK_PARAMS];
            let mut dbuf: [Option<ParamDefault>; STACK_PARAMS] = [None; STACK_PARAMS];
            {
                let ps = self.image().func_params(fn_id);
                pbuf[..nparams].copy_from_slice(ps);
                let ds = self.image().func_param_defaults(fn_id);
                dbuf[..ndefaults].copy_from_slice(ds);
            }
            return self.push_callee_typed_bound(
                fn_id,
                shape,
                &pbuf[..nparams],
                &dbuf[..ndefaults],
                bindings,
                dst,
                ret_str,
                replaced,
            );
        }
        // 超长形参表走复用 scratch；无论成功失败都归还容量。
        self.stow_func_params(fn_id);
        let params = std::mem::take(&mut self.call_params_scratch);
        let defaults = std::mem::take(&mut self.call_defaults_scratch);
        let result = self.push_callee_typed_bound(
            fn_id, shape, &params, &defaults, bindings, dst, ret_str, replaced,
        );
        self.call_params_scratch = params;
        self.call_defaults_scratch = defaults;
        result
    }

    /// 简单按值调用的直写快通道：仅覆盖形参全为 Arg/Local 槽、无 REF、实参类型与
    /// 形参类型一一匹配且无字符串默认值的常见情形；返回 `Ok(false)` 表示交由完整
    /// `push_callee_typed_bound` 路径保持转换/错误/默认语义。校验全部通过后才提交任何状态。
    fn try_push_callee_typed_simple(
        &mut self,
        fn_id: FnId,
        shape: CalleeShape,
        bindings: &[ArgBinding],
        dst: u32,
        ret_str: bool,
    ) -> Result<bool, CallError> {
        {
            let image = &self.image;
            let params = image.func_params(fn_id);
            let defaults = image.func_param_defaults(fn_id);
            for (i, p) in params.iter().enumerate() {
                if p.is_ref {
                    return Ok(false);
                }
                let int_target = match p.target {
                    ParamTarget::ArgInt(n) => {
                        if n >= shape.arg_int {
                            return Ok(false);
                        }
                        true
                    }
                    ParamTarget::ArgStr(n) => {
                        if n >= shape.arg_str {
                            return Ok(false);
                        }
                        false
                    }
                    ParamTarget::Var(VarRef::LocalInt(n)) => {
                        if n >= shape.local_int {
                            return Ok(false);
                        }
                        true
                    }
                    ParamTarget::Var(VarRef::LocalStr(n)) => {
                        if n >= shape.local_str {
                            return Ok(false);
                        }
                        false
                    }
                    ParamTarget::Var(VarRef::GlobalInt(n)) => {
                        if (n as usize) >= self.globals_int.len()
                            || self.is_global_const_slot(n, false)
                        {
                            return Ok(false);
                        }
                        true
                    }
                    ParamTarget::Var(VarRef::GlobalStr(n)) => {
                        if (n as usize) >= self.globals_str.len()
                            || self.is_global_const_slot(n, true)
                        {
                            return Ok(false);
                        }
                        false
                    }
                    _ => {
                        return Ok(false);
                    }
                };
                match bindings.get(i) {
                    Some(ArgBinding::Value(Value::Int(_))) => {
                        if !int_target {
                            return Ok(false);
                        }
                    }
                    Some(ArgBinding::Value(Value::Str(_))) => {
                        if int_target {
                            return Ok(false);
                        }
                    }
                    Some(ArgBinding::Omitted) | None => {
                        let def = defaults.get(i).copied().flatten();
                        if int_target {
                            if matches!(def, Some(ParamDefault::Str(_))) {
                                return Ok(false);
                            }
                        } else if def.is_some() {
                            return Ok(false);
                        }
                    }
                    _ => {
                        return Ok(false);
                    }
                }
            }
        }
        let nparams = self.image().func_params(fn_id).len();
        if bindings.len() > nparams {
            self.counters.extra_args_ignored += (bindings.len() - nparams) as u64;
        }
        let arena = self.alloc_callee_arenas(fn_id, &shape)?;
        let ai_len = self.args_int.len() + shape.arg_int as usize;
        self.args_int.resize(ai_len, 0);
        let as_len = self.args_str.len() + shape.arg_str as usize;
        self.args_str.resize(as_len, ErbStr::empty());
        self.push_callee_frame(fn_id, &shape, arena, dst, ret_str);
        let image = &self.image;
        let params = image.func_params(fn_id);
        let defaults = image.func_param_defaults(fn_id);
        let locals_int = &mut self.locals_int;
        let locals_str = &mut self.locals_str;
        let args_int = &mut self.args_int;
        let args_str = &mut self.args_str;
        let globals_int = &mut self.globals_int;
        let globals_str = &mut self.globals_str;
        for (i, p) in params.iter().enumerate() {
            match p.target {
                ParamTarget::ArgInt(n) => {
                    let v = match bindings.get(i) {
                        Some(ArgBinding::Value(Value::Int(v))) => *v,
                        _ => match defaults.get(i).copied().flatten() {
                            Some(ParamDefault::Int(v)) => v,
                            _ => 0,
                        },
                    };
                    args_int[(arena.arg_int_base + n) as usize] = v;
                }
                ParamTarget::ArgStr(n) => {
                    let s = match bindings.get(i) {
                        Some(ArgBinding::Value(Value::Str(s))) => s.clone(),
                        _ => ErbStr::empty(),
                    };
                    args_str[(arena.arg_str_base + n) as usize] = s;
                }
                ParamTarget::Var(VarRef::LocalInt(n)) => {
                    let v = match bindings.get(i) {
                        Some(ArgBinding::Value(Value::Int(v))) => *v,
                        _ => match defaults.get(i).copied().flatten() {
                            Some(ParamDefault::Int(v)) => v,
                            _ => 0,
                        },
                    };
                    locals_int[(arena.base_int + n) as usize] = v;
                }
                ParamTarget::Var(VarRef::LocalStr(n)) => {
                    let s = match bindings.get(i) {
                        Some(ArgBinding::Value(Value::Str(s))) => s.clone(),
                        _ => ErbStr::empty(),
                    };
                    locals_str[(arena.base_str + n) as usize] = Some(s);
                }
                ParamTarget::Var(VarRef::GlobalInt(n)) => {
                    let v = match bindings.get(i) {
                        Some(ArgBinding::Value(Value::Int(v))) => *v,
                        _ => match defaults.get(i).copied().flatten() {
                            Some(ParamDefault::Int(v)) => v,
                            _ => 0,
                        },
                    };
                    globals_int[n as usize] = v;
                }
                ParamTarget::Var(VarRef::GlobalStr(n)) => {
                    let s = match bindings.get(i) {
                        Some(ArgBinding::Value(Value::Str(s))) => s.clone(),
                        _ => ErbStr::empty(),
                    };
                    globals_str[n as usize] = s;
                }
                _ => unreachable!("validated simple parameter target"),
            }
        }
        self.note_callee_pushed();
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    fn push_callee_typed_bound(
        &mut self,
        fn_id: FnId,
        shape: CalleeShape,
        params: &[ParamSlot],
        defaults: &[Option<ParamDefault>],
        bindings: &[ArgBinding],
        dst: u32,
        ret_str: bool,
        replaced: Option<Frame>,
    ) -> Result<(), CallError> {
        // 形参预计算结果复用 scratch Vec，热路径零堆分配。
        let mut prepared = std::mem::take(&mut self.call_prepared_scratch);
        prepared.clear();
        if bindings.len() > params.len() {
            self.counters.extra_args_ignored += (bindings.len() - params.len()) as u64;
        }
        // 绑定阶段：类型/参数下标/REF 归属全部在旧帧仍有效、尚未扣新预算时完成。
        // 仅含 REF 形参的函数才需要复制调用者帧（普通值形参路径不读 caller）。
        let caller = if params.iter().any(|p| p.is_ref) {
            self.frames.last().copied()
        } else {
            None
        };
        let prep = self.prepare_typed_params(
            fn_id,
            &shape,
            params,
            defaults,
            bindings,
            caller.as_ref(),
            &mut prepared,
        );
        if let Err(e) = prep {
            self.call_prepared_scratch = prepared;
            return Err(e);
        }

        // 原地换帧：先弹出并完整释放被替换帧（Variables、局部 arena、循环、REF 别名、
        // float/args 窗口），随后把新帧分配到同一栈深度与同一 arena 起点。
        if let Some(old) = replaced {
            self.frames.pop();
            self.release_frame_storage(old);
        }
        let arena = self.alloc_callee_arenas(fn_id, &shape)?;
        let ai_len = self.args_int.len() + shape.arg_int as usize;
        self.args_int.resize(ai_len, 0);
        let as_len = self.args_str.len() + shape.arg_str as usize;
        self.args_str.resize(as_len, ErbStr::empty());

        // W9-REF：本帧的别名区间从当前 arena 末尾开始；别名已在绑定阶段解析完，
        // 先压帧再落参数，后续系统形参写失败由 fail() 按本帧 charged_vars 完整回收。
        let ret_dst = replaced.map(|f| f.ret_dst).unwrap_or(dst);
        self.push_callee_frame(fn_id, &shape, arena, ret_dst, ret_str);
        let mut ref_len = 0u32;
        let mut apply_err = None;
        for bound in prepared.drain(..) {
            match self.apply_bound_param(bound, arena) {
                Ok(true) => ref_len += 1,
                Ok(false) => {}
                Err(e) => {
                    apply_err = Some(e);
                    break;
                }
            }
        }
        self.call_prepared_scratch = prepared;
        if let Some(e) = apply_err {
            return Err(e);
        }
        if let Some(frame) = self.frames.last_mut() {
            frame.ref_len = ref_len;
        }
        self.note_callee_pushed();
        Ok(())
    }

    /// 在申请新帧存储之前完成所有形参的类型转换、默认值与界检。
    ///
    /// REF 目标用调用者（普通 CALL 的栈顶 / 尾调的旧帧）解析成绝对槽；普通形参只
    /// 预计算写入值。任何失败发生在预算扣费之前，`self.fail` 只需回收既有栈帧。
    fn prepare_typed_params(
        &mut self,
        fn_id: FnId,
        shape: &CalleeShape,
        params: &[ParamSlot],
        defaults: &[Option<ParamDefault>],
        bindings: &[ArgBinding],
        caller: Option<&Frame>,
        out: &mut Vec<BoundParam>,
    ) -> Result<(), CallError> {
        for (i, p) in params.iter().enumerate() {
            let bound = bindings.get(i);
            let default = defaults.get(i).copied().flatten();
            if p.is_ref {
                let Some(caller) = caller else {
                    let e = self.exec_error(ExecErrorKind::Internal, "REF argument without a caller frame");
                    return self.fail(e);
                };
                let alias = self.resolve_ref_param(fn_id, shape, i, p, bound, caller)?;
                out.push(BoundParam::Ref(alias));
                continue;
            }
            let prepared = self.prepare_value_param(
                p.target,
                bound,
                default,
                shape,
                "parameter index out of range",
            )?;
            out.push(prepared);
        }
        Ok(())
    }

    /// 值形参（非 REF）的目标校验/类型转换/默认值补齐单源：`prepare_typed_params`
    /// 与 `push_callee` 的按值通路都经此产出 [`BoundParam`]，再共用 [`Self::apply_bound_param`]
    /// 写槽。顺序保持「先转换/补齐，再按下标界检」；`oob_msg` 保留两条通路原有文案。
    fn prepare_value_param(
        &mut self,
        target: ParamTarget,
        bound: Option<&ArgBinding>,
        default: Option<ParamDefault>,
        shape: &CalleeShape,
        oob_msg: &'static str,
    ) -> Result<BoundParam, CallError> {
        macro_rules! out_of_range {
            () => {{
                let e = self.exec_error(ExecErrorKind::InvalidOperand, oob_msg);
                return self.fail(e);
            }};
        }
        let item = match target {
            ParamTarget::ArgInt(n) => {
                let v = self.bind_int_param_value(bound, default)?;
                if n >= shape.arg_int {
                    out_of_range!();
                }
                BoundParam::ArgInt(n, v)
            }
            ParamTarget::ArgStr(n) => {
                let s = self.bind_str_param_value(bound, default)?;
                if n >= shape.arg_str {
                    out_of_range!();
                }
                BoundParam::ArgStr(n, s)
            }
            ParamTarget::Var(VarRef::LocalInt(i)) => {
                let v = self.bind_int_param_value(bound, default)?;
                if i >= shape.local_int {
                    out_of_range!();
                }
                BoundParam::LocalInt(i, v)
            }
            ParamTarget::Var(VarRef::LocalStr(i)) => {
                let s = self.bind_str_param_value(bound, default)?;
                if i >= shape.local_str {
                    out_of_range!();
                }
                BoundParam::LocalStr(i, s)
            }
            ParamTarget::Var(VarRef::ArgInt(i)) => {
                let v = self.bind_int_param_value(bound, default)?;
                if i >= shape.arg_int {
                    out_of_range!();
                }
                BoundParam::ArgInt(i, v)
            }
            ParamTarget::Var(VarRef::ArgStr(i)) => {
                let s = self.bind_str_param_value(bound, default)?;
                if i >= shape.arg_str {
                    out_of_range!();
                }
                BoundParam::ArgStr(i, s)
            }
            ParamTarget::Var(VarRef::GlobalInt(i)) => {
                let v = self.bind_int_param_value(bound, default)?;
                if i as usize >= self.globals_int.len() {
                    out_of_range!();
                }
                BoundParam::GlobalInt(i, v)
            }
            ParamTarget::Var(VarRef::GlobalStr(i)) => {
                let s = self.bind_str_param_value(bound, default)?;
                if i as usize >= self.globals_str.len() {
                    out_of_range!();
                }
                BoundParam::GlobalStr(i, s)
            }
            ParamTarget::Var(VarRef::SysInt(rec)) => {
                let v = self.bind_int_param_value(bound, default)?;
                BoundParam::SysInt(rec, v)
            }
            ParamTarget::Var(VarRef::SysStr(rec)) => {
                let s = self.bind_str_param_value(bound, default)?;
                BoundParam::SysStr(rec, s)
            }
            ParamTarget::Var(VarRef::SystemCount) => {
                let e = self.exec_error(ExecErrorKind::InvalidOperand, "system count slot cannot be a private parameter");
                return self.fail(e);
            }
            ParamTarget::Var(VarRef::DynInt(_) | VarRef::DynStr(_)) => {
                let e = self.exec_error(ExecErrorKind::InvalidOperand, "dynamic-index variable cannot be a private parameter");
                return self.fail(e);
            }
            ParamTarget::Var(VarRef::LocalFloat(_)) => {
                let e = self.exec_error(
                    ExecErrorKind::InvalidOperand,
                    "float private parameter binding not wired in W20-L2 frame arena",
                );
                return self.fail(e);
            }
            ParamTarget::Var(VarRef::UnboundRef) => {
                let e = self.exec_error(
                    ExecErrorKind::InvalidOperand,
                    "unbound REF variable cannot be a call parameter target",
                );
                return self.fail(e);
            }
            ParamTarget::Var(VarRef::GlobalReal(_)) => {
                let e = self.exec_error(
                    ExecErrorKind::InvalidOperand,
                    "global REAL private variable cannot be a REF parameter target",
                );
                return self.fail(e);
            }
            ParamTarget::Var(VarRef::RefElem { .. }) => {
                let e = self.exec_error(
                    ExecErrorKind::Internal,
                    "runtime REF element cannot be a call parameter target",
                );
                return self.fail(e);
            }
        };
        Ok(item)
    }

    /// 把已校验/转换的 [`BoundParam`] 落到新帧的局部/参数 arena、全局槽或系统 store。
    /// 两条压帧通路共用；REF 别名追加到 `ref_aliases` 并返回 `true`，调用方据此累加
    /// 帧的 `ref_len`。错误统一经 `fail()` 回收（含新帧 `charged_vars`）。
    fn apply_bound_param(
        &mut self,
        bound: BoundParam,
        arena: ChargedArena,
    ) -> Result<bool, CallError> {
        match bound {
            BoundParam::LocalInt(slot, v) => {
                self.locals_int[(arena.base_int + slot) as usize] = v;
            }
            BoundParam::LocalStr(slot, s) => {
                self.locals_str[(arena.base_str + slot) as usize] = Some(s);
            }
            BoundParam::ArgInt(slot, v) => {
                self.args_int[(arena.arg_int_base + slot) as usize] = v;
            }
            BoundParam::ArgStr(slot, s) => {
                self.args_str[(arena.arg_str_base + slot) as usize] = s;
            }
            BoundParam::GlobalInt(slot, v) => {
                if let Err(e) = self.write_int_var(VarRef::GlobalInt(slot), v) {
                    return self.fail(e);
                }
            }
            BoundParam::GlobalStr(slot, s) => {
                self.globals_str[slot as usize] = s;
            }
            BoundParam::SysInt(rec, v) => {
                if let Err(e) = self.write_sys_int(rec, v) {
                    return self.fail(e);
                }
            }
            BoundParam::SysStr(rec, s) => {
                if let Err(e) = self.write_sys_str(rec, s) {
                    return self.fail(e);
                }
            }
            BoundParam::Ref(alias) => {
                self.ref_aliases.push(alias);
                return Ok(true);
            }
        }
        Ok(false)
    }
    /// W9-REF：把一个 REF 形参解析为帧级别名（只解析，不写别名表；由换帧流程统一提交）。
    ///
    /// 语义锚：C# 4.981 `reference/emuera-skia-4.981/Emuera/Runtime/Script/Process.CalledFunction.cs`
    /// `:7-100`（SetTransporter：REF 数组按 `GetArray()` 整数组取引用）/`:210-290`（ConvertArg：
    /// REF 实参必须是变量项、不能省略、类型与形状匹配）；Kotlin oracle
    /// `ProcessRuntime.kt:4480-4700`（bindRef / resolveRefSource：拒标量实参、拒伪变量/常量/
    /// 角色变量、比 isStr 与 rank；实参下标在 REB 的 REF 场景下被忽略）。
    ///
    /// 宿主限制（TODO(verify)，见交付）：形参元数据来自推导的私有变量表，无尺寸 REF 形参
    /// （rank==0 或 len==0）按实参数组动态绑定长度；系统变量、角色变量、伪变量、标量实参
    /// 在降级期即为 Unsupported 哨兵或此处报错，不静默放过。
    fn resolve_ref_param(
        &mut self,
        fn_id: FnId,
        shape: &CalleeShape,
        pos: usize,
        p: &ParamSlot,
        bound: Option<&ArgBinding>,
        caller: &Frame,
    ) -> Result<RefAlias, CallError> {
        // 1) 实参必须是以变量名形式传来的 RefArg（present=true）；省略/右值都不行。
        // 名字热路径：ASCII 单元先拷进栈缓冲，避免每次 REF 绑定都分配 UTF-16→String。
        let mut name_buf = [0u8; 128];
        let owned_name: String;
        let name: &str = match bound {
            Some(ArgBinding::RefArg(sid)) => {
                let sid = *sid;
                if sid >= self.image().string_count() {
                    let e = self.exec_error(ExecErrorKind::InvalidOperand, "REF argument name string out of range");
                    return self.fail(e);
                }
                let units = self.image().string(sid);
                if units.len() <= name_buf.len() && units.iter().all(|&u| u < 128) {
                    for (i, &u) in units.iter().enumerate() {
                        name_buf[i] = u as u8;
                    }
                    std::str::from_utf8(&name_buf[..units.len()]).expect("ASCII 单元已逐字节写入")
                } else {
                    owned_name = String::from_utf16_lossy(units);
                    &owned_name
                }
            }
            Some(ArgBinding::RefArgName(name)) => name.as_str(),
            Some(ArgBinding::Value(_)) => {
                let cname = self.image().func(fn_id).name.clone();
                let msg = format!("@{}(...) 的第 {} 个参数必须是引用形式的变量", cname, pos + 1);
                let e = self.exec_error(ExecErrorKind::InvalidOperand, &msg);
                return self.fail(e);
            }
            Some(ArgBinding::Omitted) | None => {
                let cname = self.image().func(fn_id).name.clone();
                let msg = format!("@{}(...) 的第 {} 个 REF 参数不能省略", cname, pos + 1);
                let e = self.exec_error(ExecErrorKind::InvalidOperand, &msg);
                return self.fail(e);
            }
        };
        // 2) 形参声明元数据（callee 帧内相对槽对应的命名表条目：长度/维度/字符串性）。
        let formal = match p.target {
            ParamTarget::Var(vr) => self.image().var_meta_at(fn_id, vr),
            _ => None,
        };
        let Some(formal) = formal else {
            let cname = self.image().func(fn_id).name.clone();
            let msg = format!("@{}(...) 的第 {} 个 REF 形参缺少声明元数据", cname, pos + 1);
            let e = self.exec_error(ExecErrorKind::InvalidOperand, &msg);
            return self.fail(e);
        };
        // 3) 实参变量在调用者函数的作用域内解析（名字查调用者自己的私有/全局变量命名表）。
        let nv = match self.image().named_user_var(&name, caller.fn_id) {
            NamedVarLookup::Found(nv) => nv,
            NamedVarLookup::Unsupported(reason) => {
                let msg = format!("无法引用变量 `{name}`：{reason}");
                let e = self.exec_error(ExecErrorKind::InvalidOperand, &msg);
                return self.fail(e);
            }
            NamedVarLookup::Missing => {
                // W25-L1：LOCAL/LOCALS 是调用者函数的特殊局部数组（C# VariableCode.LOCAL/LOCALS，
                // IdentifierDictionary.cs:448-472 经 localvarTokenDic 解析为当前函数局部数组；
                // VariableLocal.cs:44-51 按 LocalLength/LocalsLength 定长），不在派生用户命名表。
                // Kotlin resolveRefSource（ProcessRuntime.kt:4617-4649）顺序：用户私有变量 →
                // 局部数组（refBindTarget）→ 系统数组；此处补局部数组层，复用下方形状校验与
                // resolve_ref_target 别名穿透，不放宽为吞错/空引用。
                let local_nv = self.special_local_ref_var(&name, &caller);
                let store_nv = if local_nv.is_none() {
                    self.sys.resolve(&name).and_then(|id| {
                        let d = self.sys.def(id)?;
                        if d.is_user {
                            return None;
                        }
                        let is_str = d.storage.is_str();
                        Some(NamedVar {
                            kind: if is_str { VAR_STORE_STR } else { VAR_STORE_INT },
                            base: id,
                            len: d.row_len.min(u32::MAX as u64) as u32,
                            rank: d.rank,
                            dims: d.dims,
                            is_str,
                        })
                    })
                } else {
                    None
                };
                match local_nv.or(store_nv) {
                    Some(nv) => nv,
                    None => {
                        let msg = format!("无法引用未定义的变量 `{name}`");
                        let e = self.exec_error(ExecErrorKind::InvalidOperand, &msg);
                        return self.fail(e);
                    }
                }
            }
        };
        // 4) 形状/类型判别（C# 4.981 `Process.CalledFunction.cs:249-269` ConvertArg +
        //    `VariableToken.MatchType` :653-663）：
        //    - 裸 REF 形参（C# Dimension==0，`p.ref_scalar=true`）：走 MatchType(allowElementRef=true)，
        //      标量/数组实参都接受；数组实参按元素引用绑定（SET_LETTER_TO 的 LETTER_TO 即此形态）。
        //    - 静态数组 REF 形参（C# Dimension>0，`p.ref_scalar=false`）：标量实参必须报
        //      RequireArrayBecauseRefArg（:259-263，铁律①，不得仅放宽 guard 让数组形参误收标量）；
        //      数组实参再比 rank/类型。
        let scalar_formal = p.ref_scalar;
        // 动态占位形参（rank0 或 len0，如 `[0,0]` 降级占位）：秩/长度在运行期按实参绑定，
        // 不做静态 rank 比对；但「数组通道 + 标量实参」的 RequireArray 硬拒不受此影响（铁律①）。
        let dynamic_formal = formal.rank == 0 || formal.len == 0;
        if !scalar_formal && nv.rank == 0 {
            let cname = self.image().func(fn_id).name.clone();
            let msg = format!("@{}(...) 的第 {} 个 REF 形参需要数组实参", cname, pos + 1);
            let e = self.exec_error(ExecErrorKind::InvalidOperand, &msg);
            return self.fail(e);
        }
        if nv.is_str != formal.is_str {
            let e = self.exec_error(ExecErrorKind::InvalidOperand, "无法引用类型不同的变量");
            return self.fail(e);
        }
        if !scalar_formal && !dynamic_formal && nv.rank != formal.rank {
            let e = self.exec_error(ExecErrorKind::InvalidOperand, "无法引用维度不同的数组变量");
            return self.fail(e);
        }
        // 5) 解析最终存储（若实参本身是调用者的 REF 形参则穿透别名表，实现 REF 转发）。
        let (target, target_len) = match self.resolve_ref_target(caller, &nv) {
            Ok(t) => t,
            Err(msg) => {
                let e = self.exec_error(ExecErrorKind::InvalidOperand, &msg);
                return self.fail(e);
            }
        };
        // 6) 形参槽位（callee 帧相对局部槽）与别名区间记录。
        let slot = match p.target {
            ParamTarget::Var(VarRef::LocalInt(b)) if !p.is_str => b,
            ParamTarget::Var(VarRef::LocalStr(b)) if p.is_str => b,
            _ => {
                let cname = self.image().func(fn_id).name.clone();
                let msg = format!("@{}(...) 的第 {} 个 REF 形参绑定目标不是动态局部变量", cname, pos + 1);
                let e = self.exec_error(ExecErrorKind::InvalidOperand, &msg);
                return self.fail(e);
            }
        };
        let limit = if p.is_str { shape.local_str } else { shape.local_int };
        if slot >= limit {
            let e = self.exec_error(ExecErrorKind::Internal, "REF formal span out of frame bounds");
            return self.fail(e);
        }
        // 裸 REF（Dimension==0）与动态占位形参在 callee 帧内只占其物理基槽（1 格），
        // 实参数组长度只用于 `RefAlias.target_len` 的元素边界；别名区间若按实参长度扩张，
        // 会覆盖 callee 帧后续普通局部槽（PLAY_GOMOKU 的 DRAW_GOMOKU_BOARD 中 BTN_ID 写穿
        // 进调用方 BOARD），导致后续局部量读写被错误转发到 REF 目标。动态 REF 数组的元素访问
        // 一律经 DynVar 记录 + ref_alias_exact 按 target_len 解析（lower_expr dynamic_ref 恒走
        // dyn_vars），不依赖帧内扁平区间。静态数组 REF（Dimension>0 且有正长度）按形参声明长度。
        let span = if scalar_formal || dynamic_formal {
            1
        } else {
            formal.len
        };
        Ok(RefAlias {
            slot,
            len: span,
            is_str: p.is_str,
            target,
            target_len,
        })
    }

    /// W9-REF：把调用者帧内变量（命名表条目）解析为最终存储的绝对目标。
    /// 若它落在调用者自己的 REF 别名区间里，则穿透该别名并累加元素偏移；返回
    /// （最终目标，最终目标实际长度）。所有下标检查都在这里显式做，失败报中文原因。
    fn resolve_ref_target(&self, caller: &Frame, nv: &NamedVar) -> Result<(RefTarget, u32), String> {
        let shift = |t: RefTarget, off: u32, is_str: bool| -> Result<RefTarget, String> {
            let bad = || "REF 别名目标类型不一致".to_string();
            let ovf = || "REF 实参变量槽溢出".to_string();
            match (t, is_str) {
                (RefTarget::LocalInt(b), false) => b.checked_add(off).map(RefTarget::LocalInt).ok_or_else(ovf),
                (RefTarget::LocalStr(b), true) => b.checked_add(off).map(RefTarget::LocalStr).ok_or_else(ovf),
                (RefTarget::GlobalInt(b), false) => b.checked_add(off).map(RefTarget::GlobalInt).ok_or_else(ovf),
                (RefTarget::GlobalStr(b), true) => b.checked_add(off).map(RefTarget::GlobalStr).ok_or_else(ovf),
                (RefTarget::ArgInt(b), false) => b.checked_add(off).map(RefTarget::ArgInt).ok_or_else(ovf),
                (RefTarget::ArgStr(b), true) => b.checked_add(off).map(RefTarget::ArgStr).ok_or_else(ovf),
                (RefTarget::SysInt { def, base }, false) => base
                    .checked_add(off)
                    .map(|base| RefTarget::SysInt { def, base })
                    .ok_or_else(ovf),
                (RefTarget::SysStr { def, base }, true) => base
                    .checked_add(off)
                    .map(|base| RefTarget::SysStr { def, base })
                    .ok_or_else(ovf),
                _ => Err(bad()),
            }
        };
        match nv.kind {
            VAR_LOCAL_INT | VAR_LOCAL_STR => {
                let is_str = nv.kind == VAR_LOCAL_STR;
                let (frame_base, frame_len) = if is_str {
                    (caller.str_base, caller.str_len)
                } else {
                    (caller.int_base, caller.int_len)
                };
                if nv.base.checked_add(nv.len).map_or(true, |e| e > frame_len) {
                    return Err("REF 实参变量槽越界".to_string());
                }
                // 只有当前帧真正的 REF 形参基槽本身才可转发；普通私有/非 REF 形参即使
                // 落在前面动态数组别名的覆盖区间里，也属于独立存储，不得穿透。
                if let Some(a) = self.ref_alias_exact(caller, nv.base, is_str) {
                    if nv.len > a.len {
                        return Err("REF 转发数组长度超过形参别名区间".to_string());
                    }
                    let shifted = shift(a.target, 0, is_str)?;
                    return Ok((shifted, a.target_len.min(nv.len.max(1))));
                }
                let abs = frame_base
                    .checked_add(nv.base)
                    .ok_or_else(|| "REF 实参变量槽溢出".to_string())?;
                Ok((if is_str { RefTarget::LocalStr(abs) } else { RefTarget::LocalInt(abs) }, nv.len))
            }
            VAR_GLOBAL_INT | VAR_GLOBAL_STR => {
                let is_str = nv.kind == VAR_GLOBAL_STR;
                let arena_len = if is_str { self.globals_str.len() } else { self.globals_int.len() };
                if nv.base.checked_add(nv.len).map_or(true, |e| e as usize > arena_len) {
                    return Err("REF 全局实参变量槽越界".to_string());
                }
                Ok((if is_str { RefTarget::GlobalStr(nv.base) } else { RefTarget::GlobalInt(nv.base) }, nv.len))
            }
            VAR_STORE_INT => Ok((RefTarget::SysInt { def: nv.base, base: 0 }, nv.len)),
            VAR_STORE_STR => Ok((RefTarget::SysStr { def: nv.base, base: 0 }, nv.len)),
            _ => Err("REF 实参变量的寻址类别未支持".to_string()),
        }
    }

    /// W25-L1：REF 实参名为调用者函数的特殊局部数组 `LOCAL`/`LOCALS` 时，按调用者帧的
    /// 局部 INT/STR 槽合成命名变量描述（base=0、len=帧内局部槽数、rank=1）。后续形状校验与
    /// [`Self::resolve_ref_target`] 的别名穿透复用普通用户局部变量同一路径。
    ///
    /// C# 锚：`IdentifierDictionary.cs:448-472`（LOCAL/LOCALS → `LocalVariableToken`）、
    /// `VariableLocal.cs:44-51`（LOCAL/LOCALS 按函数 `LocalLength`/`LocalsLength` 定长）；
    /// Kotlin `ProcessRuntime.kt:4617-4649`（`resolveRefSource`：用户变量之后走 `refBindTarget`
    /// 局部数组，局部按调用方函数取实例）。`ARG`/`ARGS` 属另一存储族（`resolve_ref_target`
    /// 暂不支持 VAR_ARG_*），不在本笔范围。
    ///
    /// L30-P3-3：`LOCAL/LOCALS` 的窗口取 `min(func_local_window(fn_id), frame_len)`。
    /// `FuncMeta.local_int/str` 混含 lowering `tbase + slot_count + dyn_*`；镜像提供
    /// 命名窗口时 REF 只能看到前 window 格，防止越过真实 LOCAL 写入私有变量。
    fn special_local_ref_var(&self, name: &str, caller: &Frame) -> Option<NamedVar> {
        let int_len = self.local_window_len(caller.fn_id, caller.int_len);
        let str_len = self.local_window_len(caller.fn_id, caller.str_len);
        match name.to_ascii_uppercase().as_str() {
            "LOCAL" => Some(NamedVar {
                kind: VAR_LOCAL_INT,
                base: 0,
                len: int_len,
                rank: 1,
                dims: [int_len, 0, 0],
                is_str: false,
            }),
            "LOCALS" => Some(NamedVar {
                kind: VAR_LOCAL_STR,
                base: 0,
                len: str_len,
                rank: 1,
                dims: [str_len, 0, 0],
                is_str: true,
            }),
            _ => None,
        }
    }

    /// 命名 LOCAL/LOCALS 的可见槽数：镜像声明窗口与分配帧长取较小值；未提供窗口
    /// （默认 `None`）保持旧口径完整帧长。`getvar.rs` 的直接访问/meta 长度共用。
    pub(crate) fn local_window_len(&self, fn_id: FnId, frame_len: u32) -> u32 {
        cap_local_window(self.image().func_local_window(fn_id), frame_len)
    }

    fn bind_str_param_value(
        &mut self,
        bound: Option<&ArgBinding>,
        default: Option<ParamDefault>,
    ) -> Result<ErbStr, CallError> {
        match bound {
            Some(ArgBinding::Value(Value::Str(s))) => Ok(s.clone()),
            Some(ArgBinding::Value(Value::Int(v))) => match self.int_arg_to_str(*v) {
                Ok(s) => Ok(s),
                Err(e) => self.fail(e),
            },
            Some(ArgBinding::Value(Value::Real(_))) => {
                let e = self.exec_error(ExecErrorKind::InvalidOperand, "cannot convert float argument to string parameter");
                self.fail(e)
            }
            Some(ArgBinding::RefArg(_)) | Some(ArgBinding::RefArgName(_)) => {
                let e = self.exec_error(ExecErrorKind::InvalidOperand, "REF argument bound to a by-value parameter");
                self.fail(e)
            }
            Some(ArgBinding::Omitted) | None => match default {
                Some(ParamDefault::Str(sid)) => {
                    if sid as usize >= self.image().string_count() as usize {
                        let e = self.exec_error(ExecErrorKind::InvalidOperand, "parameter default string out of range");
                        return self.fail(e);
                    }
                    let units = self.image().string(sid).to_vec();
                    let s = ErbStr::from_units(&units);
                    if let Err(e) = self.charge_string(&s) {
                        return self.fail(e);
                    }
                    Ok(s)
                }
                _ => Ok(ErbStr::empty()),
            },
        }
    }

    /// 整型形参位的取值：`Value::Int` 直取；`Value::Str` 硬报错
    /// （`ProcessRuntime.kt:3787`/`:3835` strToIntArgError）；省略位走显式默认或隐式 0
    /// （`ProcessRuntime.kt:4168` bindOmittedArgDefault）。
    fn bind_int_param_value(
        &mut self,
        bound: Option<&ArgBinding>,
        default: Option<ParamDefault>,
    ) -> Result<i64, CallError> {
        match bound {
            Some(ArgBinding::Value(Value::Int(v))) => Ok(*v),
            Some(ArgBinding::Value(Value::Str(_))) => {
                let e = self.exec_error(ExecErrorKind::InvalidOperand, "cannot convert string argument to integer parameter");
                self.fail(e)
            }
            Some(ArgBinding::Value(Value::Real(_))) => {
                let e = self.exec_error(ExecErrorKind::InvalidOperand, "cannot convert float argument to integer parameter");
                self.fail(e)
            }
            Some(ArgBinding::RefArg(_)) | Some(ArgBinding::RefArgName(_)) => {
                let e = self.exec_error(ExecErrorKind::InvalidOperand, "REF argument bound to a by-value parameter");
                self.fail(e)
            }
            Some(ArgBinding::Omitted) | None => Ok(match default {
                Some(ParamDefault::Int(v)) => v,
                _ => 0,
            }),
        }
    }

    /// int 实参 → str 形参的自动转换：`formatDotNet(v, "", "TOSTR")`
    /// （`ProcessRuntime.kt:4376` `intArgToStr`，`CompatiFuncArgAutoConvert` 缺省开启路径 `:4384-4395`）。
    fn int_arg_to_str(&mut self, value: i64) -> Result<ErbStr, ErbError> {
        match rusera_vm_text::format_dotnet(value, &[], &[]) {
            Ok(units) => {
                let s = ErbStr::from_units(&units);
                self.charge_string(&s)?;
                Ok(s)
            }
            Err(_) => Err(self.exec_error(
                ExecErrorKind::InvalidOperand,
                "int to string argument conversion rejected empty format",
            )),
        }
    }

    /// 位置实参 → 分型 arena（int 进 ARG，str 进 ARGS），补缺省值，统计多余实参。
    fn prepare_args(
        &mut self,
        meta: &FuncMeta,
        args: &[Value],
    ) -> Result<(Vec<ErbInt>, Vec<ErbStr>, u64), ErbError> {
        let mut ints: Vec<ErbInt> = Vec::new();
        let mut strs: Vec<ErbStr> = Vec::new();
        let mut ignored = 0u64;
        for a in args {
            match a {
                Value::Int(v) => {
                    if (ints.len() as u32) < meta.arg_int {
                        ints.push(*v);
                    } else {
                        ignored += 1;
                    }
                }
                Value::Str(s) => {
                    if (strs.len() as u32) < meta.arg_str {
                        strs.push(s.clone());
                    } else {
                        ignored += 1;
                    }
                }
                Value::Real(_) => {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "real args unsupported in M0"))
                }
            }
        }
        if (ints.len() as u32) < meta.int_required || (strs.len() as u32) < meta.str_required {
            return Err(self.exec_error(ExecErrorKind::ArgumentCount, "too few arguments"));
        }
        let have_int = ints.len() as u32;
        for i in have_int..meta.arg_int {
            let d = if i >= meta.int_required {
                meta.int_defaults
                    .get((i - meta.int_required) as usize)
                    .copied()
                    .unwrap_or(0)
            } else {
                0
            };
            ints.push(d);
        }
        let have_str = strs.len() as u32;
        for i in have_str..meta.arg_str {
            let sid = if i >= meta.str_required {
                meta.str_defaults
                    .get((i - meta.str_required) as usize)
                    .copied()
                    .unwrap_or(0)
            } else {
                0
            };
            let s = if sid < self.image().string_count() {
                let units = self.image().string(sid).to_vec();
                ErbStr::from_units(&units)
            } else {
                ErbStr::empty()
            };
            self.charge_string(&s)?;
            strs.push(s);
        }
        Ok((ints, strs, ignored))
    }

    /// 释放单个已弹出帧的 arena/预算占用（弹出顺序必须从栈顶向下）。
    fn release_frame_storage(&mut self, frame: Frame) {
        if frame.charged_vars > 0 {
            self.budget.release(BudgetClass::Variables, frame.charged_vars);
        }
        self.ref_aliases.truncate(frame.ref_base as usize);
        self.locals_int.truncate(frame.int_base as usize);
        self.locals_str.truncate(frame.str_base as usize);
        self.locals_float.truncate(frame.float_base as usize);
        self.args_int.truncate(frame.arg_int_base as usize);
        self.args_str.truncate(frame.arg_str_base as usize);
        self.loops.truncate(frame.loop_base as usize);
    }

    /// 弹出一帧并释放其变量记账/arena 占用，计入 returns；调用帧缺失时走 `fail`。
    /// 语句 RETURN 与表达式 RETURN 共用同一弹帧入口，避免两处清理清单漂移。
    fn pop_released_frame(&mut self) -> Result<Frame, CallError> {
        let Some(frame) = self.frames.pop() else {
            let e = self.exec_error(ExecErrorKind::Internal, "return without frame");
            return self.fail(e);
        };
        self.release_frame_storage(frame);
        self.counters.returns += 1;
        Ok(frame)
    }

    /// 记录浮点返回寄存器（RETURN/RETURNF 嵌套与顶层、表达式捕获共用同一落点）。
    /// W28-L2 `_RETF` 通道（Kotlin `code/Vm.kt:2449-2482/2474`）：帧槽没有浮点列，
    /// 浮点消费方（CALLF 语句/表达式调用）经该寄存器取值，而非调用者局部槽。
    fn latch_float_result(&mut self, value: &Option<Value>) {
        if let Some(Value::Real(f)) = value {
            self.float_result = Some(f.0);
        }
    }

    /// 回写调用者帧的 `ret_dst`（`do_return` 唯一写槽实现）。
    ///
    /// - `ret_str=true`：只接受字符串槽；字符串值原样写入，其余（Int/Real/None）写空串
    ///   （`_CALL` STR_RET，`Vm.kt:3137-3153`）。
    /// - `ret_str=false`：Int 原样、Str/Real 写 0（`Vm.kt:leaveFrame`）；无值 `RETURN`
    ///   （None）不触碰目标槽。
    /// - 越界/arena 缺失统一 `InvalidOperand("return dst out of range")`。
    fn write_return_value(
        &mut self,
        frame: &Frame,
        caller: &Frame,
        value: Option<Value>,
    ) -> Result<(), CallError> {
        if frame.ret_dst == NO_DST {
            return Ok(());
        }
        if frame.ret_str {
            if frame.ret_dst >= caller.str_len {
                let e = self.exec_error(ExecErrorKind::InvalidOperand, "return dst out of range");
                return self.fail(e);
            }
            let s = match value {
                Some(Value::Str(s)) => s,
                _ => ErbStr::empty(),
            };
            let idx = (caller.str_base + frame.ret_dst) as usize;
            let Some(slot) = self.locals_str.get_mut(idx) else {
                let e = self.exec_error(ExecErrorKind::InvalidOperand, "return dst out of range");
                return self.fail(e);
            };
            *slot = Some(s);
            return Ok(());
        }
        let v = match value {
            Some(Value::Int(v)) => v,
            Some(Value::Str(_)) | Some(Value::Real(_)) => 0,
            None => return Ok(()),
        };
        if frame.ret_dst >= caller.int_len {
            let e = self.exec_error(ExecErrorKind::InvalidOperand, "return dst out of range");
            return self.fail(e);
        }
        let idx = (caller.int_base + frame.ret_dst) as usize;
        let Some(slot) = self.locals_int.get_mut(idx) else {
            let e = self.exec_error(ExecErrorKind::InvalidOperand, "return dst out of range");
            return self.fail(e);
        };
        *slot = v;
        Ok(())
    }

    /// RETURN：弹帧、释放变量记账、回写调用者 ret_dst。
    /// 返回 `Some(yield_kind)` 表示顶层返回（run 据此产出 StepOutcome）。
    pub(crate) fn do_return(&mut self, value: Option<Value>) -> Result<Option<YieldKind>, CallError> {
        let frame = self.pop_released_frame()?;
        self.latch_float_result(&value);
        if let Some(caller) = self.frames.last().copied() {
            self.write_return_value(&frame, &caller, value)?;
            return Ok(None);
        }

        // 顶层返回：浮点值已由 latch_float_result 落入 float_result；long 结果保持 0。
        self.phase = Phase::Returned;
        let (has_value, int) = match value {
            Some(Value::Int(v)) => (true, v),
            Some(_) => (true, 0),
            None => (false, 0),
        };
        Ok(Some(YieldKind::Returned { has_value, int }))
    }

    /// M3d：表达式内用户函数调用的同步返回——弹帧、释放变量记账、截断 arena 并计数，
    /// 把返回值原样交回调用表达式（帧的 `ret_dst` 为 `NO_DST`，不回写调用者局部槽）。
    /// 无值 RETURN 按 Emuera 语义给 `Int(0)`（`#FUNCTION`）；字符串调用通道
    /// （`GETMETHS` 等 `#FUNCTIONS` 方法）按 `UserDefinedMethodTerm.cs:27-33`
    /// 的消费侧默认项给空串，而不是把 0 转成 `"0"`。Real 返回值在表达式通道里
    /// 原样保留。
    pub(crate) fn do_return_capture(&mut self, value: Option<Value>, want_str: bool) -> Result<Value, CallError> {
        let _frame = self.pop_released_frame()?;
        // W28-L2：表达式内调用的 RETURNF 也同步进 `float_result` 通道（与语句通道一致），
        // 同时把 Real 原样交回表达式求值器（`do_return_capture` 既有契约）。
        self.latch_float_result(&value);
        Ok(match value {
            Some(v) => v,
            None if want_str => Value::Str(ErbStr::empty()),
            None => Value::Int(0),
        })
    }

    /// 清空所有调用帧 arena/别名/循环/浮点局部容器（帧已弹出或 `release_frames` 后调用）。
    /// `fail` 与 `reset_call_state` 共用这一份清单，避免失败路径漏掉浮点局部与循环。
    pub(crate) fn clear_call_arenas(&mut self) {
        self.locals_int.clear();
        self.locals_str.clear();
        self.locals_float.clear();
        self.args_int.clear();
        self.args_str.clear();
        self.ref_aliases.clear();
        self.loops.clear();
    }

    /// 清空跨语句暂态：数据表、repeat 计数、等待规格/输入互斥标记、字符串预算与浮点结果。
    /// `fail` 与 `reset_call_state` 共用；`latched` 错误与 `phase` 由各自出口决定。
    pub(crate) fn clear_transient_call_state(&mut self) {
        self.clear_data_table();
        self.reset_repeat_count_best_effort();
        self.awaiting = None;
        self.wait_spec = None;
        self.input_any_value = false;
        // 上一调用停在 SKIPDISP/NOSKIP 中不得污染下一次顶层调用或失败后的重入。
        self.skip_print = false;
        self.save_skip = false;
        self.float_result = None;
        // 临时串不再累计记入 Strings 预算（见 charge_string_bytes）；永久串由 store/console 按实占归还。
    }

    /// 复位调用级状态（清帧/arena，释放变量与字符串记账；保留控制台与全局变量与统计）。
    ///
    /// W28-L4r23：跨 crate 开放给 session 的 `goto_title`——WAIT_INPUT 挂起时
    /// `phase` 仍为 [`Phase::Running`]、帧/`awaiting` 未清，不复位则下一 tick 标题泵
    /// 重入 `call_function` 撞 [`CallError::InCall`]（见 `call_function` 入口 phase 闸）。
    pub fn reset_call_state(&mut self) {
        self.release_frames();
        self.frames.clear();
        self.clear_call_arenas();
        self.clear_transient_call_state();
        self.latched = None;
        self.phase = Phase::Idle;
    }
}

/// 往调用者当前帧的 int 局部槽写一个值（`_CALL_BY_NAME` 的 TRY 命中/未命中位等）。
/// 原先 `dispatch.rs` 与 `w19_l3.rs` 各有一份逐字实现；此处收敛为单源，调用方以
/// `no_caller_msg` 保留各自缺帧时 `Internal` 文案，槽界错误统一为
/// `InvalidOperand("return dst out of range")`。
pub(crate) fn write_caller_local_int<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    dst: u32,
    value: i64,
    no_caller_msg: &'static str,
) -> Result<(), ErbError> {
    let Some(f) = e.frames.last().copied() else {
        return Err(e.exec_error(ExecErrorKind::Internal, no_caller_msg));
    };
    if dst >= f.int_len {
        return Err(e.exec_error(ExecErrorKind::InvalidOperand, "return dst out of range"));
    }
    e.locals_int[(f.int_base + dst) as usize] = value;
    Ok(())
}

/// `func_local_window` 是可选元数据：`Some(w)` 限制命名 LOCAL/LOCALS 窗口，
/// `None` 保留完整帧长；窗口大于实际帧时以帧长为界。
fn cap_local_window(window: Option<u32>, frame_len: u32) -> u32 {
    window.map_or(frame_len, |w| w.min(frame_len))
}

#[cfg(test)]
mod ref_forward_tests {
    use super::*;
    use crate::source::ProgramBuilder;
    use crate::ExecConfig;

    #[test]
    fn ref_forward_uses_exact_alias_owner_not_enclosing_span() {
        let mut b = ProgramBuilder::new();
        b.globals(4, 0);
        b.add_func(FuncMeta {
            name: "MAIN".into(), entry: 0, end: 0, local_int: 0, local_str: 0,
            arg_int: 0, arg_str: 0, int_required: 0, str_required: 0,
            int_defaults: Vec::new(), str_defaults: Vec::new(),
        });
        let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
        exec.ref_aliases.push(RefAlias {
            slot: 0, len: 4, is_str: false,
            target: RefTarget::GlobalInt(0), target_len: 4,
        });
        let frame = Frame {
            fn_id: 0, pc: 0, int_base: 10, int_len: 8, str_base: 0, str_len: 0,
            arg_int_base: 0, arg_int_len: 0, arg_str_base: 0, arg_str_len: 0,
            ret_dst: NO_DST, ret_str: false, tail_skip: 0, charged_vars: 0,
            loop_base: 0, ref_base: 0, ref_len: 1, float_base: 0, float_len: 0,
            const_int_lo: 0, const_int_hi: 0, const_str_lo: 0, const_str_hi: 0,
        };
        let private = NamedVar {
            kind: VAR_LOCAL_INT, base: 1, len: 1, rank: 0, dims: [0; 3], is_str: false,
        };
        assert_eq!(
            exec.resolve_ref_target(&frame, &private).unwrap(),
            (RefTarget::LocalInt(11), 1),
            "ordinary private slot inside the alias span must not be redirected"
        );
        let formal = NamedVar {
            kind: VAR_LOCAL_INT, base: 0, len: 4, rank: 1, dims: [4, 0, 0], is_str: false,
        };
        assert_eq!(
            exec.resolve_ref_target(&frame, &formal).unwrap(),
            (RefTarget::GlobalInt(0), 4),
            "the REF formal at the exact alias base still forwards to its caller target"
        );
    }

    #[test]
    fn local_window_caps_named_locals_and_defaults_to_full_frame() {
        assert_eq!(cap_local_window(Some(3), 8), 3, "declared window narrows private/temp-extended frame");
        assert_eq!(cap_local_window(Some(0), 8), 0, "zero window exposes no named LOCAL slots");
        assert_eq!(cap_local_window(Some(12), 8), 8, "window never exceeds allocated frame");
        assert_eq!(cap_local_window(None, 8), 8, "legacy images without window metadata keep full frame");

        let mut b = ProgramBuilder::new();
        b.globals(0, 0);
        b.add_stmt(crate::source::OP_RETURN, crate::source::Site::Return { expr: crate::source::NO_EXPR });
        let end = b.stmt_count();
        b.add_func(crate::source::FuncMeta {
            name: "MAIN".into(), entry: 0, end, local_int: 8, local_str: 4,
            arg_int: 0, arg_str: 0, int_required: 0, str_required: 0,
            int_defaults: vec![], str_defaults: vec![],
        });
        let exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
        assert_eq!(exec.image().func_local_window(0), None);
        assert_eq!(exec.local_window_len(0, 8), 8);
        let caller = Frame {
            fn_id: 0, pc: 0, int_base: 10, int_len: 8, str_base: 4, str_len: 4,
            arg_int_base: 0, arg_int_len: 0, arg_str_base: 0, arg_str_len: 0,
            ret_dst: NO_DST, ret_str: false, tail_skip: 0, charged_vars: 0,
            loop_base: 0, ref_base: 0, ref_len: 0, float_base: 0, float_len: 0,
            const_int_lo: 0, const_int_hi: 0, const_str_lo: 0, const_str_hi: 0,
        };
        let local = exec.special_local_ref_var("LOCAL", &caller).unwrap();
        assert_eq!((local.len, local.dims[0]), (8, 8));
        let locals = exec.special_local_ref_var("LOCALS", &caller).unwrap();
        assert_eq!((locals.len, locals.dims[0]), (4, 4));
    }
}
