//! 构建期引擎印章的**纯解析器**（`proc/EngineStamp.kt`）。
//!
//! 出包通道在 APK assets 写 `engine-profile.json`（`{schema,profile,engine,version}`）。
//! 运行期只读一次；本模块不碰 Android/文件，只解析字节文本。三态不静默回落：
//! - [`EngineStampRead::Missing`]：无印章 = eraTW 包，恒缺省档；
//! - [`EngineStampRead::Present`]：四字段自洽，经 `lookup`/`build` 装配；
//! - [`EngineStampRead::Malformed`]：包造错（未知档/换档漏改/手改产物），带原样值与英文理由。
//!
//! `lookup`/`build` 是 L3 `EngineProfiles`/`RuntimeCompatibilityProfile` 的最小接口参数
//! （本 lane 不依赖 L3 未合代码），不是空桩：调用方提供真实查表与档案构造。
// 锚：proc/EngineStamp.kt:50

use std::fmt;

use serde::de::{self, Deserialize, Deserializer, Error as _, MapAccess, Visitor};

/// 印章文件名与 schema 版本（`EngineStamp.kt:52-54`）。
pub const ASSET_NAME: &str = "engine-profile.json";
pub const SCHEMA_VERSION: i64 = 1;
pub const REQUIRED_KEYS: [&str; 4] = ["schema", "profile", "engine", "version"];

/// 印章里一个合法档位的最小信息（对应 L3 `EngineProfiles.Target` 的四元组投影）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StampTargetInfo {
    pub profile_id: String,
    pub engine: String,
    pub version: String,
    pub family: String,
    pub corpus_version: String,
}

/// 印章解析三态（`EngineStamp.kt:32-47`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineStampRead<P> {
    /// APK 里没有印章：eraTW 包，恒缺省档。
    Missing,
    /// 合法印章：装配出的档案 + 去 BOM/首尾空白后的原文。
    Present { profile: P, raw: String },
    /// 非法印章：原文（不截断）+ 开发者面英文理由。
    Malformed { raw: String, reason: String },
}

/// 解析印章全文（`EngineStamp.kt:63-120`）。
///
/// - `text=None` → [`EngineStampRead::Missing`]；
/// - `supported` 仅用于未知 profile 的报错并列；`lookup` 按 profile id 查档；
/// - `build` 把命中档位装配成调用方的档案类型 `P`。
pub fn parse_engine_stamp<P>(
    text: Option<&str>,
    supported: &[String],
    lookup: &dyn Fn(&str) -> Option<StampTargetInfo>,
    build: &dyn Fn(&StampTargetInfo) -> P,
) -> EngineStampRead<P> {
    let Some(text) = text else {
        return EngineStampRead::Missing;
    };
    let raw = text.strip_prefix('\u{feff}').unwrap_or(text).trim().to_string();
    if raw.is_empty() {
        return EngineStampRead::Malformed { raw, reason: "empty stamp".to_string() };
    }

    let fields = match serde_json::from_str::<StampObject>(&raw) {
        Ok(f) => f,
        Err(e) => return EngineStampRead::Malformed { raw, reason: format!("invalid stamp JSON: {e}") },
    };

    let StampObject { schema, profile, engine, version, unknown_keys } = fields;
    let mut unknown: Vec<&str> = unknown_keys.iter().map(String::as_str).collect();
    if !unknown.is_empty() {
        // serde_json preserves source order; sorting still fixes diagnostic order independent of input.
        unknown.sort_unstable();
        let joined = unknown.join(", ");
        return EngineStampRead::Malformed { raw, reason: format!("unknown key(s): {joined}") };
    }
    let missing: Vec<&str> = REQUIRED_KEYS
        .iter()
        .copied()
        .zip([schema.is_none(), profile.is_none(), engine.is_none(), version.is_none()])
        .filter_map(|(key, absent)| absent.then_some(key))
        .collect();
    if !missing.is_empty() {
        return EngineStampRead::Malformed {
            raw,
            reason: format!("missing field(s): {}", missing.join(", ")),
        };
    }

    let schema = match schema {
        Some(StampValue::Number(n)) => n,
        _ => {
            return EngineStampRead::Malformed { raw, reason: "schema must be an integer".to_string() };
        }
    };
    if schema != SCHEMA_VERSION {
        return EngineStampRead::Malformed { raw, reason: format!("unsupported schema: {schema}") };
    }

    let profile_id = match profile.and_then(StampValue::into_text) {
        Some(s) => s,
        None => return EngineStampRead::Malformed { raw, reason: "profile must be a string".to_string() },
    };
    let engine = match engine.and_then(StampValue::into_text) {
        Some(s) => s,
        None => return EngineStampRead::Malformed { raw, reason: "engine must be a string".to_string() },
    };
    let version = match version.and_then(StampValue::into_text) {
        Some(s) => s,
        None => return EngineStampRead::Malformed { raw, reason: "version must be a string".to_string() },
    };

    let target = match lookup(&profile_id) {
        Some(t) => t,
        None => {
            let supported_list = supported.join(", ");
            return EngineStampRead::Malformed {
                raw,
                reason: format!("unknown profile: '{profile_id}' (supported: {supported_list})"),
            };
        }
    };
    if engine != target.engine {
        return EngineStampRead::Malformed {
            raw,
            reason: format!(
                "engine mismatch: profile '{profile_id}' requires '{}', got '{engine}'",
                target.engine
            ),
        };
    }
    if version != target.version {
        return EngineStampRead::Malformed {
            raw,
            reason: format!(
                "unsupported version for '{profile_id}': '{version}' (supported: '{}')",
                target.version
            ),
        };
    }

    EngineStampRead::Present { profile: build(&target), raw }
}

/// 印章 JSON 标量：字符串与整数（`schema` 只吃后者，`EngineStamp.kt:126-129`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StampValue {
    Text(String),
    Number(i64),
}

impl StampValue {
    fn into_text(self) -> Option<String> {
        match self {
            StampValue::Text(s) => Some(s),
            StampValue::Number(_) => None,
        }
    }
}

impl<'de> Deserialize<'de> for StampValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StampValueVisitor;
        impl<'de> Visitor<'de> for StampValueVisitor {
            type Value = StampValue;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON string or 64-bit signed integer")
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(StampValue::Text(value.to_string()))
            }
            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(StampValue::Text(value))
            }
            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(StampValue::Number(value))
            }
            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                i64::try_from(value).map(StampValue::Number)
                    .map_err(|_| E::custom(format!("number out of range: {value}")))
            }
            fn visit_f64<E: de::Error>(self, _value: f64) -> Result<Self::Value, E> {
                Err(E::custom("only integers are supported"))
            }
            fn visit_bool<E: de::Error>(self, _value: bool) -> Result<Self::Value, E> {
                Err(E::custom("unsupported value (only strings and integers)"))
            }
        }
        deserializer.deserialize_any(StampValueVisitor)
    }
}

#[derive(Default)]
struct StampObject {
    schema: Option<StampValue>,
    profile: Option<StampValue>,
    engine: Option<StampValue>,
    version: Option<StampValue>,
    unknown_keys: Vec<String>,
}

impl<'de> Deserialize<'de> for StampObject {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StampObjectVisitor;
        impl<'de> Visitor<'de> for StampObjectVisitor {
            type Value = StampObject;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a flat JSON object with string keys")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut object = StampObject::default();
                while let Some(key) = map.next_key::<String>()? {
                    let duplicate = || M::Error::custom(format!("duplicate key: '{key}'"));
                    match key.as_str() {
                        "schema" => {
                            if object.schema.is_some() { return Err(duplicate()); }
                            object.schema = Some(map.next_value()?);
                        }
                        "profile" => {
                            if object.profile.is_some() { return Err(duplicate()); }
                            object.profile = Some(map.next_value()?);
                        }
                        "engine" => {
                            if object.engine.is_some() { return Err(duplicate()); }
                            object.engine = Some(map.next_value()?);
                        }
                        "version" => {
                            if object.version.is_some() { return Err(duplicate()); }
                            object.version = Some(map.next_value()?);
                        }
                        _ => {
                            if object.unknown_keys.iter().any(|seen| seen == &key) {
                                return Err(duplicate());
                            }
                            // 仍按 StampValue 严格校验未知键的值类型，再记录键名排序报告。
                            map.next_value::<StampValue>()?;
                            object.unknown_keys.push(key);
                        }
                    }
                }
                Ok(object)
            }
        }
        deserializer.deserialize_map(StampObjectVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> StampTargetInfo {
        StampTargetInfo {
            profile_id: "snake_4981".to_string(),
            engine: "snake".to_string(),
            version: "4.981".to_string(),
            family: "snake".to_string(),
            corpus_version: "4.981".to_string(),
        }
    }

    fn parse_ok(text: &str) -> EngineStampRead<StampTargetInfo> {
        parse_engine_stamp(
            Some(text),
            &["snake_4981".to_string()],
            &|id| if id == "snake_4981" { Some(target()) } else { None },
            &|t| t.clone(),
        )
    }

    #[test]
    fn missing_when_no_text() {
        assert_eq!(
            parse_engine_stamp::<StampTargetInfo>(None, &[], &|_| None, &|t| t.clone()),
            EngineStampRead::Missing
        );
    }

    #[test]
    fn valid_stamp_present_and_trimmed() {
        let text = "\u{feff}  {\"schema\":1,\"profile\":\"snake_4981\",\"engine\":\"snake\",\"version\":\"4.981\"}  ";
        match parse_ok(text) {
            EngineStampRead::Present { profile, raw } => {
                assert_eq!(profile.profile_id, "snake_4981");
                assert!(raw.starts_with('{'));
                assert!(raw.ends_with('}'));
            }
            other => panic!("expected Present, got {other:?}"),
        }
    }

    #[test]
    fn malformed_shapes() {
        // 空串（去 BOM/空白后）。
        assert!(matches!(parse_ok("   "), EngineStampRead::Malformed { reason, .. } if reason == "empty stamp"));
        // 未知键。
        assert!(matches!(
            parse_ok("{\"schema\":1,\"profile\":\"snake_4981\",\"engine\":\"snake\",\"version\":\"4.981\",\"x\":1}"),
            EngineStampRead::Malformed { reason, .. } if reason.contains("unknown key")
        ));
        // 缺字段。
        assert!(matches!(
            parse_ok("{\"schema\":1,\"profile\":\"snake_4981\",\"engine\":\"snake\"}"),
            EngineStampRead::Malformed { reason, .. } if reason.contains("missing field")
        ));
        // schema 非整数（字符串型）/ 版本不符。
        assert!(matches!(
            parse_ok("{\"schema\":\"1\",\"profile\":\"snake_4981\",\"engine\":\"snake\",\"version\":\"4.981\"}"),
            EngineStampRead::Malformed { reason, .. } if reason.contains("schema must be an integer")
        ));
        assert!(matches!(
            parse_ok("{\"schema\":2,\"profile\":\"snake_4981\",\"engine\":\"snake\",\"version\":\"4.981\"}"),
            EngineStampRead::Malformed { reason, .. } if reason.contains("unsupported schema")
        ));
        // profile 非字符串。
        assert!(matches!(
            parse_ok("{\"schema\":1,\"profile\":1,\"engine\":\"snake\",\"version\":\"4.981\"}"),
            EngineStampRead::Malformed { reason, .. } if reason.contains("profile must be a string")
        ));
        // 未知 profile / 引擎不符 / 版本不符。
        assert!(matches!(
            parse_ok("{\"schema\":1,\"profile\":\"nope\",\"engine\":\"snake\",\"version\":\"4.981\"}"),
            EngineStampRead::Malformed { reason, .. } if reason.contains("unknown profile")
        ));
        assert!(matches!(
            parse_ok("{\"schema\":1,\"profile\":\"snake_4981\",\"engine\":\"era\",\"version\":\"4.981\"}"),
            EngineStampRead::Malformed { reason, .. } if reason.contains("engine mismatch")
        ));
        assert!(matches!(
            parse_ok("{\"schema\":1,\"profile\":\"snake_4981\",\"engine\":\"snake\",\"version\":\"4.980\"}"),
            EngineStampRead::Malformed { reason, .. } if reason.contains("unsupported version")
        ));
    }

    #[test]
    fn strict_parser_rejects_duplicate_nested_trailing_and_bad_escape() {
        let bad = [
            "{\"schema\":1,\"schema\":1,\"profile\":\"p\",\"engine\":\"snake\",\"version\":\"4.981\"}",
            "{\"schema\":{\"a\":1},\"profile\":\"p\",\"engine\":\"snake\",\"version\":\"4.981\"}",
            "{\"schema\":1,\"profile\":\"p\",\"engine\":\"snake\",\"version\":\"4.981\"} junk",
            "{\"schema\":1,\"profile\":\"p\\q\",\"engine\":\"snake\",\"version\":\"4.981\"}",
            "{\"schema\":01,\"profile\":\"p\",\"engine\":\"snake\",\"version\":\"4.981\"}",
            "{\"schema\":true,\"profile\":\"p\",\"engine\":\"snake\",\"version\":\"4.981\"}",
        ];
        for text in bad {
            assert!(
                matches!(parse_ok(text), EngineStampRead::Malformed { .. }),
                "expected Malformed for {text}"
            );
        }
    }

    #[test]
    fn unknown_keys_are_reported_in_deterministic_order() {
        let text = "{\"schema\":1,\"profile\":\"snake_4981\",\"engine\":\"snake\",\"version\":\"4.981\",\"zeta\":1,\"alpha\":2,\"middle\":3}";
        let first = parse_ok(text);
        for _ in 0..16 {
            match parse_ok(text) {
                EngineStampRead::Malformed { reason, .. } => {
                    assert_eq!(reason, "unknown key(s): alpha, middle, zeta");
                }
                other => panic!("expected Malformed, got {other:?}"),
            }
        }
        assert_eq!(first, parse_ok(text));
    }

    #[test]
    fn unicode_escape_supports_surrogate_pairs_and_lone_surrogates_stay_malformed() {
        let ok = parse_ok("{\"schema\":1,\"profile\":\"\\uD83D\\uDE00\",\"engine\":\"snake\",\"version\":\"4.981\"}");
        match ok {
            EngineStampRead::Malformed { reason, .. } => {
                assert!(reason.contains("unknown profile: '😀'"), "{reason}");
            }
            other => panic!("expected unknown profile diagnostic, got {other:?}"),
        }
        assert!(matches!(
            parse_ok("{\"schema\":1,\"profile\":\"\\uD83D\",\"engine\":\"snake\",\"version\":\"4.981\"}"),
            EngineStampRead::Malformed { .. }
        ));
        assert!(matches!(
            parse_ok("{\"schema\":1,\"profile\":\"\\uDE00\",\"engine\":\"snake\",\"version\":\"4.981\"}"),
            EngineStampRead::Malformed { .. }
        ));
    }
}
