//! 语句层/函数层共读的兼容性开关（源 `core/fn/CompatiOptions.kt`）。
//!
//! `CompatiSPChara`（SP 角色总开关，缺省 false，`ConfigData.cs:106`）。
//! 键匹配口径 = `ConfigData.GetItem` 的「键大写化后比 Name/Text/EngText」；
//! 值解析复用 `rusera_vm_config::value::parse_bool_literal`（`parseBoolLiteral`），
//! 无法解析时保留缺省 false，不报错、不中断装载。

use std::collections::HashMap;

use rusera_vm_config::value::parse_bool_literal;

use crate::config_lookup;

/// 快路径三键（`CompatiOptions.kt:35-39`）：枚举名 / 日文 Text / 英文 EngText。
const SP_CHARA_KEYS: &[&str] = &[
    "COMPATISPCHARA",
    "SPキャラを使用する",
    "ALLOW SP CHARACTERS",
];

/// SP 关闭时**语句层**（`ADDSPCHARA`）错误文案（`CompatiOptions.kt:70-71`）。
pub const SP_CHARA_CONFIG_IS_OFF: &str =
    "SP角色相关功能不可用(请启用兼容性设置「使用SP角色」)";

/// SP 关闭时**函数层**（`GETSPCHARA` 与各 CSV 访问器）错误文案（`CompatiOptions.kt:81-82`）。
pub const SP_CHARACTER_FEATURE_DISABLED: &str =
    "不能在标准设置下使用SP角色相关功能(请启用兼容性设置「使用SP角色」)";

/// `Config.CompatiSPChara` 读出（`CompatiOptions.kt:46-60`）。
///
/// 无宿主 / 键缺失 / 值不可解析 ⇒ `false`（与 `ConfigData.cs:106` 缺省一致）。
/// 快路径按三个已知键精确查（命中即返回，含解析失败回落 false，不再扫表）；
/// 慢路径保留「键 trim 后大小写不敏感」口径（枚举名/日文键的混合大小写形态）。
pub fn sp_chara_enabled(entries: &HashMap<String, String>) -> bool {
    match config_lookup::lookup(entries, SP_CHARA_KEYS) {
        Some(value) => parse_bool_literal(value.trim()).unwrap_or(false),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn fast_path_and_default() {
        assert!(sp_chara_enabled(&map(&[("ALLOW SP CHARACTERS", "YES")])));
        assert!(!sp_chara_enabled(&map(&[("ALLOW SP CHARACTERS", "NO")])));
        assert!(!sp_chara_enabled(&map(&[])));
        // 键在但值不可解析 ⇒ false，且不落到慢路径。
        assert!(!sp_chara_enabled(&map(&[("ALLOW SP CHARACTERS", "maybe")])));
    }

    #[test]
    fn slow_path_case_insensitive() {
        assert!(sp_chara_enabled(&map(&[(" allow sp characters ", "true")])));
        assert!(sp_chara_enabled(&map(&[("compatispchara", "1")])));
        // 同义键并存时按固定候选顺序，不随 HashMap 迭代序摆动。
        assert!(sp_chara_enabled(&map(&[
            (" compatispchara ", "yes"),
            (" allow sp characters ", "no"),
        ])));
        assert!(!sp_chara_enabled(&map(&[
            (" allow sp characters ", "yes"),
            (" compatispchara ", "no"),
        ])));
    }
}
