//! W21-L4 Golden lane 执行侧：12 条 no-fields 长尾语句 + opcode245 `_CALL_STR`。
//!
//! 站点 [`Site::W21L4`]（`OP_W21_L4`）由 runtime 适配器在 `lower_stmt.rs` 的
//! `[W21-L4]` 标记段与 `lower_driver.rs` 的 245 臂构造，经 `dispatch.rs` 注册到本处理器。
//!
//! 语义权威（只读参考，行号随 1.824 基线）：
//! - 角色族：ADDCOPYCHARA/COPYCHARA/SWAPCHARA/PICKUPCHARA 接 `rusera-vm-store` 真实现
//!   （`store.rs` 的 `add_copy_character`/`copy_character`/`swap_characters`/`pickup_characters`），
//!   锚 C# `VariableEvaluator.cs:1288-1395`、Kotlin `VariableStore.kt:2441-2559`。
//! - PUTFORM：追加到系统 0 维串 `SAVEDATA_TEXT`（C# `Process.cs:1295-1300`；
//!   Kotlin `StatementExecutor.kt:1181-1184`）。
//! - VARSIZE：按变量声明维数写 `RESULT[0..rank)`（C# `Process.cs:1321-1326` +
//!   `VariableEvaluator.cs:1932-1950`；Kotlin `StatementExecutor.kt:2335-2347`）。
//! - POWER：`dest = x^y`（C# `Process.cs:1350-1370`；Kotlin `StatementExecutor.kt:2349-2364`）。
//! - HTML_TAGSPLIT：按 `<...>` 标签切分写入目标串数组（Kotlin `StatementExecutor.kt:2730-2752`
//!   + `:5591-5607`）。
//! - 宿主端口缺口（输入宏开关 / SEQUENCEINPUT / DT_COLUMN_OPTIONS / `_CALL_STR` 运行期实参）
//!   显式 `UnsupportedStatement`，不伪装成功、不做无害空操作。
#![forbid(unsafe_code)]

use rusera_vm_types::{ErbError, ErbReal, ErbStr, ExecErrorKind, Value};

use crate::call::ArgBinding;
use crate::dispatch::Action;
use crate::source::{
    FlatStmtSource, NamedVarLookup, Site, StmtIdx, VarRef, W21L4Site, NO_DST, NO_EXPR, W21L4_ARGS_MAX,
    VAR_ARG_STR, VAR_GLOBAL_STR, VAR_LOCAL_STR,
};
use crate::vm::KernelExec;

/// [`Site::W21L4`] 的 `kind` 取值（与 runtime lowering 侧约定一致）。
pub(crate) mod kind {
    /// ADDCOPYCHARA（a=源角色号）。
    pub const ADD_COPY_CHARA: u8 = 1;
    /// COPYCHARA（a=源，b=目标）。
    pub const COPY_CHARA: u8 = 2;
    /// SWAPCHARA（a,b）。
    pub const SWAP_CHARA: u8 = 3;
    /// PICKUPCHARA（args[0..arg_count] = 待选角色号列表）。
    pub const PICKUP_CHARA: u8 = 4;
    /// PUTFORM（a=文本表达式）。
    pub const PUTFORM: u8 = 5;
    /// VARSIZE（a=变量名串表达式）。
    pub const VARSIZE: u8 = 6;
    /// POWER（a=x，b=y，dst=目标变量）。
    pub const POWER: u8 = 7;
    /// HTML_TAGSPLIT（a=目标串，b=目标数组名，dst2=可选计数变量；d bit0=有 dst2）。
    pub const HTML_TAGSPLIT: u8 = 8;
    /// DISABLE_INPUT_MACRO（无载荷）。
    pub const DISABLE_INPUT_MACRO: u8 = 9;
    /// ENABLE_INPUT_MACRO（无载荷）。
    pub const ENABLE_INPUT_MACRO: u8 = 10;
    /// SEQUENCEINPUT（a=输入序列文本）。
    pub const SEQUENCEINPUT: u8 = 11;
    /// DT_COLUMN_OPTIONS（dt/column/选项/值，宿主显示端口缺口）。
    pub const DT_COLUMN_OPTIONS: u8 = 12;
    /// opcode 245 `_CALL_STR`（a=名字串槽表达式，b=try/jump 位，c=返回槽；运行期实参缺口）。
    pub const CALL_STR: u8 = 13;
}

/// HTML_TAGSPLIT 目标串数组：系统仓储走原名，用户命名数组走帧/全局相对 VarRef。
enum TagSplitDest {
    Sys { name: String, rank: usize, last: usize },
    Named { base: VarRef, rank: usize, last: usize },
}

/// `d` 标志位：HTML_TAGSPLIT 带可选计数目标 `dst2`。
const FLAG_HAS_DST2: u32 = 0x1;
/// `d` 标志位（kind13 `_CALL_STR`）：`dst` 是 TRYCALLSTR/TRYCCALLSTR 的命中标志 int 槽
/// （编译器 family.rs:7455-7456 把 c 槽映射到 dst；与 runtime lower_driver.rs 245 臂约定一致）。
const FLAG_CALL_STR_HIT_DST: u32 = 0x2;
/// `d` 高位：`_CALL_STR` 的 TRY / JUMP 位（Kotlin Vm.kt:2294-2295，同 198 `_CALL_BY_NAME`）。
const CALL_STR_TRY_BIT: u32 = 0x8000_0000;
const CALL_STR_JUMP_BIT: u32 = 0x4000_0000;

fn eval_str<S: FlatStmtSource>(e: &mut KernelExec<S>, idx: u32) -> Result<ErbStr, ErbError> {
    if idx == NO_EXPR {
        return Ok(ErbStr::empty());
    }
    e.eval_text(idx)
}

/// PICKUPCHARA 参数是否豁免范围检查：仅系统 MASTER/ASSI/TARGET（按定义 code 判定，
/// 不是按名字字面量）。C# `Process.ScriptProc.cs:284`；Kotlin `StatementExecutor`
/// 的 `isSystemVarCode` 同一口径。
fn is_pickup_exempt<S: FlatStmtSource>(e: &KernelExec<S>, arg: u32) -> bool {
    if arg == NO_EXPR {
        return false;
    }
    let rec = e.image().expr(arg);
    if rec.kind != crate::source::EXPR_SYS_INT {
        return false;
    }
    let call = e.image().call_expr(rec.a);
    let name = String::from_utf16_lossy(e.image().string(call.name));
    ["MASTER", "ASSI", "TARGET"].iter().any(|probe| {
        rusera_vm_store::var_size::variable_code(probe)
            .is_some_and(|code| e.system_store().is_system_var_code(&name, code))
    })
}

/// 把 W21L4 语句派发到宿主有状态通道（`HostBundle::invoke_stateful_named`）。
/// 无宿主或宿主未注册该语句时显式报错（fail-closed，不做无害空操作）；
/// 命令的真实状态变更（输入宏开关 / 序列）经 `HostBundle::invoke_stateful_statement`
/// 进 builtins Input 域（DISABLE/ENABLE_INPUT_MACRO、SEQUENCEINPUT）。
fn dispatch_host_statement<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    name: &str,
    args: &[Option<Value>],
) -> Result<Value, ErbError> {
    let source_line = e.current_source_line();
    let Some(host) = e.host_mut() else {
        return Err(e.exec_error(
            ExecErrorKind::UnsupportedStatement,
            &format!("{name}: 无宿主端口（HostBundle 未注入），语句无法派发"),
        ));
    };
    host.invoke_stateful_statement_at(name, args, source_line).map_err(|err| {
        e.exec_error(
            ExecErrorKind::UnsupportedStatement,
            &format!("{name}: 宿主状态派发失败: {err:?}"),
        )
    })
}

/// W22-L4：opcode245 `_CALL_STR` 运行期串解析（对齐 Kotlin `ProcessRuntime.kt:2984-3026`
/// 的文法：`NAME(实参…)` / `NAME, 实参…` / `NAME`）。Rust exec 无源码表达式求值器，
/// 语料经 FORM 展开后实参均为字面量（`UI_Container_Framework.ERB:386` `FUNC(3)`、
/// `:402` `FUNC(3,{RESULT})`、`TEST.ERB:13` `TRYCCALLSTR RESULTS` 无参），故只接受
/// 字面量实参；非字面量/畸形显式 `Err`（fail-closed，不伪装调用成功）。
/// 返回 `None` 表示 Blank（空串/全空白，Kotlin `Vm.kt:2361-2369` 顺序执行下一条）。
fn parse_runtime_call(raw: &str) -> Result<Option<(String, Vec<Value>)>, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(None);
    }
    // 函数名读到 `(`/`,`/`[`/`;`/空白为止（ProcessRuntime.kt:2989 readString 终止集）。
    let name_end = s
        .find(|c: char| matches!(c, '(' | ',' | '[' | ';' | ' ' | '\t' | '\n' | '\r'))
        .unwrap_or(s.len());
    let name = s[..name_end].trim().to_string();
    if name.is_empty() {
        return Ok(None);
    }
    let rest = s[name_end..].trim_start();
    let args = if let Some(inner) = rest.strip_prefix('(') {
        let close = find_matching_paren(inner)?;
        split_top_level_commas(&inner[..close])
            .into_iter()
            .map(|tok| parse_literal_arg(&tok))
            .collect::<Result<Vec<_>, _>>()?
    } else if let Some(after_comma) = rest.strip_prefix(',') {
        split_top_level_commas(after_comma)
            .into_iter()
            .map(|tok| parse_literal_arg(&tok))
            .collect::<Result<Vec<_>, _>>()?
    } else {
        Vec::new()
    };
    Ok(Some((name, args)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_tag_split_preserves_lone_surrogates_without_lossy_roundtrip() {
        let units = [
            0xD800u16,
            b'<' as u16,
            b'b' as u16,
            b'>' as u16,
            0xDC00u16,
        ];
        let parts = html_tag_split(&units).expect("closed tag");
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0].units(), &[0xD800]);
        assert_eq!(parts[1].units(), &[b'<' as u16, b'b' as u16, b'>' as u16]);
        assert_eq!(parts[2].units(), &[0xDC00]);
        assert!(html_tag_split(&[0xD800, b'<' as u16, b'b' as u16]).is_none());
    }
}

/// 找 `(` 之后内容里与首字符 `(` 配对的 `)` 下标（尊重引号与嵌套括号）。
fn find_matching_paren(s: &str) -> Result<usize, String> {
    let mut depth = 1i32;
    let mut in_str: Option<char> = None;
    let mut esc = false;
    for (i, c) in s.char_indices() {
        if let Some(q) = in_str {
            if esc {
                esc = false;
                continue;
            }
            if c == '\\' {
                esc = true;
                continue;
            }
            if c == q {
                in_str = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => in_str = Some(c),
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(i);
                }
            }
            _ => {}
        }
    }
    Err("运行期调用串缺少匹配的 ')'".into())
}

/// 按顶层逗号切分（括号/方括号深度 0、引号外），逐项 trim。
fn split_top_level_commas(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut in_str: Option<char> = None;
    let mut esc = false;
    let mut start = 0usize;
    for (i, c) in s.char_indices() {
        if let Some(q) = in_str {
            if esc {
                esc = false;
                continue;
            }
            if c == '\\' {
                esc = true;
                continue;
            }
            if c == q {
                in_str = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => in_str = Some(c),
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                out.push(s[start..i].trim().to_string());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(s[start..].trim().to_string());
    out
}

/// 单个运行期实参字面量：空位 → int 0（ProcessRuntime.kt:3033-3036 null 占位）；
/// 引号串 → Str；十进制/十六进制整数 → Int；浮点 → Real；其余显式 Err。
fn parse_literal_arg(tok: &str) -> Result<Value, String> {
    let t = tok.trim();
    if t.is_empty() {
        return Ok(Value::Int(0));
    }
    let quote = if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        Some('"')
    } else if t.len() >= 2 && t.starts_with('\'') && t.ends_with('\'') {
        Some('\'')
    } else {
        None
    };
    if let Some(_q) = quote {
        let inner = &t[1..t.len() - 1];
        // 单趟反转义：反斜杠只消费紧随的一个字符；顺序 replace 会把 `\\\"` 再次改写。
        let mut unescaped = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(escaped) = chars.next() {
                    unescaped.push(escaped);
                } else {
                    unescaped.push('\\');
                }
            } else {
                unescaped.push(c);
            }
        }
        return Ok(Value::Str(ErbStr::from_str(&unescaped)));
    }
    if let Ok(v) = t.parse::<i64>() {
        return Ok(Value::Int(v));
    }
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        if let Ok(v) = i64::from_str_radix(hex, 16) {
            return Ok(Value::Int(v));
        }
    }
    if let Ok(f) = t.parse::<f64>() {
        return Ok(Value::Real(ErbReal(f)));
    }
    Err(format!("运行期调用实参 `{t}` 不是字面量（Rust 运行期通道不做源码表达式求值）"))
}

/// HTML_TAGSPLIT 切分（逐字对齐 Kotlin `htmlTagSplit`，StatementExecutor.kt:5591-5607）：
/// 文本段与 `<...>` 标签段交替产出；存在未闭合 `<`（无 `>`）时返回 `None`。
/// 全程在 UTF-16 code unit 上切片，孤立代理项原样保留。
fn html_tag_split(units: &[u16]) -> Option<Vec<ErbStr>> {
    const LT: u16 = b'<' as u16;
    const GT: u16 = b'>' as u16;
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < units.len() {
        let Some(rel) = units[pos..].iter().position(|&u| u == LT) else {
            // 最后一个标签之后（或整串没有 '<'）的纯文本尾部仍是一个文本段；
            // 只有已出现 '<' 而缺 '>'（下一轮在 GT 查找失败）才算未闭合标签。
            out.push(ErbStr::from_units(&units[pos..]));
            break;
        };
        let lt = pos + rel;
        if lt > pos {
            out.push(ErbStr::from_units(&units[pos..lt]));
        }
        let gt = lt + units[lt..].iter().position(|&u| u == GT)?;
        out.push(ErbStr::from_units(&units[lt..=gt]));
        pos = gt + 1;
    }
    Some(out)
}

/// W21-L4 统一处理器。
pub(crate) fn h_w21_l4<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let Site::W21L4(payload) = e.image().site(pc)
    else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "w21l4 site mismatch"));
    };
    let W21L4Site {
        kind,
        a,
        b,
        c: _c,
        d,
        dst,
        num_dst,
        args_start,
        arg_count,
    } = *payload;

    match kind {
        kind::ADD_COPY_CHARA => {
            let src = e.eval_int(a)?;
            e.system_store_mut()
                .add_copy_character(src)
                .map_err(crate::sysvar::map_fault)?;
            Ok(Action::Next)
        }
        kind::COPY_CHARA => {
            let from = e.eval_int(a)?;
            let to = e.eval_int(b)?;
            e.system_store_mut()
                .copy_character(from, to)
                .map_err(crate::sysvar::map_fault)?;
            Ok(Action::Next)
        }
        kind::SWAP_CHARA => {
            let x = e.eval_int(a)?;
            let y = e.eval_int(b)?;
            e.system_store_mut()
                .swap_characters(x, y)
                .map_err(crate::sysvar::map_fault)?;
            Ok(Action::Next)
        }
        kind::PICKUP_CHARA => {
            // [rall-l4] 变长实参改侧表：先把表达式下标取到栈缓冲（`W21L4_ARGS_MAX` 与旧
            // 内联数组同宽），再逐项求值 —— 避免 `&self.image()` 与 `&mut self` 的借用冲突，
            // 也保持「不足 arg_count 条即 fail-closed」这条旧判据。
            let raw = e.image().w21l4_args(args_start, arg_count);
            if raw.len() != arg_count as usize {
                return Err(e.exec_error(ExecErrorKind::SiteMismatch, "w21l4 args side table out of range"));
            }
            let mut buf = [NO_EXPR; W21L4_ARGS_MAX];
            buf[..raw.len()].copy_from_slice(raw);
            let active = e.system_store().active_chara_count() as i64;
            let mut nos = Vec::with_capacity(arg_count as usize);
            for (i, &arg) in buf.iter().take(arg_count as usize).enumerate() {
                let value = e.eval_int(arg)?;
                // C# Process.ScriptProc.cs:284 / Kotlin StatementExecutor：MASTER/ASSI/TARGET
                // 变量引用豁免（可合法取 -1）；其余参数逐条检查 0 <= v < active，报第 i+1 个。
                if !is_pickup_exempt(e, arg) && (value < 0 || value >= active) {
                    return Err(e.code_error(&format!(
                        "命令PICKUPCHARA的第{}个参数的值({value})超过角色列表的范围",
                        i + 1
                    )));
                }
                nos.push(value);
            }
            e.system_store_mut()
                .pickup_characters(&nos)
                .map_err(crate::sysvar::map_fault)?;
            Ok(Action::Next)
        }
        kind::PUTFORM => {
            // C# Process.cs:1295-1300：`SAVEDATA_TEXT += text`；store 侧为系统 0 维串。
            let text = eval_str(e, a)?;
            let store = e.system_store_mut();
            let mut units = store
                .read_str("SAVEDATA_TEXT", &[])
                .map_err(crate::sysvar::map_fault)?
                .units()
                .to_vec();
            units.extend_from_slice(text.units());
            let merged = ErbStr::from_units(&units);
            store
                .write_str("SAVEDATA_TEXT", &[], &merged)
                .map_err(crate::sysvar::map_fault)?;
            Ok(Action::Next)
        }
        kind::VARSIZE => {
            // Kotlin StatementExecutor.kt:2335-2347：按 resolveVarInfo 的 dimension 写 RESULT。
            let name = eval_str(e, a)?;
            let name_s = name.to_string();
            let fn_id = e.frames.last().map(|f| f.fn_id).unwrap_or(u32::MAX);
            let rank = {
                match e.image().named_user_var(&name_s, fn_id) {
                    NamedVarLookup::Found(nv) => (nv.rank as usize, nv.dims),
                    NamedVarLookup::Unsupported(reason) => {
                        return Err(e.exec_error(
                            ExecErrorKind::InvalidOperand,
                            &format!("VARSIZE: 变量 {name_s} 不支持：{reason}"),
                        ))
                    }
                    NamedVarLookup::Missing => {
                        let id = e.sys.resolve(&name_s).ok_or_else(|| {
                            e.exec_error(
                                ExecErrorKind::InvalidOperand,
                                &format!("VARSIZE: 未定义的变量 {name_s}"),
                            )
                        })?;
                        let def = e.sys.def(id).ok_or_else(|| {
                            e.exec_error(ExecErrorKind::Internal, "VARSIZE: system variable def missing")
                        })?;
                        (def.rank as usize, def.dims)
                    }
                }
            };
            let (rank, dims) = rank;
            if rank >= 2 {
                for dim in 0..rank {
                    e.write_int_var(VarRef::GlobalInt(dim as u32), dims[dim] as i64)?;
                }
            } else {
                let len = if rank == 1 { dims[0] as i64 } else { 1 };
                e.write_int_var(VarRef::GlobalInt(0), len)?;
            }
            Ok(Action::Next)
        }
        kind::POWER => {
            // Kotlin StatementExecutor.kt:2349-2364：double 幂 + NaN/Inf/溢出检查后写 long。
            let x = e.eval_int(a)? as f64;
            let y = e.eval_int(b)? as f64;
            let r = x.powf(y);
            if r.is_nan() {
                return Err(e.exec_error(ExecErrorKind::InvalidOperand, "POWER: 幂运算结果不是数值"));
            }
            if r.is_infinite() {
                return Err(e.exec_error(ExecErrorKind::InvalidOperand, "POWER: 幂运算结果无限大"));
            }
            if r >= i64::MAX as f64 || r <= i64::MIN as f64 {
                return Err(e.exec_error(
                    ExecErrorKind::InvalidOperand,
                    "POWER: 幂运算结果超过 64 位带符号整数有效范围",
                ));
            }
            e.write_int_var(dst, r as i64)?;
            Ok(Action::Next)
        }
        kind::HTML_TAGSPLIT => {
            // [rall-l4] 命中标志目标改侧表：`num_dst` 是下标，`u32::MAX`/越界即 fail-closed
            // （旧内联 `dst2: VarRef` 从不使用的路径本来也不写）。
            let dst2 = match e.image().w21l4_num_dst(num_dst) {
                Some(v) => v,
                None => {
                    return Err(e.exec_error(
                        ExecErrorKind::SiteMismatch,
                        "w21l4 num_dst side table out of range",
                    ))
                }
            };
            // Kotlin StatementExecutor.kt:2730-2752 + 5591-5607。
            let target = eval_str(e, a)?;
            let dest_name = eval_str(e, b)?;
            let dest_name_s = dest_name.to_string();
            let parts = html_tag_split(target.units());
            let has_num = d & FLAG_HAS_DST2 != 0;
            match parts {
                None => {
                    // 未闭合标签：num 写 -1，不写目标数组（Kotlin :2737-2740）。
                    if has_num {
                        e.write_int_var(dst2, -1)?;
                    }
                    Ok(Action::Next)
                }
                Some(parts) => {
                    if has_num {
                        e.write_int_var(dst2, parts.len() as i64)?;
                    }
                    // 目标串数组：按末维下标逐段写（Kotlin idx[dim-1]=i，其余维 0）。
                    // 名字不区分大小写；先查降级期用户命名表，再回落系统 store。
                    let fn_id = e.frames.last().map(|f| f.fn_id).unwrap_or(u32::MAX);
                    let dest = match e.image().named_user_var(&dest_name_s, fn_id) {
                        NamedVarLookup::Found(nv) => {
                            let base = match nv.kind {
                                VAR_GLOBAL_STR => VarRef::GlobalStr(nv.base),
                                VAR_LOCAL_STR => VarRef::LocalStr(nv.base),
                                VAR_ARG_STR => VarRef::ArgStr(nv.base),
                                _ => {
                                    return Err(e.exec_error(
                                        ExecErrorKind::InvalidOperand,
                                        &format!("HTML_TAGSPLIT: 变量 {dest_name_s} 不是字符串数组"),
                                    ))
                                }
                            };
                            if nv.rank == 0 {
                                return Err(e.exec_error(
                                    ExecErrorKind::InvalidOperand,
                                    &format!("HTML_TAGSPLIT: 变量 {dest_name_s} 不是数组"),
                                ));
                            }
                            let rank = nv.rank as usize;
                            let last = nv.dims[rank - 1] as usize;
                            TagSplitDest::Named { base, rank, last }
                        }
                        NamedVarLookup::Unsupported(reason) => {
                            return Err(e.exec_error(
                                ExecErrorKind::InvalidOperand,
                                &format!("HTML_TAGSPLIT: 变量 {dest_name_s} 不支持：{reason}"),
                            ))
                        }
                        NamedVarLookup::Missing => {
                            let id = e.sys.resolve(&dest_name_s).ok_or_else(|| {
                                e.exec_error(
                                    ExecErrorKind::InvalidOperand,
                                    &format!("HTML_TAGSPLIT: 未定义的变量 {dest_name_s}"),
                                )
                            })?;
                            let def = e.sys.def(id).ok_or_else(|| {
                                e.exec_error(ExecErrorKind::Internal, "HTML_TAGSPLIT: system variable def missing")
                            })?;
                            if def.typ != rusera_vm_store::VarType::Str || def.rank == 0 {
                                return Err(e.exec_error(
                                    ExecErrorKind::InvalidOperand,
                                    &format!("HTML_TAGSPLIT: 变量 {dest_name_s} 不是字符串数组"),
                                ));
                            }
                            let rank = def.rank as usize;
                            TagSplitDest::Sys {
                                name: def.name.clone(),
                                rank,
                                last: def.dims[rank - 1] as usize,
                            }
                        }
                    };
                    let (rank, last_dim) = match &dest {
                        TagSplitDest::Sys { rank, last, .. } | TagSplitDest::Named { rank, last, .. } => (*rank, *last),
                    };
                    let n = parts.len().min(last_dim);
                    for i in 0..n {
                        let mut idx = vec![0i64; rank.max(1)];
                        if rank >= 1 {
                            idx[rank - 1] = i as i64;
                        }
                        match &dest {
                            TagSplitDest::Sys { name, .. } => {
                                e.system_store_mut()
                                    .write_str(name, &idx, &parts[i])
                                    .map_err(crate::sysvar::map_fault)?;
                            }
                            TagSplitDest::Named { base, .. } => {
                                let off = u32::try_from(i).map_err(|_| {
                                    e.exec_error(ExecErrorKind::InvalidOperand, "HTML_TAGSPLIT index overflow")
                                })?;
                                let shifted = match *base {
                                    VarRef::GlobalStr(b) => b.checked_add(off).map(VarRef::GlobalStr),
                                    VarRef::LocalStr(b) => b.checked_add(off).map(VarRef::LocalStr),
                                    VarRef::ArgStr(b) => b.checked_add(off).map(VarRef::ArgStr),
                                    _ => None,
                                }
                                .ok_or_else(|| {
                                    e.exec_error(ExecErrorKind::InvalidOperand, "HTML_TAGSPLIT index overflow")
                                })?;
                                e.write_str_var(shifted, parts[i].clone())?;
                            }
                        }
                    }
                    Ok(Action::Next)
                }
            }
        }
        kind::DISABLE_INPUT_MACRO => {
            // C# Creator.Method.cs:9717-9721（inputMacroEnabled=false）；
            // Kotlin StatementExecutor.kt:627-633（ctx.inputMacroEnabled=false，wait 时随请求下发）。
            // 经宿主 stateful 通道落 HostInput 宏开关；builtins 注册臂与 wait 消费由 lead hunk 接线。
            dispatch_host_statement(e, "DISABLE_INPUT_MACRO", &[Some(Value::Int(0))])?;
            Ok(Action::Next)
        }
        kind::ENABLE_INPUT_MACRO => {
            // C# Creator.Method.cs:9732-9736（inputMacroEnabled=true）。
            dispatch_host_statement(e, "ENABLE_INPUT_MACRO", &[Some(Value::Int(1))])?;
            Ok(Action::Next)
        }
        kind::SEQUENCEINPUT => {
            // C# Creator.Method.cs:9699-9704（sequenceInputValue=arg0.GetStrValue()；hasSequenceInput=true）；
            // Kotlin StatementExecutor.kt:692-696（sequenceInput(ctx).submit(...)，下一次 waitInput 首部消费）。
            let text = eval_str(e, a)?;
            dispatch_host_statement(e, "SEQUENCEINPUT", &[Some(Value::Str(text))])?;
            Ok(Action::Next)
        }
        kind::DT_COLUMN_OPTIONS => {
            // C# FunctionIdentifier.cs:2539-2578：缺表 RESULT=-1（:2547）、缺列 RESULT=0（:2552）、
            // 仅 Default 选项写列默认值（:2561-2574，串写 DefaultValue、int 经 ConvertInt）。
            // dt/column/各 Default 值已由 lowering 打包（a/b/args）；专用通道返回 Option：
            // Some(code) 写 RESULT（缺表/缺列），None=成功（C# 成功路径不写 RESULT）。
            let dt = eval_str(e, a)?;
            let column = eval_str(e, b)?;
            let mut host_args: Vec<Option<Value>> =
                vec![Some(Value::Str(dt)), Some(Value::Str(column))];
            // [rall-l4] 实参改侧表（同 PICKUP_CHARA：先取下标到栈缓冲，再逐项求值）。
            let raw = e.image().w21l4_args(args_start, arg_count);
            if raw.len() != arg_count as usize {
                return Err(e.exec_error(
                    ExecErrorKind::SiteMismatch,
                    "w21l4 args side table out of range",
                ));
            }
            let mut buf = [NO_EXPR; W21L4_ARGS_MAX];
            buf[..raw.len()].copy_from_slice(raw);
            for &arg in buf.iter().take(arg_count as usize) {
                host_args.push(Some(e.eval_value(arg)?));
            }
            let source_line = e.current_source_line();
            let Some(host) = e.host_mut() else {
                return Err(e.exec_error(
                    ExecErrorKind::UnsupportedStatement,
                    "DT_COLUMN_OPTIONS: 无宿主端口（HostBundle 未注入），语句无法派发",
                ));
            };
            let outcome = host.invoke_dt_column_options_at(&host_args, source_line).map_err(|err| {
                e.exec_error(
                    ExecErrorKind::UnsupportedStatement,
                    &format!("DT_COLUMN_OPTIONS: 宿主状态派发失败: {err:?}"),
                )
            })?;
            if let Some(code) = outcome {
                e.write_int_var(VarRef::GlobalInt(0), code)?;
            }
            Ok(Action::Next)
        }
        kind::CALL_STR => {
            // opcode245 `_CALL_STR`：整串运行期解析 + 实参通道（Kotlin Vm.kt:2286-2397）。
            // 名称与字面量实参都在串里，运行期解析后经 Action::CallTyped 走与 _CALL_BY_NAME
            // 相同的压帧/绑定路径（call.rs push_callee_typed），不再显式 Unsupported。
            let raw = eval_str(e, a)?;
            let is_try = d & CALL_STR_TRY_BIT != 0;
            let is_jump = d & CALL_STR_JUMP_BIT != 0;
            let has_hit = d & FLAG_CALL_STR_HIT_DST != 0;
            let (name, call_args) = match parse_runtime_call(&raw.to_string()) {
                Ok(Some(v)) => v,
                Ok(None) => {
                    // Blank：空串/全空白不调用；TRYC 命中标志写 0（Vm.kt:2361-2369）。
                    if has_hit {
                        e.write_int_var(dst, 0)?;
                    }
                    return Ok(Action::Next);
                }
                Err(msg) => {
                    // Failed：实参非字面量/畸形。TRY 系按官方 Failed 容错写 0 跳过
                    // （Vm.kt:2388-2395）；非 TRY 显式报错，不伪装成功。
                    if !is_try {
                        return Err(e.exec_error(
                            ExecErrorKind::InvalidOperand,
                            &format!("_CALL_STR: {msg}"),
                        ));
                    }
                    if has_hit {
                        e.write_int_var(dst, 0)?;
                    }
                    return Ok(Action::Next);
                }
            };
            let Some(callee) = e.image().resolve_function(&name) else {
                if !is_try {
                    // 官方 NotDefinedFunc 文案（Vm.kt:2378，与 _CALL_BY_NAME 共用）。
                    return Err(e.exec_error(
                        ExecErrorKind::UnknownFunction,
                        &format!("没有找到指定的函数\"@{name}\""),
                    ));
                }
                // NotFound：TRY 系不调用、跳过本行；TRYC 命中标志写 0 顺落 CATCH（Vm.kt:2371-2386）。
                if has_hit {
                    e.write_int_var(dst, 0)?;
                }
                return Ok(Action::Next);
            };
            let bindings: Vec<ArgBinding> = call_args.into_iter().map(ArgBinding::Value).collect();
            if has_hit {
                // TRYC：切帧前把命中标志写 1，调用返回值改 NONE（Vm.kt:2350-2355；
                // 对齐 h_call_by_name 的 TRY+dst 分支 dispatch.rs:542-551）。
                e.write_int_var(dst, 1)?;
                return Ok(Action::CallTyped {
                    callee,
                    bindings,
                    dst: NO_DST,
                    ret_str: false,
                    tail: is_jump,
                });
            }
            Ok(Action::CallTyped {
                callee,
                bindings,
                dst: NO_DST,
                ret_str: false,
                tail: is_jump,
            })
        }
        other => Err(e.exec_error(
            ExecErrorKind::SiteMismatch,
            &format!("w21l4 unknown kind {other}"),
        )),
    }
}

#[cfg(test)]
mod literal_unescape_tests {
    use super::*;

    fn decode(inner: &str) -> String {
        let tok = format!("\"{inner}\"");
        match parse_literal_arg(&tok).expect("valid quoted literal") {
            Value::Str(s) => s.to_string(),
            other => panic!("expected string, got {other:?}"),
        }
    }

    #[test]
    fn call_str_unescapes_in_one_pass_without_double_decoding() {
        assert_eq!(decode(r"a\\b"), r"a\b");
        assert_eq!(decode("\\\\\""), "\\\"");
        assert_eq!(decode("\\\\'"), "\\'");
        assert_eq!(decode(r#"a\"b\'c"#), "a\"b'c");
        assert_eq!(decode("tail\\") , "tail\\");
    }
}

#[cfg(test)]
mod pod_host_source_line_tests {
    use super::*;
    use crate::source::{FuncMeta, ProgramBuilder, OP_RETURN};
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
    fn host_statement_dispatch_forwards_current_source_line_to_inner_error() {
        let mut b = ProgramBuilder::new();
        b.globals(1, 0);
        let pc = b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
        b.set_stmt_source_line(pc, 74);
        b.add_func(meta("MAIN", 0, 1));
        let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
        exec.set_host(rusera_vm_host::HostBundle::new());
        let _paused = exec.call_function("MAIN", 0, 0).expect("call pauses at pc 0");
        let err = dispatch_host_statement(&mut exec, "NO_SUCH_HOST_STMT", &[]).unwrap_err();
        match err {
            ErbError::Exec { message, line, .. } => {
                assert_eq!(line, 74);
                let text = message.to_string();
                assert!(text.contains("NO_SUCH_HOST_STMT"), "{text}");
                assert!(
                    text.contains("line: 74"),
                    "statement inner host CodeEE must carry current_source_line: {text}"
                );
            }
            other => panic!("expected Exec wrapper, got {other:?}"),
        }
    }
}
