//! `ConfigItem`：单条配置的当前值、解析（`tryParse`）与 fixed 标记。
//!
//! 对应 Kotlin `ConfigItem.kt`（含 `ConfigParseException` / `LangKey`）。
//! 语义要点：
//! - `try_parse(None)` 与 `Some("")` → `NotParsedEmptyValue`；空白串不是空串，会 trim 后走值类型解析。
//! - fixed 的 item 先于类型校验短路（Kotlin `assign` 先 `if (fixed) return false`）。
//! - 列表（LONG_LIST）解析到坏 token 时先写入已解析前缀再报 `partial = true` 失败；
//!   STRING_LIST 用逗号、不失败；LONG_LIST 用斜杠。
//! - 5 个枚举类型的 `tryParse` 失败语义是 `INVALID_SPECIFICATION`。

use std::sync::Arc;

use crate::key::ConfigKey;
use crate::spec::ConfigSpec;
use crate::text::trim_kotlin;
use crate::value::{
    parse_bool_literal, parse_enum_constant, parse_int_strictly, parse_long_strictly, ColorValue,
    ConfigValue, ConfigValueType,
};

/// 解析错误文案键（Kotlin `LangKey`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LangKey {
    NotExistColorSpecifier,
    ContainsNonNumericCharacters,
    InvalidSpecification,
}

impl LangKey {
    /// 稳定的机器可读错误键；玩家文案由壳层按语言渲染。
    pub const fn code(self) -> &'static str {
        match self {
            LangKey::NotExistColorSpecifier => "NotExistColorSpecifier",
            LangKey::ContainsNonNumericCharacters => "ContainsNonNumericCharacters",
            LangKey::InvalidSpecification => "InvalidSpecification",
        }
    }
}

/// 配置值解析失败（Kotlin `ConfigParseException`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigParseException {
    pub lang_key: LangKey,
    pub line_no: i32,
    pub config_key: ConfigKey,
    pub raw_value: String,
}

impl ConfigParseException {
    /// 无语言诊断文本（稳定键；不用于玩家 UI）。
    pub fn code(&self) -> &'static str {
        self.lang_key.code()
    }
}

impl std::fmt::Display for ConfigParseException {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ERB.Configuration ({})", self.code())
    }
}

impl std::error::Error for ConfigParseException {}

/// 给 `ConfigItem::assign` 的类型不匹配错误（Kotlin 在这里 `require` 抛异常）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigTypeError {
    pub key: ConfigKey,
    pub expected: ConfigValueType,
    pub actual: ConfigValueType,
}

impl std::fmt::Display for ConfigTypeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "config value type mismatch for {}: expected {}, got {}",
            self.key.name(),
            self.expected.name(),
            self.actual.name()
        )
    }
}

impl std::error::Error for ConfigTypeError {}

/// `tryParse` 结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TryParseOutcome {
    Applied,
    NotParsedEmptyValue,
    NotParsedFixed,
    NotParsedSilently,
    Failed {
        error: ConfigParseException,
        partial: bool,
    },
}

/// 单条配置项（规格 + 当前值 + fixed）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigItem {
    spec: Arc<ConfigSpec>,
    value: ConfigValue,
    fixed: bool,
}

impl ConfigItem {
    /// 新 item：值 = 规格默认值，`fixed = false`（Kotlin 主构造默认参数）。
    pub fn new(spec: ConfigSpec) -> ConfigItem {
        let value = spec.default_value.clone();
        ConfigItem {
            spec: Arc::new(spec),
            value,
            fixed: false,
        }
    }

    pub fn spec(&self) -> &ConfigSpec {
        self.spec.as_ref()
    }

    pub fn key(&self) -> ConfigKey {
        self.spec.key
    }

    pub fn value(&self) -> &ConfigValue {
        &self.value
    }

    /// Kotlin `ConfigItem.fixed`（external set 在 crate 内）。
    pub fn fixed(&self) -> bool {
        self.fixed
    }

    pub(crate) fn set_fixed(&mut self, fixed: bool) {
        self.fixed = fixed;
    }

    /// 写入新值。fixed → `Ok(false)`；类型不匹配 → `Err`（不改值）。
    pub fn assign(&mut self, new_value: ConfigValue) -> Result<bool, ConfigTypeError> {
        if self.fixed {
            return Ok(false);
        }
        if !self.spec.value_type.accepts(&new_value) {
            return Err(ConfigTypeError {
                key: self.spec.key,
                expected: self.spec.value_type,
                actual: new_value.value_type(),
            });
        }
        self.value = new_value;
        Ok(true)
    }

    /// 强类型读取（Kotlin 的 `as` cast 语义：调用方保证类型正确，否则 panic）。
    pub fn bool_value(&self) -> bool {
        match &self.value {
            ConfigValue::Bool(v) => *v,
            other => type_panic(self.spec.key, ConfigValueType::Bool, other),
        }
    }

    pub fn int_value(&self) -> i32 {
        match &self.value {
            ConfigValue::IntValue(v) => *v,
            other => type_panic(self.spec.key, ConfigValueType::Int, other),
        }
    }

    pub fn long_value(&self) -> i64 {
        match &self.value {
            ConfigValue::LongValue(v) => *v,
            other => type_panic(self.spec.key, ConfigValueType::Long, other),
        }
    }

    pub fn string_value(&self) -> &str {
        match &self.value {
            ConfigValue::StringValue(v) => v,
            other => type_panic(self.spec.key, ConfigValueType::String, other),
        }
    }

    /// UTF-16 码元。
    pub fn char_value(&self) -> u16 {
        match &self.value {
            ConfigValue::CharValue(v) => *v,
            other => type_panic(self.spec.key, ConfigValueType::Char, other),
        }
    }

    pub fn color_value(&self) -> ColorValue {
        match &self.value {
            ConfigValue::ColorValue(v) => *v,
            other => type_panic(self.spec.key, ConfigValueType::Color, other),
        }
    }

    pub fn string_list_value(&self) -> &[String] {
        match &self.value {
            ConfigValue::StringList(v) => v,
            other => type_panic(self.spec.key, ConfigValueType::StringList, other),
        }
    }

    pub fn long_list_value(&self) -> &[i64] {
        match &self.value {
            ConfigValue::LongList(v) => v,
            other => type_panic(self.spec.key, ConfigValueType::LongList, other),
        }
    }

    pub fn enum_constant(&self) -> &str {
        match &self.value {
            ConfigValue::EnumValue { constant, .. } => constant,
            other => {
                let expected = self
                    .spec
                    .value_type
                    .enum_kind()
                    .map_or(self.spec.value_type, |_| self.spec.value_type);
                type_panic(self.spec.key, expected, other)
            }
        }
    }

    /// 解析外部文本并按值类型写入（Kotlin `tryParse(rawParam: String?, lineNo: Int)`）。
    pub fn try_parse(&mut self, raw_param: Option<&str>, line_no: i32) -> TryParseOutcome {
        let raw = match raw_param {
            None => return TryParseOutcome::NotParsedEmptyValue,
            Some(s) => s,
        };
        if raw.is_empty() {
            return TryParseOutcome::NotParsedEmptyValue;
        }
        if self.fixed {
            return TryParseOutcome::NotParsedFixed;
        }
        let text = trim_kotlin(raw);
        let spec_key = self.spec.key;
        let invalid = move |text: &str| ConfigParseException {
            lang_key: LangKey::InvalidSpecification,
            line_no,
            config_key: spec_key,
            raw_value: text.to_string(),
        };
        let non_numeric = move |text: &str| ConfigParseException {
            lang_key: LangKey::ContainsNonNumericCharacters,
            line_no,
            config_key: spec_key,
            raw_value: text.to_string(),
        };

        let new_value = match self.spec.value_type {
            ConfigValueType::Bool => match parse_bool_literal(&text) {
                Some(b) => ConfigValue::Bool(b),
                None => {
                    return TryParseOutcome::Failed {
                        error: invalid(&text),
                        partial: false,
                    }
                }
            },
            ConfigValueType::Int => match parse_int_strictly(&text) {
                Some(n) => ConfigValue::IntValue(n),
                None => {
                    return TryParseOutcome::Failed {
                        error: non_numeric(&text),
                        partial: false,
                    }
                }
            },
            ConfigValueType::Long => match parse_long_strictly(&text) {
                Some(n) => ConfigValue::LongValue(n),
                None => {
                    return TryParseOutcome::Failed {
                        error: non_numeric(&text),
                        partial: false,
                    }
                }
            },
            ConfigValueType::Char => {
                let units: Vec<u16> = text.encode_utf16().collect();
                if units.len() != 1 {
                    return TryParseOutcome::NotParsedSilently;
                }
                ConfigValue::CharValue(units[0])
            }
            ConfigValueType::String => ConfigValue::StringValue(text.clone()),
            ConfigValueType::Color => match parse_color_triple(&text) {
                Some(c) => ConfigValue::ColorValue(c),
                None => {
                    return TryParseOutcome::Failed {
                        error: ConfigParseException {
                            lang_key: LangKey::NotExistColorSpecifier,
                            line_no,
                            config_key: spec_key,
                            raw_value: text.clone(),
                        },
                        partial: false,
                    }
                }
            },
            ConfigValueType::StringList => {
                let list = text.split(',').map(trim_kotlin).collect::<Vec<String>>();
                ConfigValue::StringList(list)
            }
            ConfigValueType::LongList => {
                let mut parsed: Vec<i64> = Vec::new();
                let mut failure: Option<ConfigParseException> = None;
                for token in text.split('/') {
                    let t = trim_kotlin(token);
                    match parse_long_strictly(&t) {
                        Some(n) => parsed.push(n),
                        None => {
                            failure = Some(ConfigParseException {
                                lang_key: LangKey::ContainsNonNumericCharacters,
                                line_no,
                                config_key: spec_key,
                                raw_value: text.clone(),
                            });
                            break;
                        }
                    }
                }
                if let Some(error) = failure {
                    // Kotlin 先 Value.LongList(parsed) 再返回 Failed(partial = true)。
                    let _ = self.assign(ConfigValue::LongList(parsed));
                    return TryParseOutcome::Failed {
                        error,
                        partial: true,
                    };
                }
                ConfigValue::LongList(parsed)
            }
            ConfigValueType::TextDrawingModeEnum
            | ConfigValueType::ReduceArgumentEnum
            | ConfigValueType::DisplayWarningEnum
            | ConfigValueType::UseLanguageEnum
            | ConfigValueType::TextEditorTypeEnum => {
                let Some(kind) = self.spec.value_type.enum_kind() else {
                    return TryParseOutcome::Failed {
                        error: invalid(&text),
                        partial: false,
                    };
                };
                match parse_enum_constant(kind, &text) {
                    Some(constant) => ConfigValue::EnumValue { kind, constant },
                    None => {
                        return TryParseOutcome::Failed {
                            error: invalid(&text),
                            partial: false,
                        }
                    }
                }
            }
        };

        match self.assign(new_value) {
            Ok(true) => TryParseOutcome::Applied,
            Ok(false) => TryParseOutcome::NotParsedFixed,
            Err(_) => TryParseOutcome::Failed {
                error: invalid(&text),
                partial: false,
            },
        }
    }

    /// Kotlin `copyTo`：先解 fixed、写值、再恢复 fixed 标记。
    pub fn copy_to(&self, other: &mut ConfigItem) {
        // Match `assign` semantics: a mismatched target keeps its previous value.
        if other.spec.value_type == self.value.value_type() {
            other.value = self.value.clone();
        }
        other.fixed = self.fixed;
    }

    /// 深拷贝。
    pub fn copy(&self) -> ConfigItem {
        self.clone()
    }
}

fn type_panic(key: ConfigKey, expected: ConfigValueType, actual: &ConfigValue) -> ! {
    panic!(
        "config value type mismatch for {}: expected {}, got {}",
        key.name(),
        expected.name(),
        actual.value_type().name()
    )
}

/// `r,g,b`（前 3 段，各 0..=255）；段数不足或越界/非数 → None。
pub(crate) fn parse_color_triple(text: &str) -> Option<ColorValue> {
    let parts: Vec<&str> = text.split(',').collect();
    if parts.len() < 3 {
        return None;
    }
    let mut vals = [0i32; 3];
    for (i, v) in vals.iter_mut().enumerate() {
        let t = trim_kotlin(parts[i]);
        let n = parse_int_strictly(&t)?;
        if !(0..=255).contains(&n) {
            return None;
        }
        *v = n;
    }
    Some(ColorValue {
        r: vals[0],
        g: vals[1],
        b: vals[2],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::ConfigSpecTable;

    fn item(key: ConfigKey) -> ConfigItem {
        ConfigItem::new(ConfigSpecTable::of(key).expect("spec exists").clone())
    }

    #[test]
    fn empty_vs_fixed_precedence() {
        let mut it = item(ConfigKey::FontSize);
        it.set_fixed(true);
        assert_eq!(it.try_parse(None, 1), TryParseOutcome::NotParsedEmptyValue);
        assert_eq!(
            it.try_parse(Some(""), 1),
            TryParseOutcome::NotParsedEmptyValue
        );
        assert_eq!(it.try_parse(Some("12"), 1), TryParseOutcome::NotParsedFixed);
        assert_eq!(it.value(), &ConfigValue::IntValue(18));
    }

    #[test]
    fn int_parse_and_failure() {
        let mut it = item(ConfigKey::FontSize);
        assert_eq!(it.try_parse(Some(" 20 "), 3), TryParseOutcome::Applied);
        assert_eq!(it.value(), &ConfigValue::IntValue(20));
        match it.try_parse(Some("abc"), 4) {
            TryParseOutcome::Failed { error, partial } => {
                assert_eq!(error.lang_key, LangKey::ContainsNonNumericCharacters);
                assert_eq!(error.line_no, 4);
                assert_eq!(error.config_key, ConfigKey::FontSize);
                assert!(!partial);
            }
            other => panic!("unexpected: {:?}", other),
        }
        assert_eq!(it.value(), &ConfigValue::IntValue(20));
    }

    #[test]
    fn bool_parse() {
        let mut it = item(ConfigKey::UseMouse);
        assert_eq!(it.try_parse(Some("no"), 1), TryParseOutcome::Applied);
        assert_eq!(it.value(), &ConfigValue::Bool(false));
        assert_eq!(it.try_parse(Some(" 1 "), 1), TryParseOutcome::Applied);
        assert_eq!(it.value(), &ConfigValue::Bool(true));
        match it.try_parse(Some("maybe"), 2) {
            TryParseOutcome::Failed { error, .. } => {
                assert_eq!(error.lang_key, LangKey::InvalidSpecification)
            }
            other => panic!("unexpected: {:?}", other),
        }
    }

    #[test]
    fn char_and_string() {
        let mut ch = item(ConfigKey::BarChar1);
        assert_eq!(ch.try_parse(Some("■"), 1), TryParseOutcome::Applied);
        assert_eq!(ch.value(), &ConfigValue::CharValue(0x25A0));
        assert_eq!(ch.try_parse(Some("ab"), 1), TryParseOutcome::NotParsedSilently);
        assert_eq!(ch.value(), &ConfigValue::CharValue(0x25A0));
        let mut s = item(ConfigKey::FontName);
        assert_eq!(s.try_parse(Some("  MS Gothic  "), 1), TryParseOutcome::Applied);
        assert_eq!(s.value(), &ConfigValue::StringValue("MS Gothic".into()));
    }

    #[test]
    fn color_parse() {
        let mut c = item(ConfigKey::ForeColor);
        assert_eq!(c.try_parse(Some("1,2,3,4"), 1), TryParseOutcome::Applied);
        assert_eq!(
            c.value(),
            &ConfigValue::ColorValue(ColorValue { r: 1, g: 2, b: 3 })
        );
        match c.try_parse(Some("1,2"), 1) {
            TryParseOutcome::Failed { error, .. } => assert_eq!(
                error.lang_key,
                LangKey::NotExistColorSpecifier
            ),
            other => panic!("unexpected: {:?}", other),
        }
        match c.try_parse(Some("1,2,300"), 1) {
            TryParseOutcome::Failed { partial, .. } => assert!(!partial),
            other => panic!("unexpected: {:?}", other),
        }
        assert_eq!(
            c.value(),
            &ConfigValue::ColorValue(ColorValue { r: 1, g: 2, b: 3 })
        );
    }

    #[test]
    fn long_list_partial_assignment() {
        let mut l = item(ConfigKey::StainDefault);
        assert_eq!(
            l.try_parse(Some("8/8/8/1/16"), 1),
            TryParseOutcome::Applied
        );
        assert_eq!(
            l.value(),
            &ConfigValue::LongList(vec![8, 8, 8, 1, 16])
        );
        match l.try_parse(Some(" 3 / x / 5 "), 2) {
            TryParseOutcome::Failed { error, partial } => {
                assert!(partial);
                assert_eq!(error.lang_key, LangKey::ContainsNonNumericCharacters);
            }
            other => panic!("unexpected: {:?}", other),
        }
        assert_eq!(l.value(), &ConfigValue::LongList(vec![3]));
    }

    #[test]
    fn enum_parse() {
        let mut e = item(ConfigKey::TextDrawingMode);
        assert_eq!(e.try_parse(Some("textrenderer"), 1), TryParseOutcome::Applied);
        assert_eq!(e.enum_constant(), "TEXTRENDERER");
        assert_eq!(e.try_parse(Some("0"), 1), TryParseOutcome::Applied);
        assert_eq!(e.enum_constant(), "GRAPHICS");
        match e.try_parse(Some("bogus"), 1) {
            TryParseOutcome::Failed { error, partial } => {
                assert!(!partial);
                assert_eq!(error.lang_key, LangKey::InvalidSpecification);
            }
            other => panic!("unexpected: {:?}", other),
        }
    }

    #[test]
    fn string_list_keeps_empty_tokens() {
        let mut v = item(ConfigKey::ValidExtension);
        assert_eq!(v.try_parse(Some("erb, ERH ,ert"), 1), TryParseOutcome::Applied);
        assert_eq!(
            v.value(),
            &ConfigValue::StringList(vec!["erb".into(), "ERH".into(), "ert".into()])
        );
        assert_eq!(v.try_parse(Some(" "), 1), TryParseOutcome::Applied);
        assert_eq!(v.value(), &ConfigValue::StringList(vec!["".into()]));
    }
}
