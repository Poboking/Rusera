//! [W22-L2] FINDCHARA / FINDLASTCHARA ref-aware 分派。
//!
//! 语义锚（蛇版 4.981，与 1.824 同形）：
//! - C# `FunctionMethodCreator.cs:3334-3385`（`FindcharaMethod`：首参为 `VariableTerm`
//!   引用而非值；`elem = GetElementInt(1)` / `(1,2)`；start/end 区间与越界文案；
//!   字符串/整型两重载）、`:9058-9059`（`FINDCHARA`/`FINDLASTCHARA` 注册，`last` 标志）。
//! - C# `VariableEvaluator.cs:1469-1549`（`FindChara`：`startIndex >= lastIndex` 直接 -1；
//!   `FixedVariableTerm` 把角色位 `Index1` 替换为扫描槽；正向/反向扫描；字符串/整型相等
//!   比较；**无 LAST_CHARA 状态写**——全仓 C# 参考 `LAST_CHARA` 0 命中）。
//! - Kotlin `VarMethods.kt:750-782`（`findCharaVar`：`count = characters.count`、
//!   start 缺省 0 / end 缺省 count、越界文案第 3/4 参、`elem = ref.indices.drop(1)`、
//!   `last` 反向 `end-1 downTo start`、字符串目标缺省空串 / 整型目标缺省 0）。
//!
//! 第一实参是角色变量引用：编译表达式路径（`expr.rs` `eval_func_call`）与 AST 路径
//! （`getvar.rs` `eval_call_ast`）都在求值其余实参前保留变量名/下标，交本模块解析；
//! 扫描循环落在 `rusera-vm-store`（`VariableStore::find_chara_int/str`），exec 只做引用
//! 解析、区间/目标求值与错误文案。本模块不碰 `dispatch.rs`/`flow.rs`/`vm.rs`。

use rusera_vm_store::VarType;
use rusera_vm_types::{ErbError, ErbStr, ExecErrorKind, Value};

use crate::expr::{regex_hit_units, value_to_i64};
use crate::source::{FlatStmtSource, EXPR_SYS_INT, EXPR_SYS_STR};
use crate::sysvar::map_fault;
use crate::vm::KernelExec;

impl<S: FlatStmtSource> KernelExec<S> {
    /// 共享扫描核心：引用已解析为系统角色变量 `id`，`elem` 为角色位之后的固定分量下标。
    /// 返回命中角色槽；未命中返回 -1。区间校验对齐 C# `FunctionMethodCreator.cs:3370-3380`
    /// 与 Kotlin `VarMethods.kt:762-763`（start ∈ [0,count)、end ∈ [0,count]，end==count 合法）。
    pub(crate) fn scan_find_chara(
        &self,
        fn_name: &str,
        id: u32,
        is_str: bool,
        elem: &[i64],
        target_int: i64,
        target_str: &ErbStr,
        start: i64,
        end: i64,
        last: bool,
    ) -> Result<i64, ErbError> {
        let n = self.sys.store().active_chara_count() as i64;
        if n == 0 && start == 0 && end == 0 {
            // 缺省区间 [0,CHARANUM) 在开局前/DELALLCHARA 后为空：按 start>=end 立即未命中。
            return Ok(-1);
        }
        if start < 0 || start >= n {
            return Err(self.code_error(&format!(
                "{fn_name}函数: 第3个参数({start})超出角色位置范围"
            )));
        }
        if end < 0 || end > n {
            return Err(self.code_error(&format!(
                "{fn_name}函数: 第4个参数({end})超出角色位置范围"
            )));
        }
        let found = if is_str {
            self.sys
                .store()
                .find_chara_str(id, elem, target_str, start, end, last)
                .map_err(map_fault)?
        } else {
            self.sys
                .store()
                .find_chara_int(id, elem, target_int, start, end, last)
                .map_err(map_fault)?
        };
        Ok(found.unwrap_or(-1))
    }

    /// 编译表达式调用点（`expr.rs` `eval_func_call`）：首参为 `EXPR_SYS_INT/STR`
    /// 角色变量引用（`rec.a` = 系统变量调用记录，携带名字串与下标表达式表）。
    pub(crate) fn eval_find_chara_compiled(
        &mut self,
        call_idx: u32,
        fn_name: &str,
        last: bool,
        depth: &mut u32,
    ) -> Result<Value, ErbError> {
        let Some(e0) = self.call_arg_expr(call_idx, 0)? else {
            return Err(self.code_error(&format!("{fn_name}函数: 第1个参数不能省略")));
        };
        let rec = self.image().expr(e0);
        if rec.kind != EXPR_SYS_INT && rec.kind != EXPR_SYS_STR {
            return Err(self.code_error(&format!(
                "{fn_name}函数: 第1个参数变量不是角色变量"
            )));
        }
        let cr = self.image().call_expr(rec.a);
        let name = String::from_utf16_lossy(self.image().string(cr.name));
        let idx_exprs: Vec<u32> = (0..cr.arg_len)
            .map(|k| self.image().call_arg(cr.arg_start + k))
            .collect();
        let Some(id) = self.sys.resolve(&name) else {
            return Err(self.code_error(&format!("unknown system variable `{name}`")));
        };
        let Some(def) = self.sys.def(id) else {
            return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
        };
        if !def.storage.is_chara() {
            return Err(self.code_error(&format!(
                "{fn_name}函数: 第1个参数变量不是角色变量"
            )));
        }
        let is_str = def.typ == VarType::Str;

        // 求值引用自带下标；丢弃角色位（首下标），其余为固定分量 elem
        // （Kotlin `ref.indices.drop(1)`；扫描时角色位由 store 循环替换为 i）。
        let mut full: Vec<i64> = Vec::with_capacity(idx_exprs.len());
        for ie in idx_exprs {
            let v = self.eval_value(ie)?;
            let Some(k) = value_to_i64(&v) else {
                return Err(self.exec_error(
                    ExecErrorKind::InvalidOperand,
                    "system variable index must be an integer",
                ));
            };
            full.push(k);
        }
        let elem: Vec<i64> = if full.is_empty() {
            Vec::new()
        } else {
            full[1..].to_vec()
        };

        // 第 2 参目标：字符串分支取 Str（非 Str 按空串，Kotlin `as? StrV ?: ""`）；
        // 整型分支取 Int/Real 截断（非数值按 0，Kotlin `getIntValue ?: 0`）。只求值一次。
        let target = self.eval_arg_at(call_idx, 1, depth)?;
        let (target_int, target_str) = if is_str {
            let s = match target {
                Some(Value::Str(s)) => s,
                _ => ErbStr::empty(),
            };
            (0, s)
        } else {
            let i = match target {
                Some(v) => value_to_i64(&v).unwrap_or(0),
                None => 0,
            };
            (i, ErbStr::empty())
        };

        // 第 3/4 参区间：缺省 start=0、end=CHARANUM（C# `FunctionMethodCreator.cs:3361-3369`）。
        let n = self.sys.store().active_chara_count() as i64;
        let start = match self.eval_arg_at(call_idx, 2, depth)? {
            None => 0,
            Some(v) => value_to_i64(&v)
                .ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };
        let end = match self.eval_arg_at(call_idx, 3, depth)? {
            None => n,
            Some(v) => value_to_i64(&v)
                .ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };

        let hit = self.scan_find_chara(
            fn_name, id, is_str, &elem, target_int, &target_str, start, end, last,
        )?;
        Ok(Value::Int(hit))
    }

    /// [W22-L2] FINDELEMENT/FINDLASTELEMENT 系统变量数组扫描（编译表达式与 AST 共用）。
    ///
    /// 语义对齐 Kotlin `VarMethods.kt:592-645` 与 C# `VariableEvaluator.cs:559-635`：
    /// 首参是变量引用；扫描时**替换最后一个下标**（`prefix` = 引用下标去掉最后一个，
    /// 1 维数组即 `[i]`；角色数组固定前导角色位、扫末维），int 相等 / str 正则匹配；
    /// `exact` 时最左命中须恰好覆盖整串（`VariableEvaluator.cs:601-605,620-624`）；
    /// start/end 按末维长度校验，`start>=end` 直接 -1（`VariableEvaluator.cs:561-564`）。
    /// 与 FINDCHARA 替换**首下标**（角色槽）不同，二者不可混用。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn scan_find_element_sys(
        &mut self,
        fn_name: &str,
        id: u32,
        is_str: bool,
        prefix: &[i64],
        target_int: i64,
        pattern: &str,
        exact: bool,
        start: i64,
        end: i64,
        last: bool,
    ) -> Result<i64, ErbError> {
        let def = self
            .sys
            .def(id)
            .ok_or_else(|| self.exec_error(ExecErrorKind::Internal, "system variable definition missing"))?;
        let last_dim = def.dims[(def.rank as usize).saturating_sub(1)];
        let len = if last_dim > 0 {
            last_dim as i64
        } else {
            def.row_len as i64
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
            return Ok(-1);
        }
        if is_str {
            let re = self.cached_regex(pattern).map_err(|e| {
                self.code_error(&format!("{fn_name}函数: 第2参数无法解析为正则表达式: {e}"))
            })?;
            if last {
                let mut i = end - 1;
                while i >= start {
                    let mut slot = prefix.to_vec();
                    slot.push(i);
                    let text = self.sys.read_str(id, &slot)?;
                    let hit = regex_hit_units(&re, text.units(), exact)
                        .map_err(|e| self.code_error(&e.message(fn_name)))?;
                    if hit {
                        return Ok(i);
                    }
                    i -= 1;
                }
            } else {
                for i in start..end {
                    let mut slot = prefix.to_vec();
                    slot.push(i);
                    let text = self.sys.read_str(id, &slot)?;
                    let hit = regex_hit_units(&re, text.units(), exact)
                        .map_err(|e| self.code_error(&e.message(fn_name)))?;
                    if hit {
                        return Ok(i);
                    }
                }
            }
            return Ok(-1);
        }
        if last {
            let mut i = end - 1;
            while i >= start {
                let mut slot = prefix.to_vec();
                slot.push(i);
                if self.read_int_sys_def(id, &slot)? == target_int {
                    return Ok(i);
                }
                i -= 1;
            }
        } else {
            for i in start..end {
                let mut slot = prefix.to_vec();
                slot.push(i);
                if self.read_int_sys_def(id, &slot)? == target_int {
                    return Ok(i);
                }
            }
        }
        Ok(-1)
    }

    /// 编译表达式调用点（`expr.rs` `eval_func_call`）的 FINDELEMENT/FINDLASTELEMENT：
    /// 首参为 `EXPR_SYS_INT/STR` 系统变量引用（W14 的 `resolve_scan_array` 只覆盖
    /// LOCAL/ARG/GLOBAL/DYN，系统数组在此分流）。
    pub(crate) fn eval_find_element_sys_compiled(
        &mut self,
        call_idx: u32,
        fn_name: &str,
        last: bool,
        depth: &mut u32,
    ) -> Result<Value, ErbError> {
        let Some(e0) = self.call_arg_expr(call_idx, 0)? else {
            return Err(self.code_error(&format!("{fn_name}函数: 第1个参数不能省略")));
        };
        let rec = self.image().expr(e0);
        debug_assert!(rec.kind == EXPR_SYS_INT || rec.kind == EXPR_SYS_STR);
        let cr = self.image().call_expr(rec.a);
        let name = String::from_utf16_lossy(self.image().string(cr.name));
        let idx_exprs: Vec<u32> = (0..cr.arg_len)
            .map(|k| self.image().call_arg(cr.arg_start + k))
            .collect();
        let Some(id) = self.sys.resolve(&name) else {
            return Err(self.code_error(&format!("unknown system variable `{name}`")));
        };
        let Some(def) = self.sys.def(id) else {
            return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
        };
        let is_str = def.typ == VarType::Str;
        let last_dim = def.dims[(def.rank as usize).saturating_sub(1)];
        let len = if last_dim > 0 {
            last_dim as i64
        } else {
            def.row_len as i64
        };

        // 求值顺序照 Kotlin `findElement`（VarMethods.kt:601-640）：start → end → exact
        // → 引用自身下标 → 第 2 参目标。
        let start = match self.eval_arg_at(call_idx, 2, depth)? {
            None => 0,
            Some(v) => value_to_i64(&v)
                .ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };
        let end = match self.eval_arg_at(call_idx, 3, depth)? {
            None => len,
            Some(v) => value_to_i64(&v)
                .ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
        };
        let exact = match self.eval_arg_at(call_idx, 4, depth)? {
            None => false,
            Some(v) => value_to_i64(&v).ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))? != 0,
        };

        let mut full: Vec<i64> = Vec::with_capacity(idx_exprs.len());
        for ie in idx_exprs {
            let v = self.eval_value(ie)?;
            let Some(k) = value_to_i64(&v) else {
                return Err(self.exec_error(ExecErrorKind::InvalidOperand, "variable index must be an integer"));
            };
            full.push(k);
        }
        // 扫描替换最后一个下标（Kotlin `own.copyOf(own.size - 1)`）。
        let prefix: Vec<i64> = if full.len() >= 1 {
            full[..full.len() - 1].to_vec()
        } else {
            Vec::new()
        };

        let target = self.eval_arg_at(call_idx, 1, depth)?;
        let (target_int, pattern) = if is_str {
            let s = match target {
                Some(Value::Str(s)) => crate::expr::regex_pattern_from_units(s.units())
                    .map_err(|e| self.code_error(&e.message(fn_name)))?,
                _ => String::new(),
            };
            (0, s)
        } else {
            let i = match target {
                Some(v) => value_to_i64(&v).unwrap_or(0),
                None => 0,
            };
            (i, String::new())
        };

        let hit = self.scan_find_element_sys(
            fn_name, id, is_str, &prefix, target_int, &pattern, exact, start, end, last,
        )?;
        Ok(Value::Int(hit))
    }
}
