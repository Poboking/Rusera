//! 状态行多语词表与判定口径（源 `core/screen/ScreenVocabulary.kt`，P1-4 词表外置）。
//!
//! 判定两档：① 词命中（ASCII 词按词边界、大小写不敏感；中/日文按子串）；
//! ② 数值语法（`当前/上限` 数字对，或至少两条 `标签(数值)` 紧凑读数）。纯函数。

use std::sync::LazyLock;

use regex::Regex;

/// 一套命名状态词表档案（`ScreenVocabulary.kt:14-23`）。
#[derive(Clone, Debug)]
pub struct ScreenVocabularyProfile {
    pub name: &'static str,
    pub status_markers: &'static [&'static str],
}

impl ScreenVocabularyProfile {
    /// 按本档案纯词表判定（不含数值语法）。
    pub fn contains_status_marker(&self, text: &str) -> bool {
        ScreenVocabulary::contains_status_marker(text, self.status_markers)
    }

    /// 按本档案判定状态行（词表命中或数值读数语法命中）。
    pub fn is_status_line(&self, text: &str) -> bool {
        ScreenVocabulary::is_status_line(text, self.status_markers)
    }
}

/// 中文状态字段词（`ScreenVocabulary.kt:41-54`）。
pub const CHINESE_STATUS_MARKERS: &[&str] =
    &["所持金", "体力", "气力", "精力", "时间", "时刻", "清洁度", "时间停止", "TSP", "HP", "MP", "LV"];

/// 日文状态字段词（`ScreenVocabulary.kt:57-77`）。
pub const JAPANESE_STATUS_MARKERS: &[&str] = &[
    "所持金", "体力", "気力", "精力", "時間", "時刻", "刻", "残り", "日目", "曜日", "春之月", "夏之月",
    "秋之月", "冬之月", "時間停止", "TSP", "HP", "MP", "LV",
];

/// 英文状态字段词（只收明确读数标签，不收 Time/Day/Date 裸词，`ScreenVocabulary.kt:85-98`）。
pub const ENGLISH_STATUS_MARKERS: &[&str] = &[
    "HP", "MP", "LV", "TSP", "EXP", "Money", "Gold", "Status", "Stamina", "Energy", "Cleanliness", "Weather",
];

/// 合并缺省词表（中/日/英并集，保持插入顺序去重）。
pub const DEFAULT_STATUS_MARKERS: &[&str] = &[
    "所持金", "体力", "气力", "精力", "时间", "时刻", "清洁度", "时间停止", "TSP", "HP", "MP", "LV",
    "気力", "時間", "時刻", "刻", "残り", "日目", "曜日", "春之月", "夏之月", "秋之月", "冬之月",
    "EXP", "Money", "Gold", "Status", "Stamina", "Energy", "Cleanliness", "Weather",
];

/// 缺省档案。
pub const DEFAULT_PROFILE: ScreenVocabularyProfile =
    ScreenVocabularyProfile { name: "default", status_markers: DEFAULT_STATUS_MARKERS };
pub const CHINESE_PROFILE: ScreenVocabularyProfile =
    ScreenVocabularyProfile { name: "zh", status_markers: CHINESE_STATUS_MARKERS };
pub const JAPANESE_PROFILE: ScreenVocabularyProfile =
    ScreenVocabularyProfile { name: "ja", status_markers: JAPANESE_STATUS_MARKERS };
pub const ENGLISH_PROFILE: ScreenVocabularyProfile =
    ScreenVocabularyProfile { name: "en", status_markers: ENGLISH_STATUS_MARKERS };

/// 命中词表所需最少紧凑读数条数（单个 `(100)` 太易是正文，两条起才算状态带）。
const COMPACT_READING_MIN: usize = 2;

static GAUGE_PAIR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"([0-9]+)[\s\u{3000}]*[/／][\s\u{3000}]*([0-9]+)").unwrap()
});
static GAUGE_VALUE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"([^\s()（）\[\]【】:：]{1,10})?[（(]\s*([0-9]+)\s*[）)]").unwrap()
});
static HTML_TAG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^<>]*>").unwrap());

/// 状态行多语词表与判定口径（`ScreenVocabulary.kt:38-218`）。
pub struct ScreenVocabulary;

impl ScreenVocabulary {
    /// 只做词命中判定（缺省词表 ∪ `extra_markers`，大小写不敏感），不看数值语法。
    pub fn contains_status_marker(text: &str, extra_markers: &[&str]) -> bool {
        if text.is_empty() {
            return false;
        }
        if extra_markers.iter().any(|m| !m.is_empty() && marker_matches(m, text)) {
            return true;
        }
        DEFAULT_STATUS_MARKERS.iter().any(|m| marker_matches(m, text))
    }

    /// 状态行判定：空白行不算；词命中、`当前/上限` 数字对、或至少两条紧凑读数都算。
    pub fn is_status_line(text: &str, extra_markers: &[&str]) -> bool {
        if text.trim().is_empty() {
            return false;
        }
        let plain = Self::to_plain_text(text);
        Self::contains_status_marker(text, extra_markers)
            || GAUGE_PAIR_RE.is_match(&plain)
            || GAUGE_VALUE_RE.find_iter(&plain).count() >= COMPACT_READING_MIN
    }

    /// 剔除 HTML 标签并把全角数字折成 ASCII（`ScreenVocabulary.kt:200-217`）。
    pub fn to_plain_text(text: &str) -> String {
        let folded = Self::to_ascii_digits(text);
        HTML_TAG_RE.replace_all(&folded, "").into_owned()
    }

    /// 全角数字 `０`..`９` 折成 ASCII，其余原样；无全角数字时返回原串。
    pub fn to_ascii_digits(text: &str) -> String {
        let Some(first) = text.find(|c: char| ('０'..='９').contains(&c)) else {
            return text.to_string();
        };
        let mut out = String::with_capacity(text.len());
        out.push_str(&text[..first]);
        for ch in text[first..].chars() {
            if ('０'..='９').contains(&ch) {
                out.push(char::from_u32('0' as u32 + (ch as u32 - '０' as u32)).unwrap());
            } else {
                out.push(ch);
            }
        }
        out
    }
}

/// 词命中：纯 ASCII 字母数字词按 **ASCII 词边界** 大小写不敏感匹配
/// （Kotlin `(?<![A-Za-z0-9])…(?![A-Za-z0-9])` 口径：相邻中/日文字符不算词字符，
/// 所以 `HP中` 必须命中，而 Rust 正则的 Unicode `\b` 会漏判）；其余按子串匹配。
/// 不走 `Regex::new`：热路径零正则编译、零分配。
#[inline]
fn marker_matches(marker: &str, text: &str) -> bool {
    if is_word_marker(marker) {
        ascii_word_matches(text, marker)
    } else {
        text.contains(marker)
    }
}

fn ascii_word_matches(text: &str, marker: &str) -> bool {
    let hay = text.as_bytes();
    let needle = marker.as_bytes();
    if needle.is_empty() || needle.len() > hay.len() {
        return false;
    }
    for start in 0..=hay.len() - needle.len() {
        if hay[start..start + needle.len()].eq_ignore_ascii_case(needle) {
            let before_ok = start == 0 || !hay[start - 1].is_ascii_alphanumeric();
            let end = start + needle.len();
            let after_ok = end == hay.len() || !hay[end].is_ascii_alphanumeric();
            if before_ok && after_ok {
                return true;
            }
        }
    }
    false
}

fn is_word_marker(marker: &str) -> bool {
    !marker.is_empty()
        && marker.chars().all(|c| (c as u32) < 0x7F && c.is_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_boundary_and_cjk_substring() {
        assert!(ScreenVocabulary::contains_status_marker("HP 100", &[]));
        assert!(!ScreenVocabulary::contains_status_marker("SHP 9", &[])); // 词边界
        assert!(ScreenVocabulary::contains_status_marker("体力 100", &[]));
        assert!(ScreenVocabulary::contains_status_marker("所持金は", &[]));
        assert!(ScreenVocabulary::contains_status_marker("自定义词", &["自定义词"]));
        // L26-P2-6：相邻中/日文字符不是 ASCII 词字符，粘连时仍须命中。
        assert!(ScreenVocabulary::contains_status_marker("HP中", &[]));
        assert!(ScreenVocabulary::contains_status_marker("状态hp１００", &[]));
        assert!(ScreenVocabulary::contains_status_marker("所持金は", &[]));
        assert!(!ScreenVocabulary::contains_status_marker("HPX", &[]));
        assert!(!ScreenVocabulary::contains_status_marker("XHP", &[]));
        assert!(ScreenVocabulary::contains_status_marker("EXP中", &["EXP"]));
    }

    #[test]
    fn status_line_by_marker_or_readings() {
        assert!(ScreenVocabulary::is_status_line("体力 100/200", &[]));
        assert!(ScreenVocabulary::is_status_line("HP(100) MP(50)", &[]));
        assert!(!ScreenVocabulary::is_status_line("今天天气不错", &[]));
        assert!(!ScreenVocabulary::is_status_line("普通正文", &[]));
    }

    #[test]
    fn fullwidth_digits_and_html_strip() {
        assert_eq!(ScreenVocabulary::to_ascii_digits("体力１２３"), "体力123");
        assert_eq!(ScreenVocabulary::to_plain_text("<b>HP</b> １００"), "HP 100");
    }
}
