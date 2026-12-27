//! REGEXPMATCH / FINDELEMENT 共用的 UTF-16 ↔ Rust `regex` UTF-8 投影边界。
//!
//! Kotlin 权威实现 `dotNetRegex`（`fn/PureMethods.kt:1031-1035`）是 JVM `Regex`；
//! JDK Pattern 在 UTF-16 输入上按 Unicode code point 匹配，但合法代理对的两个代码元
//! 可被单个 `.`/字符类/量词原子覆盖，也允许孤立代理项作为单个 input char 匹配。
//! Rust `regex` 只能匹配合法 Unicode 标量串，因此：
//! - 合法 UTF-16（ASCII/中文/emoji 代理对）：转成 Rust `String`，匹配返回的 UTF-8
//!   字节偏移必须精确落在投影边界，再映射回原始 UTF-16 code-unit 下标；组值按原始
//!   code units 无损切片回写。
//! - 输入或模式含孤立代理项：显式 `RegexUtf16Error`，绝不 `from_utf16_lossy` 成
//!   U+FFFD 后把替换符当原字符参与匹配；调用方统一转 CodeEE。
//! - 非边界字节偏移：同样显式内部投影错误，不再 `unwrap_or(0)` 静默夹到开头。
//!
//! Rust regex 本身不支持的 lookaround/反向引用继续由编译错误显式拒绝；其 Unicode
//! 字符类默认覆盖标量，与 JDK `(?U)`/ICU Unicode 类在合法标量输入上对齐。

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RegexUtf16Part {
    Input,
    Pattern,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RegexUtf16Error {
    LoneSurrogate {
        part: RegexUtf16Part,
        index: usize,
        unit: u16,
    },
    NonBoundaryOffset {
        offset: usize,
    },
    InvalidUtf16,
}

impl RegexUtf16Error {
    pub(crate) fn message(&self, fn_name: &str) -> String {
        match *self {
            Self::LoneSurrogate { part, index, unit } => {
                let arg = match part {
                    RegexUtf16Part::Input => "第1参数（待匹配文本）",
                    RegexUtf16Part::Pattern => "第2参数（正则模式）",
                };
                format!(
                    "{fn_name}函数: {arg}第{index}个UTF-16代码元是孤立代理项U+{unit:04X}；Rust正则引擎只支持Unicode标量，显式拒绝而不使用U+FFFD有损投影"
                )
            }
            Self::NonBoundaryOffset { offset } => format!(
                "{fn_name}函数: 正则匹配返回的UTF-8字节偏移{offset}不在投影字符边界，无法无损映射回UTF-16下标"
            ),
            Self::InvalidUtf16 => {
                format!("{fn_name}函数: 输入不是可投影的合法UTF-16文本")
            }
        }
    }
}

/// 找首个未成对代理项（高位后必须紧跟低位；任何剩余高低位都是孤立项）。
fn lone_surrogate_index(units: &[u16]) -> Option<(usize, u16)> {
    let mut i = 0usize;
    while i < units.len() {
        let u = units[i];
        if (0xD800..=0xDBFF).contains(&u) {
            if units.get(i + 1).is_some_and(|&lo| (0xDC00..=0xDFFF).contains(&lo)) {
                i += 2;
                continue;
            }
            return Some((i, u));
        }
        if (0xDC00..=0xDFFF).contains(&u) {
            return Some((i, u));
        }
        i += 1;
    }
    None
}

/// 把 ERB 字符串参数的模式 UTF-16 无损转为 Rust regex pattern；孤立代理显式拒绝。
pub(crate) fn regex_pattern_from_units(
    units: &[u16],
) -> Result<String, RegexUtf16Error> {
    if let Some((index, unit)) = lone_surrogate_index(units) {
        return Err(RegexUtf16Error::LoneSurrogate {
            part: RegexUtf16Part::Pattern,
            index,
            unit,
        });
    }
    String::from_utf16(units).map_err(|_| RegexUtf16Error::InvalidUtf16)
}

/// 合法 UTF-16 文本的 Unicode 标量投影及精确边界表。
struct Utf16RegexText {
    text: String,
    /// 每个 Rust `char` 结束处的 UTF-8 字节偏移（严格递增）。
    byte_ends: Vec<usize>,
    /// 同一 char 结束处的原始 UTF-16 code-unit 下标（BMP +1，代理对 +2）。
    unit_ends: Vec<usize>,
}

impl Utf16RegexText {
    fn try_new(units: &[u16]) -> Result<Self, RegexUtf16Error> {
        if let Some((index, unit)) = lone_surrogate_index(units) {
            return Err(RegexUtf16Error::LoneSurrogate {
                part: RegexUtf16Part::Input,
                index,
                unit,
            });
        }
        let text = String::from_utf16(units).map_err(|_| RegexUtf16Error::InvalidUtf16)?;
        let mut byte_ends = Vec::with_capacity(units.len());
        let mut unit_ends = Vec::with_capacity(units.len());
        let mut bytes = 0usize;
        let mut code_units = 0usize;
        for ch in text.chars() {
            bytes += ch.len_utf8();
            code_units += ch.len_utf16();
            byte_ends.push(bytes);
            unit_ends.push(code_units);
        }
        debug_assert_eq!(code_units, units.len());
        Ok(Self { text, byte_ends, unit_ends })
    }

    /// UTF-8 字节偏移 → 原始 UTF-16 code-unit 下标；非字符边界返回 None（绝不夹到 0）。
    fn unit_at(&self, byte: usize) -> Option<usize> {
        if byte == 0 {
            return Some(0);
        }
        self.byte_ends
            .binary_search(&byte)
            .ok()
            .and_then(|idx| self.unit_ends.get(idx).copied())
    }
}

/// UTF-16 正则命中：合法输入按原标量投影匹配；孤立代理/非边界映射显式错误。
pub(crate) fn regex_hit_units(
    re: &regex::Regex,
    units: &[u16],
    exact: bool,
) -> Result<bool, RegexUtf16Error> {
    let mapped = Utf16RegexText::try_new(units)?;
    Ok(match re.find(&mapped.text) {
        Some(m) => !exact || (m.start() == 0 && m.end() == mapped.text.len()),
        None => false,
    })
}

#[derive(Debug)]
pub(crate) struct RegexpUnits {
    pub(crate) count: i64,
    pub(crate) group_count: i64,
    pub(crate) groups: Vec<ErbStr>,
}

/// REGEXPMATCH 全量捕获：匹配序 × 组序（含 0 组），原始 UTF-16 切片无损回写。
pub(crate) fn regexp_match_units(
    re: &regex::Regex,
    src: &[u16],
) -> Result<RegexpUnits, RegexUtf16Error> {
    let mapped = Utf16RegexText::try_new(src)?;
    let group_count = re.captures_len() as i64;
    let mut groups = Vec::new();
    let mut count = 0i64;
    for caps in re.captures_iter(&mapped.text) {
        count += 1;
        for g in 0..group_count as usize {
            let value = match caps.get(g) {
                Some(m) => {
                    let start = mapped
                        .unit_at(m.start())
                        .ok_or(RegexUtf16Error::NonBoundaryOffset { offset: m.start() })?;
                    let end = mapped
                        .unit_at(m.end())
                        .ok_or(RegexUtf16Error::NonBoundaryOffset { offset: m.end() })?;
                    ErbStr::from_units(&src[start..end])
                }
                None => ErbStr::empty(),
            };
            groups.push(value);
        }
    }
    Ok(RegexpUnits { count, group_count, groups })
}

/// 一次标量输入的 REGEXPMATCH 纯计算结果（测试/纯标量便利入口）。
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct RegexpOutcome {
    pub(crate) count: i64,
    pub(crate) group_count: i64,
    pub(crate) groups: Vec<String>,
}

/// 标量 `&str` 便利入口；ERB 路径一律走 `regex_pattern_from_units` + `regexp_match_units`。
#[cfg(test)]
pub(crate) fn regexp_match(src: &str, pattern: &str) -> Result<RegexpOutcome, String> {
    let re = regex::Regex::new(pattern).map_err(|e| {
        format!("REGEXPMATCH函数: 第2参数无法解析为正则表达式: {e}")
    })?;
    let group_count = re.captures_len() as i64;
    let mut groups = Vec::new();
    let mut count = 0i64;
    for caps in re.captures_iter(src) {
        count += 1;
        for g in 0..group_count as usize {
            let value = caps
                .get(g)
                .map(|m| m.as_str().to_string())
                .unwrap_or_default();
            groups.push(value);
        }
    }
    Ok(RegexpOutcome { count, group_count, groups })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_and_flatten_groups() {
        let o = regexp_match("abc123", "[a-z]+").unwrap();
        assert_eq!(o.count, 1);
        assert_eq!(o.group_count, 1);
        assert_eq!(o.groups, vec!["abc"]);
        let o = regexp_match("a1 b2", "([a-z])(\\d)").unwrap();
        assert_eq!(o.count, 2);
        assert_eq!(o.group_count, 3);
        assert_eq!(o.groups, vec!["a1", "a", "1", "b2", "b", "2"]);
    }

    #[test]
    fn bad_pattern_matches_kotlin_message() {
        let err = regexp_match("x", "[").unwrap_err();
        assert!(err.contains("第2参数无法解析为正则表达式"), "got: {err}");
    }

    #[test]
    fn utf16_projection_maps_ascii_chinese_and_emoji_code_units() {
        // JDK probe: "a1 b2" / ([a-z])(\d) → [0,2],[3,5] UTF-16 indices.
        let re = regex::Regex::new("([a-z])(\\d)").unwrap();
        let units: Vec<u16> = "a1 b2".encode_utf16().collect();
        let out = regexp_match_units(&re, &units).unwrap();
        assert_eq!(out.count, 2);
        assert_eq!(String::from_utf16(out.groups[0].units()).unwrap(), "a1");
        assert_eq!(out.groups[2].units(), "1".encode_utf16().collect::<Vec<_>>());
        assert_eq!(String::from_utf16(out.groups[3].units()).unwrap(), "b2");

        // JDK Pattern 在 Unicode 输入把 emoji 作为一个 code point：`.` 先吃 emoji（2 个 code unit）再吃 A。
        let dot = regex::Regex::new(".").unwrap();
        let emoji: Vec<u16> = "😀A".encode_utf16().collect();
        let out = regexp_match_units(&dot, &emoji).unwrap();
        assert_eq!(out.count, 2);
        assert_eq!(out.groups[0].units(), &emoji[..2]);
        assert_eq!(out.groups[1].units(), &emoji[2..]);

        // 中文/全角在 JDK (?U) 的 \w/\d 与 Rust Unicode 类均按标量覆盖。
        let word = regex::Regex::new("\\w+").unwrap();
        let units: Vec<u16> = "中文Ａ_!".encode_utf16().collect();
        let out = regexp_match_units(&word, &units).unwrap();
        assert_eq!(out.count, 1);
        assert_eq!(out.groups[0].units().len(), 4);
        let digit = regex::Regex::new("\\d+").unwrap();
        let units: Vec<u16> = "１２3x".encode_utf16().collect();
        let out = regexp_match_units(&digit, &units).unwrap();
        assert_eq!(out.groups[0].units().len(), 3);
    }

    #[test]
    fn utf16_projection_classes_quantifiers_anchors_and_multiline() {
        let emoji: Vec<u16> = "x😀y".encode_utf16().collect();
        let cap = regex::Regex::new("^x(.)y$").unwrap();
        let out = regexp_match_units(&cap, &emoji).unwrap();
        assert_eq!(out.groups[0].units(), &emoji[..4]);
        assert_eq!(out.groups[1].units(), &emoji[1..3]);
        let class = regex::Regex::new("[😀中]").unwrap();
        let units: Vec<u16> = "A😀中".encode_utf16().collect();
        let out = regexp_match_units(&class, &units).unwrap();
        assert_eq!(out.count, 2);
        assert_eq!(out.groups[0].units(), &units[1..3]);
        assert_eq!(out.groups[1].units(), &units[3..4]);
        let quant = regex::Regex::new("😀{2}").unwrap();
        let units: Vec<u16> = "😀😀x".encode_utf16().collect();
        let out = regexp_match_units(&quant, &units).unwrap();
        assert_eq!(out.groups[0].units().len(), 4);

        let units: Vec<u16> = "a\nb".encode_utf16().collect();
        assert!(!regex_hit_units(&regex::Regex::new("^b$").unwrap(), &units, false).unwrap());
        assert!(regex_hit_units(&regex::Regex::new("(?m)^b$").unwrap(), &units, false).unwrap());
        assert!(!regex_hit_units(&regex::Regex::new("zzz").unwrap(), &units, true).unwrap());
    }

    #[test]
    fn lone_surrogates_are_explicit_errors_not_fffd_matches() {
        let lone_hi = [0xD83D];
        let lone_lo = [0xDC00];
        let dot = regex::Regex::new(".").unwrap();
        let replacement = regex::Regex::new("\u{FFFD}").unwrap();
        for units in [&lone_hi[..], &lone_lo[..]] {
            for re in [&dot, &replacement] {
                let err = regex_hit_units(re, units, true).unwrap_err();
                assert!(matches!(err, RegexUtf16Error::LoneSurrogate { part: RegexUtf16Part::Input, .. }));
                let msg = err.message("FINDELEMENT");
                assert!(msg.contains("孤立代理项") && msg.contains("显式拒绝"), "{msg}");
            }
            let err = regexp_match_units(&dot, units).unwrap_err();
            assert!(matches!(err, RegexUtf16Error::LoneSurrogate { part: RegexUtf16Part::Input, .. }));
        }
        // 高代理后跟普通字符仍是孤立项；合法代理对不受影响。
        let broken_pair = [0xD83D, b'x' as u16];
        assert!(regexp_match_units(&dot, &broken_pair).is_err());
        assert!(regexp_match_units(&dot, &[0xD83D, 0xDE00]).is_ok());

        let pattern_err = regex_pattern_from_units(&[b'a' as u16, 0xD800]).unwrap_err();
        assert_eq!(pattern_err, RegexUtf16Error::LoneSurrogate {
            part: RegexUtf16Part::Pattern, index: 1, unit: 0xD800,
        });
        let msg = pattern_err.message("REGEXPMATCH");
        assert!(msg.contains("第2参数") && msg.contains("孤立代理项"), "{msg}");
        assert_eq!(regex_pattern_from_units(&[0xD83D, 0xDE00]).unwrap(), "😀");
    }
}
