// 由 expr.rs 按职责拆出的 KernelExec 方法；共享上下文仍由父模块提供。
use super::*;

impl<S: FlatStmtSource> KernelExec<S> {
    // ---- 变量读写 ----

    /// 动态下标用户变量（`VarRef::DynInt/DynStr` 的 index = `dyn_vars` 记录号）：
    /// 运行时逐维求值下标表达式、校验区间并按行主序展平，解析为对应的静态平铺槽 `VarRef`。
    ///
    /// 锚：C# `VariableEvaluator.cs`（下标逐维 `getIntValue` 后按维度尺寸展平）；
    /// Kotlin `VariableStore` 的展平/越界检查（非字面量下标原先在装载期被
    /// `static_flat_index` 拒为 `Unsupported`，此处补上运行期求值路径）。
    pub(crate) fn resolve_dyn_var(
        &mut self,
        rec_id: u32,
    ) -> Result<(VarRef, Option<(i64, u64)>), ErbError> {
        let Some(rec) = self.image().dyn_var(rec_id) else {
            return Err(self.exec_error(ExecErrorKind::Internal, "dynamic variable record missing"));
        };
        // 一维单下标快路（地图逐格 `COLORCOLUMNS:COLUMN`、`CHAR:...` 等占绝大多数）：
        // 直接读唯一下标/唯一维度并展平，省去栈数组、循环与通用尾维记录。
        if rec.args_len == 1 && rec.dims_len == 1 {
            let Some(arg_e) = self.image().dyn_var_arg(rec.args_start) else {
                return Err(self.exec_error(ExecErrorKind::Internal, "dynamic variable argument missing"));
            };
            let max_depth = self.max_expr_depth();
            let coord = match self.eval_int_fast(arg_e, 0, max_depth) {
                Ok(v) => v,
                Err(()) => {
                    let v = self.eval_value(arg_e)?;
                    match value_to_i64(&v) {
                        Some(n) => n,
                        None => {
                            return Err(self.exec_error(
                                ExecErrorKind::InvalidOperand,
                                "variable index must be an integer",
                            ))
                        }
                    }
                }
            };
            let Some(dim) = self.image().dyn_var_dim(rec.dims_start) else {
                return Err(self.exec_error(ExecErrorKind::Internal, "dynamic variable dimension missing"));
            };
            if coord < 0 || coord >= dim as i64 {
                if matches!(rec.base_kind, VAR_LOCAL_INT | VAR_LOCAL_STR) {
                    let name = if rec.base_kind == VAR_LOCAL_STR { "LOCALS" } else { "LOCAL" };
                    return Err(self.code_error(&format!(
                        "数组变量\"{name}\"的第1参数({coord})超出数组范围"
                    )));
                }
                return Err(self.exec_error(ExecErrorKind::InvalidOperand, "variable index out of range"));
            }
            let slot = rec.base_slot.checked_add(coord as u32).ok_or_else(|| {
                self.exec_error(ExecErrorKind::InvalidOperand, "variable index out of range")
            })?;
            if matches!(rec.base_kind, VAR_LOCAL_INT | VAR_LOCAL_STR) {
                let is_str = rec.base_kind == VAR_LOCAL_STR;
                let alias = self
                    .frames
                    .last()
                    .filter(|f| f.ref_len != 0)
                    .and_then(|f| self.ref_alias_exact(f, rec.base_slot, is_str));
                if let Some(a) = alias {
                    let off = coord as u32;
                    if off >= a.target_len {
                        return Err(self.exec_error(
                            ExecErrorKind::InvalidOperand,
                            "ref array index out of range",
                        ));
                    }
                    return Ok((VarRef::RefElem { target: a.target, off }, Some((coord, dim as u64))));
                }
            }
            let var = match rec.base_kind {
                VAR_LOCAL_INT => VarRef::LocalInt(slot),
                VAR_LOCAL_STR => VarRef::LocalStr(slot),
                VAR_ARG_INT => VarRef::ArgInt(slot),
                VAR_ARG_STR => VarRef::ArgStr(slot),
                VAR_GLOBAL_INT => VarRef::GlobalInt(slot),
                VAR_GLOBAL_STR => VarRef::GlobalStr(slot),
                _ => {
                    return Err(self.exec_error(ExecErrorKind::Internal, "dynamic variable base kind invalid"))
                }
            };
            return Ok((var, Some((coord, dim as u64))));
        }
        let args_len = rec.args_len as usize;
        let mut stack = [0i64; 8];
        let mut heap: Vec<i64> = Vec::new();
        let indices: &mut [i64] = if args_len <= stack.len() {
            &mut stack[..args_len]
        } else {
            heap.resize(args_len, 0);
            &mut heap
        };
        let max_depth = self.max_expr_depth();
        for (i, dst) in indices.iter_mut().enumerate() {
            let Some(e) = self.image().dyn_var_arg(rec.args_start + i as u32) else {
                return Err(self.exec_error(ExecErrorKind::Internal, "dynamic variable argument missing"));
            };
            // 下标绝大多数是局部整数槽：先走无副作用整型快通道，避免每次动态下标
            // 都构造 `Value` 再回转；Real/字符串/带调用下标回落 `eval_value` 保持原语义。
            let n = match self.eval_int_fast(e, 0, max_depth) {
                Ok(v) => v,
                Err(()) => {
                    let v = self.eval_value(e)?;
                    match value_to_i64(&v) {
                        Some(n) => n,
                        None => {
                            return Err(self.exec_error(
                                ExecErrorKind::InvalidOperand,
                                "variable index must be an integer",
                            ))
                        }
                    }
                }
            };
            *dst = n;
        }
        let rank = rec.dims_len as usize;
        if indices.len() > rank.max(1) {
            return Err(self.exec_error(
                ExecErrorKind::InvalidOperand,
                "variable index rank exceeds declared rank",
            ));
        }
        // 末维运行期坐标/长度（SP_SET_ARRAY 多值连续写的剩余容量来源）；rank==0 时为 None。
        let mut last_tail: Option<(i64, u64)> = None;
        let flat: u64 = if rank == 0 {
            let n = indices.first().copied().unwrap_or(0);
            if n < 0 || n > u32::MAX as i64 {
                return Err(self.exec_error(ExecErrorKind::InvalidOperand, "variable index out of range"));
            }
            n as u64
        } else {
            let mut acc: u64 = 0;
            for d in 0..rank {
                let Some(dim) = self.image().dyn_var_dim(rec.dims_start + d as u32) else {
                    return Err(self.exec_error(ExecErrorKind::Internal, "dynamic variable dimension missing"));
                };
                let coord = indices.get(d).copied().unwrap_or(0);
                if coord < 0 || coord >= dim as i64 {
                    // 动态 LOCAL/LOCALS 的 rank=1 声明维来自 runtime `&[tbase]`：命名局部槽
                    // 窗口仅为 [0,tbase)，匿名临时槽自 tbase 起、私有局部量随其后。越界必须
                    // 作为脚本 CodeEE 显式拒绝，不能下沉到 `base_slot + flat` 静默别名到 temp/私有槽。
                    if rank == 1 && matches!(rec.base_kind, VAR_LOCAL_INT | VAR_LOCAL_STR) {
                        let name = if rec.base_kind == VAR_LOCAL_STR { "LOCALS" } else { "LOCAL" };
                        return Err(self.code_error(&format!(
                            "数组变量\"{name}\"的第1参数({coord})超出数组范围"
                        )));
                    }
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "variable index out of range"));
                }
                if d + 1 == rank {
                    last_tail = Some((coord, dim as u64));
                }
                acc = acc
                    .checked_mul(dim as u64)
                    .and_then(|x| x.checked_add(coord as u64))
                    .ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "variable index out of range"))?;
            }
            acc
        };
        if flat > u32::MAX as u64 {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "variable index out of range"));
        }
        let slot = rec
            .base_slot
            .checked_add(flat as u32)
            .ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "variable index out of range"))?;
        // W24-L1：动态下标命中本帧 REF 数组形参时，按记录保留的**形参基槽**精确归属
        // 别名，不能把 `base_slot + flat` 扁平成 `LocalStr(slot)` 再走区间首匹配：
        // 相邻动态 REF 数组形参的别名区间重叠（AA 基槽 111/len42、MAPROW_COLORS
        // 基槽 112/len42），扁平槽 `AA:01` 与 `MAPROW_COLORS:00` 同为 112，线性首匹配
        // 会把颜色行串写进字形数组。C# 每个 REF 形参按形参位置独立 SetRef
        // （ProcessState.cs:439-441），元素访问经该形参自己的 transporter 解析。
        if matches!(rec.base_kind, VAR_LOCAL_INT | VAR_LOCAL_STR) {
            let is_str = rec.base_kind == VAR_LOCAL_STR;
            let alias = self
                .frames
                .last()
                .filter(|f| f.ref_len != 0)
                .and_then(|f| self.ref_alias_exact(f, rec.base_slot, is_str));
            if let Some(a) = alias {
                let off = flat as u32;
                if off >= a.target_len {
                    return Err(self.exec_error(
                        ExecErrorKind::InvalidOperand,
                        "ref array index out of range",
                    ));
                }
                return Ok((VarRef::RefElem { target: a.target, off }, None));
            }
        }
        let var = match rec.base_kind {
            VAR_LOCAL_INT => VarRef::LocalInt(slot),
            VAR_LOCAL_STR => VarRef::LocalStr(slot),
            VAR_ARG_INT => VarRef::ArgInt(slot),
            VAR_ARG_STR => VarRef::ArgStr(slot),
            VAR_GLOBAL_INT => VarRef::GlobalInt(slot),
            VAR_GLOBAL_STR => VarRef::GlobalStr(slot),
            _ => {
                return Err(self.exec_error(ExecErrorKind::Internal, "dynamic variable base kind invalid"))
            }
        };
        Ok((var, last_tail))
    }
    /// W9-REF：把系统 store 实存 def 的线性元素偏移拆成该 def 的索引下标。
    pub(crate) fn sys_def_indices(&self, def: u32, linear: u32) -> Vec<i64> {
        let Some(d) = self.sys.def(def) else {
            return vec![linear as i64];
        };
        if d.rank == 0 {
            return Vec::new();
        }
        if d.rank == 1 {
            return vec![linear as i64];
        }
        let mut rest = linear as u64;
        let mut out = Vec::with_capacity(d.rank as usize);
        let dims = d.dims;
        for k in (0..d.rank as usize).rev() {
            let dim = dims[k].max(1) as u64;
            out.push((rest % dim) as i64);
            rest /= dim;
        }
        out.reverse();
        out
    }

    /// W9-REF：经别名目标读 INT 槽（绝对槽位 + 元素偏移）。越界显式 InvalidOperand；
    /// store 的类型/只读/预算等原始错误原样上抛，不能折叠成「下标越界」。
    pub(crate) fn ref_read_int(&mut self, target: RefTarget, off: u32) -> Result<i64, ErbError> {
        match target {
            RefTarget::LocalInt(b) => b
                .checked_add(off)
                .and_then(|i| self.locals_int.get(i as usize).copied())
                .ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "int variable index out of range")),
            RefTarget::GlobalInt(b) => {
                let i = b.checked_add(off).ok_or_else(|| {
                    self.exec_error(ExecErrorKind::InvalidOperand, "int variable index out of range")
                })?;
                self.read_int_var(VarRef::GlobalInt(i))
            }
            RefTarget::ArgInt(b) => b
                .checked_add(off)
                .and_then(|i| self.args_int.get(i as usize).copied())
                .ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "int variable index out of range")),
            RefTarget::SysInt { def, base } => {
                let idx = base.checked_add(off).ok_or_else(|| {
                    self.exec_error(ExecErrorKind::InvalidOperand, "int variable index out of range")
                })?;
                let indices = self.sys_def_indices(def, idx);
                self.read_int_sys_def(def, &indices)
            }
            _ => Err(self.exec_error(ExecErrorKind::InvalidOperand, "int variable index out of range")),
        }
    }

    /// W9-REF：经别名目标写 INT 槽；本地越界显式报错，store 错误保留原始故障。
    pub(crate) fn ref_write_int(&mut self, target: RefTarget, off: u32, v: i64) -> Result<(), ErbError> {
        if let RefTarget::SysInt { def, base } = target {
            let idx = base.checked_add(off).ok_or_else(|| {
                self.exec_error(ExecErrorKind::InvalidOperand, "int variable index out of range")
            })?;
            let indices = self.sys_def_indices(def, idx);
            return self.write_int_sys_def(def, &indices, v);
        }
        match target {
            RefTarget::LocalInt(b) => {
                let i = b.checked_add(off).ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "int variable index out of range"))?;
                let Some(s) = self.locals_int.get_mut(i as usize) else {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "int variable index out of range"));
                };
                *s = v;
            }
            RefTarget::GlobalInt(b) => {
                let i = b.checked_add(off).ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "int variable index out of range"))?;
                return self.write_int_var(VarRef::GlobalInt(i), v);
            }
            RefTarget::ArgInt(b) => {
                let i = b.checked_add(off).ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "int variable index out of range"))?;
                let Some(s) = self.args_int.get_mut(i as usize) else {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "int variable index out of range"));
                };
                *s = v;
            }
            _ => return Err(self.exec_error(ExecErrorKind::InvalidOperand, "int variable index out of range")),
        }
        Ok(())
    }

    /// W9-REF：经别名目标读 STR 槽；store 错误原样上抛。
    pub(crate) fn ref_read_str(&self, target: RefTarget, off: u32) -> Result<ErbStr, ErbError> {
        match target {
            RefTarget::LocalStr(b) => b
                .checked_add(off)
                .and_then(|i| self.locals_str.get(i as usize))
                .map(|o| o.clone().unwrap_or_else(ErbStr::empty))
                .ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "str variable index out of range")),
            RefTarget::GlobalStr(b) => b
                .checked_add(off)
                .and_then(|i| self.globals_str.get(i as usize).cloned())
                .ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "str variable index out of range")),
            RefTarget::ArgStr(b) => b
                .checked_add(off)
                .and_then(|i| self.args_str.get(i as usize).cloned())
                .ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "str variable index out of range")),
            RefTarget::SysStr { def, base } => {
                let idx = base.checked_add(off).ok_or_else(|| {
                    self.exec_error(ExecErrorKind::InvalidOperand, "str variable index out of range")
                })?;
                let indices = self.sys_def_indices(def, idx);
                self.sys.read_str(def, &indices)
            }
            _ => Err(self.exec_error(ExecErrorKind::InvalidOperand, "str variable index out of range")),
        }
    }

    /// W9-REF：经别名目标写 STR 槽；本地越界显式报错，store 错误原样上抛。
    pub(crate) fn ref_write_str(&mut self, target: RefTarget, off: u32, v: ErbStr) -> Result<(), ErbError> {
        if let RefTarget::SysStr { def, base } = target {
            let idx = base.checked_add(off).ok_or_else(|| {
                self.exec_error(ExecErrorKind::InvalidOperand, "str variable index out of range")
            })?;
            let indices = self.sys_def_indices(def, idx);
            return self.sys.write_str(def, &indices, v);
        }
        match target {
            RefTarget::LocalStr(b) => {
                let i = b.checked_add(off).ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "str variable index out of range"))?;
                let Some(s) = self.locals_str.get_mut(i as usize) else {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "str variable index out of range"));
                };
                *s = Some(v);
            }
            RefTarget::GlobalStr(b) => {
                let i = b.checked_add(off).ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "str variable index out of range"))?;
                let Some(s) = self.globals_str.get_mut(i as usize) else {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "str variable index out of range"));
                };
                *s = v;
            }
            RefTarget::ArgStr(b) => {
                let i = b.checked_add(off).ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "str variable index out of range"))?;
                let Some(s) = self.args_str.get_mut(i as usize) else {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "str variable index out of range"));
                };
                *s = v;
            }
            _ => return Err(self.exec_error(ExecErrorKind::InvalidOperand, "str variable index out of range")),
        }
        Ok(())
    }

    /// 动态下标记录的全部下标表达式是否都是无副作用整型叶子（字面量/局部/实参/全局/COUNT）。
    /// 用于允许无副作用快通道安全读取 DynInt/DynStr：即便读失败回落慢通道重算，下标求值
    /// 也不会重复任何可观察副作用。
    pub(crate) fn dyn_index_leaf_pure(&self, rec_id: u32) -> bool {
        let Some(rec) = self.image().dyn_var(rec_id) else {
            return false;
        };
        for i in 0..rec.args_len {
            let Some(e) = self.image().dyn_var_arg(rec.args_start + i) else {
                return false;
            };
            if e >= self.image().expr_count() {
                return false;
            }
            let kind = self.image().expr(e).kind;
            if !matches!(
                kind,
                EXPR_INT | EXPR_LOCAL_INT | EXPR_ARG_INT | EXPR_GLOBAL_INT | EXPR_SYSTEM_COUNT
            ) {
                return false;
            }
        }
        true
    }

    /// 无 REF 别名帧的局部 INT 直读（越界/命中 REF 别名返回 None，由调用方回落完整路径）。
    #[inline(always)]
    pub(crate) fn local_int_direct(&self, i: u32) -> Option<i64> {
        let f = self.frames.last().copied()?;
        if i >= f.int_len {
            return None;
        }
        if f.ref_len != 0 && self.ref_alias_for_value(&f, i, false).is_some() {
            return None;
        }
        self.locals_int.get((f.int_base + i) as usize).copied()
    }

    #[inline(always)]
    pub(crate) fn arg_int_direct(&self, i: u32) -> Option<i64> {
        let f = self.frames.last()?;
        if i >= f.arg_int_len {
            return None;
        }
        self.args_int.get((f.arg_int_base + i) as usize).copied()
    }

    #[inline(always)]
    pub(crate) fn local_str_direct(&self, i: u32) -> Option<ErbStr> {
        let f = self.frames.last().copied()?;
        if i >= f.str_len {
            return None;
        }
        if f.ref_len != 0 && self.ref_alias_for_value(&f, i, true).is_some() {
            return None;
        }
        self.locals_str
            .get((f.str_base + i) as usize)
            .map(|o| o.clone().unwrap_or_else(ErbStr::empty))
    }

    #[inline(always)]
    pub(crate) fn arg_str_direct(&self, i: u32) -> Option<ErbStr> {
        let f = self.frames.last()?;
        if i >= f.arg_str_len {
            return None;
        }
        self.args_str.get((f.arg_str_base + i) as usize).cloned()
    }

    pub(crate) fn read_int_var(&mut self, var: VarRef) -> Result<i64, ErbError> {
        let oor = || self.exec_error(ExecErrorKind::InvalidOperand, "int variable index out of range");
        match var {
            VarRef::LocalInt(i) => {
                let (int_base, int_len, ref_len) = match self.frames.last() {
                    Some(f) => (f.int_base, f.int_len, f.ref_len),
                    None => return Err(self.exec_error(ExecErrorKind::Internal, "local read without frame")),
                };
                if ref_len != 0 {
                    if let Some(f) = self.frames.last().copied() {
                        if let Some(a) = self.ref_alias_for_value(&f, i, false) {
                            let off = i - a.slot;
                            if off >= a.target_len {
                                return Err(oor());
                            }
                            return self.ref_read_int(a.target, off);
                        }
                    }
                }
                if i >= int_len {
                    return Err(oor());
                }
                self.locals_int.get((int_base + i) as usize).copied().ok_or_else(oor)
            }
            VarRef::ArgInt(i) => {
                let (arg_int_base, arg_int_len) = match self.frames.last() {
                    Some(f) => (f.arg_int_base, f.arg_int_len),
                    None => return Err(self.exec_error(ExecErrorKind::Internal, "arg read without frame")),
                };
                if i >= arg_int_len {
                    return Err(oor());
                }
                self.args_int.get((arg_int_base + i) as usize).copied().ok_or_else(oor)
            }
            VarRef::GlobalInt(i) => {
                let result_slots = self.getvar_result_slots_cache;
                if result_slots > 0 && i < result_slots {
                    return self.read_result_slot(i);
                }
                let count_base = self.getvar_count_base_cache;
                let count_slots = self.getvar_count_slots_cache;
                if count_slots > 0 && i >= count_base && i - count_base < count_slots {
                    return self.read_count_slot(i - count_base);
                }
                self.globals_int.get(i as usize).copied().ok_or_else(oor)
            }
            VarRef::SystemCount => Ok(self.repeat_count),
            VarRef::SysInt(rec) => self.read_sys_int(rec),
            VarRef::DynInt(rec) => {
                let (v, _tail) = self.resolve_dyn_var(rec)?;
                self.read_int_var(v)
            }
            // [W21-L5] 未绑定函数体 REF：读即 EmptyRefVar（C# VariableToken.cs:3635-3636）。
            VarRef::UnboundRef => Err(self.unbound_ref_error()),
            VarRef::RefElem { target, off } => self.ref_read_int(target, off),
            _ => Err(self.exec_error(ExecErrorKind::InvalidOperand, "not an int variable")),
        }
    }

    pub(crate) fn read_str_var(&mut self, var: VarRef) -> Result<ErbStr, ErbError> {
        let oor = || self.exec_error(ExecErrorKind::InvalidOperand, "str variable index out of range");
        match var {
            VarRef::LocalStr(i) => {
                let (str_base, str_len, ref_len) = match self.frames.last() {
                    Some(f) => (f.str_base, f.str_len, f.ref_len),
                    None => return Err(self.exec_error(ExecErrorKind::Internal, "local read without frame")),
                };
                if ref_len != 0 {
                    if let Some(f) = self.frames.last().copied() {
                        if let Some(a) = self.ref_alias_for_value(&f, i, true) {
                            let off = i - a.slot;
                            if off >= a.target_len {
                                return Err(oor());
                            }
                            return self.ref_read_str(a.target, off);
                        }
                    }
                }
                if i >= str_len {
                    return Err(oor());
                }
                self.locals_str
                    .get((str_base + i) as usize)
                    .map(|o| o.clone().unwrap_or_else(ErbStr::empty))
                    .ok_or_else(oor)
            }
            VarRef::ArgStr(i) => {
                let (arg_str_base, arg_str_len) = match self.frames.last() {
                    Some(f) => (f.arg_str_base, f.arg_str_len),
                    None => return Err(self.exec_error(ExecErrorKind::Internal, "arg read without frame")),
                };
                if i >= arg_str_len {
                    return Err(oor());
                }
                self.args_str.get((arg_str_base + i) as usize).cloned().ok_or_else(oor)
            }
            VarRef::GlobalStr(i) => self.globals_str.get(i as usize).cloned().ok_or_else(oor),
            VarRef::SysStr(rec) => self.read_sys_str(rec),
            VarRef::DynStr(rec) => {
                let (v, _tail) = self.resolve_dyn_var(rec)?;
                self.read_str_var(v)
            }
            // [W21-L5] 未绑定函数体 REF：读即 EmptyRefVar（C# VariableToken.cs:3635-3636）。
            VarRef::UnboundRef => Err(self.unbound_ref_error()),
            VarRef::RefElem { target, off } => self.ref_read_str(target, off),
            _ => Err(self.exec_error(ExecErrorKind::InvalidOperand, "not a str variable")),
        }
    }

    /// W20-L2 B5：读函数帧私有 FLOAT 槽（`locals_float`，帧相对下标；无 REF 别名）。
    /// 私有 FLOAT 槽由 push 按镜像侧表 `func_local_float(fn_id)` 预分配；`LOCALF` 系统局部数组
    /// （erbc `LOCALF,-1` 动态维）与私有 `#DIMF` 共用本桶（runtime 发射时偏移隔离），
    /// 未写槽读 0.0（4.981 局部 FLOAT 缺省 0）。
    pub(crate) fn read_float_var(&mut self, var: VarRef) -> Result<f64, ErbError> {
        match var {
            VarRef::LocalFloat(i) => {
                let Some(f) = self.frames.last().copied() else {
                    return Err(self.exec_error(ExecErrorKind::Internal, "local float read without frame"));
                };
                let idx = f.float_base.checked_add(i).ok_or_else(|| {
                    self.exec_error(ExecErrorKind::InvalidOperand, "float variable index out of range")
                })? as usize;
                if i < f.float_len {
                    return self.locals_float.get(idx).copied().ok_or_else(|| {
                        self.exec_error(ExecErrorKind::InvalidOperand, "float variable index out of range")
                    });
                }
                if i - f.float_len >= MAX_DYNAMIC_LOCAL_FLOAT_SLOTS {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "float variable index out of range"));
                }
                // LOCALF 未写过的槽默认 0.0（帧内动态维按需扩展）。
                Ok(self.locals_float.get(idx).copied().unwrap_or(0.0))
            }
            // [W21-L5] 静态私有 FLOAT 进程级 REAL 槽读（W17 globals_real）。
            VarRef::GlobalReal(i) => self.read_global_real(i),
            // [W21-L5] 未绑定函数体 REF（FLOAT 型）：读即 EmptyRefVar（C# VariableToken.cs:3580-3581）。
            VarRef::UnboundRef => Err(self.unbound_ref_error()),
            _ => Err(self.exec_error(ExecErrorKind::InvalidOperand, "not a float variable")),
        }
    }

    /// W20-L2 B5：写函数帧私有 FLOAT 槽（帧相对下标）。私有槽越界 fail-closed；
    /// `LOCALF` 动态下标超出预分配区时在当前帧内惰性扩容（弹帧随 `float_base` 截断回收）。
    pub(crate) fn write_float_var(&mut self, var: VarRef, v: f64) -> Result<(), ErbError> {
        match var {
            VarRef::LocalFloat(i) => {
                let Some(f) = self.frames.last().copied() else {
                    return Err(self.exec_error(ExecErrorKind::Internal, "local float write without frame"));
                };
                let idx = f.float_base.checked_add(i).ok_or_else(|| {
                    self.exec_error(ExecErrorKind::InvalidOperand, "float variable index out of range")
                })? as usize;
                if idx >= self.locals_float.len() {
                    if i < f.float_len {
                        return Err(self.exec_error(ExecErrorKind::InvalidOperand, "float variable index out of range"));
                    }
                    if i - f.float_len >= MAX_DYNAMIC_LOCAL_FLOAT_SLOTS {
                        return Err(self.exec_error(ExecErrorKind::InvalidOperand, "float variable index out of range"));
                    }
                    let new_len = idx.checked_add(1).ok_or_else(|| {
                        self.exec_error(ExecErrorKind::InvalidOperand, "float variable index out of range")
                    })?;
                    let growth = new_len - self.locals_float.len();
                    let bytes = (growth as u64).saturating_mul(core::mem::size_of::<f64>() as u64);
                    if bytes > 0 {
                        if let Err(be) = self.budget.try_charge(rusera_vm_ports::BudgetClass::Variables, bytes) {
                            self.record_oom(rusera_vm_ports::BudgetClass::Variables, &be);
                            return Err(self.poison_error());
                        }
                        self.locals_float.resize(new_len, 0.0);
                        if let Some(frame) = self.frames.last_mut() {
                            frame.charged_vars = frame.charged_vars.saturating_add(bytes);
                        }
                    }
                }
                self.locals_float[idx] = v;
                Ok(())
            }
            // [W21-L5] 静态私有 FLOAT 进程级 REAL 槽写（W17 globals_real）。
            VarRef::GlobalReal(i) => self.write_global_real(i, v),
            // [W21-L5] 未绑定函数体 REF（FLOAT 型）：写即 EmptyRefVar（C# VariableToken.cs:3596-3597）。
            VarRef::UnboundRef => Err(self.unbound_ref_error()),
            _ => Err(self.exec_error(ExecErrorKind::InvalidOperand, "not a float variable")),
        }
    }

    /// 写保护判定：目标局部槽是否落在当前帧某个 CONST 私有量区间内。
    /// 初值落槽走 `push_callee`，不经过本路径；赋值路径命中即 fail-closed。
    #[inline]
    pub(crate) fn private_const_violation(&self, slot: u32, is_str: bool) -> bool {
        let Some(f) = self.frames.last() else {
            return false;
        };
        if slot < 128 {
            let word = match (is_str, slot < 64) {
                (false, true) => f.const_int_lo,
                (false, false) => f.const_int_hi,
                (true, true) => f.const_str_lo,
                (true, false) => f.const_str_hi,
            };
            return ((word >> (slot & 63)) & 1) != 0;
        }
        self.image()
            .private_const_locals(f.fn_id)
            .iter()
            .any(|(base, len, s)| *s == is_str && slot >= *base && slot < base.saturating_add(*len))
    }

    /// 赋值热路径直写：常见无界/无 REF/非 CONST 的整型目标成功返回 true 并落槽；
    /// 任何边角（越界、CONST、REF 别名、RESULT/COUNT 镜像）返回 false 交回完整
    /// [`Self::write_int_var`] 维持逐字一致的错误/副作用面。调用方已求值右值，不含告警。
    #[inline(always)]
    pub(crate) fn write_int_var_fast(&mut self, var: VarRef, v: i64) -> bool {
        match var {
            VarRef::LocalInt(i) => {
                let Some(f) = self.frames.last().copied() else {
                    return false;
                };
                if i >= f.int_len {
                    return false;
                }
                if i < 128 {
                    let word = if i < 64 { f.const_int_lo } else { f.const_int_hi };
                    if ((word >> (i & 63)) & 1) != 0 {
                        return false;
                    }
                } else if self.private_const_violation(i, false) {
                    return false;
                }
                if f.ref_len != 0 && self.ref_alias_for_value(&f, i, false).is_some() {
                    return false;
                }
                let idx = f.int_base as usize + i as usize;
                if idx >= self.locals_int.len() {
                    return false;
                }
                self.locals_int[idx] = v;
                true
            }
            VarRef::ArgInt(i) => {
                let Some(f) = self.frames.last() else {
                    return false;
                };
                if i >= f.arg_int_len {
                    return false;
                }
                let idx = f.arg_int_base as usize + i as usize;
                if idx >= self.args_int.len() {
                    return false;
                }
                self.args_int[idx] = v;
                true
            }
            VarRef::GlobalInt(i) => {
                let result_slots = self.getvar_result_slots_cache;
                if result_slots > 0 && i < result_slots {
                    return false;
                }
                let count_base = self.getvar_count_base_cache;
                let count_slots = self.getvar_count_slots_cache;
                if count_slots > 0 && i >= count_base && i - count_base < count_slots {
                    return false;
                }
                let idx = i as usize;
                if idx >= self.globals_int.len() || self.is_global_const_slot(i, false) {
                    return false;
                }
                self.globals_int[idx] = v;
                true
            }
            _ => false,
        }
    }

    pub(crate) fn write_int_var(&mut self, var: VarRef, v: i64) -> Result<(), ErbError> {
        match var {
            VarRef::LocalInt(i) => {
                let (int_base, int_len, ref_len) = match self.frames.last() {
                    Some(f) => (f.int_base, f.int_len, f.ref_len),
                    None => return Err(self.exec_error(ExecErrorKind::Internal, "local write without frame")),
                };
                if self.private_const_violation(i, false) {
                    return Err(self.exec_error(
                        ExecErrorKind::InvalidOperand,
                        "CONST private variable is read-only",
                    ));
                }
                if ref_len != 0 {
                    if let Some(f) = self.frames.last().copied() {
                        if let Some(a) = self.ref_alias_for_value(&f, i, false) {
                            let off = i - a.slot;
                            if off < a.target_len {
                                return self.ref_write_int(a.target, off, v);
                            }
                            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "int variable index out of range"));
                        }
                    }
                }
                if i >= int_len {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "int variable index out of range"));
                }
                let idx = (int_base + i) as usize;
                if idx >= self.locals_int.len() {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "int variable index out of range"));
                }
                self.locals_int[idx] = v;
                Ok(())
            }
            VarRef::ArgInt(i) => {
                let (arg_int_base, arg_int_len) = match self.frames.last() {
                    Some(f) => (f.arg_int_base, f.arg_int_len),
                    None => return Err(self.exec_error(ExecErrorKind::Internal, "arg write without frame")),
                };
                if i >= arg_int_len {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "int variable index out of range"));
                }
                let idx = (arg_int_base + i) as usize;
                if idx >= self.args_int.len() {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "int variable index out of range"));
                }
                self.args_int[idx] = v;
                Ok(())
            }
            VarRef::GlobalInt(i) => {
                let result_slots = self.getvar_result_slots_cache;
                if result_slots > 0 && i < result_slots {
                    return self.write_result_slot(i, v);
                }
                let count_base = self.getvar_count_base_cache;
                let count_slots = self.getvar_count_slots_cache;
                if count_slots > 0 && i >= count_base && i - count_base < count_slots {
                    return self.write_count_slot(i - count_base, v);
                }
                if (i as usize) >= self.globals_int.len() {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "int variable index out of range"));
                }
                if self.is_global_const_slot(i, false) {
                    return Err(self.exec_error(
                        ExecErrorKind::InvalidOperand,
                        "CONST global variable is read-only",
                    ));
                }
                self.globals_int[i as usize] = v;
                Ok(())
            }
            VarRef::SysInt(rec) => self.write_sys_int(rec, v),
            VarRef::DynInt(rec) => {
                let (resolved, _tail) = self.resolve_dyn_var(rec)?;
                self.write_int_var(resolved, v)
            }
            // [W21-L5] 未绑定函数体 REF：写即 EmptyRefVar（C# VariableToken.cs:3651-3652）。
            VarRef::UnboundRef => Err(self.unbound_ref_error()),
            VarRef::RefElem { target, off } => {
                self.ref_write_int(target, off, v)
            }
            _ => Err(self.exec_error(ExecErrorKind::InvalidOperand, "not an int variable")),
        }
    }

    /// 自增拼接快通道辅助：若目标直接槽当前仍持有 `expect` 同一字符串（未被右值副作用改写，
    /// 且不是 CONST/REF 别名），把槽清空为 `expect` 的交出所有权，使 Rc 可独占原地追加。
    pub(crate) fn take_str_slot_if_same(&mut self, var: VarRef, expect: &ErbStr) -> bool {
        match var {
            VarRef::LocalStr(i) => {
                let Some(f) = self.frames.last() else {
                    return false;
                };
                let (str_base, str_len, ref_len) = (f.str_base, f.str_len, f.ref_len);
                let const_violation = if i < 128 {
                    let word = if i < 64 { f.const_str_lo } else { f.const_str_hi };
                    ((word >> (i & 63)) & 1) != 0
                } else {
                    self.private_const_violation(i, true)
                };
                if const_violation || i >= str_len {
                    return false;
                }
                if ref_len != 0 {
                    let alias = self
                        .frames
                        .last()
                        .and_then(|f| self.ref_alias_for_value(f, i, true));
                    if alias.is_some() {
                        return false;
                    }
                }
                let idx = (str_base + i) as usize;
                match self.locals_str.get(idx) {
                    Some(Some(cur)) if cur.ptr_eq(expect) => {
                        self.locals_str[idx] = None;
                        true
                    }
                    _ => false,
                }
            }
            VarRef::ArgStr(i) => {
                let Some(f) = self.frames.last() else {
                    return false;
                };
                if i >= f.arg_str_len {
                    return false;
                }
                let idx = (f.arg_str_base + i) as usize;
                match self.args_str.get(idx) {
                    Some(cur) if cur.ptr_eq(expect) => {
                        self.args_str[idx] = ErbStr::empty();
                        true
                    }
                    _ => false,
                }
            }
            VarRef::GlobalStr(i) => {
                if (i as usize) >= self.globals_str.len() || self.is_global_const_slot(i, true) {
                    return false;
                }
                match self.globals_str.get(i as usize) {
                    Some(cur) if cur.ptr_eq(expect) => {
                        self.globals_str[i as usize] = ErbStr::empty();
                        true
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// 字符串目标直写快通道：无 REF/非 CONST/未越界的局部/实参/全局槽成功落槽返回
    /// `Ok(())`；其余边角返回 `Err(s)` 交回完整 `write_str_var` 保持错误/副作用一致。
    #[inline(always)]
    pub(crate) fn write_str_var_fast(&mut self, var: VarRef, s: ErbStr) -> Result<(), ErbStr> {
        match var {
            VarRef::LocalStr(i) => {
                let Some(f) = self.frames.last().copied() else {
                    return Err(s);
                };
                if i >= f.str_len {
                    return Err(s);
                }
                if i < 128 {
                    let word = if i < 64 { f.const_str_lo } else { f.const_str_hi };
                    if ((word >> (i & 63)) & 1) != 0 {
                        return Err(s);
                    }
                } else if self.private_const_violation(i, true) {
                    return Err(s);
                }
                if f.ref_len != 0 && self.ref_alias_for_value(&f, i, true).is_some() {
                    return Err(s);
                }
                let idx = (f.str_base + i) as usize;
                let Some(slot) = self.locals_str.get_mut(idx) else {
                    return Err(s);
                };
                *slot = Some(s);
                Ok(())
            }
            VarRef::ArgStr(i) => {
                let Some(f) = self.frames.last() else {
                    return Err(s);
                };
                if i >= f.arg_str_len {
                    return Err(s);
                }
                let idx = (f.arg_str_base + i) as usize;
                let Some(slot) = self.args_str.get_mut(idx) else {
                    return Err(s);
                };
                *slot = s;
                Ok(())
            }
            VarRef::GlobalStr(i) => {
                let idx = i as usize;
                if idx >= self.globals_str.len() || self.is_global_const_slot(i, true) {
                    return Err(s);
                }
                self.globals_str[idx] = s;
                Ok(())
            }
            _ => Err(s),
        }
    }

    pub(crate) fn write_str_var(&mut self, var: VarRef, s: ErbStr) -> Result<(), ErbError> {
        let oor = "str variable index out of range";
        match var {
            VarRef::LocalStr(i) => {
                let (str_base, str_len, ref_len) = match self.frames.last() {
                    Some(f) => (f.str_base, f.str_len, f.ref_len),
                    None => return Err(self.exec_error(ExecErrorKind::Internal, "local write without frame")),
                };
                if self.private_const_violation(i, true) {
                    return Err(self.exec_error(
                        ExecErrorKind::InvalidOperand,
                        "CONST private variable is read-only",
                    ));
                }
                if ref_len != 0 {
                    if let Some(f) = self.frames.last().copied() {
                        if let Some(a) = self.ref_alias_for_value(&f, i, true) {
                            let off = i - a.slot;
                            if off < a.target_len {
                                return self.ref_write_str(a.target, off, s);
                            }
                            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "str variable index out of range"));
                        }
                    }
                }
                if i >= str_len {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, oor));
                }
                let idx = (str_base + i) as usize;
                if idx >= self.locals_str.len() {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, oor));
                }
                self.locals_str[idx] = Some(s);
                Ok(())
            }
            VarRef::ArgStr(i) => {
                let (arg_str_base, arg_str_len) = match self.frames.last() {
                    Some(f) => (f.arg_str_base, f.arg_str_len),
                    None => return Err(self.exec_error(ExecErrorKind::Internal, "arg write without frame")),
                };
                if i >= arg_str_len {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, oor));
                }
                let idx = (arg_str_base + i) as usize;
                if idx >= self.args_str.len() {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, oor));
                }
                self.args_str[idx] = s;
                Ok(())
            }
            VarRef::GlobalStr(i) => {
                if (i as usize) >= self.globals_str.len() {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, oor));
                }
                if self.is_global_const_slot(i, true) {
                    return Err(self.exec_error(
                        ExecErrorKind::InvalidOperand,
                        "CONST global variable is read-only",
                    ));
                }
                self.globals_str[i as usize] = s;
                Ok(())
            }
            VarRef::SysStr(rec) => self.write_sys_str(rec, s),
            VarRef::DynStr(rec) => {
                let (resolved, _tail) = self.resolve_dyn_var(rec)?;
                self.write_str_var(resolved, s)
            }
            // [W21-L5] 未绑定函数体 REF：写即 EmptyRefVar（C# VariableToken.cs:3651-3652）。
            VarRef::UnboundRef => Err(self.unbound_ref_error()),
            VarRef::RefElem { target, off } => {
                self.ref_write_str(target, off, s)
            }
            _ => Err(self.exec_error(ExecErrorKind::InvalidOperand, "not a str variable")),
        }
    }
}
