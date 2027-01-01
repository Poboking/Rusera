// 由 expr.rs 按职责拆出的 KernelExec 方法；共享上下文仍由父模块提供。
use super::*;

impl<S: FlatStmtSource> KernelExec<S> {
    /// CMATCH：统计角色区间 `[start, end)` 内角色变量等于 value 的角色数
    /// （Kotlin `VarMethods.kt:503-562 matchCount(chara=true)`；C# `FunctionMethodCreator.cs:4416-4508`）。
    /// 参数求值顺序照原版：先 start/end，再首参变量自身下标（含被丢弃的角色位），区间校验，
    /// 最后才是比较值表达式；每次扫描把首参下标的角色位替换为角色槽 `i`。
    pub(crate) fn eval_cmatch(&mut self, call_idx: u32, depth: &mut u32) -> Result<Value, ErbError> {
        let Some(e0) = self.call_arg_expr(call_idx, 0)? else {
            return Err(self.code_error("CMATCH函数: 第1个参数不能省略"));
        };
        let rec = self.image().expr(e0);
        if rec.kind != EXPR_SYS_INT && rec.kind != EXPR_SYS_STR {
            return Err(self.code_error("CMATCH函数: 第1个参数变量不是角色变量"));
        }
        let cr = self.image().call_expr(rec.a);
        let name = String::from_utf16_lossy(self.image().string(cr.name));
        let idx_exprs: Vec<ExprIdx> = (0..cr.arg_len)
            .map(|k| self.image().call_arg(cr.arg_start + k))
            .collect();
        let Some(id) = self.sys.resolve(&name) else {
            return Err(self.code_error(&format!("unknown system variable `{name}`")));
        };
        let Some(def) = self.sys.def(id) else {
            return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
        };
        if !def.storage.is_chara() {
            return Err(self.code_error("CMATCH函数: 第1个参数变量不是角色变量"));
        }
        let is_str = def.typ == VarType::Str;
        let n = self.sys.store().active_chara_count() as i64;
        let start = match self.eval_arg_at(call_idx, 2, depth)? {
            None => 0,
            Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };
        let end = match self.eval_arg_at(call_idx, 3, depth)? {
            None => n,
            Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };
        let mut full: Vec<i64> = Vec::with_capacity(idx_exprs.len());
        for ie in idx_exprs {
            let v = self.eval_value(ie)?;
            let Some(k) = value_to_i64(&v) else {
                return Err(self.exec_error(ExecErrorKind::InvalidOperand, "system variable index must be an integer"));
            };
            full.push(k);
        }
        let elem: Vec<i64> = if full.is_empty() { Vec::new() } else { full[1..].to_vec() };
        if start >= n || start < 0 || end > n || end < 0 {
            return Err(self.code_error(&format!(
                "函数 CMATCH 的角色范围无效（{start},{end}，角色数 {n}）"
            )));
        }
        let mut count = 0i64;
        if is_str {
            let target = match self.eval_arg_at(call_idx, 1, depth)? {
                Some(Value::Str(s)) => s,
                _ => ErbStr::empty(),
            };
            for i in start..end {
                let mut slot = Vec::with_capacity(1 + elem.len());
                slot.push(i);
                slot.extend_from_slice(&elem);
                if self.sys.read_str(id, &slot)? == target {
                    count += 1;
                }
            }
        } else {
            let target = match self.eval_arg_at(call_idx, 1, depth)? {
                None => 0,
                Some(v) => value_to_i64(&v)
                    .ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
            };
            for i in start..end {
                let mut slot = Vec::with_capacity(1 + elem.len());
                slot.push(i);
                slot.extend_from_slice(&elem);
                if self.read_int_sys_def(id, &slot)? == target {
                    count += 1;
                }
            }
        }
        Ok(Value::Int(count))
    }

    pub(crate) fn eval_find_element(
        &mut self,
        call_idx: u32,
        fn_name: &str,
        last: bool,
        depth: &mut u32,
    ) -> Result<Value, ErbError> {
        let Some(e0) = self.call_arg_expr(call_idx, 0)? else {
            return Err(self.code_error(&format!("{fn_name}函数: 第1个参数不能省略")));
        };
        if self.call_arg_expr(call_idx, 1)?.is_none() {
            return Err(self.code_error(&format!("{fn_name}函数: 第2个参数不能省略")));
        }
        // [W22-L2] 系统变量数组（EXPR_SYS_INT/STR）走 sys store 扫描；W14 的
        // `resolve_scan_array` 只覆盖 LOCAL/ARG/GLOBAL/DYN，系统数组在此分流。
        let e0_kind = self.image().expr(e0).kind;
        if e0_kind == crate::source::EXPR_SYS_INT || e0_kind == crate::source::EXPR_SYS_STR {
            return self.eval_find_element_sys_compiled(call_idx, fn_name, last, depth);
        }
        let start = match self.eval_arg_at(call_idx, 2, depth)? {
            None => 0,
            Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };
        let (is_str, target, len_u32) = self.resolve_scan_array(e0, fn_name)?;
        let len = len_u32 as i64;
        let end = match self.eval_arg_at(call_idx, 3, depth)? {
            None => len,
            Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };
        let exact = match self.eval_arg_at(call_idx, 4, depth)? {
            None => false,
            Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))? != 0,
        };
        if start < 0 || start > len {
            return Err(self.code_error(&format!(
                "函数 {fn_name} 的第 3 个参数({start})超出数组范围"
            )));
        }
        if end < 0 || end > len {
            return Err(self.code_error(&format!(
                "函数 {fn_name} 的第 4 个参数({end})超出数组范围"
            )));
        }
        if start >= end {
            return Ok(Value::Int(-1));
        }
        if is_str {
            // 字符串数组按正则匹配：Kotlin `VarMethods.kt:625-638` 第 2 参按 `.NET` 正则
            // 解释（`findElementRegex` → `dotNetRegex`，Rust `regex` 默认 Unicode 类即对齐
            // `(?U)` 口径）；非法正则报 `{fn}函数: 第2参数无法解析为正则表达式: ...`
            // （Kotlin `VarMethods.kt:627-632`；C# `FunctionMethodCreator.cs:4958-4961`）。
            // `isExact` 非 0 时判据 = **最左首个命中**恰好覆盖整串（Kotlin
            // `findElementWholeMatch` `VarMethods.kt:659-662`；C# `VariableEvaluator.cs:601-605`），
            // 不是整串锚定匹配。
            let pattern = match self.eval_arg_at(call_idx, 1, depth)? {
                Some(Value::Str(s)) => regex_pattern_from_units(s.units())
                    .map_err(|e| self.code_error(&e.message(fn_name)))?,
                _ => String::new(),
            };
            let re = self.cached_regex(&pattern).map_err(|e| {
                self.code_error(&format!(
                    "{fn_name}函数: 第2参数无法解析为正则表达式: {e}"
                ))
            })?;
            let hit_at = |i: i64| -> Result<bool, ErbError> {
                let cell: Option<ErbStr> = match target {
                    RefTarget::LocalStr(b) => b
                        .checked_add(i as u32)
                        .and_then(|x| self.locals_str.get(x as usize))
                        .map(|o| o.clone().unwrap_or_else(ErbStr::empty)),
                    RefTarget::GlobalStr(b) => b
                        .checked_add(i as u32)
                        .and_then(|x| self.globals_str.get(x as usize).cloned()),
                    RefTarget::ArgStr(b) => b
                        .checked_add(i as u32)
                        .and_then(|x| self.args_str.get(x as usize).cloned()),
                    _ => {
                        return Err(self.exec_error(
                            ExecErrorKind::UnsupportedExpression,
                            &format!("{fn_name} 数组目标类型尚未支持"),
                        ))
                    }
                };
                let Some(cell) = cell else {
                    return Ok(false);
                };
                regex_hit_units(&re, cell.units(), exact)
                    .map_err(|e| self.code_error(&e.message(fn_name)))
            };
            if last {
                let mut i = end - 1;
                while i >= start {
                    if hit_at(i)? {
                        return Ok(Value::Int(i));
                    }
                    i -= 1;
                }
            } else {
                for i in start..end {
                    if hit_at(i)? {
                        return Ok(Value::Int(i));
                    }
                }
            }
            return Ok(Value::Int(-1));
        }
        let want = match self.eval_arg_at(call_idx, 1, depth)? {
            None => 0,
            Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };
        if matches!(target, RefTarget::GlobalInt(_)) {
            self.refresh_result_shadow_from_store();
        }
        if matches!(target, RefTarget::GlobalInt(_)) {
            self.refresh_result_shadow_from_store();
        }
        let (arr, base): (&[i64], u32) = match target {
            RefTarget::LocalInt(b) => (&self.locals_int, b),
            RefTarget::GlobalInt(b) => (&self.globals_int, b),
            RefTarget::ArgInt(b) => (&self.args_int, b),
            _ => {
                return Err(self.exec_error(
                    ExecErrorKind::UnsupportedExpression,
                    &format!("{fn_name} 数组目标类型尚未支持"),
                ))
            }
        };
        let mut found = -1i64;
        if last {
            let mut i = end - 1;
            while i >= start {
                let idx = base.checked_add(i as u32).and_then(|x| arr.get(x as usize)).copied();
                if idx == Some(want) {
                    found = i;
                    break;
                }
                i -= 1;
            }
        } else {
            for i in start..end {
                let idx = base.checked_add(i as u32).and_then(|x| arr.get(x as usize)).copied();
                if idx == Some(want) {
                    found = i;
                    break;
                }
            }
        }
        let _ = exact;
        Ok(Value::Int(found))
    }

    /// `SUMARRAY(var[, start[, end]])`：整数数组区间求和（C# `FunctionMethodCreator.cs:4352-4415`
    /// + `VariableEvaluator.cs:385-437`；Kotlin `VarMethods.kt:200-202,420-453`）。
    pub(crate) fn eval_sum_array(&mut self, call_idx: u32, depth: &mut u32) -> Result<Value, ErbError> {
        let Some(e0) = self.call_arg_expr(call_idx, 0)? else {
            return Err(self.code_error("SUMARRAY函数: 第1个参数不能省略"));
        };
        let start = match self.eval_arg_at(call_idx, 1, depth)? {
            None => 0,
            Some(v) => value_to_i64(&v)
                .ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };
        let rec = self.image().expr(e0);
        if rec.kind == EXPR_SYS_INT {
            let (name, prefix) = self.sys_ref(rec.a)?;
            let Some(id) = self.sys.resolve(&name) else {
                return Err(self.code_error(&format!("函数 SUMARRAY 的第 1 个参数必须是变量引用 ({name})")));
            };
            let Some(def) = self.sys.def(id) else {
                return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
            };
            let want_prefix = def.rank as usize + usize::from(def.is_chara());
            if def.typ != VarType::Int || def.rank == 0 || prefix.len() != want_prefix || prefix.is_empty() {
                return Err(self.code_error("函数 SUMARRAY 的第 1 个参数必须是整数数组变量引用"));
            }
            let len = def.dims[(def.rank - 1) as usize] as i64;
            let end = match self.eval_arg_at(call_idx, 2, depth)? {
                None => len,
                Some(v) => value_to_i64(&v)
                    .ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
            };
            if start < 0 || start > len {
                return Err(self.code_error(&format!(
                    "函数 SUMARRAY 的第 2 个参数({start})超出数组范围"
                )));
            }
            if end < 0 || end > len {
                return Err(self.code_error(&format!(
                    "函数 SUMARRAY 的第 3 个参数({end})超出数组范围"
                )));
            }
            let mut acc = 0i64;
            // 扫描值替换最后一个下标：前缀保留 `indices.dropLast()`（Kotlin `elemIndices`
            // / `ScanSlot` `VarMethods.kt:361-388`；C# `VariableEvaluator.cs:385-427`）。
            let mut idx = prefix;
            idx.pop();
            idx.push(0);
            let last = idx.len() - 1;
            for i in start..end {
                idx[last] = i;
                acc = acc.wrapping_add(self.read_int_sys_def(id, &idx)?);
            }
            return Ok(Value::Int(acc));
        }
        let (is_str, target, len_u32) = self.resolve_scan_array(e0, "SUMARRAY")?;
        if is_str {
            return Err(self.code_error("函数 SUMARRAY 的第 1 个参数必须是整数数组变量引用"));
        }
        let len = len_u32 as i64;
        let end = match self.eval_arg_at(call_idx, 2, depth)? {
            None => len,
            Some(v) => value_to_i64(&v)
                .ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };
        if start < 0 || start > len {
            return Err(self.code_error(&format!(
                "函数 SUMARRAY 的第 2 个参数({start})超出数组范围"
            )));
        }
        if end < 0 || end > len {
            return Err(self.code_error(&format!(
                "函数 SUMARRAY 的第 3 个参数({end})超出数组范围"
            )));
        }
        if matches!(target, RefTarget::GlobalInt(_)) {
            self.refresh_result_shadow_from_store();
        }
        let (arr, base): (&[i64], u32) = match target {
            RefTarget::LocalInt(b) => (&self.locals_int, b),
            RefTarget::GlobalInt(b) => (&self.globals_int, b),
            RefTarget::ArgInt(b) => (&self.args_int, b),
            _ => {
                return Err(self.exec_error(
                    ExecErrorKind::UnsupportedExpression,
                    "SUMARRAY 数组目标类型尚未支持",
                ))
            }
        };
        let mut acc = 0i64;
        for i in start..end {
            if let Some(v) = base.checked_add(i as u32).and_then(|x| arr.get(x as usize)) {
                acc = acc.wrapping_add(*v);
            }
        }
        Ok(Value::Int(acc))
    }

    /// W25-L2 MAXARRAY/MINARRAY：非角色整数数组极值折叠
    /// （Kotlin `VarMethods.kt:208-211` 注册、`:420-463` `rangeFold(initial=null)`）。
    /// 与 `eval_sum_array` 同构（sys 数组 + RefTarget 两路），差异在 null-init 极值语义：
    /// 无条件先读 `start` 元素，`start==end` 返回该元素，`start==len` 由越界报错。
    pub(crate) fn eval_int_array_extreme(
        &mut self,
        call_idx: u32,
        depth: &mut u32,
        fn_name: &str,
        want_max: bool,
    ) -> Result<Value, ErbError> {
        let Some(e0) = self.call_arg_expr(call_idx, 0)? else {
            return Err(self.code_error(&format!("{fn_name}函数: 第1个参数不能省略")));
        };
        let start = match self.eval_arg_at(call_idx, 1, depth)? {
            None => 0,
            Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };
        let rec = self.image().expr(e0);
        if rec.kind == EXPR_SYS_INT {
            let (name, prefix) = self.sys_ref(rec.a)?;
            let Some(id) = self.sys.resolve(&name) else {
                return Err(self.code_error(&format!("函数 {fn_name} 的第 1 个参数必须是变量引用 ({name})")));
            };
            let Some(def) = self.sys.def(id) else {
                return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
            };
            let want_prefix = def.rank as usize + usize::from(def.is_chara());
            if def.typ != VarType::Int
                || def.rank == 0
                || prefix.len() != want_prefix
                || prefix.is_empty()
            {
                return Err(self.code_error(&format!("函数 {fn_name} 的第 1 个参数必须是整数数组变量引用")));
            }
            let len = def.dims[(def.rank - 1) as usize] as i64;
            let end = match self.eval_arg_at(call_idx, 2, depth)? {
                None => len,
                Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
            };
            if start < 0 || start > len {
                return Err(self.code_error(&format!(
                    "函数 {fn_name} 的第 2 个参数({start})超出数组范围"
                )));
            }
            if end < 0 || end > len {
                return Err(self.code_error(&format!(
                    "函数 {fn_name} 的第 3 个参数({end})超出数组范围"
                )));
            }
            if start >= len {
                return Err(self.code_error(&format!(
                    "函数 {fn_name} 的第 2 个参数({start})超出数组范围"
                )));
            }
            let mut idx = prefix;
            idx.pop();
            idx.push(0);
            let last = idx.len() - 1;
            idx[last] = start;
            let mut acc = self.read_int_sys_def(id, &idx)?;
            for i in (start + 1)..end {
                idx[last] = i;
                let v = self.read_int_sys_def(id, &idx)?;
                acc = if want_max { acc.max(v) } else { acc.min(v) };
            }
            return Ok(Value::Int(acc));
        }
        let (is_str, target, len_u32) = self.resolve_scan_array(e0, fn_name)?;
        if is_str {
            return Err(self.code_error(&format!("函数 {fn_name} 的第 1 个参数必须是整数数组变量引用")));
        }
        let len = len_u32 as i64;
        let end = match self.eval_arg_at(call_idx, 2, depth)? {
            None => len,
            Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };
        if start < 0 || start > len {
            return Err(self.code_error(&format!(
                "函数 {fn_name} 的第 2 个参数({start})超出数组范围"
            )));
        }
        if end < 0 || end > len {
            return Err(self.code_error(&format!(
                "函数 {fn_name} 的第 3 个参数({end})超出数组范围"
            )));
        }
        if matches!(target, RefTarget::GlobalInt(_)) {
            self.refresh_result_shadow_from_store();
        }
        let (arr, base): (&[i64], u32) = match target {
            RefTarget::LocalInt(b) => (&self.locals_int, b),
            RefTarget::GlobalInt(b) => (&self.globals_int, b),
            RefTarget::ArgInt(b) => (&self.args_int, b),
            _ => {
                return Err(self.exec_error(
                    ExecErrorKind::UnsupportedExpression,
                    &format!("{fn_name} 数组目标类型尚未支持"),
                ))
            }
        };
        let Some(first) = base
            .checked_add(start as u32)
            .and_then(|x| arr.get(x as usize))
        else {
            return Err(self.code_error(&format!(
                "函数 {fn_name} 的第 2 个参数({start})超出数组范围"
            )));
        };
        let mut acc = *first;
        for i in (start + 1)..end {
            if let Some(v) = base.checked_add(i as u32).and_then(|x| arr.get(x as usize)) {
                acc = if want_max { acc.max(*v) } else { acc.min(*v) };
            }
        }
        Ok(Value::Int(acc))
    }

    /// W25-L2 SUMCARRAY/MAXCARRAY/MINCARRAY：角色整数数组区间折叠
    /// （Kotlin `VarMethods.kt:203/209/211` 注册、`:466-500` `charaRangeFold`）。
    /// 与 `eval_cmatch` 同构（sys 角色变量、扫描槽 `[chara_i, elem...]`），参数位为 `[var, start?, end?]`。
    pub(crate) fn eval_chara_int_fold(
        &mut self,
        call_idx: u32,
        depth: &mut u32,
        fn_name: &str,
        mode: array_fold::ArrayFold,
    ) -> Result<Value, ErbError> {
        let Some(e0) = self.call_arg_expr(call_idx, 0)? else {
            return Err(self.code_error(&format!("{fn_name}函数: 第1个参数不能省略")));
        };
        let rec = self.image().expr(e0);
        if rec.kind != EXPR_SYS_INT {
            return Err(self.code_error(&format!("{fn_name}函数: 第1个参数变量不是角色整数变量")));
        }
        let cr = self.image().call_expr(rec.a);
        let name = String::from_utf16_lossy(self.image().string(cr.name));
        let idx_exprs: Vec<ExprIdx> = (0..cr.arg_len)
            .map(|k| self.image().call_arg(cr.arg_start + k))
            .collect();
        let Some(id) = self.sys.resolve(&name) else {
            return Err(self.code_error(&format!("unknown system variable `{name}`")));
        };
        let Some(def) = self.sys.def(id) else {
            return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
        };
        if !def.storage.is_chara() || def.typ != VarType::Int {
            return Err(self.code_error(&format!("{fn_name}函数: 第1个参数变量不是角色整数变量")));
        }
        let n = self.sys.store().active_chara_count() as i64;
        let start = match self.eval_arg_at(call_idx, 1, depth)? {
            None => 0,
            Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };
        let end = match self.eval_arg_at(call_idx, 2, depth)? {
            None => n,
            Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };
        let mut full: Vec<i64> = Vec::with_capacity(idx_exprs.len());
        for ie in idx_exprs {
            let v = self.eval_value(ie)?;
            let Some(k) = value_to_i64(&v) else {
                return Err(self.exec_error(ExecErrorKind::InvalidOperand, "system variable index must be an integer"));
            };
            full.push(k);
        }
        let elem: Vec<i64> = if full.is_empty() { Vec::new() } else { full[1..].to_vec() };
        if start >= n || start < 0 || end > n || end < 0 {
            return Err(self.code_error(&format!(
                "函数 {fn_name} 的角色范围无效（{start},{end}，角色数 {n}）"
            )));
        }
        let mut slot = Vec::with_capacity(1 + elem.len());
        slot.push(0);
        slot.extend_from_slice(&elem);
        let mut acc = match mode {
            array_fold::ArrayFold::Sum => 0i64,
            array_fold::ArrayFold::Max | array_fold::ArrayFold::Min => {
                slot[0] = start;
                self.read_int_sys_def(id, &slot)?
            }
        };
        let first_i = if mode == array_fold::ArrayFold::Sum {
            start
        } else {
            start + 1
        };
        for i in first_i..end {
            slot[0] = i;
            let v = self.read_int_sys_def(id, &slot)?;
            acc = match mode {
                array_fold::ArrayFold::Sum => acc.wrapping_add(v),
                array_fold::ArrayFold::Max => acc.max(v),
                array_fold::ArrayFold::Min => acc.min(v),
            };
        }
        Ok(Value::Int(acc))
    }

    /// W25-L2 MATCH：非角色数组区间内等于 target 的元素个数
    /// （Kotlin `VarMethods.kt:205` 注册、`:510-536` `matchCount(chara=false)`；CMATCH 角色支已由 `eval_cmatch` 承接）。
    /// 参数位 `[var, target, start?, end?]`；整数/字符串数组均支持。
    pub(crate) fn eval_match_array(
        &mut self,
        call_idx: u32,
        depth: &mut u32,
    ) -> Result<Value, ErbError> {
        let fn_name = "MATCH";
        let Some(e0) = self.call_arg_expr(call_idx, 0)? else {
            return Err(self.code_error("MATCH函数: 第1个参数不能省略"));
        };
        let start = match self.eval_arg_at(call_idx, 2, depth)? {
            None => 0,
            Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };
        let rec = self.image().expr(e0);
        if rec.kind == EXPR_SYS_INT || rec.kind == EXPR_SYS_STR {
            let (name, prefix) = self.sys_ref(rec.a)?;
            let Some(id) = self.sys.resolve(&name) else {
                return Err(self.code_error(&format!("函数 MATCH 的第 1 个参数必须是变量引用 ({name})")));
            };
            let Some(def) = self.sys.def(id) else {
                return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
            };
            if def.storage.is_chara() || def.rank == 0 {
                return Err(self.code_error("MATCH函数: 第1个参数变量不是非角色数组变量"));
            }
            let is_str = def.typ == VarType::Str;
            let len = def.dims[(def.rank - 1) as usize] as i64;
            let end = match self.eval_arg_at(call_idx, 3, depth)? {
                None => len,
                Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
            };
            if start < 0 || start > len {
                return Err(self.code_error(&format!("函数 MATCH 的第 3 个参数({start})超出数组范围")));
            }
            if end < 0 || end > len {
                return Err(self.code_error(&format!("函数 MATCH 的第 4 个参数({end})超出数组范围")));
            }
            let mut idx = prefix;
            idx.pop();
            idx.push(0);
            let last = idx.len() - 1;
            let mut count = 0i64;
            if is_str {
                let target = match self.eval_arg_at(call_idx, 1, depth)? {
                    Some(Value::Str(s)) => s,
                    _ => ErbStr::empty(),
                };
                for i in start..end {
                    idx[last] = i;
                    if self.sys.read_str(id, &idx)? == target {
                        count += 1;
                    }
                }
            } else {
                let target = match self.eval_arg_at(call_idx, 1, depth)? {
                    Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
                    None => 0,
                };
                for i in start..end {
                    idx[last] = i;
                    if self.read_int_sys_def(id, &idx)? == target {
                        count += 1;
                    }
                }
            }
            return Ok(Value::Int(count));
        }
        let (is_str, target, len_u32) = self.resolve_scan_array(e0, fn_name)?;
        let len = len_u32 as i64;
        let end = match self.eval_arg_at(call_idx, 3, depth)? {
            None => len,
            Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };
        if start < 0 || start > len {
            return Err(self.code_error(&format!("函数 MATCH 的第 3 个参数({start})超出数组范围")));
        }
        if end < 0 || end > len {
            return Err(self.code_error(&format!("函数 MATCH 的第 4 个参数({end})超出数组范围")));
        }
        if is_str {
            let want = match self.eval_arg_at(call_idx, 1, depth)? {
                Some(Value::Str(s)) => s,
                _ => ErbStr::empty(),
            };
            let eq_at = |i: i64| -> Result<bool, ErbError> {
                match target {
                    RefTarget::LocalStr(b) => {
                        let Some(cell) = b
                            .checked_add(i as u32)
                            .and_then(|x| self.locals_str.get(x as usize))
                        else {
                            return Ok(false);
                        };
                        Ok(cell
                            .as_ref()
                            .map(|s| s == &want)
                            .unwrap_or_else(|| want.is_empty()))
                    }
                    RefTarget::GlobalStr(b) => Ok(b
                        .checked_add(i as u32)
                        .and_then(|x| self.globals_str.get(x as usize))
                        .map(|s| s == &want)
                        .unwrap_or(false)),
                    RefTarget::ArgStr(b) => Ok(b
                        .checked_add(i as u32)
                        .and_then(|x| self.args_str.get(x as usize))
                        .map(|s| s == &want)
                        .unwrap_or(false)),
                    _ => Err(self.exec_error(ExecErrorKind::UnsupportedExpression, "MATCH 数组目标类型尚未支持")),
                }
            };
            let mut count = 0i64;
            for i in start..end {
                if eq_at(i)? {
                    count += 1;
                }
            }
            return Ok(Value::Int(count));
        }
        let want = match self.eval_arg_at(call_idx, 1, depth)? {
            Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
            None => 0,
        };
        if matches!(target, RefTarget::GlobalInt(_)) {
            self.refresh_result_shadow_from_store();
        }
        let (arr, base): (&[i64], u32) = match target {
            RefTarget::LocalInt(b) => (&self.locals_int, b),
            RefTarget::GlobalInt(b) => (&self.globals_int, b),
            RefTarget::ArgInt(b) => (&self.args_int, b),
            _ => return Err(self.exec_error(ExecErrorKind::UnsupportedExpression, "MATCH 数组目标类型尚未支持")),
        };
        let mut count = 0i64;
        for i in start..end {
            if let Some(v) = base.checked_add(i as u32).and_then(|x| arr.get(x as usize)) {
                if *v == want {
                    count += 1;
                }
            }
        }
        Ok(Value::Int(count))
    }

    /// W25-L2 STRJOIN(var[, delimiter[, start[, count]]])：字符串/整数数组区间拼接
    /// （Kotlin `fn/VarMethods.kt:276-307`；C# `FunctionMethodCreator.cs:5968-6020` +
    /// `VariableEvaluator.cs:439-497`）。首参为 1D 非角色数组：str 原样、int 取十进制；
    /// 分隔符缺省 ","，start 缺省 0，count 缺省 len-start。count<0 报第 4 参负数；
    /// end=start+count 按 long 回绕后做区间校验，start==len 且 count==0 合法返回空串。
    /// sys 引用路径按 `def.rank` 泛化末维扫描（Kotlin `elemIndices`/`ScanSlot`，
    /// 见下方 `prefix`/`idx` 折叠），2D/3D 已由 `tests/array_multidim.rs` 锁定；
    /// 非 sys 的 local/global/arg RefTarget 路径仍按 flat base+start 连续读，前导下标折叠待补。
    pub(crate) fn eval_str_join(&mut self, call_idx: u32, depth: &mut u32) -> Result<Value, ErbError> {
        let Some(e0) = self.call_arg_expr(call_idx, 0)? else {
            return Err(self.code_error("STRJOIN函数: 第1个参数不能省略"));
        };
        // 分隔符（arg1）：非字符串或缺省 → ","（Kotlin `as? Value.StrV)?.v ?: ","`）。
        let delimiter = match self.eval_arg_at(call_idx, 1, depth)? {
            Some(Value::Str(s)) => s,
            _ => ErbStr::from_str(","),
        };
        let start = match self.eval_arg_at(call_idx, 2, depth)? {
            None => 0i64,
            Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };
        let join_elems = |elems: &[ErbStr]| -> ErbStr {
            let mut out: Vec<u16> = Vec::new();
            for (k, e) in elems.iter().enumerate() {
                if k > 0 {
                    out.extend_from_slice(delimiter.units());
                }
                out.extend_from_slice(e.units());
            }
            ErbStr::from_units(&out)
        };
        let rec = self.image().expr(e0);
        if rec.kind == EXPR_SYS_INT || rec.kind == EXPR_SYS_STR {
            let (name, prefix) = self.sys_ref(rec.a)?;
            let Some(id) = self.sys.resolve(&name) else {
                return Err(self.code_error(&format!("函数 STRJOIN 的第 1 个参数必须是变量引用 ({name})")));
            };
            let Some(def) = self.sys.def(id) else {
                return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
            };
            if def.is_chara() || def.rank == 0 {
                return Err(self.code_error("函数 STRJOIN 的第 1 个参数必须是 1 维非角色数组变量引用"));
            }
            let is_str = def.typ == VarType::Str;
            if !is_str && def.typ != VarType::Int {
                return Err(self.code_error("函数 STRJOIN 的第 1 个参数必须是整数或字符串数组变量"));
            }
            let want_prefix = def.rank as usize;
            if prefix.len() != want_prefix || prefix.is_empty() {
                return Err(self.code_error("函数 STRJOIN 的第 1 个参数必须是 1 维数组变量引用"));
            }
            let len = def.dims[(def.rank - 1) as usize] as i64;
            let count = match self.eval_arg_at(call_idx, 3, depth)? {
                None => len - start,
                Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
            };
            if count < 0 {
                return Err(self.code_error(&format!("STRJOIN 第 4 个参数 {count} 为负数")));
            }
            let end = start.wrapping_add(count);
            if start < 0 || start > len || end < 0 || end > len {
                return Err(self.code_error(&format!(
                    "STRJOIN 区间 [{start},{end}) 越界（变量 {name} 长度 {len}）"
                )));
            }
            if count == 0 {
                return Ok(Value::Str(ErbStr::from_str("")));
            }
            let mut idx = prefix;
            idx.pop();
            idx.push(0);
            let last = idx.len() - 1;
            let mut elems: Vec<ErbStr> = Vec::with_capacity(count as usize);
            for i in start..end {
                idx[last] = i;
                if is_str {
                    elems.push(self.sys.read_str(id, &idx)?);
                } else {
                    let n = self.read_int_sys_def(id, &idx)?;
                    elems.push(ErbStr::from_str(&n.to_string()));
                }
            }
            return Ok(Value::Str(join_elems(&elems)));
        }
        let (is_str, target, len_u32) = self.resolve_scan_array(e0, "STRJOIN")?;
        let len = len_u32 as i64;
        let count = match self.eval_arg_at(call_idx, 3, depth)? {
            None => len - start,
            Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };
        if count < 0 {
            return Err(self.code_error(&format!("STRJOIN 第 4 个参数 {count} 为负数")));
        }
        let end = start.wrapping_add(count);
        if start < 0 || start > len || end < 0 || end > len {
            return Err(self.code_error(&format!("STRJOIN 区间 [{start},{end}) 越界（数组引用长度 {len}）")));
        }
        if count == 0 {
            return Ok(Value::Str(ErbStr::from_str("")));
        }
        let (s, e) = (start as usize, end as usize);
        let elems: Vec<ErbStr> = if is_str {
            match target {
                RefTarget::LocalStr(b) => {
                    let seg = self
                        .locals_str
                        .get(b as usize..b as usize + len as usize)
                        .ok_or_else(|| self.exec_error(ExecErrorKind::UnsupportedExpression, "STRJOIN 数组引用越界"))?;
                    seg[s..e]
                        .iter()
                        .map(|o| o.clone().unwrap_or_else(ErbStr::empty))
                        .collect()
                }
                RefTarget::GlobalStr(b) => {
                    let seg = self
                        .globals_str
                        .get(b as usize..b as usize + len as usize)
                        .ok_or_else(|| self.exec_error(ExecErrorKind::UnsupportedExpression, "STRJOIN 数组引用越界"))?;
                    seg[s..e].to_vec()
                }
                RefTarget::ArgStr(b) => {
                    let seg = self
                        .args_str
                        .get(b as usize..b as usize + len as usize)
                        .ok_or_else(|| self.exec_error(ExecErrorKind::UnsupportedExpression, "STRJOIN 数组引用越界"))?;
                    seg[s..e].to_vec()
                }
                _ => return Err(self.exec_error(ExecErrorKind::UnsupportedExpression, "STRJOIN 数组目标类型尚未支持")),
            }
        } else {
            if matches!(target, RefTarget::GlobalInt(_)) {
                self.refresh_result_shadow_from_store();
            }
            let (arr, base): (&[i64], u32) = match target {
                RefTarget::LocalInt(b) => (&self.locals_int, b),
                RefTarget::GlobalInt(b) => (&self.globals_int, b),
                RefTarget::ArgInt(b) => (&self.args_int, b),
                _ => return Err(self.exec_error(ExecErrorKind::UnsupportedExpression, "STRJOIN 数组目标类型尚未支持")),
            };
            let seg = arr
                .get(base as usize..(base as usize + len as usize))
                .ok_or_else(|| self.exec_error(ExecErrorKind::UnsupportedExpression, "STRJOIN 数组引用越界"))?;
            seg[s..e]
                .iter()
                .map(|n| ErbStr::from_str(&n.to_string()))
                .collect()
        };
        Ok(Value::Str(join_elems(&elems)))
    }
}
