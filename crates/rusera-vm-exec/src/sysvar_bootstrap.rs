//! `proc/SystemVariableBootstrap.kt` 中**尚未被 runtime 覆盖**的纯函数补缺。
//!
//! 已由 `rusera-vm-runtime/src/global_dims.rs` 完整覆盖、本模块**不重复**的部分：
//! - `stripComment`（`global_dims.rs:103`，引号外 `;` 到行尾、引号内 `\` 带过下一字符）；
//! - `splitDeclaration`（`global_dims.rs:144`，`#DIM/#DIMS/#DIMF` 关键字归一）；
//! - `install`/`rememberConstant`/`DimParser` 不动点装载（`global_dims.rs` 的 `GlobalPlan`）。
//!
//! 本模块只落 Kotlin 源里其余自洽纯逻辑：ERB 函数外 `#DIM` 来源闸（CMP-89）、
//! `SystemSaveInBinary` 取值口径、未解析常量消息分类。
// 锚：proc/SystemVariableBootstrap.kt:201

use std::collections::HashMap;

/// ERB 函数外 `#DIM` 无效的丢弃理由（`SystemVariableBootstrap.kt:207-209`）。
pub const ERB_FUNCTION_DIM_REASON: &str = "ERB 函数外 #DIM 无效：原版 InvalidSharp（ErbLoader.cs:413-423，warn 1）丢弃，全局用户变量只从 ERH 装载（Process.cs:309/:313）";

/// 通用 InvalidSharp 诊断文案（`SystemVariableBootstrap.kt:226-227`）。
pub const INVALID_SHARP_REASON: &str = "# 行只能在函数声明后立刻使用（原版 InvalidSharp，ErbLoader.cs:413-423，warn 1 丢弃该行）";

/// 全局 REF 声明拒绝文案（`SystemVariableBootstrap.kt:238-240`）。
pub const GLOBAL_REF_DECL_REASON: &str = "全局 REF 变量声明在当前版本不可用：该功能不能在现版本使用（ErhLoader.cs:262-265 抛 NotImplCodeEE，:328-331 catch(CodeEE) ⇒ Warn level 2 且不注册）";

/// 一条顶层声明原文（`SystemVariableBootstrap.kt:89`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawDeclaration {
    pub raw: String,
    pub file: String,
    pub line: i32,
}

/// 一条装载失败留痕（`SystemVariableBootstrap.kt:91`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BootstrapFailure {
    pub file: String,
    pub line: i32,
    pub raw: String,
    pub message: String,
}

/// 来源判定：ERB 文件里的全局 `#DIM` ⇒ 原版按 `InvalidSharp` 丢弃（CMP-89，`SystemVariableBootstrap.kt:201-204`）。
///
/// 只看扩展名（大小写不敏感），不猜来源；无扩展名的合成来源（如 `TEST`）照常注册。
pub fn is_discarded_erb_dim_source(file: &str) -> bool {
    let name = file.rsplit(['/', '\\']).next().unwrap_or(file);
    name.to_ascii_lowercase().ends_with(".erb")
}

/// 收集点来源闸（CMP-89 唯一实现，`SystemVariableBootstrap.kt:259-272`）：
/// 丢掉 ERB 函数外的 `#DIM/#DIMS` 原文，每条写进 `discarded`，返回保留者（原序）。
pub fn filter_erb_function_dim_declarations(
    declarations: &[RawDeclaration],
    discarded: &mut Vec<BootstrapFailure>,
) -> Vec<RawDeclaration> {
    let mut kept = Vec::with_capacity(declarations.len());
    for d in declarations {
        if !is_discarded_erb_dim_source(&d.file) {
            kept.push(d.clone());
            continue;
        }
        discarded.push(BootstrapFailure {
            file: d.file.clone(),
            line: d.line,
            raw: d.raw.clone(),
            message: format!("{ERB_FUNCTION_DIM_REASON}：{}", d.raw.chars().take(80).collect::<String>()),
        });
    }
    kept
}

/// `SystemSaveInBinary` 覆盖表认的两种标签形（`SystemVariableBootstrap.kt:449-452`），
/// 顺序即冲突时的优先级：规范英文标签优先于日文标签。
const SYSTEM_SAVE_IN_BINARY_KEYS: [&str; 2] = [
    "USE THE BINARY FORMAT FOR SAVING DATA",
    "セーブデータをバイナリ形式で保存する",
];

/// `SystemSaveInBinary` 唯一取值口径（`SystemVariableBootstrap.kt:292-299`）：
/// 覆盖表键 trim+ASCII 忽略大小写后命中英文/日文标签；值经 [`parse_bool_literal`]；
/// 键缺失或值解析失败 ⇒ false。两个规范标签同时出现时固定取英文标签；同一规范标签
/// 若以多个原始键（空白/大小写变体）出现，取字典序最小的原始键，避免 `HashMap`
/// 迭代顺序决定结果。
pub fn system_save_in_binary_from(overrides: &HashMap<String, String>) -> bool {
    let raw = SYSTEM_SAVE_IN_BINARY_KEYS.iter().find_map(|expected| {
        overrides
            .iter()
            .filter(|(key, _)| key.trim().eq_ignore_ascii_case(expected))
            .min_by_key(|(key, _)| (key.as_str() != *expected, key.as_str()))
            .map(|(_, value)| value.trim())
    });
    let Some(raw) = raw else {
        return false;
    };
    parse_bool_literal(raw).unwrap_or(false)
}

/// 配置布尔词法（`ConfigItem.cs:227-250`）：整数非 0、`YES/TRUE/前` 为真；`NO/FALSE/後` 为假；其余 `None`。
pub fn parse_bool_literal(raw: &str) -> Option<bool> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(n) = t.parse::<i64>() {
        return Some(n != 0);
    }
    match t.to_ascii_uppercase().as_str() {
        "YES" | "TRUE" | "前" => Some(true),
        "NO" | "FALSE" | "後" => Some(false),
        _ => None,
    }
}

/// 未解析常量消息分类（`SystemVariableBootstrap.kt:465-466`）：
/// 尺寸标识符 / 字符串初值常量未命中 = 可等下一轮；其余错误直接记失败。
pub fn is_unresolved_constant(kind: rusera_vm_vars::DimErrorKind) -> bool {
    kind.is_unresolved_constant()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn erb_source_gate_filters_only_erb_extension() {
        assert!(is_discarded_erb_dim_source("ERB/MAIN.ERB"));
        assert!(is_discarded_erb_dim_source("ERB\\main.erb"));
        assert!(!is_discarded_erb_dim_source("ERB/Resource.ERH"));
        assert!(!is_discarded_erb_dim_source("TEST"));
        assert!(!is_discarded_erb_dim_source("main.erbh"));
    }

    #[test]
    fn filter_records_discarded_and_keeps_order() {
        let decls = vec![
            RawDeclaration { raw: "#DIM A = 1".into(), file: "ERB/a.ERB".into(), line: 10 },
            RawDeclaration { raw: "#DIM B = 2".into(), file: "ERH/b.ERH".into(), line: 2 },
            RawDeclaration { raw: "#DIM C = 3".into(), file: "ERB/c.erb".into(), line: 30 },
        ];
        let mut discarded = Vec::new();
        let kept = filter_erb_function_dim_declarations(&decls, &mut discarded);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].file, "ERH/b.ERH");
        assert_eq!(discarded.len(), 2);
        assert_eq!(discarded[0].line, 10);
        assert!(discarded[0].message.contains("InvalidSharp"));
    }

    #[test]
    fn system_save_in_binary_parses_forms_and_defaults_false() {
        let mut m = HashMap::new();
        m.insert("USE THE BINARY FORMAT FOR SAVING DATA".to_string(), "YES".to_string());
        assert!(system_save_in_binary_from(&m));
        m.insert("USE THE BINARY FORMAT FOR SAVING DATA".to_string(), "1".to_string());
        assert!(system_save_in_binary_from(&m));
        m.insert("USE THE BINARY FORMAT FOR SAVING DATA".to_string(), "前".to_string());
        assert!(system_save_in_binary_from(&m));
        m.insert("USE THE BINARY FORMAT FOR SAVING DATA".to_string(), "NO".to_string());
        assert!(!system_save_in_binary_from(&m));
        m.insert("USE THE BINARY FORMAT FOR SAVING DATA".to_string(), "0".to_string());
        assert!(!system_save_in_binary_from(&m));
        m.insert("USE THE BINARY FORMAT FOR SAVING DATA".to_string(), " garbage ".to_string());
        assert!(!system_save_in_binary_from(&m));
        // 日文标签形 + 缺失键。
        let mut jp = HashMap::new();
        jp.insert("セーブデータをバイナリ形式で保存する".to_string(), "TRUE".to_string());
        assert!(system_save_in_binary_from(&jp));
        assert!(!system_save_in_binary_from(&HashMap::new()));
    }

    #[test]
    fn unresolved_constant_predicate() {
        use rusera_vm_vars::DimErrorKind;
        assert!(is_unresolved_constant(DimErrorKind::UnresolvedIntConstant));
        assert!(is_unresolved_constant(DimErrorKind::UnresolvedStringConstant));
        assert!(!is_unresolved_constant(DimErrorKind::Other));
    }

    #[test]
    fn system_save_in_binary_conflicts_resolve_by_canonical_key_order() {
        let en = "USE THE BINARY FORMAT FOR SAVING DATA";
        let jp = "セーブデータをバイナリ形式で保存する";
        for _ in 0..16 {
            let mut a = HashMap::new();
            a.insert(en.to_string(), "YES".to_string());
            a.insert(jp.to_string(), "NO".to_string());
            assert!(system_save_in_binary_from(&a));

            let mut b = HashMap::new();
            b.insert(jp.to_string(), "YES".to_string());
            b.insert(en.to_string(), "NO".to_string());
            assert!(!system_save_in_binary_from(&b));
        }
    }

    #[test]
    fn system_save_in_binary_key_variants_are_deterministic() {
        let mut variants = HashMap::new();
        variants.insert("  use the binary format for saving data ".to_string(), "YES".to_string());
        variants.insert("USE THE BINARY FORMAT FOR SAVING DATA".to_string(), "NO".to_string());
        for _ in 0..16 {
            // Uppercase raw key sorts before the leading-space variant; no capitalization change.
            assert!(!system_save_in_binary_from(&variants));
        }
    }
}
