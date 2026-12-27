//! Kotlin→Rust 移植：`mod/ModStringsRegistry.kt:22`（会话级 mod 自带文案表，按 packageId 隔离）。
//!
//! 文案生命周期跟包走（onLoad 声明、卸载/失败回滚即清空），同一份表被作者读侧与渲染侧
//! 共享，故单点持有。只读面任意线程安全（建表线程写、读侧不就地改结构）；空表近零成本。
//! 键形态闸与上限在声明期（不是读期），坏键当场报错不静默跳过。
//!
//! 本文件移植注册表本体与常量；`LiveStringsApi`/`FailClosedStringsApi`/`adoptStrings`
//! 依赖 mod-api `StringsApi` trait 与 `ModContextImpl`，留待 mod-sdk 宿主面与 Context 波次接线。
//!
//! 锚：`ModStringsRegistry.kt:22`（类）、`:31`（declare）、`:43`（resolve）、
//! `:75`（requireValidKey）、`:85`（requireText）、`:168`（KEY_PATTERN）、`:180`（DEFAULT_MOD_LANGUAGE）。

use std::collections::HashMap;

/// 缺省语言码（`ModStringsRegistry.kt:180`，= `SettingsLanguage.DEFAULT`）。
pub const DEFAULT_MOD_LANGUAGE: &str = "zh";
/// 文案键最大长度（`StringsSpec.MAX_KEY_LENGTH`，mod-api `StringsApi.kt:64`）。
pub const MAX_KEY_LENGTH: usize = 64;
/// 文案原文最大长度（`StringsSpec.MAX_TEXT_LENGTH`，mod-api `StringsApi.kt:67`）。
pub const MAX_TEXT_LENGTH: usize = 512;

#[derive(Debug, Clone)]
struct StringsEntry {
    zh: String,
    en: String,
    ja: String,
}

impl StringsEntry {
    fn text(&self, language: &str) -> &str {
        if language.eq_ignore_ascii_case("en") {
            &self.en
        } else if language.eq_ignore_ascii_case("ja") {
            &self.ja
        } else {
            &self.zh
        }
    }
}

/// 会话级 mod 文案表（`ModStringsRegistry.kt:22`）。
#[derive(Debug, Default)]
pub struct ModStringsRegistry {
    tables: HashMap<String, HashMap<String, StringsEntry>>,
}

impl ModStringsRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// 声明一个键的三语原文；重复声明同键 = 后值覆盖前值。
    /// 返回 `true` = 新键；`false` = 覆盖既有键（`ModStringsRegistry.kt:31`）。
    pub fn declare(
        &mut self,
        package_id: &str,
        key: &str,
        zh: &str,
        en: &str,
        ja: &str,
    ) -> Result<bool, String> {
        if package_id.trim().is_empty() {
            return Err("packageId 不能为空".to_string());
        }
        Self::require_valid_key(package_id, key)?;
        Self::require_text(package_id, key, "zh", zh)?;
        Self::require_text(package_id, key, "en", en)?;
        Self::require_text(package_id, key, "ja", ja)?;

        let table = self.tables.entry(package_id.to_string()).or_default();
        let previous = table.insert(
            key.to_string(),
            StringsEntry { zh: zh.to_string(), en: en.to_string(), ja: ja.to_string() },
        );
        Ok(previous.is_none())
    }

    /// 按语言解析原文：包/键未声明 ⇒ None；语言码未知 ⇒ 回落 ZH（`ModStringsRegistry.kt:43`）。
    pub fn resolve(&self, package_id: &str, key: &str, language: &str) -> Option<String> {
        self.tables
            .get(package_id)
            .and_then(|t| t.get(key))
            .map(|e| e.text(language).to_string())
    }

    /// 本包是否声明过 key（`ModStringsRegistry.kt:47`）。
    pub fn has(&self, package_id: &str, key: &str) -> bool {
        self.tables.get(package_id).map(|t| t.contains_key(key)).unwrap_or(false)
    }

    /// 本包已声明的键集（字典序快照；`ModStringsRegistry.kt:50`）。
    pub fn keys(&self, package_id: &str) -> Vec<String> {
        let mut keys: Vec<String> = self
            .tables
            .get(package_id)
            .map(|t| t.keys().cloned().collect())
            .unwrap_or_default();
        keys.sort();
        keys
    }

    /// 诊断只读：本包已声明键数（未知包 0；`ModStringsRegistry.kt:53`）。
    pub fn size_of(&self, package_id: &str) -> usize {
        self.tables.get(package_id).map(|t| t.len()).unwrap_or(0)
    }

    /// 清空本包文案（卸载/失败回滚/重新装载前；`ModStringsRegistry.kt:56`）。
    pub fn clear(&mut self, package_id: &str) {
        self.tables.remove(package_id);
    }

    /// 全表是否为空（`ModStringsRegistry.kt:61`）。
    pub fn is_empty(&self) -> bool {
        self.tables.is_empty()
    }

    /// 有文案的包数（`ModStringsRegistry.kt:64`）。
    pub fn package_count(&self) -> usize {
        self.tables.len()
    }

    fn require_valid_key(package_id: &str, key: &str) -> Result<(), String> {
        if key.is_empty() {
            return Err(format!("文案键不能为空：{package_id}"));
        }
        if key.encode_utf16().count() > MAX_KEY_LENGTH {
            return Err(format!("文案键超过 {MAX_KEY_LENGTH} 字符：{package_id}.{key}"));
        }
        let valid = key.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-'));
        if !valid {
            return Err(format!("文案键只许小写字母/数字/下划线/点/横线：{package_id}.{key}"));
        }
        Ok(())
    }

    fn require_text(package_id: &str, key: &str, language: &str, text: &str) -> Result<(), String> {
        if text.trim().is_empty() {
            return Err(format!("文案原文不能空白：{package_id}.{key}[{language}]"));
        }
        if text.encode_utf16().count() > MAX_TEXT_LENGTH {
            return Err(format!("文案原文超过 {MAX_TEXT_LENGTH} 字符：{package_id}.{key}[{language}]"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declare_overwrite_and_resolve_languages() {
        let mut reg = ModStringsRegistry::new();
        assert!(reg.declare("pkg", "ui.title", "标题", "Title", "タイトル").unwrap());
        assert!(!reg.declare("pkg", "ui.title", "新标题", "New", "新タイトル").unwrap());
        assert_eq!(reg.resolve("pkg", "ui.title", "zh").as_deref(), Some("新标题"));
        assert_eq!(reg.resolve("pkg", "ui.title", "en").as_deref(), Some("New"));
        assert_eq!(reg.resolve("pkg", "ui.title", "ja").as_deref(), Some("新タイトル"));
        assert_eq!(reg.resolve("pkg", "ui.title", "fr").as_deref(), Some("新标题"));
        assert!(reg.has("pkg", "ui.title"));
        assert_eq!(reg.keys("pkg"), vec!["ui.title".to_string()]);
        assert_eq!(reg.size_of("pkg"), 1);
        assert_eq!(reg.package_count(), 1);
    }

    #[test]
    fn declaration_validation_fail_closed() {
        let mut reg = ModStringsRegistry::new();
        assert!(reg.declare("", "k", "z", "e", "j").is_err());
        assert!(reg.declare("p", "", "z", "e", "j").is_err());
        assert!(reg.declare("p", "BadKey", "z", "e", "j").is_err());
        assert!(reg.declare("p", "k", "  ", "e", "j").is_err());
        let long_key = "a".repeat(MAX_KEY_LENGTH + 1);
        assert!(reg.declare("p", &long_key, "z", "e", "j").is_err());
        let long_text = "x".repeat(MAX_TEXT_LENGTH + 1);
        assert!(reg.declare("p", "k", &long_text, "e", "j").is_err());
        assert!(reg.is_empty());
    }

    #[test]
    fn clear_package_and_unknown_package() {
        let mut reg = ModStringsRegistry::new();
        reg.declare("a", "k", "z", "e", "j").unwrap();
        reg.declare("b", "k", "z", "e", "j").unwrap();
        assert_eq!(reg.package_count(), 2);
        reg.clear("a");
        assert_eq!(reg.size_of("a"), 0);
        assert_eq!(reg.package_count(), 1);
        assert!(reg.resolve("a", "k", "zh").is_none());
        assert!(reg.resolve("b", "k", "zh").is_some());
        assert!(reg.keys("missing").is_empty());
    }
}
