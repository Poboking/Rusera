//! HTML_SUBSTRING / HTML_STRINGLINES / HTML_STRINGLEN 按显示宽度截断纯核（UTF-16 units）。
//!
//! 权威锚（Kotlin `core-vm/.../fn/HtmlMethods.kt`）：
//! - 注册层 `HTML_STRINGLEN` `:102-113`（flag=0 全角字数 `2*width/FontSize` 向上取整；flag≠0 像素宽）；
//! - 注册层 `HTML_SUBSTRING` `:117-127`（返回 `(head, tail)`，并写 `RESULTS:0/1`，写回留接线层）；
//! - 注册层 `HTML_STRINGLINES` `:131-149`（反复取 tail 计数，`next==text` 防死循环为有意偏差）；
//! - 贪心吃字符 `getSubStr` `:1216-1239`；标签栈截断 `htmlSubString` `:1262-1340`；
//! - 等宽近似 `approxTextWidth` `:1129-1138`（全角=FontSize、半角=FontSize/2）。
//!
//! 设计（铁律 11：度量只经注入 trait；铁律 R1：全是 UTF-16 code unit）：
//! - **对外全部吃 `&[u16]`、吐 `Vec<u16>`/`i64`**：反转义走 [`crate::html_entities::html_unescape_lenient`]
//!   （同一份 units 解码核），截断扫 `<`/`>`/空格/标签名全按 `u16` 单元；合法代理对与孤立代理
//!   单元在 head/tail 中原样保留（按 Kotlin `substring(i, i+1)` 的 unit 切点，不按码点重组）。
//! - [`HtmlTextMeasure`]：生产用 [`StrictHtmlMeasure`]（经 [`crate::html_strict::HtmlStrictParser`]，
//!   与 Kotlin `htmlLength` 同构）；宿主字体经调用期借用端口 `with_port(&mut dyn FontMeasurePort)`
//!   注入，不存档、不 `'static`、无 `unsafe`/`Arc`。测试可用 `Fn(&str) -> i64` 闭包。
//! - `getSubStr` 的探测串 `prefix + unit + suffix` 用复用的 `Vec<u16>` 缓冲拼装，零逐 unit String。
//!
//! 与 Kotlin 逐行核对结论（W28-L5 r16，权威 `HtmlMethods.kt:1262-1340`）：
//! - 标签栈 head/tail 精确行为已锁定：head 按 `close` 栈逆序补闭合标签（`:1334-1335`），
//!   tail 按 `open` 栈底→栈顶前置未闭合开标签（`:1336-1337`）；闭合标签弹栈空栈静默（`:1299-1301`）。
//! - 有意差异：① 预算用 `i64`（Kotlin `:1265` 为 32 位 Int 乘法，溢出未对齐，小值读数一致）；
//!   ② tail 组装加 `tail_start<=len` 越界守卫（Kotlin `:1338` 无条件 substring，正常 `<br>` 不触发）；
//!   ③ 实体用 lenient 还原（Kotlin 严格版对合法实体同结果，错误实体由严格出口报 CodeEE）。

use crate::html_entities::html_unescape_lenient;
use crate::html_strict_defaults::approx_width_units;

/// HTML 片段像素宽度度量注入面（生产由宿主/`HtmlStrictParser` 实现；测试用闭包）。
pub trait HtmlTextMeasure {
    /// UTF-16 code-unit 入口（生产实现应覆写本方法）。默认实现：能无损解码为 `&str` 时调用
    /// [`Self::measure_html`]（闭包实现用）；含孤立代理的探测串退回等宽近似
    /// [`approx_width_units`]`(html, self.font_size())`。这是仅实现 `Fn(&str)` 闭包的固有限制；
    /// [`StrictHtmlMeasure`] 覆写本方法，经 `TextMeasureRequest::text_units` 无损进端口。
    fn measure_html_units(&self, html: &[u16]) -> i64 {
        match String::from_utf16(html) {
            Ok(text) => self.measure_html(&text),
            Err(_) => approx_width_units(html, self.font_size()),
        }
    }

    /// `&str` 便捷入口。**实现者必须至少覆写 `measure_html_units` 或本方法之一**：
    /// 闭包实现只覆写本方法；[`StrictHtmlMeasure`] 只覆写 `measure_html_units`。
    fn measure_html(&self, html: &str) -> i64 {
        let units: Vec<u16> = html.encode_utf16().collect();
        self.measure_html_units(&units)
    }

    /// 配置字号（全角字数 → 像素预算换算 `length * font_size / 2`）；缺省 18（`ConfigData.cs:66`）。
    fn font_size(&self) -> i64 {
        crate::html_strict_defaults::DEFAULT_FONT_SIZE_PX
    }
}

/// 闭包即度量（`measure_html` 委托闭包；`font_size` 用 trait 默认 18）。
impl<F> HtmlTextMeasure for F
where
    F: Fn(&str) -> i64,
{
    fn measure_html(&self, html: &str) -> i64 {
        self(html)
    }
}

/// `HTML_STRINGLEN` 纯核：`flag == 0` 返回全角字数（`2*width/font_size` 向上取整，负数分支照抄），
/// `flag != 0` 直接返回像素宽（`HtmlMethods.kt:102-113`）。输入为 UTF-16 code units。
pub fn html_string_length<M: HtmlTextMeasure>(html: &[u16], flag: i64, measure: &M) -> i64 {
    let num = measure.measure_html_units(html);
    if flag != 0 {
        return num;
    }
    let font_size = measure.font_size().max(1); // 纯核防除零；生产 font_size 恒为正
    let twice = 2 * num;
    let round_up = if twice % font_size != 0 { 1 } else { 0 };
    if num >= 0 {
        twice / font_size + round_up
    } else {
        twice / font_size - round_up
    }
}

/// `HTML_SUBSTRING` 纯核：按显示宽度截断，返回 `(首段 head, 剩余段 tail)`（UTF-16 units）。
///
/// 忠实移植 `HtmlMethods.kt:1262-1340`（标签栈、样式前后缀度量、`<br>` 结束、`<img>/<shape>` 扣宽、
/// head 补闭合标签、tail 带未闭合开标签）。`length` 单位为全角字数（预算 `length*font_size/2` 像素）。
/// 输出可能以孤立代理单元结尾/开头（预算落在代理对中间时与 Kotlin `substring` 一样按 unit 切）。
pub fn html_substring<M: HtmlTextMeasure>(raw: &[u16], length: i64, measure: &M) -> (Vec<u16>, Vec<u16>) {
    let font_size = measure.font_size().max(1);
    let mut budget = length * font_size / 2;
    let unescaped = html_unescape_lenient(raw);
    let units: &[u16] = &unescaped;

    let mut open: Vec<HtmlTag> = Vec::new();
    let mut close: Vec<HtmlTag> = Vec::new();
    let mut num: isize;
    let mut num2: usize = 0;
    let mut br_len: usize = 0;
    let mut flag = false;

    loop {
        num = index_of_u16(units, b'<' as u16, num2);
        if num != num2 as isize {
            // 文本段：当前未闭合样式标签作前后缀度量（Kotlin :1278-1286，栈顶→栈底）。
            let mut prefix = String::new();
            for tag in open.iter().rev() {
                if tag.is_style {
                    prefix.push_str(&tag.tag);
                }
            }
            let mut suffix = String::new();
            for tag in close.iter().rev() {
                if tag.is_style {
                    suffix.push_str(&tag.tag);
                }
            }
            let run_end = if num >= 0 { num as usize } else { units.len() };
            let run = &units[num2..run_end];
            let (taken, left) = get_sub_str(measure, &prefix, &suffix, run, budget);
            budget = left;
            num2 += taken + 1; // 原版多前进一格（:1290），靠组装时 num2-1 补回
            flag = true;
            if num < 0 || taken < run.len() {
                break;
            }
        } else {
            num2 += 1; // 跳过 '<'
        }

        num = index_of_u16(units, b'>' as u16, num2);
        if num <= 0 {
            break;
        }
        let num_us = num as usize;
        if units.get(num2) == Some(&(b'/' as u16)) {
            // 闭合标签：弹栈（空栈静默，Kotlin :1299-1301 removeLastOrNull 空栈 no-op）。
            open.pop();
            close.pop();
            num2 = num_us + 1;
            continue;
        }
        // 标签名 = [num2, num) 内第一个空格前；无空格用 '>' 位置（:1306-1308）。
        let space = index_of_u16(units, b' ' as u16, num2);
        let name_end = if space >= 0 && (space as usize) < num_us {
            space as usize
        } else {
            num_us
        };
        let name_units = &units[num2..name_end];
        if eq_ascii(name_units, b"br") {
            br_len = 1;
            break;
        } else if eq_ascii(name_units, b"img") || eq_ascii(name_units, b"shape") {
            let tag_width = measure.measure_html_units(&units[num2 - 1..=num_us]); // 含 '<' 与 '>'
            budget -= tag_width;
            if !(budget < 0 && flag) {
                num2 = num_us + 1;
                continue;
            }
            break;
        } else {
            let is_style =
                eq_ascii(name_units, b"b") || eq_ascii(name_units, b"i") || eq_ascii(name_units, b"s");
            let open_tag = format!("<{}>", String::from_utf16_lossy(&units[num2..num_us]));
            open.push(HtmlTag { tag: open_tag, is_style });
            close.push(HtmlTag {
                tag: format!("</{}>", String::from_utf16_lossy(name_units)),
                is_style,
            });
            num2 = num_us + 1;
            continue;
        }
    }

    debug_assert!(num2 > 0, "文本扫描与标签跳转至少推进一个 UTF-16 unit");
    // 组装 head：原文前缀（units）+ 弹栈追加闭合标签（:1334-1335）。
    let mut head: Vec<u16> = units[0..num2 - 1].to_vec();
    while let Some(tag) = close.pop() {
        head.extend(tag.tag.encode_utf16());
    }
    // 组装 tail：未闭合开标签（栈底→栈顶）前置 + 原文剩余（:1336-1338）。
    let mut tail: Vec<u16> = Vec::new();
    for tag in &open {
        tail.extend(tag.tag.encode_utf16());
    }
    let tail_start = num2 - 1 + br_len * 4; // `<br>` 4 个 UTF-16 unit
    if tail_start <= units.len() {
        tail.extend_from_slice(&units[tail_start..]);
    }
    (head, tail)
}

/// `HTML_STRINGLINES` 纯核：反复取 tail 计数（`HtmlMethods.kt:131-149`）。
///
/// `length <= 0` 时 `html_substring` 剩余段恒等于原串，原版会死循环；此处 `next == text` 即停，
/// 返回已计行数（Kotlin `:142-144` 登记的有意偏差）。
pub fn html_string_lines<M: HtmlTextMeasure>(raw: &[u16], length: i64, measure: &M) -> i64 {
    if raw.is_empty() {
        return 0;
    }
    let mut text = raw.to_vec();
    let mut lines = 0i64;
    loop {
        let (_, next) = html_substring(&text, length, measure);
        lines += 1;
        if next == text || next.is_empty() {
            break;
        }
        text = next;
    }
    lines
}

/// `HtmlManager.GetSubStr`（`HtmlMethods.kt:1216-1239`）：像素预算内贪心吃 UTF-16 unit，
/// 每个 unit 用 `prefix + 该 unit + suffix` 重新度量（计入未闭合样式标签宽度）。
/// 返回 `(吃掉的 unit 数, 剩余预算)`；一个都放不下时返回 `(0, lmax)`。
fn get_sub_str<M: HtmlTextMeasure>(
    measure: &M,
    prefix: &str,
    suffix: &str,
    run: &[u16],
    lmax0: i64,
) -> (usize, i64) {
    // 复用缓冲：prefix + [待填 unit] + suffix（每轮只改中间那个位置）。
    let mut probe: Vec<u16> = Vec::with_capacity(prefix.len() * 2 + suffix.len() * 2 + 1);
    probe.extend(prefix.encode_utf16());
    let unit_pos = probe.len();
    probe.push(0);
    probe.extend(suffix.encode_utf16());
    let mut consumed: i64 = 0;
    let mut lmax = lmax0;
    let mut i: isize = 0;
    while (i as usize) < run.len() {
        probe[unit_pos] = run[i as usize];
        let w = measure.measure_html_units(&probe);
        if consumed + w > lmax {
            i -= 1;
            break;
        }
        consumed += w;
        i += 1;
    }
    if i == run.len() as isize {
        i -= 1; // 正常吃完回退一格，使返回 i+1 == len（Kotlin :1236）
    }
    lmax -= consumed;
    ((i + 1) as usize, lmax)
}

/// 标签栈元素（Kotlin `HtmlMethods.kt:1343` `HtmlTag`）。
struct HtmlTag {
    tag: String,
    is_style: bool,
}

fn index_of_u16(units: &[u16], needle: u16, from: usize) -> isize {
    units[from..]
        .iter()
        .position(|&u| u == needle)
        .map(|p| (from + p) as isize)
        .unwrap_or(-1)
}

/// 精确 ASCII 比较（标签名 `br`/`img`/`shape`/`b`/`i`/`s` 大小写敏感，对齐 Kotlin `when(name)`）。
fn eq_ascii(units: &[u16], literal: &[u8]) -> bool {
    units.len() == literal.len() && units.iter().zip(literal.iter()).all(|(&u, &b)| u == b as u16)
}

/// HTML 感知默认度量：经 [`crate::html_strict::HtmlStrictParser`] 解析取**第一显示行**宽，
/// 与 Kotlin `HtmlMethods.htmlLength`（`HtmlMethods.kt:1166-1185`）同构——标签不计宽、实体还原、
/// 样式分段/图元/折行由 parser 处理，度量核与 `HtmlStrictParser::length` 同源（全程 UTF-16 units）。
///
/// 无宿主字体时用 `html_strict_defaults::approx_width_units`（全角=字号、半角=字号/2）；
/// 生产宿主可经 [`StrictHtmlMeasure::with_port`] 注入真实 `measureTextRun`。畸形 HTML 令 parser
/// 报错时回退到去标签纯文本近似，不 panic（Kotlin 原版对畸形输入抛 CodeEE，严格校验由调用面负责）。
#[derive(Clone, Copy, Debug)]
pub struct StrictHtmlMeasure {
    font_size: i64,
    drawable_width_px: Option<i64>,
}

impl Default for StrictHtmlMeasure {
    fn default() -> Self {
        Self {
            font_size: crate::html_strict_defaults::DEFAULT_FONT_SIZE_PX,
            drawable_width_px: None,
        }
    }
}

impl StrictHtmlMeasure {
    pub fn new(font_size: i64) -> Self {
        Self { font_size: font_size.max(1), drawable_width_px: None }
    }

    /// 覆盖可绘制宽（折行取首行）；`None` 用 parser 出厂默认。
    pub fn with_drawable_width_px(mut self, px: i64) -> Self {
        self.drawable_width_px = Some(px);
        self
    }

    /// 单次 HTML 度量绑定调用期借用字体端口；不存档、不泄漏 `'static` 闭包。
    pub fn with_port<'a>(&self, port: &'a mut dyn rusera_vm_ports::FontMeasurePort) -> StrictHtmlMeasureWithPort<'a> {
        StrictHtmlMeasureWithPort { strict: *self, port: std::cell::RefCell::new(port) }
    }

    /// UTF-16 units 核心：parser 吃 units、量宽闭包吃 units；字体端口收到的请求以
    /// `TextMeasureRequest::text_units` 为权威，合法代理对与孤立代理均原样无损送达。
    fn measure_units_impl(&self, html: &[u16], port: Option<&mut dyn rusera_vm_ports::FontMeasurePort>) -> i64 {
        let fs = self.font_size;
        let cell = std::cell::RefCell::new(port);
        let styled = move |s: &[u16], style: &crate::html_display::HtmlPrintStyle| -> i64 {
            if let Some(p) = cell.borrow_mut().as_deref_mut() {
                let req = rusera_vm_ports::TextMeasureRequest::from_units(
                    s.to_vec(),
                    style.font_name.clone().unwrap_or_default(),
                    fs,
                    style.style_bits,
                    0,
                );
                if let Some(w) = p.measure_text_run(&req) {
                    return w;
                }
            }
            approx_width_units(s, fs)
        };
        // `HTML_SUBSTRING` 的逐 unit 探测只可能是 `<b>/<i>/<s>` 包装 + 一个 u16。
        // 对该已验证形状直接走同一 styled 量宽闭包，避免每个 unit 新建/扫描完整解析器；
        // 其它任意 HTML（含重复/畸形标签）仍走完整 parser，错误与回退口径不动。
        if let Some((unit, style_bits)) = single_styled_unit_probe(html) {
            let style = crate::html_display::HtmlPrintStyle {
                style_bits,
                ..Default::default()
            };
            let width = styled(&[unit], &style);
            return if width <= 0 { -1 } else { width };
        }
        let mut parser = crate::html_strict::HtmlStrictParser::new(
            html,
            move |s: &[u16]| approx_width_units(s, fs),
            crate::html_entities::html_unescape_lenient,
        )
        .with_font_size(fs)
        .with_collect_rows(false)
        .with_measure_styled(styled);
        if let Some(px) = self.drawable_width_px {
            parser = parser.with_drawable_width_px(px);
        }
        match parser.length() {
            Ok(width) => width as i64,
            Err(_) => plain_text_width_fallback(html, fs),
        }
    }
}

impl HtmlTextMeasure for StrictHtmlMeasure {
    fn measure_html_units(&self, html: &[u16]) -> i64 {
        self.measure_units_impl(html, None)
    }

    fn measure_html(&self, html: &str) -> i64 {
        let units: Vec<u16> = html.encode_utf16().collect();
        self.measure_units_impl(&units, None)
    }

    fn font_size(&self) -> i64 {
        self.font_size
    }
}

fn style_open_bit(s: &[u16]) -> Option<(i32, usize)> {
    if s.len() < 3 || s[0] != b'<' as u16 || s[2] != b'>' as u16 {
        return None;
    }
    let bit = match s[1] {
        x if x == b'b' as u16 => crate::html_display::html_style_bits::BOLD,
        x if x == b'i' as u16 => crate::html_display::html_style_bits::ITALIC,
        x if x == b's' as u16 => crate::html_display::html_style_bits::STRIKE,
        _ => return None,
    };
    Some((bit, 3))
}

fn style_close_bit(s: &[u16]) -> Option<(i32, usize)> {
    if s.len() < 4
        || s[0] != b'<' as u16
        || s[1] != b'/' as u16
        || s[3] != b'>' as u16
    {
        return None;
    }
    let bit = match s[2] {
        x if x == b'b' as u16 => crate::html_display::html_style_bits::BOLD,
        x if x == b'i' as u16 => crate::html_display::html_style_bits::ITALIC,
        x if x == b's' as u16 => crate::html_display::html_style_bits::STRIKE,
        _ => return None,
    };
    Some((bit, 4))
}

/// 识别严格合法的「零至数个不重复 `<b>/<i>/<s>` 开标签 + 单个普通 u16 + 配套闭标签」。
/// 有任何歧义（重复标签、未知标签、多个正文 unit、裸 `<`/换行）返回 `None` 交回完整 parser。
fn single_styled_unit_probe(html: &[u16]) -> Option<(u16, i32)> {
    let mut i = 0usize;
    let mut opened = 0i32;
    while let Some((bit, len)) = style_open_bit(&html[i..]) {
        if opened & bit != 0 {
            return None;
        }
        opened |= bit;
        i += len;
    }
    let unit = *html.get(i)?;
    if unit == b'<' as u16 || unit == b'\n' as u16 {
        return None;
    }
    i += 1;
    let mut closed = 0i32;
    while i < html.len() {
        let (bit, len) = style_close_bit(&html[i..])?;
        if opened & bit == 0 || closed & bit != 0 {
            return None;
        }
        closed |= bit;
        i += len;
    }
    (closed == opened).then_some((unit, opened))
}

/// 调用期借用端口的一次性适配器；生命周期止于本次 HTML_STRINGLEN/SUBSTRING/LINES 调用。
pub struct StrictHtmlMeasureWithPort<'a> {
    strict: StrictHtmlMeasure,
    port: std::cell::RefCell<&'a mut dyn rusera_vm_ports::FontMeasurePort>,
}

impl HtmlTextMeasure for StrictHtmlMeasureWithPort<'_> {
    fn measure_html_units(&self, html: &[u16]) -> i64 {
        let mut p = self.port.borrow_mut();
        self.strict.measure_units_impl(html, Some(&mut **p))
    }

    fn measure_html(&self, html: &str) -> i64 {
        let units: Vec<u16> = html.encode_utf16().collect();
        self.measure_html_units(&units)
    }

    fn font_size(&self) -> i64 {
        self.strict.font_size
    }
}

/// 畸形 HTML 兜底：units 版 lenient 实体还原 + 去标签后按等宽近似量宽（标签不被计成文本）。
fn plain_text_width_fallback(html: &[u16], font_size: i64) -> i64 {
    let unescaped = html_unescape_lenient(html);
    let mut plain: Vec<u16> = Vec::with_capacity(unescaped.len());
    let mut in_tag = false;
    for &u in &unescaped {
        if u == b'<' as u16 {
            in_tag = true;
        } else if u == b'>' as u16 {
            in_tag = false;
        } else if !in_tag {
            plain.push(u);
        }
    }
    approx_width_units(&plain, font_size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debug_text::approx_display_width;

    fn units(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
    fn from_units(v: &[u16]) -> String {
        String::from_utf16(v).expect("valid UTF-16 in legacy assertions")
    }

    /// headless 等宽度量（全角=18、半角=9），与 `HtmlMethods.approxTextWidth` 同口径。
    fn mono() -> impl HtmlTextMeasure {
        |s: &str| approx_display_width(s, crate::html_strict_defaults::DEFAULT_FONT_SIZE_PX)
    }

    /// 兼容旧断言形态：valid UTF-16 输入 → (head, tail) 两个 String。
    fn run<M: HtmlTextMeasure>(raw: &str, length: i64, m: &M) -> (String, String) {
        let (h, t) = html_substring(&units(raw), length, m);
        (from_units(&h), from_units(&t))
    }

    #[test]
    fn empty_input_returns_empty_head_and_original_tail() {
        let m = mono();
        assert_eq!(run("", 10, &m), (String::new(), String::new()));
    }

    #[test]
    fn large_budget_plain_text_keeps_whole_string_in_head() {
        let m = mono();
        // length=100 → 预算 900px，"ABCD" 仅 36px，一次吃完，head=原文、tail 空。
        assert_eq!(run("ABCD", 100, &m), ("ABCD".to_string(), String::new()));
    }

    #[test]
    fn unclosed_style_tag_is_closed_in_head_and_reopened_in_tail() {
        let m = mono();
        // 大预算吃完 "<b>AB"：head 补 "</b>"，tail 带未闭合 "<b>" 供续段续样式。
        assert_eq!(run("<b>AB", 100, &m), ("<b>AB</b>".to_string(), "<b>".to_string()));
    }

    #[test]
    fn br_ends_segment_and_is_skipped_in_tail() {
        let m = mono();
        assert_eq!(run("A<br>B", 100, &m), ("A".to_string(), "B".to_string()));
    }

    #[test]
    fn zero_length_lines_guard_does_not_hang() {
        let m = mono();
        // length=0 预算为 0，剩余段恒等于原串；注册层防死循环返回 1（Kotlin :142-144 有意偏差）。
        assert_eq!(html_string_lines(&units("ABCD"), 0, &m), 1);
    }

    #[test]
    fn utf16_surrogate_pair_indexing_does_not_panic_and_roundtrips() {
        let m = mono();
        // 😀 是 2 个 UTF-16 code unit；按 u16 向量索引，大预算下 head 完整还原。
        let (head, tail) = html_substring(&units("😀AB"), 100, &m);
        assert_eq!(head, units("😀AB"));
        assert_eq!(tail, Vec::<u16>::new());
    }

    #[test]
    fn string_length_converts_pixels_to_full_width_units() {
        let m = mono();
        // "AB" = 18px（2 半角 × 9）；flag=0 → 2*18/18 = 2 全角字数；flag=1 → 像素 18。
        assert_eq!(html_string_length(&units("AB"), 0, &m), 2);
        assert_eq!(html_string_length(&units("AB"), 1, &m), 18);
    }

    #[test]
    fn strict_measure_is_html_aware_and_matches_parser_length() {
        let m = StrictHtmlMeasure::default();
        // 标签不计宽：<b>AB</b> 与纯文本 AB 同宽（default_measure_styled 不区分粗体推进）。
        assert_eq!(m.measure_html("<b>AB</b>"), m.measure_html("AB"));
        assert_eq!(m.measure_html("<b>AB</b>"), approx_display_width("AB", 18));
        assert_eq!(
            m.measure_html_units(&units("<b>AB</b>")),
            approx_width_units(&units("AB"), 18)
        );
        // 裸闭包会把标签字符计入（差异存在，证明 HTML 感知适配器的必要性）。
        let naive = mono();
        assert!(naive.measure_html("<b>AB</b>") > m.measure_html("<b>AB</b>"));
        // font_size 透传与缺省。
        assert_eq!(StrictHtmlMeasure::default().font_size(), 18);
        assert_eq!(StrictHtmlMeasure::new(24).font_size(), 24);
    }

    #[test]
    fn single_unit_fast_probe_matches_full_parser_and_rejects_ambiguous_shapes() {
        let strict = StrictHtmlMeasure::default();
        let probes = [
            "A",
            "<b>A</b>",
            "<i><b>A</b></i>",
            "<s><i><b>X</i></b></s>",
            "<b>&</b>",
        ];
        for probe in probes {
            let raw = units(probe);
            let mut parser = crate::html_strict::HtmlStrictParser::new_default(&raw);
            let parser_width = parser.length().unwrap();
            assert_eq!(strict.measure_html_units(&raw), i64::from(parser_width), "{probe}");
        }
        // 重复开标签不是合法严格 HTML：识歧义后回落原 parser/缺失兜底，不走快速路径。
        assert!(single_styled_unit_probe(&units("<b><b>A</b></b>")).is_none());
        assert_eq!(single_styled_unit_probe(&units("<i><b>A</b></i>")), Some((b'A' as u16, 3)));
        assert_eq!(
            strict.measure_html_units(&units("<b><b>A</b></b>")),
            plain_text_width_fallback(&units("<b><b>A</b></b>"), 18)
        );
    }

    #[test]
    fn strict_measure_drives_html_substring_with_closed_style() {
        let m = StrictHtmlMeasure::default();
        // length=1 → 预算 9px，恰好吃一个半角 A；head 保留开标签并补闭合标签。
        let (head, _tail) = html_substring(&units("<b>AB</b>"), 1, &m);
        let head = from_units(&head);
        assert!(head.contains("<b>"), "head 应保留开标签: {head}");
        assert!(head.contains("</b>"), "head 应补闭合标签: {head}");
        assert!(head.contains('A'), "head 应至少吃掉一个字符: {head}");
    }

    #[test]
    fn nested_tags_close_in_reverse_stack_order_and_reopen_in_tail() {
        let m = mono();
        // 大预算一次吃完 "<b><i>AB"：head 按 close 栈逆序补 </i></b>；tail 按 open 栈底→栈顶 <b><i>。
        assert_eq!(
            run("<b><i>AB", 100, &m),
            ("<b><i>AB</i></b>".to_string(), "<b><i>".to_string())
        );
    }

    #[test]
    fn closing_tag_on_empty_stack_is_silent_and_keeps_original_text() {
        let m = mono();
        // 无匹配开标签的 "</b>"：Kotlin removeLastOrNull 空栈 no-op（:1299-1301），不 panic；
        // 闭合标签原文保留在 head（原版不剔除闭合字面），tail 为空。
        assert_eq!(run("</b>AB", 100, &m), ("</b>AB".to_string(), String::new()));
    }

    struct CountingPort { seen: std::rc::Rc<std::cell::RefCell<Vec<rusera_vm_ports::TextMeasureRequest>>> }
    impl rusera_vm_ports::FontMeasurePort for CountingPort {
        fn measure_text_run(&mut self, req: &rusera_vm_ports::TextMeasureRequest) -> Option<i64> {
            self.seen.borrow_mut().push(req.clone());
            Some(req.text.chars().count() as i64 * 100)
        }
    }

    #[test]
    fn strict_measure_uses_borrowed_font_port_and_falls_back_without_one() {
        let strict = StrictHtmlMeasure::new(24);
        assert_eq!(strict.measure_html("AB"), 24, "24px font: two half-width glyphs = 24px default");
        assert_eq!(strict.measure_html("AB<br>CDEF"), 24, "must measure first display line only");
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut port = CountingPort { seen: seen.clone() };
        let measured = strict.with_port(&mut port);
        assert_eq!(measured.measure_html("<b>AB</b><br>CDEF"), 200);
        let reqs = seen.borrow();
        assert!(!reqs.is_empty());
        assert!(reqs.iter().all(|r| r.font_size_px == 24));
        assert!(reqs.iter().any(|r| r.text == "AB" && r.style_mask != 0), "bold style must reach port: {reqs:?}");
        assert!(reqs.iter().all(|r| !r.text.contains('<') && !r.text.contains("CDEF")));
    }

    #[test]
    fn default_measure_and_parser_never_read_script_image_path() {
        use std::time::{SystemTime, UNIX_EPOCH};

        // 在临时目录放一个真实可解析的 PNG 头；旧默认适配器会打开它并量出 9px。
        let mut png = Vec::new();
        png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        png.extend_from_slice(&[0, 0, 0, 13]);
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&100u32.to_be_bytes());
        png.extend_from_slice(&200u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0]);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time after epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "rusera-fn-no-read-{}-{stamp}.png",
            std::process::id()
        ));
        std::fs::write(&path, &png).expect("write temp png header");

        let html = format!("<img src='{}'>", path.display());
        let raw = units(&html);
        let expected = approx_width_units(&raw, crate::html_strict_defaults::DEFAULT_FONT_SIZE_PX);
        let measured = StrictHtmlMeasure::default().measure_html_units(&raw);
        let parser_width = crate::html_strict::HtmlStrictParser::new_default(&raw)
            .length()
            .expect("缺图按 AltText 成功量宽");
        std::fs::remove_file(&path).expect("cleanup temp png");

        assert_eq!(measured, expected);
        assert_eq!(i64::from(parser_width), expected);
        assert_ne!(measured, 9, "不得按磁盘 PNG 的 100x200 比例缩放");
    }

    // ---- UTF-16 代理回归（L34-P1-4）----

    #[test]
    fn numeric_surrogate_entities_roundtrip_in_substring() {
        let m = mono();
        // 成对数值实体在反转义后是一个合法代理对（2 units），head 逐 unit 原样保留为 😀。
        let (head, tail) = html_substring(&units("&#xD83D;&#xDE00;"), 100, &m);
        assert_eq!(head, vec![0xD83D, 0xDE00]);
        assert_eq!(head, units("😀"));
        assert!(tail.is_empty());
        // 十进制等价。
        let (head10, _) = html_substring(&units("&#55357;&#56832;"), 100, &m);
        assert_eq!(head10, units("😀"));
        // 孤立代理：单个数值实体原样保留为一个代理 unit，不替换 U+FFFD。
        let (lone, tail) = html_substring(&units("A&#xD800;B"), 100, &m);
        assert_eq!(lone, vec![b'A' as u16, 0xD800, b'B' as u16]);
        assert!(tail.is_empty());
        assert!(!lone.contains(&0xFFFD));
        // 直接输入（ErbStr 允许孤立代理）同样保留。
        let raw = vec![0xD800, b'X' as u16, 0xDC00];
        let (head, tail) = html_substring(&raw, 100, &m);
        assert_eq!(head, raw);
        assert!(tail.is_empty());
    }

    #[test]
    fn substring_budget_split_keeps_unit_semantics_without_replacement() {
        // StrictHtmlMeasure（parser 路径）：预算 2*18/2=18px 恰好容一个全角 unit。
        // 官方按 UTF-16 unit 吃：先吃高代理 0xD83D（18px），停下时 head 以孤立高代理结尾，
        // tail 从低代理 0xDE00 开头——与 Kotlin substring(i, i+1) 一致，绝不 U+FFFD。
        let m = StrictHtmlMeasure::default();
        let (head, tail) = html_substring(&units("😀A"), 2, &m);
        assert_eq!(head, vec![0xD83D]);
        assert_eq!(tail, vec![0xDE00, b'A' as u16]);
        // 再给一份预算吃完整个 emoji：每个 unit 都是全角宽 18px。
        let (head2, tail2) = html_substring(&units("😀A"), 4, &m);
        assert_eq!(head2, vec![0xD83D, 0xDE00]);
        assert_eq!(tail2, vec![b'A' as u16]);
    }

    #[test]
    fn strict_measure_handles_surrogate_entities_and_lone_surrogates() {
        let m = StrictHtmlMeasure::default();
        // 数值实体成对代理 → parser 反转义得合法对，approx 按一个补充码点量宽 = 18px。
        assert_eq!(m.measure_html_units(&units("&#xD83D;&#xDE00;")), 18);
        assert_eq!(m.measure_html_units(&units("&#xD83D;&#xDE00;")), m.measure_html("😀"));
        // 孤立代理实体 → 保留为单个 u16；code_point_at 返回 0xD800，全角 18px（非替换字符）。
        assert_eq!(m.measure_html_units(&units("&#xD800;")), 18);
        // 直接输入含孤立代理的 ErbStr units 也不丢：A(9) + 0xD800(18)。
        assert_eq!(m.measure_html_units(&[b'A' as u16, 0xD800]), 27);
        // HTML_STRINGLEN 走同一度量：flag=1 像素 18，flag=0 全角字数 2。
        assert_eq!(html_string_length(&units("&#xD83D;&#xDE00;"), 1, &m), 18);
        assert_eq!(html_string_length(&units("&#xD83D;&#xDE00;"), 0, &m), 2);
        assert_eq!(html_string_length(&units("&#xD800;"), 1, &m), 18);
        assert_eq!(html_string_length(&units("<b>AB</b>"), 1, &m), 18);
    }

    #[test]
    fn with_port_preserves_valid_and_lone_surrogate_units() {
        // 端口以 text_units 为权威：合法代理对与孤立代理都无损进端口。
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut port = CountingPort { seen: seen.clone() };
        let strict = StrictHtmlMeasure::default();
        let m = strict.with_port(&mut port);
        // "😀" 合法标量：兼容投影 text 仍为 "😀"，units 为代理对。
        assert_eq!(m.measure_html_units(&units("😀")), 100);
        assert_eq!(seen.borrow().len(), 1);
        assert_eq!(seen.borrow()[0].text, "😀");
        assert_eq!(seen.borrow()[0].text_units, vec![0xD83D, 0xDE00]);
        // 孤立代理段：同样进端口，text_units 原样保留 0xD800（不能只看 lossy 的 text）。
        let before = seen.borrow().len();
        assert_eq!(m.measure_html_units(&[0xD800]), 100);
        assert_eq!(seen.borrow().len(), before + 1);
        let lone = seen.borrow()[before].clone();
        assert_eq!(lone.text_units, vec![0xD800]);
        assert_eq!(lone.text, "\u{FFFD}");
        assert_eq!(lone.text, String::from_utf16_lossy(&lone.text_units));
        // 多 unit 段（含孤立代理）一次送全，不拆不替换。
        let mixed = [b'A' as u16, 0xD800, 0xDE00, b'B' as u16];
        let _ = m.measure_html_units(&mixed);
        let last = seen.borrow().last().cloned().expect("request");
        assert!(last.text_units.windows(mixed.len()).any(|w| w == mixed), "units={:?}", last.text_units);
        assert_eq!(last.text, String::from_utf16_lossy(&last.text_units));
    }
}
