//! 一屏的结构指纹（源 `core/screen/ScreenIdentity.kt`，HYBRID-UI-1 / W1）。
//!
//! 类别只回答「这一行承担什么角色」，不回答「写了什么」：同屏数值变化、角色名换人、
//! 颜色块换色都落回同一类别，保证 [`ScreenKey`] 跨帧稳定。
//! 纯函数、无时钟/随机/集合迭代顺序依赖，同输入必得同输出。
//!
//! 生产帧重载 `build(function, frame: &[DisplayLine], options, names)` 依赖
//! `host.LineBufferConsoleSink`/`ConsoleOption`（host 面，本 lane 禁改），未移植；
//! 宿主接线时把 DisplayLine 投影成 [`ScreenRow`] 后调 [`ScreenKeyBuilder::build`]。

use std::collections::HashSet;

/// 一行在屏识别口径下的稳定结构类别（`ScreenIdentity.kt:13-39`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowShape {
    Empty,
    Divider,
    Header,
    KeyValue,
    Stepper,
    ButtonRow,
    Text,
}

impl RowShape {
    /// 对应 Kotlin `enum.ordinal`（声明序，哈希喂料用）。
    pub fn ordinal(self) -> u8 {
        match self {
            RowShape::Empty => 0,
            RowShape::Divider => 1,
            RowShape::Header => 2,
            RowShape::KeyValue => 3,
            RowShape::Stepper => 4,
            RowShape::ButtonRow => 5,
            RowShape::Text => 6,
        }
    }
}

/// 一行屏内容的只读 DTO（`ScreenIdentity.kt:47-50`）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScreenRow {
    pub text: String,
    pub controls: Vec<ScreenRowControl>,
}

impl ScreenRow {
    pub fn new(text: impl Into<String>) -> Self {
        ScreenRow { text: text.into(), controls: Vec::new() }
    }
}

/// 行内控件只读投影（`ScreenIdentity.kt:60-65`）；列坐标为引擎半角格、区间半开，-1 未知。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScreenRowControl {
    pub label: String,
    pub submit_value: String,
    pub col_start: i32,
    pub col_end: i32,
}

/// 一屏的结构指纹（`ScreenIdentity.kt:85-116`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenKey {
    pub function: String,
    pub shape_hash: i64,
    pub rows: Vec<RowShape>,
    pub content_hash: i64,
}

impl ScreenKey {
    /// 可读稳定标识：函数键 + 16 进制形状指纹（无符号表示，避免负数歧义）。
    pub fn stable_id(&self) -> String {
        format!("{}@{:x}", self.function, self.shape_hash as u64)
    }

    /// 结构 + 内容版本标识：stableId + 内容指纹。
    pub fn content_id(&self) -> String {
        format!("{}#{:x}", self.stable_id(), self.content_hash as u64)
    }

    /// 按行形状估算的结构片段数（连续同形状的非空、非分隔行算一段；W1 上界估计，不参与门控）。
    pub fn structural_fragments(&self) -> usize {
        count_structural_fragments(&self.rows)
    }
}

const FNV_OFFSET: i64 = -3_750_763_034_362_895_579;
const FNV_PRIME: i64 = 1_099_511_628_211;
const ROW_SEPARATOR: u8 = 0x1E;
const FIELD_SEPARATOR: u8 = 0x1F;
const KEY_VALUE_COLON_MAX: usize = 40;

const DIVIDER_CHARS: &str = "─━═=-_―—‐‑‒–−ー┄┈┅┉┊┋＝*";
const HEADER_PREFIXES: &str = "【◆■◇□●○▲★☆◎※";
const STEPPER_MARKS: &[&str] = &[
    "+", "-", "＋", "－", "▲", "▼", "◀", "▶", "←", "→", "↑", "↓", "＜", "＞", "<", ">",
];

/// 从「函数键 + 行内容」构建 [`ScreenKey`] 的纯函数集合（`ScreenIdentity.kt:190-327`）。
pub struct ScreenKeyBuilder;

impl ScreenKeyBuilder {
    /// 从行 DTO 构建（`ScreenIdentity.kt:238-254`）。
    pub fn build(function_key: &str, rows: &[ScreenRow], names: &HashSet<String>) -> ScreenKey {
        let normalized: Vec<ScreenRow> = rows
            .iter()
            .map(|r| ScreenRow { text: Self::normalize(&r.text, names), controls: r.controls.clone() })
            .collect();
        let shapes: Vec<RowShape> = normalized.iter().map(Self::classify_row).collect();

        let mut shape_hash = FNV_OFFSET;
        shape_hash = mix_text(shape_hash, function_key);
        shape_hash = mix_byte(shape_hash, FIELD_SEPARATOR as i32);
        let mut content_hash = shape_hash;

        for (index, row) in normalized.iter().enumerate() {
            let ordinal = shapes[index].ordinal() as i32;
            shape_hash = mix_byte(shape_hash, ordinal);
            shape_hash = mix_byte(shape_hash, ROW_SEPARATOR as i32);
            content_hash = mix_byte(content_hash, ordinal);
            content_hash = mix_text(content_hash, &row.text);
            content_hash = mix_byte(content_hash, ROW_SEPARATOR as i32);
        }

        ScreenKey {
            function: function_key.to_string(),
            shape_hash,
            rows: shapes,
            content_hash,
        }
    }

    /// 从纯文本行构建（无控件；按钮行无法识别，按正文处理）。
    pub fn build_texts(function_key: &str, texts: &[String], names: &HashSet<String>) -> ScreenKey {
        let rows: Vec<ScreenRow> = texts.iter().map(|t| ScreenRow::new(t.clone())).collect();
        Self::build(function_key, &rows, names)
    }

    /// 判定一行结构类别（行 DTO 版本）。
    pub fn classify_row(row: &ScreenRow) -> RowShape {
        Self::classify(&row.text, &row.controls)
    }

    /// 判定一行结构类别（`ScreenIdentity.kt:284-299`）。顺序即优先级：
    /// 空行 → 分隔线 → 标题（仅无控件行）→ 键值 → 步进 → 按钮 → 正文。
    pub fn classify(text: &str, controls: &[ScreenRowControl]) -> RowShape {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return RowShape::Empty;
        }
        if is_divider(trimmed) {
            return RowShape::Divider;
        }
        if controls.is_empty()
            && trimmed.chars().next().map_or(false, |c| HEADER_PREFIXES.contains(c))
        {
            return RowShape::Header;
        }
        if controls.is_empty() && is_key_value(trimmed) {
            return RowShape::KeyValue;
        }
        if !controls.is_empty()
            && controls.len() <= 2
            && controls.iter().all(|c| is_stepper_mark(&c.label))
        {
            return RowShape::Stepper;
        }
        if !controls.is_empty() {
            return RowShape::ButtonRow;
        }
        RowShape::Text
    }

    /// 归一化一行正文（`ScreenIdentity.kt:311-325`）：脱敏角色名/标签/时间/色块/颜色/数字/序号，压空白。
    pub fn normalize(text: &str, names: &HashSet<String>) -> String {
        let mut out = text.to_string();
        // 已知角色名：按长度降序、再字典序（Kotlin sortedWith compareByDescending length thenBy it）。
        let mut sorted_names: Vec<&String> = names.iter().filter(|n| !n.trim().is_empty()).collect();
        sorted_names.sort_by(|a, b| b.chars().count().cmp(&a.chars().count()).then_with(|| a.cmp(b)));
        for name in sorted_names {
            out = out.replace(name, "@name");
        }
        out = NAME_LABEL_RE.replace_all(&out, "${1}${2}@name").to_string();
        out = TIME_RE.replace_all(&out, "@time").to_string();
        out = COLOR_SWATCH_RE.replace_all(&out, "@color").to_string();
        out = COLOR_RE.replace_all(&out, "@color").to_string();
        out = collapse_digits(&out);
        out = ORDINAL_RE.replace_all(&out, "[#]").to_string();
        out = SPACE_RE.replace_all(&out, " ").to_string();
        out.trim().to_string()
    }
}

use std::sync::LazyLock;

static NAME_LABEL_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(名前|なまえ|呼び名|NAME|Name|name)([：:])(\S+)").unwrap()
});
static TIME_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"[0-9０-９]{1,2}[:：][0-9０-９]{2}(?:[:：][0-9０-９]{2})?").unwrap()
});
static COLOR_SWATCH_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"■{2,}").unwrap());
static COLOR_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"#[0-9A-Fa-f]{3,8}").unwrap());
static ORDINAL_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"\[#+]").unwrap());
static SPACE_RE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\s+").unwrap());

fn is_divider(text: &str) -> bool {
    text.chars().count() >= 2 && text.chars().all(|c| DIVIDER_CHARS.contains(c))
}

fn is_key_value(text: &str) -> bool {
    let index = text.char_indices().find_map(|(i, c)| {
        if c == ':' || c == '：' {
            Some(i)
        } else {
            None
        }
    });
    // Kotlin indexOfFirst 返回 Char 下标（BMP 与字节偏移在 ASCII 段一致；CJK 前的冒号按字符序）。
    let char_index = index.map(|byte_i| text[..byte_i].chars().count());
    matches!(char_index, Some(i) if (1..=KEY_VALUE_COLON_MAX).contains(&i))
}

fn is_stepper_mark(label: &str) -> bool {
    let trimmed = label.trim().trim_matches(|c: char| "[ ]【】()（）".contains(c));
    STEPPER_MARKS.contains(&trimmed)
}

/// 数字串（含全角）整体压成单个井号（`ScreenIdentity.kt:346-362`）。
fn collapse_digits(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_digits = false;
    for ch in text.chars() {
        let digit = ch.is_ascii_digit() || ('０'..='９').contains(&ch);
        if digit {
            if !in_digits {
                out.push('#');
                in_digits = true;
            }
        } else {
            out.push(ch);
            in_digits = false;
        }
    }
    out
}

fn mix_byte(hash: i64, value: i32) -> i64 {
    (hash ^ ((value as i64) & 0xFF)).wrapping_mul(FNV_PRIME)
}

/// FNV-1a 喂一段文本：按 UTF-16 码元拆低/高字节（`ScreenIdentity.kt:369-377`）。
fn mix_text(hash: i64, text: &str) -> i64 {
    let mut acc = hash;
    for code in text.encode_utf16() {
        let code = code as i32;
        acc = mix_byte(acc, code & 0xFF);
        acc = mix_byte(acc, (code >> 8) & 0xFF);
    }
    acc
}

fn count_structural_fragments(rows: &[RowShape]) -> usize {
    let mut count = 0;
    let mut index = 0;
    while index < rows.len() {
        let shape = rows[index];
        if shape == RowShape::Empty || shape == RowShape::Divider {
            index += 1;
            continue;
        }
        count += 1;
        let mut next = index + 1;
        while next < rows.len() && rows[next] == shape {
            next += 1;
        }
        index = next;
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctrl(label: &str) -> ScreenRowControl {
        ScreenRowControl { label: label.to_string(), submit_value: label.to_string(), ..Default::default() }
    }

    #[test]
    fn classify_priority_order() {
        assert_eq!(ScreenKeyBuilder::classify("   ", &[]), RowShape::Empty);
        assert_eq!(ScreenKeyBuilder::classify("────", &[]), RowShape::Divider);
        assert_eq!(ScreenKeyBuilder::classify("【标题", &[]), RowShape::Header);
        assert_eq!(ScreenKeyBuilder::classify("体力: 100", &[]), RowShape::KeyValue);
        assert_eq!(ScreenKeyBuilder::classify("＋", &[ctrl("+")]), RowShape::Stepper);
        assert_eq!(ScreenKeyBuilder::classify("行", &[ctrl("确定")]), RowShape::ButtonRow);
        assert_eq!(ScreenKeyBuilder::classify("普通正文", &[]), RowShape::Text);
        // 带控件的标题前缀行不判 Header（G5）。
        assert_eq!(ScreenKeyBuilder::classify("□ 能力 □", &[ctrl("x")]), RowShape::ButtonRow);
    }

    #[test]
    fn shape_hash_stable_under_masked_change() {
        // 数字变化被归一化压成 #：形状与内容指纹都稳定（Kotlin normalize 口径）。
        let a = ScreenKeyBuilder::build_texts("SHOP", &["体力: 100".to_string(), "────".to_string()], &HashSet::new());
        let b = ScreenKeyBuilder::build_texts("SHOP", &["体力: 200".to_string(), "────".to_string()], &HashSet::new());
        assert_eq!(a.shape_hash, b.shape_hash);
        assert_eq!(a.content_hash, b.content_hash);
        assert_eq!(a.stable_id(), b.stable_id());
        assert_eq!(a.rows, b.rows);
        // 未被掩码的标签文本变化：形状同（KeyValue），内容指纹不同。
        let c = ScreenKeyBuilder::build_texts("SHOP", &["气力: 100".to_string(), "────".to_string()], &HashSet::new());
        assert_eq!(a.shape_hash, c.shape_hash);
        assert_ne!(a.content_hash, c.content_hash);
    }

    #[test]
    fn normalize_masks_dynamic_content() {
        let names = HashSet::from(["太郎".to_string()]);
        let n = ScreenKeyBuilder::normalize("太郎 体力 123/200 12:34 #ff0000", &names);
        assert!(n.contains("@name"));
        assert!(n.contains("@time"));
        assert!(n.contains("@color"));
        assert!(n.contains('#')); // 数字被压成 #
        assert!(!n.contains("123"));
    }
}
