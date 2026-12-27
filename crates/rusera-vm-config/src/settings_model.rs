//! `config/SettingsModel.kt` 的**纯裁决子集**。
//!
//! `SettingsModel` 主体（`SettingsEntry` / `SettingsGroupView` 视图快照、`set()` 带校验写入、
//! 重置/脏标记/保留式写回）依赖 `ConfigStore` / `ConfigItem` / `EffectiveConfig` 的装配与
//! 玩家可见文案，属壳层设置页模型，按 crate 边界（见 `lib.rs` 头部）不进本 crate。本文件只落
//! 不持状态、可独立单测的裁决类型：
//!
//! 1. [`SettingsKind`]：`ConfigValueType` → 设置控件分类（满射 13 成员，`SettingsModel.kt:14-33`）；
//! 2. [`SettingsConstraint`]：条目输入约束（IntBounds / Choices / TextLength，`SettingsModel.kt:179-217`）；
//! 3. [`SettingsRejectReason`]：`set()` 拒绝原因六族（`SettingsModel.kt:313-332`）；
//! 4. [`SettingsSetResult`]：写入结果（Applied / Rejected，`SettingsModel.kt:334-348`）；
//! 5. [`SettingsSaveImpact`]：一次保存的热更/重启影响面（`SettingsModel.kt:155-177`），
//!    分桶复用已落地的 [`ConfigApplyMode::split`]，不另立第二套判定。
//!
//! 锚：`config/SettingsModel.kt:14-33,155-217,313-348`。C# 口径：`ConfigDialog.cs:433-464,672-675,696-703`、
//! `ConfigItem.cs:20-27,43-46,92-95,115-126,172-211`。

use crate::effective::ConfigApplyMode;
use crate::item::LangKey;
use crate::key::ConfigKey;
use crate::value::{ConfigValue, ConfigValueType};

/// 设置控件分类（`SettingsModel.kt:14-19`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsKind {
    Bool,
    Int,
    String,
    Enum,
}

impl SettingsKind {
    /// `ConfigValueType` → 控件分类；映射满射，13 个成员一个不漏（`SettingsModel.kt:23-32`）。
    pub fn of(value_type: ConfigValueType) -> Self {
        match value_type {
            ConfigValueType::Bool => SettingsKind::Bool,
            ConfigValueType::Int | ConfigValueType::Long => SettingsKind::Int,
            ConfigValueType::String
            | ConfigValueType::Char
            | ConfigValueType::Color
            | ConfigValueType::StringList
            | ConfigValueType::LongList => SettingsKind::String,
            ConfigValueType::TextDrawingModeEnum
            | ConfigValueType::ReduceArgumentEnum
            | ConfigValueType::DisplayWarningEnum
            | ConfigValueType::UseLanguageEnum
            | ConfigValueType::TextEditorTypeEnum => SettingsKind::Enum,
        }
    }
}

/// 一个条目的输入约束（`SettingsModel.kt:179-217`）；[`SettingsSetResult::Rejected`] 的依据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsConstraint {
    /// 无约束（`SettingsModel.kt:195` 的 `None`）。
    None,
    /// 整数可用区间（原版数值框 Minimum/Maximum，`ConfigDialog.cs:433-464`）。
    IntBounds { min: i32, max: i32 },
    /// `LONG` 条目的完整 64 位区间；不把 i64 截成 i32。
    LongBounds { min: i64, max: i64 },
    /// 枚举型条目的可选常量名（顺序即 C# 枚举序号，`ConfigItem.cs:172-211`）。
    Choices(Vec<String>),
    /// 文本长度区间；`char` 型是 1..1（`ConfigItem.cs:119-126`）。
    TextLength { min_length: i32, max_length: i32 },
}

impl SettingsConstraint {
    /// 整数是否落在 IntBounds 内（Kotlin `IntBounds.contains`，`SettingsModel.kt:207`）。
    /// 非 IntBounds 约束一律返回 `false`（调用方应先按 kind 选约束）。
    pub fn contains_int(&self, value: i32) -> bool {
        matches!(self, SettingsConstraint::IntBounds { min, max } if (*min..=*max).contains(&value))
    }

    /// 64 位数值区间：同时兼容 `IntBounds` 与 `LongBounds`。
    pub fn contains_long(&self, value: i64) -> bool {
        match self {
            SettingsConstraint::IntBounds { min, max } => {
                i64::from(*min) <= value && value <= i64::from(*max)
            }
            SettingsConstraint::LongBounds { min, max } => *min <= value && value <= *max,
            _ => false,
        }
    }

    /// 文本长度是否落在 TextLength 区间（按字符数；Kotlin 侧为 `length`，UTF-16 码元口径由宿主定）。
    pub fn contains_text_len(&self, len: usize) -> bool {
        match self {
            SettingsConstraint::TextLength { min_length, max_length } => {
                // 先提升到 i64 再比较：负数 min_length 不再回绕成巨大 usize；
                // len 超出 i64 时按 i64::MAX 处理（大于任何正 max_length 时自然拒绝）。
                let len = i64::try_from(len).unwrap_or(i64::MAX);
                i64::from(*min_length) <= len && len <= i64::from(*max_length)
            }
            _ => false,
        }
    }

    /// 枚举常量是否在 Choices 内（忽略大小写由调用方按原版 `Enum.TryParse` 口径决定）。
    pub fn contains_choice(&self, constant: &str) -> bool {
        matches!(self, SettingsConstraint::Choices(choices) if choices.iter().any(|c| c == constant))
    }
}

/// `set()` 拒绝原因六族（`SettingsModel.kt:313-332`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsRejectReason {
    /// id 既不是条目名也不是任何标签（`ConfigData.cs:262-284` 三形匹配全落空）。
    UnknownId,
    /// 值与条目类型不符（如对 bool 条目写 `7`，`ConfigItem.cs:43-46`）。
    TypeMismatch,
    /// 文本解析失败（原版 `TryParse` 抛 `CodeEE` 文案，`ConfigItem.cs:115,132,141,176`）。
    InvalidText,
    /// 空文本：原版 `TryParse` 遇空串直接返回不改值（`ConfigItem.cs:92-95`）。
    EmptyText,
    /// 数值超出控件区间（`ConfigDialog.cs:433-464`）。
    OutOfRange,
    /// 条目被 `fixed.config` 钉住，写入被忽略（`ConfigItem.cs:20-27`）。
    Fixed,
    /// 条目属于 DEBUG/REPLACE 等非 GAME 组：设置页只写回 emuera.config，禁止假成功。
    ReadOnlyGroup,
}

/// 文本解析失败的机器可读细分（非 UI 文案）。范围/换行等由写入裁决层补齐参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsTextIssue {
    /// 数值/布尔/字符/枚举等不符合该条目的语法。
    InvalidSpecification,
    /// 整数/整数列表出现非数字字符。
    NonNumeric,
    /// 颜色值不是受支持的 Color 说明符。
    InvalidColorSpecifier,
    /// 字符串或字符串列表包含 CR/LF。
    ContainsNewline,
    /// 旧解析器静默拒绝、没有更细分码的情形。
    Unclassified,
}

impl SettingsTextIssue {
    pub fn from_lang_key(key: LangKey) -> Self {
        match key {
            LangKey::NotExistColorSpecifier => Self::InvalidColorSpecifier,
            LangKey::ContainsNonNumericCharacters => Self::NonNumeric,
            LangKey::InvalidSpecification => Self::InvalidSpecification,
        }
    }

    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidSpecification => "invalid_specification",
            Self::NonNumeric => "non_numeric",
            Self::InvalidColorSpecifier => "invalid_color_specifier",
            Self::ContainsNewline => "contains_newline",
            Self::Unclassified => "unclassified",
        }
    }
}

/// `Fixed` 的结构化来源；旧 UI 对「加载时已钉住」和「赋值竞争中被钉住」文案可能不同。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsFixedCause {
    ConfigPinned,
    AssignmentIgnored,
}

/// 写入拒绝的结构化明细。只含码、键与数值参数，不含玩家 UI 文案或语言。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SettingsRejectDetail {
    UnknownId,
    ReadOnlyGroup,
    Fixed {
        cause: SettingsFixedCause,
    },
    TypeMismatch {
        expected: Option<ConfigValueType>,
        actual: Option<ConfigValueType>,
    },
    InvalidText {
        issue: SettingsTextIssue,
    },
    EmptyText,
    OutOfRange {
        key: Option<ConfigKey>,
        requested: i64,
        min: i64,
        max: i64,
    },
}

impl SettingsRejectDetail {
    pub fn reason(&self) -> SettingsRejectReason {
        match self {
            Self::UnknownId => SettingsRejectReason::UnknownId,
            Self::ReadOnlyGroup => SettingsRejectReason::ReadOnlyGroup,
            Self::Fixed { .. } => SettingsRejectReason::Fixed,
            Self::TypeMismatch { .. } => SettingsRejectReason::TypeMismatch,
            Self::InvalidText { .. } => SettingsRejectReason::InvalidText,
            Self::EmptyText => SettingsRejectReason::EmptyText,
            Self::OutOfRange { .. } => SettingsRejectReason::OutOfRange,
        }
    }

    pub const fn code(&self) -> &'static str {
        match self {
            Self::UnknownId => "unknown_id",
            Self::ReadOnlyGroup => "read_only_group",
            Self::Fixed { .. } => "fixed",
            Self::TypeMismatch { .. } => "type_mismatch",
            Self::InvalidText { .. } => "invalid_text",
            Self::EmptyText => "empty_text",
            Self::OutOfRange { .. } => "out_of_range",
        }
    }
}

/// `SettingsModel.set` 的结果（`SettingsModel.kt:334-348`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsSetResult {
    /// 写入成功。
    Applied { id: String, value: ConfigValue },
    /// 拒绝写入；内核只给稳定原因与结构化参数，玩家文案由宿主/壳层渲染。
    Rejected {
        id: String,
        reason: SettingsRejectReason,
        detail: SettingsRejectDetail,
    },
}

impl SettingsSetResult {
    pub fn applied(id: impl Into<String>, value: ConfigValue) -> Self {
        Self::Applied { id: id.into(), value }
    }

    pub fn rejected(id: impl Into<String>, detail: SettingsRejectDetail) -> Self {
        let reason = detail.reason();
        Self::Rejected { id: id.into(), reason, detail }
    }

    pub fn is_applied(&self) -> bool {
        matches!(self, SettingsSetResult::Applied { .. })
    }
}

/// 一次保存的影响面（`SettingsModel.kt:164-177`）：设置页据此决定「原地刷新」还是「写盘 + 重开会话」。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SettingsSaveImpact {
    /// 保存后立即可见的键（保持输入顺序）。
    pub hot: Vec<ConfigKey>,
    /// 必须重开会话才生效的键（保持输入顺序）。
    pub restart: Vec<ConfigKey>,
}

impl SettingsSaveImpact {
    /// 按 [`ConfigApplyMode::split`] 分桶并包成命名影响面（`SettingsModel.kt:144-151`）。
    pub fn from_keys(keys: &[ConfigKey]) -> Self {
        let (hot, restart) = ConfigApplyMode::split(keys);
        Self { hot, restart }
    }

    /// 本次保存没有改动任何键（`SettingsModel.kt:170`）。
    pub fn is_empty(&self) -> bool {
        self.hot.is_empty() && self.restart.is_empty()
    }

    /// 有键必须重开会话才生效——原版 `SaveReboot` 路（`ConfigDialog.cs:672-675`，`SettingsModel.kt:173`）。
    pub fn requires_restart(&self) -> bool {
        !self.restart.is_empty()
    }

    /// 全部改动都能原地刷新（非空且无重启键）——可以不给壳发重启信号（`SettingsModel.kt:176`）。
    pub fn hot_only(&self) -> bool {
        self.restart.is_empty() && !self.hot.is_empty()
    }
}

#[cfg(test)]
mod host_p4_constraint_tests {
    use super::*;

    #[test]
    fn text_length_negative_bounds_do_not_wrap_to_usize() {
        let neg_min = SettingsConstraint::TextLength { min_length: -5, max_length: 3 };
        assert!(neg_min.contains_text_len(0));
        assert!(neg_min.contains_text_len(3));
        assert!(!neg_min.contains_text_len(4));
        let neg_max = SettingsConstraint::TextLength { min_length: 1, max_length: -1 };
        assert!(!neg_max.contains_text_len(0));
        assert!(!neg_max.contains_text_len(1));
        let normal = SettingsConstraint::TextLength { min_length: 2, max_length: 4 };
        assert_eq!(
            (0..=5).filter(|&n| normal.contains_text_len(n)).collect::<Vec<_>>(),
            vec![2, 3, 4]
        );
    }
}
