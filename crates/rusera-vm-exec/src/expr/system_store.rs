// 由 expr.rs 按职责拆出的 KernelExec 方法；共享上下文仍由父模块提供。
use super::*;
use crate::vm::SYS_PSEUDO_TAG;

impl<S: FlatStmtSource> KernelExec<S> {
    // ---- A2：系统变量引用（`rusera-vm-store` 实存 def / 伪变量）----

    /// 取系统变量引用记录（`VarRef::SysInt/SysStr` 的 index = `call_expr` 记录号）：
    /// 名字 + 动态下标表达式求值。下标必须为整数（Kotlin `VariableStore.kt` 下标取
    /// `getIntValue`，非整数即类型错）。写路径/数组前缀等需要 `String` 名字与 owned `Vec`
    /// 的调用方用本函数；最热的只读路径走 [`Self::sys_ref_indices_read`]（栈缓冲）+
    /// [`Self::sys_name_units`] 零堆分配组合。
    pub(crate) fn sys_ref(&mut self, rec: u32) -> Result<(String, Vec<i64>), ErbError> {
        let idx = self.sys_ref_indices(rec)?;
        let units = self.sys_name_units(rec)?;
        Ok((String::from_utf16_lossy(units), idx))
    }

    /// 校验系统变量引用记录并取下标表 `(start, len)`。校验顺序与旧 `sys_ref_indices`
    /// 一致：记录号 → 名字 id → 下标表范围。
    pub(crate) fn sys_ref_arg_range(&self, rec: u32) -> Result<(u32, u32), ErbError> {
        if rec >= self.image().call_expr_count() {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "system variable reference out of range"));
        }
        let cr = self.image().call_expr(rec);
        if cr.name >= self.image().string_count() {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "system variable name id out of range"));
        }
        let start = cr.arg_start;
        let len = cr.arg_len;
        if start.saturating_add(len) > self.image().call_arg_count() {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "system variable index table out of range"));
        }
        Ok((start, len))
    }

    /// 求值单个系统变量下标表达式，必须为整数（Kotlin `getIntValue`）。
    pub(crate) fn eval_sys_index(&mut self, e: ExprIdx) -> Result<i64, ErbError> {
        let max = self.cfg().max_expr_depth;
        if let Ok(v) = self.eval_int_fast(e, 0, max) {
            return Ok(v);
        }
        match self.eval_value(e)? {
            Value::Int(x) => Ok(x),
            _ => Err(self.exec_error(
                ExecErrorKind::InvalidOperand,
                "system variable index must be an integer",
            )),
        }
    }

    /// 系统变量引用的动态下标求值（写路径/数组前缀等需要 owned `Vec` 的调用方）。
    /// 校验顺序与 `sys_ref` 一致：记录号 → 名字 id → 下标表范围 → 逐个下标整数求值。
    pub(crate) fn sys_ref_indices(&mut self, rec: u32) -> Result<Vec<i64>, ErbError> {
        let (start, len) = self.sys_ref_arg_range(rec)?;
        let mut idx = Vec::with_capacity(len as usize);
        for i in 0..len {
            idx.push(self.eval_sys_index(self.image().call_arg(start + i))?);
        }
        Ok(idx)
    }

    /// 只读热路径的下标求值：优先栈缓冲（≤ [`SysIndices::STACK_CAP`]），消除每次读的
    /// `Vec` 堆分配；超长回退 [`Self::sys_ref_indices`]（防御性，系统变量实际 ≤4 维）。
    /// 求值顺序与 [`Self::sys_ref_indices`] 完全一致（先于名字解析/类型检查）。
    pub(crate) fn sys_ref_indices_read(&mut self, rec: u32) -> Result<SysIndices, ErbError> {
        let (start, len) = self.sys_ref_arg_range(rec)?;
        if len as usize <= SysIndices::STACK_CAP {
            let mut stack = [0i64; SysIndices::STACK_CAP];
            for i in 0..len {
                stack[i as usize] = self.eval_sys_index(self.image().call_arg(start + i))?;
            }
            Ok(SysIndices::stack(stack, len as usize))
        } else {
            Ok(SysIndices::heap(self.sys_ref_indices(rec)?))
        }
    }

    /// 取系统变量名的 UTF-16 单元（零拷贝，供 `SysVars::resolve_units`）。
    pub(crate) fn sys_name_units(&self, rec: u32) -> Result<&[u16], ErbError> {
        if rec >= self.image().call_expr_count() {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "system variable reference out of range"));
        }
        let cr = self.image().call_expr(rec);
        if cr.name >= self.image().string_count() {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "system variable name id out of range"));
        }
        Ok(self.image().string(cr.name))
    }

    #[inline]
    pub(crate) fn sync_result_shadow(&mut self, i: u32, v: i64) {
        // 真实 erbc 至少声明 RESULT:0；最小 FlatImage 未声明 named 槽时仍以 GlobalInt(0)
        // 作为 RESULT:0 的 legacy 别名（既有输入回写/夹具契约）。
        if i < self.image().getvar_result_slots().max(1) {
            if let Some(slot) = self.globals_int.get_mut(i as usize) {
                *slot = v;
            }
        }
    }

    #[inline]
    pub(crate) fn sync_count_legacy_mirror(&mut self) {
        if self.image().getvar_count_slots() > 0 {
            let base = self.image().getvar_count_base();
            if let Some(slot) = self.globals_int.get_mut(base as usize) {
                *slot = self.repeat_count;
            }
        }
    }

    /// 仅把 RESULT 权威值刷新到 legacy 镜像（数组内建直接切片读取前调用）。
    pub(crate) fn refresh_result_shadow_from_store(&mut self) {
        if let Some(id) = self.sys.result_id() {
            let slots = self.image().getvar_result_slots() as usize;
            for i in 0..slots.min(self.globals_int.len()) {
                if let Ok(v) = self.sys.read_int(id, &[i as i64]) {
                    self.globals_int[i] = v;
                }
            }
        }
    }

    pub(crate) fn require_count_id(&self) -> Result<u32, ErbError> {
        let id = self.sys.count_id().ok_or_else(|| {
            self.exec_error(ExecErrorKind::Internal, "COUNT system variable definition missing")
        })?;
        let Some(def) = self.sys.def(id) else {
            return Err(self.exec_error(ExecErrorKind::Internal, "COUNT system variable definition missing"));
        };
        if def.typ != VarType::Int {
            return Err(self.code_error("COUNT 系统变量不是整数数组"));
        }
        Ok(id)
    }

    /// RESULT 唯一权威：系统 store 的 `RESULT[i]`。写入成功后刷新保留全局槽这层只读派生镜像。
    pub(crate) fn write_result_slot(&mut self, i: u32, v: i64) -> Result<(), ErbError> {
        let id = self.sys.result_id().ok_or_else(|| {
            self.exec_error(ExecErrorKind::Internal, "RESULT system variable definition missing")
        })?;
        let def = self.sys.def(id).ok_or_else(|| {
            self.exec_error(ExecErrorKind::Internal, "RESULT system variable definition missing")
        })?;
        if def.typ != VarType::Int {
            return Err(self.code_error("RESULT 系统变量不是整数数组"));
        }
        self.sys.write_int(id, &[i as i64], v)?;
        self.sync_result_shadow(i, v);
        Ok(())
    }

    /// 从权威系统 store 读 `RESULT[i]`，并刷新 legacy 派生镜像。
    pub(crate) fn read_result_slot(&mut self, i: u32) -> Result<i64, ErbError> {
        let id = self.sys.result_id().ok_or_else(|| {
            self.exec_error(ExecErrorKind::Internal, "RESULT system variable definition missing")
        })?;
        let def = self.sys.def(id).ok_or_else(|| {
            self.exec_error(ExecErrorKind::Internal, "RESULT system variable definition missing")
        })?;
        if def.typ != VarType::Int {
            return Err(self.code_error("RESULT 系统变量不是整数数组"));
        }
        let v = self.sys.read_int(id, &[i as i64])?;
        self.sync_result_shadow(i, v);
        Ok(v)
    }

    /// 读 COUNT[off]：off==0 的唯一权威是 `repeat_count`；其余槽直接读系统 store。
    pub(crate) fn read_count_slot(&mut self, off: u32) -> Result<i64, ErbError> {
        let id = self.require_count_id()?;
        if off == 0 {
            self.sync_count_legacy_mirror();
            return Ok(self.repeat_count);
        }
        let v = self.sys.read_int(id, &[off as i64])?;
        if off < self.image().getvar_count_slots() {
            let i = self.image().getvar_count_base() + off;
            if let Some(slot) = self.globals_int.get_mut(i as usize) {
                *slot = v;
            }
        }
        Ok(v)
    }

    /// 写 COUNT[off]：off==0 写系统镜像后更新唯一权威 `repeat_count`；其余槽写系统 store。
    pub(crate) fn write_count_slot(&mut self, off: u32, v: i64) -> Result<(), ErbError> {
        let id = self.require_count_id()?;
        self.sys.write_int(id, &[off as i64], v)?;
        if off == 0 {
            self.repeat_count = v;
            self.sync_count_legacy_mirror();
        } else if off < self.image().getvar_count_slots() {
            let i = self.image().getvar_count_base() + off;
            if let Some(slot) = self.globals_int.get_mut(i as usize) {
                *slot = v;
            }
        }
        Ok(())
    }

    /// 循环计数唯一权威 `repeat_count` 的写入口：同步系统 COUNT[0] 与 legacy 全局派生镜像。
    /// id 由 `SysVars` 构造期缓存，热路径不做字符串/哈希查找。
    #[inline]
    pub(crate) fn set_repeat_count(&mut self, v: i64) -> Result<(), ErbError> {
        if let Some(id) = self.sys.count_id() {
            self.sys.write_int(id, &[0], v)?;
        }
        self.repeat_count = v;
        self.sync_count_legacy_mirror();
        Ok(())
    }

    /// 无条件复位 COUNT（用于失败清理/调用边界；缺系统镜像时仍保证内核权威为 0）。
    pub(crate) fn reset_repeat_count_best_effort(&mut self) {
        self.repeat_count = 0;
        if let Some(id) = self.sys.count_id() {
            let _ = self.sys.write_int(id, &[0], 0);
        }
        self.sync_count_legacy_mirror();
    }

    /// 按稳定 def id 读系统整数变量，集中处理 RESULT/COUNT 保留槽。
    pub(crate) fn read_int_sys_def(&mut self, id: u32, idx: &[i64]) -> Result<i64, ErbError> {
        if self.sys.result_id() == Some(id) && idx.len() == 1 && idx[0] >= 0 {
            return self.read_result_slot(idx[0] as u32);
        }
        if self.sys.count_id() == Some(id) && idx.len() == 1 && idx[0] >= 0 {
            return self.read_count_slot(idx[0] as u32);
        }
        self.sys.read_int(id, idx)
    }

    /// 按稳定 def id 写系统整数变量，集中维护 RESULT/COUNT 派生镜像。
    pub(crate) fn write_int_sys_def(&mut self, id: u32, idx: &[i64], v: i64) -> Result<(), ErbError> {
        if self.sys.result_id() == Some(id) && idx.len() == 1 && idx[0] >= 0 {
            return self.write_result_slot(idx[0] as u32, v);
        }
        if self.sys.count_id() == Some(id) && idx.len() == 1 && idx[0] >= 0 {
            return self.write_count_slot(idx[0] as u32, v);
        }
        self.sys.write_int(id, idx, v)
    }

    /// 替换/装载系统 store 后的边界同步：RESULT 由系统权威刷新镜像；`pull_count=true`
    /// 时把 store 中 COUNT[0] 作为恢复快照灌入循环权威，否则把循环权威写回 COUNT 镜像。
    pub(crate) fn sync_reserved_from_store(&mut self, pull_count: bool) {
        self.refresh_result_shadow_from_store();
        if pull_count {
            let v = self.sys.count_id()
                .and_then(|id| self.sys.read_int(id, &[0]).ok())
                .unwrap_or(0);
            self.repeat_count = v;
        } else if let Some(id) = self.sys.count_id() {
            let _ = self.sys.write_int(id, &[0], self.repeat_count);
        }
        self.sync_count_legacy_mirror();
    }

    #[inline]
    fn sys_rec_cache_get(&self, rec: u32) -> u32 {
        self.sys_rec_cache.get(rec as usize).copied().unwrap_or(0)
    }

    #[inline]
    fn sys_rec_cache_put(&mut self, rec: u32, v: u32) {
        if let Some(slot) = self.sys_rec_cache.get_mut(rec as usize) {
            *slot = v;
        }
    }

    pub(crate) fn read_sys_int(&mut self, rec: u32) -> Result<i64, ErbError> {
        let idx = self.sys_ref_indices_read(rec)?;
        let cached = self.sys_rec_cache_get(rec);
        if cached != 0 && (cached & SYS_PSEUDO_TAG) == 0 {
            let id = cached - 1;
            if self.sys.def(id).map(|d| d.typ) == Some(VarType::Int) {
                return self.read_int_sys_def(id, idx.as_slice());
            }
        } else if (cached & SYS_PSEUDO_TAG) != 0 {
            let pidx = cached & !SYS_PSEUDO_TAG;
            let is_int = self.sys.pseudo_at(pidx).map(|p| p.is_int()).unwrap_or(false);
            if is_int {
                if let Some(p) = self.sys.pseudo_at(pidx).cloned() {
                    return self.sys_pseudo_int(&p, idx.as_slice());
                }
            }
        }
        let units = self.sys_name_units(rec)?;
        if let Some(id) = self.sys.resolve_units(units) {
            let Some((typ, _rank)) = self.sys.def(id).map(|d| (d.typ, d.rank)) else {
                return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
            };
            if typ != VarType::Int {
                return Err(self.code_error(&format!("变量 {} 不是整数变量", String::from_utf16_lossy(units))));
            }
            self.sys_rec_cache_put(rec, id + 1);
            return self.read_int_sys_def(id, idx.as_slice());
        }
        if let Some(pidx) = self.sys.resolve_pseudo_units_index(units) {
            let is_int = self.sys.pseudo_at(pidx).map(|p| p.is_int()).unwrap_or(false);
            if !is_int {
                return Err(self.code_error(&format!("变量 {} 不是整数变量", String::from_utf16_lossy(units))));
            }
            self.sys_rec_cache_put(rec, SYS_PSEUDO_TAG | pidx);
            let Some(p) = self.sys.pseudo_at(pidx).cloned() else {
                return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
            };
            return self.sys_pseudo_int(&p, idx.as_slice());
        }
        Err(self.code_error(&format!("unknown system variable `{}`", String::from_utf16_lossy(units))))
    }

    pub(crate) fn read_sys_str(&mut self, rec: u32) -> Result<ErbStr, ErbError> {
        let idx = self.sys_ref_indices_read(rec)?;
        let cached = self.sys_rec_cache_get(rec);
        if cached != 0 && (cached & SYS_PSEUDO_TAG) == 0 {
            let id = cached - 1;
            if self.sys.def(id).map(|d| d.typ) == Some(VarType::Str) {
                return self.sys.read_str(id, idx.as_slice());
            }
        } else if (cached & SYS_PSEUDO_TAG) != 0 {
            let pidx = cached & !SYS_PSEUDO_TAG;
            let is_str = self.sys.pseudo_at(pidx).map(|p| p.is_str()).unwrap_or(false);
            if is_str {
                if let Some(p) = self.sys.pseudo_at(pidx).cloned() {
                    return self.sys_pseudo_str(&p);
                }
            }
        }
        let units = self.sys_name_units(rec)?;
        if let Some(id) = self.sys.resolve_units(units) {
            let Some(def) = self.sys.def(id) else {
                return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
            };
            if def.typ != VarType::Str {
                return Err(self.code_error(&format!("变量 {} 不是字符串变量", String::from_utf16_lossy(units))));
            }
            self.sys_rec_cache_put(rec, id + 1);
            return self.sys.read_str(id, idx.as_slice());
        }
        if let Some(pidx) = self.sys.resolve_pseudo_units_index(units) {
            let is_str = self.sys.pseudo_at(pidx).map(|p| p.is_str()).unwrap_or(false);
            if !is_str {
                return Err(self.code_error(&format!("变量 {} 不是字符串变量", String::from_utf16_lossy(units))));
            }
            self.sys_rec_cache_put(rec, SYS_PSEUDO_TAG | pidx);
            let Some(p) = self.sys.pseudo_at(pidx).cloned() else {
                return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
            };
            return self.sys_pseudo_str(&p);
        }
        Err(self.code_error(&format!("unknown system variable `{}`", String::from_utf16_lossy(units))))
    }

    pub(crate) fn write_sys_int(&mut self, rec: u32, v: i64) -> Result<(), ErbError> {
        let idx = self.sys_ref_indices_read(rec)?;
        let cached = self.sys_rec_cache_get(rec);
        if cached != 0 && (cached & SYS_PSEUDO_TAG) == 0 {
            let id = cached - 1;
            if self.sys.def(id).map(|d| d.typ) == Some(VarType::Int) {
                return self.write_int_sys_def(id, idx.as_slice(), v);
            }
        } else if (cached & SYS_PSEUDO_TAG) != 0 {
            let pidx = cached & !SYS_PSEUDO_TAG;
            if let Some(p) = self.sys.pseudo_at(pidx).cloned() {
                return Err(self.code_error(&format!("变量 {} 不能赋值", p.name())));
            }
        }
        let units = self.sys_name_units(rec)?;
        if let Some(id) = self.sys.resolve_units(units) {
            let Some(typ) = self.sys.def(id).map(|d| d.typ) else {
                return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
            };
            if typ != VarType::Int {
                return Err(self.code_error(&format!("变量 {} 不是整数变量", String::from_utf16_lossy(units))));
            }
            self.sys_rec_cache_put(rec, id + 1);
            return self.write_int_sys_def(id, idx.as_slice(), v);
        }
        if let Some(pidx) = self.sys.resolve_pseudo_units_index(units) {
            self.sys_rec_cache_put(rec, SYS_PSEUDO_TAG | pidx);
            if let Some(p) = self.sys.pseudo_at(pidx).cloned() {
                return Err(self.code_error(&format!("变量 {} 不能赋值", p.name())));
            }
            return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
        }
        Err(self.code_error(&format!("unknown system variable `{}`", String::from_utf16_lossy(units))))
    }

    pub(crate) fn write_sys_str(&mut self, rec: u32, s: ErbStr) -> Result<(), ErbError> {
        let idx = self.sys_ref_indices_read(rec)?;
        let cached = self.sys_rec_cache_get(rec);
        if cached != 0 && (cached & SYS_PSEUDO_TAG) == 0 {
            let id = cached - 1;
            if self.sys.def(id).map(|d| d.typ) == Some(VarType::Str) {
                return self.sys.write_str(id, idx.as_slice(), s);
            }
        } else if (cached & SYS_PSEUDO_TAG) != 0 {
            let pidx = cached & !SYS_PSEUDO_TAG;
            if let Some(p) = self.sys.pseudo_at(pidx) {
                if p.name() == "WINDOW_TITLE" {
                    self.window_title = s;
                    return Ok(());
                }
                return Err(self.code_error(&format!("变量 {} 不能赋值", p.name())));
            }
        }
        let units = self.sys_name_units(rec)?;
        if let Some(id) = self.sys.resolve_units(units) {
            let Some(typ) = self.sys.def(id).map(|d| d.typ) else {
                return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
            };
            if typ != VarType::Str {
                return Err(self.code_error(&format!("变量 {} 不是字符串变量", String::from_utf16_lossy(units))));
            }
            self.sys_rec_cache_put(rec, id + 1);
            return self.sys.write_str(id, idx.as_slice(), s);
        }
        if let Some(pidx) = self.sys.resolve_pseudo_units_index(units) {
            self.sys_rec_cache_put(rec, SYS_PSEUDO_TAG | pidx);
            let Some(p) = self.sys.pseudo_at(pidx).cloned() else {
                return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
            };
            if p.name() == "WINDOW_TITLE" {
                self.window_title = s;
                return Ok(());
            }
            return Err(self.code_error(&format!("变量 {} 不能赋值", p.name())));
        }
        Err(self.code_error(&format!("unknown system variable `{}`", String::from_utf16_lossy(units))))
    }

    /// B7：SPLIT 写入系统字符串数组的第 `elem` 个元素——在记录基下标末维上递增
    /// （如 `RESULTS[0]` 记录逐段写 `RESULTS[elem]`）。记录由 runtime 降级发射
    /// （`lower_stmt.rs` SPLIT 的 RESULTS 分支，`add_sys_ref("RESULTS", &[0])`）。
    pub(crate) fn write_sys_str_element(
        &mut self,
        rec: u32,
        elem: u32,
        s: ErbStr,
    ) -> Result<(), ErbError> {
        let (name, mut idx) = self.sys_ref(rec)?;
        if idx.is_empty() {
            idx.push(0);
        }
        let last = idx.len() - 1;
        idx[last] = idx[last].saturating_add(elem as i64);
        self.write_sys_str_at(&name, &idx, s)
    }

    /// B7 严格版：系统字符串数组容量。记录越界、未定义、类型不符或容量溢出全部显式报错，
    /// 不再把缺失记录折叠成 0 让 SPLIT 静默跳过所有写入。
    pub(crate) fn try_sys_str_slot_cap(&self, rec: u32) -> Result<u32, ErbError> {
        if rec >= self.image().call_expr_count() {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "system variable reference out of range"));
        }
        let units = self.sys_name_units(rec)?;
        let id = self.sys.resolve_units(units).ok_or_else(|| {
            self.code_error(&format!("unknown system variable `{}`", String::from_utf16_lossy(units)))
        })?;
        let def = self.sys.def(id).ok_or_else(|| {
            self.exec_error(ExecErrorKind::Internal, "system variable definition missing")
        })?;
        if def.typ != VarType::Str || def.rank == 0 {
            return Err(self.code_error(&format!("变量 {} 不是字符串数组", def.name)));
        }
        u32::try_from(def.elem_count()).map_err(|_| {
            self.exec_error(ExecErrorKind::InvalidOperand, "system string array capacity overflow")
        })
    }

    /// B7 兼容包装（旧调用点仍取 u32；新调用点应使用 [`Self::try_sys_str_slot_cap`]）。
    pub(crate) fn sys_str_slot_cap(&self, rec: u32) -> u32 {
        self.try_sys_str_slot_cap(rec).unwrap_or(0)
    }

    pub(crate) fn write_sys_str_at(&mut self, name: &str, idx: &[i64], s: ErbStr) -> Result<(), ErbError> {
        if let Some(id) = self.sys.resolve(name) {
            let Some(def) = self.sys.def(id) else {
                return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
            };
            if def.typ != VarType::Str {
                return Err(self.code_error(&format!("变量 {name} 不是字符串变量")));
            }
            return self.sys.write_str(id, idx, s);
        }
        if let Some(p) = self.sys.resolve_pseudo(name) {
            // Kotlin `VariableStore.kt:3968-3972`：仅 WINDOW_TITLE 可写。
            if p.name() == "WINDOW_TITLE" {
                self.window_title = s;
                return Ok(());
            }
            return Err(self.code_error(&format!("变量 {} 不能赋值", p.name())));
        }
        Err(self.code_error(&format!("unknown system variable `{name}`")))
    }

    /// 已提交到内核 console 的逻辑行数：每个 Newline 收尾一行，末尾未换行的
    /// 非空片段流再算一行。CLEARLINE 直接截断片段，SKIPDISP 在 push 前门控，
    /// 两者都天然反映在这一份 console 状态上（C# `EmueraConsole.logicalLineCount`
    /// 同口径：窗口淘汰旧块不减少历史行计数，CLEARLINE 递减）。
    pub(crate) fn console_logical_line_count(&self) -> i64 {
        self.console.logical_lines()
    }

    /// 整数伪变量求值（Kotlin `VariableStore.kt:3938-3951` `pseudoInt`）。
    /// `CHARANUM` 取 store 活跃登记角色数 `VariableStore::active_chara_count`
    /// （C# `VariableEvaluator.cs` `characters.Count` / `CharacterList.Count`，0 起；
    /// ADDCHARA/DELCHARA/读档同步维护，非预分配槽容量）。`GAMEBASE_*` 无宿主 provider。
    pub(crate) fn sys_pseudo_int(&mut self, p: &crate::sysvar::PseudoVarId, idx: &[i64]) -> Result<i64, ErbError> {
        match p.kind() {
            PseudoKind::Rand => {
                if idx.len() != 1 {
                    return Err(self.code_error("RAND 需要 1 个参数"));
                }
                let bound = idx[0];
                if bound <= 0 {
                    return Ok(0);
                }
                Ok(self.rng.next_bound(bound))
            }
            // C# `VariableEvaluator.cs` CHARANUM 取 `characters.Count`（CharacterList 从 0 起）；
            // Kotlin `VariableStore.kt:3934` pseudoInt。store.active_chara_count 由
            // ADDCHARA/DELCHARA/读档维护，即运行期活跃角色数（非预分配槽容量）。
            PseudoKind::CharaNum => Ok(self.sys.store().active_chara_count() as i64),
            PseudoKind::LastLoadVersion => Ok(self
                .host()
                .and_then(|host| host.host_query_port())
                .and_then(|query| query.last_load_info())
                .map(|info| info.version)
                .unwrap_or(COMPAT_LAST_LOAD_VERSION)),
            PseudoKind::LastLoadNo => Ok(self
                .host()
                .and_then(|host| host.host_query_port())
                .and_then(|query| query.last_load_info())
                .map(|info| info.number)
                .unwrap_or(COMPAT_LAST_LOAD_NO)),
            PseudoKind::LineCount => Ok(self.console_logical_line_count()),
            PseudoKind::IsTimeout => Ok(self
                .host()
                .and_then(|host| host.host_query_port())
                .and_then(|query| query.is_timeout())
                .map(i64::from)
                .unwrap_or(COMPAT_IS_TIMEOUT)),
            PseudoKind::IntMax => Ok(i64::MAX),
            PseudoKind::IntMin => Ok(i64::MIN),
            PseudoKind::DebugLine => Ok(self
                .host()
                .and_then(|host| host.host_query_port())
                .and_then(|query| query.debug_context())
                .map(|context| context.line)
                .unwrap_or(COMPAT_DEBUG_LINE)),
            // 游戏基数据（`rusera-vm-save::GameBaseData`）尚无宿主 provider。
            // C# `ConstantData.cs`/`VariableEvaluator.cs` 的 GAMEBASE_* 由游戏基数据替换；
            // 未装配时按未定义名报错（CodeEE），不静默 0。
            PseudoKind::GameBaseInt => {
                let v = match p.name() {
                    "GAMEBASE_GAMECODE" => self.game_base.game_code,
                    "GAMEBASE_VERSION" => self.game_base.version,
                    "GAMEBASE_ALLOWVERSION" => self.game_base.allow_version,
                    "GAMEBASE_DEFAULTCHARA" => self.game_base.default_chara,
                    "GAMEBASE_NOITEM" => self.game_base.no_item,
                    _ => return Err(self.code_error(&format!("未定义的GAMEBASE常量 {}", p.name()))),
                };
                Ok(v)
            }
            other => Err(self.exec_error(
                ExecErrorKind::UnsupportedExpression,
                &format!("pseudo variable {} kind {other:?} is not an int variable", p.name()),
            )),
        }
    }

    /// 字符串伪变量求值（Kotlin `VariableStore.kt:3953-3963` `pseudoStr`；
    /// 初值见 Kotlin `VariableStore.kt:758-762`：windowTitle/moneyLabel/drawLineStr/lastLoadText 等）。
    pub(crate) fn sys_pseudo_str(&mut self, p: &crate::sysvar::PseudoVarId) -> Result<ErbStr, ErbError> {
        let s = match p.kind() {
            PseudoKind::LastLoadText => self
                .host()
                .and_then(|host| host.host_query_port())
                .and_then(|query| query.last_load_info())
                .map(|info| info.text)
                .unwrap_or_else(ErbStr::empty),
            PseudoKind::EmueraVersion => self
                .host()
                .and_then(|host| host.host_query_port())
                .and_then(|query| query.emuera_version())
                .map(|version| ErbStr::from_str(&version))
                .unwrap_or_else(|| ErbStr::from_str(COMPAT_EMUERA_VERSION)),
            PseudoKind::WindowTitle => self.window_title.clone(),
            PseudoKind::MoneyLabel => ErbStr::from_str("$"),
            // 与 Kotlin `LineBufferConsoleSink.stBar = barString(unit, clientWidth)` 对齐：
            // 缺省按当前真实控制台列宽生成横线；无宿主/未设宽度时回退 199 半角格。
            PseudoKind::DrawLineStr => {
                let key = "DRAWLINESTR";
                let from_map = self.config_map.get(key).cloned().or_else(|| {
                    rusera_vm_config::source::resolve_getconfig_value(key, &self.config_map)
                });
                let configured = match from_map {
                    Some(value) => Some(value),
                    None => {
                        use rusera_vm_ports::host_state::{ConfigPort, ConfigTerm};
                        self.host_mut().and_then(|host| {
                            match host
                                .config_mut()
                                .config_term(&ErbStr::from_str("DRAWLINESTR"))
                            {
                                Some(ConfigTerm::Str(s)) => {
                                    Some(String::from_utf16_lossy(s.units()))
                                }
                                Some(ConfigTerm::Int(n)) => Some(n.to_string()),
                                None => None,
                            }
                        })
                    }
                };
                match configured {
                    Some(value) if !value.is_empty() => ErbStr::from_str(&value),
                    _ => {
                        let cells = self
                            .host()
                            .map(|host| host.console().client_width_cells())
                            .filter(|&w| w > 0)
                            .unwrap_or(199);
                        ErbStr::from_str(&rusera_vm_host::host_logic::console_layout::bar_string(
                            "-", cells,
                        ))
                    }
                }
            }
            PseudoKind::DebugFile => self
                .host()
                .and_then(|host| host.host_query_port())
                .and_then(|query| query.debug_context())
                .map(|context| context.file)
                .unwrap_or_else(ErbStr::empty),
            PseudoKind::DebugFunction => self
                .host()
                .and_then(|host| host.host_query_port())
                .and_then(|query| query.debug_context())
                .map(|context| context.function)
                .unwrap_or_else(ErbStr::empty),
            PseudoKind::GameBaseStr => {
                let s = match p.name() {
                    "GAMEBASE_AUTHOR" | "GAMEBASE_AUTHER" => self.game_base.author.clone(),
                    "GAMEBASE_INFO" => self.game_base.info.clone(),
                    "GAMEBASE_YEAR" => self.game_base.year.clone(),
                    "GAMEBASE_TITLE" => self.game_base.title.clone(),
                    "GAMEBASE_URL" => self.game_base.url.clone(),
                    "GAMEBASE_VERSIONNAME" => self.game_base.version_name.clone(),
                    _ => return Err(self.code_error(&format!("未定义的GAMEBASE常量 {}", p.name()))),
                };
                ErbStr::from_str(&s)
            }
            other => {
                return Err(self.exec_error(
                    ExecErrorKind::UnsupportedExpression,
                    &format!("pseudo variable {} kind {other:?} is not a str variable", p.name()),
                ))
            }
        };
        self.charge_string(&s)?;
        Ok(s)
    }
}
