//! Variable / MacroTable 查询域分派（W28-L3）。
//!
//! 本模块只放行**值参可完整实现**的 7 个名字（`ISDEFINED` + 6 个 ENUM）：
//! - `ISDEFINED(name)`：`SymbolQueryMethods.kt:54-60`；
//! - `ENUMVAR{BEGINS,ENDS,WITH}` / `ENUMMACRO{BEGINS,ENDS,WITH}`：
//!   `SymbolQueryMethods.kt:119-124,282-324`。
//!
//! 其余 `Owner::Variable` 名字（GETVAR/SETVAR/VARSIZE/GETNUM/ARRAYMSORT/...）
//! 要么是 ref-aware（首参 VarRef / 结果数组引用），要么已由 exec 的
//! expr/getvar 通道特判承载（W22/W25/W26），不在本放行面；`ENUMFUNC*` 归
//! `Owner::MacroTable` 且 GETMETH 需用户函数调用通道，同样留 lead 接线。
//!
//! 端口：[`rusera_vm_ports::variable_store::VariableStorePort`]（经 `Hosts::variable_store()`
//! 注入）；未注入时返回 `Unsupported`，不假装可用。

use rusera_vm_ports::variable_store::{EnumAction, EnumKind};
use crate::stateful::{erb_to_string, missing_port, raw_code_err, req_str, StatefulContext};
use rusera_vm_types::{ErbError, ErbStr, Value};

/// 本域已端口分派的全部注册名（`is_implemented` 与测试共用同一常量）。
pub const DISPATCHED_NAMES: &[&str] = &[
    "ISDEFINED",
    "ENUMVARBEGINSWITH",
    "ENUMVARENDSWITH",
    "ENUMVARWITH",
    "ENUMMACROBEGINSWITH",
    "ENUMMACROENDSWITH",
    "ENUMMACROWITH",
];

pub(crate) fn invoke(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    match name {
        "ISDEFINED" => is_defined(name, args, ctx),
        "ENUMVARBEGINSWITH" => enum_names(name, args, ctx, EnumKind::Variable, EnumAction::BeginsWith),
        "ENUMVARENDSWITH" => enum_names(name, args, ctx, EnumKind::Variable, EnumAction::EndsWith),
        "ENUMVARWITH" => enum_names(name, args, ctx, EnumKind::Variable, EnumAction::With),
        "ENUMMACROBEGINSWITH" => enum_names(name, args, ctx, EnumKind::Macro, EnumAction::BeginsWith),
        "ENUMMACROENDSWITH" => enum_names(name, args, ctx, EnumKind::Macro, EnumAction::EndsWith),
        "ENUMMACROWITH" => enum_names(name, args, ctx, EnumKind::Macro, EnumAction::With),
        other => Err(raw_code_err(format!("unexpected variable builtin {other}"))),
    }
}

/// `ISDEFINED(name)`：命中返回 1，否则 0（Kotlin `SymbolQueryMethods.kt:54-60`）。
fn is_defined(name: &str, args: &[Option<Value>], ctx: &mut StatefulContext<'_>) -> Result<Value, ErbError> {
    let sym = req_str(args, 0, name)?;
    let Some(p) = ctx.hosts.variable_store() else {
        return Err(missing_port(name, "VariableStorePort"));
    };
    let defined = p.is_defined(&erb_to_string(sym))?;
    Ok(Value::Int(if defined { 1 } else { 0 }))
}

/// ENUM* 一参值路径：过滤源表名 → 写 RESULTS → 返回 `min(RESULTS 长度, 命中数)`。
///
/// 二参形态在原版恒为 RefString1D 引用（`SymbolQueryMethods.kt:143-155`），
/// 值参路径不可达；exec 侧 evalRef 通道应直接调
/// [`invoke_enum_names_ref`]（lead 接线点，见交付清单）。
fn enum_names(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
    kind: EnumKind,
    action: EnumAction,
) -> Result<Value, ErbError> {
    if args.len() > 1 {
        return Err(raw_code_err(format!(
            "函数 {name} 的第 2 个参数必须是字符串数组变量引用（ref-aware 通道）"
        )));
    }
    let prefix = erb_to_string(req_str(args, 0, name)?);
    let Some(p) = ctx.hosts.variable_store() else {
        return Err(missing_port(name, "VariableStorePort"));
    };
    let matches = filter_enum_names(&p.enum_names(kind)?, &prefix, action);
    let len = p.array_len("RESULTS")?;
    let n = std::cmp::min(len.max(0), matches.len() as i64);
    for (i, matched) in matches.iter().take(n as usize).enumerate() {
        p.write_str_var("RESULTS", i as i64, &ErbStr::from_str(matched))?;
    }
    Ok(Value::Int(n))
}

/// exec evalRef 通道专用：把命中名单写进显式目标字符串数组（整条覆盖，
/// 书写时显式下标被忽略，`SymbolQueryMethods.kt:304-324`）。
///
/// 返回 `min(目标数组长度, 命中数)`。lead 在 exec 解析出 `RefString1D` 的
/// 目标名后调用本函数；builtins 标准 `invoke_stateful` 走值参路径。
pub fn invoke_enum_names_ref(
    ctx: &mut StatefulContext<'_>,
    kind: EnumKind,
    action: EnumAction,
    prefix: &str,
    dest: &str,
) -> Result<i64, ErbError> {
    let Some(p) = ctx.hosts.variable_store() else {
        return Err(missing_port("ENUM*", "VariableStorePort"));
    };
    let matches = filter_enum_names(&p.enum_names(kind)?, prefix, action);
    let len = p.array_len(dest)?;
    let n = std::cmp::min(len.max(0), matches.len() as i64);
    for (i, matched) in matches.iter().take(n as usize).enumerate() {
        p.write_str_var(dest, i as i64, &ErbStr::from_str(matched))?;
    }
    Ok(n)
}

/// 前缀/后缀/包含过滤（Kotlin `SymbolQueryMethods.kt:282-302`）。
///
/// 查询串先 `uppercase()`（Kotlin 全 Unicode 折叠，:288）；空串 → 0 命中；
/// 候选 UTF-16 码元数短于查询串跳过（:292）；命中按源表顺序。
/// ERB 变量/宏名为 ASCII，Unicode 折叠与旧 ASCII 实现等价；非 ASCII 候选也对齐 Kotlin。
fn filter_enum_names(all: &[String], prefix: &str, action: EnumAction) -> Vec<String> {
    let q = prefix.to_uppercase();
    if q.is_empty() {
        return Vec::new();
    }
    let q_len = q.encode_utf16().count();
    all.iter()
        .filter(|k| {
            if k.encode_utf16().count() < q_len {
                return false;
            }
            let ku = k.to_uppercase();
            match action {
                EnumAction::BeginsWith => ku.starts_with(&q),
                EnumAction::EndsWith => ku.ends_with(&q),
                EnumAction::With => ku.contains(&q),
            }
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::filter_enum_names;
    use rusera_vm_ports::variable_store::EnumAction;

    #[test]
    fn enum_filter_source_order_and_rules() {
        let all = vec![
            "ENUMVAR_A".to_string(),
            "ENUMVAR_B".to_string(),
            "ENUMMACRO_X".to_string(),
            "X".to_string(),
        ];
        assert_eq!(
            filter_enum_names(&all, "ENUMVAR", EnumAction::BeginsWith),
            vec!["ENUMVAR_A", "ENUMVAR_B"]
        );
        assert_eq!(
            filter_enum_names(&all, "MACRO", EnumAction::With),
            vec!["ENUMMACRO_X"]
        );
        assert!(filter_enum_names(&all, "", EnumAction::BeginsWith).is_empty());
        // 短于查询串的候选直接跳过（SymbolQueryMethods.kt:295-298）。
        assert!(filter_enum_names(&["AB".into()], "ABC", EnumAction::BeginsWith).is_empty());
        assert_eq!(
            filter_enum_names(&all, "A", EnumAction::EndsWith),
            vec!["ENUMVAR_A"]
        );
        // 全 Unicode 折叠对齐 Kotlin uppercase()（SymbolQueryMethods.kt:288-293）。
        assert_eq!(
            filter_enum_names(&["café".to_string()], "CAFÉ", EnumAction::BeginsWith),
            vec!["café"]
        );
    }
}
