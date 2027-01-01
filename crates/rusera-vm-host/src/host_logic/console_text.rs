//! `LineBufferConsoleSink.kt` HTML 文本/选项抽取纯函数（:1550-1944）的 headless 等价。
//!
//! 覆盖：`htmlVisibleText`、`htmlUnescapeEntities`/`numericEntity`、`htmlAttribute`、
//! `colorRgbOf`/`htmlOptionColorRgb`、`enclosingFontColors`、`clearedRanges`、
//! `isTagBoundary`/`findTagEnd`、`extractHtmlOptions`/`takeHtmlButtonSource`。
//!
//! 偏差声明（显式剩余，不造桩）：
//! - 列号用「可见文本半角格」近似（[`rusera_vm_text::width::display_cells`]）；Kotlin 走
//!   `inlineCursor` 像素/格混合尺，`<img>`/`<shape space>` 像素宽与 div 锚点几何归渲染层，
//!   本模块只保证按钮**值/标签/颜色/源编号/clearbutton 区间**抽取正确。
//! - `ColorNames` 完整命名色表只落常用基础色；未知命名色返回 `None`（与 Kotlin 宽容口径一致）。
//! - 注释剥离、引号内 `>` 跳过均按 Kotlin 扫描器语义实现，不引入 regex 依赖。

use rusera_vm_text::width::display_cells;
use rusera_vm_fn::html_entities::{html_to_plain_text_lenient, html_unescape_lenient};

use super::console_model::{ButtonValue, HtmlOption};

/// 标签名后分隔符（`LineBufferConsoleSink.kt:1746`）。
pub fn is_tag_boundary(c: char) -> bool {
    c == '>' || c == '/' || c.is_whitespace() || c == '\u{3000}'
}

/// 从 `from` 起找标签闭合 `>`，跳过引号内的 `>`（`LineBufferConsoleSink.kt:1756`）。
pub fn find_tag_end(src: &str, from: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    if from >= bytes.len() {
        return None;
    }
    let mut i = from;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let c = bytes[i];
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
        } else if c == b'\'' || c == b'"' {
            quote = Some(c);
        } else if c == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// ASCII 大小写不敏感子串查找（字节窗；标记均为 ASCII，避免 `to_lowercase` 改字节长）。
pub(super) fn find_ci(hay: &str, needle: &str, from: usize) -> Option<usize> {
    let h = hay.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return Some(from.min(h.len()));
    }
    if from > h.len() || h.len() < n.len() {
        return None;
    }
    let last_start = h.len() - n.len();
    // 所有实际调用点都是小写 ASCII 标记：先扫首字节，仅命中候选时才比较整段，
    // 避免旧实现对每个位置、每个字节都做 to_ascii_lowercase。
    if !n.iter().any(u8::is_ascii_uppercase) {
        let first = n[0];
        let mut i = from;
        while i <= last_start {
            if h[i].eq_ignore_ascii_case(&first)
                && h[i..i + n.len()].eq_ignore_ascii_case(n)
            {
                return Some(i);
            }
            i += 1;
        }
        return None;
    }
    // 保留旧契约：needle 含大写字母时按原始字节比较（历史上不会命中大写 ASCII 字母）。
    let mut i = from;
    while i + n.len() <= h.len() {
        if h[i..i + n.len()]
            .iter()
            .zip(n.iter())
            .all(|(a, b)| a.to_ascii_lowercase() == *b)
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod pod_find_ci_tests {
    use super::find_ci;

    #[test]
    fn ascii_case_insensitive_fast_path_matches_legacy_contract() {
        assert_eq!(find_ci("xx</CLEARBUTTON", "</clearbutton", 0), Some(2));
        assert_eq!(find_ci("<Button>x</button>", "<button", 0), Some(0));
        assert_eq!(find_ci("<button>x</button>", "</button", 1), Some(9));
        assert_eq!(find_ci("<ba<button", "<button", 0), Some(3));
        assert_eq!(find_ci("abc", "abcd", 0), None);
        assert_eq!(find_ci("abc", "", 2), Some(2));
        assert_eq!(find_ci("abc", "", 99), Some(3));
        assert_eq!(find_ci("<button", "<Button", 0), None);
    }
}

// HTML 实体还原与剥标签本身没有第二套宿主语义：String 入口只做 UTF-8→UTF-16 bridge，
// 具体扫描/命名实体/数字引用/标签规则全部委托 rusera-vm-fn 的 units 唯一核心。
fn string_to_units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn units_to_string(units: Vec<u16>) -> String {
    String::from_utf16_lossy(&units)
}

/// `htmlVisibleText`：剥标签 + 实体还原（委托 `rusera-vm-fn::html_entities::html_to_plain_text_lenient`）。
pub fn html_visible_text(html: &str) -> String {
    if !html.as_bytes().contains(&b'<') && !html.as_bytes().contains(&b'&') {
        return html.to_string();
    }
    units_to_string(html_to_plain_text_lenient(&string_to_units(html)))
}

/// UTF-8 直扫版 `<[^<]*>` 贪心剥标签（与 `rusera_vm_fn::html_entities::strip_html_tags`
/// 的 UTF-16 核心逐字节等价：`<`/`>` 为 ASCII 单字节，UTF-8 多字节续字节不会与之混淆）。
fn strip_tags_str(raw: &str) -> String {
    let bytes = raw.as_bytes();
    if !bytes.contains(&b'<') {
        return raw.to_string();
    }
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;
    while i < len {
        if bytes[i] == b'<' {
            let mut k = i + 1;
            while k < len && bytes[k] != b'<' {
                k += 1;
            }
            if let Some(rel) = bytes[i + 1..k].iter().rposition(|&b| b == b'>') {
                i = i + 1 + rel + 1;
                continue;
            }
            out.push('<');
            i += 1;
            continue;
        }
        let start = i;
        while i < len && bytes[i] != b'<' {
            i += 1;
        }
        out.push_str(&raw[start..i]);
    }
    out
}

/// 显示路径的可见文本：先剥注释，再走同一 units 剥标签/还原核心。
/// 热路径（逐格地图行只含 `<font>` 标签、无实体/注释）直接 UTF-8 单趟剥标签，避免
/// UTF-8→UTF-16→UTF-8 双转换；含 `&` 实体时仍走权威 units 核心保持逐字符同口径。
pub fn html_display_text(html: &str) -> String {
    let has_comment = find_ci(html, "<!--", 0).is_some();
    if !has_comment {
        if !html.as_bytes().contains(&b'&') {
            return strip_tags_str(html);
        }
        return html_visible_text(html);
    }
    let stripped = strip_comments(html);
    html_visible_text(&stripped)
}

/// 按钮正文标签删除后折叠空白（extractHtmlOptions label 口径）。
fn label_from_inner(inner: &str) -> String {
    html_visible_text(inner).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `htmlUnescapeEntities`：只做 String↔units 薄桥接，实体规则在 rusera-vm-fn 唯一核心。
pub fn html_unescape_entities(s: &str) -> String {
    units_to_string(html_unescape_lenient(&string_to_units(s)))
}

/// 从开标签属性串取属性值（`LineBufferConsoleSink.kt:1779`），支持引号/裸值/空白。
pub fn html_attribute(attrs: &str, name: &str) -> Option<String> {
    let mut i = 0;
    let skip_ws = |mut i: usize| {
        while i < attrs.len() {
            let ch = attrs[i..].chars().next().unwrap();
            if ch.is_whitespace() {
                i += ch.len_utf8();
            } else {
                break;
            }
        }
        i
    };
    while i < attrs.len() {
        i = skip_ws(i);
        let key_start = i;
        while i < attrs.len() {
            let ch = attrs[i..].chars().next().unwrap();
            if ch.is_whitespace() || ch == '=' {
                break;
            }
            i += ch.len_utf8();
        }
        let key = &attrs[key_start..i];
        i = skip_ws(i);
        if !attrs[i..].starts_with('=') {
            continue;
        }
        i += 1;
        i = skip_ws(i);
        let value = if i < attrs.len() && attrs[i..].starts_with(['\'', '"']) {
            let quote = attrs[i..].chars().next().unwrap();
            i += quote.len_utf8();
            let start = i;
            let rel = attrs[start..].find(quote);
            let end = rel.map_or(attrs.len(), |n| start + n);
            let quoted = attrs[start..end].to_string();
            i = if end < attrs.len() { end + quote.len_utf8() } else { end };
            quoted
        } else {
            let start = i;
            while i < attrs.len() {
                let ch = attrs[i..].chars().next().unwrap();
                if ch.is_whitespace() {
                    break;
                }
                i += ch.len_utf8();
            }
            attrs[start..i].to_string()
        };
        if key.eq_ignore_ascii_case(name) {
            return Some(value);
        }
    }
    None
}

/// 常用 HTML 命名色 → `0xRRGGBB`（完整表为剩余项；未知返回 `None`）。
fn named_color_rgb(name: &str) -> Option<i32> {
    Some(match name.to_ascii_lowercase().as_str() {
        "black" => 0x000000,
        "white" => 0xFFFFFF,
        "red" => 0xFF0000,
        "green" => 0x008000,
        "lime" => 0x00FF00,
        "blue" => 0x0000FF,
        "yellow" => 0xFFFF00,
        "cyan" | "aqua" => 0x00FFFF,
        "magenta" | "fuchsia" => 0xFF00FF,
        "gray" | "grey" => 0x808080,
        "silver" => 0xC0C0C0,
        "maroon" => 0x800000,
        "olive" => 0x808000,
        "navy" => 0x000080,
        "purple" => 0x800080,
        "teal" => 0x008080,
        "orange" => 0xFFA500,
        _ => return None,
    })
}

/// HTML `color` 属性 → `0xRRGGBB`（`LineBufferConsoleSink.kt:1902`）。
pub fn color_rgb_of(raw: &str) -> Option<i32> {
    let text = html_unescape_entities(raw).trim().to_string();
    if text.is_empty() {
        return None;
    }
    if !text.starts_with('#') {
        return named_color_rgb(&text);
    }
    let mut body = text[1..].to_string();
    if let Some(rest) = body.strip_prefix("0x") {
        body = rest.to_string();
    }
    let value = u32::from_str_radix(&body, 16).ok()?;
    if value <= 0x00FF_FFFF {
        Some(value as i32)
    } else {
        None
    }
}

/// 按钮正文第一个显式颜色（`<font color>` 优先，其次 `<shape color>`，:1819）。
pub fn html_option_color_rgb(html: &str) -> Option<i32> {
    let src = if html.contains("<!--") {
        strip_comments(html)
    } else {
        html.to_string()
    };
    let mut pos = 0;
    while pos < src.len() {
        let open = find_ci(&src, "<", pos)?;
        if open + 1 >= src.len() {
            return None;
        }
        let first = src.as_bytes()[open + 1];
        if first == b'/' || first == b'!' || first == b'?' {
            pos = open + 1;
            continue;
        }
        let mut i = open + 1;
        while i < src.len() {
            let ch = src[i..].chars().next().unwrap();
            if ch.is_whitespace() || ch == '>' || ch == '/' {
                break;
            }
            i += ch.len_utf8();
        }
        let name = &src[open + 1..i];
        let end = find_tag_end(&src, i)?;
        if name.eq_ignore_ascii_case("font") || name.eq_ignore_ascii_case("shape") {
            if let Some(raw) = html_attribute(&src[i..end], "color") {
                if let Some(rgb) = color_rgb_of(&raw) {
                    return Some(rgb);
                }
            }
        }
        pos = end + 1;
    }
    None
}

/// 剥 HTML 注释 `<!-- ... -->`（DOT_MATCHES_ALL 等价：非贪婪到首个 `-->`）。
fn strip_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut pos = 0;
    while pos < src.len() {
        let Some(open) = find_ci(src, "<!--", pos) else {
            out.push_str(&src[pos..]);
            break;
        };
        out.push_str(&src[pos..open]);
        let close = find_ci(src, "-->", open + 4);
        match close {
            Some(c) => pos = c + 3,
            None => {
                pos = src.len();
            }
        }
    }
    out
}

/// 前缀字色索引（`LineBufferConsoleSink.kt:1697`）：`starts` 为 `<font>` 闭合后生效点。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnclosingFontColors {
    starts: Vec<i32>,
    colors: Vec<i32>,
}

impl EnclosingFontColors {
    /// 查询 `before` 下标处的当前字色；无显式色返回 `None`（:1698）。
    pub fn at(&self, before: usize) -> Option<i32> {
        let limit = i32::try_from(before).unwrap_or(i32::MAX);
        // starts 升序：partition_point 返回首个 start > limit 的位置，其前一个即命中项。
        let hit = self.starts.partition_point(|&start| start <= limit);
        if hit == 0 {
            return None;
        }
        let c = self.colors[hit - 1];
        (c >= 0).then_some(c)
    }
}

/// 零拷贝属性值读取（语义同 [`html_attribute`] 的键/值解析：引号/裸值/空白）。
/// 热路径（逐格 `<font ...>` 标签）避免为每个属性分配 `String`。
fn html_attribute_borrowed<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    let bytes = attrs.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    while i < len {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key_start = i;
        while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let key = &attrs[key_start..i];
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len || bytes[i] != b'=' {
            if i >= len {
                break;
            }
            continue;
        }
        i += 1;
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let value = if i < len && (bytes[i] == b'\'' || bytes[i] == b'"') {
            let quote = bytes[i];
            i += 1;
            let start = i;
            while i < len && bytes[i] != quote {
                i += 1;
            }
            let v = &attrs[start..i];
            if i < len {
                i += 1;
            }
            v
        } else {
            let start = i;
            while i < len && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            &attrs[start..i]
        };
        if key.eq_ignore_ascii_case(name) {
            return Some(value);
        }
    }
    None
}

fn named_color_rgb_ci(name: &str) -> Option<i32> {
    let m = |s: &str| name.eq_ignore_ascii_case(s);
    if m("black") { Some(0x000000) }
    else if m("white") { Some(0xFFFFFF) }
    else if m("red") { Some(0xFF0000) }
    else if m("green") { Some(0x008000) }
    else if m("lime") { Some(0x00FF00) }
    else if m("blue") { Some(0x0000FF) }
    else if m("yellow") { Some(0xFFFF00) }
    else if m("cyan") || m("aqua") { Some(0x00FFFF) }
    else if m("magenta") || m("fuchsia") { Some(0xFF00FF) }
    else if m("gray") || m("grey") { Some(0x808080) }
    else if m("silver") { Some(0xC0C0C0) }
    else if m("maroon") { Some(0x800000) }
    else if m("olive") { Some(0x808000) }
    else if m("navy") { Some(0x000080) }
    else if m("purple") { Some(0x800080) }
    else if m("teal") { Some(0x008080) }
    else if m("orange") { Some(0xFFA500) }
    else { None }
}

/// 热路径无分配颜色解析：无实体时与 [`color_rgb_of`] 等价（`#RRGGBB`/`0x`/命名色）。
fn color_rgb_fast(raw: &str) -> Option<i32> {
    if raw.as_bytes().contains(&b'&') {
        return color_rgb_of(raw);
    }
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    if !text.starts_with('#') {
        return named_color_rgb_ci(text);
    }
    let mut body = &text[1..];
    if let Some(rest) = body.strip_prefix("0x") {
        body = rest;
    }
    let value = u32::from_str_radix(body, 16).ok()?;
    if value <= 0x00FF_FFFF {
        Some(value as i32)
    } else {
        None
    }
}

/// 单趟扫出每个 `<font>` 生效点 → 当前字色（`LineBufferConsoleSink.kt:1861`）。
/// 热路径直扫字节并要求零临时分配（逐格地图行每行上百个 `<font color>` 标签）。
pub fn enclosing_font_colors(src: &str) -> EnclosingFontColors {
    const MAX_CHARS: usize = 200_000;
    if src.len() > MAX_CHARS {
        return EnclosingFontColors::default();
    }
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut starts = Vec::with_capacity(16);
    let mut colors = Vec::with_capacity(16);
    let mut stack: Vec<Option<i32>> = Vec::new();
    let mut current: Option<i32> = None;
    let mut pos = 0usize;
    while pos < len {
        let Some(rel) = bytes[pos..].iter().position(|&b| b == b'<') else {
            break;
        };
        let open = pos + rel;
        if open + 4 <= len && &bytes[open..open + 4] == b"<!--" {
            match find_ci(src, "-->", open + 4) {
                Some(end) => {
                    pos = end + 3;
                    continue;
                }
                None => break,
            }
        }
        if open + 1 >= len {
            break;
        }
        let closing = bytes[open + 1] == b'/';
        let name_start = open + if closing { 2 } else { 1 };
        let mut i = name_start;
        while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' && bytes[i] != b'/' {
            i += 1;
        }
        let name = &src[name_start..i];
        let Some(end) = find_tag_end(src, i) else { break };
        if name.eq_ignore_ascii_case("font") {
            if closing {
                if !stack.is_empty() {
                    stack.pop();
                }
                current = stack.last().copied().flatten();
            } else {
                let attrs = &src[i..end];
                let color = html_attribute_borrowed(attrs, "color")
                    .and_then(|r| color_rgb_fast(r));
                stack.push(color.or(current));
                current = stack.last().copied().flatten();
            }
            starts.push((end + 1) as i32);
            colors.push(current.unwrap_or(-1));
        }
        pos = end + 1;
    }
    EnclosingFontColors { starts, colors }
}

/// `<clearbutton>` 跨行串级扫描状态（`LineBufferConsoleSink.kt:1689`）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClearButtonScan {
    pub inside: bool,
}

/// 本行 `<clearbutton>` 覆盖区间（左闭右开），并把行尾状态写回 `clear`（:1723）。
pub fn cleared_ranges(src: &str, clear: &mut ClearButtonScan) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    if clear.inside {
        spans.push((0, src.len()));
    }
    let mut pos = 0;
    loop {
        if !clear.inside {
            let Some(open) = find_ci(src, "<clearbutton", pos) else { break };
            clear.inside = true;
            spans.push((open, src.len()));
            pos = open + 1;
        } else {
            let Some(close) = find_ci(src, "</clearbutton", pos) else { break };
            if let Some(last) = spans.last_mut() {
                last.1 = close;
            }
            clear.inside = false;
            pos = close + 1;
        }
    }
    spans
}

/// 从已认识开标签集合按原文领源编号；领不到则发新号（`LineBufferConsoleSink.kt:1675`）。
pub fn take_html_button_source(
    pending: &mut Vec<(String, i32)>,
    open_raw: &str,
    next_group: &mut i32,
) -> i32 {
    if let Some(at) = pending.iter().position(|(raw, _)| raw == open_raw) {
        pending.remove(at).1
    } else {
        let id = *next_group;
        *next_group += 1;
        id
    }
}

/// 抽取一行 HTML 里的 `<button>`（`LineBufferConsoleSink.kt:1574`）。
///
/// - `sources`：本行已认识的 `开标签原文 → 源编号`（跨 `<br>` 重放用），调用方按行维护；
/// - `next_group`：源按钮发号器（sink 侧字段，纯函数外提）；
/// - `clear`：`<clearbutton>` 跨行串级状态，调用方按行序传入。
pub fn extract_html_options(
    html: &str,
    clear: &mut ClearButtonScan,
    sources: &mut Vec<(String, i32)>,
    next_group: &mut i32,
) -> Vec<HtmlOption> {
    if html.is_empty() {
        return Vec::new();
    }
    // 热路径（逐格地图行）：无按钮/clearbutton 时无需剥注释整份拷贝；若当前仍在
    // clearbutton 区间内则必须继续扫描闭合标签以维护跨行状态，故仅该情况放行。
    if !clear.inside
        && find_ci(html, "<button", 0).is_none()
        && find_ci(html, "<clearbutton", 0).is_none()
    {
        return Vec::new();
    }
    let src = strip_comments(html);
    let cleared = cleared_ranges(&src, clear);
    if find_ci(&src, "<button", 0).is_none() {
        return Vec::new();
    }
    let font_colors = enclosing_font_colors(&src);
    let mut out = Vec::new();
    let mut pos = 0;
    let mut measured_end = 0usize;
    let mut col = 0i32;
    while pos < src.len() {
        let Some(open) = find_ci(&src, "<button", pos) else { break };
        let name_end = open + "<button".len();
        if name_end < src.len() {
            if let Some(c) = src[name_end..].chars().next() {
                if !is_tag_boundary(c) {
                    pos = name_end;
                    continue;
                }
            }
        }
        let Some(open_end) = find_tag_end(&src, name_end) else { break };
        let Some(close) = find_ci(&src, "</button", open_end + 1) else { break };
        let Some(close_end) = find_tag_end(&src, close + "</button".len()) else { break };

        let open_raw = src[open..open_end + 1].to_string();
        let group_id = take_html_button_source(sources, &open_raw, next_group);

        // 列号口径：相对「真正落进 DisplayState 的可见文本」计列。上一颗闭标签到本颗开标签
        // 之间先剥标签/还原实体（`<shape type='space'>`/`<div xpos>` 这类只走布局偏移，
        // 不折算成行内列宽）；按钮区间宽度按剥离折叠后的 label 计，与 chunk 侧可见文本同尺。
        let prefix_visible = html_visible_text(&src[measured_end..open]);
        col += display_cells(&prefix_visible.encode_utf16().collect::<Vec<_>>()) as i32;
        let start = col;
        let inner = &src[open_end + 1..close];
        let label = label_from_inner(inner);
        let end = start + display_cells(&label.encode_utf16().collect::<Vec<_>>()) as i32;
        col = end;
        measured_end = close_end + 1;
        pos = close_end + 1;

        if cleared.iter().any(|(a, b)| open >= *a && open < *b) {
            continue;
        }
        let Some(raw_value) = html_attribute(&src[name_end..open_end], "value") else {
            continue;
        };
        let value_text = html_unescape_entities(&raw_value).trim().to_string();
        if value_text.is_empty() {
            continue;
        }
        let value = match value_text.parse::<i64>() {
            Ok(v) => ButtonValue::Int(v),
            Err(_) => ButtonValue::Str(value_text),
        };
        let color_rgb = html_option_color_rgb(inner).or_else(|| font_colors.at(open));
        out.push(HtmlOption {
            value,
            label,
            generation: 0,
            start_col: start,
            end_col: end,
            group_id,
            color_rgb,
        });
    }
    out
}

#[cfg(test)]
mod host_units_delegate_tests {
    use super::*;

    #[test]
    fn host_html_helpers_are_exact_thin_bridges_to_fn_units_core() {
        for src in [
            "A &amp; B &lt; C &nbsp; D",
            "&unknown; &#65; &#x42;",
            "&#xD83D;&#xDE00; &#xD800;",
            "😀 <b>漢</b> &apos;x&apos;",
            "<a title='>'>x</a> &quot;y&quot;",
        ] {
            let units: Vec<u16> = src.encode_utf16().collect();
            let expect_entity = String::from_utf16_lossy(
                &rusera_vm_fn::html_entities::html_unescape_lenient(&units),
            );
            assert_eq!(html_unescape_entities(src), expect_entity, "entity src={src:?}");
            let expect_visible = String::from_utf16_lossy(
                &rusera_vm_fn::html_entities::html_to_plain_text_lenient(&units),
            );
            assert_eq!(html_visible_text(src), expect_visible, "visible src={src:?}");
        }
        // 权威口径：nbsp 是 ASCII 空格，不再是宿主旧副本的 U+00A0。
        assert_eq!(html_unescape_entities("&nbsp;"), " ");
        assert!(!html_unescape_entities("&nbsp;").contains('\u{00A0}'));
    }
}
