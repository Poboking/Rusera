// 由 expr.rs 按职责拆出的 KernelExec 方法；共享上下文仍由父模块提供。
use super::*;

impl<S: FlatStmtSource> KernelExec<S> {
    // ---- W25-L2 HTML 字符串族（Kotlin fn/HtmlMethods.kt:95-202 注册、:1068-1446 实现）----

    pub(crate) fn eval_str_arg(
        &mut self,
        call_idx: u32,
        i: u32,
        fn_name: &str,
        depth: &mut u32,
    ) -> Result<String, ErbError> {
        match self.eval_arg_at(call_idx, i, depth)? {
            Some(Value::Str(s)) => Ok(String::from_utf16_lossy(s.units())),
            Some(_) => Err(self.code_error(&format!("{fn_name}函数: 第{}个参数必须是字符串", i + 1))),
            None => Err(self.code_error(&format!("{fn_name}函数: 第{}个参数不能省略", i + 1))),
        }
    }

    /// HTML 字符串族专用实参提取：返回原 `ErbStr`（UTF-16 code units），**不**经
    /// `String::from_utf16_lossy`——孤立代理单元必须原样进入 HTML 出口（L34-P1-4）。
    pub(crate) fn eval_erbstr_arg(
        &mut self,
        call_idx: u32,
        i: u32,
        fn_name: &str,
        depth: &mut u32,
    ) -> Result<ErbStr, ErbError> {
        match self.eval_arg_at(call_idx, i, depth)? {
            Some(Value::Str(s)) => Ok(s),
            Some(_) => Err(self.code_error(&format!("{fn_name}函数: 第{}个参数必须是字符串", i + 1))),
            None => Err(self.code_error(&format!("{fn_name}函数: 第{}个参数不能省略", i + 1))),
        }
    }

    pub(crate) fn eval_int_arg(
        &mut self,
        call_idx: u32,
        i: u32,
        fn_name: &str,
        depth: &mut u32,
    ) -> Result<i64, ErbError> {
        match self.eval_arg_at(call_idx, i, depth)? {
            Some(v) => value_to_i64(&v)
                .ok_or_else(|| self.code_error(&format!("{fn_name}函数: 第{}个参数需要数值", i + 1))),
            None => Err(self.code_error(&format!("{fn_name}函数: 第{}个参数不能省略", i + 1))),
        }
    }

    /// HTML_SUBSTRING 把首/剩余段写回 RESULTS:0/1（Kotlin HtmlMethods.kt:123-125，cap 守卫）。
    /// 两段均为 UTF-16 units（可含代理对/孤立代理单元），用 `ErbStr::from_units` 保真写回。
    pub(crate) fn write_results_str_pair(&mut self, head: &[u16], tail: &[u16]) -> Result<(), ErbError> {
        let id = self.sys.resolve("RESULTS").ok_or_else(|| {
            self.exec_error(ExecErrorKind::Internal, "RESULTS system variable definition missing")
        })?;
        let def = self.sys.def(id).ok_or_else(|| {
            self.exec_error(ExecErrorKind::Internal, "RESULTS system variable definition missing")
        })?;
        if def.typ != VarType::Str || def.rank != 1 || def.storage.is_chara() {
            return Err(self.code_error("RESULTS 系统变量不是一维字符串数组"));
        }
        let cap = def.dims.first().copied().unwrap_or(0) as i64;
        if cap > 0 {
            self.sys
                .write_str(id, &[0], ErbStr::from_units(head))?;
        }
        if cap > 1 {
            self.sys
                .write_str(id, &[1], ErbStr::from_units(tail))?;
        }
        Ok(())
    }

    /// HTML_STRINGLEN(htmlStr[, flag])：flag=0/缺省返回全角字数 `2*width/fontSize` 向上取整；
    /// flag 非 0 返回原始像素宽（Kotlin HtmlMethods.kt:102-113）。
    pub(crate) fn eval_html_string_len(
        &mut self,
        call_idx: u32,
        depth: &mut u32,
    ) -> Result<Value, ErbError> {
        let src = self.eval_erbstr_arg(call_idx, 0, "HTML_STRINGLEN", depth)?;
        let fs = self.host_mut().map(|h| h.effective_font_size()).unwrap_or(18).max(1);
        let strict = rusera_vm_fn::StrictHtmlMeasure::new(fs);
        let width = match self.host_mut().and_then(|h| h.font_measure_port()) {
            Some(port) => { let m = strict.with_port(port); rusera_vm_fn::html_string_length(src.units(), 1, &m) }
            None => rusera_vm_fn::html_string_length(src.units(), 1, &strict),
        };
        let plain = match self.eval_arg_at(call_idx, 1, depth)? {
            None => true,
            Some(v) => value_to_i64(&v).map(|n| n == 0).ok_or_else(|| {
                self.code_error("HTML_STRINGLEN函数: 第2个参数需要数值")
            })?,
        };
        if !plain {
            return Ok(Value::Int(width));
        }
        let twice = 2 * width;
        let round_up = if twice % fs != 0 { 1 } else { 0 };
        let result = if width >= 0 {
            twice / fs + round_up
        } else {
            twice / fs - round_up
        };
        Ok(Value::Int(result))
    }

    /// HTML_SUBSTRING(htmlStr, length)：按全角字数预算截断，返回首段并写 RESULTS:0/1
    /// （Kotlin HtmlMethods.kt:117-127 + :1262-1340）。
    pub(crate) fn eval_html_substring(
        &mut self,
        call_idx: u32,
        depth: &mut u32,
    ) -> Result<Value, ErbError> {
        let src = self.eval_erbstr_arg(call_idx, 0, "HTML_SUBSTRING", depth)?;
        let length = self.eval_int_arg(call_idx, 1, "HTML_SUBSTRING", depth)?;
        let fs = self.host_mut().map(|h| h.effective_font_size()).unwrap_or(18).max(1);
        let strict = rusera_vm_fn::StrictHtmlMeasure::new(fs);
        let (head, tail) = match self.host_mut().and_then(|h| h.font_measure_port()) {
            Some(port) => { let m = strict.with_port(port); rusera_vm_fn::html_substring(src.units(), length, &m) }
            None => rusera_vm_fn::html_substring(src.units(), length, &strict),
        };
        self.write_results_str_pair(&head, &tail)?;
        Ok(Value::Str(ErbStr::from_units(&head)))
    }

    /// HTML_STRINGLINES(htmlStr, length)：反复截断取剩余段直到空，返回行数
    /// （Kotlin HtmlMethods.kt:131-148）。
    pub(crate) fn eval_html_string_lines(
        &mut self,
        call_idx: u32,
        depth: &mut u32,
    ) -> Result<Value, ErbError> {
        let src = self.eval_erbstr_arg(call_idx, 0, "HTML_STRINGLINES", depth)?;
        let width = self.eval_int_arg(call_idx, 1, "HTML_STRINGLINES", depth)?;
        let fs = self.host_mut().map(|h| h.effective_font_size()).unwrap_or(18).max(1);
        let strict = rusera_vm_fn::StrictHtmlMeasure::new(fs);
        let n = match self.host_mut().and_then(|h| h.font_measure_port()) {
            Some(port) => { let m = strict.with_port(port); rusera_vm_fn::html_string_lines(src.units(), width, &m) }
            None => rusera_vm_fn::html_string_lines(src.units(), width, &strict),
        };
        Ok(Value::Int(n))
    }

    /// HTML_ESCAPE(str)：`& > < " '` 五字符转义（Kotlin HtmlMethods.kt:157-159、:1366-1382）。
    pub(crate) fn eval_html_escape(
        &mut self,
        call_idx: u32,
        depth: &mut u32,
    ) -> Result<Value, ErbError> {
        let src = self.eval_erbstr_arg(call_idx, 0, "HTML_ESCAPE", depth)?;
        Ok(Value::Str(ErbStr::from_units(&html_core::html_escape(src.units()))))
    }

    /// HTML_TOPLAINTEXT(str)：删标签后还原实体（Kotlin HtmlMethods.kt:152-154、:1352）。
    pub(crate) fn eval_html_toplaintext(
        &mut self,
        call_idx: u32,
        depth: &mut u32,
    ) -> Result<Value, ErbError> {
        let src = self.eval_erbstr_arg(call_idx, 0, "HTML_TOPLAINTEXT", depth)?;
        let plain = html_core::html_to_plain_text(src.units())
            .map_err(|e| self.code_error(&format!("HTML_TOPLAINTEXT: {}", e.message)))?;
        Ok(Value::Str(ErbStr::from_units(&plain)))
    }

    /// 把函数实参里的变量引用表达式解码成可写 `VarRef`（REGEXPMATCH 4 参 RefInt 回写用）。
    pub(crate) fn ref_var_from_expr(&self, e: ExprIdx) -> Option<VarRef> {
        let rec = self.image().expr(e);
        match rec.kind {
            EXPR_LOCAL_INT => Some(VarRef::LocalInt(rec.a)),
            EXPR_LOCAL_STR => Some(VarRef::LocalStr(rec.a)),
            EXPR_GLOBAL_INT => Some(VarRef::GlobalInt(rec.a)),
            EXPR_GLOBAL_STR => Some(VarRef::GlobalStr(rec.a)),
            EXPR_ARG_INT => Some(VarRef::ArgInt(rec.a)),
            EXPR_ARG_STR => Some(VarRef::ArgStr(rec.a)),
            EXPR_SYS_INT => Some(VarRef::SysInt(rec.a)),
            EXPR_SYS_STR => Some(VarRef::SysStr(rec.a)),
            EXPR_DYN_INT => Some(VarRef::DynInt(rec.a)),
            EXPR_DYN_STR => Some(VarRef::DynStr(rec.a)),
            _ => None,
        }
    }

    /// 表达式代表的数组声明维数（REGEXPMATCH 4 参 RefString1D 的维数闸）。
    /// REF 形参的命名元数据只有占位 rank=0，此时由帧级别名证明其绑定的是实参数组，
    /// 允许按一维反射视图继续（写回仍经 `resolve_scan_array`/`ref_write_str` 检查边界）。
    pub(crate) fn expr_array_rank(&self, e: ExprIdx) -> Option<u8> {
        let rec = self.image().expr(e);
        let fn_id = self.frames.last().map(|f| f.fn_id).unwrap_or(u32::MAX);
        match rec.kind {
            EXPR_SYS_INT | EXPR_SYS_STR => {
                let cr = self.image().call_expr(rec.a);
                let units = self.image().string(cr.name);
                let id = self.sys.resolve_units(units)?;
                self.sys.def(id).map(|d| d.rank)
            }
            EXPR_LOCAL_INT | EXPR_LOCAL_STR => {
                let is_str = rec.kind == EXPR_LOCAL_STR;
                let vr = if is_str { VarRef::LocalStr(rec.a) } else { VarRef::LocalInt(rec.a) };
                let rank = self.image().var_meta_at(fn_id, vr).map(|nv| nv.rank)?;
                if rank == 0 {
                    let f = self.frames.last().copied()?;
                    self.ref_alias_for_value(&f, rec.a, is_str).map(|_| 1)
                } else {
                    Some(rank)
                }
            }
            EXPR_ARG_INT | EXPR_ARG_STR => {
                let is_str = rec.kind == EXPR_ARG_STR;
                let vr = if is_str { VarRef::ArgStr(rec.a) } else { VarRef::ArgInt(rec.a) };
                self.image().var_meta_at(fn_id, vr).map(|nv| nv.rank)
            }
            EXPR_GLOBAL_INT | EXPR_GLOBAL_STR => {
                let is_str = rec.kind == EXPR_GLOBAL_STR;
                let vr = if is_str { VarRef::GlobalStr(rec.a) } else { VarRef::GlobalInt(rec.a) };
                self.image().var_meta_at(fn_id, vr).map(|nv| nv.rank)
            }
            EXPR_DYN_INT | EXPR_DYN_STR => {
                self.image().dyn_var(rec.a).map(|d| d.dims_len as u8)
            }
            _ => None,
        }
    }

    /// REGEXPMATCH：2 参只计数；3 参开关非 0 写 RESULT[1]+RESULTS；4 参 RefInt+RefString1D 回写
    /// （Kotlin fn/PureMethods.kt:1204-1264）。
    pub(crate) fn eval_regexp_match(
        &mut self,
        call_idx: u32,
        depth: &mut u32,
    ) -> Result<Value, ErbError> {
        let src = self.eval_erbstr_arg(call_idx, 0, "REGEXPMATCH", depth)?;
        let pattern_units = self.eval_erbstr_arg(call_idx, 1, "REGEXPMATCH", depth)?;
        let pattern = regex_pattern_from_units(pattern_units.units())
            .map_err(|e| self.code_error(&e.message("REGEXPMATCH")))?;
        let re = self.cached_regex(&pattern).map_err(|e| {
            self.code_error(&format!("REGEXPMATCH函数: 第2参数无法解析为正则表达式: {e}"))
        })?;
        let group_count = re.group_count() as i64;
        let src_units = src.units();

        let has_arg2 = self.call_arg_expr(call_idx, 2)?.is_some();
        let has_arg3 = self.call_arg_expr(call_idx, 3)?.is_some();

        if has_arg3 {
            // 4 参：第 3 位 RefInt 收组数，第 4 位 RefString1D 收组值（Kotlin :1241-1255）。
            let e2 = self
                .call_arg_expr(call_idx, 2)?
                .ok_or_else(|| self.code_error("函数 REGEXPMATCH 的第 3 个参数必须是整数变量"))?;
            let count_var = self
                .ref_var_from_expr(e2)
                .ok_or_else(|| self.code_error("函数 REGEXPMATCH 的第 3 个参数必须是整数变量"))?;
            self.write_int_var(count_var, group_count)?;

            let e3 = self.call_arg_expr(call_idx, 3)?.unwrap();
            let kind = self.image().expr(e3).kind;
            if kind == EXPR_SYS_STR {
                // 系统字符串一维数组（如 RESULTS）：按声明容量平铺写回，写满后只计数。
                let rec = self.image().expr(e3);
                let (name, _idx) = self.sys_ref(rec.a)?;
                let id = self
                    .sys
                    .resolve(&name)
                    .ok_or_else(|| self.code_error(&format!("unknown system variable `{name}`")))?;
                let def = self
                    .sys
                    .def(id)
                    .ok_or_else(|| self.exec_error(ExecErrorKind::Internal, "system variable definition missing"))?;
                if def.typ != VarType::Str || def.rank != 1 || def.storage.is_chara() {
                    return Err(self.code_error("函数 REGEXPMATCH 的第 4 个参数必须是 1 维字符串数组变量"));
                }
                let cap = def.dims.first().copied().unwrap_or(0) as usize;
                let out = regexp_match_units_capped(&re, src_units, cap)
                    .map_err(|e| self.code_error(&e.message("REGEXPMATCH")))?;
                for (n, g) in out.groups.iter().enumerate() {
                    self.sys.write_str(id, &[n as i64], g.clone())?;
                }
                return Ok(Value::Int(out.count));
            }
            // 局部/全局/形参/动态字符串数组：仅一维可收组值，写回错误原样上抛。
            let (is_str, target, len) = self.resolve_scan_array(e3, "REGEXPMATCH")?;
            if !is_str {
                return Err(self.code_error("函数 REGEXPMATCH 的第 4 个参数必须是 1 维字符串数组变量"));
            }
            if self.expr_array_rank(e3).is_some_and(|rank| rank != 1) {
                return Err(self.code_error("函数 REGEXPMATCH 的第 4 个参数必须是 1 维字符串数组变量"));
            }
            let out = regexp_match_units_capped(&re, src_units, len as usize)
                .map_err(|e| self.code_error(&e.message("REGEXPMATCH")))?;
            for (n, g) in out.groups.iter().enumerate() {
                self.ref_write_str(target, n as u32, g.clone())?;
            }
            return Ok(Value::Int(out.count));
        }
        if has_arg2 {
            // 3 参：第 3 位开关非 0 时 RESULT[1]=组数（含 0 组），RESULTS 接组值（Kotlin :1233-1240）。
            let switch = match self.eval_arg_at(call_idx, 2, depth)? {
                None => 0,
                Some(v) => value_to_i64(&v).ok_or_else(|| {
                    self.code_error("REGEXPMATCH函数: 第3个参数需要数值")
                })?,
            };
            if switch != 0 {
                let result_id = self
                    .sys
                    .resolve("RESULT")
                    .ok_or_else(|| self.code_error("RESULT 系统变量未定义"))?;
                self.sys
                    .write_int(result_id, &[1], group_count)?;
                // lowering 将脚本的 RESULT:1 映射为保留全局槽；必须与系统镜像双写。
                self.write_int_var(VarRef::GlobalInt(1), group_count)?;
                if let Some(results_id) = self.sys.resolve("RESULTS") {
                    let cap = self
                        .sys
                        .def(results_id)
                        .and_then(|d| d.dims.first().copied())
                        .unwrap_or(0) as usize;
                    let out = regexp_match_units_capped(&re, src_units, cap)
                        .map_err(|e| self.code_error(&e.message("REGEXPMATCH")))?;
                    for (n, g) in out.groups.iter().enumerate() {
                        self.sys.write_str(results_id, &[n as i64], g.clone())?;
                    }
                    return Ok(Value::Int(out.count));
                }
            }
        }
        let out = regexp_match_units_capped(&re, src_units, 0)
            .map_err(|e| self.code_error(&e.message("REGEXPMATCH")))?;
        Ok(Value::Int(out.count))
    }
    /// W25-L2 INRANGEARRAY/INRANGECARRAY：统计区间内落在半开 `[lo, hi)` 的元素个数
    /// （Kotlin `VarMethods.kt:219-220` 注册、`:688-726` `inRangeCount`；右开区间，`:682-684`）。
    /// 参数位 `[var, lo, hi, start?, end?]`；`chara=true` 走角色槽 `[chara_i, elem...]`。
    pub(crate) fn eval_inrange_count(
        &mut self,
        call_idx: u32,
        depth: &mut u32,
        fn_name: &str,
        chara: bool,
    ) -> Result<Value, ErbError> {
        let Some(e0) = self.call_arg_expr(call_idx, 0)? else {
            return Err(self.code_error(&format!("{fn_name}函数: 第1个参数不能省略")));
        };
        let lo = match self.eval_arg_at(call_idx, 1, depth)? {
            Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
            None => 0,
        };
        let hi = match self.eval_arg_at(call_idx, 2, depth)? {
            Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
            None => 0,
        };
        let start = match self.eval_arg_at(call_idx, 3, depth)? {
            None => 0,
            Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };
        let rec = self.image().expr(e0);
        if chara {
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
            let end = match self.eval_arg_at(call_idx, 4, depth)? {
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
            let mut count = 0i64;
            for i in start..end {
                slot[0] = i;
                let v = self.read_int_sys_def(id, &slot)?;
                if v >= lo && v < hi {
                    count += 1;
                }
            }
            return Ok(Value::Int(count));
        }
        if rec.kind == EXPR_SYS_INT {
            let (name, prefix) = self.sys_ref(rec.a)?;
            let Some(id) = self.sys.resolve(&name) else {
                return Err(self.code_error(&format!("函数 {fn_name} 的第 1 个参数必须是变量引用 ({name})")));
            };
            let Some(def) = self.sys.def(id) else {
                return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
            };
            if def.storage.is_chara() || def.typ != VarType::Int || def.rank == 0 {
                return Err(self.code_error(&format!("函数 {fn_name} 的第 1 个参数必须是非角色整数数组变量引用")));
            }
            let len = def.dims[(def.rank - 1) as usize] as i64;
            let end = match self.eval_arg_at(call_idx, 4, depth)? {
                None => len,
                Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
            };
            if start < 0 || start > len {
                return Err(self.code_error(&format!("函数 {fn_name} 的第 4 个参数({start})超出数组范围")));
            }
            if end < 0 || end > len {
                return Err(self.code_error(&format!("函数 {fn_name} 的第 5 个参数({end})超出数组范围")));
            }
            let mut idx = prefix;
            idx.pop();
            idx.push(0);
            let last = idx.len() - 1;
            let mut count = 0i64;
            for i in start..end {
                idx[last] = i;
                let v = self.read_int_sys_def(id, &idx)?;
                if v >= lo && v < hi {
                    count += 1;
                }
            }
            return Ok(Value::Int(count));
        }
        let (is_str, target, len_u32) = self.resolve_scan_array(e0, fn_name)?;
        if is_str {
            return Err(self.code_error(&format!("函数 {fn_name} 的第 1 个参数必须是整数数组变量引用")));
        }
        let len = len_u32 as i64;
        let end = match self.eval_arg_at(call_idx, 4, depth)? {
            None => len,
            Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };
        if start < 0 || start > len {
            return Err(self.code_error(&format!("函数 {fn_name} 的第 4 个参数({start})超出数组范围")));
        }
        if end < 0 || end > len {
            return Err(self.code_error(&format!("函数 {fn_name} 的第 5 个参数({end})超出数组范围")));
        }
        if matches!(target, RefTarget::GlobalInt(_)) {
            self.refresh_result_shadow_from_store();
        }
        let (arr, base): (&[i64], u32) = match target {
            RefTarget::LocalInt(b) => (&self.locals_int, b),
            RefTarget::GlobalInt(b) => (&self.globals_int, b),
            RefTarget::ArgInt(b) => (&self.args_int, b),
            _ => return Err(self.exec_error(ExecErrorKind::UnsupportedExpression, &format!("{fn_name} 数组目标类型尚未支持"))),
        };
        let mut count = 0i64;
        for i in start..end {
            if let Some(v) = base.checked_add(i as u32).and_then(|x| arr.get(x as usize)) {
                if *v >= lo && *v < hi {
                    count += 1;
                }
            }
        }
        Ok(Value::Int(count))
    }
}
