//! GETVAR / GETVARS：运行期把 ERB 变量表达式字符串解析成 `VarRef` 语义并求值。
//!
//! 语义锚（逐条）：
//! - Kotlin `VarMethods.kt:233-235` 注册（GETVAR→I，GETVARS→S）、`:787-831` `getVarValue`：
//!   第 1 参求值两次（第一次只进错误文案，第二次喂词法/表达式解析）；解析错误与
//!   `ExprParseException` 都是 CodeEE（前缀 `函数 GETVAR：` / `函数 GETVARS：`）；
//!   顶层 AST 必须是变量引用，否则 `"{exprStr}不是变量"`（求值之前，不跑表达式副作用）；
//!   最后按 wantStr 做 `"{exprStr}不是字符串型"` / `"{exprStr}不是整型"` 类型闸。
//! - C# `FunctionMethodCreator.cs:377-436`（GetVarMethod/GetVarsMethod）、`:388-389`、
//!   `:418-419`、`:811-812`（双求值同源）。
//! - Kotlin `core/expr/Parser.kt`：`reduceExpressionTerm`（:229）、`reduceTerm`（:339-438）、
//!   `reduceIdentifier`（:454-545）、`reduceVariable`（:590-607）、`buildVariableTerm`
//!   （:616-703）——下标省略补全、角色变量自动补 TARGET、RAND 省略/0 下标报错、未知标识符报错。
//! - Kotlin `core/expr/Operator.kt` 优先级（`&&/||` 0x40、位运算 0x50、比较 0x60-0x65、
//!   移位 0x70、加减 0x80、乘除模 0x90、一元 0x100、三目 `? ... # ...` 0x05/0x10）。
//! - 本 crate 不手抄变量名表：用户变量经 `FlatStmtSource::named_user_var`（由运行时
//!   `AdaptedImage` 的降级计划注入），系统变量/伪变量经 `SysVars`，特殊局部/结果槽走
//!   `KernelExec` 帧与镜像槽位数。解析/求值失败一律 CodeEE（可被 TRYC 捕获），
//!   未支持的声明（REF/CONST/CHARADATA/浮点等）原样带降级原因报错，不兜底 0/空串。

use rusera_vm_store::VarType;
use rusera_vm_types::{double_to_long, ErbError, ErbStr, ExecErrorKind, Value};

use crate::source::*;
use crate::sysvar::PseudoVarId;
use crate::vm::KernelExec;

mod ast;
use ast::*;

/// L32-P4-3：动态变量下标的小缓冲。ERB 变量最多三维，常规读/写/找元素路径
/// 全程栈内保存，不再为每次变量访问 `Vec::with_capacity` 做一次堆分配；
/// 畸形/扩展 AST 超过三维时透明溢出到堆，语义与 `Vec<i64>` 一致。
enum IndexBuffer {
    Inline { items: [i64; 3], len: u8 },
    Heap(Vec<i64>),
}

impl IndexBuffer {
    #[inline]
    fn new() -> Self {
        Self::Inline { items: [0; 3], len: 0 }
    }

    #[inline]
    fn push(&mut self, value: i64) {
        match self {
            Self::Inline { items, len } => {
                let n = *len as usize;
                if n < items.len() {
                    items[n] = value;
                    *len += 1;
                } else {
                    let mut heap = Vec::with_capacity(4);
                    heap.extend_from_slice(items);
                    heap.push(value);
                    *self = Self::Heap(heap);
                }
            }
            Self::Heap(values) => values.push(value),
        }
    }

    #[inline]
    fn as_slice(&self) -> &[i64] {
        match self {
            Self::Inline { items, len } => &items[..*len as usize],
            Self::Heap(values) => values,
        }
    }
}

#[cfg(test)]
mod allocation_regression_tests {
    use super::IndexBuffer;

    #[test]
    fn index_buffer_keeps_all_erb_dimensions_inline_and_spills_losslessly() {
        let mut idx = IndexBuffer::new();
        assert!(matches!(idx, IndexBuffer::Inline { .. }));
        idx.push(3);
        idx.push(-5);
        idx.push(7);
        // 1D/2D/3D 变量路径零堆分配：三个合法维度仍驻留栈内数组。
        assert!(matches!(idx, IndexBuffer::Inline { .. }));
        assert_eq!(&*idx, &[3, -5, 7]);

        // 超维度畸形 AST 不得截断或 panic；透明转堆并保持相同切片语义。
        idx.push(11);
        assert!(matches!(idx, IndexBuffer::Heap(_)));
        assert_eq!(&*idx, &[3, -5, 7, 11]);
        assert_eq!(idx.first(), Some(&3));
        assert_eq!(idx.last(), Some(&11));
        assert_eq!(&idx[1..3], &[-5, 7]);
    }
}

impl std::ops::Deref for IndexBuffer {
    type Target = [i64];
    #[inline]
    fn deref(&self) -> &[i64] {
        self.as_slice()
    }
}

#[cfg(test)]
mod pod_host_source_line_tests {
    use super::*;
    use crate::source::{FuncMeta, OP_RETURN};
    use crate::vm::ExecConfig;

    fn meta(name: &str, entry: u32, end: u32) -> FuncMeta {
        FuncMeta {
            name: name.to_string(),
            entry,
            end,
            local_int: 0,
            local_str: 0,
            arg_int: 0,
            arg_str: 0,
            int_required: 0,
            str_required: 0,
            int_defaults: Vec::new(),
            str_defaults: Vec::new(),
        }
    }

    #[test]
    fn ast_runtime_stateful_call_reports_active_stmt_source_line() {
        let mut b = ProgramBuilder::new();
        b.globals(1, 0);
        let zero = b.int_const(0);
        let pc = b.add_stmt(OP_RETURN, Site::Return { expr: zero });
        b.set_stmt_source_line(pc, 77);
        b.add_func(meta("MAIN", 0, 1));
        let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
        exec.set_host(rusera_vm_host::HostBundle::new());
        // 预算 0 只压帧不推进，保留 pc=0 作为当前语句上下文。
        let _paused = exec.call_function("MAIN", 0, 0).expect("call pauses at pc 0");
        let err = exec
            .eval_runtime_expr("GCREATE(0, 0, 1)")
            .expect_err("GCREATE width=0 must fail in AST stateful channel");
        match err {
            ErbError::Code { message, line, .. } => {
                assert_eq!(line, 77, "AST stateful CodeEE lost current source line: {message}");
                assert!(message.to_string().contains("宽度必须为正数"), "{message}");
            }
            other => panic!("expected CodeEE, got {other:?}"),
        }
    }
}

impl<S: FlatStmtSource> KernelExec<S> {
    /// `eval_func_call` 的 GETVAR/GETVARS 入口（check_arity 已通过）。
    pub(crate) fn eval_getvar_call(&mut self, call_idx: u32, want_str: bool) -> Result<Value, ErbError> {
        let fn_name = if want_str { "GETVARS" } else { "GETVAR" };
        if call_idx >= self.image().call_expr_count() {
            return Err(self.exec_error(rusera_vm_types::ExecErrorKind::InvalidOperand, "call expr index out of range"));
        }
        let cr = self.image().call_expr(call_idx);
        if cr.arg_len < 1 || cr.arg_start.saturating_add(cr.arg_len) > self.image().call_arg_count() {
            return Err(self.code_error(&format!("函数 {fn_name} 的第 1 个参数必须是字符串")));
        }
        let e = self.image().call_arg(cr.arg_start);
        if e == NO_EXPR {
            return Err(self.code_error(&format!("函数 {fn_name} 的第 1 个参数必须是字符串")));
        }
        // 第一次求值：只取字符串做错误文案（Kotlin VarMethods.kt:790-793）。
        let first = self.eval_value(e)?;
        let expr_str = self.getvar_first_string(&first, fn_name)?;
        // 第二次求值：才喂给词法/表达式解析（:800-804；C# :388-389 / :418-419）。
        let second = self.eval_value(e)?;
        let parse_input = self.getvar_first_string(&second, fn_name)?;
        self.getvar_finish(&expr_str, &parse_input, want_str)
    }

    fn getvar_first_string(&self, v: &Value, fn_name: &str) -> Result<String, ErbError> {
        match v {
            Value::Str(s) => Ok(s.to_string()),
            _ => Err(self.code_error(&format!("函数 {fn_name} 的第 1 个参数必须是字符串"))),
        }
    }

    fn getvar_finish(&mut self, expr_str: &str, parse_input: &str, want_str: bool) -> Result<Value, ErbError> {
        let fn_name = if want_str { "GETVARS" } else { "GETVAR" };
        let toks = match lex(parse_input) {
            Ok(t) => t,
            Err(msg) => return Err(self.code_error(&format!("函数 {fn_name}：{msg}"))),
        };
        if toks.is_empty() {
            return Err(self.code_error(&format!("函数 {fn_name}：无法解释为表达式 \"{expr_str}\"")));
        }
        let mut p = Parser::new(self, toks);
        let ast = match p.parse_top() {
            Ok(Some(a)) => a,
            Ok(None) => {
                return Err(self.code_error(&format!("函数 {fn_name}：无法解释为表达式 \"{expr_str}\"")))
            }
            Err(msg) => return Err(self.code_error(&format!("函数 {fn_name}：{msg}"))),
        };
        // 顶层必须是变量项（求值前判定；含副作用表达式一次都不跑）。
        if !matches!(ast, Ast::Var(_)) {
            return Err(self.code_error(&format!("{expr_str}不是变量")));
        }
        let v = self.eval_ast(&ast)?;
        if want_str {
            match &v {
                Value::Str(_) => Ok(v),
                _ => Err(self.code_error(&format!("{expr_str}不是字符串型"))),
            }
        } else {
            match &v {
                Value::Int(_) => Ok(v),
                _ => Err(self.code_error(&format!("{expr_str}不是整型"))),
            }
        }
    }

    // [W22-L5] SETVAR：运行期把第 1 参求值为字符串（字面量 / 字符串变量 / 插值串均可），
    // 再把该串重新解析为变量表达式并写单个元素，成功返回 1。
    // 语义锚：蛇版 4.981 Creator.Method.cs:610-658（SetVarMethod：name 单次 GetStrValue
    // :624、ReduceExpressionTerm :626-627、必须 VariableTerm :629、常量 / 非变量 fail-closed
    // :631-632 与 :656、按目标类型 SetValue :633-653、return 1 :654）；Kotlin 移植
    // VarWriteMethods.kt:66-87（恰好 2 参；ADR-005 修正类型键：字符串目标非 Str→IsNotStr、
    // 整数目标非 Int→IsNotInt，:76-85）。写活槽 write_int_var / write_str_var，与 GETVAR 读
    // 路径 eval_var 同一寻址，保证写后同帧 GETVAR / 后续读可见；系统变量走 self.sys 写通道。
    pub(crate) fn eval_setvar_call(&mut self, call_idx: u32) -> Result<Value, ErbError> {
        if call_idx >= self.image().call_expr_count() {
            return Err(self.exec_error(
                rusera_vm_types::ExecErrorKind::InvalidOperand,
                "call expr index out of range",
            ));
        }
        let cr = self.image().call_expr(call_idx);
        if cr.arg_len < 2 || cr.arg_start.saturating_add(cr.arg_len) > self.image().call_arg_count() {
            return Err(self.code_error("函数 SETVAR：需要 2 个参数（变量名, 值）"));
        }
        // 第 1 参求值两次：第一次取串做错误文案，第二次喂词法 / 解析（对齐 GETVAR 与
        // Kotlin VarWriteMethods.kt:67/:70；C# 4.981 为单次，移植侧照 1.824 双求值）。
        let e0 = self.image().call_arg(cr.arg_start);
        if e0 == NO_EXPR {
            return Err(self.code_error("函数 SETVAR：第 1 个参数必须是字符串"));
        }
        let first = self.eval_value(e0)?;
        let name_text = self.setvar_name_string(&first)?;
        let second = self.eval_value(e0)?;
        let parse_text = self.setvar_name_string(&second)?;
        // 第 2 参（值）。
        let e1 = self.image().call_arg(cr.arg_start + 1);
        if e1 == NO_EXPR {
            return Err(self.code_error("函数 SETVAR：缺少第 2 个参数"));
        }
        let value = self.eval_value(e1)?;
        // 解析变量名表达式；顶层必须是变量项（C# :629 非 VariableTerm → IsNotVar）。
        let ast = self.parse_setvar_ast(&parse_text, &name_text)?;
        let Ast::Var(node) = ast else {
            return Err(self.code_error(&format!("{parse_text}不是变量")));
        };
        self.write_dynamic_var(&node, &name_text, value)?;
        Ok(Value::Int(1))
    }

    // [W25-L2] EXISTVAR：动态变量存在性/类型标志位（Kotlin `fn/VarWriteMethods.kt:172-186,489-498`；
    // C# FunctionMethodCreator.cs:437-499）。mode=0/缺省返回位掩码 1=int、2=str、4=const、8=二维、16=三维；
    // mode!=0 时把首参当表达式解析，可解析→1，任何失败→0（Kotlin :178-184）。
    pub(crate) fn eval_existvar_call(&mut self, call_idx: u32) -> Result<Value, ErbError> {
        let cr = self.image().call_expr(call_idx);
        if cr.arg_len < 1 {
            return Err(self.code_error("函数 EXISTVAR：需要 1 个参数（变量名）"));
        }
        let e0 = self.image().call_arg(cr.arg_start);
        let name = match self.eval_value(e0)? {
            Value::Str(s) => s.to_string(),
            _ => return Err(self.code_error("函数 EXISTVAR：第 1 个参数必须是字符串")),
        };
        let mode = if cr.arg_len >= 2 {
            match self.eval_value(self.image().call_arg(cr.arg_start + 1))? {
                Value::Int(n) => n,
                _ => 0,
            }
        } else {
            0
        };
        if mode != 0 {
            return Ok(Value::Int(if self.parse_setvar_ast(&name, &name).is_ok() {
                1
            } else {
                0
            }));
        }
        let ast = match self.parse_setvar_ast(&name, &name) {
            Ok(a) => a,
            Err(_) => return Ok(Value::Int(0)),
        };
        let Ast::Var(node) = ast else {
            return Ok(Value::Int(0));
        };
        Ok(Value::Int(self.existvar_flags(&node.target)))
    }

    /// EXISTVAR mode=0 位掩码；const 位取 store `VarDef.is_const`（Kotlin VariableStore.kt:719-721）。
    fn existvar_flags(&self, target: &Target) -> i64 {
        let mut flags = 0i64;
        match target {
            Target::SysInt { id } => {
                flags |= 1;
                if let Some(def) = self.sys.def(*id) {
                    if def.is_const {
                        flags |= 4;
                    }
                    if def.rank == 2 {
                        flags |= 8;
                    }
                    if def.rank == 3 {
                        flags |= 16;
                    }
                }
            }
            Target::SysStr { id } => {
                flags |= 2;
                if let Some(def) = self.sys.def(*id) {
                    if def.is_const {
                        flags |= 4;
                    }
                    if def.rank == 2 {
                        flags |= 8;
                    }
                    if def.rank == 3 {
                        flags |= 16;
                    }
                }
            }
            Target::User { rank, is_str, .. } => {
                if *is_str {
                    flags |= 2;
                } else {
                    flags |= 1;
                }
                if *rank == 2 {
                    flags |= 8;
                }
                if *rank == 3 {
                    flags |= 16;
                }
                let fn_id = self.frames.last().map(|f| f.fn_id).unwrap_or(u32::MAX);
                if let Target::User { slot, base, is_str, .. } = target {
                    let is_const = match slot {
                        UserSlot::Local => self
                            .image()
                            .private_const_locals(fn_id)
                            .iter()
                            .any(|(b, len, s)| *s == *is_str && *base >= *b && *base < b.saturating_add(*len)),
                        UserSlot::Global => self.image().global_const_slot(*base, *is_str),
                    };
                    if is_const {
                        flags |= 4;
                    }
                }
            }
            Target::LocalInt | Target::ArgInt | Target::Result | Target::Count => flags |= 1,
            Target::LocalStr | Target::ArgStr => flags |= 2,
            Target::Pseudo(p) => {
                flags |= if p.is_str() { 2 } else { 1 };
                // C# `VariableToken.IsConst` 由 `__UNCHANGEABLE__` 位决定；4.981
                // `PseudoVariableToken` 全体保留只读位（VariableCode.cs:210-281）。
                flags |= 4;
            }
            Target::Unsupported(_) => {}
        }
        flags
    }

    // [W25-L2] VARSETEX：动态变量名区间赋值（Kotlin `fn/VarWriteMethods.kt:94-164,362-470`；
    // C# FunctionMethodCreator.cs:786-928）。第 1 参变量引用字符串（两次求值，同 SETVAR），
    // 第 2 参值，第 3 参 all 开关（缺省=true），第 4 参 start（缺省 0），第 5 参 end（缺省按维长度，3D 缺省 0）。
    pub(crate) fn eval_varsetex_call(&mut self, call_idx: u32) -> Result<Value, ErbError> {
        let cr = self.image().call_expr(call_idx);
        if cr.arg_len < 2
            || cr.arg_start.saturating_add(cr.arg_len) > self.image().call_arg_count()
        {
            return Err(self.code_error("函数 VARSETEX：需要 2..5 个参数（变量名, 值, [all, start, end]）"));
        }
        let e0 = self.image().call_arg(cr.arg_start);
        let first = self.eval_value(e0)?;
        let name_text = self.setvar_name_string(&first)?;
        let second = self.eval_value(e0)?;
        let parse_text = self.setvar_name_string(&second)?;
        let ast = self.parse_setvar_ast(&parse_text, &name_text)?;
        let Ast::Var(node) = ast else {
            return Err(self.code_error(&format!("{parse_text}不是变量")));
        };
        if node.is_no_arg {
            return Err(self.code_error(&format!("变量\"{name_text}\"缺少必要的参数")));
        }
        // 常量拒写（Kotlin requireWritableVarRef :288；系统常量位取 store）。
        if let Target::SysInt { id } | Target::SysStr { id } = &node.target {
            if let Some(def) = self.sys.def(*id) {
                if def.is_const {
                    return Err(self.code_error(&format!("变量 {name_text} 是常量，不能赋值")));
                }
            }
        }
        let prefix = self.eval_indices(&node)?;
        let dim = self.varsetex_dim(&node.target, prefix.len());
        let value = self.eval_value(self.image().call_arg(cr.arg_start + 1))?;
        let all = if cr.arg_len < 3 {
            true
        } else {
            match self.eval_value(self.image().call_arg(cr.arg_start + 2))? {
                Value::Int(n) => n != 0,
                _ => true,
            }
        };
        let start = if cr.arg_len >= 4 {
            self.eval_call_int(call_idx, 3)?
        } else {
            0
        };
        let end = if cr.arg_len >= 5 {
            self.eval_call_int(call_idx, 4)?
        } else {
            self.varsetex_default_end(&node.target, dim)
        };
        // 端点判界（Kotlin checkRangeEndpoint :334-341；枚举维 = dim-1）。
        let len = self.varsetex_dim_len(&node.target, dim.saturating_sub(1));
        if start < 0 || start > len {
            return Err(self.code_error(&format!(
                "变量 {name_text} 的区间起点 {start} 越界（长度 {len}）"
            )));
        }
        if end > len {
            return Err(self.code_error(&format!(
                "变量 {name_text} 的区间终点 {end} 越界（长度 {len}）"
            )));
        }
        self.varsetex_write(&node, &name_text, &prefix, dim, start, end, all, value)?;
        Ok(Value::Int(1))
    }

    fn eval_call_int(&mut self, call_idx: u32, i: u32) -> Result<i64, ErbError> {
        let cr = self.image().call_expr(call_idx);
        let e = self.image().call_arg(cr.arg_start + i);
        match self.eval_value(e)? {
            Value::Int(n) => Ok(n),
            Value::Real(r) => Ok(double_to_long(r.0)),
            _ => Err(self.code_error("函数 VARSETEX：参数必须是整数")),
        }
    }

    fn varsetex_dim(&self, target: &Target, prefix_len: usize) -> u8 {
        match target {
            Target::SysInt { id } | Target::SysStr { id } => self
                .sys
                .def(*id)
                .map(|d| d.rank)
                .unwrap_or(prefix_len as u8),
            Target::User { rank, .. } => *rank,
            Target::LocalInt
            | Target::LocalStr
            | Target::ArgInt
            | Target::ArgStr
            | Target::Result
            | Target::Count => 1,
            _ => prefix_len as u8,
        }
    }

    fn varsetex_dim_len(&self, target: &Target, dim: u8) -> i64 {
        let d = dim as usize;
        match target {
            Target::SysInt { id } | Target::SysStr { id } => self
                .sys
                .def(*id)
                .and_then(|def| def.dims.get(d).copied())
                .unwrap_or(0) as i64,
            Target::User { dims, .. } => dims.get(d).copied().unwrap_or(0) as i64,
            Target::LocalInt => self
                .frames
                .last()
                .map(|f| self.local_window_len(f.fn_id, f.int_len) as i64)
                .unwrap_or(0),
            Target::LocalStr => self
                .frames
                .last()
                .map(|f| self.local_window_len(f.fn_id, f.str_len) as i64)
                .unwrap_or(0),
            Target::ArgInt => self.frames.last().map(|f| f.arg_int_len as i64).unwrap_or(0),
            Target::ArgStr => self.frames.last().map(|f| f.arg_str_len as i64).unwrap_or(0),
            Target::Result => self.image().getvar_result_slots() as i64,
            Target::Count => self.image().getvar_count_slots() as i64,
            _ => 0,
        }
    }

    fn varsetex_default_end(&self, target: &Target, dim: u8) -> i64 {
        match dim {
            1 => self.varsetex_dim_len(target, 0),
            2 => self.varsetex_dim_len(target, 1),
            // Kotlin :108-109：三维分支重复判 IsArray2D，默认结束下标恒为 0。
            _ => 0,
        }
    }

    /// 区间逐格写；统一走 `write_node_cell`（sys/user/local/arg/result/count 同一写通道）。
    /// 下标折叠照 Kotlin `writeRangeInt/writeRangeStr`（VarWriteMethods.kt:362-470）：
    /// 2D 非 all 固定第 0 维、末维从 max(start, 前缀末位) 扫；3D 非 all 交换第 0/1 维。
    #[allow(clippy::too_many_arguments)]
    fn varsetex_write(
        &mut self,
        node: &VarNode,
        name: &str,
        prefix: &[i64],
        dim: u8,
        start: i64,
        end: i64,
        all: bool,
        value: Value,
    ) -> Result<(), ErbError> {
        let lo = start.max(0) as usize;
        let hi = end.max(0) as usize;
        match dim {
            1 => {
                for i in lo..hi {
                    self.write_node_cell(node, name, &[i as i64], value.clone())?;
                }
            }
            2 => {
                let i0 = prefix.first().copied().unwrap_or(0);
                let i1 = prefix.get(1).copied().unwrap_or(0);
                let scan_lo = start.max(i1) as usize;
                if all {
                    let rows = self.varsetex_dim_len(&node.target, 0) as usize;
                    for k in 0..rows {
                        for m in scan_lo..hi {
                            self.write_node_cell(node, name, &[k as i64, m as i64], value.clone())?;
                        }
                    }
                } else {
                    for m in scan_lo..hi {
                        self.write_node_cell(node, name, &[i0, m as i64], value.clone())?;
                    }
                }
            }
            3 => {
                let i0 = prefix.first().copied().unwrap_or(0);
                let i1 = prefix.get(1).copied().unwrap_or(0);
                let i2 = prefix.get(2).copied().unwrap_or(0);
                let scan_lo = start.max(i2) as usize;
                if all {
                    let d0 = self.varsetex_dim_len(&node.target, 0) as usize;
                    let d1 = self.varsetex_dim_len(&node.target, 1) as usize;
                    for n in 0..d0 {
                        for m in 0..d1 {
                            for j in scan_lo..hi {
                                self.write_node_cell(
                                    node,
                                    name,
                                    &[n as i64, m as i64, j as i64],
                                    value.clone(),
                                )?;
                            }
                        }
                    }
                } else {
                    // Kotlin :459-462：第 0/1 维交换。
                    for j in scan_lo..hi {
                        self.write_node_cell(node, name, &[i1, i0, j as i64], value.clone())?;
                    }
                }
            }
            _ => {
                // 0 维 / 非数组：Kotlin 原版无命中分支，整体 no-op（VarWriteMethods.kt:398,468）。
            }
        }
        Ok(())
    }

    fn setvar_name_string(&self, v: &Value) -> Result<String, ErbError> {
        match v {
            Value::Str(s) => Ok(s.to_string()),
            _ => Err(self.code_error("函数 SETVAR：第 1 个参数必须是字符串")),
        }
    }

    fn parse_setvar_ast(&mut self, parse_input: &str, expr_str: &str) -> Result<Ast, ErbError> {
        let toks = match lex(parse_input) {
            Ok(t) => t,
            Err(msg) => return Err(self.code_error(&format!("函数 SETVAR：{msg}"))),
        };
        if toks.is_empty() {
            return Err(self.code_error(&format!("函数 SETVAR：无法解释为表达式 \"{expr_str}\"")));
        }
        let mut p = Parser::new(self, toks);
        match p.parse_top() {
            Ok(Some(a)) => Ok(a),
            Ok(None) => Err(self.code_error(&format!("函数 SETVAR：无法解释为表达式 \"{expr_str}\""))),
            Err(msg) => Err(self.code_error(&format!("函数 SETVAR：{msg}"))),
        }
    }

    /// W26-L2 STRFORM 复用：把运行期表单串内层表达式（`{expr}`/`%expr%`/`\@cond?…\@`）
    /// 经 getvar 同款 lex/Parser/eval_ast 求值为 [`Value`]。错误原样上抛，由 STRFORM
    /// 调用点包成 `STRFORM函数: 字符串"…"展开错误: …`（Kotlin fn/PureMethods.kt:1822-1834）。
    pub(crate) fn eval_runtime_expr(&mut self, src: &str) -> Result<Value, ErbError> {
        let toks = lex(src).map_err(|m| self.code_error(&m))?;
        if toks.is_empty() {
            return Err(self.code_error(&format!("无法解释为表达式 \"{src}\"")));
        }
        let mut p = Parser::new(self, toks);
        let ast = match p.parse_top() {
            Ok(Some(a)) => a,
            Ok(None) => return Err(self.code_error(&format!("无法解释为表达式 \"{src}\""))),
            Err(m) => return Err(self.code_error(&m)),
        };
        self.eval_ast(&ast)
    }

    /// 历史名称兼容别名：实现返回 [`Value`]（可能是 Int/Real/Str），并非只看字符串；
    /// 新调用统一使用 [`Self::eval_runtime_expr`]。
    pub(crate) fn eval_runtime_expr_str(&mut self, src: &str) -> Result<Value, ErbError> {
        self.eval_runtime_expr(src)
    }

    /// 按 GETVAR 读路径（eval_var）同一寻址写活槽；类型闸按 ADR-005 取目标真确键。
    fn write_dynamic_var(
        &mut self,
        node: &VarNode,
        name: &str,
        value: Value,
    ) -> Result<(), ErbError> {
        if node.is_no_arg {
            return Err(self.code_error(&format!("变量\"{name}\"缺少必要的参数")));
        }
        let idx = self.eval_indices(node)?;
        self.write_node_cell(node, name, &idx, value)
    }

    /// 按给定下标写单个变量格（SETVAR 与 VARSETEX 区间写共用同一写通道，铁律 11）。
    fn write_node_cell(
        &mut self,
        node: &VarNode,
        name: &str,
        idx: &[i64],
        value: Value,
    ) -> Result<(), ErbError> {
        match &node.target {
            Target::Unsupported(reason) => Err(self.code_error(reason)),
            Target::User { slot, base, len, dims, rank, is_str } => {
                let flat = self.flatten_indices(&node.name, &idx, *dims, *rank)?;
                if flat >= *len {
                    return Err(self.oob_error(&node.name, 1, flat as i64));
                }
                let pos = base
                    .checked_add(flat)
                    .ok_or_else(|| self.oob_error(&node.name, 1, flat as i64))?;
                if *is_str {
                    let Value::Str(s) = value else {
                        return Err(self.code_error(&format!("{name}不是字符串型")));
                    };
                    let vr = match slot {
                        UserSlot::Local => VarRef::LocalStr(pos),
                        UserSlot::Global => VarRef::GlobalStr(pos),
                    };
                    self.write_str_var(vr, s)
                } else {
                    let Value::Int(n) = value else {
                        return Err(self.code_error(&format!("{name}不是整型")));
                    };
                    let vr = match slot {
                        UserSlot::Local => VarRef::LocalInt(pos),
                        UserSlot::Global => VarRef::GlobalInt(pos),
                    };
                    self.write_int_var(vr, n)
                }
            }
            Target::LocalInt => {
                let i = *idx.first().unwrap_or(&0);
                let Some(f) = self.frames.last().copied() else {
                    return Err(self.code_error("LOCAL 在函数帧外不可用"));
                };
                if i < 0 || i as u64 >= self.local_window_len(f.fn_id, f.int_len) as u64 {
                    return Err(self.oob_error("LOCAL", 1, i));
                }
                let Value::Int(n) = value else {
                    return Err(self.code_error(&format!("{name}不是整型")));
                };
                self.write_int_var(VarRef::LocalInt(i as u32), n)
            }
            Target::LocalStr => {
                let i = *idx.first().unwrap_or(&0);
                let Some(f) = self.frames.last().copied() else {
                    return Err(self.code_error("LOCALS 在函数帧外不可用"));
                };
                if i < 0 || i as u64 >= self.local_window_len(f.fn_id, f.str_len) as u64 {
                    return Err(self.oob_error("LOCALS", 1, i));
                }
                let Value::Str(s) = value else {
                    return Err(self.code_error(&format!("{name}不是字符串型")));
                };
                self.write_str_var(VarRef::LocalStr(i as u32), s)
            }
            Target::ArgInt => {
                let i = *idx.first().unwrap_or(&0);
                let Some(f) = self.frames.last().copied() else {
                    return Err(self.code_error("ARG 在函数帧外不可用"));
                };
                if i < 0 || i as u64 >= f.arg_int_len as u64 {
                    return Err(self.oob_error("ARG", 1, i));
                }
                let Value::Int(n) = value else {
                    return Err(self.code_error(&format!("{name}不是整型")));
                };
                self.write_int_var(VarRef::ArgInt(i as u32), n)
            }
            Target::ArgStr => {
                let i = *idx.first().unwrap_or(&0);
                let Some(f) = self.frames.last().copied() else {
                    return Err(self.code_error("ARGS 在函数帧外不可用"));
                };
                if i < 0 || i as u64 >= f.arg_str_len as u64 {
                    return Err(self.oob_error("ARGS", 1, i));
                }
                let Value::Str(s) = value else {
                    return Err(self.code_error(&format!("{name}不是字符串型")));
                };
                self.write_str_var(VarRef::ArgStr(i as u32), s)
            }
            Target::Result => {
                let i = *idx.first().unwrap_or(&0);
                let limit = self.image().getvar_result_slots() as i64;
                if i < 0 || i >= limit {
                    return Err(self.oob_error("RESULT", 1, i));
                }
                let Value::Int(n) = value else {
                    return Err(self.code_error(&format!("{name}不是整型")));
                };
                self.write_int_var(VarRef::GlobalInt(i as u32), n)
            }
            Target::Count => {
                let i = *idx.first().unwrap_or(&0);
                let limit = self.image().getvar_count_slots() as i64;
                if i < 0 || i >= limit {
                    return Err(self.oob_error("COUNT", 1, i));
                }
                let base = self.image().getvar_count_base();
                let Value::Int(n) = value else {
                    return Err(self.code_error(&format!("{name}不是整型")));
                };
                self.write_int_var(VarRef::GlobalInt(base + i as u32), n)
            }
            Target::SysInt { id } => {
                let Value::Int(n) = value else {
                    return Err(self.code_error(&format!("{name}不是整型")));
                };
                self.write_int_sys_def(*id, &idx, n)
            }
            Target::SysStr { id } => {
                let Value::Str(s) = value else {
                    return Err(self.code_error(&format!("{name}不是字符串型")));
                };
                self.sys.write_str(*id, &idx, s)
            }
            Target::Pseudo(_) => Err(self.code_error(&format!("变量\"{name}\"为只读伪变量，SETVAR 不可写"))),
        }
    }

    fn eval_ast(&mut self, ast: &Ast) -> Result<Value, ErbError> {
        match ast {
            Ast::Int(v) => Ok(Value::Int(*v)),
            Ast::Str(s) => {
                let es = ErbStr::from_str(s);
                self.charge_string(&es)?;
                Ok(Value::Str(es))
            }
            Ast::Var(node) => self.eval_var(node),
            Ast::FuncCall { name, args } => self.eval_call_ast(name, args),
            Ast::Unary { op, operand } => {
                let v = self.eval_ast(operand)?;
                self.eval_unary_value(*op, v)
            }
            Ast::IncDec { operand, delta, prefix } => {
                let Ast::Var(node) = operand.as_ref() else {
                    return Err(self.code_error("自增/自减目标必须是整数变量"));
                };
                let old = self.eval_var(node)?;
                let Value::Int(i) = old else {
                    return Err(self.code_error("自增/自减目标必须是整数变量"));
                };
                let (new, result) = self.inc_dec_values(i, *delta, *prefix)?;
                let var_ref = self.varref_of(node)?;
                self.write_int_var(var_ref, new)?;
                Ok(Value::Int(result))
            }
            Ast::Ternary { cond, then_e, else_e } => {
                let c = self.eval_ast(cond)?;
                if self.value_truthy(&c)? {
                    self.eval_ast(then_e)
                } else {
                    self.eval_ast(else_e)
                }
            }
            Ast::Binary { op, left, right } => self.eval_binary(op, left, right),
        }
    }

    fn eval_call_ast(&mut self, name: &str, args: &[Ast]) -> Result<Value, ErbError> {
        if let Some(fid) = self.image().resolve_function(name) {
            let mut vals = Vec::with_capacity(args.len());
            for a in args {
                vals.push(self.eval_ast(a)?);
            }
            return self.call_user_in_expr(fid, vals, false);
        }
        let Some(id) = rusera_vm_builtins::resolve_id(name) else {
            return Err(self.code_error(&format!("未定义的函数 {name}")));
        };
        rusera_vm_builtins::check_arity(id, args.len())?;
        if rusera_vm_builtins::handler_group(id).is_some() {
            let mut vals = Vec::with_capacity(args.len());
            for a in args {
                vals.push(Some(self.eval_ast(a)?));
            }
            return rusera_vm_builtins::invoke_named(name, &vals);
        }
        if name.eq_ignore_ascii_case("VARSIZE") {
            let mut vals = Vec::with_capacity(args.len());
            for a in args {
                vals.push(Some(self.eval_ast(a)?));
            }
            return self.eval_varsize(&vals);
        }
        if name.eq_ignore_ascii_case("GETVAR") || name.eq_ignore_ascii_case("GETVARS") {
            let want_str = name.eq_ignore_ascii_case("GETVARS");
            let fn_name = if want_str { "GETVARS" } else { "GETVAR" };
            let arg = &args[0];
            let first = self.eval_ast(arg)?;
            let expr_str = self.getvar_first_string(&first, fn_name)?;
            let second = self.eval_ast(arg)?;
            let parse_input = self.getvar_first_string(&second, fn_name)?;
            return self.getvar_finish(&expr_str, &parse_input, want_str);
        }
        // GETPALAMLV / GETEXPLV：等级表查找（C# `FunctionMethodCreator.cs:4864-4905` +
        // `VariableEvaluator.cs:245-262`；表在系统 store 的 PALAMLV/EXPLV）。
        if name.eq_ignore_ascii_case("GETPALAMLV") || name.eq_ignore_ascii_case("GETEXPLV") {
            let value = match self.eval_ast(&args[0])? {
                Value::Int(n) => n,
                _ => return Err(self.code_error("函数参数类型错误：需要数值")),
            };
            let maxlv = match self.eval_ast(&args[1])? {
                Value::Int(n) => n,
                _ => return Err(self.code_error("函数参数类型错误：需要数值")),
            };
            let table = if name.eq_ignore_ascii_case("GETPALAMLV") {
                "PALAMLV"
            } else {
                "EXPLV"
            };
            return Ok(Value::Int(self.eval_level_lookup(table, value, maxlv)?));
        }
        // GETCHARA / GETSPCHARA：角色表在系统 store（`NO`/`CFLAG`），引擎直接按 NO 扫描，
        // 不经宿主端口（`FsCharacterPort` 只持 CSV 模板）。C# `FunctionMethodCreator.cs:3133-3172`。
        if name.eq_ignore_ascii_case("GETCHARA") || name.eq_ignore_ascii_case("GETSPCHARA") {
            let no_arg = Some(self.eval_ast(&args[0])?);
            let sp_enabled = self
                .host
                .as_mut()
                .and_then(|h| h.character_port_mut())
                .is_some_and(|p| p.sp_chara_enabled());
            // SP 关闭时第 2 实参不求值（C# :3136-3152 只在 SP 开启后读 arguments[1]）。
            let want_arg = if name.eq_ignore_ascii_case("GETCHARA") && sp_enabled && args.len() > 1 {
                Some(self.eval_ast(&args[1])?)
            } else {
                None
            };
            return self.eval_chara_lookup(name, no_arg, want_arg, sp_enabled);
        }
        // [W22-L2] FINDCHARA/FINDLASTCHARA：AST 调用路径同样保留首参变量引用
        // （Ast::Var），交共享扫描核心（find_chara.rs scan_find_chara）。
        if name.eq_ignore_ascii_case("FINDCHARA") || name.eq_ignore_ascii_case("FINDLASTCHARA") {
            let last = name.eq_ignore_ascii_case("FINDLASTCHARA");
            return self.eval_find_chara_ast(name, args, last);
        }
        // [W22-L2] FINDELEMENT/FINDLASTELEMENT：AST 调用路径 ref-aware 数组扫描
        // （系统数组走 find_chara.rs 共享核心；Local/Arg/User/Result/Count 经 eval_var 读槽）。
        if name.eq_ignore_ascii_case("FINDELEMENT") || name.eq_ignore_ascii_case("FINDLASTELEMENT") {
            let last = name.eq_ignore_ascii_case("FINDLASTELEMENT");
            return self.eval_find_element_ast(name, args, last);
        }
        let stateful_ready = rusera_vm_builtins::stateful::handler_group(id).is_some()
            && rusera_vm_builtins::stateful::is_implemented(id)
            && self.host.is_some();
        if stateful_ready {
            let mut vals = Vec::with_capacity(args.len());
            for a in args {
                vals.push(Some(self.eval_ast(a)?));
            }
            let source_line = self.current_source_line();
            let Some(host) = self.host.as_mut() else {
                return Err(self.exec_error(rusera_vm_types::ExecErrorKind::Internal, "host missing after check"));
            };
            let out = host.invoke_stateful_named_at(name, &vals, source_line);
            if name.eq_ignore_ascii_case("HTML_POPPRINTINGSTR") {
                self.discard_pending_console_chunks();
            }
            return out;
        }
        rusera_vm_builtins::invoke_named(name, &[])
    }

    /// [W22-L2] AST 调用路径的 FINDCHARA/FINDLASTCHARA：首参必须是 `Ast::Var` 角色变量引用。
    /// 与编译表达式路径（`find_chara.rs::eval_find_chara_compiled`）共用 `scan_find_chara`。
    fn eval_find_chara_ast(&mut self, name: &str, args: &[Ast], last: bool) -> Result<Value, ErbError> {
        let Some(first) = args.first() else {
            return Err(self.code_error(&format!("{name}函数: 第1个参数不能省略")));
        };
        let Ast::Var(node) = first else {
            return Err(self.code_error(&format!("{name}函数: 第1个参数变量不是角色变量")));
        };
        let (id, is_str) = match node.target {
            Target::SysInt { id } => (id, false),
            Target::SysStr { id } => (id, true),
            _ => {
                return Err(self.code_error(&format!(
                    "{name}函数: 第1个参数变量不是角色变量"
                )))
            }
        };
        let Some(def) = self.sys.def(id) else {
            return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
        };
        if !def.storage.is_chara() {
            return Err(self.code_error(&format!(
                "{name}函数: 第1个参数变量不是角色变量"
            )));
        }
        // 求值引用自带下标；丢弃角色位（首下标），其余为固定分量 elem。
        let mut full = IndexBuffer::new();
        for ie in &node.indices {
            let v = self.eval_ast(ie)?;
            let Some(k) = crate::expr::value_to_i64(&v) else {
                return Err(self.exec_error(
                    ExecErrorKind::InvalidOperand,
                    "system variable index must be an integer",
                ));
            };
            full.push(k);
        }
        // 小缓冲持有完整引用下标；去掉角色位后直接借用切片，不再 `to_vec` 二次分配。
        let elem: &[i64] = if full.is_empty() {
            &[]
        } else {
            &full[1..]
        };

        // 第 2 参目标（只求值一次，按变量类型分支）。
        let target = match args.get(1) {
            Some(a) => Some(self.eval_ast(a)?),
            None => None,
        };
        let (target_int, target_str) = if is_str {
            let s = match target {
                Some(Value::Str(s)) => s,
                None => ErbStr::empty(),
                Some(_) => return Err(self.code_error(&format!("{name}函数: 第2个参数必须是字符串"))),
            };
            (0, s)
        } else {
            let i = match target {
                Some(v) => crate::expr::value_to_i64(&v).ok_or_else(|| {
                    self.code_error(&format!("{name}函数: 第2个参数必须是整数"))
                })?,
                None => 0,
            };
            (i, ErbStr::empty())
        };

        // 第 3/4 参区间：缺省 start=0、end=CHARANUM。
        let n = self.sys.store().active_chara_count() as i64;
        let start = match args.get(2) {
            Some(a) => crate::expr::value_to_i64(&self.eval_ast(a)?)
                .ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
            None => 0,
        };
        let end = match args.get(3) {
            Some(a) => crate::expr::value_to_i64(&self.eval_ast(a)?)
                .ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
            None => n,
        };

        let hit = self.scan_find_chara(name, id, is_str, elem, target_int, &target_str, start, end, last)?;
        Ok(Value::Int(hit))
    }

    /// [W22-L2] FINDELEMENT/FINDLASTELEMENT 的 AST 调用入口（`eval_call_ast`）。
    /// 首参必须是 `Ast::Var` 引用；系统数组复用 `scan_find_element_sys`，其余数组目标
    /// （LOCAL/ARG/用户变量/RESULT/COUNT）克隆扫描节点并经 `eval_var` 逐槽读取，
    /// 保证 ref-aware（不把首参当值求值）。
    fn eval_find_element_ast(&mut self, name: &str, args: &[Ast], last: bool) -> Result<Value, ErbError> {
        let Some(first) = args.first() else {
            return Err(self.code_error(&format!("{name}函数: 第1个参数不能省略")));
        };
        let Ast::Var(node) = first else {
            return Err(self.code_error(&format!("{name}函数: 第1个参数必须是变量引用")));
        };
        if matches!(&node.target, Target::Pseudo(_) | Target::Unsupported(_)) {
            return Err(self.code_error(&format!("{name}函数: 第1个参数必须是数组变量引用")));
        }

        // 引用下标只求值一次；扫描替换最后一个下标（Kotlin `own.copyOf(own.size - 1)`）。
        let mut full = IndexBuffer::new();
        for ie in &node.indices {
            let v = self.eval_ast(ie)?;
            let Some(k) = crate::expr::value_to_i64(&v) else {
                return Err(self.exec_error(ExecErrorKind::InvalidOperand, "variable index must be an integer"));
            };
            full.push(k);
        }
        let prefix: &[i64] = if !full.is_empty() {
            &full[..full.len() - 1]
        } else {
            &[]
        };

        let is_str = matches!(
            &node.target,
            Target::SysStr { .. }
                | Target::LocalStr
                | Target::ArgStr
                | Target::User { is_str: true, .. }
        );
        let sys_id = match &node.target {
            Target::SysInt { id } | Target::SysStr { id } => Some(*id),
            _ => None,
        };
        let len = match &node.target {
            Target::LocalInt | Target::LocalStr => self
                .frames
                .last()
                .map(|f| {
                    if is_str {
                        self.local_window_len(f.fn_id, f.str_len)
                    } else {
                        self.local_window_len(f.fn_id, f.int_len)
                    }
                })
                .unwrap_or(0) as i64,
            Target::ArgInt | Target::ArgStr => self
                .frames
                .last()
                .map(|f| if is_str { f.arg_str_len } else { f.arg_int_len })
                .unwrap_or(0) as i64,
            Target::User { len, rank, dims, .. } => {
                if *rank > 0 && dims[*rank as usize - 1] > 0 {
                    dims[*rank as usize - 1] as i64
                } else {
                    *len as i64
                }
            }
            Target::Result => self.image().getvar_result_slots() as i64,
            Target::Count => self.image().getvar_count_slots() as i64,
            _ => 0,
        };

        let start = match args.get(2) {
            Some(a) => crate::expr::value_to_i64(&self.eval_ast(a)?)
                .ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
            None => 0,
        };
        let end = match args.get(3) {
            Some(a) => crate::expr::value_to_i64(&self.eval_ast(a)?)
                .ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?,
            None => len,
        };
        let exact = match args.get(4) {
            Some(a) => crate::expr::value_to_i64(&self.eval_ast(a)?)
                .ok_or_else(|| self.code_error("函数参数类型错误：需要数值"))?
                != 0,
            None => false,
        };
        let target_val = match args.get(1) {
            Some(a) => Some(self.eval_ast(a)?),
            None => None,
        };

        if let Some(id) = sys_id {
            let (target_int, pattern) = if is_str {
                let s = match &target_val {
                    Some(Value::Str(s)) => crate::expr::regex_pattern_from_units(s.units())
                        .map_err(|e| self.code_error(&e.message(name)))?,
                    None => String::new(),
                    Some(_) => return Err(self.code_error(&format!("{name}函数: 第2个参数必须是字符串"))),
                };
                (0, s)
            } else {
                (
                    match &target_val {
                        Some(v) => crate::expr::value_to_i64(v).ok_or_else(|| {
                            self.code_error(&format!("{name}函数: 第2个参数必须是整数"))
                        })?,
                        None => 0,
                    },
                    String::new(),
                )
            };
            let hit = self.scan_find_element_sys(
                name, id, is_str, prefix, target_int, &pattern, exact, start, end, last,
            )?;
            return Ok(Value::Int(hit));
        }

        // 非系统数组：区间校验后克隆扫描节点，逐槽经 eval_var 读取（复用全部 Target 读路径）。
        if start < 0 || start > len {
            return Err(self.code_error(&format!(
                "函数 {name} 的第 3 个参数({start})超出数组范围"
            )));
        }
        if end < 0 || end > len {
            return Err(self.code_error(&format!(
                "函数 {name} 的第 4 个参数({end})超出数组范围"
            )));
        }
        if start >= end {
            return Ok(Value::Int(-1));
        }
        let prefix_asts: Vec<Ast> = prefix.iter().map(|v| Ast::Int(*v)).collect();
        let indices: Vec<i64> = if last {
            (start..end).rev().collect()
        } else {
            (start..end).collect()
        };
        // 每次扫描复用同一 VarNode 外壳与 indices Vec 容量；只替换扫描位，
        // 不再 clone 整棵首参 AST，也不再为每个候选重复分配 prefix_asts。
        let mut scan = VarNode {
            name: node.name.clone(),
            target: node.target.clone(),
            indices: Vec::with_capacity(prefix_asts.len() + 1),
            is_no_arg: node.is_no_arg,
        };

        if is_str {
            let pattern = match &target_val {
                Some(Value::Str(s)) => crate::expr::regex_pattern_from_units(s.units())
                    .map_err(|e| self.code_error(&e.message(name)))?,
                None => String::new(),
                Some(_) => return Err(self.code_error(&format!("{name}函数: 第2个参数必须是字符串"))),
            };
            let re = self.cached_regex(&pattern).map_err(|e| {
                self.code_error(&format!("{name}函数: 第2参数无法解析为正则表达式: {e}"))
            })?;
            for i in indices {
                scan.indices.clear();
            scan.indices.extend(prefix_asts.iter().cloned());
            scan.indices.push(Ast::Int(i));
            if let Value::Str(s) = self.eval_var(&scan)? {
                    let hit = crate::expr::regex_hit_units(&re, s.units(), exact)
                        .map_err(|e| self.code_error(&e.message(name)))?;
                    if hit {
                        return Ok(Value::Int(i));
                    }
                }
            }
            return Ok(Value::Int(-1));
        }

        let want = match &target_val {
            Some(v) => crate::expr::value_to_i64(v).ok_or_else(|| {
                self.code_error(&format!("{name}函数: 第2个参数必须是整数"))
            })?,
            None => 0,
        };
        for i in indices {
            scan.indices.clear();
            scan.indices.extend(prefix_asts.iter().cloned());
            scan.indices.push(Ast::Int(i));
            if let Value::Int(v) = self.eval_var(&scan)? {
                if v == want {
                    return Ok(Value::Int(i));
                }
            }
        }
        Ok(Value::Int(-1))
    }

    fn eval_binary(&mut self, op: &str, left: &Ast, right: &Ast) -> Result<Value, ErbError> {
        // 短路逻辑：对齐表达式求值常见语义，避免右侧副作用被白跑。
        if op == "&&" || op == "||" {
            let l = self.eval_ast(left)?;
            let lb = self.require_bool(&l)?;
            if op == "&&" && !lb {
                return Ok(Value::Int(0));
            }
            if op == "||" && lb {
                return Ok(Value::Int(1));
            }
            let r = self.eval_ast(right)?;
            let rb = self.require_bool(&r)?;
            return Ok(Value::Int(if rb { 1 } else { 0 }));
        }
        let l = self.eval_ast(left)?;
        let r = self.eval_ast(right)?;
        self.eval_binary_value(op, &l, &r)
    }

    fn value_truthy(&self, v: &Value) -> Result<bool, ErbError> {
        self.require_bool(v)
    }

    fn oob_error(&self, name: &str, arg: usize, value: i64) -> ErbError {
        // Kotlin LangText.kt OoRVarArg：数组变量"{0}"的第{1}参数({2})超出数组范围
        self.code_error(&format!("数组变量\"{name}\"的第{arg}参数({value})超出数组范围"))
    }

    fn eval_indices(&mut self, node: &VarNode) -> Result<IndexBuffer, ErbError> {
        let mut idx = IndexBuffer::new();
        for e in &node.indices {
            let v = self.eval_ast(e)?;
            match v {
                Value::Int(i) => idx.push(i),
                Value::Real(r) => idx.push(double_to_long(r.0)),
                Value::Str(s) => {
                    // [W25-L1] 字符串下标（含解析器对裸关键字标识符的回落）经 owner
                    // 变量的 ERD/CSV 关键字表解析为整数；与编译期 EXPR_KEYWORD_INDEX 同口径。
                    let keyword = String::from_utf16_lossy(s.units());
                    let position = idx.len();
                    let resolved =
                        self.resolve_dynamic_keyword_index(&node.name, position, &keyword)?;
                    idx.push(resolved);
                }
            }
        }
        Ok(idx)
    }

    fn flatten_indices(&self, name: &str, idx: &[i64], dims: [u32; 3], rank: u8) -> Result<u32, ErbError> {
        let r = rank as usize;
        if idx.len() != r {
            return Err(self.code_error(&format!("变量 {name} 的下标个数不符（需要 {r} 个）")));
        }
        let mut flat: u64 = 0;
        for d in 0..r {
            let v = idx[d];
            let dim = dims[d] as i64;
            if v < 0 || v >= dim {
                return Err(self.oob_error(name, d + 1, v));
            }
            flat = flat * (dims[d] as u64) + v as u64;
        }
        u32::try_from(flat).map_err(|_| self.oob_error(name, r.max(1), flat as i64))
    }

    fn eval_var(&mut self, node: &VarNode) -> Result<Value, ErbError> {
        if matches!(node.target, Target::Unsupported(_)) {
            if let Target::Unsupported(reason) = &node.target {
                return Err(self.code_error(reason));
            }
        }
        if node.is_no_arg {
            // Kotlin LangText.kt MissingVarArg：变量"{0}"缺少必要的参数
            return Err(self.code_error(&format!("变量\"{}\"缺少必要的参数", node.name)));
        }
        let idx = self.eval_indices(node)?;
        match &node.target {
            Target::Unsupported(reason) => Err(self.code_error(reason)),
            Target::User { slot, base, len, dims, rank, is_str } => {
                let flat = self.flatten_indices(&node.name, &idx, *dims, *rank)?;
                if flat >= *len {
                    return Err(self.oob_error(&node.name, 1, flat as i64));
                }
                let pos = base.checked_add(flat).ok_or_else(|| self.oob_error(&node.name, 1, flat as i64))?;
                match (slot, is_str) {
                    (UserSlot::Local, false) => Ok(Value::Int(self.read_int_var(VarRef::LocalInt(pos))?)),
                    (UserSlot::Local, true) => Ok(Value::Str(self.read_str_var(VarRef::LocalStr(pos))?)),
                    (UserSlot::Global, false) => Ok(Value::Int(self.read_int_var(VarRef::GlobalInt(pos))?)),
                    (UserSlot::Global, true) => Ok(Value::Str(self.read_str_var(VarRef::GlobalStr(pos))?)),
                }
            }
            Target::LocalInt => {
                let i = *idx.first().unwrap_or(&0);
                let Some(f) = self.frames.last().copied() else {
                    return Err(self.code_error("LOCAL 在函数帧外不可用"));
                };
                if i < 0 || i as u64 >= self.local_window_len(f.fn_id, f.int_len) as u64 {
                    return Err(self.oob_error("LOCAL", 1, i));
                }
                Ok(Value::Int(self.read_int_var(VarRef::LocalInt(i as u32))?))
            }
            Target::LocalStr => {
                let i = *idx.first().unwrap_or(&0);
                let Some(f) = self.frames.last().copied() else {
                    return Err(self.code_error("LOCALS 在函数帧外不可用"));
                };
                if i < 0 || i as u64 >= self.local_window_len(f.fn_id, f.str_len) as u64 {
                    return Err(self.oob_error("LOCALS", 1, i));
                }
                Ok(Value::Str(self.read_str_var(VarRef::LocalStr(i as u32))?))
            }
            Target::ArgInt => {
                let i = *idx.first().unwrap_or(&0);
                let Some(f) = self.frames.last().copied() else {
                    return Err(self.code_error("ARG 在函数帧外不可用"));
                };
                if i < 0 || i as u64 >= f.arg_int_len as u64 {
                    return Err(self.oob_error("ARG", 1, i));
                }
                Ok(Value::Int(self.read_int_var(VarRef::ArgInt(i as u32))?))
            }
            Target::ArgStr => {
                let i = *idx.first().unwrap_or(&0);
                let Some(f) = self.frames.last().copied() else {
                    return Err(self.code_error("ARGS 在函数帧外不可用"));
                };
                if i < 0 || i as u64 >= f.arg_str_len as u64 {
                    return Err(self.oob_error("ARGS", 1, i));
                }
                Ok(Value::Str(self.read_str_var(VarRef::ArgStr(i as u32))?))
            }
            Target::Result => {
                let i = *idx.first().unwrap_or(&0);
                let limit = self.image().getvar_result_slots() as i64;
                if i < 0 || i >= limit {
                    return Err(self.oob_error("RESULT", 1, i));
                }
                Ok(Value::Int(self.read_int_var(VarRef::GlobalInt(i as u32))?))
            }
            Target::Count => {
                let i = *idx.first().unwrap_or(&0);
                let limit = self.image().getvar_count_slots() as i64;
                if i < 0 || i >= limit {
                    return Err(self.oob_error("COUNT", 1, i));
                }
                let base = self.image().getvar_count_base();
                let pos = base.checked_add(i as u32).ok_or_else(|| self.oob_error("COUNT", 1, i))?;
                Ok(Value::Int(self.read_int_var(VarRef::GlobalInt(pos))?))
            }
            Target::SysInt { id } => {
                let v = self.read_int_sys_def(*id, &idx)?;
                Ok(Value::Int(v))
            }
            Target::SysStr { id } => {
                let v = self.sys.read_str(*id, &idx)?;
                Ok(Value::Str(v))
            }
            Target::Pseudo(p) => {
                if p.is_int() {
                    Ok(Value::Int(self.sys_pseudo_int(p, &idx)?))
                } else {
                    Ok(Value::Str(self.sys_pseudo_str(p)?))
                }
            }
        }
    }

    /// 把已解析的变量节点还原为写目标（自增/自减用；保持与读路径同一寻址）。
    fn varref_of(&self, node: &VarNode) -> Result<VarRef, ErbError> {
        // 自增/自减只允许整数变量；下标在调用处已求过值，这里重新求值会重复副作用，
        // 因此自增路径仅接受无副作用下标（字面量）或直接报不支持。
        fn lit(e: &Ast) -> Option<i64> {
            match e {
                Ast::Int(v) => Some(*v),
                Ast::Unary { op: '-', operand } => match operand.as_ref() {
                    Ast::Int(v) => Some(-*v),
                    _ => None,
                },
                _ => None,
            }
        }
        let mut idx = Vec::new();
        for e in &node.indices {
            match lit(e) {
                Some(v) => idx.push(v),
                None => return Err(self.code_error("自增/自减的下标必须是整数字面量")),
            }
        }
        match &node.target {
            Target::User { slot, base, len, dims, rank, is_str: false } => {
                let flat = self.flatten_indices(&node.name, &idx, *dims, *rank)?;
                if flat >= *len {
                    return Err(self.oob_error(&node.name, 1, flat as i64));
                }
                let pos = base.checked_add(flat).ok_or_else(|| self.oob_error(&node.name, 1, flat as i64))?;
                Ok(match slot {
                    UserSlot::Local => VarRef::LocalInt(pos),
                    UserSlot::Global => VarRef::GlobalInt(pos),
                })
            }
            Target::LocalInt => {
                let f = self.frames.last().copied().ok_or_else(|| self.code_error("LOCAL 在函数帧外不可用"))?;
                let i = *idx.first().unwrap_or(&0);
                if i < 0 || i as u64 >= self.local_window_len(f.fn_id, f.int_len) as u64 {
                    return Err(self.oob_error("LOCAL", 1, i));
                }
                Ok(VarRef::LocalInt(i as u32))
            }
            Target::ArgInt => {
                let f = self.frames.last().copied().ok_or_else(|| self.code_error("ARG 在函数帧外不可用"))?;
                let i = *idx.first().unwrap_or(&0);
                if i < 0 || i as u64 >= f.arg_int_len as u64 {
                    return Err(self.oob_error("ARG", 1, i));
                }
                Ok(VarRef::ArgInt(i as u32))
            }
            Target::Result => {
                let i = *idx.first().unwrap_or(&0);
                let limit = self.image().getvar_result_slots() as i64;
                if i < 0 || i >= limit {
                    return Err(self.oob_error("RESULT", 1, i));
                }
                Ok(VarRef::GlobalInt(i as u32))
            }
            Target::Count => {
                let i = *idx.first().unwrap_or(&0);
                let limit = self.image().getvar_count_slots() as i64;
                if i < 0 || i >= limit {
                    return Err(self.oob_error("COUNT", 1, i));
                }
                let base = self.image().getvar_count_base();
                Ok(VarRef::GlobalInt(base + i as u32))
            }
            _ => Err(self.code_error("自增/自减目标必须是用户整数变量或 LOCAL/ARG/RESULT/COUNT")),
        }
    }
}
