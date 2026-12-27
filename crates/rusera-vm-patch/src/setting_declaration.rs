//! Kotlin→Rust 移植：`patch/SettingDeclaration.kt`（`RT2MANIFEST/5` settings 段声明，core 侧形态）。
//!
//! 形状密复制 mod-api 的 `SettingDecl` 家族：core 声明事务类型不直接引用 SDK 公开类型，
//! 翻译在装载期适配器做。构造期不变量与 Kotlin 逐条一致（线格式解码与装载翻译各拒一次）。
//! 锚：`core-vm/.../core/patch/SettingDeclaration.kt:26`（sealed 家族）、`:43`（键/文本校验）。

use std::fmt;

/// 设置项值类型（Manifest `settings` 段类型标签，线格式只认这四个枚举名）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingType {
    /// 整数。
    Int,
    /// 字符串。
    Str,
    /// 布尔。
    Bool,
    /// 枚举。
    Enum,
}

impl SettingType {
    /// 线格式枚举名（与 Kotlin `SettingType` 同名）。
    pub fn wire_name(self) -> &'static str {
        match self {
            SettingType::Int => "INT",
            SettingType::Str => "STR",
            SettingType::Bool => "BOOL",
            SettingType::Enum => "ENUM",
        }
    }
}

/// 一条作者声明的 mod 设置项（core 侧声明形态）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingDeclaration {
    /// 整数设置项（`min`/`max` 为可选闭区间；越界持久化值读侧回退默认）。
    Int {
        /// 包内唯一键。
        key: String,
        /// 默认值。
        default: i64,
        /// 可选下界（闭区间）。
        min: Option<i64>,
        /// 可选上界（闭区间）。
        max: Option<i64>,
        /// 设置页标题兜底原文（空串 = 用键）。
        title: String,
        /// 设置页说明原文（空串 = 不显示说明行）。
        description: String,
    },
    /// 字符串设置项（不含换行）。
    Str {
        /// 包内唯一键。
        key: String,
        /// 默认值。
        default: String,
        /// 标题。
        title: String,
        /// 说明。
        description: String,
    },
    /// 布尔设置项。
    Bool {
        /// 包内唯一键。
        key: String,
        /// 默认值。
        default: bool,
        /// 标题。
        title: String,
        /// 说明。
        description: String,
    },
    /// 枚举设置项（候选清单声明期固定，默认值必须在清单里）。
    Enum {
        /// 包内唯一键。
        key: String,
        /// 默认值（必须在候选清单内）。
        default: String,
        /// 候选清单（非空、无重复）。
        candidates: Vec<String>,
        /// 标题。
        title: String,
        /// 说明。
        description: String,
    },
}

/// 设置声明构造失败（键/文本/区间/枚举不变量被违反）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingDeclError(pub String);

impl fmt::Display for SettingDeclError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SettingDeclError {}

impl SettingDeclaration {
    /// 本包内唯一的设置项键。
    pub fn key(&self) -> &str {
        match self {
            SettingDeclaration::Int { key, .. }
            | SettingDeclaration::Str { key, .. }
            | SettingDeclaration::Bool { key, .. }
            | SettingDeclaration::Enum { key, .. } => key,
        }
    }

    /// 值类型。
    pub fn setting_type(&self) -> SettingType {
        match self {
            SettingDeclaration::Int { .. } => SettingType::Int,
            SettingDeclaration::Str { .. } => SettingType::Str,
            SettingDeclaration::Bool { .. } => SettingType::Bool,
            SettingDeclaration::Enum { .. } => SettingType::Enum,
        }
    }

    /// 设置页标题兜底原文。
    pub fn title(&self) -> &str {
        match self {
            SettingDeclaration::Int { title, .. }
            | SettingDeclaration::Str { title, .. }
            | SettingDeclaration::Bool { title, .. }
            | SettingDeclaration::Enum { title, .. } => title,
        }
    }

    /// 设置页说明原文。
    pub fn description(&self) -> &str {
        match self {
            SettingDeclaration::Int { description, .. }
            | SettingDeclaration::Str { description, .. }
            | SettingDeclaration::Bool { description, .. }
            | SettingDeclaration::Enum { description, .. } => description,
        }
    }

    /// 默认值的规范持久化文本（未改/缺文件/坏值/越界时的回退值）。
    pub fn default_text(&self) -> String {
        match self {
            SettingDeclaration::Int { default, .. } => default.to_string(),
            SettingDeclaration::Str { default, .. } => default.clone(),
            SettingDeclaration::Bool { default, .. } => default.to_string(),
            SettingDeclaration::Enum { default, .. } => default.clone(),
        }
    }

    /// 整数设置项构造（含区间与默认值校验）。
    pub fn try_new_int(
        key: impl Into<String>,
        default: i64,
        min: Option<i64>,
        max: Option<i64>,
        title: impl Into<String>,
        description: impl Into<String>,
    ) -> Result<Self, SettingDeclError> {
        let key = key.into();
        let title = title.into();
        let description = description.into();
        require_key(&key)?;
        require_text(&format!("设置项 {key} 的标题"), &title)?;
        require_text(&format!("设置项 {key} 的说明"), &description)?;
        if let (Some(lo), Some(hi)) = (min, max) {
            if lo > hi {
                return Err(SettingDeclError(format!("设置项 {key} 的 min={lo} 大于 max={hi}")));
            }
        }
        if let Some(lo) = min {
            if default < lo {
                return Err(SettingDeclError(format!(
                    "设置项 {key} 的默认值 {default} 小于 min={lo}"
                )));
            }
        }
        if let Some(hi) = max {
            if default > hi {
                return Err(SettingDeclError(format!(
                    "设置项 {key} 的默认值 {default} 大于 max={hi}"
                )));
            }
        }
        Ok(SettingDeclaration::Int { key, default, min, max, title, description })
    }

    /// 字符串设置项构造（默认值不含换行）。
    pub fn try_new_str(
        key: impl Into<String>,
        default: impl Into<String>,
        title: impl Into<String>,
        description: impl Into<String>,
    ) -> Result<Self, SettingDeclError> {
        let key = key.into();
        let default = default.into();
        let title = title.into();
        let description = description.into();
        require_key(&key)?;
        require_text(&format!("设置项 {key} 的标题"), &title)?;
        require_text(&format!("设置项 {key} 的说明"), &description)?;
        require_text(&format!("设置项 {key} 的默认值"), &default)?;
        Ok(SettingDeclaration::Str { key, default, title, description })
    }

    /// 布尔设置项构造。
    pub fn try_new_bool(
        key: impl Into<String>,
        default: bool,
        title: impl Into<String>,
        description: impl Into<String>,
    ) -> Result<Self, SettingDeclError> {
        let key = key.into();
        let title = title.into();
        let description = description.into();
        require_key(&key)?;
        require_text(&format!("设置项 {key} 的标题"), &title)?;
        require_text(&format!("设置项 {key} 的说明"), &description)?;
        Ok(SettingDeclaration::Bool { key, default, title, description })
    }

    /// 枚举设置项构造（候选非空、无重复、默认值在候选内）。
    pub fn try_new_enum(
        key: impl Into<String>,
        default: impl Into<String>,
        candidates: Vec<String>,
        title: impl Into<String>,
        description: impl Into<String>,
    ) -> Result<Self, SettingDeclError> {
        let key = key.into();
        let default = default.into();
        let title = title.into();
        let description = description.into();
        require_key(&key)?;
        require_text(&format!("设置项 {key} 的标题"), &title)?;
        require_text(&format!("设置项 {key} 的说明"), &description)?;
        if candidates.is_empty() {
            return Err(SettingDeclError(format!("设置项 {key} 的枚举候选不能为空")));
        }
        let mut seen = std::collections::HashSet::new();
        for candidate in &candidates {
            if candidate.trim().is_empty() {
                return Err(SettingDeclError(format!("设置项 {key} 的枚举候选不能为空串")));
            }
            require_text(&format!("设置项 {key} 的枚举候选"), candidate)?;
            if !seen.insert(candidate.as_str()) {
                return Err(SettingDeclError(format!("设置项 {key} 的枚举候选重复：{candidate}")));
            }
        }
        if !candidates.iter().any(|c| c == &default) {
            return Err(SettingDeclError(format!(
                "设置项 {key} 的默认值「{default}」不在候选 {candidates:?} 里"
            )));
        }
        Ok(SettingDeclaration::Enum { key, default, candidates, title, description })
    }
}

/// 单个文本字段上限（与 mod-api 侧一致）。
pub const MAX_TEXT_LENGTH: usize = 512;

/// 键字符集 `[A-Za-z0-9_.:-]+`，非空且长度 ≤ 512。
fn require_key(key: &str) -> Result<(), SettingDeclError> {
    if key.is_empty() {
        return Err(SettingDeclError("设置项键不能为空".to_string()));
    }
    if !key.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-')) {
        return Err(SettingDeclError(format!(
            "设置项键只允许 [A-Za-z0-9_.:-]，实际「{key}」"
        )));
    }
    if key.encode_utf16().count() > MAX_TEXT_LENGTH {
        return Err(SettingDeclError(format!(
            "设置项键过长（上限 {MAX_TEXT_LENGTH}）：{key}"
        )));
    }
    Ok(())
}

/// 文本字段长度 ≤ 512 且不含换行。
fn require_text(name: &str, text: &str) -> Result<(), SettingDeclError> {
    if text.encode_utf16().count() > MAX_TEXT_LENGTH {
        return Err(SettingDeclError(format!("{name} 过长（上限 {MAX_TEXT_LENGTH}）")));
    }
    if text.contains('\n') || text.contains('\r') {
        return Err(SettingDeclError(format!("{name} 不得包含换行")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int_valid_and_default_text() {
        let d = SettingDeclaration::try_new_int("a.b-c_1", 3, Some(0), Some(10), "T", "D").unwrap();
        assert_eq!(d.setting_type(), SettingType::Int);
        assert_eq!(d.key(), "a.b-c_1");
        assert_eq!(d.default_text(), "3");
    }

    #[test]
    fn int_rejects_bad_bounds_and_default() {
        assert!(SettingDeclaration::try_new_int("k", 5, Some(10), Some(1), "", "").is_err());
        assert!(SettingDeclaration::try_new_int("k", -1, Some(0), Some(10), "", "").is_err());
        assert!(SettingDeclaration::try_new_int("k", 11, Some(0), Some(10), "", "").is_err());
    }

    #[test]
    fn key_charset_and_length() {
        assert!(SettingDeclaration::try_new_bool("bad key", false, "", "").is_err());
        assert!(SettingDeclaration::try_new_bool("", false, "", "").is_err());
        let long = "a".repeat(MAX_TEXT_LENGTH + 1);
        assert!(SettingDeclaration::try_new_bool(long, false, "", "").is_err());
    }

    #[test]
    fn enum_requires_default_in_candidates_and_no_dup() {
        let ok = SettingDeclaration::try_new_enum(
            "k", "b", vec!["a".into(), "b".into()], "", "",
        );
        assert!(ok.is_ok());
        assert!(SettingDeclaration::try_new_enum("k", "c", vec!["a".into(), "b".into()], "", "")
            .is_err());
        assert!(SettingDeclaration::try_new_enum("k", "a", vec!["a".into(), "a".into()], "", "")
            .is_err());
        assert!(SettingDeclaration::try_new_enum("k", "a", vec![], "", "").is_err());
    }

    #[test]
    fn text_rejects_newline_and_str_default() {
        assert!(SettingDeclaration::try_new_str("k", "v", "ti\n", "").is_err());
        let s = SettingDeclaration::try_new_str("k", "hello", "", "").unwrap();
        assert_eq!(s.default_text(), "hello");
        let b = SettingDeclaration::try_new_bool("k", true, "", "").unwrap();
        assert_eq!(b.default_text(), "true");
    }
}
