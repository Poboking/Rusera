//! HTML 显示行切分与可见格宽（纯文本工具；从 dispatch.rs 拆出）。
//!
//! 切行状态机复刻 Kotlin `LineBufferConsoleSink.splitHtmlLines` / `closeOne` 与
//! `CellWidth.visibleHtmlCells`；本模块不含任何派发表/语句处理状态。
#![forbid(unsafe_code)]

/// 把 UTF-16 字符串按既有宽松 HTML 口径转成宿主投影 API 的 UTF-8 文本；孤立代理项按
/// U+FFFD 处理（与 `ErbStr::to_string` 同口径，显式收拢于此）。
pub(crate) fn html_text_from_units(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

/// HTML 片段可见占格数（`CellWidth.visibleHtmlCells` 的文本口径）：跳过标签原文
/// （引号感知、未闭合 `<` 按文本计），其余按 `rusera_vm_text::width::display_cells`
/// 计半角格（全角=2、半角=1）。HTML_PRINTC/LC 的 `padHtmlColumn` 用它算补齐空格数。
pub(crate) fn visible_html_cells(units: &[u16]) -> usize {
    let mut text: Vec<u16> = Vec::with_capacity(units.len());
    let mut i = 0usize;
    while i < units.len() {
        if units[i] == b'<' as u16 {
            let mut j = i + 1;
            let mut quote: Option<u16> = None;
            while j < units.len() {
                let c = units[j];
                if let Some(q) = quote {
                    if c == q {
                        quote = None;
                    }
                } else if c == b'\'' as u16 || c == b'"' as u16 {
                    quote = Some(c);
                } else if c == b'>' as u16 {
                    break;
                }
                j += 1;
            }
            if j < units.len() {
                i = j + 1;
                continue;
            }
        }
        text.push(units[i]);
        i += 1;
    }
    rusera_vm_text::width::display_cells(&text)
}

/// HTML_PRINT 显示行切分（Kotlin `LineBufferConsoleSink.splitHtmlLines` 口径）。
///
/// 切行点：裸 `\n` 与顶层 `<br>`/`<br/>`（`<br>` 标签本身剥除，空行也落一行，
/// 对应 Kotlin br 的 null 分段语义）。`<...>` 标签整体原样保留，标签属性引号内的
/// LF（golden 19221 条中 58 条 `<nonbutton title='...\n...'>`）不得切断：标签扫描
/// 引号感知，属性值内的 `>` 不提前闭合标签。
///
/// 段首包装串级重放（W18-L1，Kotlin `LineBufferConsoleSink.kt:3562-3609`）：
/// `<p align='...'>` / `<nobr>` 一旦在某行出现，其开标签原文作为 replay 源，在后续
/// 每一行行首重放（`</p>`/`</nobr>` 只随正文保留、不清 replay，对齐 C#
/// `HtmlManager.cs:687-710` 的 Alignment/FlagNobr 跨整串有效）；开放的
/// font/b/i/u/s/button/nonbutton/clearbutton 标签在行行尾逆序补闭合、下一行行首重放。
/// 这复刻语料 `NEWGAME_UTILS.ERB:77` 单条 HTML_PRINT 内 `<p align='left'><nobr><br>`
/// 之后每条按钮行都带 `<p align='left'><nobr>` 前缀的 golden 形态（首差 idx100）。
///
/// 尾行（最后一个切行点之后）若剥掉标签后无可见文本且不含 `<img>/<shape>` 图形标签，
/// 则丢弃（Kotlin `splitHtmlLines` 尾行条件 `htmlVisibleText`/`GRAPHIC_TAG_REGEX`，
/// `LineBufferConsoleSink.kt:3802`），避免把结尾 `</nobr></p>` 当成一条打印。
pub(crate) fn split_html_display_lines(units: &[u16]) -> Vec<Vec<u16>> {
    let mut splitter = HtmlLineSplitter::new();
    splitter.feed(units);
    splitter.finish()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TagKind {
    Br,
    P,
    Nobr,
    Font,
    B,
    I,
    U,
    S,
    Button,
    Nonbutton,
    Clearbutton,
    Other,
}

impl TagKind {
    #[inline]
    fn ascii_name(self) -> &'static [u8] {
        match self {
            TagKind::Br => b"br",
            TagKind::P => b"p",
            TagKind::Nobr => b"nobr",
            TagKind::Font => b"font",
            TagKind::B => b"b",
            TagKind::I => b"i",
            TagKind::U => b"u",
            TagKind::S => b"s",
            TagKind::Button => b"button",
            TagKind::Nonbutton => b"nonbutton",
            TagKind::Clearbutton => b"clearbutton",
            TagKind::Other => b"",
        }
    }

    #[inline]
    fn is_style(self) -> bool {
        matches!(
            self,
            TagKind::Font
                | TagKind::B
                | TagKind::I
                | TagKind::U
                | TagKind::S
                | TagKind::Button
                | TagKind::Nonbutton
                | TagKind::Clearbutton
        )
    }
}

#[inline]
fn ascii_ci_eq(units: &[u16], name: &[u8]) -> bool {
    units.len() == name.len()
        && units.iter().zip(name).all(|(&u, &b)| {
            u < 0x80 && (u as u8).eq_ignore_ascii_case(&b)
        })
}

/// 取 HTML 标签种类（大小写不敏感，零分配）；`tag` 含首尾 `<` `>`，支持 `</name>`。
#[inline]
fn html_tag_kind(tag: &[u16]) -> TagKind {
    let mut i = 1usize;
    if tag.get(i) == Some(&('/' as u16)) {
        i += 1;
    }
    let start = i;
    while i < tag.len() {
        let c = tag[i];
        let is_ws = c == ' ' as u16
            || c == '\t' as u16
            || c == '\n' as u16
            || c == '\r' as u16
            || c == 0x0C
            || c == 0x0B;
        if c == '>' as u16 || c == '/' as u16 || is_ws {
            break;
        }
        i += 1;
    }
    if start == i {
        return TagKind::Other;
    }
    let name = &tag[start..i];
    for kind in [
        TagKind::Nonbutton,
        TagKind::Clearbutton,
        TagKind::Button,
        TagKind::Nobr,
        TagKind::Font,
        TagKind::Br,
        TagKind::P,
        TagKind::B,
        TagKind::I,
        TagKind::U,
        TagKind::S,
    ] {
        if ascii_ci_eq(name, kind.ascii_name()) {
            return kind;
        }
    }
    TagKind::Other
}

/// [`split_html_display_lines`] 的逐行切分状态（p/nobr 与开放样式标签串级）。
///
/// 标签只记录在输入单元切片上的借用区间与种类，不为每个标签分配 `Vec<u16>`/`String`；
/// DRAW_COLOREDMAP 单帧上千个 `<font color=...>` 标签的切行因此零标签级分配。
struct HtmlLineSplitter<'a> {
    out: Vec<Vec<u16>>,
    /// 当前行正文（标签原文与文本逐单元累积）。
    cur: Vec<u16>,
    /// 当前行行首重放前缀（上一行落行时定格的 replay 集）。
    prefix: Vec<u16>,
    /// 活动 `<p ...>` 开标签原文（跨切行持久，闭标签不清值）。
    replay_p: Option<&'a [u16]>,
    /// 活动 `<nobr>` 开标签原文。
    replay_nobr: Option<&'a [u16]>,
    /// 开放的样式/按钮标签原文（开序），行尾逆序闭合、下行行首重放。
    open_tags: Vec<(&'a [u16], TagKind)>,
    saw_break: bool,
}

impl<'a> HtmlLineSplitter<'a> {
    fn new() -> Self {
        Self {
            out: Vec::new(),
            cur: Vec::new(),
            prefix: Vec::new(),
            replay_p: None,
            replay_nobr: None,
            open_tags: Vec::new(),
            saw_break: false,
        }
    }

    fn feed(&mut self, units: &'a [u16]) {
        self.cur.reserve(units.len());
        let mut i = 0usize;
        while i < units.len() {
            let u = units[i];
            if u == '<' as u16 {
                // 引号感知扫描到匹配 '>'，整个标签（含 `<` `>`）停留在输入切片上。
                let mut j = i + 1;
                let mut quote: Option<u16> = None;
                let mut closed = false;
                while j < units.len() {
                    let c = units[j];
                    j += 1;
                    if let Some(q) = quote {
                        if c == q {
                            quote = None;
                        }
                    } else if c == '\'' as u16 || c == '"' as u16 {
                        quote = Some(c);
                    } else if c == '>' as u16 {
                        closed = true;
                        break;
                    }
                }
                if !closed {
                    // 无 '>' 的孤立 '<'：宽容当文本（Kotlin parseHtmlTag 返回 null）。
                    self.cur.extend_from_slice(&units[i..j]);
                    i = j;
                    continue;
                }
                let tag = &units[i..j];
                let kind = html_tag_kind(tag);
                let is_close = tag.get(1) == Some(&('/' as u16));
                match kind {
                    TagKind::Br => {
                        // `<br>` 剥除并落行（空行也落，Kotlin br 的 null 分段语义）。
                        self.close_row();
                        self.saw_break = true;
                    }
                    TagKind::P if !is_close => {
                        self.replay_p = Some(tag);
                        self.cur.extend_from_slice(tag);
                    }
                    TagKind::Nobr if !is_close => {
                        self.replay_nobr = Some(tag);
                        self.cur.extend_from_slice(tag);
                    }
                    kind if kind.is_style() => {
                        if is_close {
                            if let Some(pos) =
                                self.open_tags.iter().rposition(|(_, k)| *k == kind)
                            {
                                self.open_tags.remove(pos);
                            }
                        } else {
                            self.open_tags.push((tag, kind));
                        }
                        self.cur.extend_from_slice(tag);
                    }
                    _ => {
                        // 其余标签（含 `</p>`/`</nobr>` 闭标签、img/shape/div/未知）原文保留。
                        self.cur.extend_from_slice(tag);
                    }
                }
                i = j;
                continue;
            }
            if u == '\n' as u16 {
                self.close_row();
                self.saw_break = true;
                i += 1;
                continue;
            }
            if u == '\r' as u16 {
                i += 1;
                continue;
            }
            self.cur.push(u);
            i += 1;
        }
    }

    /// 落一行：`prefix + cur + 开放栈逆序闭合`，再为下一行算 replay 前缀。
    fn close_row(&mut self) {
        let mut row = Vec::with_capacity(
            self.prefix.len() + self.cur.len() + self.open_tags.len() * 8,
        );
        row.extend_from_slice(&self.prefix);
        row.extend_from_slice(&self.cur);
        for (_, kind) in self.open_tags.iter().rev() {
            let name = kind.ascii_name();
            row.push(b'<' as u16);
            row.push(b'/' as u16);
            for &b in name {
                row.push(b as u16);
            }
            row.push(b'>' as u16);
        }
        self.out.push(row);
        self.cur.clear();
        // 下一行行首重放序与 Kotlin closeOne nextPrefix 一致：p → nobr → 开放标签原文。
        self.prefix.clear();
        if let Some(p) = self.replay_p {
            self.prefix.extend_from_slice(p);
        }
        if let Some(n) = self.replay_nobr {
            self.prefix.extend_from_slice(n);
        }
        for (tag, _) in &self.open_tags {
            self.prefix.extend_from_slice(tag);
        }
    }

    fn finish(mut self) -> Vec<Vec<u16>> {
        // 尾行仅在有可见文本（剥标签后）或图形标签时落行；纯闭标签尾巴丢弃。
        if !self.cur.is_empty()
            && (html_has_visible_text(&self.cur) || html_has_graphic_tag(&self.cur))
        {
            if self.out.is_empty()
                && self.prefix.is_empty()
                && self.replay_p.is_none()
                && self.replay_nobr.is_none()
                && self.open_tags.is_empty()
            {
                // 单行常见形态：直接把累积缓冲交给结果，省掉一次整行拷贝。
                self.out.push(self.cur);
            } else {
                self.close_row();
            }
        }
        self.out
    }
}

/// 剥掉标签后是否仍有文本单元（含空白；Kotlin `htmlVisibleText` 非空即保留）。
fn html_has_visible_text(units: &[u16]) -> bool {
    let mut i = 0usize;
    let mut in_tag = false;
    let mut quote: Option<u16> = None;
    while i < units.len() {
        let c = units[i];
        if !in_tag && c == '<' as u16 {
            in_tag = true;
            quote = None;
            i += 1;
            continue;
        }
        if in_tag {
            if let Some(q) = quote {
                if c == q {
                    quote = None;
                }
            } else if c == '\'' as u16 || c == '"' as u16 {
                quote = Some(c);
            } else if c == '>' as u16 {
                in_tag = false;
            }
            i += 1;
            continue;
        }
        return true;
    }
    false
}

/// 尾行是否含 `<img`/`<shape` 图形标签（Kotlin `GRAPHIC_TAG_REGEX`）；ASCII 大小写不敏感子串匹配。
fn html_has_graphic_tag(units: &[u16]) -> bool {
    fn starts_with_ci(haystack: &[u16], needle: &[u8]) -> bool {
        haystack.len() >= needle.len()
            && haystack
                .iter()
                .take(needle.len())
                .zip(needle)
                .all(|(&u, &b)| u < 0x80 && (u as u8).eq_ignore_ascii_case(&b))
    }
    for i in 0..units.len() {
        if units[i] == '<' as u16 {
            let tail = &units[i..];
            if starts_with_ci(tail, b"<img") || starts_with_ci(tail, b"<shape") {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16s(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    // ---- W17-L1：split_html_display_lines 标签感知 ----

    #[test]
    fn html_split_bare_lf_outside_tags_breaks_lines() {
        assert_eq!(
            split_html_display_lines(&u16s("a\nb")),
            vec![u16s("a"), u16s("b")]
        );
    }

    #[test]
    fn html_split_lf_inside_tag_attribute_is_preserved() {
        let src = "<nonbutton title='x\ny'>[h]</nonbutton>";
        let lines = split_html_display_lines(&u16s(src));
        assert_eq!(lines.len(), 1, "属性引号内 LF 不得拆行");
        assert_eq!(lines[0], u16s(src));
    }

    #[test]
    fn html_split_br_tag_breaks_and_is_stripped() {
        assert_eq!(
            split_html_display_lines(&u16s("a<br>b")),
            vec![u16s("a"), u16s("b")]
        );
        assert_eq!(
            split_html_display_lines(&u16s("a<br/>b")),
            vec![u16s("a"), u16s("b")]
        );
    }

    #[test]
    fn html_split_golden_nonbutton_shape_keeps_attribute_lf() {
        // 取自 golden title-newgame-firstscreen idx227 的真实形态（属性内 2 个 LF）。
        let src = "     　种族:<font color='#C0C0C0'><nonbutton title='一种没有羽毛的两足动物。\n有些来自人里，有些来自外界。\n虽然比妖怪弱。'>[人类]</nonbutton></font>";
        let lines = split_html_display_lines(&u16s(src));
        assert_eq!(lines.len(), 1, "nonbutton title 属性内 LF 必须整体保留");
        assert_eq!(lines[0], u16s(src));
    }

    #[test]
    fn html_split_gt_inside_quoted_attribute_does_not_close_tag() {
        let src = "<a title='x>y\nz'>t</a>";
        let lines = split_html_display_lines(&u16s(src));
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0], u16s(src));
    }

    #[test]
    fn html_split_cr_stripped_outside_tags() {
        assert_eq!(
            split_html_display_lines(&u16s("a\r\nb")),
            vec![u16s("a"), u16s("b")]
        );
    }

    // ---- W18-L1：p/nobr 段首包装串级 replay（NEWGAME_UTILS.ERB:77 首差 idx100）----

    #[test]
    fn html_split_p_nobr_replay_prefixes_every_br_row() {
        // 复刻 NEWGAME_UTILS.ERB:77：<p><nobr><br> + 两条按钮行(各带<br>) + 额外<br> + 尾闭标签。
        let src = "<p align='left'><nobr><br>\
                   <shape type='space' param='100'><button value='0'>[  0]<shape type='space' param='50'>START</button><br>\
                   <shape type='space' param='100'><button value='1'>[  1]<shape type='space' param='50'>扮演模式</button><br>\
                   <br><br></nobr></p>";
        let lines = split_html_display_lines(&u16s(src));
        assert_eq!(
            lines,
            vec![
                u16s("<p align='left'><nobr>"),
                u16s("<p align='left'><nobr><shape type='space' param='100'><button value='0'>[  0]<shape type='space' param='50'>START</button>"),
                u16s("<p align='left'><nobr><shape type='space' param='100'><button value='1'>[  1]<shape type='space' param='50'>扮演模式</button>"),
                u16s("<p align='left'><nobr>"),
                u16s("<p align='left'><nobr>"),
            ],
            "每条 <br> 切出的行都应带活动 p/nobr 前缀；结尾纯闭标签尾行丢弃"
        );
    }

    #[test]
    fn html_split_p_nobr_replay_survives_close_tag_in_tail() {
        // </nobr></p> 只随尾行正文保留；纯闭标签尾行无可见文本 → 丢弃，不产生多余打印。
        let lines = split_html_display_lines(&u16s("<p align='left'><nobr>a<br></nobr></p>"));
        assert_eq!(lines, vec![u16s("<p align='left'><nobr>a")]);
    }

    #[test]
    fn html_split_open_style_tag_closes_at_row_end_and_replays_next() {
        // 开放的 <b> 跨行：行尾补 </b>，下一行行首重放 <b>（Kotlin closeOne 同序）。
        let lines = split_html_display_lines(&u16s("<b>a<br>b</b>"));
        assert_eq!(lines, vec![u16s("<b>a</b>"), u16s("<b>b</b>")]);
    }

    #[test]
    fn html_split_graphic_only_tail_is_kept() {
        // 尾行无文本但含 <shape> 图形标签时必须保留（Kotlin GRAPHIC_TAG_REGEX）。
        let lines = split_html_display_lines(&u16s("a<br><shape type='space' param='10'>"));
        assert_eq!(lines, vec![u16s("a"), u16s("<shape type='space' param='10'>")]);
    }
}
