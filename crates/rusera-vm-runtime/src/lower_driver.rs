//! Lowering 驱动域：`Lower::lower_pc`、eager `lower_program_inner` 及两路共享的
//! 数据节准备/发射辅助；规划布局统一来自 `lower_plan::plan_lowering`。

use crate::builder_tx::with_program_builder_tx;
use crate::checked_private_real_globals;
use crate::checked_slot_add;
use crate::global_static_reset_layout;
use crate::invalid;
use crate::ir_op;
use crate::plan_lowering;
use crate::program;
use crate::register_private_defaults;
use crate::source_line_at;
use crate::stmt_kind::W21Op;
use crate::summarize_func_params;
use crate::unsupported;
use crate::AdapterError;
use crate::BootMeta;
use crate::CallArgSpec;
use crate::DeferredGap;
use crate::FlatImage;
use crate::FuncMeta;
use crate::GlobalPlan;
use crate::HashMap;
use crate::Lower;
use crate::LowerCode;
use crate::LowerEmit;
use crate::LowerPlanView;
use crate::LowerProgramPlan;
use crate::LowerSink;
use crate::LowerState;
use crate::NamedVar;
use crate::NamedVarLookup;
use crate::NamedVarTable;
use crate::PendingSite;
use crate::PendingStmt;
use crate::PrivateInitTable;
use crate::PrivateSlot;
use crate::Program;
use crate::ProgramBuilder;
use crate::Site;
use crate::StmtIdx;
use crate::StmtLookup;
use crate::StrLookup;
use crate::VarDimsTable;
use crate::VarRef;
use crate::EXPR_ADD;
use crate::EXPR_ARG_ERROR;
use crate::EXPR_DIV;
use crate::EXPR_EQ;
use crate::EXPR_GE;
use crate::EXPR_GT;
use crate::EXPR_LE;
use crate::EXPR_LT;
use crate::EXPR_MOD;
use crate::EXPR_MUL;
use crate::EXPR_NE;
use crate::EXPR_NEG;
use crate::EXPR_NOT;
use crate::EXPR_REF_ARG;
use crate::EXPR_REF_ARG_VALUE;
use crate::EXPR_SUB;
use crate::INPUT_KIND_ANYVALUE;
use crate::INPUT_KIND_MOUSEKEY;
use crate::NO_DST;
use crate::NO_EXPR;
use crate::OP_ASSIGN;
use crate::OP_AWAIT;
use crate::OP_CALL_BY_NAME;
use crate::OP_CALL_TYPED;
use crate::OP_CALL_TYPED_TRY;
use crate::OP_GAP;
use crate::OP_JUMP;
use crate::OP_JUMP_IF_FALSE;
use crate::OP_NOP;
use crate::OP_PRINT;
use crate::OP_PRINTV;
use crate::OP_RETURN;
use crate::OP_WAIT_INPUT;
use crate::VAR_GLOBAL_INT;
use crate::VAR_GLOBAL_STR;
use crate::VAR_LOCAL_FLOAT;
use crate::VAR_LOCAL_INT;
use crate::VAR_LOCAL_STR;

/// `call_args` 在 IR 解码阶段按 pc 排序；每个调用点用 O(log n) 定位，避免大程序
/// 对几十万调用点逐条线性扫描。
fn call_site_at<'a>(
    sites: &'a [program::CallSite<'a>],
    pc: u32,
) -> Option<&'a program::CallSite<'a>> {
    let idx = sites.partition_point(|site| site.pc < pc);
    sites.get(idx).filter(|site| site.pc == pc)
}

impl<'a, 'b> Lower<'a, 'b, ProgramBuilder> {
    /// L05-P4-5: one eager opcode-lowering commit unit. The closure funnels all
    /// `?`/early-`return Err` paths through one rollback; `Ok` commits once.
    fn transact<T>(
        &mut self,
        body: impl FnOnce(&mut Self) -> Result<T, AdapterError>,
    ) -> Result<T, AdapterError> {
        let mark = self.emit.b.checkpoint();
        match body(self) {
            Ok(value) => {
                self.emit.b.commit(mark);
                Ok(value)
            }
            Err(error) => {
                self.emit.b.rollback_to(mark);
                Err(error)
            }
        }
    }
}

impl<'a, 'b, B: LowerSink> Lower<'a, 'b, B> {
    pub(super) fn lower_pc(&mut self, pc: usize) -> Result<Vec<PendingStmt>, AdapterError> {
        let prog = self.code.prog;
        let pcu = pc as u32;
        let code_len = self.code.code_len;
        let inst = &prog.code[pc];
        let (op, a, b, c) = (inst.op, inst.a, inst.b, inst.c);
        let mut out: Vec<PendingStmt> = Vec::new();
        // 生产 erbc 里 29..=197 是「marker + 语句池下标」，参数在 StmtPool 段；
        // 无语句池的裸 opcode 内存程序（link→ir→runtime 内存 e2e / 合成夹具）只对
        // 零参交互 opcode 走下面的直降兜底，带参族仍委托 lower_stmt 池路径。
        let has_stmt_pool = prog.stmts.is_some();

        let rel_target = |rel: i64| -> Result<u32, AdapterError> {
            let t = pc as i64 + 1 + rel;
            if t < 0 || t > code_len as i64 {
                return invalid(
                    pcu,
                    format!("branch target {t} out of range 0..={code_len}"),
                );
            }
            Ok(t as u32)
        };

        match op {
            ir_op::NOP => {
                out.push(PendingStmt {
                    op: OP_NOP,
                    site: PendingSite::None,
                });
            }
            ir_op::SET_INT | ir_op::SET_STR => {
                // _SET_INT a=slot b=constant pool index ; _SET_STR a=slot b=string pool index
                let is_str = op == ir_op::SET_STR;
                let dst = if is_str {
                    self.temp_str(a, pcu)?
                } else {
                    self.temp_int(a, pcu)?
                };
                let value =
                    if is_str {
                        let s =
                            prog.strings
                                .get(b as usize)
                                .ok_or_else(|| AdapterError::Invalid {
                                    pc: pcu,
                                    what: format!("string pool index {b} out of range"),
                                })?;
                        self.emit.b.str_const(s.as_ref())
                    } else {
                        let v = *prog.constants.get(b as usize).ok_or_else(|| {
                            AdapterError::Invalid {
                                pc: pcu,
                                what: format!("constant pool index {b} out of range"),
                            }
                        })?;
                        self.emit.b.int_const(v)
                    };
                out.push(PendingStmt {
                    op: OP_ASSIGN,
                    site: PendingSite::Assign { dst, expr: value },
                });
            }
            ir_op::MOV_INT | ir_op::MOV_STR => {
                let is_str = op == ir_op::MOV_STR;
                let dst = if is_str {
                    self.temp_str(a, pcu)?
                } else {
                    self.temp_int(a, pcu)?
                };
                let src = if is_str {
                    self.temp_str(b, pcu)?
                } else {
                    self.temp_int(b, pcu)?
                };
                let expr = self.emit.b.var_expr(src);
                out.push(PendingStmt {
                    op: OP_ASSIGN,
                    site: PendingSite::Assign { dst, expr },
                });
            }
            ir_op::ADD..=ir_op::MOD => {
                let kind = match op {
                    ir_op::ADD => EXPR_ADD,
                    ir_op::SUB => EXPR_SUB,
                    ir_op::MUL => EXPR_MUL,
                    ir_op::DIV => EXPR_DIV,
                    _ => EXPR_MOD,
                };
                let dst = self.temp_int(a, pcu)?;
                let le = self.emit.b.var_expr(self.temp_int(b, pcu)?);
                let re = self.emit.b.var_expr(self.temp_int(c, pcu)?);
                let expr = self.emit.b.binary(kind, le, re);
                out.push(PendingStmt {
                    op: OP_ASSIGN,
                    site: PendingSite::Assign { dst, expr },
                });
            }
            ir_op::NEG => {
                let dst = self.temp_int(a, pcu)?;
                let inner = self.emit.b.var_expr(self.temp_int(b, pcu)?);
                let expr = self.emit.b.unary(EXPR_NEG, inner);
                out.push(PendingStmt {
                    op: OP_ASSIGN,
                    site: PendingSite::Assign { dst, expr },
                });
            }
            ir_op::EQ..=ir_op::GE => {
                let kind = match op {
                    ir_op::EQ => EXPR_EQ,
                    ir_op::NE => EXPR_NE,
                    ir_op::LT => EXPR_LT,
                    ir_op::LE => EXPR_LE,
                    ir_op::GT => EXPR_GT,
                    _ => EXPR_GE,
                };
                let dst = self.temp_int(a, pcu)?;
                let le = self.emit.b.var_expr(self.temp_int(b, pcu)?);
                let re = self.emit.b.var_expr(self.temp_int(c, pcu)?);
                let expr = self.emit.b.binary(kind, le, re);
                out.push(PendingStmt {
                    op: OP_ASSIGN,
                    site: PendingSite::Assign { dst, expr },
                });
            }
            ir_op::NOT => {
                let dst = self.temp_int(a, pcu)?;
                let inner = self.emit.b.var_expr(self.temp_int(b, pcu)?);
                let expr = self.emit.b.unary(EXPR_NOT, inner);
                out.push(PendingStmt {
                    op: OP_ASSIGN,
                    site: PendingSite::Assign { dst, expr },
                });
            }
            ir_op::JUMP => {
                // _JUMP a: pc = pc + 1 + a
                let t = rel_target(a as i64)?;
                out.push(PendingStmt {
                    op: OP_JUMP,
                    site: PendingSite::Jump { target: t },
                });
            }
            ir_op::JUMP_IF_FALSE => {
                // _JUMP_IF_FALSE a,b: if getInt(a) == 0 pc = pc + 1 + b
                let expr = self.emit.b.var_expr(self.temp_int(a, pcu)?);
                let t = rel_target(b as i64)?;
                out.push(PendingStmt {
                    op: OP_JUMP_IF_FALSE,
                    site: PendingSite::JumpIfFalse { expr, target: t },
                });
            }
            ir_op::JUMP_IF_TRUE => {
                // _JUMP_IF_TRUE a,b: if getInt(a) != 0 pc = pc + 1 + b
                let v = self.emit.b.var_expr(self.temp_int(a, pcu)?);
                let not = self.emit.b.unary(EXPR_NOT, v);
                let t = rel_target(b as i64)?;
                out.push(PendingStmt {
                    op: OP_JUMP_IF_FALSE,
                    site: PendingSite::JumpIfFalse {
                        expr: not,
                        target: t,
                    },
                });
                out.push(PendingStmt {
                    op: OP_JUMP,
                    site: PendingSite::Jump { target: pcu + 1 },
                });
            }
            ir_op::CALL => {
                // _CALL a=fn index, b=argc|flags, c=ret dst slot (-1 = NONE)
                // 标记位锚：`OpcodeTable.kt:846-885`（JUMP_FLAG / CALLF_FLAG / STR_RET_FLAG /
                // DIRECT_CALL_FLAG，ARG_COUNT_MASK = 0x07FFFFFF）。
                if a < 0 || a as usize >= prog.functions.len() {
                    return invalid(
                        pcu,
                        format!(
                            "_CALL callee index {a} out of range ({})",
                            prog.functions.len()
                        ),
                    );
                }
                if let Some(reason) = &self.plan.fn_params[a as usize].unsupported {
                    return unsupported(pcu, format!("_CALL rejected: {reason}"));
                }
                let b_u = (b as u32) as i64;
                let argc_raw = b_u & 0x07FF_FFFF;
                let flags = b_u & !0x07FF_FFFF;
                let ret_str = flags & 0x1000_0000 != 0;
                let is_jump = flags & 0x4000_0000 != 0;
                // W19-L3 P0-5：bit31 = TRY 标志（TRYCALL 族，443 处静态最大单项）。
                // 静态已解析目标运行期惰性（Kotlin Vm.kt:2179-2201 不读 bit31）；
                // exec 侧仅对越界未定义被调做吞掉+写 0（rusera-vm-exec/src/w19_l3.rs）。
                let is_try = flags & 0x8000_0000 != 0;
                let unknown = flags & !(0x1000_0000 | 0x0800_0000 | 0x4000_0000 | 0x8000_0000);
                if unknown != 0 {
                    // CALLF(bit29) 等：按名分派/行内函数未接入。
                    return unsupported(
                        pcu,
                        format!("_CALL flags 0x{:x} not mapped in exec runtime", flags),
                    );
                }
                // DIRECT_CALL_FLAG：a 已是最终物理入口下标，flat 层直接以 FnId = a 寻址，无需再分派。
                if argc_raw > u16::MAX as i64 {
                    return unsupported(
                        pcu,
                        format!("_CALL argument count {argc_raw} out of range"),
                    );
                }
                let argc = argc_raw as u32;
                // STR_RET（bit28）：返回值写调用方字符串临时槽（c 是 str 槽号，Vm.kt:3077/3087），
                // 否则写 int 临时槽（c 是 int 槽号）。JUMP 位（bit30）忽略 c，打尾调哨兵。
                let dst = if is_jump {
                    rusera_vm_exec::TAIL_CALL_DST
                } else if c == -1 {
                    NO_DST
                } else if ret_str {
                    match self.temp_str(c, pcu)? {
                        VarRef::LocalStr(i) => i,
                        _ => unreachable!(),
                    }
                } else {
                    match self.temp_int(c, pcu)? {
                        VarRef::LocalInt(i) => i,
                        _ => unreachable!(),
                    }
                };
                // 实参：按 position 顺序，取 call_args 元数据给出的调用方槽（bucket）。
                let mut specs: Vec<Option<&program::CallArg<'a>>> = vec![None; argc as usize];
                let meta_found = call_site_at(self.code.call_args, pcu);
                if let Some(site) = meta_found {
                    for ca in &site.args {
                        if ca.position < argc {
                            if specs[ca.position as usize].is_some() {
                                return invalid(
                                    pcu,
                                    format!("duplicate call arg position {}", ca.position),
                                );
                            }
                            specs[ca.position as usize] = Some(ca);
                        }
                    }
                }
                if meta_found.is_none()
                    && self
                        .plan
                        .fn_params
                        .get(a as usize)
                        .is_some_and(|s| s.params.iter().any(|p| p.is_ref))
                {
                    // 无 call_args 元数据就无法知道 REF 实参的变量名，保持 fail-closed。
                    return unsupported(
                        pcu,
                        "_CALL with REF formal requires call-arg metadata".to_string(),
                    );
                }
                let mut spec_start = 0u32;
                for (pos, spec) in specs.iter().enumerate() {
                    let (expr, present) = match spec {
                        Some(ca) => {
                            let formal = self
                                .plan
                                .fn_params
                                .get(a as usize)
                                .and_then(|s| s.params.get(pos));
                            let is_ref_param = formal.is_some_and(|p| p.is_ref);
                            if ca.is_float && formal.is_some() {
                                // 4.981 `Process.CalledFunction.cs:174-198` ConvertArg：
                                // 浮点实参只能进 `#DIMF` 浮点形参；被调函数带 FLOAT 私有变量
                                // 时已在前置 `fn_params[].unsupported` 被拦，走到这里形参必为
                                // 整型/字符串型 → 与 Kotlin `floatArgTypeError` 同口径在调用点
                                // 报「从浮点型转换为整型/字符串型」（C# 为装载期同类错误）。
                                let to_str = formal.is_some_and(|p| p.is_str);
                                let callee_name = &self.code.prog.functions[a as usize].name;
                                let argno = pos + 1;
                                let msg = if to_str {
                                    format!("不能将\"@{callee_name}\"的第{argno}个参数从浮点型转换为字符串型")
                                } else {
                                    format!("不能将\"@{callee_name}\"的第{argno}个参数从浮点型转换为整型")
                                };
                                let sid = self.emit.b.push_string(&msg);
                                (self.emit.b.add_expr(EXPR_ARG_ERROR, sid, 0), true)
                            } else if is_ref_param {
                                // W9-REF：REF 形参位 —— 实参只保留变量名（字符串池 id 放进 `ExprRec.a`），
                                // exec 在 `bind_ref_param` 里解析成帧级别名。非变量实参发普通值表达式，
                                // 由 exec 以「第 N 个参数必须是引用形式的变量」报错。
                                if !ca.present {
                                    (NO_EXPR, false)
                                } else if let Some(name) = &ca.name {
                                    let sid = self.emit.b.push_string(name);
                                    (self.emit.b.add_expr(EXPR_REF_ARG, sid, 0), true)
                                } else {
                                    if ca.bucket > i32::MAX as u32 {
                                        return invalid(
                                            pcu,
                                            format!("_CALL bucket {} too large", ca.bucket),
                                        );
                                    }
                                    let var = if ca.is_str {
                                        self.temp_str(ca.bucket as i32, pcu)?
                                    } else {
                                        self.temp_int(ca.bucket as i32, pcu)?
                                    };
                                    (self.emit.b.var_expr(var), true)
                                }
                            } else if ca.bucket > i32::MAX as u32 {
                                return invalid(
                                    pcu,
                                    format!("_CALL bucket {} too large", ca.bucket),
                                );
                            } else if ca.present {
                                // 普通值形参：`CallArg.name` 非空只是实参为裸变量名（Kotlin
                                // `name = (e as? VarRef)?.name` 仅服务 REF 绑定），按值语义由
                                // bucket 槽表达式求值，忽略 name。
                                let var = if ca.is_str {
                                    self.temp_str(ca.bucket as i32, pcu)?
                                } else {
                                    self.temp_int(ca.bucket as i32, pcu)?
                                };
                                (self.emit.b.var_expr(var), true)
                            } else {
                                // 省略位：不取调用方槽表达式，exec 绑定为缺省值/隐式 0、""。
                                (NO_EXPR, false)
                            }
                        }
                        None => {
                            if meta_found.is_some() {
                                return unsupported(
                                    pcu,
                                    format!("_CALL metadata missing arg position {pos} of {argc}"),
                                );
                            }
                            // 无 call_args 段时无法从位置猜出字符串/对象槽类型与实际槽号；
                            // 猜位置临时槽会把未初始化值当实参，必须显式 fail-closed。
                            return unsupported(
                                pcu,
                                format!("_CALL argc={argc} requires call-arg metadata (missing position {pos})"),
                            );
                        }
                    };
                    let sidx = self.emit.b.add_call_arg_spec(CallArgSpec { expr, present });
                    if pos == 0 {
                        spec_start = sidx;
                    }
                }
                if is_try {
                    out.push(PendingStmt {
                        op: OP_CALL_TYPED_TRY,
                        site: PendingSite::CallTypedTry {
                            callee: a as u32,
                            spec_start,
                            spec_len: argc as u16,
                            dst,
                            ret_str,
                            is_try,
                        },
                    });
                } else {
                    out.push(PendingStmt {
                        op: OP_CALL_TYPED,
                        site: PendingSite::CallTyped {
                            callee: a as u32,
                            spec_start,
                            spec_len: argc as u16,
                            dst,
                            ret_str,
                        },
                    });
                }
            }
            ir_op::CALL_BY_NAME => {
                // _CALL_BY_NAME a=name str slot, b=argc|flags, c=ret dst slot (-1 = NONE)
                // 位锚：OpcodeTable.kt:846-885（TRY/JUMP/CALLF/STR_RET 与 _CALL 同口径）。
                let b_u = (b as u32) as i64;
                let argc_raw = b_u & 0x07FF_FFFF;
                let flags = b_u & !0x07FF_FFFF;
                let is_try = flags & 0x8000_0000 != 0;
                let is_jump = flags & 0x4000_0000 != 0;
                let is_callf = flags & 0x2000_0000 != 0;
                let ret_str = flags & 0x1000_0000 != 0;
                let unknown = flags & !(0x8000_0000 | 0x4000_0000 | 0x2000_0000 | 0x1000_0000);
                if unknown != 0 {
                    return unsupported(
                        pcu,
                        format!(
                            "_CALL_BY_NAME flags 0x{:x} not mapped in exec runtime",
                            flags
                        ),
                    );
                }
                if argc_raw > u16::MAX as i64 {
                    return unsupported(
                        pcu,
                        format!("_CALL_BY_NAME argument count {argc_raw} out of range"),
                    );
                }
                let argc = argc_raw as u32;
                let name_var = self.temp_str(a, pcu)?;
                let name_expr = self.emit.b.var_expr(name_var);
                let dst = if c == -1 {
                    NO_DST
                } else if ret_str {
                    match self.temp_str(c, pcu)? {
                        VarRef::LocalStr(i) => i,
                        _ => unreachable!(),
                    }
                } else {
                    match self.temp_int(c, pcu)? {
                        VarRef::LocalInt(i) => i,
                        _ => unreachable!(),
                    }
                };
                let mut specs: Vec<Option<&program::CallArg<'a>>> = vec![None; argc as usize];
                let meta_found = call_site_at(self.code.call_args, pcu);
                if let Some(site) = meta_found {
                    for ca in &site.args {
                        if ca.position < argc {
                            if specs[ca.position as usize].is_some() {
                                return invalid(
                                    pcu,
                                    format!("duplicate call arg position {}", ca.position),
                                );
                            }
                            specs[ca.position as usize] = Some(ca);
                        }
                    }
                }
                let mut spec_start = 0u32;
                for (pos, spec) in specs.iter().enumerate() {
                    let (expr, present) = match spec {
                        Some(ca) => {
                            if ca.is_float {
                                return unsupported(
                                    pcu,
                                    "_CALL_BY_NAME float argument not mapped in M0 runtime"
                                        .to_string(),
                                );
                            }
                            if ca.bucket > i32::MAX as u32 {
                                return invalid(
                                    pcu,
                                    format!("_CALL_BY_NAME bucket {} too large", ca.bucket),
                                );
                            }
                            if ca.present {
                                let var = if ca.is_str {
                                    self.temp_str(ca.bucket as i32, pcu)?
                                } else {
                                    self.temp_int(ca.bucket as i32, pcu)?
                                };
                                let value_expr = self.emit.b.var_expr(var);
                                if let Some(actual_name) = &ca.name {
                                    // 被调函数运行期才解析：同时保留变量名（REF 形参走绑定）
                                    // 与按值临时槽表达式（非 REF 形参求值）。
                                    let sid = self.emit.b.push_string(actual_name);
                                    (
                                        self.emit.b.add_expr(EXPR_REF_ARG_VALUE, sid, value_expr),
                                        true,
                                    )
                                } else {
                                    (value_expr, true)
                                }
                            } else {
                                (NO_EXPR, false)
                            }
                        }
                        None => {
                            if meta_found.is_some() {
                                return unsupported(
                                    pcu,
                                    format!("_CALL_BY_NAME metadata missing arg position {pos} of {argc}"),
                                );
                            }
                            return unsupported(
                                pcu,
                                "_CALL_BY_NAME without call-arg metadata".to_string(),
                            );
                        }
                    };
                    let sidx = self.emit.b.add_call_arg_spec(CallArgSpec { expr, present });
                    if pos == 0 {
                        spec_start = sidx;
                    }
                }
                out.push(PendingStmt {
                    op: OP_CALL_BY_NAME,
                    site: PendingSite::CallByName {
                        name: name_expr,
                        spec_start,
                        spec_len: argc as u16,
                        dst,
                        ret_str,
                        is_try,
                        is_callf,
                        is_jump,
                    },
                });
            }
            ir_op::RET => {
                // _RET a: a == NONE -> 0 else getInt(a)
                let expr = if a == -1 {
                    self.emit.b.int_const(0)
                } else {
                    self.emit.b.var_expr(self.temp_int(a, pcu)?)
                };
                out.push(PendingStmt {
                    op: OP_RETURN,
                    site: PendingSite::Return { expr },
                });
            }
            ir_op::PRINT_INT => {
                let e = self.emit.b.var_expr(self.temp_int(a, pcu)?);
                out.push(PendingStmt {
                    op: OP_PRINTV,
                    site: PendingSite::PrintValue {
                        expr: e,
                        newline: (b & 1) != 0,
                        wait: false,
                    },
                });
            }
            ir_op::PRINT_STR => {
                let e = self.emit.b.var_expr(self.temp_str(a, pcu)?);
                out.push(PendingStmt {
                    op: OP_PRINTV,
                    site: PendingSite::PrintValue {
                        expr: e,
                        newline: (b & 1) != 0,
                        wait: false,
                    },
                });
            }
            ir_op::PRINT_LITERAL => {
                let s = prog
                    .strings
                    .get(a as usize)
                    .ok_or_else(|| AdapterError::Invalid {
                        pc: pcu,
                        what: format!("string pool index {a} out of range"),
                    })?;
                let form = self.emit.b.literal_form(s.as_ref());
                out.push(PendingStmt {
                    op: OP_PRINT,
                    site: PendingSite::Print {
                        form,
                        newline: (b & 1) != 0,
                        wait: false,
                    },
                });
            }
            ir_op::EVAL_INT => {
                let expr = self.lower_expr_root(a as u32, pcu)?;
                let dst = self.temp_int(b, pcu)?;
                out.push(PendingStmt {
                    op: OP_ASSIGN,
                    site: PendingSite::Assign { dst, expr },
                });
            }
            ir_op::EVAL_STR => {
                let expr = self.lower_expr_root(a as u32, pcu)?;
                let dst = self.temp_str(b, pcu)?;
                out.push(PendingStmt {
                    op: OP_ASSIGN,
                    site: PendingSite::Assign { dst, expr },
                });
            }
            ir_op::EVAL_INT_JZ => {
                // _EVAL_INT_JZ a=expr root, b=slot, c=rel
                let expr = self.lower_expr_root(a as u32, pcu)?;
                let dst = self.temp_int(b, pcu)?;
                out.push(PendingStmt {
                    op: OP_ASSIGN,
                    site: PendingSite::Assign { dst, expr },
                });
                let cond = self.emit.b.var_expr(dst);
                let t = rel_target(c as i64)?;
                out.push(PendingStmt {
                    op: OP_JUMP_IF_FALSE,
                    site: PendingSite::JumpIfFalse {
                        expr: cond,
                        target: t,
                    },
                });
            }
            ir_op::LT_JZ => {
                // _LT_JZ a,b,c: if getInt(a) < getInt(b) fallthrough else jump
                let le = self.emit.b.var_expr(self.temp_int(a, pcu)?);
                let re = self.emit.b.var_expr(self.temp_int(b, pcu)?);
                let cmp = self.emit.b.binary(EXPR_LT, le, re);
                let t = rel_target(c as i64)?;
                // exec `JumpIfFalse` 在表达式为假时跳转；Kotlin `_LT_JZ` 在 a<b 时落下一 pc，
                // 否则跳 pc+1+c —— 所以直接传 `a<b`，不能取反。
                out.push(PendingStmt {
                    op: OP_JUMP_IF_FALSE,
                    site: PendingSite::JumpIfFalse {
                        expr: cmp,
                        target: t,
                    },
                });
            }
            ir_op::GT_JZ => {
                // _GT_JZ a,b,c: if getInt(a) > getInt(b) fallthrough else jump
                let le = self.emit.b.var_expr(self.temp_int(a, pcu)?);
                let re = self.emit.b.var_expr(self.temp_int(b, pcu)?);
                let cmp = self.emit.b.binary(EXPR_GT, le, re);
                let t = rel_target(c as i64)?;
                out.push(PendingStmt {
                    op: OP_JUMP_IF_FALSE,
                    site: PendingSite::JumpIfFalse {
                        expr: cmp,
                        target: t,
                    },
                });
            }
            ir_op::RETS => {
                // `_RETS a`（编译器扩展 `_CALL` STR_RET 的字符串返回通道，
                // OpcodeTable.kt:565 `_RETS = 201`；Vm.kt:2425-2455）：
                // a = 被调帧内字符串槽（NONE ⇒ null ⇒ 调用者得 ""），
                // 由 `Site::Return { Value::Str }` 交给 do_return 按调用位 ret_str 写回。
                let expr = if a == -1 {
                    NO_EXPR
                } else {
                    self.emit.b.var_expr(self.temp_str(a, pcu)?)
                };
                out.push(PendingStmt {
                    op: OP_RETURN,
                    site: PendingSite::Return { expr },
                });
            }
            ir_op::CALL_STR => {
                // `_CALL_STR`（编译器扩展，tools/erbcc-rs/src/family.rs:7434-7464）：
                // TRYCALLSTR/TRYCCALLSTR 把整串「函数名(实参)」留到运行期解析，只发射单条
                // 245；**不发射实参求值、不登记 callArgs**（运行期由 exec kind13 解析串内
                // 字面量实参并经 Action::CallTyped 投递，对齐 _CALL_BY_NAME）。
                // 操作数（family.rs:7447-7456 + Kotlin Vm.kt:2286-2296）：
                // a=名字串温度槽；b=bit31 TRY | bit30 JUMP（低位不解释 argc）；
                // c=非 TRYC 时 NONE(-1)，TRYCCALLSTR 时为「是否真调用」命中标志 int 槽。
                // 命中槽经 temp_int 映射进 Site::W21L4.dst，并在 d 置 W22_CALL_STR_HIT_DST
                // 位供 exec 区分「TRYC 命中标志」与普通返回槽；flags 原样留在 d 高位。
                const W22_CALL_STR_HIT_DST: u32 = 0x2;
                let b_u = b as u32;
                let (dst, has_hit) = if c == -1 {
                    (VarRef::GlobalInt(0), false)
                } else {
                    (self.temp_int(c, pcu)?, true)
                };
                let mut d = b_u;
                if has_hit {
                    d |= W22_CALL_STR_HIT_DST;
                }
                let name_expr = self.emit.b.var_expr(self.temp_str(a, pcu)?);
                out.push(
                    W21Op::CallStr {
                        name: name_expr,
                        flags: d,
                        hit_dst: dst,
                    }
                    .into(),
                );
            }
            // 无语句池裸 opcode 直降（仅零参形态；语义与 lower_stmt 同名臂逐字对齐，
            // opcode 数值锚 rusera-vm-tables/src/generated/opcodes.rs）。有池时这些臂
            // 被 guard 跳过，统一走 lower_stmt 以保留 time/def/标签等池内参数。
            ir_op::WAIT if !has_stmt_pool => {
                // WAIT：回车确认（Kotlin StatementExecutor.kt:700-716；lower_stmt.rs WAIT 臂）。
                out.push(PendingStmt {
                    op: OP_WAIT_INPUT,
                    site: PendingSite::WaitInput {
                        spec: Some(rusera_vm_exec::WaitSpec::EnterKey {
                            stop_mes_skip: false,
                        }),
                    },
                });
            }
            ir_op::WAITANYKEY if !has_stmt_pool => {
                // WAITANYKEY：任意键（StatementExecutor.kt:719-724）。
                out.push(PendingStmt {
                    op: OP_WAIT_INPUT,
                    site: PendingSite::WaitInput {
                        spec: Some(rusera_vm_exec::WaitSpec::AnyKey),
                    },
                });
            }
            ir_op::INPUTANY if !has_stmt_pool => {
                // INPUTANY：任意值输入，无 time/def（StatementExecutor.kt:781-792）。
                out.push(PendingStmt {
                    op: OP_WAIT_INPUT,
                    site: PendingSite::Input {
                        kind: INPUT_KIND_ANYVALUE,
                        time: NO_EXPR,
                        def: NO_EXPR,
                    },
                });
            }
            ir_op::INPUTMOUSEKEY if !has_stmt_pool => {
                // INPUTMOUSEKEY：鼠标键输入，无超时（StatementExecutor.kt:794-808；超时在池 ArgBody）。
                out.push(PendingStmt {
                    op: OP_WAIT_INPUT,
                    site: PendingSite::Input {
                        kind: INPUT_KIND_MOUSEKEY,
                        time: NO_EXPR,
                        def: NO_EXPR,
                    },
                });
            }
            ir_op::AWAIT if !has_stmt_pool => {
                // AWAIT：可选毫秒表达式缺省（NO_EXPR）；池形态由 lower_stmt AWAIT 臂取参。
                out.push(PendingStmt {
                    op: OP_AWAIT,
                    site: PendingSite::Await { expr: NO_EXPR },
                });
            }
            crate::STMT_MARKER_MIN..=crate::STMT_MARKER_MAX => {
                let stmts = self.lower_stmt(a as u32, pcu)?;
                out.extend(stmts);
            }
            other => {
                let owner = self
                    .code
                    .pc_owner
                    .get(pc as usize)
                    .copied()
                    .unwrap_or(u32::MAX);
                let fname: String = if owner != u32::MAX {
                    self.code.prog.functions[owner as usize].name.to_string()
                } else {
                    "?".to_string()
                };
                return unsupported(pcu, format!("instruction opcode {other} at pc {pc} not mapped in M0 runtime [fn {fname} a={a} b={b} c={c}]"));
            }
        }
        Ok(out)
    }
}

/// W29：把 PRINTDATA/STRDATA 的配对数据块（DATA/DATAFORM/DATALIST..ENDLIST，直到 ENDDATA）
/// 收成挂在 consumer 语句上的静态节，并把数据行降为 NOP（C# ErbLoader.cs:1466-1499 /
/// 1495-1509：dataList 静态挂函数、consumer `JumpTo=ENDDATA` 跳过数据行）。
/// 返回 `(erbc pc, consumer 在该 pc 的 pending 下标, groups)`。
pub(super) struct PendingDataSection {
    pub pc: u32,
    pub pos: usize,
    pub groups: Vec<Vec<rusera_vm_exec::DataItem>>,
}

fn stmt_name<'a>(
    code: &[rusera_vm_ir::program::Inst],
    stmts: StmtLookup<'a>,
    sstr: StrLookup<'a>,
    pc: usize,
) -> Option<&'a str> {
    let inst = code.get(pc)?;
    if !crate::is_stmt_marker_opcode(inst.op) || inst.a < 0 {
        return None;
    }
    let st = stmts.get(inst.a as u32)?;
    sstr.get(st.code as usize)
}

pub(super) fn prepare_data_sections(
    code: &[rusera_vm_ir::program::Inst],
    stmts: StmtLookup<'_>,
    sstr: StrLookup<'_>,
    pc_base: u32,
    lo_idx: usize,
    hi_idx: usize,
    pending: &mut [Vec<PendingStmt>],
) -> Vec<PendingDataSection> {
    let lo = lo_idx.min(pending.len());
    let hi = hi_idx.min(pending.len());
    let name_at = |idx: usize| stmt_name(code, stmts, sstr, (pc_base as usize + idx) as usize);
    let mut out = Vec::new();
    let nop = || {
        vec![PendingStmt {
            op: OP_NOP,
            site: PendingSite::None,
        }]
    };
    let mut k = lo;
    while k < hi {
        let consumer_pos = pending[k].iter().position(|ps| {
            matches!(
                &ps.site,
                PendingSite::PrintData { .. } | PendingSite::StrData { .. }
            )
        });
        let Some(pos) = consumer_pos else {
            k += 1;
            continue;
        };
        let mut groups: Vec<Vec<rusera_vm_exec::DataItem>> = Vec::new();
        let mut cur: Option<Vec<rusera_vm_exec::DataItem>> = None;
        let mut consumed: Vec<usize> = Vec::new();
        let mut m = k + 1;
        let mut saw_end = false;
        while m < hi {
            match name_at(m) {
                Some("DATA" | "DATAFORM") => {
                    let item = pending[m].iter().find_map(|ps| match &ps.site {
                        PendingSite::Data { expr } => Some(rusera_vm_exec::DataItem::Expr(*expr)),
                        _ => None,
                    });
                    if let Some(it) = item {
                        match &mut cur {
                            Some(c) => c.push(it),
                            None => groups.push(vec![it]),
                        }
                    }
                    consumed.push(m);
                }
                Some("DATALIST") => {
                    cur = Some(Vec::new());
                    consumed.push(m);
                }
                Some("ENDLIST") => {
                    groups.push(cur.take().unwrap_or_default());
                    consumed.push(m);
                }
                Some("ENDDATA") => {
                    consumed.push(m);
                    m += 1;
                    saw_end = true;
                    break;
                }
                _ => break,
            }
            m += 1;
        }
        // 合成夹具/旧脚本存在「DATALIST..ENDLIST 在 PRINTDATA 之前」的写法：块内没有
        // consumer 之后的数据行时不挂静态节、不改写数据行，保留运行期 data_table 旧路径。
        if groups.iter().any(|g| !g.is_empty()) {
            for idx in consumed {
                pending[idx] = nop();
            }
            out.push(PendingDataSection {
                pc: pc_base + k as u32,
                pos,
                groups,
            });
            k = if saw_end { m } else { k + 1 };
        } else {
            k += 1;
        }
    }
    out
}

/// 严格模式：任何未映射构造立即 `Err(AdapterError::Unsupported)`。
pub(super) fn lower_program<'a>(
    prog: &'a Program<'a>,
    call_args: &'a [program::CallSite<'a>],
    image_funcs: Option<&'a [rusera_vm_ir::FuncMeta]>,
    meta: Option<&'a BootMeta>,
) -> Result<FlatImage, AdapterError> {
    Ok(lower_program_inner(prog, call_args, image_funcs, meta, false, None)?.0)
}

/// 降级主流程。`deferred=true` 时每个未映射 pc 放一条 fail-closed 哨兵语句
/// （op 255），并在返回值里记录 `DeferredGap`；结构错误（`Invalid`）始终硬失败。
pub(super) fn lower_program_inner<'a>(
    prog: &'a Program<'a>,
    call_args: &'a [program::CallSite<'a>],
    image_funcs: Option<&'a [rusera_vm_ir::FuncMeta]>,
    meta: Option<&'a BootMeta>,
    deferred: bool,
    // W28-L3 r25：eager/对拍路径的可选真实 seed plan；`None` 保持旧空 seed 行为。
    global_plan_override: Option<GlobalPlan>,
) -> Result<
    (
        FlatImage,
        Vec<DeferredGap>,
        VarDimsTable,
        PrivateInitTable,
        Vec<u32>,
    ),
    AdapterError,
> {
    // 与 lazy 共用唯一规划器；eager 仅借用布局做全量发射，不重复预扫描/槽位分配。
    let LowerProgramPlan {
        epool,
        sarena,
        sstr,
        stmts: stmts_view,
        tbase,
        result_slots,
        count_base,
        count_slots,
        code_len,
        entries,
        ends,
        pc_owner,
        private,
        dim_owners,
        global_plan,
        var_dims,
        private_init,
        global_int_base,
        global_str_base,
        global_total_int,
        global_total_str,
        sys_names,
        func_by_upper,
        lookup,
    } = plan_lowering(prog, meta, global_plan_override, None, None)?;
    let private = &private;
    let pc_owner = pc_owner.as_slice();
    let global_plan = &global_plan;
    let sys_names = &sys_names;
    let func_by_upper = &func_by_upper;
    let mut builder = ProgramBuilder::new();
    // Function-parameter/default probing is one commit unit: `parse_param_defaults`
    // may append expression records before a later default rejects the program.
    let fn_params = with_program_builder_tx(&mut builder, |builder| {
        let fn_params = summarize_func_params(
            prog,
            image_funcs,
            meta,
            lookup.as_ref(),
            private,
            Some(&dim_owners),
            builder,
        )?;
        register_private_defaults(builder, private);
        Ok::<_, AdapterError>(fn_params)
    })?;
    let code_len_usize = prog.code.len();
    let local_windows = vec![tbase; prog.functions.len()];
    let mut lower = Lower {
        code: LowerCode {
            prog,
            call_args,
            epool,
            sarena,
            sstr,
            stmts: stmts_view,
            code_len,
            pc_owner,
        },
        plan: LowerPlanView {
            tbase,
            result_slots,
            count_base,
            count_slots,
            private,
            fn_params: &fn_params,
            func_by_upper,
            sys_names,
            globals: global_plan,
            global_int_base,
            global_str_base,
            private_static_real_base: private.static_real_base,
        },
        emit: LowerEmit { b: &mut builder },
        state: LowerState { expr_depth: 0 },
    };

    // 先降级每条 erbc 指令，再按 base 映射物化跳转。
    // deferred 模式下 Unsupported 落哨兵 op（255）；Invalid 仍立即返回。
    let mut pending: Vec<Vec<PendingStmt>> = Vec::with_capacity(code_len_usize);
    let mut gap_by_pc: HashMap<u32, String> = HashMap::new();
    for pc in 0..code_len_usize {
        match lower.transact(|lower| lower.lower_pc(pc)) {
            Ok(stmts) => pending.push(stmts),
            Err(AdapterError::Unsupported { what, .. }) if deferred => {
                gap_by_pc.insert(pc as u32, what);
                pending.push(vec![PendingStmt {
                    op: OP_GAP,
                    site: PendingSite::None,
                }]);
            }
            Err(e) => return Err(e),
        }
    }
    // End `Lower`'s mutable borrow of `builder`; materialization/finalization
    // below own the builder directly and run each commit unit transactionally.
    drop(lower);
    // 含 REF/具名形参的函数：exec 没有帧级引用/具名绑定，入口语句落 fail-closed 哨兵
    // （任何按名/表达式/动态调用一进函数就报 unsupported，不会把引用形参误当值实参跑）。
    for (fi, summary) in fn_params.iter().enumerate() {
        if let Some(reason) = &summary.unsupported {
            let ep = entries[fi];
            gap_by_pc.entry(ep).or_insert_with(|| reason.clone());
            pending[ep as usize] = vec![PendingStmt {
                op: OP_GAP,
                site: PendingSite::None,
            }];
        }
    }
    // W29：按函数收集 PRINTDATA/STRDATA 静态数据节（数据行落 NOP）。
    let mut sections: HashMap<(u32, usize), Vec<Vec<rusera_vm_exec::DataItem>>> = HashMap::new();
    for fi in 0..prog.functions.len() {
        let ep = entries[fi];
        let end_pc = ends[fi];
        for sec in prepare_data_sections(
            &prog.code,
            stmts_view,
            sstr,
            0,
            ep as usize,
            end_pc as usize,
            &mut pending,
        ) {
            sections.insert((sec.pc, sec.pos), sec.groups);
        }
    }
    let mut base: Vec<u32> = vec![0; code_len_usize + 1];
    let mut total: u64 = 0;
    for pc in 0..code_len_usize {
        base[pc] = u32::try_from(total).map_err(|_| AdapterError::Invalid {
            pc: pc as u32,
            what: "exec statement count overflow".into(),
        })?;
        total += pending[pc].len() as u64;
    }
    base[code_len_usize] = u32::try_from(total).map_err(|_| AdapterError::Invalid {
        pc: code_len,
        what: "exec statement count overflow".into(),
    })?;

    let resolve_target = |target: u32, pc: u32| -> Result<StmtIdx, AdapterError> {
        base.get(target as usize)
            .copied()
            .ok_or_else(|| AdapterError::Invalid {
                pc,
                what: format!("jump target pc {target} out of range 0..={code_len}"),
            })
    };

    let mut emitted: u32 = 0;
    let mut deferred_gaps: Vec<DeferredGap> = Vec::new();
    for pc in 0..code_len_usize {
        let pcu = pc as u32;
        let gap_what = gap_by_pc.remove(&pcu);
        let source_line = source_line_at(&prog.code, stmts_view, pcu);
        for (j, ps) in pending[pc].iter().enumerate() {
            let wait_spec = match &ps.site {
                PendingSite::WaitInput { spec } => spec.clone(),
                _ => None,
            };
            // One materialized exec statement is one commit unit. A site builder
            // may append (e.g. PRINT_IMG parts) before rejecting its operands;
            // rollback removes those side-table entries and any op/site record.
            let idx = with_program_builder_tx(&mut builder, |builder| {
                let site = crate::site_build::materialize_site(
                    &ps.site,
                    builder,
                    pcu,
                    |target| resolve_target(target, pcu),
                    |pc, what| AdapterError::Invalid {
                        pc,
                        what: what.into(),
                    },
                )?;
                let idx = builder.add_stmt(ps.op, site);
                if idx != emitted {
                    return invalid(
                        pcu,
                        format!("exec statement index drift: got {idx}, expected {emitted}"),
                    );
                }
                builder.set_stmt_erbc_pc(idx, pcu);
                if let Some(line) = source_line {
                    builder.set_stmt_source_line(idx, line);
                }
                if let Some(groups) = sections.remove(&(pcu, j)) {
                    builder.add_data_section(idx, groups);
                }
                if let Some(spec) = wait_spec {
                    builder.set_wait_spec(idx, spec);
                }
                Ok::<_, AdapterError>(idx)
            })?;
            if let Some(what) = gap_what.as_ref() {
                deferred_gaps.push(DeferredGap {
                    pc: pcu,
                    stmt: idx,
                    what: what.clone(),
                });
            }
            emitted += 1;
        }
    }
    // 兜底哨兵：任何跳转/落到 code_len 的路径返回 0（exec 要求跳转目标 < stmt_count）。
    with_program_builder_tx(&mut builder, |builder| {
        let sentinel = builder.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
        if sentinel != emitted {
            return invalid(
                code_len,
                format!("sentinel index drift: got {sentinel}, expected {emitted}"),
            );
        }
        Ok::<_, AdapterError>(())
    })?;
    // Function metadata, named-variable table and global layouts are one
    // finalization commit unit: any late validation `?` rolls all of them back.
    with_program_builder_tx(&mut builder, |builder| -> Result<(), AdapterError> {
        // 函数表。
        for (fi, f) in prog.functions.iter().enumerate() {
            let ep = entries[fi];
            let end_pc = ends[fi];
            let declared_count: usize = match image_funcs {
                Some(funcs) => {
                    let im = funcs.get(fi).ok_or_else(|| {
                        AdapterError::ImageMismatch(format!(
                            "function[{fi}] missing from image functions (len {})",
                            funcs.len()
                        ))
                    })?;
                    im.param_count()
                }
                None => f.arity.max(0) as usize,
            };
            // REF/具名/系统变量形参：函数表照常建（ARG/ARGS 位按桶计数；该函数入口已落
            // fail-closed 哨兵，任何调用都在入口处显式报 unsupported）。
            let summary = &fn_params[fi];
            let arg_int_count = summary.arg_int;
            let arg_str_count = summary.arg_str;
            if declared_count != (arg_int_count + arg_str_count) as usize {
                return invalid(
                ep,
                format!(
                    "function `{}` declared param_count {declared_count} disagrees with params int={arg_int_count} str={arg_str_count}",
                    f.name
                ),
            );
            }
            // 声明数组长（`VariableStore.LocalLengths.declaredLength`，`VariableStore.kt:3075-3082`；
            // `ProcessRuntime.kt:845-850`）：`max(形参个数, max(下标+1))`。稀疏形参
            // `@F(ARG, ARG:3)` 开 4 格、`@F(ARGS:2)` 开 3 格；按个数开会越界写。
            let arg_int = summary.arg_int_len;
            let arg_str = summary.arg_str_len;
            if f.arity < 0 {
                return unsupported(
                    ep,
                    format!(
                        "function `{}` negative arity {} (varargs) not mapped in M0",
                        f.name, f.arity
                    ),
                );
            }
            if f.slot_count < 0 {
                return invalid(
                    ep,
                    format!("function `{}` negative slot_count {}", f.name, f.slot_count),
                );
            }
            let temp_slots =
                tbase
                    .checked_add(f.slot_count as u32)
                    .ok_or_else(|| AdapterError::Invalid {
                        pc: ep,
                        what: format!("function `{}` local slot count overflow", f.name),
                    })?;
            let local_int = temp_slots.checked_add(private.dyn_int[fi]).ok_or_else(|| {
                AdapterError::Invalid {
                    pc: ep,
                    what: format!("function `{}` private INT slot count overflow", f.name),
                }
            })?;
            let local_str = temp_slots.checked_add(private.dyn_str[fi]).ok_or_else(|| {
                AdapterError::Invalid {
                    pc: ep,
                    what: format!("function `{}` private STR slot count overflow", f.name),
                }
            })?;
            // W20-L2 B5：私有 FLOAT 走独立帧桶，槽数由 by_func 的 is_float 绑定汇总（不含 erbc int 临时槽）。
            let local_float = crate::private_float_count(private, fi as u32);
            let fid = builder.add_func(FuncMeta {
                name: f.name.to_string(),
                entry: base[ep as usize],
                end: base[end_pc as usize],
                local_int,
                local_str,
                arg_int,
                arg_str,
                int_required: arg_int_count,
                str_required: arg_str_count,
                // 声明长 > 形参个数的稀疏尾部格（`source.rs` `validate_func` 要求
                // `defaults.len() == arg_int - int_required`；旧 `prepare_args` 填缺位用 0）。
                int_defaults: vec![0; (arg_int - arg_int_count) as usize],
                str_defaults: vec![0; (arg_str - arg_str_count) as usize],
            });
            // W20-L2 B5：私有 FLOAT 帧槽数走镜像侧表（不进 FuncMeta 字面量，避免破坏既有合成测试）。
            builder.set_func_local_float(fid, local_float);
            // A1：逐位形参绑定表（具名私有变量 / ARG:下标）与逐位缺省值。
            builder.set_func_params(fid, summary.params.clone());
            builder.set_func_param_defaults(fid, summary.defaults.clone());
        }

        // GETVAR/GETVARS：把降级期的用户变量绑定整理成运行期按名可查的表
        // （Kotlin `VariableStore.userVar` 私有当前函数→全局用户；C# `VariableEvaluator`）。
        // 未支持声明保留原因，查询点显式报错，不给假 0/空串。
        let mut named = NamedVarTable::new(result_slots, count_base, count_slots);
        for (fi, plan) in private.by_func.iter().enumerate() {
            for (name, b) in plan {
                let val = match &b.unsupported {
                    Some(reason) => {
                        NamedVarLookup::Unsupported(format!("private variable `{name}`: {reason}"))
                    }
                    None => {
                        // W20-L2 B5：私有 FLOAT 的 slot=None（独立 locals_float 桶），按 is_float 映射。
                        let mapped: Option<(u8, bool)> = if b.is_float {
                            Some((VAR_LOCAL_FLOAT, false))
                        } else {
                            b.slot.map(|slot| match slot {
                                PrivateSlot::LocalInt => (VAR_LOCAL_INT, false),
                                PrivateSlot::LocalStr => (VAR_LOCAL_STR, true),
                                PrivateSlot::GlobalInt => (VAR_GLOBAL_INT, false),
                                PrivateSlot::GlobalStr => (VAR_GLOBAL_STR, true),
                            })
                        };
                        match mapped {
                            Some((kind, is_str)) => {
                                let mut dims = [0u32; 3];
                                for (i, &d) in b.dims.iter().take(3).enumerate() {
                                    dims[i] = d;
                                }
                                NamedVarLookup::Found(NamedVar {
                                    kind,
                                    base: b.base,
                                    len: b.len,
                                    rank: b.dims.len().min(3) as u8,
                                    dims,
                                    is_str,
                                })
                            }
                            None => NamedVarLookup::Unsupported(format!(
                                "private variable `{name}` has no slot"
                            )),
                        }
                    }
                };
                named.insert_private(fi as u32, name, val);
            }
        }
        for (name, b) in global_plan.entries() {
            let val = match &b.unsupported {
                Some(reason) => {
                    NamedVarLookup::Unsupported(format!("global variable `{name}`: {reason}"))
                }
                None => {
                    let base = if b.is_str {
                        global_str_base.checked_add(b.base)
                    } else {
                        global_int_base.checked_add(b.base)
                    };
                    match base {
                        Some(base) => {
                            let mut dims = [0u32; 3];
                            for (i, &d) in b.dims.iter().take(3).enumerate() {
                                dims[i] = d;
                            }
                            NamedVarLookup::Found(NamedVar {
                                kind: if b.is_str {
                                    VAR_GLOBAL_STR
                                } else {
                                    VAR_GLOBAL_INT
                                },
                                base,
                                len: b.len,
                                rank: b.dims.len().min(3) as u8,
                                dims,
                                is_str: b.is_str,
                            })
                        }
                        None => NamedVarLookup::Unsupported(format!(
                            "global variable `{name}` slot overflow"
                        )),
                    }
                }
            };
            named.insert_global(name, val);
        }
        builder.set_named_vars(named);

        builder.globals(global_total_int, global_total_str);
        let (static_int_slots, static_int_defaults, static_str_slots, static_str_defaults) =
            global_static_reset_layout(private);
        builder.set_global_static_reset_layout(
            static_int_slots,
            static_int_defaults,
            static_str_slots,
            static_str_defaults,
        );
        builder.globals_real(checked_private_real_globals(private)?);
        builder
            .set_global_const(global_plan.global_const_intervals(global_int_base, global_str_base));
        for (rel, v) in &global_plan.int_init {
            builder.push_global_int_init(
                checked_slot_add(global_int_base, *rel, 0, "global user INT init")?,
                *v,
            );
        }
        for (rel, s) in &global_plan.str_init {
            builder.push_global_str_init(
                checked_slot_add(global_str_base, *rel, 0, "global user STR init")?,
                s.clone(),
            );
        }
        // 静态私有初值已由上方 register_private_defaults 唯一推送；不在 eager 路径重复落表。
        builder.set_block_blocks(1);
        Ok(())
    })?;
    let flat = builder.finish().map_err(AdapterError::Finish)?;
    Ok((flat, deferred_gaps, var_dims, private_init, local_windows))
}
