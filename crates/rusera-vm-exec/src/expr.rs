//! 表达式求值（M0 子集）与变量读写。
#![forbid(unsafe_code)]

use rusera_vm_store::{PseudoKind, Storage, VarType};
use rusera_vm_types::{double_to_long, ErbError, ErbReal, ErbStr, ExecErrorKind, Value};

use crate::form_render::{
    append, render_conv_i64_budgeted, strlen_cp932, yen_at_selects_false,
};
use crate::source::*;
use crate::vm::{ConsoleChunk, KernelExec, PrintKind, RefTarget};

#[derive(Clone, Copy)]
enum FastStrLoc {
    Local(u32),
    Arg(u32),
    Global(u32),
    Literal(u32),
}

/// 无 `HostQueryPort`（或对应查询返回 `None`）时的文档化 headless 兼容缺省。
/// 运行期真实值由宿主只读查询端口提供，不再把这些 golden 常量当唯一实现。
const COMPAT_QUERY_FONTS: [&str; 2] = ["黑体", "Saitamaar"];
const COMPAT_CLIENT_WIDTH_PX: i64 = 1863;
const COMPAT_CLIENT_HEIGHT_PX: i64 = 1057;
const COMPAT_EMUERA_VERSION: &str = "1.824.0.0";
const COMPAT_LAST_LOAD_VERSION: i64 = -1;
const COMPAT_LAST_LOAD_NO: i64 = -1;
const COMPAT_IS_TIMEOUT: i64 = 0;
const COMPAT_DEBUG_LINE: i64 = 0;

/// `LOCALF` 动态维在帧内可惰性扩展的上限（以 f64 槽计）。私有 `#DIMF`
/// 仍严格受 `Frame::float_len` 约束；此闸防止脚本索引直接触发巨量 Vec 分配。
const MAX_DYNAMIC_LOCAL_FLOAT_SLOTS: u32 = 1_000_000;

// [W22-L2] FINDCHARA/FINDLASTCHARA ref-aware 分派（实现见 src/find_chara.rs）。
#[path = "find_chara.rs"]
mod find_chara;

// [W25-L2] MAX/MIN/SUMCARRAY 等数组区间折叠纯核心（VM 方法在本文件，算法见 src/array_fold.rs）。
#[path = "array_fold.rs"]
mod array_fold;

// [W25-L2] HTML_STRINGLEN/SUBSTRING/STRINGLINES/ESCAPE/TOPLAINTEXT 纯核（算法见 src/html_core.rs）。
#[path = "html_core.rs"]
mod html_core;

// [W25-L2] REGEXPMATCH 纯核（算法见 src/regexp_core.rs；写回在本文件 eval_regexp_match）。
#[path = "regexp_core.rs"]
mod regexp_core;

// [W26-L2] ARRAYMSORT/ARRAYMSORTEX 多视图同步重排（算法见 src/array_sort.rs）。
#[path = "array_sort.rs"]
mod array_sort;

// [W26-L2] STRFORM 运行期表单串展开（算法见 src/strform_core.rs）。
#[path = "strform_core.rs"]
mod strform_core;

/// 真值判定：只接受数值（Int/Real）；字符串做条件 → 类型错误。
mod array_builtins;
mod string_eval;
mod system_store;
mod variables;

pub(crate) fn truthy(v: &Value) -> Option<bool> {
    match v {
        Value::Int(i) => Some(*i != 0),
        Value::Real(r) => Some(r.0 != 0.0),
        Value::Str(_) => None,
    }
}

pub(crate) use regexp_core::{regex_hit_units, regex_pattern_from_units, regexp_match_units_capped};
#[cfg(test)]
pub(crate) use regexp_core::regexp_match_units;

pub(crate) fn int_of(v: &Value) -> Option<i64> {
    match v {
        Value::Int(i) => Some(*i),
        _ => None,
    }
}

/// 只读系统变量引用的下标缓冲：系统变量实际维数 ≤4，优先走栈数组避免每次读都
/// `Vec` 堆分配；超长（防御性，理论不触发）回退堆 `Vec`。`as_slice` 供 store 读。
struct SysIndices {
    stack: [i64; Self::STACK_CAP],
    heap: Vec<i64>,
    len: usize,
}

impl SysIndices {
    const STACK_CAP: usize = 8;

    fn stack(stack: [i64; Self::STACK_CAP], len: usize) -> Self {
        Self { stack, heap: Vec::new(), len }
    }

    fn heap(heap: Vec<i64>) -> Self {
        let len = heap.len();
        Self { stack: [0; Self::STACK_CAP], heap, len }
    }

    fn as_slice(&self) -> &[i64] {
        if self.len <= Self::STACK_CAP {
            &self.stack[..self.len]
        } else {
            &self.heap
        }
    }
}

/// ERD 字典键（C# `ErhLoader.cs:325` 多维键 `Name + "@" + dim`；1 维/省略后缀为裸名）。
/// 键基名一律规范 ASCII 大写（recon §4.1：`NAME` / `NAME@n`）。
fn erd_key(name_upper: &str, dim: Option<i64>) -> String {
    match dim {
        Some(d) => format!("{name_upper}@{d}"),
        None => name_upper.to_string(),
    }
}

/// `KeywordIndexArg` 的 0 基下标位置 `dim` → exec ERD 表字符串键。
///
/// 与 runtime 装载器 `keyword_tables.rs:509-514` 的键约定对齐：
/// - 非角色 1 维变量：唯一位置 0 → 裸名 `NAME`；
/// - 非角色多维变量：位置 `dim`（= 声明维 e）→ `NAME@{dim+1}`（文件后缀从 1 起）；
/// - 角色变量：位置 0 是角色维（整数），字符串下标从 dim≥1 起，对应声明维 e=dim-1，
///   文件后缀 e+1 = dim → `NAME@{dim}`（当前装载器不收角色 ERD，此分支为防御性投影）。
/// 位置越界返回 `None`（调用方报「该参数不能用字符串指定」）。
fn erd_position_key(name_upper: &str, dim: i32, meta: &KeywordVarMeta) -> Option<String> {
    if dim < 0 {
        return None;
    }
    let dim = dim as usize;
    if meta.is_chara_data {
        if dim == 0 {
            return None;
        }
        return Some(format!("{name_upper}@{dim}"));
    }
    if meta.rank <= 1 {
        return (dim == 0).then(|| name_upper.to_string());
    }
    if dim >= meta.rank as usize {
        return None;
    }
    Some(format!("{name_upper}@{}", dim + 1))
}

/// `Value` → 整型通道（格式宽度 / `\@` 条件 / 浮点截断共用）：
/// Int 直用；Real 按 Kotlin `longFromScaledDouble`（`lexer/LexicalAnalyzer.kt:20`，
/// 对齐 C# x64 `(long)double`：NaN 或 ≥ 2^63 → `Long.MIN_VALUE`）截断；Str 不归此通道。
pub(crate) fn value_to_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Int(i) => Some(*i),
    Value::Real(r) => Some(double_to_long(r.0)),
        Value::Str(_) => None,
    }
}

/// 比较（EQ/NE/LT/LE/GT/GE），复刻 Kotlin `Binary.getIntValue` 的 `floatCompareToLong` /
/// `strCompare`（`expr/Expr.kt:783-1050`）：
/// - Int/Int 精确整数比较；
/// - 涉及 Real 时提升到 f64，NaN 按 IEEE 语义（`NaN != x` 为真，其余五个谓词为假），
///   绝不当成类型错误；
/// - Str/Str 按 UTF-16 code unit 字典序（C# ordinal `string.CompareOrdinal`）；
/// - 数值/字符串混比返回 `None`（Kotlin 静态类型期已拒，运行期同属类型错误）。
pub(crate) fn compare_rel(kind: u8, a: &Value, b: &Value) -> Option<bool> {
    fn cmp_f(kind: u8, x: f64, y: f64) -> bool {
        match kind {
            EXPR_EQ => x == y,
            EXPR_NE => x != y,
            EXPR_LT => x < y,
            EXPR_LE => x <= y,
            EXPR_GT => x > y,
            _ => x >= y,
        }
    }
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => Some(match kind {
            EXPR_EQ => x == y,
            EXPR_NE => x != y,
            EXPR_LT => x < y,
            EXPR_LE => x <= y,
            EXPR_GT => x > y,
            _ => x >= y,
        }),
        (Value::Str(x), Value::Str(y)) => {
            let ord = x.units().cmp(y.units());
            Some(match kind {
                EXPR_EQ => ord == std::cmp::Ordering::Equal,
                EXPR_NE => ord != std::cmp::Ordering::Equal,
                EXPR_LT => ord == std::cmp::Ordering::Less,
                EXPR_LE => ord != std::cmp::Ordering::Greater,
                EXPR_GT => ord == std::cmp::Ordering::Greater,
                _ => ord != std::cmp::Ordering::Less,
            })
        }
        (Value::Real(x), Value::Real(y)) => Some(cmp_f(kind, x.0, y.0)),
        (Value::Int(x), Value::Real(y)) => Some(cmp_f(kind, *x as f64, y.0)),
        (Value::Real(x), Value::Int(y)) => Some(cmp_f(kind, x.0, *y as f64)),
        _ => None,
    }
}

impl<S: FlatStmtSource> KernelExec<S> {
    pub(crate) fn eval_value(&mut self, e: ExprIdx) -> Result<Value, ErbError> {
        let mut depth = 0u32;
        self.eval(e, &mut depth)
    }

    /// 字符串字面量（`EXPR_STR`）求值：按 string id 缓存已构造的 `ErbStr`，后续求值只克隆
    /// `Rc` 句柄；`charge_string` 预检仍逐次执行，OOM 语义与原实现一致。
    #[inline]
    pub(crate) fn eval_str_literal(&mut self, sid: u32) -> Result<ErbStr, ErbError> {
        if sid >= self.image().string_count() {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "string id out of range"));
        }
        let cached = self.str_lit_cache.get(sid as usize).and_then(|c| c.as_ref()).cloned();
        let s = match cached {
            Some(s) => s,
            None => {
                let s = ErbStr::from_units(self.image().string(sid));
                if let Some(slot) = self.str_lit_cache.get_mut(sid as usize) {
                    *slot = Some(s.clone());
                }
                s
            }
        };
        self.charge_string(&s)?;
        Ok(s)
    }

    fn eval(&mut self, e: ExprIdx, depth: &mut u32) -> Result<Value, ErbError> {
        if *depth >= self.max_expr_depth() {
            return Err(self.exec_error(ExecErrorKind::ExpressionDepth, "expression depth exceeded"));
        }
        *depth += 1;
        let r = self.eval_inner(e, depth);
        *depth -= 1;
        r
    }

    fn eval_inner(&mut self, e: ExprIdx, depth: &mut u32) -> Result<Value, ErbError> {
        if e >= self.image().expr_count() {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "expr index out of range"));
        }
        let rec = self.image().expr(e);
        match rec.kind {
            EXPR_INT => Ok(Value::Int(self.image().expr_const(rec.a))),
            EXPR_STR => {
                let sid = self.image().expr_str(rec.a);
                self.eval_str_literal(sid).map(Value::Str)
            }
            EXPR_LOCAL_INT => self.read_int_var(VarRef::LocalInt(rec.a)).map(Value::Int),
            EXPR_LOCAL_STR => self.read_str_var(VarRef::LocalStr(rec.a)).map(Value::Str),
            // W20-L2 B5：函数帧私有 FLOAT 槽读（独立 Real 桶，不经过 VarRef 整型枚举）。
            EXPR_LOCAL_REAL => self.read_float_var(VarRef::LocalFloat(rec.a)).map(|v| Value::Real(ErbReal(v))),
            EXPR_ARG_INT => self.read_int_var(VarRef::ArgInt(rec.a)).map(Value::Int),
            EXPR_ARG_STR => self.read_str_var(VarRef::ArgStr(rec.a)).map(Value::Str),
            EXPR_GLOBAL_INT => self.read_int_var(VarRef::GlobalInt(rec.a)).map(Value::Int),
            EXPR_GLOBAL_STR => self.read_str_var(VarRef::GlobalStr(rec.a)).map(Value::Str),
            // W17-L4：用户 FLOAT 全局槽读（独立 Real 桶；不经过 VarRef 枚举）。
            EXPR_GLOBAL_REAL => self.read_global_real(rec.a).map(|v| Value::Real(ErbReal(v))),
            EXPR_SYSTEM_COUNT => self.read_int_var(VarRef::SystemCount).map(Value::Int),
            EXPR_SYS_INT => self.read_sys_int(rec.a).map(Value::Int),
            EXPR_SYS_STR => self.read_sys_str(rec.a).map(Value::Str),
            EXPR_DYN_INT => {
                let (v, _tail) = self.resolve_dyn_var(rec.a)?;
                self.read_int_var(v).map(Value::Int)
            }
            EXPR_DYN_STR => {
                let (v, _tail) = self.resolve_dyn_var(rec.a)?;
                self.read_str_var(v).map(Value::Str)
            }
            // [W21-L5] 未绑定函数体 REF 读：EmptyRefVar（C# VariableToken.cs:3635-3636）。
            EXPR_UNBOUND_REF => Err(self.unbound_ref_error()),
            EXPR_ADD | EXPR_SUB | EXPR_MUL | EXPR_DIV | EXPR_MOD => {
                let av = self.eval(rec.a, depth)?;
                let bv = self.eval(rec.b, depth)?;
                self.numeric_arith(arith_op(rec.kind), av, bv)
            }
            EXPR_EQ | EXPR_NE | EXPR_LT | EXPR_LE | EXPR_GT | EXPR_GE => {
                let av = self.eval(rec.a, depth)?;
                let bv = self.eval(rec.b, depth)?;
                let r = match compare_rel(rec.kind, &av, &bv) {
                    Some(r) => r,
                    None => {
                        return Err(self.exec_error(
                            ExecErrorKind::InvalidOperand,
                            "comparison operand type mismatch",
                        ))
                    }
                };
                Ok(Value::Int(if r { 1 } else { 0 }))
            }
            EXPR_AND => {
                let av = self.eval(rec.a, depth)?;
                let a = match truthy(&av) {
                    Some(b) => b,
                    None => return Err(self.exec_error(ExecErrorKind::InvalidOperand, "condition must be numeric")),
                };
                if !a {
                    Ok(Value::Int(0))
                } else {
                    let bv = self.eval(rec.b, depth)?;
                    let b = match truthy(&bv) {
                        Some(b) => b,
                        None => {
                            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "condition must be numeric"))
                        }
                    };
                    Ok(Value::Int(if b { 1 } else { 0 }))
                }
            }
            EXPR_OR => {
                let av = self.eval(rec.a, depth)?;
                let a = match truthy(&av) {
                    Some(b) => b,
                    None => return Err(self.exec_error(ExecErrorKind::InvalidOperand, "condition must be numeric")),
                };
                if a {
                    Ok(Value::Int(1))
                } else {
                    let bv = self.eval(rec.b, depth)?;
                    let b = match truthy(&bv) {
                        Some(b) => b,
                        None => {
                            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "condition must be numeric"))
                        }
                    };
                    Ok(Value::Int(if b { 1 } else { 0 }))
                }
            }
            EXPR_NOT => {
                let av = self.eval(rec.a, depth)?;
                let a = match truthy(&av) {
                    Some(b) => b,
                    None => return Err(self.exec_error(ExecErrorKind::InvalidOperand, "condition must be numeric")),
                };
                Ok(Value::Int(if a { 0 } else { 1 }))
            }
            EXPR_NEG => {
                let av = self.eval(rec.a, depth)?;
                self.negate_value(av)
            }
            EXPR_SAFE_ADD | EXPR_SAFE_SUB | EXPR_SAFE_MUL | EXPR_SAFE_DIV | EXPR_SAFE_MOD => {
                let av = self.eval(rec.a, depth)?;
                let bv = self.eval(rec.b, depth)?;
                self.numeric_arith(arith_op(rec.kind - EXPR_SAFE_ADD + EXPR_ADD), av, bv)
            }
            EXPR_SAFE_NEG => {
                let av = self.eval(rec.a, depth)?;
                self.negate_value(av)
            }
            EXPR_NAND | EXPR_NOR | EXPR_XOR => {
                let av = self.eval(rec.a, depth)?;
                let Some(a) = truthy(&av) else {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "condition must be numeric"));
                };
                match rec.kind {
                    EXPR_NAND => {
                        if !a {
                            return Ok(Value::Int(1));
                        }
                        let bv = self.eval(rec.b, depth)?;
                        let Some(b) = truthy(&bv) else {
                            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "condition must be numeric"));
                        };
                        Ok(Value::Int(if b { 0 } else { 1 }))
                    }
                    EXPR_NOR => {
                        if a {
                            return Ok(Value::Int(0));
                        }
                        let bv = self.eval(rec.b, depth)?;
                        let Some(b) = truthy(&bv) else {
                            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "condition must be numeric"));
                        };
                        Ok(Value::Int(if b { 0 } else { 1 }))
                    }
                    _ => {
                        let bv = self.eval(rec.b, depth)?;
                        let Some(b) = truthy(&bv) else {
                            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "condition must be numeric"));
                        };
                        Ok(Value::Int(if a != b { 1 } else { 0 }))
                    }
                }
            }
            EXPR_BIT_AND | EXPR_BIT_OR | EXPR_BIT_XOR | EXPR_SHL | EXPR_SHR => {
                let av = self.eval(rec.a, depth)?;
                let bv = self.eval(rec.b, depth)?;
                self.bitwise_value(rec.kind, &av, &bv)
            }
            EXPR_BIT_NOT => {
                let av = self.eval(rec.a, depth)?;
                let Some(a) = int_of(&av) else {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "int operand expected"));
                };
                Ok(Value::Int(!a))
            }
            EXPR_FLOAT => {
                if rec.a.checked_add(1).map_or(true, |e| e >= self.image().expr_const_count()) {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "float const out of range"));
                }
                let lo = self.image().expr_const(rec.a) as u64 & 0xFFFF_FFFF;
                let hi = self.image().expr_const(rec.a + 1) as u64 & 0xFFFF_FFFF;
                Ok(Value::Real(rusera_vm_types::ErbReal(f64::from_bits(
                    (hi << 32) | lo,
                ))))
            }
            EXPR_STR_ADD => {
                if let Some(x) = self.try_eval_str_operand(rec.a, depth)? {
                    if let Some(y) = self.try_eval_str_operand(rec.b, depth)? {
                        return self.concat_strings_owned(x, &y);
                    }
                    return match self.eval(rec.b, depth)? {
                        Value::Str(y) => self.concat_strings_owned(x, &y),
                        _ => Err(self.exec_error(ExecErrorKind::InvalidOperand, "string operands expected")),
                    };
                }
                let av = self.eval(rec.a, depth)?;
                let bv = self.eval(rec.b, depth)?;
                match (av, bv) {
                    (Value::Str(x), Value::Str(y)) => {
                        self.concat_strings_owned(x, &y)
                    }
                    _ => Err(self.exec_error(ExecErrorKind::InvalidOperand, "string operands expected")),
                }
            }
            EXPR_STR_MUL => {
                let av = self.eval(rec.a, depth)?;
                let bv = self.eval(rec.b, depth)?;
                let (x, n) = match (av, bv) {
                    (Value::Str(x), Value::Int(n)) => (x, n),
                    (Value::Int(n), Value::Str(x)) => (x, n),
                    _ => return Err(self.exec_error(ExecErrorKind::InvalidOperand, "string*int expected")),
                };
                if n < 0 {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "string repeat count negative"));
                }
                if n >= 10_000 {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "string repeat count >= 10000"));
                }
                if x.len_units() == 0 || n == 0 {
                    let empty = ErbStr::from_units(&[]);
                    return Ok(Value::Str(empty));
                }
                let n = n as usize;
                let total = (x.len_units() as usize)
                    .checked_mul(n)
                    .ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "string repeat overflow"))?;
                // 次数闸已在上方限制 n < 10_000（C# FunctionMethodCreator.cs STRREPEAT：
                // 只限次数、不设总长度上限）。此处 1M code-unit 是 Rust 侧预分配防御上限：
                // `charge_string` 在 Vec 分配之后才计费，无法阻止「超大源串 × 次数」的预分配
                // OOM；语料字符串远低于此限，不改变合法语义。待预算分配器提供预分配上限后可移除。
                if total > 1_000_000 {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "string result too large"));
                };
                let mut u = Vec::with_capacity(total);
                for _ in 0..n {
                    u.extend_from_slice(x.units());
                }
                let s = ErbStr::from_units(&u);
                self.charge_string(&s)?;
                Ok(Value::Str(s))
            }
            EXPR_TERNARY => {
                let cv = self.eval(rec.a, depth)?;
                let Some(cond) = truthy(&cv) else {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "condition must be numeric"));
                };
                if rec.b.checked_add(1).map_or(true, |e| e >= self.image().expr_const_count()) {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "ternary const out of range"));
                }
                // t/f 下标存在常量槽 rec.b / rec.b+1。
                let t = self.image().expr_const(rec.b) as u32;
                let f = self.image().expr_const(rec.b + 1) as u32;
                self.eval(if cond { t } else { f }, depth)
            }
            EXPR_FUNC_CALL => self.eval_func_call(rec.a, depth),
            EXPR_INC | EXPR_DEC | EXPR_INC_AFTER | EXPR_DEC_AFTER => {
                // Kotlin `Unary(INCREMENT/DECREMENT)` 与 `UnaryAfter`（`expr/Expr.kt:647-782`）：
                // 目标是 VarRef；`addIntValue(±1)` 走 SafeArithmetic（饱和 + 溢出告警一次）；
                // 前缀返回新值，后缀返回旧值。
                let Some(var) = VarRef::from_parts(rec.a as u8, rec.b) else {
                    return Err(self.exec_error(
                        ExecErrorKind::InvalidOperand,
                        "increment target must be a variable",
                    ));
                };
                // 动态下标目标（DynInt）的下标表达式在 `resolve_dyn_var` 内求值。
                // 读改写必须只解析一次：否则 read/write 各解析一遍会让下标副作用
                // （如 `ARR:G0++` 里的 G0 自增）执行两次；Kotlin `addIntValue` 是单次读改写
                // （`Expr.kt:700-712`）。解析成具体槽位后，read/write 仍走 REF 别名穿透。
                let target = match var {
                    VarRef::DynInt(rec_id) => self.resolve_dyn_var(rec_id)?.0,
                    other => other,
                };
                let cur = self.read_int_var(target)?;
                let is_dec = rec.kind == EXPR_DEC || rec.kind == EXPR_DEC_AFTER;
                let prefix = rec.kind == EXPR_INC || rec.kind == EXPR_DEC;
                let (new, result) = self.inc_dec_values(cur, if is_dec { -1 } else { 1 }, prefix)?;
                self.write_int_var(target, new)?;
                Ok(Value::Int(result))
            }
            EXPR_KEYWORD_INDEX => return self.eval_keyword_index_arg(&rec, depth),
            EXPR_FORM => self.eval_form_str(rec.a, rec.b, depth).map(Value::Str),
            _ => Err(self.exec_error(ExecErrorKind::UnsupportedExpression, "unsupported expression kind")),
        }
    }

    /// 字符串比较的借用式叶子解析：只读无副作用，失败返回 None 回落原路径。
    #[inline]
    fn fast_str_loc(&mut self, e: ExprIdx) -> Option<FastStrLoc> {
        if e >= self.image().expr_count() {
            return None;
        }
        let rec = self.image().expr(e);
        self.fast_str_loc_rec(rec)
    }

    #[inline]
    fn fast_str_loc_rec(&mut self, rec: ExprRec) -> Option<FastStrLoc> {
        match rec.kind {
            EXPR_STR => {
                let sid = self.image().expr_str(rec.a);
                if sid < self.image().string_count() {
                    Some(FastStrLoc::Literal(sid))
                } else {
                    None
                }
            }
            EXPR_LOCAL_STR => {
                let f = self.frames.last().copied()?;
                if rec.a >= f.str_len {
                    return None;
                }
                if f.ref_len != 0 && self.ref_alias_for_value(&f, rec.a, true).is_some() {
                    return None;
                }
                if ((f.str_base + rec.a) as usize) >= self.locals_str.len() {
                    return None;
                }
                Some(FastStrLoc::Local(rec.a))
            }
            EXPR_ARG_STR => {
                let f = self.frames.last().copied()?;
                if rec.a >= f.arg_str_len {
                    return None;
                }
                if ((f.arg_str_base + rec.a) as usize) >= self.args_str.len() {
                    return None;
                }
                Some(FastStrLoc::Arg(rec.a))
            }
            EXPR_GLOBAL_STR => {
                if (rec.a as usize) < self.globals_str.len() {
                    Some(FastStrLoc::Global(rec.a))
                } else {
                    None
                }
            }
            EXPR_DYN_STR => {
                if !self.dyn_index_leaf_pure(rec.a) {
                    return None;
                }
                let (v, _tail) = self.resolve_dyn_var(rec.a).ok()?;
                let f = self.frames.last().copied()?;
                match v {
                    VarRef::LocalStr(i)
                        if i < f.str_len
                            && !(f.ref_len != 0
                                && self.ref_alias_for_value(&f, i, true).is_some())
                            && ((f.str_base + i) as usize) < self.locals_str.len() =>
                    {
                        Some(FastStrLoc::Local(i))
                    }
                    VarRef::ArgStr(i)
                        if i < f.arg_str_len
                            && ((f.arg_str_base + i) as usize) < self.args_str.len() =>
                    {
                        Some(FastStrLoc::Arg(i))
                    }
                    VarRef::GlobalStr(i) if (i as usize) < self.globals_str.len() => {
                        Some(FastStrLoc::Global(i))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// 字符串借用比较：按字面量计费规则检查预算后比较两个已知位置；预算不足返回 None
    /// 交由慢通道复现 OOM 语义。
    #[inline]
    fn compare_fast_strs(
        &mut self,
        kind: u8,
        la: FastStrLoc,
        lb: FastStrLoc,
    ) -> Option<Result<i64, ()>> {
        for loc in [la, lb] {
            if let FastStrLoc::Literal(sid) = loc {
                let len = self.image().string(sid).len() as u32;
                if len > 0
                    && self
                        .charge_string_bytes(rusera_vm_types::erbstr_buf_bytes(len))
                        .is_err()
                {
                    return None;
                }
            }
        }
        let ord = self.fast_str_units(la).cmp(self.fast_str_units(lb));
        let r = match kind {
            EXPR_EQ => ord == std::cmp::Ordering::Equal,
            EXPR_NE => ord != std::cmp::Ordering::Equal,
            EXPR_LT => ord == std::cmp::Ordering::Less,
            EXPR_LE => ord != std::cmp::Ordering::Greater,
            EXPR_GT => ord == std::cmp::Ordering::Greater,
            _ => ord != std::cmp::Ordering::Less,
        };
        Some(Ok(if r { 1 } else { 0 }))
    }

    #[inline]
    fn fast_str_units(&self, loc: FastStrLoc) -> &[u16] {
        match loc {
            FastStrLoc::Local(i) => {
                let f = self.frames.last().expect("validated frame");
                let idx = (f.str_base + i) as usize;
                match self.locals_str.get(idx) {
                    Some(Some(s)) => s.units(),
                    _ => &[],
                }
            }
            FastStrLoc::Arg(i) => {
                let f = self.frames.last().expect("validated frame");
                let idx = (f.arg_str_base + i) as usize;
                self.args_str.get(idx).map(|s| s.units()).unwrap_or(&[])
            }
            FastStrLoc::Global(i) => self.globals_str[i as usize].units(),
            FastStrLoc::Literal(sid) => self.image().string(sid),
        }
    }

    /// 热路径实参求值统一入口（内建/用户函数/语句调用点）：函数调用直进 `eval_func_call`，
    /// 整数纯表达式/字符串叶子走轻量通道，其余回落 `eval` 保持深度/错误语义一致。
    #[inline]
    pub(crate) fn eval_arg_value(&mut self, e: ExprIdx, depth: &mut u32) -> Result<Value, ErbError> {
        let max = self.max_expr_depth();
        if *depth < max && e < self.image().expr_count() {
            let rec = self.image().expr(e);
            match rec.kind {
                EXPR_FUNC_CALL => {
                    *depth += 1;
                    let r = self.eval_func_call(rec.a, depth);
                    *depth -= 1;
                    return r;
                }
                EXPR_STR | EXPR_LOCAL_STR | EXPR_ARG_STR | EXPR_GLOBAL_STR => {
                    if let Some(s) = self.try_eval_str_leaf_rec(rec)? {
                        return Ok(Value::Str(s));
                    }
                }
                _ => {}
            }
            if let Ok(v) = self.eval_int_fast_rec(rec, 0, max) {
                return Ok(Value::Int(v));
            }
            if let Some(s) = self.try_eval_str_leaf_rec(rec)? {
                return Ok(Value::Str(s));
            }
        }
        self.eval(e, depth)
    }

    /// 字符串叶子/模板的快速求值：返回 `Ok(None)` 表示不是快路种类（调用方回落 `eval`），
    /// 不产生任何副作用/预算记账；只读操作返回 `Err` 时与慢通道错误一致。
    pub(crate) fn try_eval_str_leaf(&mut self, e: ExprIdx) -> Result<Option<ErbStr>, ErbError> {
        if e >= self.image().expr_count() {
            return Ok(None);
        }
        let rec = self.image().expr(e);
        self.try_eval_str_leaf_rec(rec)
    }

    #[inline]
    fn try_eval_str_leaf_rec(&mut self, rec: ExprRec) -> Result<Option<ErbStr>, ErbError> {
        match rec.kind {
            EXPR_STR => {
                let sid = self.image().expr_str(rec.a);
                self.eval_str_literal(sid).map(Some)
            }
            EXPR_LOCAL_STR => {
                if let Some(s) = self.local_str_direct(rec.a) {
                    return Ok(Some(s));
                }
                self.read_str_var(VarRef::LocalStr(rec.a)).map(Some)
            }
            EXPR_ARG_STR => {
                if let Some(s) = self.arg_str_direct(rec.a) {
                    return Ok(Some(s));
                }
                self.read_str_var(VarRef::ArgStr(rec.a)).map(Some)
            }
            EXPR_GLOBAL_STR => {
                if let Some(s) = self.globals_str.get(rec.a as usize).cloned() {
                    return Ok(Some(s));
                }
                self.read_str_var(VarRef::GlobalStr(rec.a)).map(Some)
            }
            EXPR_SYS_STR => self.read_sys_str(rec.a).map(Some),
            EXPR_DYN_STR => {
                if self.dyn_index_leaf_pure(rec.a) {
                    let (v, _tail) = self.resolve_dyn_var(rec.a)?;
                    return self.read_str_var(v).map(Some);
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    /// 字符串操作数快速求值（叶子 + `EXPR_FORM` 模板）。
    fn try_eval_str_operand(
        &mut self,
        e: ExprIdx,
        depth: &mut u32,
    ) -> Result<Option<ErbStr>, ErbError> {
        if let Some(s) = self.try_eval_str_leaf(e)? {
            return Ok(Some(s));
        }
        if e >= self.image().expr_count() {
            return Ok(None);
        }
        let rec = self.image().expr(e);
        if rec.kind == EXPR_FORM && *depth < self.max_expr_depth() {
            *depth += 1;
            let r = self.eval_form_str(rec.a, rec.b, depth);
            *depth -= 1;
            return r.map(Some);
        }
        Ok(None)
    }

    /// `FormString` 表达式（`@"..."` 模板，`EXPR_FORM`）。语义锚：
    /// Kotlin `expr/FormStringTerm.kt:58-142`（`getStrValue` 部件顺序拼接、`formatCurlyBrace`
    /// `:107-119`、`formatPercent` `:126-134`、`formatYenAt` `:136-138`）；C# `StrForm.cs:45-96`。
    ///
    /// - `FORM_PIECE_TEXT`：直接拼字符串池的 UTF-16 单元；
    /// - `FORM_PIECE_CURLY`（`{}`）：先求值（解析期类型闸保证 Int/Float），再求宽度
    ///   （`getIntValue`；Float 截断），交 `render_conv_i64`（负宽 → `InvalidOperand`）；
    /// - `FORM_PIECE_PERCENT`（`%%`）：先求值（Str），再求宽度，交 `render_conv_i64`
    ///   （CP932 字节差补位）；
    /// - `FORM_PIECE_YEN_AT`（`\@cond?真:假\@`）：`cond == 0` 取假支，否则真支；
    ///   **只求值选中的分支**（`form_render::yen_at_selects_false` 注释）。
    fn eval_form_str(
        &mut self,
        start: u32,
        len: u32,
        depth: &mut u32,
    ) -> Result<ErbStr, ErbError> {
        // 单片纯文本模板（`@"..."` 无插值）直接复用字面量缓存，零分配。
        if len == 1 {
            if let Some(piece) = self.image().form_expr_piece(start) {
                if piece.kind == FORM_PIECE_TEXT {
                    if piece.expr >= self.image().string_count() {
                        return Err(self.exec_error(ExecErrorKind::InvalidOperand, "string id out of range"));
                    }
                    return self.eval_str_literal(piece.expr);
                }
                // 单占位 `%expr%` 无宽度：直接返回表达式结果本身，省去 Vec 拷贝/二次
                // ErbStr 分配与重复字符串计费（地图逐格 `%SUBSTRINGU(...)%` 最高频）。
                if piece.kind == FORM_PIECE_PERCENT && piece.width == NO_EXPR {
                    let v = self.eval_arg_value(piece.expr, depth)?;
                    return match v {
                        Value::Str(s) => Ok(s),
                        _ => Err(self.exec_error(
                            ExecErrorKind::InvalidOperand,
                            "percent conversion expects string operand",
                        )),
                    };
                }
            }
        }
        let mut out: Vec<u16> = Vec::with_capacity(64);
        for i in 0..len {
            let Some(idx) = start.checked_add(i) else {
                return Err(self.exec_error(ExecErrorKind::InvalidOperand, "form piece index overflow"));
            };
            let Some(piece) = self.image().form_expr_piece(idx) else {
                return Err(self.exec_error(ExecErrorKind::InvalidOperand, "form expr piece out of range"));
            };
            match piece.kind {
                FORM_PIECE_TEXT => {
                    let sid = piece.expr;
                    if sid >= self.image().string_count() {
                        return Err(self.exec_error(ExecErrorKind::InvalidOperand, "string id out of range"));
                    }
                    // append 直接吃 `&[u16]`，无需先 `.to_vec()` 复制一份临时缓冲。
                    append(&mut out, self.image().string(sid))?;
                }
                FORM_PIECE_CURLY | FORM_PIECE_PERCENT => {
                    let v = if piece.kind == FORM_PIECE_PERCENT {
                        if let Some(s) = self.try_eval_str_leaf(piece.expr)? {
                            Value::Str(s)
                        } else {
                            self.eval(piece.expr, depth)?
                        }
                    } else {
                        let max = self.max_expr_depth();
                        if let Ok(i) = self.eval_int_fast(piece.expr, 0, max) {
                            Value::Int(i)
                        } else {
                            self.eval(piece.expr, depth)?
                        }
                    };
                    let ok = match (piece.kind, &v) {
                        (FORM_PIECE_CURLY, Value::Int(_) | Value::Real(_)) => true,
                        (FORM_PIECE_PERCENT, Value::Str(_)) => true,
                        _ => false,
                    };
                    if !ok {
                        let msg = if piece.kind == FORM_PIECE_CURLY {
                            "curly conversion expects numeric operand"
                        } else {
                            "percent conversion expects string operand"
                        };
                        return Err(self.exec_error(ExecErrorKind::InvalidOperand, msg));
                    }
                    let width = if piece.width == NO_EXPR {
                        None
                    } else {
                        let max = self.max_expr_depth();
                        if let Ok(w) = self.eval_int_fast(piece.width, 0, max) {
                            Some(w)
                        } else {
                            let wv = self.eval(piece.width, depth)?;
                            match value_to_i64(&wv) {
                                Some(w) => Some(w),
                                None => {
                                    return Err(self.exec_error(
                                        ExecErrorKind::InvalidOperand,
                                        "format width must be numeric",
                                    ))
                                }
                            }
                        }
                    };
                    let strlen = self
                        .cfg()
                        .form_codec
                        .map(|cp| cp.strlen_fn())
                        .unwrap_or(strlen_cp932);
                    let form_line = self.current_source_line();
                    let mut reserve_pad = |pad: usize| -> Result<(), ErbError> {
                        if pad == 0 {
                            return Ok(());
                        }
                        let bytes = (pad as u64).saturating_mul(2);
                        self.charge_string_bytes(bytes)
                    };
                    render_conv_i64_budgeted(
                        &v, width, piece.align_left, &mut out, strlen, form_line, &mut reserve_pad,
                    )?;
                }
                FORM_PIECE_YEN_AT => {
                    let cv = self.eval(piece.expr, depth)?;
                    let cond = match value_to_i64(&cv) {
                        Some(c) => c,
                        None => {
                            return Err(self.exec_error(
                                ExecErrorKind::InvalidOperand,
                                "yen-at condition must be numeric",
                            ))
                        }
                    };
                    let branch = if yen_at_selects_false(cond) {
                        piece.falsy
                    } else {
                        piece.truthy
                    };
                    if let Some(s) = self.try_eval_str_leaf(branch)? {
                        append(&mut out, s.units())?;
                    } else {
                        let bv = self.eval(branch, depth)?;
                        match bv {
                            Value::Str(s) => append(&mut out, s.units())?,
                            _ => {
                                return Err(self.exec_error(
                                    ExecErrorKind::InvalidOperand,
                                    "yen-at branch must be a string",
                                ))
                            }
                        }
                    }
                }
                _ => {
                    return Err(self.exec_error(
                        ExecErrorKind::UnsupportedExpression,
                        "unsupported form expr piece kind",
                    ))
                }
            }
        }
        let s = ErbStr::from_vec(out);
        self.charge_string(&s)?;
        Ok(s)
    }

    /// M3d：函数调用表达式 `name(arg0, arg1, ...)`。
    ///
    /// 解析顺序复刻 Kotlin（`ProcessRuntime.kt:1393-1402` → `Builtins.kt:1370-1389`
    /// → `ErbProgramCompiler.kt:3766-3830`）：
    /// 1. 镜像里存在同名用户函数 → 用户函数优先（复刻 user method 遮蔽同名内建；
    ///    阻塞：普通 `@label` 与内建同名时 Kotlin 走内建（`ErbProgramCompiler.kt:3766-3830`
    ///    的函数/标签分类），但 FlatImage 函数表无 label-vs-user-function 判别位，exec 无法区分，
    ///    现一律按镜像用户函数优先。真闭合需在 compiler/ir（禁改面）给函数记录打 kind 标签，
    ///    exec 据标签决定遮蔽；当前用户函数遮蔽主路径已正确，仅同名 @label 边缘细分待接线）；
    /// 2. 名字命中 `rusera-vm-builtins` 活表的纯内建（35 个）→ 先按活表 `min_args`/`max_args`/
    ///    `omit_start` 校验实参个数（Kotlin `checkArity` 在求值实参之前），再求值实参并
    ///    `invoke_named`（`Value` 同 crate 无损直传）；省略槽位（`NO_EXPR`）传 `None`；
    /// 3. 其余：已注册但非纯的宿主内建（如 `RAND`、`STRFIND`）先按活表校验实参个数，
    ///    再经 `invoke_named` 产出规范 `Unsupported` CodeEE；未注册名直接产出
    ///    `未定义的函数 {name}` CodeEE（不吞掉、不返回假值）。
    /// `VARSIZE("name"[, dim])`：返回变量第 `dim` 个元素维的长度。
    ///
    /// 语义锚（Kotlin）：
    /// - `VarMethods.kt:224-231`：`name = requiredStrArg(a, 0)`；`dim = optInt(a, 1, 0)`；
    ///   `eff = if (config.varsizeDimConfig && dim > 0) dim - 1 else dim`；`store.getLength(name, eff)`。
    /// - `VariableStore.kt:1610-1710`：用户变量走 `def.length(dimension)`（越维抛
    ///   `GetSizeNonExistDim`「变量 X 不存在第 N 维」）；系统 def 同样 `def.length(dim)`；
    ///   未知名抛「未定义的变量 X」；伪变量抛「伪变量 X 没有尺寸」。
    /// - `VarDef.kt:204-210`：`dim < 0 || dim >= dims.size` → 同一条越维文案。
    ///
    /// `Config.VarsizeDimConfig` 出厂默认 false（Kotlin `ConfigSpec.kt:184`）；本核 `eff = dim`
    /// 即默认口径（不做 `dim - 1`），与复刻目标 4.981 出厂配置一致。阻塞：启用该配置位需
    /// host Config 注入（禁改 host/config 面）；接缝为 KernelExec 增加一个 `varsize_dim_config: bool`
    /// 端口（由 host 装配时置位），`eff = if cfg && dim > 0 { dim - 1 } else { dim }`
    /// （Kotlin `VarMethods.kt:224-231`）。未注入前恒为 false，不造假开关。
    pub(crate) fn eval_varsize(&self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let code_err = |m: String| ErbError::Code {
            kind: rusera_vm_types::CodeErrorKind::Other,
            message: ErbStr::from_str(&m),
            line: 0,
        };
        let Some(Some(Value::Str(s))) = args.first() else {
            return Err(code_err("VARSIZE函数: 第 1 个参数必须是字符串".into()));
        };
        let name = String::from_utf16_lossy(s.units());
        let dim: i64 = match args.get(1) {
            None | Some(None) => 0,
            Some(Some(Value::Int(v))) => *v,
            Some(Some(Value::Real(r))) => double_to_long(r.0),
            Some(Some(_)) => return Err(code_err("VARSIZE函数: 第 2 个参数必须是整数".into())),
        };
        let eff = dim;
        let fn_id = self.frames.last().map(|f| f.fn_id).unwrap_or(u32::MAX);
        let length_of = |rank: u8, dims: [u32; 3]| -> Result<Value, ErbError> {
            if eff < 0 || eff >= rank as i64 {
                return Err(code_err(format!("变量 {name} 不存在第 {} 维", eff + 1)));
            }
            Ok(Value::Int(dims[eff as usize] as i64))
        };
        // REF 形参：声明元数据只有占位槽（rank 0），实际尺寸取自当前帧别名所绑定的
        // 实参数组（Kotlin `VariableStore.getLength` 对 REF 解引用到目标数组）。
        if let Some(frame) = self.frames.last().copied() {
            if let crate::source::NamedVarLookup::Found(nv) =
                self.image().named_user_var(&name, fn_id)
            {
                let local = match nv.kind {
                    crate::source::VAR_LOCAL_INT => Some(VarRef::LocalInt(nv.base)),
                    crate::source::VAR_LOCAL_STR => Some(VarRef::LocalStr(nv.base)),
                    _ => None,
                };
                if let Some(vr) = local {
                    if let Some(a) = self.ref_alias_for(&frame, vr.index(), nv.is_str) {
                        let mut dims = nv.dims;
                        let rank = if nv.rank > 0 {
                            nv.rank
                        } else if a.len > 0 {
                            dims[0] = a.len;
                            1
                        } else {
                            0
                        };
                        return length_of(rank, dims);
                    }
                }
            }
        }
        if let Some(d) = self.image().var_dims(&name, fn_id) {
            return length_of(d.rank, d.dims);
        }
        if let Some(id) = self.sys.resolve(&name) {
            if let Some(def) = self.sys.def(id) {
                return length_of(def.rank.min(3), def.dims);
            }
        }
        if self.sys.resolve_pseudo(&name).is_some() {
            return Err(code_err(format!(
                "伪变量 {} 没有尺寸",
                upper_ident(&name)
            )));
        }
        Err(code_err(format!("未定义的变量 {name}")))
    }

    // ---- W7-keyword：GETNUM / GETNUMB / ERDNAME（AST 级特判，`VarMethods.kt:240-263`）----

    /// 读第 `i` 个实参表达式（缺省 / `NO_EXPR` → `None`）。
    fn call_arg_expr(&self, call_idx: u32, i: u32) -> Result<Option<ExprIdx>, ErbError> {
        let call = self.image().call_expr(call_idx);
        if i >= call.arg_len {
            return Ok(None);
        }
        let e = self.image().call_arg(call.arg_start + i);
        if e == NO_EXPR {
            return Ok(None);
        }
        if e >= self.image().expr_count() {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "expr index out of range"));
        }
        Ok(Some(e))
    }

    /// 求值第 `i` 个实参（缺省 / `NO_EXPR` → `None`）。
    fn eval_arg_at(
        &mut self,
        call_idx: u32,
        i: u32,
        depth: &mut u32,
    ) -> Result<Option<Value>, ErbError> {
        match self.call_arg_expr(call_idx, i)? {
            None => Ok(None),
            Some(e) => Ok(Some(self.eval(e, depth)?)),
        }
    }

    /// GETNUM / ERDNAME 首参：须为变量引用（Kotlin `VarMethods.kt:347-351` `refVar`：
    /// `argExprs.firstOrNull() as? VarRef ?: throw CodeEE("函数 $fn 的第 1 个参数必须是变量引用")`）。
    fn keyword_ref_arg(&self, call_idx: u32, fn_name: &str) -> Result<ExprVarRef, ErbError> {
        let fn_id = self.frames.last().map(|f| f.fn_id).unwrap_or(u32::MAX);
        let Some(e) = self.call_arg_expr(call_idx, 0)? else {
            return Err(self.code_error(&format!(
                "函数 {fn_name} 的第 1 个参数必须是变量引用"
            )));
        };
        self.image().expr_var_ref(e, fn_id).ok_or_else(|| {
            self.code_error(&format!("函数 {fn_name} 的第 1 个参数必须是变量引用"))
        })
    }

    /// GETNUM 的系统第一跳：关系路由 → `lookup_keyword(大写名)` → `spec.table` → `csv_lookup`。
    fn keyword_lookup_system(&self, name_upper: &str, keyword: &str) -> Result<Value, ErbError> {
        match crate::keyword::relation_keyword_route(name_upper) {
            crate::keyword::RelationKeywordRoute::Routed => {
                return Err(self.exec_error(
                    ExecErrorKind::UnsupportedExpression,
                    &format!(
                        "GETNUM/GETNUMB: 关系关键字表未接线（CharacterPort）: {name_upper}"
                    ),
                ));
            }
            crate::keyword::RelationKeywordRoute::Gated => return Ok(Value::Int(-1)),
            crate::keyword::RelationKeywordRoute::None => {}
        }
        if let Some(spec) = rusera_vm_store::layout::lookup_keyword(name_upper) {
            if let Some(v) = self.keywords.csv_lookup(spec.table, keyword) {
                return Ok(Value::Int(v));
            }
        }
        Ok(Value::Int(-1))
    }

    /// GETNUM(变量引用, [keyword], [dim])（C# `Creator.Method.cs:5250-5301`；Kotlin `VarMethods.kt:240-263`）。
    /// - 首参只取变量名（AST 级，不求值）；
    /// - 第 2 参仅字符串值有效，其余/缺省按空串（空关键字未命中 → `-1`）；
    /// - 第 3 参仅整型值有效，拼 `@n`（不校验范围）；
    /// - 变量名归类：关系路由（`Routed` → 端口未接线错误；`Gated` → `-1`）→ 系统
    ///   （`SysVars::resolve` 命中：`lookup_keyword` + CSV 表）→ 用户 ERD 字典
    ///   （键 = 大写名 或 大写名`@n`）。
    fn eval_getnum(&mut self, call_idx: u32, depth: &mut u32) -> Result<Value, ErbError> {
        let vref = self.keyword_ref_arg(call_idx, "GETNUM")?;
        let keyword = match self.eval_arg_at(call_idx, 1, depth)? {
            Some(Value::Str(s)) => String::from_utf16_lossy(s.units()),
            _ => String::new(),
        };
        let dim: Option<i64> = match self.eval_arg_at(call_idx, 2, depth)? {
            Some(Value::Int(v)) => Some(v),
            _ => None,
        };
        let up = upper_ident(&vref.name);
        if crate::keyword::relation_keyword_route(&up)
            != crate::keyword::RelationKeywordRoute::None
        {
            return self.keyword_lookup_system(&up, &keyword);
        }
        if self.sys.resolve(&vref.name).is_some() {
            return self.keyword_lookup_system(&up, &keyword);
        }
        if vref.is_system {
            // 系统引用但非 `SysVars` 实存 def（伪变量等）：无关键字表 → -1。
            return Ok(Value::Int(-1));
        }
        let fn_id = self.frames.last().map(|f| f.fn_id).unwrap_or(u32::MAX);
        if let KeywordVarLookup::Unsupported(reason) = self.image().keyword_var(&vref.name, fn_id)
        {
            return Err(self.exec_error(
                ExecErrorKind::UnsupportedExpression,
                &format!("GETNUM：变量 {} 的声明不受支持（{reason}）", vref.name),
            ));
        }
        let key = erd_key(&up, dim);
        Ok(Value::Int(self.keywords.erd_lookup(&key, &keyword).unwrap_or(-1)))
    }

    /// GETNUMB(变量名字符串, keyword)（C# `Creator.Method.cs:5303-5342`；Kotlin `VarMethods.kt:240-263`）。
    /// - 两参须为字符串（Kotlin `requiredStrArg` 类型错误文案）；
    /// - 首参先按名验变量存在（用户 `keyword_var` / 系统 `SysVars`，均大小写不敏感）；
    ///   无效抛 CodeEE `函数 GETNUMB：第 1 个参数("X")不是变量名`（`specs/error-texts.yaml:1744`）；
    /// - 系统变量走第一跳（关系路由/CSV 表）；用户变量第二跳 ERD 键 = **实参原串**（C# 口径，
    ///   无维度后缀；Kotlin 会归一，登记为分歧②）。
    fn eval_getnumb(&mut self, call_idx: u32, depth: &mut u32) -> Result<Value, ErbError> {
        let name = match self.eval_arg_at(call_idx, 0, depth)? {
            Some(Value::Str(s)) => String::from_utf16_lossy(s.units()),
            _ => return Err(self.code_error("函数参数类型错误：需要字符串")),
        };
        let keyword = match self.eval_arg_at(call_idx, 1, depth)? {
            Some(Value::Str(s)) => String::from_utf16_lossy(s.units()),
            _ => return Err(self.code_error("函数参数类型错误：需要字符串")),
        };
        let fn_id = self.frames.last().map(|f| f.fn_id).unwrap_or(u32::MAX);
        let is_system = self.sys.resolve(&name).is_some();
        let is_user = match self.image().keyword_var(&name, fn_id) {
            KeywordVarLookup::Found(_) => true,
            KeywordVarLookup::Unsupported(reason) => {
                return Err(self.exec_error(
                    ExecErrorKind::UnsupportedExpression,
                    &format!("GETNUMB：变量 {name} 的声明不受支持（{reason}）"),
                ));
            }
            KeywordVarLookup::Missing => false,
        };
        if !is_system && !is_user {
            return Err(self.code_error(&format!(
                "函数 GETNUMB：第 1 个参数(\"{name}\")不是变量名"
            )));
        }
        let up = upper_ident(&name);
        if crate::keyword::relation_keyword_route(&up)
            != crate::keyword::RelationKeywordRoute::None
        {
            return self.keyword_lookup_system(&up, &keyword);
        }
        if is_system {
            return self.keyword_lookup_system(&up, &keyword);
        }
        // C# 口径：`erdNameToIntDics.TryGetValue(arguments[0].GetStrValue(exm), ...)` 用原串。
        Ok(Value::Int(self.keywords.erd_lookup(&name, &keyword).unwrap_or(-1)))
    }

    /// ERDNAME(变量引用, value, [dim])（C# `Creator.Method.cs:9558-9589` `TryIntegerToKeyword`：
    /// 只查 ERD 字典、`value < 0` → `""`、键不存在 → `""`；Kotlin `VarMethods.kt:240-263`）。
    /// 首参仅变量引用；第 2 参仅整型值（其余 → `""`）；第 3 参整型拼 `@n`。
    /// 系统变量（含关系名）一律空串（C# 语义；Kotlin 系统表回退 = 分歧①）。
    fn eval_erdname(&mut self, call_idx: u32, depth: &mut u32) -> Result<Value, ErbError> {
        let vref = self.keyword_ref_arg(call_idx, "ERDNAME")?;
        let value: i64 = match self.eval_arg_at(call_idx, 1, depth)? {
            Some(Value::Int(v)) => v,
            _ => return Ok(Value::Str(ErbStr::empty())),
        };
        let dim: Option<i64> = match self.eval_arg_at(call_idx, 2, depth)? {
            Some(Value::Int(v)) => Some(v),
            _ => None,
        };
        let up = upper_ident(&vref.name);
        let key = erd_key(&up, dim);
        match self.keywords.erd_name(&key, value) {
            Some(k) => Ok(Value::Str(ErbStr::from_str(k))),
            None => Ok(Value::Str(ErbStr::empty())),
        }
    }

    /// `KeywordIndexArg`（`变量名:关键字` 字符串下标，Kotlin `Expr.kt:556-602`
    /// → `VariableStore.keywordToInteger` `VariableStore.kt:1317-1339` +
    /// `VariableRegistry.keywordIndex` `VariableRegistry.kt:629-647`）。
    ///
    /// 记录布局（`ProgramBuilder::keyword_index`）：`rec.a` = `expr_str` 表下标（变量名），
    /// `rec.b` = `expr_const` 偏移（槽 b = dim 位置，槽 b+1 = 关键字表达式下标）。
    /// 与 GETNUM 的 `-1` 兜底不同：`:` 字符串下标在未命中/维度不符/未知变量时是**运行期 CodeEE**
    /// （Kotlin 直接抛异常），不静默返回 -1。
    fn eval_keyword_index_arg(&mut self, rec: &ExprRec, depth: &mut u32) -> Result<Value, ErbError> {
        if rec.a >= self.image().expr_str_count() {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "keyword index str out of range"));
        }
        if rec.b.checked_add(1).map_or(true, |e| e >= self.image().expr_const_count()) {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "keyword index const out of range"));
        }
        let dim = self.image().expr_const(rec.b) as i32;
        let kw_expr = self.image().expr_const(rec.b + 1) as u32;
        let kw = self.eval(kw_expr, depth)?;
        let keyword = match kw {
            Value::Str(s) => String::from_utf16_lossy(s.units()),
            _ => {
                return Err(self.exec_error(
                    ExecErrorKind::InvalidOperand,
                    "keyword index argument must be a string",
                ))
            }
        };
        let sid = self.image().expr_str(rec.a);
        if sid >= self.image().string_count() {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "string id out of range"));
        }
        let name = String::from_utf16_lossy(self.image().string(sid));
        let up = upper_ident(&name);

        // 关系路由名（NAME/CALLNAME/RELATION）依赖 CharacterPort 角色名表，当前 exec 未接线：
        // 保持显式 UnsupportedExpression（不静默 -1）；k4 旧断言钉住 RELATION/dim/keyword 文案形态。
        if crate::keyword::relation_keyword_route(&up)
            == crate::keyword::RelationKeywordRoute::Routed
        {
            return Err(self.exec_error(
                ExecErrorKind::UnsupportedExpression,
                &format!(
                    "keyword index lookup for {name}[dim={dim}, {keyword}] requires runtime variable-table support"
                ),
            ));
        }

        let fn_id = self.frames.last().map(|f| f.fn_id).unwrap_or(u32::MAX);

        // 用户变量（ERD 关键字字典）：Kotlin `userVar(varName) != null` 分支先于系统注册表。
        match self.image().keyword_var(&name, fn_id) {
            KeywordVarLookup::Found(meta) => {
                return self.eval_keyword_index_user(&name, &up, dim, &keyword, &meta);
            }
            KeywordVarLookup::Unsupported(reason) => {
                return Err(self.exec_error(
                    ExecErrorKind::UnsupportedExpression,
                    &format!("KeywordIndexArg：变量 {name} 的声明不受支持（{reason}）"),
                ));
            }
            KeywordVarLookup::Missing => {}
        }

        // 系统变量（CSV 关键字表 + KeywordSpec 维度校验）。
        if self.sys.resolve(&name).is_some() {
            return self.eval_keyword_index_system(&name, &up, dim, &keyword);
        }

        // 既非用户也非系统变量：Kotlin `registry.keywordIndex` 无 spec → CodeEE。
        Err(self.code_error(&format!("变量 {name} 不能用字符串指定下标")))
    }

    /// [W25-L1] GETVARS/SETVAR 动态名串（`getvar.rs` 手写解析器）的字符串下标 → 整数。
    ///
    /// 与编译期 [`KernelExec::eval_keyword_index_arg`] 共用同一套用户 ERD / 系统 CSV
    /// 叶子解析器，保证动态名 `CSTR:1:FIRSTTIME` 末位关键字经 CSTR.csv 解析为 0，
    /// 而不是被 `getvar.rs` 误编成零参用户函数调用。C# 锚：
    /// `ExpressionParser.cs:404-443`（裸标识符回落关键字/常量串）、
    /// `IdentifierDictionary.cs:540-547`（arguments==null 仅查 refmethodDic）。
    pub(crate) fn resolve_dynamic_keyword_index(
        &self,
        name: &str,
        position: usize,
        keyword: &str,
    ) -> Result<i64, ErbError> {
        let up = upper_ident(name);
        let dim = position as i32;

        // 关系路由名（NAME/CALLNAME/RELATION）依赖 CharacterPort，与编译期同口径显式拒。
        if crate::keyword::relation_keyword_route(&up)
            == crate::keyword::RelationKeywordRoute::Routed
        {
            return Err(self.exec_error(
                ExecErrorKind::UnsupportedExpression,
                &format!(
                    "keyword index lookup for {name}[dim={dim}, {keyword}] requires runtime variable-table support"
                ),
            ));
        }

        let fn_id = self.frames.last().map(|f| f.fn_id).unwrap_or(u32::MAX);
        match self.image().keyword_var(name, fn_id) {
            KeywordVarLookup::Found(meta) => {
                let v = self.eval_keyword_index_user(name, &up, dim, keyword, &meta)?;
                match v {
                    Value::Int(i) => Ok(i),
                    _ => Err(self.code_error("关键字下标解析未返回整数")),
                }
            }
            KeywordVarLookup::Unsupported(reason) => Err(self.exec_error(
                ExecErrorKind::UnsupportedExpression,
                &format!("变量 {name} 的声明不受支持（{reason}）"),
            )),
            KeywordVarLookup::Missing => {
                if self.sys.resolve(name).is_some() {
                    let v = self.eval_keyword_index_system(name, &up, dim, keyword)?;
                    match v {
                        Value::Int(i) => Ok(i),
                        _ => Err(self.code_error("关键字下标解析未返回整数")),
                    }
                } else {
                    Err(self.code_error(&format!("变量 {name} 不能用字符串指定下标")))
                }
            }
        }
    }

    /// 用户 ERD 关键字表求值（`VariableStore.kt:1324-1337`）。
    /// `dim` 是完整下标数组中的 0 基位置（角色变量第 0 位为角色维）；exec ERD 表键为
    /// 装载器约定的 `NAME`（1 维）/ `NAME@n`（多维，n 从 1 起），由 `erd_position_key` 投影。
    fn eval_keyword_index_user(
        &self,
        name: &str,
        up: &str,
        dim: i32,
        keyword: &str,
        meta: &KeywordVarMeta,
    ) -> Result<Value, ErbError> {
        let Some(key) = erd_position_key(up, dim, meta) else {
            return Err(self.code_error(&format!(
                "变量 {name} 的第 {} 个参数不能用字符串指定（未找到 ERD 表 {up}.csv）",
                dim + 1
            )));
        };
        let Some(table) = self.keywords.erd(&key) else {
            return Err(self.code_error(&format!(
                "变量 {name} 的第 {} 个参数不能用字符串指定（未找到 ERD 表 {up}.csv）",
                dim + 1
            )));
        };
        if keyword.is_empty() {
            return Err(self.code_error("关键字不能为空"));
        }
        match table.keyword_index(keyword) {
            Some(v) => Ok(Value::Int(v)),
            None => Err(self.code_error(&format!("{up}.csv 中未定义关键字 \"{keyword}\""))),
        }
    }

    /// 系统 CSV 关键字表求值（`VariableRegistry.kt:629-647`）：
    /// `by_dim` 变量（CDFLAG）按 dim 选 CDFLAG1/CDFLAG2；其余要求 `dim == spec.dim`。
    fn eval_keyword_index_system(
        &self,
        name: &str,
        up: &str,
        dim: i32,
        keyword: &str,
    ) -> Result<Value, ErbError> {
        let Some(spec) = rusera_vm_store::layout::lookup_keyword(up) else {
            return Err(self.code_error(&format!("变量 {name} 不能用字符串指定下标")));
        };
        let table_name = if spec.by_dim {
            match dim {
                1 => "CDFLAG1",
                2 => "CDFLAG2",
                _ => {
                    return Err(self.code_error(&format!(
                        "变量 {name} 的第 {} 个参数不能用字符串指定（CDFLAG 请用 CDFLAGNAME1/CDFLAGNAME2）",
                        dim + 1
                    )));
                }
            }
        } else if dim != spec.dim {
            return Err(self.code_error(&format!(
                "变量 {name} 的第 {} 个参数不能用字符串指定",
                dim + 1
            )));
        } else {
            spec.table
        };
        let Some(table) = self.keywords.csv(table_name) else {
            return Err(self.code_error(&format!("{table_name} 中未定义关键字 \"{keyword}\"")));
        };
        match table.keyword_index(keyword) {
            Some(v) => Ok(Value::Int(v)),
            None => Err(self.code_error(&format!("{table_name} 中未定义关键字 \"{keyword}\""))),
        }
    }

    /// 直接帧/全局 VarRef 数组的完整 rank/dims（供 ARRAYMSORT 多维帧重排等需要维数的调用方）。
    ///
    /// 仅覆盖 LOCAL/GLOBAL/ARG 直接引用；DYN 动态记录与 REF 别名目标返回 `None`，
    /// 由调用方回退到 `resolve_scan_array` 的一维扁平通道（既有行为）。寻址/别名解析仍只在
    /// [`KernelExec::resolve_scan_array`] 一处，本助手只读元数据（铁律 11）。
    pub(crate) fn frame_array_dims(&self, e: ExprIdx) -> Option<(u8, Vec<i64>)> {
        let rec = self.image().expr(e);
        let fn_id = self.frames.last().map(|f| f.fn_id).unwrap_or(u32::MAX);
        let vr = match rec.kind {
            EXPR_LOCAL_INT => VarRef::LocalInt(rec.a),
            EXPR_LOCAL_STR => VarRef::LocalStr(rec.a),
            EXPR_GLOBAL_INT => VarRef::GlobalInt(rec.a),
            EXPR_GLOBAL_STR => VarRef::GlobalStr(rec.a),
            EXPR_ARG_INT => VarRef::ArgInt(rec.a),
            EXPR_ARG_STR => VarRef::ArgStr(rec.a),
            _ => return None,
        };
        let nv = self.image().var_meta_at(fn_id, vr)?;
        if nv.rank == 0 {
            return None;
        }
        let dims: Vec<i64> = nv.dims[..nv.rank as usize].iter().map(|&d| d as i64).collect();
        Some((nv.rank, dims))
    }

    /// 数组扫描内建（FINDELEMENT / FINDLASTELEMENT）首参：把变量引用表达式解析为
    /// 「数组存储基址 + 末维长度」。REF 形参经帧级别名穿透到调用方数组（长度取实参数组长度）。
    pub(crate) fn resolve_scan_array(&mut self, e: ExprIdx, fn_name: &str) -> Result<(bool, RefTarget, u32), ErbError> {
        let rec = self.image().expr(e);
        match rec.kind {
            EXPR_LOCAL_INT | EXPR_LOCAL_STR => {
                let is_str = rec.kind == EXPR_LOCAL_STR;
                let slot = rec.a;
                let Some(f) = self.frames.last().copied() else {
                    return Err(self.exec_error(ExecErrorKind::Internal, "local ref without frame"));
                };
                if let Some(a) = self.ref_alias_for_value(&f, slot, is_str) {
                    if slot != a.slot {
                        return Err(self.code_error(&format!(
                            "函数 {fn_name} 的第 1 个参数必须是变量引用"
                        )));
                    }
                    return Ok((is_str, a.target, a.target_len));
                }
                let vr = if is_str { VarRef::LocalStr(slot) } else { VarRef::LocalInt(slot) };
                let Some(nv) = self.image().var_meta_at(f.fn_id, vr) else {
                    return Err(self.code_error(&format!(
                        "函数 {fn_name} 的第 1 个参数必须是变量引用"
                    )));
                };
                if nv.rank == 0 {
                    return Err(self.code_error(&format!(
                        "函数 {fn_name} 的第 1 个参数必须是数组变量引用"
                    )));
                }
                let last_dim = nv.dims[(nv.rank - 1) as usize];
                let len = if last_dim > 0 { last_dim } else { nv.len };
                let base = if is_str {
                    f.str_base.checked_add(nv.base)
                } else {
                    f.int_base.checked_add(nv.base)
                }
                .ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "array slot overflow"))?;
                let target = if is_str { RefTarget::LocalStr(base) } else { RefTarget::LocalInt(base) };
                Ok((is_str, target, len))
            }
            EXPR_ARG_INT | EXPR_ARG_STR => {
                let is_str = rec.kind == EXPR_ARG_STR;
                let Some(f) = self.frames.last().copied() else {
                    return Err(self.exec_error(ExecErrorKind::Internal, "arg ref without frame"));
                };
                let (base, len) = if is_str {
                    (f.arg_str_base, f.arg_str_len)
                } else {
                    (f.arg_int_base, f.arg_int_len)
                };
                let target = if is_str { RefTarget::ArgStr(base) } else { RefTarget::ArgInt(base) };
                Ok((is_str, target, len))
            }
            EXPR_GLOBAL_INT | EXPR_GLOBAL_STR => {
                let is_str = rec.kind == EXPR_GLOBAL_STR;
                let fn_id = self.frames.last().map(|f| f.fn_id).unwrap_or(u32::MAX);
                let vr = if is_str { VarRef::GlobalStr(rec.a) } else { VarRef::GlobalInt(rec.a) };
                let Some(nv) = self.image().var_meta_at(fn_id, vr) else {
                    return Err(self.code_error(&format!(
                        "函数 {fn_name} 的第 1 个参数必须是变量引用"
                    )));
                };
                if nv.rank == 0 {
                    return Err(self.code_error(&format!(
                        "函数 {fn_name} 的第 1 个参数必须是数组变量引用"
                    )));
                }
                let last_dim = nv.dims[(nv.rank - 1) as usize];
                let len = if last_dim > 0 { last_dim } else { nv.len };
                let target = if is_str { RefTarget::GlobalStr(nv.base) } else { RefTarget::GlobalInt(nv.base) };
                Ok((is_str, target, len))
            }
            // REF 形参的无尺寸数组访问已降为 Dyn*（动态下标记录）：首参无下标时
            // args_len=0、偏移 0，直接取帧级别名所绑定的实参数组；带单个常量/动态
            // 偏移时按别名目标平移（Kotlin 对 REF 数组变量取整数组引用）。
            EXPR_DYN_INT | EXPR_DYN_STR => {
                let is_str = rec.kind == EXPR_DYN_STR;
                let Some(dr) = self.image().dyn_var(rec.a) else {
                    return Err(self.exec_error(ExecErrorKind::Internal, "dynamic variable record missing"));
                };
                if dr.dims_len != 0 {
                    return Err(self.code_error(&format!(
                        "函数 {fn_name} 的第 1 个参数必须是变量引用"
                    )));
                }
                let off: u32 = if dr.args_len == 0 {
                    0
                } else if dr.args_len == 1 {
                    let Some(e) = self.image().dyn_var_arg(dr.args_start) else {
                        return Err(self.exec_error(ExecErrorKind::Internal, "dynamic variable argument missing"));
                    };
                    let v = self.eval_value(e)?;
                    let Some(n) = value_to_i64(&v) else {
                        return Err(self.exec_error(ExecErrorKind::InvalidOperand, "variable index must be an integer"));
                    };
                    if n < 0 || n > u32::MAX as i64 {
                        return Err(self.exec_error(ExecErrorKind::InvalidOperand, "variable index out of range"));
                    }
                    n as u32
                } else {
                    return Err(self.code_error(&format!(
                        "函数 {fn_name} 的第 1 个参数必须是变量引用"
                    )));
                };
                let Some(f) = self.frames.last().copied() else {
                    return Err(self.exec_error(ExecErrorKind::Internal, "local ref without frame"));
                };
                if is_str != matches!(dr.base_kind, VAR_LOCAL_STR | VAR_ARG_STR | VAR_GLOBAL_STR) {
                    return Err(self.exec_error(ExecErrorKind::Internal, "dynamic variable kind mismatch"));
                }
                if matches!(dr.base_kind, VAR_LOCAL_INT | VAR_LOCAL_STR) {
                    let slot = dr.base_slot.checked_add(off).ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "array slot overflow"))?;
                    if let Some(a) = self.ref_alias_for_value(&f, slot, is_str) {
                        if off != 0 && slot != a.slot {
                            return Err(self.code_error(&format!(
                                "函数 {fn_name} 的第 1 个参数必须是变量引用"
                            )));
                        }
                        let rel = slot.checked_sub(a.slot).unwrap_or(0);
                        let shifted = match (a.target, is_str) {
                            (RefTarget::LocalInt(b), false) => b.checked_add(rel).map(RefTarget::LocalInt),
                            (RefTarget::LocalStr(b), true) => b.checked_add(rel).map(RefTarget::LocalStr),
                            (RefTarget::GlobalInt(b), false) => b.checked_add(rel).map(RefTarget::GlobalInt),
                            (RefTarget::GlobalStr(b), true) => b.checked_add(rel).map(RefTarget::GlobalStr),
                            (RefTarget::ArgInt(b), false) => b.checked_add(rel).map(RefTarget::ArgInt),
                            (RefTarget::ArgStr(b), true) => b.checked_add(rel).map(RefTarget::ArgStr),
                            _ => None,
                        }
                        .ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "array slot overflow"))?;
                        return Ok((is_str, shifted, a.target_len.saturating_sub(rel)));
                    }
                    let vr = if is_str { VarRef::LocalStr(dr.base_slot) } else { VarRef::LocalInt(dr.base_slot) };
                    let Some(nv) = self.image().var_meta_at(f.fn_id, vr) else {
                        return Err(self.code_error(&format!(
                            "函数 {fn_name} 的第 1 个参数必须是变量引用"
                        )));
                    };
                    if nv.rank == 0 {
                        return Err(self.code_error(&format!(
                            "函数 {fn_name} 的第 1 个参数必须是数组变量引用"
                        )));
                    }
                    let base = if is_str {
                        f.str_base.checked_add(nv.base)
                    } else {
                        f.int_base.checked_add(nv.base)
                    }
                    .and_then(|b| b.checked_add(off))
                    .ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "array slot overflow"))?;
                    let target = if is_str { RefTarget::LocalStr(base) } else { RefTarget::LocalInt(base) };
                    return Ok((is_str, target, nv.len.saturating_sub(off)));
                }
                let fn_id = f.fn_id;
                let vr = match (dr.base_kind, is_str) {
                    (VAR_GLOBAL_INT, false) => VarRef::GlobalInt(dr.base_slot),
                    (VAR_GLOBAL_STR, true) => VarRef::GlobalStr(dr.base_slot),
                    (VAR_ARG_INT, false) => VarRef::ArgInt(dr.base_slot),
                    (VAR_ARG_STR, true) => VarRef::ArgStr(dr.base_slot),
                    _ => {
                        return Err(self.code_error(&format!(
                            "函数 {fn_name} 的第 1 个参数必须是变量引用"
                        )))
                    }
                };
                let Some(nv) = self.image().var_meta_at(fn_id, vr) else {
                    return Err(self.code_error(&format!(
                        "函数 {fn_name} 的第 1 个参数必须是变量引用"
                    )));
                };
                if nv.rank == 0 {
                    return Err(self.code_error(&format!(
                        "函数 {fn_name} 的第 1 个参数必须是数组变量引用"
                    )));
                }
                let target = match (dr.base_kind, is_str) {
                    (VAR_GLOBAL_INT, false) => RefTarget::GlobalInt(nv.base.checked_add(off).ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "array slot overflow"))?),
                    (VAR_GLOBAL_STR, true) => RefTarget::GlobalStr(nv.base.checked_add(off).ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "array slot overflow"))?),
                    (VAR_ARG_INT, false) => RefTarget::ArgInt(nv.base.checked_add(off).ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "array slot overflow"))?),
                    (VAR_ARG_STR, true) => RefTarget::ArgStr(nv.base.checked_add(off).ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "array slot overflow"))?),
                    _ => unreachable!(),
                };
                Ok((is_str, target, nv.len.saturating_sub(off)))
            }
            _ => Err(self.code_error(&format!(
                "函数 {fn_name} 的第 1 个参数必须是变量引用"
            ))),
        }
    }

    /// r14 goal①：rank0 标量帧槽解析（XML inline 局部/参数标量文档写回等）。
    ///
    /// 与 [`Self::resolve_scan_array`] 的 rank≥1 数组闸互补：**仅**对确认 rank0 的
    /// LOCAL/ARG 标量引用返回帧绝对基址 + `len=1`；数组引用、REF 别名、GLOBAL/SYS/
    /// 非帧引用一律返回 `None`，由调用方回退 `resolve_scan_array`/store 通道，绝不劫持数组。
    /// LOCAL 复用 `var_meta_at` 取声明基址（rank0 才命中）；ARG 经 `var_meta_at` 的 rank
    /// 判别（FlatImage 不覆盖 Arg，缺元数据时回退数组 bank 臂），寻址与 `read_str_var`/
    /// `write_str_var` 同址（`arg_*_base + rec.a`）。
    pub(crate) fn resolve_frame_scalar(
        &self,
        e: ExprIdx,
    ) -> Result<Option<(bool, RefTarget, u32)>, ErbError> {
        let rec = self.image().expr(e);
        match rec.kind {
            EXPR_LOCAL_INT | EXPR_LOCAL_STR => {
                let is_str = rec.kind == EXPR_LOCAL_STR;
                let Some(f) = self.frames.last().copied() else {
                    return Err(self.exec_error(ExecErrorKind::Internal, "local scalar ref without frame"));
                };
                // REF 形参别名目标交给 resolve_scan_array 的别名臂，不在标量通道拦截。
                if self.ref_alias_for_value(&f, rec.a, is_str).is_some() {
                    return Ok(None);
                }
                let vr = if is_str {
                    VarRef::LocalStr(rec.a)
                } else {
                    VarRef::LocalInt(rec.a)
                };
                let Some(nv) = self.image().var_meta_at(f.fn_id, vr) else {
                    return Ok(None);
                };
                if nv.rank != 0 {
                    return Ok(None);
                }
                let abs = if is_str {
                    f.str_base.checked_add(nv.base)
                } else {
                    f.int_base.checked_add(nv.base)
                }
                .ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "scalar slot overflow"))?;
                let target = if is_str {
                    RefTarget::LocalStr(abs)
                } else {
                    RefTarget::LocalInt(abs)
                };
                Ok(Some((is_str, target, 1)))
            }
            EXPR_ARG_INT | EXPR_ARG_STR => {
                let is_str = rec.kind == EXPR_ARG_STR;
                let Some(f) = self.frames.last().copied() else {
                    return Err(self.exec_error(ExecErrorKind::Internal, "arg scalar ref without frame"));
                };
                let vr = if is_str {
                    VarRef::ArgStr(rec.a)
                } else {
                    VarRef::ArgInt(rec.a)
                };
                let Some(nv) = self.image().var_meta_at(f.fn_id, vr) else {
                    return Ok(None);
                };
                if nv.rank != 0 {
                    return Ok(None);
                }
                let abs = if is_str {
                    f.arg_str_base.checked_add(rec.a)
                } else {
                    f.arg_int_base.checked_add(rec.a)
                }
                .ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "arg scalar slot overflow"))?;
                let target = if is_str {
                    RefTarget::ArgStr(abs)
                } else {
                    RefTarget::ArgInt(abs)
                };
                Ok(Some((is_str, target, 1)))
            }
            _ => Ok(None),
        }
    }

    /// 用户函数调用的实参绑定 + 调用（eval_func_call 的解析缓存快路与慢路共用）。
    fn eval_user_call_from_call(
        &mut self,
        fid: FnId,
        call: CallExprRec,
        depth: &mut u32,
    ) -> Result<Value, ErbError> {
        let caller_fn = self.frames.last().map(|f| f.fn_id).unwrap_or(u32::MAX);
        let mut bindings = self.expr_bindings_pool.pop().unwrap_or_default();
        bindings.clear();
        // 热路径：绝大多数用户函数没有 REF 形参，一次检查即可跳过每个实参的形参表查找。
        let has_ref_param = self.image().func_params(fid).iter().any(|p| p.is_ref);
        for i in 0..call.arg_len {
            let e = self.image().call_arg(call.arg_start + i);
            if e == NO_EXPR {
                // 惰性求值位（`&&` 右位等）保留的显式空参：原版 Arguments[i] == null
                // 跳过写入该形参槽（保留默认值/调用方现有值），不能判定为参数缺失错误。
                bindings.push(crate::call::ArgBinding::Omitted);
                continue;
            }
            if e >= self.image().expr_count() {
                return Err(self.exec_error(ExecErrorKind::InvalidOperand, "expr index out of range"));
            }
            if has_ref_param {
                // 惰性求值位（`&&` 右位等）的用户函数调用以 `EXPR_FUNC_CALL` 保留到运行期；
                // REF 形参位必须恢复实参变量名走 `bind_ref_param`，不能按值求值（否则
                // `额外参数` 会读成数组首元素字符串，报“必须是引用形式的变量”）。
                let formal_is_ref = self.image().func_params(fid).get(i as usize).is_some_and(|p| p.is_ref);
                if formal_is_ref {
                    let direct = self.image().expr_var_ref(e, caller_fn);
                    let ref_name = match direct {
                        Some(vr) if !vr.is_system => Some(vr.name),
                        _ => {
                            let rec = self.image().expr(e);
                            if rec.kind == crate::source::EXPR_DYN_STR || rec.kind == crate::source::EXPR_DYN_INT {
                                self.image().dyn_var(rec.a).and_then(|d| {
                                    let vr = match d.base_kind {
                                        crate::source::VAR_LOCAL_INT => VarRef::LocalInt(d.base_slot),
                                        crate::source::VAR_LOCAL_STR => VarRef::LocalStr(d.base_slot),
                                        crate::source::VAR_GLOBAL_INT => VarRef::GlobalInt(d.base_slot),
                                        crate::source::VAR_GLOBAL_STR => VarRef::GlobalStr(d.base_slot),
                                        _ => return None,
                                    };
                                    self.image().var_name_at(caller_fn, vr)
                                })
                            } else {
                                None
                            }
                        }
                    };
                    if let Some(ref_name) = ref_name {
                        bindings.push(crate::call::ArgBinding::RefArgName(ref_name));
                        continue;
                    }
                }
            }
            // 实参快路：函数调用直进 `eval_func_call`，整数/字符串叶子走轻量通道；
            // 全部无副作用，失败回落 `self.eval` 保持深度/错误语义一致。
            let v = self.eval_arg_value(e, depth)?;
            bindings.push(crate::call::ArgBinding::Value(v));
        }
        self.call_user_in_expr_bindings(fid, bindings, false)
    }

    /// 纯内建调用的实参求值（≤8 参用栈数组免堆分配）+ 派发。
    fn eval_pure_builtin_from_call(
        &mut self,
        id: rusera_vm_tables::BuiltinId,
        call: CallExprRec,
        depth: &mut u32,
    ) -> Result<Value, ErbError> {
        // 先按个数校验，再求值实参（Kotlin checkArity 先于 evalArgs）。
        rusera_vm_builtins::check_arity(id, call.arg_len as usize)?;
        let nargs = call.arg_len as usize;
        // 热路径（地图逐格 SUBSTRINGU/ISNUMERIC/STRCOUNT 等 ≤8 参调用）用栈数组，
        // 免每次内建调用一次堆分配；超出再回落 Vec。
        if nargs <= 8 {
            let mut args: [Option<Value>; 8] = [const { None }; 8];
            for (i, slot) in args.iter_mut().enumerate().take(nargs) {
                let e = self.image().call_arg(call.arg_start + i as u32);
                if e == NO_EXPR {
                    *slot = None;
                    continue;
                }
                if e >= self.image().expr_count() {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "expr index out of range"));
                }
                // 内建实参热路径：函数调用/整数纯表达式/字符串叶子免走通用 eval 分发。
                *slot = Some(self.eval_arg_value(e, depth)?);
            }
            if let Some(r) =
                rusera_vm_builtins::try_invoke_hot(id, &args[..nargs])
            {
                return r;
            }
            rusera_vm_builtins::invoke_pure_with_warnings(id, &args[..nargs], &mut |warning| {
                self.emit_pure_warning(warning);
            })
        } else {
            let mut args: Vec<Option<Value>> = Vec::with_capacity(nargs);
            for i in 0..call.arg_len {
                let e = self.image().call_arg(call.arg_start + i);
                if e == NO_EXPR {
                    args.push(None);
                    continue;
                }
                if e >= self.image().expr_count() {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "expr index out of range"));
                }
                args.push(Some(self.eval_arg_value(e, depth)?));
            }
            rusera_vm_builtins::invoke_pure_with_warnings(id, &args, &mut |warning| {
                self.emit_pure_warning(warning);
            })
        }
    }

    pub(crate) fn eval_func_call(&mut self, call_idx: u32, depth: &mut u32) -> Result<Value, ErbError> {
        if call_idx >= self.image().call_expr_count() {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "call expr index out of range"));
        }
        let call = self.image().call_expr(call_idx);
        if call.name >= self.image().string_count() {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "call name string out of range"));
        }
        // 调用点解析缓存：用户函数 / 纯内建一旦解析便直接命中，省去每次调用重建函数名
        // 栈缓冲、两次大小写不敏感哈希查找。宿主内建/特殊 HTML/未知名记 SLOW 走原慢路。
        const RES_SLOW: u32 = u32::MAX;
        const RES_BUILTIN_BIT: u32 = 0x8000_0000;
        let call_count = self.image().call_expr_count() as usize;
        if self.call_res_cache.len() != call_count {
            self.call_res_cache.clear();
            self.call_res_cache.resize(call_count, 0);
        }
        let cached = self.call_res_cache[call_idx as usize];
        if cached != 0 && cached != RES_SLOW {
            if cached & RES_BUILTIN_BIT == 0 {
                return self.eval_user_call_from_call(cached - 1, call, depth);
            }
            let id = rusera_vm_tables::BuiltinId((cached & !RES_BUILTIN_BIT) as u16);
            return self.eval_pure_builtin_from_call(id, call, depth);
        }
        // 函数名热路径：内建/用户函数名均为 ASCII 短标识符，优先逐字节拷进栈缓冲得到
        // `&str`，避免每次调用 `String::from_utf16_lossy` 堆分配；超长或含非 ASCII 单元
        // 再回退 lossy 堆串（与旧实现逐字节等价）。`name` 全程仅按引用使用。
        let mut name_buf = [0u8; 128];
        let name: std::borrow::Cow<'_, str> = {
            let units = self.image().string(call.name);
            if units.len() <= name_buf.len() && units.iter().all(|&u| u < 128) {
                for (i, &u) in units.iter().enumerate() {
                    name_buf[i] = u as u8;
                }
                std::borrow::Cow::Borrowed(
                    std::str::from_utf8(&name_buf[..units.len()]).expect("ASCII 单元已逐字节写入"),
                )
            } else {
                std::borrow::Cow::Owned(String::from_utf16_lossy(units))
            }
        };
        if call.arg_start.checked_add(call.arg_len).map_or(true, |e| e > self.image().call_arg_count()) {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "call arg range out of range"));
        }

        // 1. 用户函数优先（首次命中后写入解析缓存，后续调用零名字解析）。
        if let Some(fid) = self.image().resolve_function(&name) {
            self.call_res_cache[call_idx as usize] = fid.wrapping_add(1);
            return self.eval_user_call_from_call(fid, call, depth);
        }
        // 纯内建（特殊 HTML 族走下方原分派，不进缓存快路）。
        if let Some(id) = rusera_vm_builtins::resolve_id(&name) {
            let special_html = name.eq_ignore_ascii_case("HTML_STRINGLEN")
                || name.eq_ignore_ascii_case("HTML_SUBSTRING")
                || name.eq_ignore_ascii_case("HTML_STRINGLINES");
            if !special_html && rusera_vm_builtins::handler_group(id).is_some() {
                self.call_res_cache[call_idx as usize] = RES_BUILTIN_BIT | (id.0 as u32);
                return self.eval_pure_builtin_from_call(id, call, depth);
            }
        }
        self.call_res_cache[call_idx as usize] = RES_SLOW;

        // 2. 内建调用（活注册表解析）。首次进入缓存的未知名/宿主内建/特殊 HTML 才到此处。
        match rusera_vm_builtins::resolve_id(&name) {
            Some(id) if rusera_vm_builtins::handler_group(id).is_some() => {
                // HTML 字符串族走带 HostBundle 字体端口/运行期字号的统一实现，旧纯内建固定18近似不抢活分派。
                if name.eq_ignore_ascii_case("HTML_STRINGLEN") {
                    return self.eval_html_string_len(call_idx, depth);
                }
                if name.eq_ignore_ascii_case("HTML_SUBSTRING") {
                    return self.eval_html_substring(call_idx, depth);
                }
                if name.eq_ignore_ascii_case("HTML_STRINGLINES") {
                    return self.eval_html_string_lines(call_idx, depth);
                }
                return self.eval_pure_builtin_from_call(id, call, depth);
            }
            // 已注册但非纯（宿主内建）：先按活表校验实参个数（Kotlin checkArity 先于求值/实现）。
            // W2-wire：注入宿主后，有状态且有实现的 id 走 HostBundle（RAND/GETTIME/MAP_* 等）；
            // 未注入宿主（或未实现/降级 id）维持既有 invoke_named(&name, &[]) → 规范 Unsupported。
            Some(id) => {
                rusera_vm_builtins::check_arity(id, call.arg_len as usize)?;
                // GETVAR/GETVARS：动态变量表达式求值（Kotlin VarMethods.kt:233-235, :787-831；
                // C# FunctionMethodCreator.cs:377-436）。第 1 参由 eval_getvar_call 求值两次。
                if name.eq_ignore_ascii_case("GETVAR") {
                    return self.eval_getvar_call(call_idx, false);
                }
                if name.eq_ignore_ascii_case("GETVARS") {
                    return self.eval_getvar_call(call_idx, true);
                }
                // [W22-L5] SETVAR：动态变量名写（C# Creator.Method.cs:610-658；
                // Kotlin VarWriteMethods.kt:66-87，ADR-005 类型键修正）。
                if name.eq_ignore_ascii_case("SETVAR") {
                    return self.eval_setvar_call(call_idx);
                }
                // [W25-L2] EXISTVAR / VARSETEX：动态变量查询与区间写（Kotlin VarWriteMethods.kt:94-186）。
                if name.eq_ignore_ascii_case("EXISTVAR") {
                    return self.eval_existvar_call(call_idx);
                }
                if name.eq_ignore_ascii_case("VARSETEX") {
                    return self.eval_varsetex_call(call_idx);
                }
                // VARSIZE：需要变量尺寸表（用户变量经镜像台账、系统变量经 `SysVars` 仓储）。
                // 锚：Kotlin `VarMethods.kt:224-231`、`VariableStore.kt:1610-1710`（getLength）。
                if name.eq_ignore_ascii_case("VARSIZE") {
                    let mut args: Vec<Option<Value>> = Vec::with_capacity(call.arg_len as usize);
                    for i in 0..call.arg_len {
                        let e = self.image().call_arg(call.arg_start + i);
                        if e == NO_EXPR {
                            args.push(None);
                            continue;
                        }
                        if e >= self.image().expr_count() {
                            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "expr index out of range"));
                        }
                        args.push(Some(self.eval(e, depth)?));
                    }
                    return self.eval_varsize(&args);
                }
                // GETMETH / GETMETHS(name[, default], args...)：按名调用 #FUNCTION/#FUNCTIONS 方法。
                // 缺函数时用第 2 参默认值；没有默认值则报未定义。
                if name.eq_ignore_ascii_case("GETMETH") || name.eq_ignore_ascii_case("GETMETHS") {
                    let want_str = name.eq_ignore_ascii_case("GETMETHS");
                    let fname_val = match self.eval_arg_at(call_idx, 0, depth)? {
                        Some(Value::Str(s)) => s,
                        _ => return Err(self.code_error("函数参数类型错误：需要字符串")),
                    };
                    let mut fname_buf = [0u8; 128];
                    let fname_units = fname_val.units();
                    let fname: std::borrow::Cow<'_, str> =
                        if fname_units.len() <= fname_buf.len()
                            && fname_units.iter().all(|&u| u < 128)
                        {
                            for (i, &u) in fname_units.iter().enumerate() {
                                fname_buf[i] = u as u8;
                            }
                            std::borrow::Cow::Borrowed(
                                std::str::from_utf8(&fname_buf[..fname_units.len()])
                                    .expect("ASCII units"),
                            )
                        } else {
                            std::borrow::Cow::Owned(String::from_utf16_lossy(fname_units))
                        };
                    if let Some(fid) = self.image().resolve_function(fname.as_ref()) {
                        let mut args = Vec::new();
                        for i in 2..call.arg_len {
                            let e = self.image().call_arg(call.arg_start + i);
                            if e == NO_EXPR {
                                args.push(Value::Int(0));
                            } else if e >= self.image().expr_count() {
                                return Err(self.exec_error(
                                    ExecErrorKind::InvalidOperand,
                                    "expr index out of range",
                                ));
                            } else {
                                args.push(self.eval(e, depth)?);
                            }
                        }
                        let v = self.call_user_in_expr(fid, args, want_str)?;
                        return match (want_str, v) {
                            (false, Value::Int(n)) => Ok(Value::Int(n)),
                (false, Value::Real(r)) => Ok(Value::Int(double_to_long(r.0))),
                            (true, Value::Str(s)) => Ok(Value::Str(s)),
                            (true, Value::Int(_)) | (true, Value::Real(_)) => Ok(Value::Str(ErbStr::empty())),
                            (_, other) => Ok(other),
                        };
                    }
                    if call.arg_len >= 2 {
                        return self.eval_arg_at(call_idx, 1, depth)?.ok_or_else(|| {
                            self.exec_error(ExecErrorKind::InvalidOperand, "missing default argument")
                        });
                    }
                    return Err(self.code_error(&format!("未定义的函数 {fname}")));
                }
                // CHKFONT(name)：宿主已注入只读查询端口时由其实际可用字体表判定；
                // 端口缺省时保留历史仓内兼容字体表，供无宿主合成镜像/headless 回归。
                if name.eq_ignore_ascii_case("CHKFONT") {
                    let fname_val = match self.eval_arg_at(call_idx, 0, depth)? {
                        Some(Value::Str(s)) => s,
                        _ => return Err(self.code_error("函数参数类型错误：需要字符串")),
                    };
                    let mut fname_buf = [0u8; 128];
                    let fname_units = fname_val.units();
                    let fname: std::borrow::Cow<'_, str> =
                        if fname_units.len() <= fname_buf.len()
                            && fname_units.iter().all(|&u| u < 128)
                        {
                            for (i, &u) in fname_units.iter().enumerate() {
                                fname_buf[i] = u as u8;
                            }
                            std::borrow::Cow::Borrowed(
                                std::str::from_utf8(&fname_buf[..fname_units.len()])
                                    .expect("ASCII units"),
                            )
                        } else {
                            std::borrow::Cow::Owned(String::from_utf16_lossy(fname_units))
                        };
                    let ok = self
                        .host()
                        .and_then(|host| host.host_query_port())
                        .map(|query| query.font_available(fname.as_ref()))
                        .unwrap_or_else(|| COMPAT_QUERY_FONTS.contains(&fname.as_ref()));
                    return Ok(Value::Int(if ok { 1 } else { 0 }));
                }
                // CLIENTWIDTH/CLIENTHEIGHT：优先取宿主只读查询端口的客户区脚本像素；
                // 无宿主/端口/未配置尺寸时回落文档化桌面 golden 兼容读数。
                if name.eq_ignore_ascii_case("CLIENTWIDTH")
                    || name.eq_ignore_ascii_case("CLIENTHEIGHT")
                {
                    let live = self
                        .host()
                        .and_then(|host| host.host_query_port())
                        .and_then(|query| query.client_pixel_size());
                    let v = match (name.eq_ignore_ascii_case("CLIENTWIDTH"), live) {
                        (true, Some((width, _))) => width,
                        (false, Some((_, height))) => height,
                        (true, None) => COMPAT_CLIENT_WIDTH_PX,
                        (false, None) => COMPAT_CLIENT_HEIGHT_PX,
                    };
                    return Ok(Value::Int(v));
                }
                // GETPALAMLV / GETEXPLV：等级表查找（C# `FunctionMethodCreator.cs:4864-4905` +
                // `VariableEvaluator.cs:245-262`；表在系统 store 的 PALAMLV/EXPLV）。
                if name.eq_ignore_ascii_case("GETPALAMLV") || name.eq_ignore_ascii_case("GETEXPLV") {
                    let value = match self.eval_arg_at(call_idx, 0, depth)? {
                        Some(Value::Int(n)) => n,
                        None => return Err(self.code_error(&format!("{name}函数: 第1个参数不能省略"))),
                        Some(_) => return Err(self.code_error("函数参数类型错误：需要数值")),
                    };
                    let maxlv = match self.eval_arg_at(call_idx, 1, depth)? {
                        Some(Value::Int(n)) => n,
                        None => return Err(self.code_error(&format!("{name}函数: 第2个参数不能省略"))),
                        Some(_) => return Err(self.code_error("函数参数类型错误：需要数值")),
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
                    let no_arg = self.eval_arg_at(call_idx, 0, depth)?;
                    let sp_enabled = self
                        .host
                        .as_mut()
                        .and_then(|h| h.character_port_mut())
                        .is_some_and(|p| p.sp_chara_enabled());
                    // SP 关闭时第 2 实参不求值（C# :3136-3152 只在 SP 开启后读 arguments[1]）。
                    let want_arg = if name.eq_ignore_ascii_case("GETCHARA")
                        && sp_enabled
                        && call.arg_len > 1
                    {
                        self.eval_arg_at(call_idx, 1, depth)?
                    } else {
                        None
                    };
                    return self.eval_chara_lookup(&name, no_arg, want_arg, sp_enabled);
                }
                // GETCONFIG / GETCONFIGS：读 emuera.config 表（键按大写归一）。
                if name.eq_ignore_ascii_case("GETCONFIG") || name.eq_ignore_ascii_case("GETCONFIGS") {
                    let key = match self.eval_arg_at(call_idx, 0, depth)? {
                        Some(Value::Str(s)) => String::from_utf16_lossy(s.units()),
                        Some(Value::Int(_)) | Some(Value::Real(_)) => {
                            return Err(self.code_error(&format!("函数{name}: 类型错误")));
                        }
                        None => return Err(self.code_error(&format!("{name}函数: 第1个参数是空字符串"))),
                    };
                    if key.is_empty() {
                        return Err(self.code_error(&format!("函数{name}: 第1个参数是空字符串")));
                    }
                    let up = upper_ident(&key);
                    // 名称空间归配置层：ERB 写的是日文标签（`GETCONFIG("フォントサイズ")`），
                    // 文件里是英文标签，C# 三形态互认（`ConfigData.cs:262-284`）。缺键回落默认值。
                    let val = match self.config_map.get(&up) {
                        Some(v) => Some(v.clone()),
                        None => rusera_vm_config::source::resolve_getconfig_value(
                            &up,
                            &self.config_map,
                        ),
                    };
                    if name.eq_ignore_ascii_case("GETCONFIG") {
                        match val {
                            Some(v) => {
                                if let Ok(n) = v.trim().parse::<i64>() {
                                    return Ok(Value::Int(n));
                                }
                                if v.trim().eq_ignore_ascii_case("YES") {
                                    return Ok(Value::Int(1));
                                }
                                if v.trim().eq_ignore_ascii_case("NO") {
                                    return Ok(Value::Int(0));
                                }
                                return Err(self.code_error(&format!(
                                    "函数GETCONFIG: 类型错误 (请使用GETCONFIGS函数)"
                                )));
                            }
                            None => return Err(self.code_error(&format!("配置名\"{key}\"非法"))),
                        }
                    } else {
                        match val {
                            Some(v) => return Ok(Value::Str(ErbStr::from_str(&v))),
                            None => return Err(self.code_error(&format!("配置名\"{key}\"非法"))),
                        }
                    }
                }
                // EXISTFUNCTION / EXISTMETH 统一走下方 W28-L2 ref-aware 通道
                // （eval_ref_stateful → StoreVariablePort.user_function_kind，读 store 注入的
                // #FUNCTION/#FUNCTIONS 精确种类 + image 存在性）；旧 AST 硬编码「存在即 1」
                // 会绕过装配侧种类注入，已移除。
                // W7-keyword：GETNUM / GETNUMB / ERDNAME（AST 级特判，不碰 builtins 注册面）。
                if name.eq_ignore_ascii_case("GETNUM") {
                    return self.eval_getnum(call_idx, depth);
                }
                if name.eq_ignore_ascii_case("GETNUMB") {
                    return self.eval_getnumb(call_idx, depth);
                }
                if name.eq_ignore_ascii_case("ERDNAME") {
                    return self.eval_erdname(call_idx, depth);
                }
                if name.eq_ignore_ascii_case("FINDELEMENT") || name.eq_ignore_ascii_case("FINDLASTELEMENT") {
                    let last = name.eq_ignore_ascii_case("FINDLASTELEMENT");
                    return self.eval_find_element(call_idx, &name, last, depth);
                }
                if name.eq_ignore_ascii_case("SUMARRAY") {
                    return self.eval_sum_array(call_idx, depth);
                }
                if name.eq_ignore_ascii_case("CMATCH") {
                    return self.eval_cmatch(call_idx, depth);
                }
                // [W25-L2] 非角色整数数组极值（Kotlin VarMethods.kt:208-211）。
                if name.eq_ignore_ascii_case("MAXARRAY") {
                    return self.eval_int_array_extreme(call_idx, depth, "MAXARRAY", true);
                }
                if name.eq_ignore_ascii_case("MINARRAY") {
                    return self.eval_int_array_extreme(call_idx, depth, "MINARRAY", false);
                }
                // [W25-L2] 角色整数数组折叠（Kotlin VarMethods.kt:203/209/211）。
                if name.eq_ignore_ascii_case("SUMCARRAY") {
                    return self.eval_chara_int_fold(
                        call_idx,
                        depth,
                        "SUMCARRAY",
                        array_fold::ArrayFold::Sum,
                    );
                }
                if name.eq_ignore_ascii_case("MAXCARRAY") {
                    return self.eval_chara_int_fold(
                        call_idx,
                        depth,
                        "MAXCARRAY",
                        array_fold::ArrayFold::Max,
                    );
                }
                if name.eq_ignore_ascii_case("MINCARRAY") {
                    return self.eval_chara_int_fold(
                        call_idx,
                        depth,
                        "MINCARRAY",
                        array_fold::ArrayFold::Min,
                    );
                }
                // [W25-L2] 非角色数组相等计数（Kotlin VarMethods.kt:205；CMATCH 角色支已在上方）。
                if name.eq_ignore_ascii_case("MATCH") {
                    return self.eval_match_array(call_idx, depth);
                }
                // [W25-L2] 区间右开计数（Kotlin VarMethods.kt:219-220）。
                if name.eq_ignore_ascii_case("INRANGEARRAY") {
                    return self.eval_inrange_count(call_idx, depth, "INRANGEARRAY", false);
                }
                if name.eq_ignore_ascii_case("INRANGECARRAY") {
                    return self.eval_inrange_count(call_idx, depth, "INRANGECARRAY", true);
                }
                // [W25-L2] 字符串/整数数组拼接（Kotlin VarMethods.kt:276）。
                if name.eq_ignore_ascii_case("STRJOIN") {
                    return self.eval_str_join(call_idx, depth);
                }
                // [W26-L2] ARRAYMSORT / ARRAYMSORTEX（Kotlin fn/VarWriteMethods.kt:194-232）。
                if name.eq_ignore_ascii_case("ARRAYMSORT")
                    || name.eq_ignore_ascii_case("ARRAYMSORTEX")
                {
                    let ex = name.eq_ignore_ascii_case("ARRAYMSORTEX");
                    return self.eval_array_msort_call(call_idx, depth, ex);
                }
                // [W26-L2] STRFORM 运行期表单串（Kotlin fn/PureMethods.kt:1811-1835）。
                if name.eq_ignore_ascii_case("STRFORM") {
                    return self.eval_strform_call(call_idx, depth);
                }
                // [W25-L2] HTML 字符串族（Kotlin HtmlMethods.kt:102-159）。
                if name.eq_ignore_ascii_case("HTML_STRINGLEN") {
                    return self.eval_html_string_len(call_idx, depth);
                }
                if name.eq_ignore_ascii_case("HTML_SUBSTRING") {
                    return self.eval_html_substring(call_idx, depth);
                }
                if name.eq_ignore_ascii_case("HTML_STRINGLINES") {
                    return self.eval_html_string_lines(call_idx, depth);
                }
                if name.eq_ignore_ascii_case("HTML_ESCAPE") {
                    return self.eval_html_escape(call_idx, depth);
                }
                if name.eq_ignore_ascii_case("HTML_TOPLAINTEXT") {
                    return self.eval_html_toplaintext(call_idx, depth);
                }
                // [W25-L2] 正则匹配计数 + RESULT/RESULTS/Ref 回写（Kotlin PureMethods.kt:1166-1264）。
                if name.eq_ignore_ascii_case("REGEXPMATCH") {
                    return self.eval_regexp_match(call_idx, depth);
                }
                // [W22-L2] FINDCHARA/FINDLASTCHARA：首参为角色变量引用，ref-aware 扫描
                // （C# VariableEvaluator.cs:1469-1549；Kotlin VarMethods.kt:750-782）。
                if name.eq_ignore_ascii_case("FINDCHARA")
                    || name.eq_ignore_ascii_case("FINDLASTCHARA")
                {
                    let last = name.eq_ignore_ascii_case("FINDLASTCHARA");
                    return self.eval_find_chara_compiled(call_idx, &name, last, depth);
                }
                // [W28-L2] L3 ref-aware 通道：DT_*_REF / ENUM* / ISDEFINED 经 exec
                // store-backed 端口直调 builtins（保留目标数组 VarRef 身份，绕过值参求值）。
                if let Some(v) = crate::variable_slots::eval_ref_stateful(self, &name, call_idx)? {
                    return Ok(v);
                }
                let stateful_ready = rusera_vm_builtins::stateful::handler_group(id).is_some()
                    && rusera_vm_builtins::stateful::is_implemented(id)
                    && self.host.is_some();
                if stateful_ready {
                    let mut args: Vec<Option<Value>> = Vec::with_capacity(call.arg_len as usize);
                    for i in 0..call.arg_len {
                        let e = self.image().call_arg(call.arg_start + i);
                        if e == NO_EXPR {
                            args.push(None);
                            continue;
                        }
                        if e >= self.image().expr_count() {
                            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "expr index out of range"));
                        }
                        args.push(Some(self.eval(e, depth)?));
                    }
                    let source_line = self.current_source_line();
                    let Some(host) = self.host.as_mut() else {
                        return Err(self.exec_error(ExecErrorKind::Internal, "host missing after check"));
                    };
                    let out = host.invoke_stateful_named_at(&name, &args, source_line);
                    if name.eq_ignore_ascii_case("HTML_POPPRINTINGSTR") {
                        self.discard_pending_console_chunks();
                    }
                    return out;
                }
                rusera_vm_builtins::invoke_named(&name, &[])
            }
            // 3. 未定义函数：CodeEE「未定义的函数 {name}」。
            None => rusera_vm_builtins::invoke_named(&name, &[]),
        }
    }

    /// Pure 内建结构化警告的唯一 exec 出口。系统行不占脚本打印/字符串预算，
    /// 不受 `SKIPDISP` 门控；与错误行一样以未计费块记入 `console_delta`，并经既有的
    /// `ConsolePrintKind::Error` 端口让 HostConsole 落独立 plain line（默认样式）。
    fn emit_pure_warning(&mut self, warning: rusera_vm_builtins::PureWarning) {
        let rusera_vm_builtins::PureWarning::UnicodeControl { code } = warning;
        let line = self.current_source_line();
        let body = format!(
            "UNICODE函数: 传入了控制字符对应的值(0x{code:X})"
        );
        // FlatStmtSource 当前只携带行号、无源文件显示名；已知行号时保留原版
        // 「注意: …第N行: …」定位，行号未知（-1，内存镜像/未接线）走原版无前缀正文。
        let message = if line >= 0 {
            format!("注意: 第{line}行: {body}")
        } else {
            body
        };
        self.emit_system_warning_line(&message);
    }

    fn emit_system_warning_line(&mut self, message: &str) {
        let seq = self.next_seq;
        self.next_seq += 1;
        let text_chunk = ConsoleChunk {
            seq,
            kind: PrintKind::Text,
            text: ErbStr::from_str(message),
            fore: None,
            back: None,
            text_bg: None,
            font_style: 0,
            font_face: ErbStr::empty(),
            alignment: 0,
        };
        self.retain_console_chunk(text_chunk, false);
        let seq = self.next_seq;
        self.next_seq += 1;
        let newline_chunk = ConsoleChunk {
            seq,
            kind: PrintKind::Newline,
            text: ErbStr::empty(),
            fore: None,
            back: None,
            text_bg: None,
            font_style: 0,
            font_face: ErbStr::empty(),
            alignment: 0,
        };
        self.retain_console_chunk(newline_chunk, false);
        if let Some(host) = self.host.as_mut() {
            use rusera_vm_ports::host_state::{ConsolePort, ConsolePrintKind};
            host.console_mut().console_emit_chunk(
                ConsolePrintKind::Error,
                message,
                None,
                None,
                0,
                "",
                None,
                "",
            );
        }
    }

    // -----------------------------------------------------------------------
    // [rall-l4] 整数快路径：无副作用的「仅整数」子通道
    // -----------------------------------------------------------------------
    //
    // 动机（实测）：整语句 46.9 ns 里，叶节点求值占 19.8 ns —— 根因是 `eval_inner`
    // 一个函数承载 60+ 种表达式形态（栈帧大、每次返回 `Result<Value, ErbError>` 56 B）。
    // 生产表达式绝大多数是整数四则/比较，单独一条「返回 `Result<i64, ()>`、函数体小」
    // 的通道能把每节点压到个位数 ns。
    //
    // 不变量（回落安全性的全部依据）：
    // 1. 本通道**不改任何可观测状态** —— `overflow_warnings` / 字符串记账 / 挂起控制台
    //    片段一律不碰；溢出、除零、`INT_MIN / -1`、Real/Str 混入、动态变量、函数调用、
    //    深度超限全部 `Err(())` 回落既有 `eval_value` 通道，由慢通道记账/报错**恰好一次**。
    // 2. 顺序与慢通道逐字一致（`AND/OR/NAND/NOR` 的短路次序、`DIV/MOD` 的除零先行判定）。
    // 3. 在快通道覆盖的形态上取值与慢通道完全相同：`ADD/SUB/MUL` 用 `checked_*`，
    //    `None` 即回落（慢通道饱和并记一次溢出告警），`DIV/MOD` 用与慢通道同一算式。
    /// 整数快路径入口：`Ok(v)` = 纯整数子表达式求值结果；`Err(())` = 形态不受支持，
    /// 调用方原样回落慢通道（错误面/记账面与不优化时逐字相同）。
    #[inline]
    pub(crate) fn eval_int_fast(&mut self, e: ExprIdx, depth: u32, max_depth: u32) -> Result<i64, ()> {
        // 结构：叶子全部内联在本函数（`#[inline]`），运算符节点交给 `eval_int_node` 递归。
        // 这样「1 个双目节点 + 2 个叶子」从 4 次调用压到 1 次；实测每节点 ~3 ns → ~1 ns。
        // 深度语义：`depth` = 本节点深度；子节点一律 `depth + 1`，闸门在入口判一次。
        if depth >= max_depth || e >= self.image().expr_count() {
            return Err(());
        }
        let rec = self.image().expr(e);
        self.eval_int_fast_rec(rec, depth, max_depth)
    }

    /// 叶子快速求值（非递归、内联进运算符节点）：返回 None 表示需要走运算符/慢速节点。
    #[inline(always)]
    fn eval_int_leaf(&mut self, rec: ExprRec) -> Option<Result<i64, ()>> {
        match rec.kind {
            EXPR_INT => Some(Ok(self.image().expr_const(rec.a))),
            // 与 `read_int_var` 的 `GlobalInt` 臂同判据（越界即回落慢通道报错）。
            EXPR_GLOBAL_INT => {
                // RESULT/COUNT 保留槽有代理/权威镜像，快速通道保持无副作用契约：回落慢通道。
                let a = rec.a;
                if a < self.getvar_result_slots_cache {
                    return Some(Err(()));
                }
                let count_base = self.getvar_count_base_cache;
                let count_slots = self.getvar_count_slots_cache;
                if count_slots > 0 && a >= count_base && a - count_base < count_slots {
                    return Some(Err(()));
                }
                Some(self.globals_int.get(a as usize).copied().ok_or(()))
            }
            EXPR_LOCAL_INT => Some(self.local_int_direct(rec.a).ok_or(())),
            EXPR_ARG_INT => Some(self.arg_int_direct(rec.a).ok_or(())),
            EXPR_SYSTEM_COUNT => Some(Ok(self.repeat_count)),
            // 系统整数变量读：与慢通道共用 `read_sys_int`（含 RESULT/COUNT 镜像副作用；
            // 失败路径无状态变更，回落慢通道只为保持逐字相同的错误/诊断面）。
            EXPR_SYS_INT => Some(self.read_sys_int(rec.a).map_err(|_| ())),
            EXPR_DYN_INT => {
                // 下标全为无副作用叶子才走快通道：失败回落慢通道重算不会重复任何副作用。
                if !self.dyn_index_leaf_pure(rec.a) {
                    return Some(Err(()));
                }
                let (v, _tail) = match self.resolve_dyn_var(rec.a) {
                    Ok(x) => x,
                    Err(_) => return Some(Err(())),
                };
                Some(self.read_int_var(v).map_err(|_| ()))
            }
            _ => None,
        }
    }

    /// 已取出 `ExprRec` 的快速求值（`assign` 顶层已判过范围，免重复取记录）。
    #[inline]
    fn eval_int_fast_rec(&mut self, rec: ExprRec, depth: u32, max_depth: u32) -> Result<i64, ()> {
        if depth >= max_depth {
            return Err(());
        }
        if let Some(r) = self.eval_int_leaf(rec) {
            return r;
        }
        self.eval_int_node(rec, depth, max_depth)
    }

    /// 运算符子节点快速入口：叶子内联求值，运算符才递归。
    #[inline]
    fn eval_int_child(&mut self, e: ExprIdx, depth: u32, max_depth: u32) -> Result<i64, ()> {
        if depth >= max_depth || e >= self.image().expr_count() {
            return Err(());
        }
        let rec = self.image().expr(e);
        if let Some(r) = self.eval_int_leaf(rec) {
            return r;
        }
        self.eval_int_node(rec, depth, max_depth)
    }

    /// 运算符节点递归体：只在叶子判据未命中时进入（本节点深度已由入口判定）。
    fn eval_int_node(&mut self, rec: ExprRec, depth: u32, max_depth: u32) -> Result<i64, ()> {
        match rec.kind {
            EXPR_ADD | EXPR_SAFE_ADD => {
                let a = self.eval_int_child(rec.a, depth + 1, max_depth)?;
                let b = self.eval_int_child(rec.b, depth + 1, max_depth)?;
                a.checked_add(b).ok_or(())
            }
            EXPR_SUB | EXPR_SAFE_SUB => {
                let a = self.eval_int_child(rec.a, depth + 1, max_depth)?;
                let b = self.eval_int_child(rec.b, depth + 1, max_depth)?;
                a.checked_sub(b).ok_or(())
            }
            EXPR_MUL | EXPR_SAFE_MUL => {
                let a = self.eval_int_child(rec.a, depth + 1, max_depth)?;
                let b = self.eval_int_child(rec.b, depth + 1, max_depth)?;
                a.checked_mul(b).ok_or(())
            }
            EXPR_DIV | EXPR_SAFE_DIV => {
                let a = self.eval_int_child(rec.a, depth + 1, max_depth)?;
                let b = self.eval_int_child(rec.b, depth + 1, max_depth)?;
                // 除零（慢通道记溢出告警后返回 0）与 `INT_MIN / -1`（慢通道报错）都回落。
                if b == 0 || (a == i64::MIN && b == -1) {
                    return Err(());
                }
                Ok(a / b)
            }
            EXPR_MOD | EXPR_SAFE_MOD => {
                let a = self.eval_int_child(rec.a, depth + 1, max_depth)?;
                let b = self.eval_int_child(rec.b, depth + 1, max_depth)?;
                if b == 0 {
                    return Err(());
                }
                Ok(a.wrapping_rem(b))
            }
            EXPR_NEG | EXPR_SAFE_NEG => {
                let a = self.eval_int_child(rec.a, depth + 1, max_depth)?;
                a.checked_neg().ok_or(())
            }
            EXPR_EQ | EXPR_NE | EXPR_LT | EXPR_LE | EXPR_GT | EXPR_GE => {
                let ne = self.image().expr_count();
                let mut tried_fast_str = false;
                let mut pair: Option<(ExprRec, ExprRec)> = None;
                if rec.a < ne && rec.b < ne {
                    let ra = self.image().expr(rec.a);
                    let rb = self.image().expr(rec.b);
                    #[inline(always)]
                    fn int_leaf_kind(k: u8) -> bool {
                        matches!(
                            k,
                            EXPR_INT
                                | EXPR_LOCAL_INT
                                | EXPR_ARG_INT
                                | EXPR_GLOBAL_INT
                                | EXPR_SYSTEM_COUNT
                        )
                    }
                    // 双整数叶子比较：一次读记录直接取值比较，跳过子节点入口与重复查表。
                    if int_leaf_kind(ra.kind) && int_leaf_kind(rb.kind) {
                        if let (Some(Ok(a)), Some(Ok(b))) =
                            (self.eval_int_leaf(ra), self.eval_int_leaf(rb))
                        {
                            let r = match rec.kind {
                                EXPR_EQ => a == b,
                                EXPR_NE => a != b,
                                EXPR_LT => a < b,
                                EXPR_LE => a <= b,
                                EXPR_GT => a > b,
                                _ => a >= b,
                            };
                            return Ok(if r { 1 } else { 0 });
                        }
                    }
                    #[inline(always)]
                    fn str_kind(k: u8) -> bool {
                        matches!(
                            k,
                            EXPR_STR
                                | EXPR_LOCAL_STR
                                | EXPR_ARG_STR
                                | EXPR_GLOBAL_STR
                                | EXPR_DYN_STR
                                | EXPR_SYS_STR
                                | EXPR_FORM
                        )
                    }
                    if str_kind(ra.kind) || str_kind(rb.kind) {
                        tried_fast_str = true;
                        if let (Some(la), Some(lb)) =
                            (self.fast_str_loc_rec(ra), self.fast_str_loc_rec(rb))
                        {
                            if let Some(v) = self.compare_fast_strs(rec.kind, la, lb) {
                                return v;
                            }
                        }
                    }
                    pair = Some((ra, rb));
                }
                let a_res = self.eval_int_child(rec.a, depth + 1, max_depth);
                let b_res = self.eval_int_child(rec.b, depth + 1, max_depth);
                if let (Ok(a), Ok(b)) = (a_res, b_res) {
                    let r = match rec.kind {
                        EXPR_EQ => a == b,
                        EXPR_NE => a != b,
                        EXPR_LT => a < b,
                        EXPR_LE => a <= b,
                        EXPR_GT => a > b,
                        _ => a >= b,
                    };
                    return Ok(if r { 1 } else { 0 });
                }
                // 字符串叶子/模板叶子（含无副作用动态下标）比较：逐格地图判定
                // `CURRENT_STR == ""` / `COLORCOLUMNS:COLUMN == "def"` 是最高频条件之一，
                // 直接按 UTF-16 单元字典序比较，避免构造两边 `Value` 与慢通道包装。
                // 先走零克隆借用路径（局部/实参/全局/字面量/纯动态下标），失败再回落克隆路径。
                if !tried_fast_str {
                    if let Some((ra, rb)) = pair {
                        if let (Some(la), Some(lb)) =
                            (self.fast_str_loc_rec(ra), self.fast_str_loc_rec(rb))
                        {
                            if let Some(v) = self.compare_fast_strs(rec.kind, la, lb) {
                                return v;
                            }
                        }
                    }
                }
                let sa = self.try_eval_str_leaf(rec.a).ok().flatten();
                let sb = self.try_eval_str_leaf(rec.b).ok().flatten();
                if let (Some(sa), Some(sb)) = (sa, sb) {
                    let ord = sa.units().cmp(sb.units());
                    let r = match rec.kind {
                        EXPR_EQ => ord == std::cmp::Ordering::Equal,
                        EXPR_NE => ord != std::cmp::Ordering::Equal,
                        EXPR_LT => ord == std::cmp::Ordering::Less,
                        EXPR_LE => ord != std::cmp::Ordering::Greater,
                        EXPR_GT => ord == std::cmp::Ordering::Greater,
                        _ => ord != std::cmp::Ordering::Less,
                    };
                    return Ok(if r { 1 } else { 0 });
                }
                Err(())
            }
            EXPR_NOT => {
                let a = self.eval_int_child(rec.a, depth + 1, max_depth)?;
                Ok(if a != 0 { 0 } else { 1 })
            }
            EXPR_AND | EXPR_NAND => {
                let a = self.eval_int_child(rec.a, depth + 1, max_depth)?;
                // 短路次序与慢通道一致：a 已定则不求 b。
                if a == 0 {
                    return Ok(if rec.kind == EXPR_AND { 0 } else { 1 });
                }
                let b = self.eval_int_child(rec.b, depth + 1, max_depth)?;
                let t = b != 0;
                Ok(if rec.kind == EXPR_AND {
                    if t { 1 } else { 0 }
                } else if t {
                    0
                } else {
                    1
                })
            }
            EXPR_OR | EXPR_NOR => {
                let a = self.eval_int_child(rec.a, depth + 1, max_depth)?;
                if a != 0 {
                    return Ok(if rec.kind == EXPR_OR { 1 } else { 0 });
                }
                let b = self.eval_int_child(rec.b, depth + 1, max_depth)?;
                let t = b != 0;
                Ok(if rec.kind == EXPR_OR {
                    if t { 1 } else { 0 }
                } else if t {
                    0
                } else {
                    1
                })
            }
            EXPR_XOR => {
                let a = self.eval_int_child(rec.a, depth + 1, max_depth)?;
                let b = self.eval_int_child(rec.b, depth + 1, max_depth)?;
                Ok(if (a != 0) ^ (b != 0) { 1 } else { 0 })
            }
            _ => Err(()),
        }
    }

    pub(crate) fn eval_int(&mut self, e: ExprIdx) -> Result<i64, ErbError> {
        let max = self.max_expr_depth();
        if let Ok(v) = self.eval_int_fast(e, 0, max) {
            return Ok(v);
        }
        let v = self.eval_value(e)?;
        value_to_i64(&v)
            .ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "numeric expression expected"))
    }

    /// 数值表达式 → 整型，按 C# `SingleFloatTerm.GetIntValue`（`Term.cs:121-124`，`(long)fValue`）
    /// 对 Real 截断（Kotlin `float.toLong()` 同口径）；Str 报 InvalidOperand。
    pub(crate) fn eval_int_trunc(&mut self, e: ExprIdx) -> Result<i64, ErbError> {
        self.eval_int(e)
    }

    #[inline]
    pub(crate) fn eval_bool(&mut self, e: ExprIdx) -> Result<bool, ErbError> {
        let max = self.max_expr_depth();
        if let Ok(v) = self.eval_int_fast(e, 0, max) {
            return Ok(v != 0);
        }
        let v = self.eval_value(e)?;
        match truthy(&v) {
            Some(b) => Ok(b),
            None => Err(self.exec_error(ExecErrorKind::InvalidOperand, "condition must be numeric")),
        }
    }

    /// 连续表达式参数区（arg_start 起 arg_len 个 expr id）。
    pub(crate) fn eval_args(&mut self, arg_start: u16, arg_len: u16) -> Result<Vec<Value>, ErbError> {
        let mut out = Vec::with_capacity(arg_len as usize);
        for i in 0..arg_len as u32 {
            let idx = arg_start as u32 + i;
            out.push(self.eval_value(idx)?);
        }
        Ok(out)
    }


    /// CVARSET：把角色变量 `dst` 在角色区间 [start, end) 上批量置为值。
    /// 语义锚：Kotlin StatementExecutor.kt:2259-2333 execCVarSetFlat；
    /// 复用 `varset_recs[rec]`：dst=Sys 引用（rank=1 时 sys_ref 参数即元素下标表达式）或
    /// 用户 CHARADATA 全局的 `GlobalInt/GlobalStr(base)`（见 `cvar_set_global_chara`）、
    /// rank=0/1 是否带元素下标、len=标量目标时求值并丢弃的下标表达式（系统目标）或
    /// 元素下标表达式（全局目标，lower_stmt 同名段）。
    pub(crate) fn cvar_set(&mut self, rec_id: u32) -> Result<(), ErbError> {
        let Some(rec) = self.image().varset_rec(rec_id) else {
            return Err(self.exec_error(ExecErrorKind::Internal, "cvar set record missing"));
        };
        if rec.name_sid >= self.image().string_count() {
            return Err(self.exec_error(ExecErrorKind::Internal, "cvar set name out of range"));
        }
        let name = String::from_utf16_lossy(self.image().string(rec.name_sid));
        if matches!(rec.dst, VarRef::GlobalInt(_) | VarRef::GlobalStr(_)) {
            return self.cvar_set_global_chara(rec, &name);
        }
        let Some(id) = self.sys.resolve(&name) else {
            return Err(self.code_error(&format!("未定义的变量 {name}")));
        };
        let Some(def) = self.sys.def(id) else {
            return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
        };
        let dname = def.name.clone();
        let dtyp = def.typ;
        let is_chara = def.is_chara();
        let elem_count = def.elem_count() as i64;
        let has_element = rec.rank != 0;

        // 下标项按 Kotlin 语义总是求值（0 维目标只取副作用）。
        let elem = if has_element {
            let sys_id = match rec.dst {
                VarRef::SysInt(r) | VarRef::SysStr(r) => r,
                _ => {
                    return Err(self.exec_error(
                        ExecErrorKind::Internal,
                        "cvar set destination is not a system variable reference",
                    ))
                }
            };
            let (_, idx) = self.sys_ref(sys_id)?;
            if idx.len() != 1 {
                return Err(self.code_error(&format!(
                    "角色数组变量\"{dname}\"的第2参数超出数组范围"
                )));
            }
            idx[0]
        } else {
            if rec.len != NO_EXPR {
                let _ = self.eval_value(rec.len)?;
            }
            0
        };

        let (start, end, chara_num) = self.eval_cvar_range(&rec)?;
        if !is_chara {
            return Err(self.code_error("CVARSET命令使用了一个非角色变量"));
        }
        let is_str = matches!(dtyp, VarType::Str);
        let int_value = if is_str {
            0
        } else if rec.term != NO_EXPR {
            let v = self.eval_value(rec.term)?;
            int_of(&v).ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "int operand expected"))?
        } else {
            0
        };
        let str_value = if is_str {
            if rec.term != NO_EXPR {
                match self.eval_value(rec.term)? {
                    Value::Str(s) => s,
                    _ => return Err(self.exec_error(ExecErrorKind::InvalidOperand, "str operand expected")),
                }
            } else {
                ErbStr::empty()
            }
        } else {
            ErbStr::empty()
        };
        if chara_num == 0 {
            return Ok(());
        }
        if has_element && (elem < 0 || elem >= elem_count) {
            return Err(self.code_error(&format!(
                "角色数组变量\"{dname}\"的第2参数({elem})超出数组范围"
            )));
        }
        for c in start..end {
            let indices: Vec<i64> = if has_element { vec![c, elem] } else { vec![c] };
            if is_str {
                self.sys.write_str(id, &indices, str_value.clone())?;
            } else {
                self.write_int_sys_def(id, &indices, int_value)?;
            }
        }
        Ok(())
    }

    /// CVARSET 的用户 CHARADATA 全局目标（`#DIM CHARADATA X[,n]`，降级见
    /// `lower_stmt.rs` 同名段）：`dst` = `GlobalInt/GlobalStr(base)`（角色 0、元素 0 的平铺槽），
    /// 角色步长 = 声明维乘积（标量 CHARADATA 为 1），写地址 `base + c * stride + elem`，
    /// 与 `lower_expr.rs` 的 `[chara, 声明维…]` 行主序展平一致。
    /// 语义锚：Kotlin `StatementExecutor.kt:2259-2333`（execCVarSetFlat 经
    /// `VariableStore.writeInt/Str(name, [c, elem])` 落到角色变量）；
    /// C# `FunctionIdentifier.cs:1671-1732`。
    fn cvar_set_global_chara(&mut self, rec: VarSetRec, name: &str) -> Result<(), ErbError> {
        let (base_slot, is_str, dst_ok) = match rec.dst {
            VarRef::GlobalInt(slot) if !rec.is_str => (slot, false, true),
            VarRef::GlobalStr(slot) if rec.is_str => (slot, true, true),
            _ => (0, rec.is_str, false),
        };
        if !dst_ok {
            return Err(self.exec_error(
                ExecErrorKind::Internal,
                "cvar set global destination kind mismatch",
            ));
        }
        let fn_id = self.frames.last().map(|f| f.fn_id).unwrap_or(u32::MAX);
        let stride: u32 = match self.image().named_user_var(name, fn_id) {
            NamedVarLookup::Found(nv) if nv.base == base_slot && nv.is_str == is_str => {
                let mut stride: u64 = 1;
                for i in 0..nv.rank as usize {
                    stride = stride.saturating_mul(nv.dims.get(i).copied().unwrap_or(0) as u64);
                }
                if stride == 0 || stride > u32::MAX as u64 {
                    return Err(self.code_error(&format!(
                        "CVARSET命令使用了一个非角色变量"
                    )));
                }
                stride as u32
            }
            _ => return Err(self.code_error("CVARSET命令使用了一个非角色变量")),
        };
        let has_element = rec.rank != 0;
        // 下标项按 Kotlin 语义总是求值（0 维目标只取副作用）。
        let elem = if has_element {
            let v = self.eval_value(rec.len)?;
            int_of(&v).ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "int operand expected"))?
        } else {
            if rec.len != NO_EXPR {
                let _ = self.eval_value(rec.len)?;
            }
            0
        };
        let (start, end, chara_num) = self.eval_cvar_range(&rec)?;
        let int_value = if is_str {
            0
        } else if rec.term != NO_EXPR {
            let v = self.eval_value(rec.term)?;
            int_of(&v).ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "int operand expected"))?
        } else {
            0
        };
        let str_value = if is_str {
            if rec.term != NO_EXPR {
                match self.eval_value(rec.term)? {
                    Value::Str(s) => s,
                    _ => return Err(self.exec_error(ExecErrorKind::InvalidOperand, "str operand expected")),
                }
            } else {
                ErbStr::empty()
            }
        } else {
            ErbStr::empty()
        };
        if chara_num == 0 {
            return Ok(());
        }
        if has_element && (elem < 0 || elem as u64 >= stride as u64) {
            return Err(self.code_error(&format!(
                "角色数组变量\"{name}\"的第2参数({elem})超出数组范围"
            )));
        }
        let stride_i = stride as i64;
        for c in start..end {
            let off = c
                .checked_mul(stride_i)
                .and_then(|v| v.checked_add(elem))
                .and_then(|v| u32::try_from(v).ok())
                .and_then(|v| base_slot.checked_add(v))
                .ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "cvar set slot overflow"))?;
            if is_str {
                self.write_str_var(VarRef::GlobalStr(off), str_value.clone())?;
            } else {
                self.write_int_var(VarRef::GlobalInt(off), int_value)?;
            }
        }
        Ok(())
    }

    /// CVARSET 的 [start, end) 角色区间求值与校验（两条目标路径共用）。
    /// 返回值 `(start, end, active_chara_count)`；start/end 颠倒时已交换。
    /// 文案锚：Kotlin `StatementExecutor.kt:2294-2310`（含第 5 参报错里打印 start 的原版口径）。
    fn eval_cvar_range(&mut self, rec: &VarSetRec) -> Result<(i64, i64, i64), ErbError> {
        let chara_num = self.sys.store().active_chara_count() as i64;
        let mut start = 0i64;
        if rec.start != NO_EXPR {
            let v = self.eval_value(rec.start)?;
            start = int_of(&v).ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "int operand expected"))?;
            if start < 0 || start >= chara_num {
                return Err(self.code_error(&format!("CVARSET命令的第4参数({start})超出角色范围")));
            }
        }
        let mut end = chara_num;
        if rec.end != NO_EXPR {
            let v = self.eval_value(rec.end)?;
            end = int_of(&v).ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "int operand expected"))?;
            if end < 0 || end > chara_num {
                // 与 Kotlin 同文案：括号里是 start（原版 bug）。
                return Err(self.code_error(&format!("CVARSET命令的第5参数({start})超出角色范围")));
            }
        }
        if start > end {
            std::mem::swap(&mut start, &mut end);
        }
        Ok((start, end, chara_num))
    }

    /// 整型目标写一个已求值的右值（与慢通道匹配臂逐项同口径：Int 直写、Real 向零截断、
    /// Str 报类型不匹配）。供 assign 的 EXPR_FUNC_CALL 快路径复用，保证函数只求值一次。
    /// 字符串写快通道包装：失败回落完整路径（错误/REF/CONST/系统槽语义不变）。
    #[inline(always)]
    fn write_str_auto(&mut self, dst: VarRef, s: ErbStr) -> Result<(), ErbError> {
        match self.write_str_var_fast(dst, s) {
            Ok(()) => Ok(()),
            Err(s) => self.write_str_var(dst, s),
        }
    }

    pub(crate) fn assign_int_value(&mut self, dst: VarRef, v: Value) -> Result<(), ErbError> {
        match v {
            Value::Int(x) => {
                if self.write_int_var_fast(dst, x) {
                    Ok(())
                } else {
                    self.write_int_var(dst, x)
                }
            }
            Value::Real(r) => {
                let x = double_to_long(r.0.trunc());
                if self.write_int_var_fast(dst, x) {
                    Ok(())
                } else {
                    self.write_int_var(dst, x)
                }
            }
            Value::Str(_) => Err(self.exec_error(ExecErrorKind::InvalidOperand, "assignment type mismatch")),
        }
    }

    /// 赋值入口（热路径）：整数目标 + 纯整数右值在此内联完成，避免大函数调用与
    /// 二次分流；其余形态转 `assign_int_other`/`assign_general` 保持完整语义。
    #[inline]
    pub(crate) fn assign(&mut self, dst: VarRef, expr: ExprIdx) -> Result<(), ErbError> {
        if matches!(
            dst,
            VarRef::LocalInt(_)
                | VarRef::ArgInt(_)
                | VarRef::GlobalInt(_)
                | VarRef::SysInt(_)
                | VarRef::DynInt(_)
        ) {
            if expr < self.image().expr_count() {
                let max = self.max_expr_depth();
                if max > 0 {
                    let root_rec = self.image().expr(expr);
                    // 直叶右值融合：常量/局部/实参/全局/循环计数读 + 直写槽一次完成，
                    // 跳过递归值通道的重复记录读取与分支。
                    let simple = match root_rec.kind {
                        EXPR_INT => Some(self.image().expr_const(root_rec.a)),
                        EXPR_LOCAL_INT => self.local_int_direct(root_rec.a),
                        EXPR_ARG_INT => self.arg_int_direct(root_rec.a),
                        EXPR_GLOBAL_INT => {
                            let a = root_rec.a;
                            let result_slots = self.getvar_result_slots_cache;
                            let count_base = self.getvar_count_base_cache;
                            let count_slots = self.getvar_count_slots_cache;
                            if (result_slots > 0 && a < result_slots)
                                || (count_slots > 0 && a >= count_base && a - count_base < count_slots)
                            {
                                None
                            } else {
                                self.globals_int.get(a as usize).copied()
                            }
                        }
                        EXPR_SYSTEM_COUNT => Some(self.repeat_count),
                        _ => None,
                    };
                    if let Some(v) = simple {
                        if self.write_int_var_fast(dst, v) {
                            return Ok(());
                        }
                        return self.write_int_var(dst, v);
                    }
                    if root_rec.kind == EXPR_FUNC_CALL {
                        let mut depth = 1u32;
                        let v = self.eval_func_call(root_rec.a, &mut depth)?;
                        return self.assign_int_value(dst, v);
                    }
                    let leaf_root = matches!(
                        root_rec.kind,
                        EXPR_INT
                            | EXPR_LOCAL_INT
                            | EXPR_ARG_INT
                            | EXPR_GLOBAL_INT
                            | EXPR_SYSTEM_COUNT
                            | EXPR_SYS_INT
                            | EXPR_DYN_INT
                    );
                    let fast = if leaf_root {
                        self.eval_int_fast_rec(root_rec, 0, max)
                    } else {
                        self.eval_int_node(root_rec, 0, max)
                    };
                    if let Ok(v) = fast {
                        if self.write_int_var_fast(dst, v) {
                            return Ok(());
                        }
                        return self.write_int_var(dst, v);
                    }
                    return self.assign_int_other(dst, expr, root_rec, max);
                }
            }
        }
        self.assign_general(dst, expr)
    }

    fn assign_int_other(
        &mut self,
        dst: VarRef,
        expr: ExprIdx,
        root_rec: ExprRec,
        max: u32,
    ) -> Result<(), ErbError> {
        if max > 0 {
            // 右值是函数调用（纯内建或用户函数）：只求值一次并直接落槽，避免
            // `eval_int_fast` 失败后慢通道再包一层 `eval`/`Value`。
            if root_rec.kind == EXPR_FUNC_CALL {
                let mut depth = 1u32;
                let v = self.eval_func_call(root_rec.a, &mut depth)?;
                return self.assign_int_value(dst, v);
            }
            // 右值是无副作用下标的动态整型变量（如 `COLORCOLUMNS:COLUMN` 的整型
            // 兄弟/局部数组元素）：解析一次后直接读槽。
            if root_rec.kind == EXPR_DYN_INT && self.dyn_index_leaf_pure(root_rec.a) {
                let (v, _tail) = self.resolve_dyn_var(root_rec.a)?;
                let x = self.read_int_var(v)?;
                return self.write_int_var(dst, x);
            }
        }
        self.assign_general(dst, expr)
    }

    fn assign_general(&mut self, dst: VarRef, expr: ExprIdx) -> Result<(), ErbError> {
        let rec_opt = if expr < self.image().expr_count() {
            Some(self.image().expr(expr))
        } else {
            None
        };
        // [perf] 字符串目标 + 字符串叶子/模板右值：直接读写字符串槽，绕过 `eval_value` 的
        // 深度包装/大 `Value` 返回与匹配；语义与下方慢通道逐项一致。
        if matches!(
            dst,
            VarRef::LocalStr(_)
                | VarRef::ArgStr(_)
                | VarRef::GlobalStr(_)
                | VarRef::SysStr(_)
                | VarRef::DynStr(_)
        ) {
            if let Some(rec) = rec_opt {
                if rec.kind == EXPR_FORM && self.max_expr_depth() > 0 {
                    let mut depth = 1u32;
                    let s = self.eval_form_str(rec.a, rec.b, &mut depth)?;
                    return self.write_str_auto(dst, s);
                }
                if let Some(s) = self.try_eval_str_leaf_rec(rec)? {
                    return self.write_str_auto(dst, s);
                }
                // 字符串右值是函数调用（如 `TEMP_TILE '= HTML_ESCAPE(CURRENT_STR)`）：
                // 只求值一次并直接落槽，省去 `eval_value` 包装。
                if rec.kind == EXPR_FUNC_CALL && self.max_expr_depth() > 0 {
                    let mut depth = 1u32;
                    let v = self.eval_func_call(rec.a, &mut depth)?;
                    return match v {
                        Value::Str(s) => self.write_str_auto(dst, s),
                        _ => Err(self.exec_error(
                            ExecErrorKind::InvalidOperand,
                            "assignment type mismatch",
                        )),
                    };
                }
                // [perf] 字符串拼接 `X = A + B`：叶子/模板直取，右值同样直取或回落 eval_value。
                if rec.kind == EXPR_STR_ADD {
                    let lrec = if rec.a < self.image().expr_count() {
                        Some(self.image().expr(rec.a))
                    } else {
                        None
                    };
                    // 自增拼接 `X += Y`（左=self）：先按原顺序读旧左值再求右值；
                    // 预算记账与 concat_strings 同口径，随后若槽仍是旧值则交出所有权原地追加，
                    // 消除 HTML 逐格拼接整行的 O(n²) 前缀复制。
                    let self_ref = match (dst, lrec) {
                        (VarRef::LocalStr(i), Some(lr)) => lr.kind == EXPR_LOCAL_STR && i == lr.a,
                        (VarRef::ArgStr(i), Some(lr)) => lr.kind == EXPR_ARG_STR && i == lr.a,
                        (VarRef::GlobalStr(i), Some(lr)) => lr.kind == EXPR_GLOBAL_STR && i == lr.a,
                        _ => false,
                    };
                    if self_ref {
                        let x = self.read_str_var(dst)?;
                        let mut depth = 1u32;
                        let yv = if let Some(y) = self.try_eval_str_operand(rec.b, &mut depth)? {
                            y
                        } else {
                            match self.eval_value(rec.b)? {
                                Value::Str(s) => s,
                                _ => {
                                    return Err(self.exec_error(
                                        ExecErrorKind::InvalidOperand,
                                        "string operands expected",
                                    ))
                                }
                            }
                        };
                        let total = (x.len_units() as usize)
                            .checked_add(yv.len_units() as usize)
                            .ok_or_else(|| {
                                self.exec_error(
                                    ExecErrorKind::InvalidOperand,
                                    "string concatenation overflow",
                                )
                            })?;
                        let total_u32 = u32::try_from(total).map_err(|_| {
                            self.exec_error(
                                ExecErrorKind::InvalidOperand,
                                "string concatenation overflow",
                            )
                        })?;
                        if total_u32 > 0 {
                            self.charge_string_bytes(rusera_vm_types::erbstr_buf_bytes(total_u32))?;
                        }
                        let _ = self.take_str_slot_if_same(dst, &x);
                        let result = x.append_cow(&yv);
                        return self.write_str_auto(dst, result);
                    }
                    let mut depth = 1u32;
                    if let Some(x) = self.try_eval_str_operand(rec.a, &mut depth)? {
                        let yv = if let Some(y) = self.try_eval_str_operand(rec.b, &mut depth)? {
                            y
                        } else {
                            match self.eval_value(rec.b)? {
                                Value::Str(s) => s,
                                _ => {
                                    return Err(self.exec_error(
                                        ExecErrorKind::InvalidOperand,
                                        "string operands expected",
                                    ))
                                }
                            }
                        };
                        let result = self.concat_strings_owned(x, &yv)?;
                        if let Value::Str(s) = result {
                            return self.write_str_auto(dst, s);
                        }
                    }
                }
            }
        }
        let v = self.eval_value(expr)?;
        match (dst, v) {
            // [W21-L5] 未绑定函数体 REF 写：无论右值类型，一律 EmptyRefVar
            // （C# VariableToken.cs:3651-3652 STR / :3505-3506 INT / :3596-3597 FLOAT）。
            (VarRef::UnboundRef, _) => Err(self.unbound_ref_error()),
            (VarRef::LocalInt(i), Value::Int(x)) => self.write_int_var(VarRef::LocalInt(i), x),
            (VarRef::LocalStr(i), Value::Str(s)) => self.write_str_var(VarRef::LocalStr(i), s),
            (VarRef::ArgInt(i), Value::Int(x)) => self.write_int_var(VarRef::ArgInt(i), x),
            (VarRef::ArgStr(i), Value::Str(s)) => self.write_str_var(VarRef::ArgStr(i), s),
            (VarRef::GlobalInt(i), Value::Int(x)) => self.write_int_var(VarRef::GlobalInt(i), x),
            (VarRef::GlobalStr(i), Value::Str(s)) => self.write_str_var(VarRef::GlobalStr(i), s),
            // W17-L4：FLOAT 右值赋给 INT 全局目标按 C# `(long)fValue` 向零截断
            // （与 dispatch.rs 位运算/SETBIT 的 Real 截断同口径）；Real 全局槽无 VarRef 变体，
            // 写经 `KernelExec::write_global_real`，不在此 assign 通道。
            (VarRef::GlobalInt(i), Value::Real(x)) => {
                self.write_int_var(VarRef::GlobalInt(i), double_to_long(x.0.trunc()))
            }
            // TIMES 等 Int←Real 赋值（C# decimal 路向零截断；Rust `as` 越界饱和）。
            (VarRef::LocalInt(i), Value::Real(x)) => {
                self.write_int_var(VarRef::LocalInt(i), double_to_long(x.0.trunc()))
            }
            (VarRef::ArgInt(i), Value::Real(x)) => {
                self.write_int_var(VarRef::ArgInt(i), double_to_long(x.0.trunc()))
            }
            (VarRef::SysInt(i), Value::Real(x)) => {
                self.write_int_var(VarRef::SysInt(i), double_to_long(x.0.trunc()))
            }
            (VarRef::DynInt(i), Value::Real(x)) => {
                self.write_int_var(VarRef::DynInt(i), double_to_long(x.0.trunc()))
            }
            (VarRef::SysInt(i), Value::Int(x)) => self.write_int_var(VarRef::SysInt(i), x),
            (VarRef::SysStr(i), Value::Str(s)) => self.write_str_var(VarRef::SysStr(i), s),
            (VarRef::DynInt(i), Value::Int(x)) => self.write_int_var(VarRef::DynInt(i), x),
            (VarRef::DynStr(i), Value::Str(s)) => self.write_str_var(VarRef::DynStr(i), s),
            // W20-L2 B5：私有 FLOAT 槽：Real 直写，Int 隐式转 f64（4.981 浮点变量赋值口径）。
            (VarRef::LocalFloat(i), Value::Real(x)) => {
                self.write_float_var(VarRef::LocalFloat(i), x.0)
            }
            (VarRef::LocalFloat(i), Value::Int(x)) => {
                self.write_float_var(VarRef::LocalFloat(i), x as f64)
            }
            // [W21-L5] 静态私有 FLOAT 进程级 REAL 槽：Real 直写，Int 隐式转 f64。
            (VarRef::GlobalReal(i), Value::Real(x)) => {
                self.write_float_var(VarRef::GlobalReal(i), x.0)
            }
            (VarRef::GlobalReal(i), Value::Int(x)) => {
                self.write_float_var(VarRef::GlobalReal(i), x as f64)
            }
            _ => Err(self.exec_error(ExecErrorKind::InvalidOperand, "assignment type mismatch")),
        }
    }

    /// SP_SET_ARRAY 批量赋值（Kotlin `StatementExecutor.kt:1704-1731` →
    /// `VariableStore.setValues`）：先逐项求值右值，再按「最后一维从 start 递增」连续写入。
    ///
    /// - 整型：`Value::Int` 直用；`Value::Real` 截断（Kotlin `intValueOf` / `(long)fValue`）；
    /// - 串型：只接受 `Value::Str`；
    /// - 平铺槽（局部/实参/全局/私有）：`SetArrayRec::room` 为最后一维一行内的剩余容量，
    ///   右值个数超过 `room` 即越行，报 `InvalidOperand`（不跨行、不越界）；
    /// - 系统变量（`SysInt`/`SysStr`）：交给 `SysVars::set_values_*` 以 store 的
    ///   `check_element` 逐项预检后写入（多维下标按最后一维递增）。
    pub(crate) fn set_array(&mut self, rec_id: u32) -> Result<(), ErbError> {
        let Some(rec) = self.image().set_array_rec(rec_id) else {
            return Err(self.exec_error(ExecErrorKind::Internal, "set array record missing"));
        };
        let len = rec.val_len as usize;
        let mut exprs: Vec<ExprIdx> = Vec::with_capacity(len.min(1 << 16));
        for i in 0..len {
            let Some(e) = self.image().set_array_val(rec.val_start + i as u32) else {
                return Err(self.exec_error(ExecErrorKind::Internal, "set array value missing"));
            };
            exprs.push(e);
        }
        // 动态下标目标：先解析为静态平铺槽（系统变量路径不变），同时取回末维运行期坐标/长度。
        let mut dyn_tail: Option<(i64, u64)> = None;
        let dst = match rec.dst {
            VarRef::DynInt(i) | VarRef::DynStr(i) => {
                let (resolved, tail) = self.resolve_dyn_var(i)?;
                dyn_tail = tail;
                resolved
            }
            other => other,
        };
        // 动态目标用运行期末维剩余容量覆盖编译期保守 room（适配器对 DynInt/DynStr 置 1），
        // 对齐 Kotlin setValues 的 lastDim=start+i 连续递增（StatementExecutor.kt:1704-1731；
        // VariableStore.kt setValues）。rank==0 或 REF 形参别名（RefElem）无末维来源时回退
        // 编译期 room，fail-closed（RefElem 在外层 match 走 InvalidOperand，不会到写循环）。
        let effective_room = match dyn_tail {
            Some((coord, last_dim)) => last_dim.saturating_sub(coord.max(0) as u64) as usize,
            None => rec.room as usize,
        };
        match dst {
            VarRef::LocalInt(_)
            | VarRef::ArgInt(_)
            | VarRef::GlobalInt(_)
            | VarRef::SysInt(_) => {
                let mut vals: Vec<i64> = Vec::with_capacity(len);
                for e in exprs {
                    match self.eval_value(e)? {
                        Value::Int(x) => vals.push(x),
                        Value::Real(r) => vals.push(double_to_long(r.0)),
                        Value::Str(_) => {
                            return Err(self.exec_error(
                                ExecErrorKind::InvalidOperand,
                                "set array integer value expected",
                            ))
                        }
                    }
                }
                if let VarRef::SysInt(srec) = dst {
                    let (name, idx) = self.sys_ref(srec)?;
                    return self.sys.set_values_int(&name, &idx, &vals);
                }
                if vals.len() > effective_room {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "set array index out of range"));
                }
                let base = dst.index();
                for (i, v) in vals.into_iter().enumerate() {
                    let idx = base.checked_add(i as u32).ok_or_else(|| {
                        self.exec_error(ExecErrorKind::InvalidOperand, "set array index out of range")
                    })?;
                    let var = match dst {
                        VarRef::LocalInt(_) => VarRef::LocalInt(idx),
                        VarRef::ArgInt(_) => VarRef::ArgInt(idx),
                        VarRef::GlobalInt(_) => VarRef::GlobalInt(idx),
                        _ => unreachable!(),
                    };
                    self.write_int_var(var, v)?;
                }
                Ok(())
            }
            VarRef::LocalStr(_)
            | VarRef::ArgStr(_)
            | VarRef::GlobalStr(_)
            | VarRef::SysStr(_) => {
                let mut vals: Vec<ErbStr> = Vec::with_capacity(len);
                for e in exprs {
                    match self.eval_value(e)? {
                        Value::Str(s) => vals.push(s),
                        _ => {
                            return Err(self.exec_error(
                                ExecErrorKind::InvalidOperand,
                                "set array string value expected",
                            ))
                        }
                    }
                }
                if let VarRef::SysStr(srec) = dst {
                    let (name, idx) = self.sys_ref(srec)?;
                    return self.sys.set_values_str(&name, &idx, &vals);
                }
                if vals.len() > effective_room {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "set array index out of range"));
                }
                let base = dst.index();
                for (i, v) in vals.into_iter().enumerate() {
                    let idx = base.checked_add(i as u32).ok_or_else(|| {
                        self.exec_error(ExecErrorKind::InvalidOperand, "set array index out of range")
                    })?;
                    let var = match dst {
                        VarRef::LocalStr(_) => VarRef::LocalStr(idx),
                        VarRef::ArgStr(_) => VarRef::ArgStr(idx),
                        VarRef::GlobalStr(_) => VarRef::GlobalStr(idx),
                        _ => unreachable!(),
                    };
                    self.write_str_var(var, v)?;
                }
                Ok(())
            }
            _ => Err(self.exec_error(ExecErrorKind::InvalidOperand, "set array dst is not a variable")),
        }
    }

    /// VARSET 端点求值：Kotlin `getIntValue(scope).toInt()`（先取 long 再截断为 Int，负值保留给上层判）。
    fn varset_endpoint(&mut self, e: ExprIdx) -> Result<i64, ErbError> {
        let v: i64 = match self.eval_value(e)? {
            Value::Int(x) => x,
            Value::Real(r) => double_to_long(r.0),
            Value::Str(_) => {
                return Err(self.exec_error(ExecErrorKind::InvalidOperand, "VARSET int argument expected"))
            }
        };
        Ok(v as i32 as i64)
    }

    /// VARSET 整值求值：Kotlin `term?.getIntValue(ctx.eval) ?: 0L`。
    fn varset_term_int(&mut self, e: ExprIdx) -> Result<i64, ErbError> {
        match self.eval_value(e)? {
            Value::Int(x) => Ok(x),
            Value::Real(r) => Ok(double_to_long(r.0)),
            Value::Str(_) => Err(self.exec_error(ExecErrorKind::InvalidOperand, "VARSET int value expected")),
        }
    }

    /// 区间端点守卫（Kotlin `VariableStore.checkRangeEndpoints`，`VariableStore.kt:2210-2217`）：
    /// 起点 ∉ [0,len] → 第 3 参数；终点 > len → 第 4 参数（终点为负由语句层先判，此处不重判）。
    fn varset_range(&self, dname: &str, len: i64, start: i64, end: i64) -> Result<(), ErbError> {
        if start < 0 || start > len {
            return Err(self.code_error(&format!(
                "VARSET命令的第3个参数({start})超出数组\"{dname}\"的范围"
            )));
        }
        if end > len {
            return Err(self.code_error(&format!(
                "VARSET命令的第4个参数({end})超出数组\"{dname}\"的范围"
            )));
        }
        Ok(())
    }

    /// VARSET 整体/区间赋值（Kotlin `StatementExecutor.kt:2195-2240` `execVarSetFlat` +
    /// `VariableStore.kt:1938-2174` `setAll/setAllStr`；C# `FunctionIdentifier.cs:1625-1669` +
    /// `VariableEvaluator.cs:119,157,180` `SetValueAll`）。
    ///
    /// - 起点缺省 0；终点缺省 = 1 维目标长度（标量按 1），2/3 维缺省 0（随后整块覆盖）；
    /// - 显式负端点 → `VARSET命令的第3/4个参数(N)超出数组"NAME"的范围`（OoRInstructionArg）；
    /// - 显式给起点且 `start > end` 时交换（只给终点为负已在上面拦住；C# :1642-1656 / Kotlin 注释 C6）；
    /// - 1 维用户变量/系统 1 维数组按 `[start,end)` 写；2/3 维忽略区间整块覆盖；
    /// - 角色变量角色位取 `idx[0]`（缺省 -1），越界文案 `角色数组变量"NAME"的第1个变量(P)超出角色登记编号的最大范围`；
    /// - 类型错/常量/不能整体赋值文案照 Kotlin（`变量 X 不是整数变量` / `是常量，不能赋值` / `不能整体赋值`）；
    /// - 伪变量（PSEUDO）：整型静默返回；字符串仅 WINDOW_TITLE 写内核标题态（`window_title`，
    ///   宿主 OS 刷新在 host 面），其余静默返回。
    /// VARSET 槽目标的整段直写快通道：LOCAL/ARG 无 REF、无 CONST 命中时一次 `fill`
    /// 完成整段赋值，省去逐元素 `write_int_var`/`write_str_var` 的重复校验与分发。
    /// 返回 false 交回逐元素路径，保持与单写路径一致的越界/CONST/REF 错误语义。
    fn varset_fill_slot_fast(
        &mut self,
        dst: VarRef,
        base: u32,
        from: u32,
        count: usize,
        is_str: bool,
        int_value: i64,
        str_value: &ErbStr,
    ) -> bool {
        if count == 0 {
            return true;
        }
        let Some(f) = self.frames.last().copied() else {
            return false;
        };
        let slot_range = |len: u32, base: u32| -> Option<(usize, usize)> {
            let s = base.checked_add(from)?;
            let e = s.checked_add(u32::try_from(count).ok()?)?;
            if e > len {
                return None;
            }
            Some((s as usize, e as usize))
        };
        match (dst, is_str) {
            (VarRef::LocalInt(_), false) => {
                if f.ref_len != 0 {
                    return false;
                }
                let Some((s, e)) = slot_range(f.int_len, base) else {
                    return false;
                };
                if s < 128 {
                    let bits = (f.const_int_lo as u128) | ((f.const_int_hi as u128) << 64);
                    let mask = if count >= 128 {
                        u128::MAX
                    } else {
                        ((1u128 << count) - 1) << s
                    };
                    if bits & mask != 0 {
                        return false;
                    }
                }
                let pc = self.image().private_const_locals(f.fn_id);
                if !pc.is_empty()
                    && pc
                        .iter()
                        .any(|&(b, l, st)| !st && (s as u32) < b.saturating_add(l) && b < e as u32)
                {
                    return false;
                }
                let start = f.int_base as usize + s;
                let Some(slice) = self.locals_int.get_mut(start..start + count) else {
                    return false;
                };
                slice.fill(int_value);
                true
            }
            (VarRef::ArgInt(_), false) => {
                let Some((s, _)) = slot_range(f.arg_int_len, base) else {
                    return false;
                };
                let start = f.arg_int_base as usize + s;
                let Some(slice) = self.args_int.get_mut(start..start + count) else {
                    return false;
                };
                slice.fill(int_value);
                true
            }
            (VarRef::LocalStr(_), true) => {
                if f.ref_len != 0 {
                    return false;
                }
                let Some((s, e)) = slot_range(f.str_len, base) else {
                    return false;
                };
                if s < 128 {
                    let bits = (f.const_str_lo as u128) | ((f.const_str_hi as u128) << 64);
                    let mask = if count >= 128 {
                        u128::MAX
                    } else {
                        ((1u128 << count) - 1) << s
                    };
                    if bits & mask != 0 {
                        return false;
                    }
                }
                let pc = self.image().private_const_locals(f.fn_id);
                if !pc.is_empty()
                    && pc
                        .iter()
                        .any(|&(b, l, st)| st && (s as u32) < b.saturating_add(l) && b < e as u32)
                {
                    return false;
                }
                let start = f.str_base as usize + s;
                let Some(slice) = self.locals_str.get_mut(start..start + count) else {
                    return false;
                };
                slice.fill(Some(str_value.clone()));
                true
            }
            (VarRef::ArgStr(_), true) => {
                let Some((s, _)) = slot_range(f.arg_str_len, base) else {
                    return false;
                };
                let start = f.arg_str_base as usize + s;
                let Some(slice) = self.args_str.get_mut(start..start + count) else {
                    return false;
                };
                slice.fill(str_value.clone());
                true
            }
            _ => false,
        }
    }

    pub(crate) fn exec_varset(&mut self, rec_id: u32) -> Result<(), ErbError> {
        let Some(rec) = self.image().varset_rec(rec_id) else {
            return Err(self.exec_error(ExecErrorKind::Internal, "varset record missing"));
        };
        // 原名只在错误文案/伪变量识别等冷分支按需解码，热路径避免每次 VARSET 一次 UTF-16→String 堆分配。
        let name_sid = rec.name_sid;
        let start_has = rec.start != NO_EXPR;
        let end_has = rec.end != NO_EXPR;

        enum VTarget {
            Slot { len: u64, rank: u32 },
            Store { sname: String, idx: Vec<i64> },
            Pseudo,
        }
        // 目标预解析（Kotlin: idx = resolveIndices(dest); info = resolveVarInfo(name)）。
        let target = match rec.dst {
            VarRef::SysInt(srec) | VarRef::SysStr(srec) => {
                let (sname, idx) = self.sys_ref(srec)?;
                if self.sys.resolve(&sname).is_some() {
                    VTarget::Store { sname, idx }
                } else if self.sys.resolve_pseudo(&sname).is_some() {
                    VTarget::Pseudo
                } else {
                    return Err(self.code_error(&format!("未定义的变量 {sname}")));
                }
            }
            dst => {
                let rank = rec.rank.max(1) as u32;
                let len = match dst {
                    VarRef::LocalInt(_) | VarRef::LocalStr(_) => {
                        if rec.len != u32::MAX {
                            // 具名私有局部变量：`rec.len` 是该变量自身的声明长度
                            // （Kotlin `getLength(name)` → `localSizeOf` 取该变量尺寸，非整帧）。
                            rec.len as u64
                        } else {
                            // `LOCAL` / `LOCALS`（lowering 置 u32::MAX）：整帧长度。
                            let Some(f) = self.frames.last() else {
                                return Err(self.exec_error(
                                    ExecErrorKind::Internal,
                                    "varset local write without frame",
                                ));
                            };
                            if matches!(dst, VarRef::LocalInt(_)) {
                                f.int_len as u64
                            } else {
                                f.str_len as u64
                            }
                        }
                    }
                    VarRef::ArgInt(_) => {
                        if rec.len != u32::MAX {
                            rec.len as u64
                        } else {
                            let Some(f) = self.frames.last() else {
                                return Err(self.exec_error(
                                    ExecErrorKind::Internal,
                                    "varset arg write without frame",
                                ));
                            };
                            f.arg_int_len as u64
                        }
                    }
                    VarRef::ArgStr(_) => {
                        if rec.len != u32::MAX {
                            rec.len as u64
                        } else {
                            let Some(f) = self.frames.last() else {
                                return Err(self.exec_error(
                                    ExecErrorKind::Internal,
                                    "varset arg write without frame",
                                ));
                            };
                            f.arg_str_len as u64
                        }
                    }
                    VarRef::GlobalInt(_) => {
                        if rec.len != u32::MAX {
                            rec.len as u64
                        } else {
                            self.globals_int.len() as u64
                        }
                    }
                    VarRef::GlobalStr(_) => {
                        if rec.len != u32::MAX {
                            rec.len as u64
                        } else {
                            self.globals_str.len() as u64
                        }
                    }
                    _ => return Err(self.exec_error(ExecErrorKind::Internal, "varset target kind mismatch")),
                };
                VTarget::Slot { len, rank }
            }
        };

        // 终点缺省 = 1 维目标长度（Kotlin `(info?.dimension ?: 1) == 1 -> getLength(name)`），否则 0。
        let default_end: i64 = match &target {
            VTarget::Slot { len, rank } => {
                if *rank == 1 {
                    *len as i64
                } else {
                    0
                }
            }
            VTarget::Store { sname, .. } => {
                let id = self.sys.resolve(sname);
                match id.and_then(|id| self.sys.def(id)) {
                    Some(d) => {
                        if d.rank as u32 == 1 {
                            d.elem_count() as i64
                        } else {
                            0
                        }
                    }
                    None => 0,
                }
            }
            VTarget::Pseudo => 0,
        };

        let mut start: i64 = if start_has { self.varset_endpoint(rec.start)? } else { 0 };
        let mut end: i64 = if end_has { self.varset_endpoint(rec.end)? } else { default_end };
        // 语句层负端点闸（Kotlin StatementExecutor.kt:2218-2226；C# 由 SetValueAll 判但同文案同参数号）。
        if start_has && start < 0 {
            let name = String::from_utf16_lossy(self.image().string(name_sid));
            return Err(self.code_error(&format!(
                "VARSET命令的第3个参数({start})超出数组\"{name}\"的范围"
            )));
        }
        if end_has && end < 0 {
            let name = String::from_utf16_lossy(self.image().string(name_sid));
            return Err(self.code_error(&format!(
                "VARSET命令的第4个参数({end})超出数组\"{name}\"的范围"
            )));
        }
        if start_has && start > end {
            core::mem::swap(&mut start, &mut end);
        }

        // 值求值（Kotlin 在调用 setAll/setAllStr 的实参时求 term）。
        let int_value: i64 = if rec.is_str {
            0
        } else if rec.term == NO_EXPR {
            0
        } else {
            self.varset_term_int(rec.term)?
        };
        let str_value: ErbStr = if rec.is_str {
            if rec.term == NO_EXPR {
                ErbStr::empty()
            } else {
                match self.eval_value(rec.term)? {
                    Value::Str(s) => s,
                    _ => {
                        return Err(self.exec_error(ExecErrorKind::InvalidOperand, "VARSET string value expected"))
                    }
                }
            }
        } else {
            ErbStr::empty()
        };

        match &target {
            VTarget::Pseudo => {
                // Kotlin setAll :1955-1961（PSEUDO 整型静默返回）；setAllStr :2093-2103
                // （仅 WINDOW_TITLE 调 setPseudoStr，其余静默）。
                // WINDOW_TITLE 与普通赋值同走内核标题态 `KernelExec.window_title`
                // （见 write_sys_str_at 的 PseudoKind::WindowTitle 分支）；
                // 宿主 OS 窗口刷新由 host 壳层读取该态/端口完成，属禁改 host 面，exec 只落内核态。
                if rec.is_str
                    && String::from_utf16_lossy(self.image().string(name_sid)) == "WINDOW_TITLE"
                {
                    self.window_title = str_value.clone();
                }
                Ok(())
            }
            VTarget::Slot { len, rank } => {
                let len = *len as i64;
                let rank = *rank;
                // Kotlin setAll 用户变量分支：1 维按 [start,end)；2/3 维 from=0,to=total 整块覆盖。
                let from = if rank == 1 { start } else { 0 };
                let to = if rank == 1 && end >= 0 { end } else { len };
                if from < 0 || from > len {
                    let name = String::from_utf16_lossy(self.image().string(name_sid));
                    return Err(self.code_error(&format!(
                        "VARSET命令的第3个参数({from})超出数组\"{name}\"的范围"
                    )));
                }
                if to > len {
                    let name = String::from_utf16_lossy(self.image().string(name_sid));
                    return Err(self.code_error(&format!(
                        "VARSET命令的第4个参数({to})超出数组\"{name}\"的范围"
                    )));
                }
                let base = rec.dst.index();
                let count = (to - from) as usize;
                if self.varset_fill_slot_fast(
                    rec.dst,
                    base,
                    from as u32,
                    count,
                    rec.is_str,
                    int_value,
                    &str_value,
                ) {
                    return Ok(());
                }
                let mut e = from;
                while e < to {
                    let Ok(off) = u32::try_from(e) else {
                        let name = String::from_utf16_lossy(self.image().string(name_sid));
                        return Err(self.code_error(&format!(
                            "VARSET命令的第3个参数({e})超出数组\"{name}\"的范围"
                        )));
                    };
                    let Some(slot) = base.checked_add(off) else {
                        let name = String::from_utf16_lossy(self.image().string(name_sid));
                        return Err(self.code_error(&format!(
                            "VARSET命令的第3个参数({e})超出数组\"{name}\"的范围"
                        )));
                    };
                    let var = match rec.dst {
                        VarRef::LocalInt(_) => VarRef::LocalInt(slot),
                        VarRef::LocalStr(_) => VarRef::LocalStr(slot),
                        VarRef::ArgInt(_) => VarRef::ArgInt(slot),
                        VarRef::ArgStr(_) => VarRef::ArgStr(slot),
                        VarRef::GlobalInt(_) => VarRef::GlobalInt(slot),
                        VarRef::GlobalStr(_) => VarRef::GlobalStr(slot),
                        _ => return Err(self.exec_error(ExecErrorKind::Internal, "varset slot target mismatch")),
                    };
                    if rec.is_str {
                        self.write_str_var(var, str_value.clone())?;
                    } else {
                        self.write_int_var(var, int_value)?;
                    }
                    e += 1;
                }
                Ok(())
            }
            VTarget::Store { sname, idx } => {
                let Some(id) = self.sys.resolve(sname) else {
                    return Err(self.code_error(&format!("未定义的变量 {sname}")));
                };
                let Some(d) = self.sys.def(id) else {
                    return Err(self.exec_error(ExecErrorKind::Internal, "system variable definition missing"));
                };
                let dname = d.name.clone();
                let dtyp = d.typ;
                let dwritable = d.writable;
                let dstorage = d.storage;
                let drank = d.rank as u32;
                let dchara = d.is_chara();
                let row_len = d.elem_count();
                if dstorage == Storage::Pseudo {
                    // 字符串伪变量仅 WINDOW_TITLE 可写（Kotlin setAllStr :2093-2103 → setPseudoStr），
                    // 与 Pseudo 臂一致落内核标题态；其余伪变量静默（Kotlin :1955/:2093）。
                    if rec.is_str && dname == "WINDOW_TITLE" {
                        self.window_title = str_value.clone();
                    }
                    return Ok(());
                }
                if rec.is_str {
                    if dtyp != VarType::Str {
                        return Err(self.code_error(&format!("变量 {dname} 不是字符串变量")));
                    }
                } else if dtyp != VarType::Int {
                    return Err(self.code_error(&format!("变量 {dname} 不是整数变量")));
                }
                if !dwritable {
                    return Err(self.code_error(&format!("变量 {dname} 是常量，不能赋值")));
                }
                // 角色位：Kotlin `StatementExecutor.kt:2231`
                // `charaPos = if (info?.isCharacterData && idx.isNotEmpty()) idx[0].toInt() else -1`，
                // 传入 `VariableStore.setAll/setAllStr`；`VariableStore.kt:155` 的可选
                // `resolveCharaPos` 解析器为 null 时原值直通。本内核未装配虚拟角色投影器
                // （host/session 装配面，禁改），默认即恒等直通，与 Kotlin null 分支一致。
                // 角色位闸用活跃登记数（C# `CharaVariableToken.cs:58` CharacterList.Count；
                // Kotlin `VariableStore.kt:1975,2010` setAll 同闸），与 store 核心闸一致；
                // 预分配容量 `sys.chara_count()` 不得冒充活跃数。
                let pos: i64 = if dchara {
                    let p = if idx.is_empty() { -1 } else { idx[0] as i32 as i64 };
                    let count = self.sys.store().active_chara_count() as i64;
                    if p < 0 || p >= count {
                        return Err(self.code_error(&format!(
                            "角色数组变量\"{dname}\"的第1个变量({p})超出角色登记编号的最大范围"
                        )));
                    }
                    p
                } else {
                    0
                };
                let len = row_len as i64;
                if rec.is_str {
                    match dstorage {
                        Storage::GStr0 => self.sys.write_str(id, &[], str_value)?,
                        Storage::GStr1 => {
                            let to = if end >= 0 { end } else { len };
                            self.varset_range(&dname, len, start, to)?;
                            for e in start..to {
                                self.sys.write_str(id, &[e], str_value.clone())?;
                            }
                        }
                        Storage::CStr0 => self.sys.write_str(id, &[pos], str_value)?,
                        Storage::CStr1 => {
                            self.varset_range(&dname, len, start, end)?;
                            let to = if end >= 0 { end } else { len };
                            for e in start..to {
                                self.sys.write_str(id, &[pos, e], str_value.clone())?;
                            }
                        }
                        _ => return Err(self.code_error(&format!("变量 {dname} 不能整体赋值"))),
                    }
                } else {
                    match dstorage {
                        Storage::GInt1 => {
                            let to = if end >= 0 { end } else { len };
                            self.varset_range(&dname, len, start, to)?;
                            for e in start..to {
                                self.write_int_sys_def(id, &[e], int_value)?;
                            }
                        }
                        Storage::GInt2 | Storage::GInt3 => {
                            // 整块覆盖：行首 cell → loc_write_int 连续写 row_len 个元素。
                            let zeros = vec![0i64; drank.max(1) as usize];
                            let loc = self
                                .sys
                                .store()
                                .linearize(id, &zeros)
                                .map_err(crate::sysvar::map_fault)?;
                            for lin in 0..row_len {
                                self.sys
                                    .store_mut()
                                    .loc_write_int(loc, lin, int_value)
                                    .map_err(crate::sysvar::map_fault)?;
                            }
                        }
                        Storage::CInt0 => self.write_int_sys_def(id, &[pos], int_value)?,
                        Storage::CInt1 => {
                            self.varset_range(&dname, len, start, end)?;
                            let to = if end >= 0 { end } else { len };
                            for e in start..to {
                                self.write_int_sys_def(id, &[pos, e], int_value)?;
                            }
                        }
                        Storage::CInt2 => {
                            let mut ix = vec![0i64; (drank + 1) as usize];
                            ix[0] = pos;
                            let loc = self
                                .sys
                                .store()
                                .linearize(id, &ix)
                                .map_err(crate::sysvar::map_fault)?;
                            for lin in 0..row_len {
                                self.sys
                                    .store_mut()
                                    .loc_write_int(loc, lin, int_value)
                                    .map_err(crate::sysvar::map_fault)?;
                            }
                        }
                        _ => return Err(self.code_error(&format!("变量 {dname} 不能整体赋值"))),
                    }
                }
                Ok(())
            }
        }
    }

    pub(crate) fn compound_assign(&mut self, op: u8, dst: VarRef, expr: ExprIdx) -> Result<(), ErbError> {
        let cur = self.read_int_var(dst)?;
        let v = self.eval_value(expr)?;
        let rhs = match int_of(&v) {
            Some(i) => i,
            None => return Err(self.exec_error(ExecErrorKind::InvalidOperand, "int operand expected")),
        };
        let new = match op {
            COP_ADD => self.int_arith(ARITH_ADD, cur, rhs)?,
            COP_SUB => self.int_arith(ARITH_SUB, cur, rhs)?,
            COP_MUL => self.int_arith(ARITH_MUL, cur, rhs)?,
            COP_DIV => self.int_arith(ARITH_DIV, cur, rhs)?,
            _ => return Err(self.exec_error(ExecErrorKind::InvalidOperand, "bad compound op")),
        };
        self.write_int_var(dst, new)
    }

    /// 数值真值闸：主表达式与动态字符串表达式共用同一数值/错误口径
    /// （`Int`/`Real` 可判真值，`Str` 一律 `InvalidOperand("condition must be numeric")`）。
    pub(crate) fn require_bool(&self, v: &Value) -> Result<bool, ErbError> {
        truthy(v)
            .ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "condition must be numeric"))
    }

    /// 一元负号：主表达式 `EXPR_NEG`/`EXPR_SAFE_NEG` 与 GETVAR 动态 AST 的唯一实现。
    /// `i64::MIN` 取负饱和到 `MAX` 并记一次溢出告警；Real 保持 IEEE 取反。
    pub(crate) fn negate_value(&mut self, v: Value) -> Result<Value, ErbError> {
        match v {
            Value::Int(a) if a == i64::MIN => {
                self.overflow_warnings += 1;
                Ok(Value::Int(i64::MAX))
            }
            Value::Int(a) => Ok(Value::Int(-a)),
            Value::Real(r) => Ok(Value::Real(rusera_vm_types::ErbReal(-r.0))),
            _ => Err(self.exec_error(ExecErrorKind::InvalidOperand, "numeric operand expected")),
        }
    }

    /// UTF-16 字符串拼接：直接拼接 code unit，不经过有损 UTF-8 往返；统一记 Strings 预算。
    /// 主表达式 `EXPR_STR_ADD` 与 GETVAR 动态 `+` 共用。
    pub(crate) fn concat_strings(&mut self, x: &ErbStr, y: &ErbStr) -> Result<Value, ErbError> {
        self.concat_strings_owned(x.clone(), y)
    }

    /// 独占左值的字符串拼接：左值 Rc 独占时原地追加，省掉整段前缀复制；
    /// 语义/预算记账与 [`Self::concat_strings`] 完全一致。
    pub(crate) fn concat_strings_owned(&mut self, x: ErbStr, y: &ErbStr) -> Result<Value, ErbError> {
        let total = (x.len_units() as usize)
            .checked_add(y.len_units() as usize)
            .ok_or_else(|| self.exec_error(ExecErrorKind::InvalidOperand, "string concatenation overflow"))?;
        let _ = total;
        let s = x.append_cow(y);
        self.charge_string(&s)?;
        Ok(Value::Str(s))
    }

    /// 位运算：只接受 `Int`（Real 不做隐式截断），主表达式与动态 AST 共用。
    pub(crate) fn bitwise_value(&self, kind: u8, av: &Value, bv: &Value) -> Result<Value, ErbError> {
        let Some(a) = int_of(av) else {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "int operand expected"));
        };
        let Some(b) = int_of(bv) else {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "int operand expected"));
        };
        let v = match kind {
            EXPR_BIT_AND => a & b,
            EXPR_BIT_OR => a | b,
            EXPR_BIT_XOR => a ^ b,
            EXPR_SHL => a.wrapping_shl(b as u32),
            _ => a.wrapping_shr(b as u32),
        };
        Ok(Value::Int(v))
    }

    /// 自增/自减的唯一数值核心：步进走 `int_arith`（饱和 + 溢出告警），后缀按
    /// Kotlin `UnaryAfter` 返回 `newVal ∓ 1`（饱和边界与旧值不同）。返回 `(写回值, 表达式值)`。
    pub(crate) fn inc_dec_values(
        &mut self,
        current: i64,
        delta: i64,
        prefix: bool,
    ) -> Result<(i64, i64), ErbError> {
        let new = self.int_arith(if delta < 0 { ARITH_SUB } else { ARITH_ADD }, current, 1)?;
        let value = if prefix {
            new
        } else if delta < 0 {
            new.wrapping_add(1)
        } else {
            new.wrapping_sub(1)
        };
        Ok((new, value))
    }

    /// GETVAR/GETVARS 动态 AST 的二元值语义入口：运算符分派、数值提升、UTF-16 拼接、
    /// 位运算、IEEE 比较与错误文案全部委托给主求值核心，不在 getvar.rs 复制第二套。
    pub(crate) fn eval_binary_value(
        &mut self,
        op: &str,
        l: &Value,
        r: &Value,
    ) -> Result<Value, ErbError> {
        let arith = match op {
            "+" | "-" | "*" | "/" | "%" => Some(match op {
                "+" => ARITH_ADD,
                "-" => ARITH_SUB,
                "*" => ARITH_MUL,
                "/" => ARITH_DIV,
                _ => ARITH_MOD,
            }),
            _ => None,
        };
        if let Some(op_code) = arith {
            if op == "+" {
                if let (Value::Str(x), Value::Str(y)) = (l, r) {
                    return self.concat_strings(x, y);
                }
            }
            return self.numeric_arith(op_code, l.clone(), r.clone());
        }
        match op {
            "&" | "|" | "^" | "<<" | ">>" => {
                let kind = match op {
                    "&" => EXPR_BIT_AND,
                    "|" => EXPR_BIT_OR,
                    "^" => EXPR_BIT_XOR,
                    "<<" => EXPR_SHL,
                    _ => EXPR_SHR,
                };
                self.bitwise_value(kind, l, r)
            }
            "==" | "!=" | "<" | "<=" | ">" | ">=" => {
                let kind = match op {
                    "==" => EXPR_EQ,
                    "!=" => EXPR_NE,
                    "<" => EXPR_LT,
                    "<=" => EXPR_LE,
                    ">" => EXPR_GT,
                    _ => EXPR_GE,
                };
                match compare_rel(kind, l, r) {
                    Some(v) => Ok(Value::Int(if v { 1 } else { 0 })),
                    None => Err(self.exec_error(
                        ExecErrorKind::InvalidOperand,
                        "comparison operand type mismatch",
                    )),
                }
            }
            "^^" | "!&" | "!|" => {
                let a = self.require_bool(l)?;
                let b = self.require_bool(r)?;
                let out = match op {
                    "^^" => a ^ b,
                    "!&" => !(a && b),
                    _ => !(a || b),
                };
                Ok(Value::Int(if out { 1 } else { 0 }))
            }
            _ => Err(self.exec_error(ExecErrorKind::InvalidOperand, "unknown operator")),
        }
    }

    /// GETVAR/GETVARS 动态 AST 的一元值语义入口（与主表达式共用核心）。
    pub(crate) fn eval_unary_value(&mut self, op: char, v: Value) -> Result<Value, ErbError> {
        match op {
            '+' => match v {
                Value::Int(_) | Value::Real(_) => Ok(v),
                _ => Err(self.exec_error(ExecErrorKind::InvalidOperand, "numeric operand expected")),
            },
            '-' => self.negate_value(v),
            '!' => {
                let b = self.require_bool(&v)?;
                Ok(Value::Int(if b { 0 } else { 1 }))
            }
            '~' => {
                let Some(i) = int_of(&v) else {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "int operand expected"));
                };
                Ok(Value::Int(!i))
            }
            _ => Err(self.exec_error(ExecErrorKind::InvalidOperand, "unknown unary operator")),
        }
    }

    fn int_arith(&mut self, op: u8, a: i64, b: i64) -> Result<i64, ErbError> {
        Ok(match op {
            ARITH_ADD => {
                if a.checked_add(b).is_none() {
                    self.overflow_warnings += 1;
                }
                a.saturating_add(b)
            }
            ARITH_SUB => {
                if a.checked_sub(b).is_none() {
                    self.overflow_warnings += 1;
                }
                a.saturating_sub(b)
            }
            ARITH_MUL => {
                if a.checked_mul(b).is_none() {
                    self.overflow_warnings += 1;
                }
                a.saturating_mul(b)
            }
            ARITH_DIV => {
                if b == 0 {
                    self.overflow_warnings += 1;
                    0
                } else if a == i64::MIN && b == -1 {
                    return Err(self.exec_error(ExecErrorKind::InvalidOperand, "integer division overflow"));
                } else {
                    a / b
                }
            }
            ARITH_MOD => {
                if b == 0 {
                    self.overflow_warnings += 1;
                    0
                } else {
                    // Kotlin `Binary.getIntValue` MOD：`l % r`，`Long.MIN % -1 == 0`（不报错；
                    // 只有 DIV 的 `Long.MIN / -1` 抛「除算溢出」）。Rust `%` 同为向零取余。
                    a.wrapping_rem(b)
                }
            }
            _ => return Err(self.exec_error(ExecErrorKind::InvalidOperand, "unknown arithmetic op")),
        })
    }

    /// C# 数值提升：双方 INT 走 SafeArithmetic；任一侧 FLOAT 则走 IEEE754 双精度。
    fn numeric_arith(&mut self, op: u8, a: Value, b: Value) -> Result<Value, ErbError> {
        match (a, b) {
            (Value::Int(x), Value::Int(y)) => Ok(Value::Int(self.int_arith(op, x, y)?)),
            (Value::Real(x), Value::Real(y)) => self.float_arith(op, x.0, y.0),
            (Value::Int(x), Value::Real(y)) => self.float_arith(op, x as f64, y.0),
            (Value::Real(x), Value::Int(y)) => self.float_arith(op, x.0, y as f64),
            _ => Err(self.exec_error(ExecErrorKind::InvalidOperand, "numeric operands expected")),
        }
    }

    fn float_arith(&mut self, op: u8, a: f64, b: f64) -> Result<Value, ErbError> {
        let r = match op {
            ARITH_ADD => a + b,
            ARITH_SUB => a - b,
            ARITH_MUL => a * b,
            ARITH_DIV => {
                if b == 0.0 {
                    return Err(self.exec_error(ExecErrorKind::DivisionByZero, "floating division by zero"));
                }
                a / b
            }
            _ => return Err(self.exec_error(ExecErrorKind::InvalidOperand, "modulo not defined for float")),
        };
        Ok(Value::Real(rusera_vm_types::ErbReal(r)))
    }
}

const ARITH_ADD: u8 = 0;
const ARITH_SUB: u8 = 1;
const ARITH_MUL: u8 = 2;
const ARITH_DIV: u8 = 3;
const ARITH_MOD: u8 = 4;

fn arith_op(kind: u8) -> u8 {
    match kind {
        EXPR_ADD => ARITH_ADD,
        EXPR_SUB => ARITH_SUB,
        EXPR_MUL => ARITH_MUL,
        EXPR_DIV => ARITH_DIV,
        _ => ARITH_MOD,
    }
}

// ---------------------------------------------------------------------------
// rall-l4 性能探针（`#[ignore]`，只在定向性能迭代里手跑）：把 eval 子步骤与
// 变量读写从「整语句 ns」里拆出来，定位到具体函数，避免用整循环数字猜瓶颈。
// ---------------------------------------------------------------------------
#[cfg(test)]
mod perf_probe {
    use super::*;
    use crate::source::{ProgramBuilder, Site, VarRef};
    use crate::ExecConfig;
    use std::time::Instant;

    fn ns_per_calls(iters: u64, f: &mut dyn FnMut()) -> f64 {
        for _ in 0..1000 {
            f();
        }
        let t = Instant::now();
        for _ in 0..iters {
            f();
        }
        t.elapsed().as_nanos() as f64 / iters as f64
    }

    #[test]
    #[ignore]
    fn zz_hot_path_probe() {
        let mut b = ProgramBuilder::new();
        b.globals(4, 0);
        let one = b.int_const(1);
        let two = b.int_const(2);
        let add = b.binary(EXPR_ADD, one, two);
        let add2 = b.binary(EXPR_ADD, add, one);
        let add3 = b.binary(EXPR_ADD, add2, two);
        let g0 = b.var_expr(VarRef::GlobalInt(0));
        let _ = b.add_stmt(OP_RETURN, Site::Return { expr: one });
        b.add_func(crate::source::FuncMeta {
            name: "__probe".to_string(),
            entry: 0,
            end: 1,
            local_int: 4,
            local_str: 0,
            arg_int: 0,
            arg_str: 0,
            int_required: 0,
            str_required: 0,
            int_defaults: Vec::new(),
            str_defaults: Vec::new(),
        });
        let img = b.finish().expect("fixture");
        let mut k = KernelExec::new(img, ExecConfig::default());
        let iters = 1_000_000u64;
        let v_int = ns_per_calls(iters, &mut || {
            let _ = k.eval_int(one).unwrap();
        });
        let v_add = ns_per_calls(iters, &mut || {
            let _ = k.eval_int(add).unwrap();
        });
        let v_add3 = ns_per_calls(iters, &mut || {
            let _ = k.eval_int(add3).unwrap();
        });
        let v_read_g = ns_per_calls(iters, &mut || {
            let _ = k.read_int_var(VarRef::GlobalInt(0)).unwrap();
        });
        let v_write_g = ns_per_calls(iters, &mut || {
            k.write_int_var(VarRef::GlobalInt(0), 7).unwrap();
        });
        let v_assign = ns_per_calls(iters, &mut || {
            k.assign(VarRef::GlobalInt(0), add).unwrap();
        });
        let v_assign_g = ns_per_calls(iters, &mut || {
            k.assign(VarRef::GlobalInt(0), g0).unwrap();
        });
        let f_leaf = ns_per_calls(iters, &mut || {
            let _ = k.eval_int_fast(one, 0, 256).ok();
        });
        let f_add = ns_per_calls(iters, &mut || {
            let _ = k.eval_int_fast(add, 0, 256).ok();
        });
        let f_add3 = ns_per_calls(iters, &mut || {
            let _ = k.eval_int_fast(add3, 0, 256).ok();
        });
        let v_cfg = ns_per_calls(iters, &mut || {
            let c = k.cfg();
            std::hint::black_box(c.max_expr_depth);
        });
        println!("fast  leaf                {f_leaf:.1} ns");
        println!("fast  1+2                 {f_add:.1} ns");
        println!("fast  ((1+2)+1)+2         {f_add3:.1} ns");
        println!("misc  cfg() copy          {v_cfg:.1} ns");
        // rall-l4 第三批：拿到热路径类型的尺寸，作为「还能削什么」的量纲依据。
        println!(
            "size  Frame={} Action={} Result<Action,ErbError>={} ErbError={} Site={} VarRef={} Value={} ExprRec={} FormPiece={}",
            std::mem::size_of::<crate::vm::Frame>(),
            std::mem::size_of::<crate::dispatch::Action>(),
            std::mem::size_of::<Result<crate::dispatch::Action, ErbError>>(),
            std::mem::size_of::<ErbError>(),
            std::mem::size_of::<Site>(),
            std::mem::size_of::<VarRef>(),
            std::mem::size_of::<Value>(),
            std::mem::size_of::<ExprRec>(),
            std::mem::size_of::<crate::source::FormPiece>(),
        );
        println!(
            "size2 VarSetRec={} SetArrayRec={} SplitRec={} CallArgSpec={} DynVarRec={} WaitSpec={} Form={} ParamSlot={}",
            std::mem::size_of::<crate::source::VarSetRec>(),
            std::mem::size_of::<crate::source::SetArrayRec>(),
            std::mem::size_of::<crate::source::SplitRec>(),
            std::mem::size_of::<crate::source::CallArgSpec>(),
            std::mem::size_of::<crate::source::DynVarRec>(),
            std::mem::size_of::<crate::wait::WaitSpec>(),
            std::mem::size_of::<crate::source::Form>(),
            std::mem::size_of::<crate::source::ParamSlot>(),
        );
        println!("expr  EXPR_INT            {v_int:.1} ns");
        println!("expr  1+2                 {v_add:.1} ns");
        println!("expr  ((1+2)+1)+2         {v_add3:.1} ns");
        println!("var   read  GlobalInt     {v_read_g:.1} ns");
        println!("var   write GlobalInt     {v_write_g:.1} ns");
        println!("stmt  assign g=1+2        {v_assign:.1} ns");
        println!("stmt  assign g=g          {v_assign_g:.1} ns");
    }

    #[test]
    fn form_piece_enum_size_stays_compact_after_sentinel_removal() {
        // 真枚举的判别式+两个 u32 负载：12B/align4，仍远小于热路径上其它值类型；
        // 不再为了压缩到旧哨兵结构 8B 而把非法 (0,0) 文本混入合法值域。
        assert_eq!(std::mem::size_of::<crate::source::FormPiece>(), 12);
        assert_eq!(std::mem::align_of::<crate::source::FormPiece>(), 4);
    }
}

#[cfg(test)]
mod numeric_conversion_tests {
    use super::*;

    #[test]
    fn eval_int_accepts_real_and_uses_double_to_long() {
        let mut b = ProgramBuilder::new();
        b.globals(1, 0);
        let finite = b.float_const(-2.9);
        let huge = b.float_const(1.0e30);
        let nan = b.float_const(f64::NAN);
        let text = b.str_const("7");
        let zero = b.int_const(0);
        b.add_stmt(OP_RETURN, Site::Return { expr: zero });
        b.add_func(FuncMeta { name: "MAIN".into(), entry: 0, end: 1, local_int: 0, local_str: 0,
            arg_int: 0, arg_str: 0, int_required: 0, str_required: 0, int_defaults: vec![], str_defaults: vec![] });
        let mut exec = KernelExec::new(b.finish().unwrap(), crate::ExecConfig::default());
        assert_eq!(exec.eval_int(finite).unwrap(), -2);
        assert_eq!(exec.eval_int(huge).unwrap(), i64::MIN);
        assert_eq!(exec.eval_int(nan).unwrap(), i64::MIN);
        assert!(exec.eval_int(text).is_err());
    }
}

#[cfg(test)]
mod drawline_config_tests {
    use super::*;

    fn kernel() -> KernelExec {
        let mut b = ProgramBuilder::new();
        let zero = b.int_const(0);
        b.add_stmt(OP_RETURN, Site::Return { expr: zero });
        b.add_func(FuncMeta {
            name: "MAIN".into(),
            entry: 0,
            end: 1,
            local_int: 0,
            local_str: 0,
            arg_int: 0,
            arg_str: 0,
            int_required: 0,
            str_required: 0,
            int_defaults: vec![],
            str_defaults: vec![],
        });
        KernelExec::new(b.finish().unwrap(), crate::ExecConfig::default())
    }

    #[test]
    fn drawlinestr_uses_config_map_host_callback_and_default_fallback() {
        let mut k = kernel();
        let p = k.sys.resolve_pseudo("DRAWLINESTR").expect("DRAWLINESTR pseudo");
        let default = String::from_utf16_lossy(k.sys_pseudo_str(&p).unwrap().units());
        assert_eq!(default, "-".repeat(199));

        let mut map = std::collections::HashMap::new();
        map.insert("DRAWLINESTR".to_string(), "＝配置线＝".to_string());
        k.set_config_map(map);
        let mapped = String::from_utf16_lossy(k.sys_pseudo_str(&p).unwrap().units());
        assert_eq!(mapped, "＝配置线＝", "KernelExec GETCONFIG map must win");

        let mut hk = kernel();
        let hp = hk.sys.resolve_pseudo("DRAWLINESTR").unwrap();
        let mut host = rusera_vm_host::HostBundle::new();
        host.set_config_str("DRAWLINESTR", "host-line");
        hk.set_host(host);
        let hosted = String::from_utf16_lossy(hk.sys_pseudo_str(&hp).unwrap().units());
        assert_eq!(hosted, "host-line", "ConfigPort callback must override default");
    }
}

#[cfg(test)]
mod pod_eval_regressions {
    use super::*;
    use rusera_vm_host::{HostBundle, HostQueryState};
    use rusera_vm_ports::host_state::{DebugContext, HostQueryPort, LastLoadInfo};
    use rusera_vm_store::VariableStore;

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

    fn simple_kernel(mut b: ProgramBuilder) -> KernelExec {
        let zero = b.int_const(0);
        let end = b.stmt_count() + 1;
        b.add_stmt(OP_RETURN, Site::Return { expr: zero });
        b.add_func(meta("MAIN", 0, end));
        let mut k = KernelExec::new(b.finish().unwrap(), crate::ExecConfig::default());
        k.set_system_store(VariableStore::new_system(3));
        k
    }

    fn code_text(e: ErbError) -> String {
        match e {
            ErbError::Code { message, .. } => String::from_utf16_lossy(message.units()),
            ErbError::Exec { message, .. } => String::from_utf16_lossy(message.units()),
            other => panic!("expected ErbError, got {other:?}"),
        }
    }

    #[test]
    fn result_and_count_reserved_slots_share_one_authoritative_path() {
        let mut b = ProgramBuilder::new();
        b.globals(8, 0);
        b.set_named_vars(NamedVarTable::new(2, 3, 2));
        let mut k = simple_kernel(b);

        k.write_int_var(VarRef::GlobalInt(0), 41).unwrap();
        assert_eq!(k.system_store().read_int("RESULT", &[0]).unwrap(), 41);
        assert_eq!(k.read_int_var(VarRef::GlobalInt(0)).unwrap(), 41);
        assert_eq!(k.global_int(0), Some(41));

        k.system_store_mut().write_int("RESULT", &[1], 77).unwrap();
        assert_eq!(k.read_int_var(VarRef::GlobalInt(1)).unwrap(), 77);
        assert_eq!(k.global_int(1), Some(77), "read refreshes the raw legacy shadow");

        k.set_repeat_count(5).unwrap();
        assert_eq!(k.read_int_var(VarRef::GlobalInt(3)).unwrap(), 5);
        assert_eq!(k.system_store().read_int("COUNT", &[0]).unwrap(), 5);
        assert_eq!(k.global_int(3), Some(5));
        k.write_int_var(VarRef::GlobalInt(3), 9).unwrap();
        assert_eq!(k.repeat_count, 9);
        assert_eq!(k.system_store().read_int("COUNT", &[0]).unwrap(), 9);
        assert_eq!(k.read_int_var(VarRef::GlobalInt(3)).unwrap(), 9);
        assert_eq!(k.global_int(3), Some(9));
    }

    fn result_ref_kernel() -> (KernelExec, u32, u32, u32, ExprIdx, ExprIdx) {
        let mut b = ProgramBuilder::new();
        b.globals(8, 0);
        b.set_named_vars(NamedVarTable::new(2, 2, 1));
        let zero = b.int_const(0);
        let one = b.int_const(1);
        let big = b.int_const(20_000);
        let max = b.int_const(i64::MAX);
        let min = b.int_const(i64::MIN);
        let add_overflow = b.binary(EXPR_ADD, max, one);
        let sub_overflow = b.binary(EXPR_SUB, min, one);
        let r0 = b.add_sys_ref("RESULT", &[zero]);
        let r1 = b.add_sys_ref("RESULT", &[one]);
        let bad = b.add_sys_ref("RESULT", &[big]);
        (simple_kernel(b), r0, r1, bad, add_overflow, sub_overflow)
    }

    #[test]
    fn result_sys_and_legacy_slots_roundtrip_boundaries_overflow_and_negative() {
        let (mut k, r0, r1, bad, add_overflow, sub_overflow) = result_ref_kernel();
        for v in [0, -1, 42, i64::MIN, i64::MAX, -9_000_000_000_000_000_000] {
            k.write_int_var(VarRef::SysInt(r0), v).unwrap();
            assert_eq!(k.system_store().read_int("RESULT", &[0]).unwrap(), v);
            assert_eq!(k.read_int_var(VarRef::SysInt(r0)).unwrap(), v);
            assert_eq!(k.read_int_var(VarRef::GlobalInt(0)).unwrap(), v);
            assert_eq!(k.global_int(0), Some(v), "sys write refreshes legacy mirror");

            let w = v.wrapping_neg().wrapping_add(17);
            k.write_int_var(VarRef::GlobalInt(0), w).unwrap();
            assert_eq!(k.system_store().read_int("RESULT", &[0]).unwrap(), w);
            assert_eq!(k.read_int_var(VarRef::SysInt(r0)).unwrap(), w);
            assert_eq!(k.read_int_var(VarRef::GlobalInt(0)).unwrap(), w);
            assert_eq!(k.global_int(0), Some(w));
        }
        // 饱和溢出结果经 RESULT 的 sys/legacy 两条路径回写后仍保持同一值。
        let hi = k.eval_int(add_overflow).unwrap();
        let lo = k.eval_int(sub_overflow).unwrap();
        assert_eq!(hi, i64::MAX);
        assert_eq!(lo, i64::MIN);
        k.write_int_var(VarRef::GlobalInt(0), hi).unwrap();
        k.write_int_var(VarRef::SysInt(r1), lo).unwrap();
        assert_eq!(k.system_store().read_int("RESULT", &[0]).unwrap(), i64::MAX);
        assert_eq!(k.read_int_var(VarRef::GlobalInt(1)).unwrap(), i64::MIN);
        assert_eq!(k.global_int(0), Some(i64::MAX));
        assert_eq!(k.global_int(1), Some(i64::MIN));

        // 越界写失败不得污染系统权威或镜像。
        let before0 = k.global_int(0);
        let err = k.write_int_var(VarRef::SysInt(bad), 123).unwrap_err();
        assert!(code_text(err).len() > 0);
        assert_eq!(k.global_int(0), before0);
        assert_eq!(k.read_int_var(VarRef::GlobalInt(0)).unwrap(), i64::MAX);
        assert!(k.read_int_var(VarRef::SysInt(bad)).is_err());
    }

    fn returned_int(out: &crate::StepOutcome) -> i64 {
        match out.kind {
            crate::YieldKind::Returned { has_value: true, int, .. } => int,
            ref other => panic!("expected returned int, got {other:?}"),
        }
    }

    fn repeat_count_kernel() -> KernelExec {
        let mut b = ProgramBuilder::new();
        b.globals(8, 0);
        // RESULT[0..2] = GlobalInt[0..2], COUNT[0] = GlobalInt[2], 用户槽从 3 起。
        b.set_named_vars(NamedVarTable::new(2, 2, 1));
        let zero = b.int_const(0);
        let one = b.int_const(1);
        let two = b.int_const(2);
        let four = b.int_const(4);
        let g3 = b.var_expr(VarRef::GlobalInt(3));
        let g4 = b.var_expr(VarRef::GlobalInt(4));
        let count = b.var_expr(VarRef::GlobalInt(2));
        let inc3 = b.binary(EXPR_ADD, g3, one);
        let add4 = b.binary(EXPR_ADD, g4, count);
        // Site::Branch 在条件为假时跳 target；这里在 COUNT!=1 时顺序执行累加，COUNT==1 时跳去 NEXT。
        let run_accum = b.binary(EXPR_NE, count, one);
        let rec = b.add_for_rec(None, zero, four, NO_EXPR);
        b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(3), expr: zero }); // 0
        b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(4), expr: zero }); // 1
        b.add_stmt(OP_FOR, Site::ForInit { rec }); // 2 body=3 next=6
        b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(3), expr: inc3 }); // 3
        b.add_stmt(OP_BRANCH, Site::Branch { expr: run_accum, target: 6 }); // 4 skip COUNT==1
        b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(4), expr: add4 }); // 5
        b.add_stmt(OP_NEXT, Site::Next { rec }); // 6
        b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: g4 }); // 7 RESULT:0
        b.add_stmt(OP_RETURN, Site::Return { expr: g3 }); // 8
        let main_end = b.stmt_count();
        b.add_func(meta("MAIN", 0, main_end));
        let peek_pc = b.stmt_count();
        let count_for_peek = b.var_expr(VarRef::GlobalInt(2));
        b.add_stmt(OP_RETURN, Site::Return { expr: count_for_peek });
        let end = b.stmt_count();
        b.add_func(meta("PEEK", peek_pc, end));
        b.set_for_bounds(rec, 3, 6).unwrap();
        KernelExec::new(b.finish().unwrap(), crate::ExecConfig::default())
    }

    fn assert_count_everywhere(k: &mut KernelExec, expected: i64) {
        assert_eq!(k.repeat_count, expected, "loop authority");
        assert_eq!(k.system_store().read_int("COUNT", &[0]).unwrap(), expected, "sys COUNT mirror");
        assert_eq!(k.global_int(2), Some(expected), "legacy GlobalInt mirror");
        assert_eq!(k.read_int_var(VarRef::SystemCount).unwrap(), expected);
        assert_eq!(k.read_int_var(VarRef::GlobalInt(2)).unwrap(), expected);
        let id = k.sys.count_id().unwrap();
        assert_eq!(k.read_int_sys_def(id, &[0]).unwrap(), expected);
    }

    #[test]
    fn count_repeat_increments_skip_and_mirrors_are_consistent_across_calls() {
        let mut k = repeat_count_kernel();
        let out = k.call_function("MAIN", 1000, 0).unwrap();
        assert_eq!(returned_int(&out), 4, "four body visits");
        assert_count_everywhere(&mut k, 4);
        assert_eq!(k.global_int(3), Some(4), "visited every COUNT 0..4");
        assert_eq!(k.global_int(4), Some(5), "skipped COUNT==1, accumulated 0+2+3");
        assert_eq!(k.system_store().read_int("RESULT", &[0]).unwrap(), 5);
        assert_eq!(k.global_int(0), Some(5));
        assert_eq!(k.read_int_var(VarRef::GlobalInt(0)).unwrap(), 5);
        assert_eq!(k.system_store().read_int("RESULT", &[1]).unwrap(), 0);

        // 下一次顶层调用开头清空循环权威并把两个派生镜像一起归零。
        let peek = k.call_function("PEEK", 100, 0).unwrap();
        assert_eq!(returned_int(&peek), 0, "COUNT does not leak to the next call");
        assert_count_everywhere(&mut k, 0);

        // 同一执行器反复跑同一循环，结果与全部镜像逐次相同、无残留。
        for _ in 0..3 {
            let again = k.call_function("MAIN", 1000, 0).unwrap();
            assert_eq!(returned_int(&again), 4);
            assert_count_everywhere(&mut k, 4);
            assert_eq!(k.global_int(3), Some(4));
            assert_eq!(k.global_int(4), Some(5));
            assert_eq!(k.system_store().read_int("RESULT", &[0]).unwrap(), 5);
            assert_eq!(k.global_int(0), Some(5));
        }
        k.reset_call_state();
        assert_count_everywhere(&mut k, 0);
    }

    #[test]
    fn count_visible_after_goto_leaves_repeat_loop() {
        let mut b = ProgramBuilder::new();
        b.globals(6, 0);
        b.set_named_vars(NamedVarTable::new(2, 2, 1));
        let zero = b.int_const(0);
        let one = b.int_const(1);
        let two = b.int_const(2);
        let ten = b.int_const(10);
        let minus_one = b.int_const(-1);
        let count = b.var_expr(VarRef::GlobalInt(2));
        // Branch 假跳：COUNT!=2 时顺序执行递增，COUNT==2 时跳去循环外的 5。
        let not_two = b.binary(EXPR_NE, count, two);
        let g3 = b.var_expr(VarRef::GlobalInt(3));
        let inc3 = b.binary(EXPR_ADD, g3, one);
        let rec = b.add_for_rec(None, zero, ten, NO_EXPR);
        b.add_stmt(OP_FOR, Site::ForInit { rec }); // 0 body=1 next=3
        b.add_stmt(OP_BRANCH, Site::Branch { expr: not_two, target: 5 }); // 1
        b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(3), expr: inc3 }); // 2
        b.add_stmt(OP_NEXT, Site::Next { rec }); // 3
        b.add_stmt(OP_RETURN, Site::Return { expr: minus_one }); // 4
        b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: count }); // 5 outside loop
        b.add_stmt(OP_RETURN, Site::Return { expr: count }); // 6
        b.add_func(meta("MAIN", 0, b.stmt_count()));
        b.set_for_bounds(rec, 1, 3).unwrap();
        let mut k = KernelExec::new(b.finish().unwrap(), crate::ExecConfig::default());
        let out = k.call_function("MAIN", 1000, 0).unwrap();
        assert_eq!(returned_int(&out), 2, "GOTO at COUNT==2 exits to label outside loop");
        assert_eq!(k.global_int(3), Some(2), "only COUNT 0 and 1 executed increment");
        assert_count_everywhere(&mut k, 2);
        assert_eq!(k.system_store().read_int("RESULT", &[0]).unwrap(), 2);
        assert_eq!(k.global_int(0), Some(2));
        assert_eq!(k.read_int_var(VarRef::GlobalInt(0)).unwrap(), 2);
    }

    #[test]
    fn count_and_result_restore_from_store_snapshot_and_continue_cleanly() {
        let mut k = repeat_count_kernel();
        assert_eq!(returned_int(&k.call_function("MAIN", 1000, 0).unwrap()), 4);
        assert_count_everywhere(&mut k, 4);
        assert_eq!(k.system_store().read_int("RESULT", &[0]).unwrap(), 5);

        // 以系统 store 的可序列化值构造恢复快照（等价 read_slot -> apply）。
        let saved_result0 = k.system_store().read_int("RESULT", &[0]).unwrap();
        let saved_count = k.system_store().read_int("COUNT", &[0]).unwrap();
        let mut snap = VariableStore::new_system(3);
        snap.write_int("RESULT", &[0], saved_result0).unwrap();
        snap.write_int("RESULT", &[1], i64::MIN).unwrap();
        snap.write_int("COUNT", &[0], saved_count + 7).unwrap();

        // 先污染运行态再恢复系统 store；恢复边界必须把 COUNT 灌回循环权威并刷新 RESULT 镜像。
        k.write_count_slot(0, -99).unwrap();
        k.write_result_slot(0, 12345).unwrap();
        k.set_system_store(snap);
        assert_count_everywhere(&mut k, saved_count + 7);
        assert_eq!(k.system_store().read_int("RESULT", &[0]).unwrap(), saved_result0);
        assert_eq!(k.global_int(0), Some(saved_result0));
        assert_eq!(k.read_int_var(VarRef::GlobalInt(0)).unwrap(), saved_result0);
        assert_eq!(k.system_store().read_int("RESULT", &[1]).unwrap(), i64::MIN);
        assert_eq!(k.global_int(1), Some(i64::MIN));
        assert_eq!(k.read_int_var(VarRef::GlobalInt(1)).unwrap(), i64::MIN);
        assert_eq!(k.system_store().read_int("COUNT", &[0]).unwrap(), saved_count + 7);
        // 恢复后的下一次真实调用从 COUNT=0 重新起跑，旧快照值不残留。
        let again = k.call_function("MAIN", 1000, 0).unwrap();
        assert_eq!(returned_int(&again), 4);
        assert_count_everywhere(&mut k, 4);
        assert_eq!(k.global_int(4), Some(5));
    }

    fn query_expr_kernel() -> (KernelExec, [ExprIdx; 6]) {
        let mut b = ProgramBuilder::new();
        let black = b.str_const("黑体");
        let saitama = b.str_const("Saitamaar");
        let custom = b.str_const("custom");
        let state_font = b.str_const("state-font");
        let chk_black = b.add_func_call("CHKFONT", &[black]);
        let chk_saitama = b.add_func_call("CHKFONT", &[saitama]);
        let chk_custom = b.add_func_call("CHKFONT", &[custom]);
        let chk_state = b.add_func_call("CHKFONT", &[state_font]);
        let width = b.add_func_call("CLIENTWIDTH", &[]);
        let height = b.add_func_call("CLIENTHEIGHT", &[]);
        (
            simple_kernel(b),
            [chk_black, chk_saitama, chk_custom, chk_state, width, height],
        )
    }

    fn pseudo_int(k: &mut KernelExec, name: &str) -> i64 {
        let p = k.sys.resolve_pseudo(name).expect("known pseudo");
        k.sys_pseudo_int(&p, &[]).unwrap()
    }

    fn pseudo_str(k: &mut KernelExec, name: &str) -> String {
        let p = k.sys.resolve_pseudo(name).expect("known pseudo");
        String::from_utf16_lossy(k.sys_pseudo_str(&p).unwrap().units())
    }

    struct CustomHostQuery;

    impl HostQueryPort for CustomHostQuery {
        fn font_available(&self, name: &str) -> bool {
            name == "custom"
        }

        fn client_pixel_size(&self) -> Option<(i64, i64)> {
            Some((1234, 777))
        }

        fn last_load_info(&self) -> Option<LastLoadInfo> {
            Some(LastLoadInfo {
                version: 42,
                number: 7,
                text: ErbStr::from_str("custom-slot7"),
            })
        }

        fn is_timeout(&self) -> Option<bool> {
            Some(true)
        }

        fn debug_context(&self) -> Option<DebugContext> {
            Some(DebugContext {
                line: 321,
                file: ErbStr::from_str("custom.ERB"),
                function: ErbStr::from_str("CUSTOM_FN"),
            })
        }

        fn emuera_version(&self) -> Option<String> {
            Some("9.999.custom".to_string())
        }
    }

    #[test]
    fn injected_host_query_port_drives_real_exec_queries() {
        let (mut k, exprs) = query_expr_kernel();
        let mut host = HostBundle::new();
        host.set_host_query_port(Some(Box::new(CustomHostQuery)));
        k.set_host(host);

        assert_eq!(k.eval_int(exprs[0]).unwrap(), 0, "reported black unavailable");
        assert_eq!(k.eval_int(exprs[1]).unwrap(), 0, "reported Saitamaar unavailable");
        assert_eq!(k.eval_int(exprs[2]).unwrap(), 1, "custom font available");
        assert_eq!(k.eval_int(exprs[3]).unwrap(), 0);
        assert_eq!(k.eval_int(exprs[4]).unwrap(), 1234);
        assert_eq!(k.eval_int(exprs[5]).unwrap(), 777);
        assert_eq!(pseudo_int(&mut k, "LASTLOAD_VERSION"), 42);
        assert_eq!(pseudo_int(&mut k, "LASTLOAD_NO"), 7);
        assert_eq!(pseudo_str(&mut k, "LASTLOAD_TEXT"), "custom-slot7");
        assert_eq!(pseudo_int(&mut k, "ISTIMEOUT"), 1);
        assert_eq!(pseudo_int(&mut k, "__LINE__"), 321);
        assert_eq!(pseudo_str(&mut k, "__FILE__"), "custom.ERB");
        assert_eq!(pseudo_str(&mut k, "__FUNCTION__"), "CUSTOM_FN");
        assert_eq!(pseudo_str(&mut k, "EMUERA_VERSION"), "9.999.custom");
    }

    #[test]
    fn missing_query_port_keeps_documented_compat_fallback_and_state_override_works() {
        let (mut k, exprs) = query_expr_kernel();
        // 无 HostBundle：全部走文档化 headless 兼容缺省。
        assert_eq!(k.eval_int(exprs[0]).unwrap(), 1);
        assert_eq!(k.eval_int(exprs[1]).unwrap(), 1);
        assert_eq!(k.eval_int(exprs[2]).unwrap(), 0);
        assert_eq!(k.eval_int(exprs[4]).unwrap(), COMPAT_CLIENT_WIDTH_PX);
        assert_eq!(k.eval_int(exprs[5]).unwrap(), COMPAT_CLIENT_HEIGHT_PX);
        assert_eq!(pseudo_int(&mut k, "LASTLOAD_VERSION"), COMPAT_LAST_LOAD_VERSION);
        assert_eq!(pseudo_int(&mut k, "LASTLOAD_NO"), COMPAT_LAST_LOAD_NO);
        assert_eq!(pseudo_str(&mut k, "LASTLOAD_TEXT"), "");
        assert_eq!(pseudo_int(&mut k, "ISTIMEOUT"), COMPAT_IS_TIMEOUT);
        assert_eq!(pseudo_int(&mut k, "__LINE__"), COMPAT_DEBUG_LINE);
        assert_eq!(pseudo_str(&mut k, "__FILE__"), "");
        assert_eq!(pseudo_str(&mut k, "__FUNCTION__"), "");
        assert_eq!(pseudo_str(&mut k, "EMUERA_VERSION"), COMPAT_EMUERA_VERSION);

        // 默认 HostBundle 自带查询状态：字体仍是旧兼容表，尺寸/运行期上下文未配置走缺省。
        k.set_host(HostBundle::new());
        assert_eq!(k.eval_int(exprs[0]).unwrap(), 1);
        assert_eq!(k.eval_int(exprs[1]).unwrap(), 1);
        assert_eq!(k.eval_int(exprs[2]).unwrap(), 0);
        assert_eq!(k.eval_int(exprs[4]).unwrap(), COMPAT_CLIENT_WIDTH_PX);
        assert_eq!(k.eval_int(exprs[5]).unwrap(), COMPAT_CLIENT_HEIGHT_PX);
        assert_eq!(pseudo_int(&mut k, "LASTLOAD_VERSION"), COMPAT_LAST_LOAD_VERSION);
        assert_eq!(pseudo_int(&mut k, "ISTIMEOUT"), COMPAT_IS_TIMEOUT);
        assert_eq!(pseudo_str(&mut k, "EMUERA_VERSION"), COMPAT_EMUERA_VERSION);

        // 显式配置真实运行期快照后覆盖旧兼容读数。
        let mut host = HostBundle::new();
        assert_eq!(host.host_query_port().unwrap().client_pixel_size(), None);
        let state = HostQueryState::new()
            .with_fonts(["state-font"])
            .with_client_pixel_size(800, 600)
            .with_last_load_info(LastLoadInfo {
                version: 8,
                number: 3,
                text: ErbStr::from_str("state-load"),
            })
            .with_timeout(false)
            .with_debug_context(DebugContext {
                line: 99,
                file: ErbStr::from_str("state.ERB"),
                function: ErbStr::from_str("STATE_FN"),
            })
            .with_emuera_version("4.981.state");
        host.set_host_query_state(state);
        k.set_host(host);
        assert_eq!(k.eval_int(exprs[0]).unwrap(), 0);
        assert_eq!(k.eval_int(exprs[1]).unwrap(), 0);
        assert_eq!(k.eval_int(exprs[2]).unwrap(), 0);
        assert_eq!(k.eval_int(exprs[3]).unwrap(), 1);
        assert_eq!(k.eval_int(exprs[4]).unwrap(), 800);
        assert_eq!(k.eval_int(exprs[5]).unwrap(), 600);
        assert_eq!(pseudo_int(&mut k, "LASTLOAD_VERSION"), 8);
        assert_eq!(pseudo_int(&mut k, "LASTLOAD_NO"), 3);
        assert_eq!(pseudo_str(&mut k, "LASTLOAD_TEXT"), "state-load");
        assert_eq!(pseudo_int(&mut k, "ISTIMEOUT"), 0);
        assert_eq!(pseudo_int(&mut k, "__LINE__"), 99);
        assert_eq!(pseudo_str(&mut k, "__FILE__"), "state.ERB");
        assert_eq!(pseudo_str(&mut k, "__FUNCTION__"), "STATE_FN");
        assert_eq!(pseudo_str(&mut k, "EMUERA_VERSION"), "4.981.state");

        // 显式卸载查询端口后回落兼容缺省。
        k.host_mut().unwrap().set_host_query_port(None);
        assert_eq!(k.eval_int(exprs[0]).unwrap(), 1);
        assert_eq!(k.eval_int(exprs[4]).unwrap(), COMPAT_CLIENT_WIDTH_PX);
        assert_eq!(pseudo_int(&mut k, "ISTIMEOUT"), COMPAT_IS_TIMEOUT);
    }

    #[test]
    fn ref_alias_preserves_store_type_errors_instead_of_reporting_oob() {
        let b = ProgramBuilder::new();
        let mut k = simple_kernel(b);
        let results = k.sys.resolve("RESULTS").unwrap();
        let err = k
            .ref_write_int(RefTarget::SysInt { def: results, base: 0 }, 0, 5)
            .unwrap_err();
        let text = code_text(err);
        assert!(
            text.contains("字符串变量") && text.contains("不能写入整数"),
            "store error must survive REF write: {text}"
        );

        let result = k.sys.resolve("RESULT").unwrap();
        let err = k
            .ref_read_str(RefTarget::SysStr { def: result, base: 0 }, 0)
            .unwrap_err();
        let text = code_text(err);
        assert!(
            text.contains("RESULT") && text.contains("字符串") && !text.contains("out of range"),
            "store error must survive REF read: {text}"
        );

        let err = k
            .ref_read_int(RefTarget::LocalInt(u32::MAX), 1)
            .unwrap_err();
        assert!(code_text(err).contains("index out of range"));
    }

    #[test]
    fn local_float_dynamic_growth_is_capped_charged_and_released() {
        let build = || {
            let mut b = ProgramBuilder::new();
            let seven = b.int_const(7);
            b.add_stmt(
                OP_ASSIGN,
                Site::Assign { dst: VarRef::LocalFloat(100), expr: seven },
            );
            simple_kernel(b)
        };

        let mut denied = build();
        denied.set_heap_limit(16);
        let err = denied.call_function("MAIN", 100, 0).unwrap_err();
        assert!(matches!(
            err,
            crate::error::CallError::Erb(ErbError::Exec { kind: ExecErrorKind::OutOfMemory, .. })
        ));
        assert!(denied.locals_float.is_empty(), "budget failure must happen before resize");

        let mut unlimited = build();
        unlimited.call_function("MAIN", 100, 0).unwrap();
        let vars = rusera_vm_ports::BudgetClass::Variables.index();
        assert_eq!(
            unlimited.stats().class_committed[vars], 0,
            "dynamic LOCALF growth is released with its frame"
        );
        assert!(unlimited.locals_float.is_empty());

        let mut huge = build();
        let err = huge
            .write_float_var(
                VarRef::LocalFloat(MAX_DYNAMIC_LOCAL_FLOAT_SLOTS + 1),
                1.0,
            );
        assert!(err.is_err(), "beyond the per-frame LOCALF cap is explicit InvalidOperand");
        assert!(huge.locals_float.is_empty());
    }

    #[test]
    fn regexp_exports_reject_lone_surrogates_instead_of_matching_replacement_char() {
        let re = rusera_vm_builtins::dotnet_regex::compile(".").unwrap();
        let out = regexp_match_units(&re, &[0xD83D, b'a' as u16]).unwrap_err();
        assert!(matches!(
            out,
            regexp_core::RegexUtf16Error::LoneSurrogate {
                part: regexp_core::RegexUtf16Part::Input,
                index: 0,
                unit: 0xD83D,
            }
        ));
        let replacement = rusera_vm_builtins::dotnet_regex::compile("\u{FFFD}").unwrap();
        assert!(regex_hit_units(&replacement, &[0xD83D], true).is_err());
        assert!(regex_hit_units(&replacement, &[0xDC00], true).is_err());
        let out = regexp_match_units(&re, &[0xD83D, 0xDE00, b'a' as u16]).unwrap();
        assert_eq!(out.count, 2);
        assert_eq!(out.groups[0].units(), &[0xD83D, 0xDE00]);
        assert_eq!(out.groups[1].units(), &[b'a' as u16]);
    }
}
