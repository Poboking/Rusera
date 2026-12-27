//! `ConfigValue` / `ConfigValueType` / `ConfigEnumKind`：配置值模型与枚举域。
//!
//! 对应 Kotlin `ConfigValue.kt`。枚举常量表来自探针导出的
//! `config_enums.tsv`（不手抄），`ConfigValueType` 的 `tryParseReturnsTrue` 与
//! `enumKind` 在测试里逐项对照 `config_meta.tsv`。

use std::collections::BTreeMap;
use std::sync::OnceLock;

use crate::text::{trim_kotlin, upper_kotlin};

/// `USE_LANGUAGE` 配置解析出的语言（对应 Kotlin `LanguageSetting`，Rust 侧独立枚举，
/// 等组长接线到真正的语言表时再对齐）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LanguageSetting {
    Japanese,
    Korean,
    ChineseHans,
    ChineseHant,
}

const ENUMS_TSV: &str = include_str!("../../../tools/kernel-oracle/gen/config/config_enums.tsv");

/// 枚举域种类（`ConfigEnumKind`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ConfigEnumKind {
    TextDrawingMode,
    ReduceArgumentOnLoad,
    DisplayWarningFlag,
    UseLanguage,
    TextEditorType,
}

impl ConfigEnumKind {
    /// 全部枚举域，声明序。
    pub const ALL: [ConfigEnumKind; 5] = [
        ConfigEnumKind::TextDrawingMode,
        ConfigEnumKind::ReduceArgumentOnLoad,
        ConfigEnumKind::DisplayWarningFlag,
        ConfigEnumKind::UseLanguage,
        ConfigEnumKind::TextEditorType,
    ];

    /// Kotlin 枚举名（TSV 首列）。
    pub fn name(self) -> &'static str {
        match self {
            ConfigEnumKind::TextDrawingMode => "TEXT_DRAWING_MODE",
            ConfigEnumKind::ReduceArgumentOnLoad => "REDUCE_ARGUMENT_ON_LOAD",
            ConfigEnumKind::DisplayWarningFlag => "DISPLAY_WARNING_FLAG",
            ConfigEnumKind::UseLanguage => "USE_LANGUAGE",
            ConfigEnumKind::TextEditorType => "TEXT_EDITOR_TYPE",
        }
    }

    /// 按 Kotlin 枚举名解析。
    pub fn from_name(name: &str) -> Option<ConfigEnumKind> {
        ConfigEnumKind::ALL.into_iter().find(|k| k.name() == name)
    }

    /// 该域的常量表（TSV 导出序）。
    pub fn constants(self) -> &'static [String] {
        enum_table()
            .get(&self)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// `USE_LANGUAGE` 常量到 `LanguageSetting` 的映射；其它域恒 `None`。
    pub fn language_setting(self, constant: &str) -> Option<LanguageSetting> {
        if self != ConfigEnumKind::UseLanguage {
            return None;
        }
        match upper_kotlin(constant).as_str() {
            "JAPANESE" => Some(LanguageSetting::Japanese),
            "KOREAN" => Some(LanguageSetting::Korean),
            "CHINESE_HANS" => Some(LanguageSetting::ChineseHans),
            "CHINESE_HANT" => Some(LanguageSetting::ChineseHant),
            _ => None,
        }
    }
}

fn enum_table() -> &'static BTreeMap<ConfigEnumKind, Vec<String>> {
    static TABLE: OnceLock<BTreeMap<ConfigEnumKind, Vec<String>>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut rows: BTreeMap<ConfigEnumKind, Vec<(usize, String)>> = BTreeMap::new();
        for line in ENUMS_TSV.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut it = line.splitn(3, '\t');
            let kind = ConfigEnumKind::from_name(it.next().unwrap_or(""));
            let index: usize = it.next().unwrap_or("").parse().unwrap_or(usize::MAX);
            let constant = unescape(it.next().unwrap_or(""));
            if let Some(kind) = kind {
                rows.entry(kind).or_default().push((index, constant));
            }
        }
        rows.into_iter()
            .map(|(k, mut v)| {
                v.sort_by_key(|(i, _)| *i);
                (k, v.into_iter().map(|(_, c)| c).collect())
            })
            .collect()
    })
}

/// 解码 TSV 单元格转义（`\\`、`\t`、`\n`、`\r`）。
pub(crate) fn unescape(s: &str) -> String {
    if !s.contains('\\') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// 严格整数文本判定：`^[+-]?[0-9]+$`。
fn is_strict_integer(s: &str) -> bool {
    let b = s.as_bytes();
    if b.is_empty() {
        return false;
    }
    let digits = if b[0] == b'+' || b[0] == b'-' { &b[1..] } else { b };
    !digits.is_empty() && digits.iter().all(|c| c.is_ascii_digit())
}

/// Kotlin `parseIntStrictly`（严格十进制、溢出 → None）。
pub fn parse_int_strictly(text: &str) -> Option<i32> {
    if !is_strict_integer(text) {
        return None;
    }
    text.parse::<i32>().ok()
}

/// Kotlin `parseLongStrictly`（严格十进制、溢出 → None）。
pub fn parse_long_strictly(text: &str) -> Option<i64> {
    if !is_strict_integer(text) {
        return None;
    }
    text.parse::<i64>().ok()
}

/// Kotlin `parseBoolLiteral`：严格整数（非零 = true）否则 YES/TRUE/前 / NO/FALSE/後。
pub fn parse_bool_literal(text: &str) -> Option<bool> {
    if let Some(n) = parse_int_strictly(text) {
        return Some(n != 0);
    }
    match upper_kotlin(text).as_str() {
        "NO" | "FALSE" | "後" => Some(false),
        "YES" | "TRUE" | "前" => Some(true),
        _ => None,
    }
}

/// Kotlin `parseEnumConstant`：先按常量名（大小写不敏感），再按整数下标/数字字面量。
///
/// 越界整数返回 `n.toString()`（保持原语义，不是 None）。
pub fn parse_enum_constant(kind: ConfigEnumKind, text: &str) -> Option<String> {
    let trimmed = trim_kotlin(text);
    let upper = upper_kotlin(&trimmed);
    for c in kind.constants() {
        if upper == upper_kotlin(c) {
            return Some(c.clone());
        }
    }
    let n = trimmed.parse::<i32>().ok()?;
    if n >= 0 && (n as usize) < kind.constants().len() {
        return Some(kind.constants()[n as usize].clone());
    }
    Some(n.to_string())
}

/// RGB 颜色（0..=255）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ColorValue {
    pub r: i32,
    pub g: i32,
    pub b: i32,
}

/// 配置值（`ConfigValue` sealed interface）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigValue {
    Bool(bool),
    IntValue(i32),
    LongValue(i64),
    StringValue(String),
    /// UTF-16 码元。
    CharValue(u16),
    ColorValue(ColorValue),
    StringList(Vec<String>),
    LongList(Vec<i64>),
    EnumValue {
        kind: ConfigEnumKind,
        constant: String,
    },
}

impl ConfigValue {
    /// 值 → 配置文本的唯一实现（settings::display / GETCONFIG 默认文本 / writer::value_to_string
    /// 共用）：Bool 为 YES/NO，Color 为 r,g,b，Char 按单个 UTF-16 码元解码（孤立代理项 U+FFFD），
    /// StringList 逗号连接，LongList 写入形态斜杠连接，枚举取 constant。
    pub fn to_config_text(&self) -> String {
        match self {
            ConfigValue::Bool(b) => if *b { "YES" } else { "NO" }.to_string(),
            ConfigValue::IntValue(v) => v.to_string(),
            ConfigValue::LongValue(v) => v.to_string(),
            ConfigValue::StringValue(s) => s.clone(),
            ConfigValue::CharValue(c) => String::from_utf16_lossy(&[*c]),
            ConfigValue::ColorValue(c) => format!("{},{},{}", c.r, c.g, c.b),
            ConfigValue::StringList(list) => list.join(","),
            ConfigValue::LongList(list) => list
                .iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join("/"),
            ConfigValue::EnumValue { constant, .. } => constant.clone(),
        }
    }

    /// 值所属的 `ConfigValueType`。
    pub fn value_type(&self) -> ConfigValueType {
        match self {
            ConfigValue::Bool(_) => ConfigValueType::Bool,
            ConfigValue::IntValue(_) => ConfigValueType::Int,
            ConfigValue::LongValue(_) => ConfigValueType::Long,
            ConfigValue::StringValue(_) => ConfigValueType::String,
            ConfigValue::CharValue(_) => ConfigValueType::Char,
            ConfigValue::ColorValue(_) => ConfigValueType::Color,
            ConfigValue::StringList(_) => ConfigValueType::StringList,
            ConfigValue::LongList(_) => ConfigValueType::LongList,
            ConfigValue::EnumValue { kind, .. } => match kind {
                ConfigEnumKind::TextDrawingMode => ConfigValueType::TextDrawingModeEnum,
                ConfigEnumKind::ReduceArgumentOnLoad => ConfigValueType::ReduceArgumentEnum,
                ConfigEnumKind::DisplayWarningFlag => ConfigValueType::DisplayWarningEnum,
                ConfigEnumKind::UseLanguage => ConfigValueType::UseLanguageEnum,
                ConfigEnumKind::TextEditorType => ConfigValueType::TextEditorTypeEnum,
            },
        }
    }
}

/// 配置值类型（`ConfigValueType`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ConfigValueType {
    Bool,
    Int,
    Long,
    String,
    Char,
    Color,
    StringList,
    LongList,
    TextDrawingModeEnum,
    ReduceArgumentEnum,
    DisplayWarningEnum,
    UseLanguageEnum,
    TextEditorTypeEnum,
}

impl ConfigValueType {
    /// TsV 里的 Kotlin 枚举名（SCREAMING_SNAKE）。
    pub(crate) const TSV_NAMES: [&'static str; 13] = [
        "BOOL",
        "INT",
        "LONG",
        "STRING",
        "CHAR",
        "COLOR",
        "STRING_LIST",
        "LONG_LIST",
        "TEXT_DRAWING_MODE_ENUM",
        "REDUCE_ARGUMENT_ENUM",
        "DISPLAY_WARNING_ENUM",
        "USE_LANGUAGE_ENUM",
        "TEXT_EDITOR_TYPE_ENUM",
    ];

    /// Rust 侧名字（测试/报错用）。
    pub fn name(self) -> &'static str {
        Self::TSV_NAMES[self as usize]
    }

    pub(crate) fn from_tsv(name: &str) -> Option<ConfigValueType> {
        Self::TSV_NAMES
            .iter()
            .position(|&n| n == name)
            .map(|i| Self::ALL[i])
    }

    pub const ALL: [ConfigValueType; 13] = [
        ConfigValueType::Bool,
        ConfigValueType::Int,
        ConfigValueType::Long,
        ConfigValueType::String,
        ConfigValueType::Char,
        ConfigValueType::Color,
        ConfigValueType::StringList,
        ConfigValueType::LongList,
        ConfigValueType::TextDrawingModeEnum,
        ConfigValueType::ReduceArgumentEnum,
        ConfigValueType::DisplayWarningEnum,
        ConfigValueType::UseLanguageEnum,
        ConfigValueType::TextEditorTypeEnum,
    ];

    /// 枚举域类型返回其域，否则 `None`。
    pub fn enum_kind(self) -> Option<ConfigEnumKind> {
        match self {
            ConfigValueType::TextDrawingModeEnum => Some(ConfigEnumKind::TextDrawingMode),
            ConfigValueType::ReduceArgumentEnum => Some(ConfigEnumKind::ReduceArgumentOnLoad),
            ConfigValueType::DisplayWarningEnum => Some(ConfigEnumKind::DisplayWarningFlag),
            ConfigValueType::UseLanguageEnum => Some(ConfigEnumKind::UseLanguage),
            ConfigValueType::TextEditorTypeEnum => Some(ConfigEnumKind::TextEditorType),
            _ => None,
        }
    }

    /// `tryParse` 成功时是否把 item 标 fixed（Kotlin `tryParseReturnsTrue`）。
    pub fn try_parse_returns_true(self) -> bool {
        self.enum_kind().is_none()
    }

    /// 值是否属于该类型。
    pub fn accepts(self, value: &ConfigValue) -> bool {
        value.value_type() == self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const META_TSV: &str = include_str!("../../../tools/kernel-oracle/gen/config/config_meta.tsv");

    #[test]
    fn strict_int_and_long() {
        assert_eq!(parse_int_strictly("42"), Some(42));
        assert_eq!(parse_int_strictly("+42"), Some(42));
        assert_eq!(parse_int_strictly("-7"), Some(-7));
        assert_eq!(parse_int_strictly(" 7"), None);
        assert_eq!(parse_int_strictly("7 "), None);
        assert_eq!(parse_int_strictly("1_0"), None);
        assert_eq!(parse_int_strictly(""), None);
        assert_eq!(parse_int_strictly("2147483647"), Some(i32::MAX));
        assert_eq!(parse_int_strictly("2147483648"), None);
        assert_eq!(parse_long_strictly("9223372036854775807"), Some(i64::MAX));
        assert_eq!(parse_long_strictly("9223372036854775808"), None);
    }

    #[test]
    fn bool_literals() {
        assert_eq!(parse_bool_literal("1"), Some(true));
        assert_eq!(parse_bool_literal("0"), Some(false));
        assert_eq!(parse_bool_literal("-5"), Some(true));
        assert_eq!(parse_bool_literal("yes"), Some(true));
        assert_eq!(parse_bool_literal("TRUE"), Some(true));
        assert_eq!(parse_bool_literal("前"), Some(true));
        assert_eq!(parse_bool_literal("no"), Some(false));
        assert_eq!(parse_bool_literal("後"), Some(false));
        assert_eq!(parse_bool_literal("on"), None);
        assert_eq!(parse_bool_literal(""), None);
    }

    #[test]
    fn enum_constants_and_numeric_fallback() {
        let k = ConfigEnumKind::UseLanguage;
        assert_eq!(k.constants(), ["JAPANESE", "KOREAN", "CHINESE_HANS", "CHINESE_HANT"]);
        assert_eq!(parse_enum_constant(k, "chinese_hans").as_deref(), Some("CHINESE_HANS"));
        assert_eq!(parse_enum_constant(k, "2").as_deref(), Some("CHINESE_HANS"));
        assert_eq!(parse_enum_constant(k, "9").as_deref(), Some("9"));
        assert_eq!(parse_enum_constant(k, "-1").as_deref(), Some("-1"));
        assert_eq!(parse_enum_constant(k, "bogus"), None);
        assert_eq!(k.language_setting("CHINESE_HANS"), Some(LanguageSetting::ChineseHans));
        assert_eq!(
            ConfigEnumKind::TextDrawingMode.language_setting("JAPANESE"),
            None
        );
    }

    #[test]
    fn value_type_metadata_matches_tsv() {
        use std::collections::BTreeMap;
        let meta: BTreeMap<&str, &str> = META_TSV
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| {
                let mut c = l.split('\t');
                (c.next().unwrap(), c.next().unwrap_or(""))
            })
            .collect();
        // Rust 侧每个类型名都必须能在 Kotlin 导出的 meta 里查到（不手抄数值）。
        let want_num = |key: &str| -> usize {
            meta.get(key)
                .unwrap_or_else(|| panic!("missing {key}"))
                .parse()
                .unwrap_or_else(|_| panic!("bad integer at {key}"))
        };
        assert_eq!(want_num("key_count"), crate::key::ALL_KEYS.len());
        assert_eq!(want_num("all_count"), crate::spec::ConfigSpecTable::all().len());
        assert_eq!(want_num("game_count"), crate::spec::ConfigSpecTable::game_count());
        assert_eq!(want_num("debug_count"), crate::spec::ConfigSpecTable::debug_count());
        assert_eq!(want_num("replace_count"), crate::spec::ConfigSpecTable::replace_count());
        for group in crate::spec::ConfigGroup::ALL {
            let key = format!("group_count.{}", group.name());
            assert_eq!(want_num(&key), crate::spec::ConfigSpecTable::specs_of(group).len(), "{key}");
        }
        let vt_keys: Vec<&str> = meta
            .keys()
            .copied()
            .filter(|k| k.starts_with("value_type."))
            .collect();
        assert_eq!(vt_keys.len(), ConfigValueType::ALL.len() * 2);
        for vt in ConfigValueType::ALL {
            let flag_key = format!("value_type.{}.try_parse_returns_true", vt.name());
            let want_flag = meta.get(flag_key.as_str()).unwrap_or_else(|| panic!("missing {flag_key}"));
            let want_flag = match *want_flag {
                "true" => true,
                "false" => false,
                other => panic!("bad bool {other} in {flag_key}"),
            };
            assert_eq!(vt.try_parse_returns_true(), want_flag, "{flag_key}");
            let kind_key = format!("value_type.{}.enum_kind", vt.name());
            let want_kind = meta
                .get(kind_key.as_str())
                .unwrap_or_else(|| panic!("missing {kind_key}"))
                .to_string();
            match vt.enum_kind() {
                None => assert_eq!(want_kind, "", "{kind_key}"),
                Some(kind) => assert_eq!(kind.name(), want_kind, "{kind_key}"),
            }
            // 旧断言保留：try_parse_returns_true 等价于 enum_kind.is_none()。
            assert_eq!(vt.try_parse_returns_true(), vt.enum_kind().is_none(), "{}", vt.name());
        }
    }
}

#[cfg(test)]
mod host_p3_value_text_tests {
    use super::*;

    #[test]
    fn canonical_config_text_covers_all_value_shapes() {
        let color = ColorValue { r: 1, g: 2, b: 3 };
        let cases = [
            (ConfigValue::Bool(true), "YES"),
            (ConfigValue::Bool(false), "NO"),
            (ConfigValue::IntValue(-7), "-7"),
            (ConfigValue::LongValue(9_000_000_000), "9000000000"),
            (ConfigValue::StringValue("a b".into()), "a b"),
            (ConfigValue::CharValue('Z' as u16), "Z"),
            (ConfigValue::CharValue(0xD800), "\u{FFFD}"),
            (ConfigValue::ColorValue(color), "1,2,3"),
            (ConfigValue::StringList(vec!["a".into(), "b".into()]), "a,b"),
            (ConfigValue::LongList(vec![1, 2]), "1/2"),
            (ConfigValue::EnumValue { kind: ConfigEnumKind::UseLanguage, constant: "EN".into() }, "EN"),
        ];
        for (value, want) in cases {
            assert_eq!(value.to_config_text(), want);
            // settings::display 是同一实现的薄门面（GETCONFIG 默认值与写回也均委托本方法）。
            assert_eq!(crate::settings::display(&value), want);
        }
    }
}
