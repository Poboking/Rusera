//! `HtmlManager.HtmlLength`（HtmlManager.cs:168-182）的**严格**口径解析器（源 `core/fn/HtmlStrict.kt`，1613 行）。
//!
//! 原版没有「宽容扫描」：`HtmlLength` 直接调 `Html2DisplayLine`（:170），由 `html2DisplayLine`
//! （:529-712）与 `tagAnalyze`（:951-1678）把整串解析成 `ConsoleDisplayLine[]`，任何语法问题都在
//! 那里抛 CodeEE；只到最后才取 `array[0].Buttons[].Width`（:176-181）。因此**畸形输入必须抛错，而不是尽量量宽**。
//!
//! 本模块把「校验」「量宽」「产出显示行」合并成一遍 O(n) 扫描（Kotlin 同名类逐方法移植）：
//! - 校验：逐条复刻 tagAnalyze 的开/闭标签状态机（样式位、字体栈、p/nobr、按钮、div）。
//! - 量宽：只累加**第一条显示行**宽度；`img`/`shape` 按图元宽高折算（FN-01），越过
//!   `drawable_width_px` 按 `PrintStringBuffer.ButtonsToDisplayLines` 折行判据收口（FN-03），
//!   `<br>`/裸换行结束第一条显示行；`<div>` 递归子解析，div 内 `<br>` 只结束子行、不结束父行。
//! - 显示行：[`HtmlStrictParser::document`] 按原版 `list2` null 标记语义切行，产出
//!   [`crate::html_display::HtmlPrintDoc`]；[`HtmlStrictParser::length`] 与 document 共用同一遍
//!   扫描，**同一实例只能调其中一个**（`driven` 锁）。
//!
//! 字宽度量与实体还原由调用方以闭包注入（`measure`/`unescape`），不复制第二份实体表；
//! 样式分段量宽 `measure_styled` 与图元尺寸查表 `image_size_of` 为可选注入。
//!
//! ## 接线缺口（需组长接线，不在本 crate 越界）
//! - 生产 `measure` = `HtmlMethods.approxTextWidth` / 宿主 `BuiltinHost.measureTextRun`
//!   （`rusera-vm-exec/src/html.rs` 的 `HtmlMeasure` 接缝目前是 headless 近似）；
//!   `unescape` = `HtmlMethods.htmlUnescape`（命名实体 + 数字实体）；`image_size_of` = 宿主图元表。
//! - `drawable_width_px` 生产值 = `EffectiveConfig.drawableWidth`（PC 基准缺省 1797，
//!   `Config.cs:461-466`；Android 随屏宽变化），由 `HtmlMethods.htmlLength` 调用点传入。
//! - 颜色名表本模块内嵌一份生成副本 [`html_strict_colors`]（builtins 表 `pub(super)` 不可见，
//!   且 builtins/** 禁改）；接线轮应把 140 名表提升到共享 crate 后删副本。
//! - **UTF-16 code unit 语义**：源串、文本缓冲、折行/二分切点全部按 `u16` 单元（对齐
//!   Kotlin/C# `String`）。标签/属性语法是 ASCII 域，属性值投影为 `String` 做数值/颜色
//!   校验；正文文本与显示 run 保留 `Vec<u16>`（实体产出的代理单元、孤立代理不丢失）。

pub mod html_strict_colors;

use std::collections::HashSet;

use crate::html_display::{
    HtmlAlign, HtmlPrintButton, HtmlPrintDoc, HtmlPrintRow, HtmlPrintRun, HtmlPrintStyle, HtmlRunKind,
};
use html_strict_colors::HTML_STRICT_COLOR_NAMES;

/// 解析错误（Kotlin `CodeEE` 文案逐字照抄；接线时映射到 ErbError/CodeEE）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlStrictError {
    pub message: String,
}

impl std::fmt::Display for HtmlStrictError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for HtmlStrictError {}

/// 图元像素尺寸（`image_size_of` 注入返回；IMG-A4 I1）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImagePixelSize {
    pub width_px: i64,
    pub height_px: i64,
}

const STYLE_BOLD: i32 = 1;
const STYLE_ITALIC: i32 = 2;
const STYLE_UNDERLINE: i32 = 4;
const STYLE_STRIKE: i32 = 8;

const ALIGN_LEFT: i32 = 0;
const ALIGN_CENTER: i32 = 1;
const ALIGN_RIGHT: i32 = 2;

/// PC 基准可绘制宽度缺省值（`HtmlStrict.kt:1505`，1800 - max(2,18/6)=1797）。
pub const DEFAULT_DRAWABLE_WIDTH_PX: i64 = 1797;

const ERR_TEXT_AFTER_P: &str = "</p>之后没有文字";
const ERR_TEXT_AFTER_NOBR: &str = "</nobr>后没有文字";
const ERR_COMMENT_NOT_CLOSED: &str = "找不到注释的结束标签\"-->\"";
const ERR_NO_TAG_END: &str = "找不到标签的结束符'>'";
const ERR_TAG_NOT_CLOSED: &str = "存在没有结尾的标签";
const ERR_POS_WITHOUT_NOBR: &str = "设定了<nobr>的行不能使用pos属性";
const ERR_POS_NOT_LEFT: &str = "align不能在非left的行使用pos属性";
const ERR_NESTED_BUTTON: &str = "<button>或者<nonbutton>嵌套了自身";
const ERR_COLOR_REQUIRED: &str = "需要表示颜色的单词或者#RRGGBB值";
const ERR_TRANSPARENT: &str = "不能将透明(Transparent)指定为颜色";
const ERR_INVALID_COLOR_NAME_RAW: &str = "指定的颜色名\"{0}\"无效";

fn msg_tag_error(html: &str) -> String {
    format!("在解析html字符串\"{html}\"的标签时发生错误")
}
fn msg_unexpected_close(name: &str) -> String {
    format!("</{name}>之前没有<{name}>")
}
fn msg_can_not_interpret_close(name: &str) -> String {
    format!("无法解析的结束标签</{name}>")
}
fn msg_attr_on_tag(name: &str) -> String {
    format!("<{name}>标签设置了属性")
}
fn msg_duplicate_tag(name: &str) -> String {
    format!("<{name}>标签重复使用")
}
fn msg_tag_not_begin(name: &str) -> String {
    format!("<{name}>被使用在行首以外的位置")
}
fn msg_tag_has_no_attr(name: &str) -> String {
    format!("<{name}>标签没有设置属性")
}
fn msg_can_not_interpret_p_attr(name: &str) -> String {
    format!("<p>标签的属性名{name}无法解析")
}
fn msg_can_not_interpret_attr(value: &str) -> String {
    format!("无法解析属性值{value}")
}
fn msg_duplicate_attr(tag: &str, name: &str) -> String {
    format!("<{tag}>标签的{name}属性重复指定")
}
fn msg_attr_not_num(tag: &str, name: &str) -> String {
    format!("<{tag}>标签的{name}属性的属性值无法被解析为数值")
}
fn msg_can_not_interpret_attr_name(tag: &str, name: &str) -> String {
    format!("<{tag}>标签的属性名{name}无法解析")
}
fn msg_not_set_attr(tag: &str, name: &str) -> String {
    format!("<{tag}>标签没有设定{name}属性")
}
fn msg_nested_tag(name: &str) -> String {
    format!("<{name}>嵌套了自身")
}
fn msg_clear_button_value(tag: &str, name: &str, value: &str) -> String {
    format!("无法解析<{tag}>标签的{name}属性的值\u{201C}{value}\u{201D}")
}
fn msg_invalid_color_name2(value: &str) -> String {
    format!("所指定的颜色名\"{value}\"无效(用16进制数表示颜色时须在数值前添加#符号)")
}
fn msg_bad_num_value(value: &str) -> String {
    format!("{value}无法被解析为数值")
}
fn msg_out_of_range_color(value: &str) -> String {
    format!("{value}超出了正常颜色值的范围")
}

/// `Utils.MixedNum` 取值子集（`HtmlStrict.kt:1392-1398`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MixedNum {
    num: i32,
    is_px: bool,
}

impl MixedNum {
    /// `Utils.MixedNum.BuilderString`（Utils.cs:87-98）：非 px 值按 `num * fontSize / 100` 归一。
    fn builder_string(self, font_size: i64) -> String {
        if self.is_px {
            format!("{}px", self.num)
        } else {
            format!("{}", (self.num as i64 * font_size) / 100)
        }
    }
}

/// 折行用的组内段（`HtmlStrict.kt:1424-1445`）。
#[derive(Clone, Debug)]
struct HtmlGroupNode {
    /// 文本段 Some（UTF-16 units）；图元段 None（不可拆）。
    text: Option<Vec<u16>>,
    width_px: i64,
    text_length: usize,
    style: Option<HtmlPrintStyle>,
}

impl HtmlGroupNode {
    fn text(s: &[u16], width_px: i64, style: Option<HtmlPrintStyle>) -> Self {
        Self { text: Some(s.to_vec()), width_px, text_length: s.len(), style }
    }
    /// 不可拆且屏上不占文案的图元段（space/rect/有图 img/div 0 宽）。
    fn element(width_px: i64) -> Self {
        Self { text: None, width_px, text_length: 0, style: None }
    }
    /// 不可拆但按整串文案上屏的图元段（缺图 img、错误 shape）。
    fn rendered_as_text(alt_text: &str, width_px: i64) -> Self {
        Self { text: None, width_px, text_length: alt_text.encode_utf16().count(), style: None }
    }
}

/// 可随 `<div>` 整体切换的行级状态（`HtmlStrict.kt:1461-1480` 的父子状态集合）。
#[derive(Clone, Debug)]
struct LineState {
    runs: Vec<HtmlPrintRun>,
    group: Vec<HtmlGroupNode>,
    sub_pixel: f64,
    measuring: bool,
    style_mask: i32,
    font_stack: Vec<HtmlPrintStyle>,
    line_head: bool,
    cur_button: Option<HtmlPrintButton>,
    button_is_tag: bool,
    align: i32,
    flag_p: bool,
    flag_p_closed: bool,
    flag_nobr: bool,
    flag_nobr_closed: bool,
    pos_locked: bool,
    flag_clear_button: bool,
    flag_clear_button_tooltip: bool,
}

impl LineState {
    fn initial() -> Self {
        Self {
            runs: Vec::new(),
            group: Vec::new(),
            sub_pixel: 0.0,
            measuring: true,
            style_mask: 0,
            font_stack: Vec::new(),
            line_head: true,
            cur_button: None,
            button_is_tag: false,
            align: ALIGN_LEFT,
            flag_p: false,
            flag_p_closed: false,
            flag_nobr: false,
            flag_nobr_closed: false,
            pos_locked: false,
            flag_clear_button: false,
            flag_clear_button_tooltip: false,
        }
    }

    /// `<div>` 子状态：行容器重置，但沿用父级 measuring 与 clearbutton 标记。
    fn for_div_child(parent: &Self) -> Self {
        Self {
            measuring: parent.measuring,
            flag_clear_button: parent.flag_clear_button,
            flag_clear_button_tooltip: parent.flag_clear_button_tooltip,
            ..Self::initial()
        }
    }
}

/// `<div>` 打开时的父行状态 + 父行 rows 标记。
struct DivFrame {
    line: LineState,
    row_mark: usize,
}

/// 严格 HTML 解析器（一遍扫描；`length` 与 `document` 二选一）。
pub struct HtmlStrictParser<'a> {
    /// 诊断文案用的 lossy 投影（错误消息里内嵌整段 html 时用；语义路径不吃它）。
    src_text_lossy: String,
    /// UTF-16 code unit 源串（与 Kotlin/C# String 同构；标签语法字符是 ASCII unit）。
    src: Vec<u16>,
    measure: Box<dyn Fn(&[u16]) -> i64 + 'a>,
    unescape: Box<dyn Fn(&[u16]) -> Vec<u16> + 'a>,
    measure_styled: Option<Box<dyn Fn(&[u16], &HtmlPrintStyle) -> i64 + 'a>>,
    image_size_of: Option<Box<dyn Fn(&str) -> Option<ImagePixelSize> + 'a>>,
    font_size: i64,
    focus_color: i32,
    drawable_width_px: i64,
    collect_rows: bool,

    text: Vec<u16>,
    pos: usize,
    width: i64,
    rows: Vec<HtmlPrintRow>,
    line: LineState,
    div_frames: Vec<DivFrame>,
    driven: bool,
    /// 单遍扫描完成后的终态：Some = 首次扫描失败，后续 length/document 重放同一错误。
    failure: Option<HtmlStrictError>,
    has_div: bool,
}

impl<'a> HtmlStrictParser<'a> {
    /// `measure` = 纯文本像素宽；`unescape` = 实体还原（调用方注入，避免复制第二份实体表）。
    /// 源串与两条闭包都按 **UTF-16 code unit**：`measure(&[u16]) -> px`、
    /// `unescape(&[u16]) -> Vec<u16>`（代理单元原样保留）。
    pub fn new(
        src: impl AsRef<[u16]>,
        measure: impl Fn(&[u16]) -> i64 + 'a,
        unescape: impl Fn(&[u16]) -> Vec<u16> + 'a,
    ) -> Self {
        let src: Vec<u16> = src.as_ref().to_vec();
        let src_text_lossy = String::from_utf16_lossy(&src);
        Self {
            src_text_lossy,
            src,
            measure: Box::new(measure),
            unescape: Box::new(unescape),
            measure_styled: None,
            image_size_of: None,
            font_size: 18,
            focus_color: 0xFFFF00,
            drawable_width_px: DEFAULT_DRAWABLE_WIDTH_PX,
            collect_rows: true,
            text: Vec::new(),
            pos: 0,
            width: 0,
            rows: Vec::new(),
            line: LineState::initial(),
            div_frames: Vec::new(),
            driven: false,
            failure: None,
            has_div: false,
        }
    }

    /// 自包含默认构造：量宽/实体还原/样式量宽用 fn crate 内纯函数兜底实现
    /// （[`html_strict_defaults`]）。默认**不读文件系统**、不按 ERB 的 `src` 打开路径，
    /// 图片按未知尺寸走 AltText；生产宿主应改用 [`HtmlStrictParser::new`] 注入真实
    /// 字体度量、`HtmlMethods.htmlUnescape`，并用 [`Self::with_image_size_of`] 接宿主图元表。
    pub fn new_default(src: impl AsRef<[u16]>) -> Self {
        Self::new(
            src,
            crate::html_strict_defaults::default_text_width,
            crate::html_strict_defaults::default_html_unescape,
        )
        .with_measure_styled(crate::html_strict_defaults::default_measure_styled)
    }

    pub fn with_font_size(mut self, font_size: i64) -> Self {
        self.font_size = font_size;
        self
    }
    pub fn with_focus_color(mut self, focus_color: i32) -> Self {
        self.focus_color = focus_color;
        self
    }
    pub fn with_drawable_width_px(mut self, px: i64) -> Self {
        self.drawable_width_px = px;
        self
    }
    /// 量宽路径传 false：不堆 run/row（`HtmlSubString.getSubStr` 逐字符调 length）。
    pub fn with_collect_rows(mut self, collect: bool) -> Self {
        self.collect_rows = collect;
        self
    }
    pub fn with_measure_styled(mut self, f: impl Fn(&[u16], &HtmlPrintStyle) -> i64 + 'a) -> Self {
        self.measure_styled = Some(Box::new(f));
        self
    }
    pub fn with_image_size_of(mut self, f: impl Fn(&str) -> Option<ImagePixelSize> + 'a) -> Self {
        self.image_size_of = Some(Box::new(f));
        self
    }

    /// `HtmlManager.HtmlLength`（:168-182）：第一条显示行像素宽。
    pub fn length(&mut self) -> Result<i32, HtmlStrictError> {
        self.drive()?;
        Ok(self.width as i32)
    }

    /// `HtmlManager.Html2DisplayLine`（:517-527）：整串解析成显示行。
    pub fn document(&mut self) -> Result<HtmlPrintDoc, HtmlStrictError> {
        if !self.collect_rows {
            return Err(HtmlStrictError {
                message: "HtmlStrictParser.collectRows = false 时没有行可交；量宽请用 length()".to_string(),
            });
        }
        self.drive()?;
        let mut all: Vec<HtmlPrintRow> = self.rows.clone();
        if !self.line.runs.is_empty() {
            all.push(HtmlPrintRow {
                runs: std::mem::take(&mut self.line.runs),
                align: self.align_of(self.line.align),
                no_break: self.line.flag_nobr,
            });
        }
        let final_align = self.align_of(self.line.align);
        for row in &mut all {
            row.align = final_align;
            row.no_break = self.line.flag_nobr;
        }
        Ok(HtmlPrintDoc { rows: all })
    }

    // ---- 单遍扫描本体（html2DisplayLine while 循环，:545-666） ----

    fn drive(&mut self) -> Result<(), HtmlStrictError> {
        if self.driven {
            return match &self.failure {
                Some(error) => Err(error.clone()),
                None => Ok(()),
            };
        }
        self.driven = true;
        match self.scan() {
            Ok(()) => {
                self.failure = None;
                Ok(())
            }
            Err(error) => {
                self.failure = Some(error.clone());
                Err(error)
            }
        }
    }

    fn scan(&mut self) -> Result<(), HtmlStrictError> {
        let has_comment = self.find_ascii(0, b"<!--").is_some();
        let has_return = self.src.contains(&(b'\n' as u16));
        let len = self.src.len();
        while self.pos < len {
            let mut cut = self.find_char(self.pos, b'<' as u16);
            if has_return {
                if let Some(nl) = self.find_char(self.pos, b'\n' as u16) {
                    if cut.is_none() || nl < cut.unwrap() {
                        cut = Some(nl);
                    }
                }
            }
            let Some(cut) = cut else {
                // :556-568 尾文本先入段，再按 FlagPClosed / FlagNobrClosed 抛。
                let rest: Vec<u16> = self.src[self.pos..].to_vec();
                self.add_text(&rest);
                if self.line.flag_p_closed {
                    return Err(HtmlStrictError { message: ERR_TEXT_AFTER_P.to_string() });
                }
                if !self.line.flag_nobr_closed {
                    break;
                }
                return Err(HtmlStrictError { message: ERR_TEXT_AFTER_NOBR.to_string() });
            };
            if cut > self.pos {
                let chunk: Vec<u16> = self.src[self.pos..cut].to_vec();
                self.add_text(&chunk);
                self.line.line_head = false;
                self.pos = cut;
            }
            if has_comment && self.starts_with_ascii(self.pos, b"<!--") {
                let end = self.find_ascii(self.pos + 4, b"-->");
                let Some(end) = end else {
                    return Err(HtmlStrictError { message: ERR_COMMENT_NOT_CLOSED.to_string() });
                };
                self.pos = end + 3;
                continue;
            }
            if self.src[self.pos] == b'\n' as u16 {
                self.new_line();
                self.pos += 1;
                continue;
            }
            // :595-605 消费 '<'，analyzeTag 返回 '>' 下标。
            self.pos += 1;
            let gt = self.analyze_tag(self.pos)?;
            if gt >= len || self.src[gt] != b'>' as u16 {
                return Err(HtmlStrictError { message: ERR_NO_TAG_END.to_string() });
            }
            self.pos = gt + 1;
        }
        self.flush();
        self.commit_group();
        self.finish()?;
        Ok(())
    }

    fn find_char(&self, from: usize, target: u16) -> Option<usize> {
        self.src[from..].iter().position(|&c| c == target).map(|p| from + p)
    }

    fn find_ascii(&self, from: usize, needle: &[u8]) -> Option<usize> {
        if needle.is_empty() || from + needle.len() > self.src.len() {
            return None;
        }
        self.src[from..]
            .windows(needle.len())
            .position(|window| {
                window
                    .iter()
                    .zip(needle.iter())
                    .all(|(&u, &b)| u == u16::from(b))
            })
            .map(|offset| from + offset)
    }

    fn starts_with_ascii(&self, pos: usize, needle: &[u8]) -> bool {
        self.src.get(pos..pos + needle.len()).is_some_and(|slice| {
            slice
                .iter()
                .zip(needle.iter())
                .all(|(&u, &b)| u == u16::from(b))
        })
    }

    // ---- 量宽 + 显示行 ----

    fn add_text(&mut self, chunk: &[u16]) {
        if chunk.is_empty() {
            return;
        }
        let t = (self.unescape)(chunk);
        if self.line.measuring {
            self.text.extend_from_slice(&t);
        }
        if self.collect_rows {
            let style = self.current_style();
            if let Some(last) = self.line.runs.last_mut() {
                if last.kind == HtmlRunKind::Text
                    && last.style == style
                    && last.button == self.line.cur_button
                {
                    last.text.extend_from_slice(&t);
                    return;
                }
            }
            self.line.runs.push(HtmlPrintRun {
                kind: HtmlRunKind::Text,
                text: t,
                style,
                button: self.line.cur_button.clone(),
                ..Default::default()
            });
        }
    }

    /// 属性值反转义：属性语法域投影为 `String`（数值/颜色/字体名校验用）；合法代理对
    /// 经 `from_utf16_lossy` 无损通过，仅属性里出现孤立代理时显示为 U+FFFD。
    fn unescape_attr(&self, raw_value: &str) -> String {
        let units: Vec<u16> = raw_value.encode_utf16().collect();
        String::from_utf16_lossy(&(self.unescape)(&units))
    }

    fn flush(&mut self) {
        if self.text.is_empty() {
            return;
        }
        let t = std::mem::take(&mut self.text);
        if !self.line.measuring {
            return;
        }
        let style = self.current_style();
        let w = self.measure_with_style(&t, &style);
        self.line.group.push(HtmlGroupNode::text(&t, w, Some(style)));
    }

    fn measure_with_style(&self, s: &[u16], style: &HtmlPrintStyle) -> i64 {
        match &self.measure_styled {
            Some(f) => f(s, style),
            None => (self.measure)(s),
        }
    }

    /// 生成式 ASCII 文本（AltText/重建标签）→ units 后量宽。
    fn measure_ascii_with_style(&self, s: &str, style: &HtmlPrintStyle) -> i64 {
        let units: Vec<u16> = s.encode_utf16().collect();
        self.measure_with_style(&units, style)
    }

    fn commit_group(&mut self) {
        if !self.div_frames.is_empty() {
            self.line.group.clear(); // div 子行的组不进父行宽
            return;
        }
        if !self.line.measuring {
            self.line.group.clear();
            return;
        }
        if self.line.group.is_empty() {
            return;
        }
        let mut group_px: i64 = self.line.group.iter().map(|n| n.width_px).sum();
        if group_px <= 0 {
            group_px = -1; // 零宽组在 HTML_STRINGLEN 记 -1px（官方口径，ADR-005）
        }
        if !self.fold_active() {
            self.width += group_px;
            self.line.group.clear();
            return;
        }
        if self.width + group_px <= self.drawable_width_px {
            self.width += group_px;
            self.line.group.clear();
            return;
        }
        let fit = self.fitting_portion_px();
        if fit > 0 {
            self.width += fit;
        } else if self.width == 0 {
            self.width += group_px;
        }
        self.line.group.clear();
        self.line.measuring = false;
    }

    fn close_button_group(&mut self) {
        self.flush();
        self.commit_group();
    }

    fn fold_active(&self) -> bool {
        self.drawable_width_px > 0 && !self.line.flag_nobr
    }

    fn fitting_portion_px(&mut self) -> i64 {
        let mut x = self.width;
        let mut fit_px = 0i64;
        let mut fit_chars = 0usize;
        let mut i = 0usize;
        while i < self.line.group.len() {
            let n = &self.line.group[i];
            if x + n.width_px > self.drawable_width_px {
                break;
            }
            fit_px += n.width_px;
            fit_chars += n.text_length;
            x += n.width_px;
            i += 1;
        }
        if i < self.line.group.len() {
            let node = &self.line.group[i];
            if let Some(s) = node.text.clone() {
                let style = node.style.clone();
                let inner = self.bisect_fit_chars(&s, self.drawable_width_px - x, style.as_ref());
                if inner > 0 {
                    // Kotlin `substring` 切点：按 UTF-16 code unit。
                    let prefix = &s[..inner];
                    let w = match &style {
                        Some(st) => self.measure_with_style(&prefix, st),
                        None => (self.measure)(&prefix),
                    };
                    fit_px += w;
                    fit_chars += inner;
                }
            }
        }
        if fit_chars == 0 {
            0
        } else {
            fit_px
        }
    }

    fn bisect_fit_chars(&self, s: &[u16], budget: i64, style: Option<&HtmlPrintStyle>) -> usize {
        if s.is_empty() || budget <= 0 {
            return 0;
        }
        let total = s.len();
        let mut lo = 0usize;
        let mut hi = total;
        loop {
            let mut mid = (lo + hi) / 2;
            if mid == lo {
                mid += 1;
            }
            if mid == hi {
                break;
            }
            let prefix = &s[..mid];
            let w = match style {
                Some(st) => self.measure_with_style(&prefix, st),
                None => (self.measure)(&prefix),
            };
            if w <= budget {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    }

    fn current_style(&self) -> HtmlPrintStyle {
        let top = self.line.font_stack.last();
        HtmlPrintStyle {
            fore: top.and_then(|t| t.fore),
            button_color: top.and_then(|t| t.button_color),
            font_name: top.and_then(|t| t.font_name.clone()),
            style_bits: self.line.style_mask,
        }
    }

    fn new_line(&mut self) {
        self.flush();
        self.commit_group();
        self.end_row();
        self.line.measuring = false;
    }

    fn end_row(&mut self) {
        if !self.collect_rows {
            return;
        }
        self.rows.push(HtmlPrintRow {
            runs: std::mem::take(&mut self.line.runs),
            align: self.align_of(self.line.align),
            no_break: self.line.flag_nobr,
        });
    }

    fn align_of(&self, v: i32) -> HtmlAlign {
        match v {
            ALIGN_CENTER => HtmlAlign::Center,
            ALIGN_RIGHT => HtmlAlign::Right,
            _ => HtmlAlign::Left,
        }
    }

    fn finish(&self) -> Result<(), HtmlStrictError> {
        if self.has_div {
            return Err(HtmlStrictError { message: ERR_TAG_NOT_CLOSED.to_string() });
        }
        if self.line.cur_button.is_some() || self.line.style_mask != 0 || !self.line.font_stack.is_empty() {
            return Err(HtmlStrictError { message: ERR_TAG_NOT_CLOSED.to_string() });
        }
        if self.line.pos_locked {
            if !self.line.flag_nobr {
                return Err(HtmlStrictError { message: ERR_POS_WITHOUT_NOBR.to_string() });
            }
            if self.line.align != ALIGN_LEFT {
                return Err(HtmlStrictError { message: ERR_POS_NOT_LEFT.to_string() });
            }
        }
        Ok(())
    }

    // ---- 标签切分 ----

    fn analyze_tag(&mut self, from: usize) -> Result<usize, HtmlStrictError> {
        let len = self.src.len();
        if from >= len {
            return Ok(len);
        }
        if self.src[from] == b'/' as u16 {
            let gt = self.find_char(from + 1, b'>' as u16);
            let Some(gt) = gt else { return Ok(len) };
            let raw = String::from_utf16_lossy(&self.src[from + 1..gt]);
            self.close_tag(raw.trim())?;
            return Ok(gt);
        }
        if self.find_char(from, b'>' as u16).is_none() {
            return Ok(len);
        }
        let mut i = from;
        let name_start = i;
        while i < len && is_name_char(self.src[i]) {
            i += 1;
        }
        let raw_name = String::from_utf16_lossy(&self.src[name_start..i]);
        i = self.skip_ws(i);
        let mut attrs: Option<Vec<(String, String)>> = None;
        if i < len && self.src[i] != b'>' as u16 {
            if is_attrless_name(&raw_name) {
                return Err(HtmlStrictError { message: msg_attr_on_tag(&raw_name) });
            }
            let parsed = self.read_attrs(i)?.ok_or_else(|| HtmlStrictError {
                message: msg_tag_error(&self.src_text_lossy),
            })?;
            attrs = Some(parsed.0);
            i = parsed.1;
        }
        if raw_name.is_empty() {
            return Err(HtmlStrictError { message: msg_tag_error(&self.src_text_lossy) });
        }
        self.open_tag(&raw_name, attrs)?;
        Ok(i)
    }

    fn skip_ws(&self, from: usize) -> usize {
        let mut i = from;
        while i < self.src.len() && is_space(self.src[i]) {
            i += 1;
        }
        i
    }

    fn read_attrs(&self, from: usize) -> Result<Option<(Vec<(String, String)>, usize)>, HtmlStrictError> {
        let mut out = Vec::new();
        let mut i = from;
        let len = self.src.len();
        while i < len && self.src[i] != b'>' as u16 {
            i = self.skip_ws(i);
            if i >= len {
                return Ok(None);
            }
            if self.src[i] == b'>' as u16 {
                break;
            }
            let name_start = i;
            while i < len
                && !is_space(self.src[i])
                && self.src[i] != b'=' as u16
                && self.src[i] != b'>' as u16
            {
                i += 1;
            }
            if i == name_start {
                return Ok(None);
            }
            let name = String::from_utf16_lossy(&self.src[name_start..i]);
            i = self.skip_ws(i);
            if i >= len || self.src[i] != b'=' as u16 {
                return Ok(None);
            }
            i += 1;
            i = self.skip_ws(i);
            if i >= len {
                return Ok(None);
            }
            let quote = self.src[i];
            if quote != b'\'' as u16 && quote != b'"' as u16 {
                return Ok(None);
            }
            i += 1;
            let value_start = i;
            while i < len && self.src[i] != quote {
                i += 1;
            }
            if i >= len {
                return Ok(None);
            }
            let value = String::from_utf16_lossy(&self.src[value_start..i]);
            out.push((name, value));
            i += 1;
        }
        if i >= len {
            return Ok(None);
        }
        Ok(Some((out, i)))
    }

    // ---- 开标签 ----

    fn open_tag(&mut self, raw: &str, attrs: Option<Vec<(String, String)>>) -> Result<(), HtmlStrictError> {
        let lower = raw.to_ascii_lowercase();
        match lower.as_str() {
            "b" => self.style_open(raw, STYLE_BOLD, attrs),
            "i" => self.style_open(raw, STYLE_ITALIC, attrs),
            "u" => self.style_open(raw, STYLE_UNDERLINE, attrs),
            "s" => self.style_open(raw, STYLE_STRIKE, attrs),
            "br" => {
                if attrs.is_some() {
                    return Err(HtmlStrictError { message: msg_attr_on_tag(raw) });
                }
                self.new_line();
                Ok(())
            }
            "nobr" => {
                if attrs.is_some() {
                    return Err(HtmlStrictError { message: msg_attr_on_tag(raw) });
                }
                if !self.line.line_head {
                    return Err(HtmlStrictError { message: msg_tag_not_begin("nobr") });
                }
                if self.line.flag_nobr {
                    return Err(HtmlStrictError { message: msg_duplicate_tag("nobr") });
                }
                self.line.flag_nobr = true;
                Ok(())
            }
            "p" => self.open_p(raw, attrs),
            "font" => self.open_font(raw, attrs),
            "img" => self.open_img(raw, attrs),
            "div" => self.open_div(raw, attrs),
            "shape" => self.open_shape(raw, attrs),
            "button" => self.open_button_tag(raw, attrs, true),
            "nonbutton" => self.open_button_tag(raw, attrs, false),
            "clearbutton" => self.open_clear_button(raw, attrs),
            _ => Err(HtmlStrictError { message: msg_tag_error(&self.src_text_lossy) }),
        }
    }

    fn style_open(&mut self, raw: &str, bit: i32, attrs: Option<Vec<(String, String)>>) -> Result<(), HtmlStrictError> {
        if attrs.is_some() {
            return Err(HtmlStrictError { message: msg_attr_on_tag(raw) });
        }
        if self.line.style_mask & bit != 0 {
            return Err(HtmlStrictError { message: msg_duplicate_tag(raw) });
        }
        self.flush();
        self.line.style_mask |= bit;
        Ok(())
    }

    fn open_p(&mut self, raw: &str, attrs: Option<Vec<(String, String)>>) -> Result<(), HtmlStrictError> {
        let attrs = attrs.ok_or_else(|| HtmlStrictError { message: msg_tag_has_no_attr(raw) })?;
        if !self.line.line_head {
            return Err(HtmlStrictError { message: msg_tag_not_begin("p") });
        }
        if self.line.flag_nobr {
            return Err(HtmlStrictError { message: msg_duplicate_tag("p") });
        }
        if attrs.len() != 1 {
            return Err(HtmlStrictError { message: msg_tag_error(&self.src_text_lossy) });
        }
        let (key, value) = &attrs[0];
        if !key.eq_ignore_ascii_case("align") {
            return Err(HtmlStrictError { message: msg_can_not_interpret_p_attr(key) });
        }
        let v = self.unescape_attr(value);
        match v.to_lowercase().as_str() {
            "left" => self.line.align = ALIGN_LEFT,
            "center" => self.line.align = ALIGN_CENTER,
            "right" => self.line.align = ALIGN_RIGHT,
            _ => return Err(HtmlStrictError { message: msg_can_not_interpret_attr(&v) }),
        }
        self.line.flag_p = true;
        Ok(())
    }

    fn open_font(&mut self, raw: &str, attrs: Option<Vec<(String, String)>>) -> Result<(), HtmlStrictError> {
        let attrs = attrs.ok_or_else(|| HtmlStrictError { message: msg_tag_has_no_attr(raw) })?;
        let mut fore: Option<i32> = None;
        let mut bcolor: Option<i32> = None;
        let mut face: Option<String> = None;
        let mut seen = HashSet::new();
        for (k, raw_value) in &attrs {
            let key = k.to_lowercase();
            if !seen.insert(key.clone()) {
                return Err(HtmlStrictError { message: msg_duplicate_attr(raw, k) });
            }
            let value = self.unescape_attr(raw_value);
            match key.as_str() {
                "color" => fore = Some(self.color_to_int(&value)?),
                "bcolor" => bcolor = Some(self.color_to_int(&value)?),
                "face" => face = Some(value),
                _ => return Err(HtmlStrictError { message: msg_can_not_interpret_attr_name(raw, k) }),
            }
        }
        let parent = self.line.font_stack.last().cloned();
        let face_value = face.or_else(|| parent.as_ref().and_then(|p| p.font_name.clone()));
        let bcolor_value = bcolor.or_else(|| parent.as_ref().and_then(|p| p.button_color));
        self.flush();
        self.line.font_stack.push(HtmlPrintStyle {
            fore: fore.or_else(|| parent.as_ref().and_then(|p| p.fore)),
            button_color: bcolor_value.filter(|c| *c != self.focus_color),
            font_name: face_value.filter(|f| !f.is_empty()),
            style_bits: self.line.style_mask,
        });
        Ok(())
    }

    fn open_img(&mut self, raw: &str, attrs: Option<Vec<(String, String)>>) -> Result<(), HtmlStrictError> {
        let attrs = attrs.ok_or_else(|| HtmlStrictError { message: msg_tag_has_no_attr(raw) })?;
        let mut src: Option<String> = None;
        let mut srcb: Option<String> = None;
        let mut srcm: Option<String> = None;
        let mut height: Option<MixedNum> = None;
        let mut width: Option<MixedNum> = None;
        let mut ypos: Option<MixedNum> = None;
        let mut seen = HashSet::new();
        for (k, raw_value) in &attrs {
            let key = k.to_lowercase();
            if !seen.insert(key.clone()) {
                return Err(HtmlStrictError { message: msg_duplicate_attr(raw, k) });
            }
            let value = self.unescape_attr(raw_value);
            match key.as_str() {
                "src" => src = Some(value),
                "srcb" => srcb = Some(value),
                "srcm" => srcm = Some(value),
                "height" => height = Some(self.parse_mixed_num(raw, k, &value)?),
                "width" => width = Some(self.parse_mixed_num(raw, k, &value)?),
                "ypos" => ypos = Some(self.parse_mixed_num(raw, k, &value)?),
                _ => return Err(HtmlStrictError { message: msg_can_not_interpret_attr_name(raw, k) }),
            }
        }
        let src = src.ok_or_else(|| HtmlStrictError { message: msg_not_set_attr(raw, "src") })?;
        self.flush();
        let mut sb = format!("<img src='{src}'");
        if let Some(s) = &srcb {
            sb.push_str(&format!(" srcb='{s}'"));
        }
        if let Some(s) = &srcm {
            if !s.is_empty() {
                sb.push_str(&format!(" srcm='{s}'"));
            }
        }
        Self::add_tag_mixed_num_arg(&mut sb, "height", height, self.font_size);
        Self::add_tag_mixed_num_arg(&mut sb, "width", width, self.font_size);
        Self::add_tag_mixed_num_arg(&mut sb, "ypos", ypos, self.font_size);
        sb.push('>');
        if self.line.measuring {
            let node = self.img_group_node(&src, &sb, height, width);
            self.line.group.push(node);
        }
        if self.collect_rows {
            self.line.runs.push(HtmlPrintRun {
                kind: HtmlRunKind::Image,
                text: sb.encode_utf16().collect(),
                style: self.current_style(),
                button: self.line.cur_button.clone(),
                ..Default::default()
            });
        }
        Ok(())
    }

    fn open_div(&mut self, raw: &str, attrs: Option<Vec<(String, String)>>) -> Result<(), HtmlStrictError> {
        if self.has_div {
            return Err(HtmlStrictError { message: msg_nested_tag("div") });
        }
        let mut has_width = false;
        let mut has_height = false;
        let mut seen = HashSet::new();
        if let Some(attrs) = &attrs {
            for (k, raw_value) in attrs {
                let key = k.to_lowercase();
                if !seen.insert(key.clone()) {
                    return Err(HtmlStrictError { message: msg_duplicate_attr(raw, k) });
                }
                let value = self.unescape_attr(raw_value);
                match key.as_str() {
                    "width" => {
                        if has_width {
                            return Err(HtmlStrictError { message: msg_duplicate_attr(raw, "width") });
                        }
                        self.check_mixed_num(raw, &key, &value)?;
                        has_width = true;
                    }
                    "height" => {
                        if has_height {
                            return Err(HtmlStrictError { message: msg_duplicate_attr(raw, "height") });
                        }
                        self.check_mixed_num(raw, &key, &value)?;
                        has_height = true;
                    }
                    "xpos" | "ypos" => self.check_mixed_num(raw, &key, &value)?,
                    "depth" => {
                        if value.trim().parse::<i32>().is_err() {
                            return Err(HtmlStrictError { message: msg_attr_not_num(raw, k) });
                        }
                    }
                    "color" => self.check_color(&value)?,
                    "bcolor" => self.check_color_list(&value)?,
                    "size" => {
                        if has_width {
                            return Err(HtmlStrictError { message: msg_duplicate_attr(raw, "width") });
                        }
                        if has_height {
                            return Err(HtmlStrictError { message: msg_duplicate_attr(raw, "height") });
                        }
                        let parts: Vec<&str> = value.split(',').collect();
                        if parts.len() != 2 {
                            return Err(HtmlStrictError { message: msg_clear_button_value(raw, k, raw_value) });
                        }
                        self.check_mixed_num(raw, "width", parts[0].trim())?;
                        self.check_mixed_num(raw, "height", parts[1].trim())?;
                        has_width = true;
                        has_height = true;
                    }
                    "rect" => {
                        if has_width {
                            return Err(HtmlStrictError { message: msg_duplicate_attr(raw, "width") });
                        }
                        if has_height {
                            return Err(HtmlStrictError { message: msg_duplicate_attr(raw, "height") });
                        }
                        let parts: Vec<&str> = value.split(',').collect();
                        if parts.len() != 4 {
                            return Err(HtmlStrictError { message: msg_clear_button_value(raw, k, raw_value) });
                        }
                        self.check_mixed_num(raw, "xpos", parts[0].trim())?;
                        self.check_mixed_num(raw, "ypos", parts[1].trim())?;
                        self.check_mixed_num(raw, "width", parts[2].trim())?;
                        self.check_mixed_num(raw, "height", parts[3].trim())?;
                        has_width = true;
                        has_height = true;
                    }
                    "display" => {
                        if !value.eq_ignore_ascii_case("absolute") && !value.eq_ignore_ascii_case("relative") {
                            return Err(HtmlStrictError { message: msg_can_not_interpret_attr(&value) });
                        }
                    }
                    "border" | "radius" | "margin" | "padding" => self.check_box_model(raw, k, &value)?,
                    _ => return Err(HtmlStrictError { message: msg_can_not_interpret_attr_name(raw, k) }),
                }
            }
        }
        if !has_width {
            return Err(HtmlStrictError { message: msg_not_set_attr(raw, "width") });
        }
        if !has_height {
            return Err(HtmlStrictError { message: msg_not_set_attr(raw, "height") });
        }
        self.has_div = true;
        self.flush();
        let child = LineState::for_div_child(&self.line);
        let parent = std::mem::replace(&mut self.line, child);
        self.div_frames.push(DivFrame { line: parent, row_mark: self.rows.len() });
        Ok(())
    }

    fn open_shape(&mut self, raw: &str, attrs: Option<Vec<(String, String)>>) -> Result<(), HtmlStrictError> {
        let attrs = attrs.ok_or_else(|| HtmlStrictError { message: msg_tag_has_no_attr(raw) })?;
        let mut params: Option<Vec<MixedNum>> = None;
        let mut type_: Option<String> = None;
        let mut color: Option<i32> = None;
        let mut bcolor: Option<i32> = None;
        let mut seen = HashSet::new();
        for (k, raw_value) in &attrs {
            let key = k.to_lowercase();
            if !seen.insert(key.clone()) {
                return Err(HtmlStrictError { message: msg_duplicate_attr(raw, k) });
            }
            let value = self.unescape_attr(raw_value);
            match key.as_str() {
                "type" => type_ = Some(value),
                "param" => {
                    let mut ps = Vec::new();
                    for part in value.split(',') {
                        ps.push(self.parse_mixed_num(raw, k, part.trim())?);
                    }
                    params = Some(ps);
                }
                "color" => color = Some(self.color_to_int(&value)?),
                "bcolor" => bcolor = Some(self.color_to_int(&value)?),
                _ => return Err(HtmlStrictError { message: msg_can_not_interpret_attr_name(raw, k) }),
            }
        }
        let params = params.ok_or_else(|| HtmlStrictError { message: msg_not_set_attr(raw, "param") })?;
        let type_ = type_.ok_or_else(|| HtmlStrictError { message: msg_not_set_attr(raw, "type") })?;
        self.flush();
        let type_lower = type_.to_lowercase();
        let mut sb = format!("<shape type='{type_lower}' param='");
        for (i, p) in params.iter().enumerate() {
            sb.push_str(&p.num.to_string());
            if p.is_px {
                sb.push_str("px");
            }
            if i < params.len() - 1 {
                sb.push_str(", ");
            }
        }
        sb.push('\'');
        if let Some(c) = color {
            sb.push_str(&format!(" color='{}'", Self::color_string(c)));
        }
        if let Some(c) = bcolor {
            if c != self.focus_color {
                sb.push_str(&format!(" bcolor='{}'", Self::color_string(c)));
            }
        }
        sb.push('>');
        if self.line.measuring {
            let node = self.shape_group_node(&type_lower, &params, &sb);
            self.line.group.push(node);
        }
        if self.collect_rows {
            self.line.runs.push(HtmlPrintRun {
                kind: HtmlRunKind::Shape,
                text: sb.encode_utf16().collect(),
                style: self.current_style(),
                button: self.line.cur_button.clone(),
                ..Default::default()
            });
        }
        Ok(())
    }

    fn img_group_node(
        &mut self,
        src: &str,
        alt_text: &str,
        raw_height: Option<MixedNum>,
        raw_width: Option<MixedNum>,
    ) -> HtmlGroupNode {
        let size = self.image_size_of.as_ref().and_then(|f| f(src));
        if self.image_size_of.is_some() && (size.is_none() || size.unwrap().height_px <= 0) {
            let w = self.measure_ascii_with_style(alt_text, &self.current_style());
            return HtmlGroupNode::rendered_as_text(alt_text, w);
        }
        let Some(raw_width) = raw_width else {
            if size.is_none() {
                let w = self.measure_ascii_with_style(alt_text, &self.current_style());
                return HtmlGroupNode::rendered_as_text(alt_text, w);
            }
            let size = size.unwrap();
            let num: i64 = match raw_height {
                None | Some(MixedNum { num: 0, .. }) => self.font_size,
                Some(h) if h.is_px => h.num as i64,
                Some(h) => self.font_size * h.num as i64 / 100,
            };
            let w = size.width_px * num / size.height_px;
            self.line.sub_pixel = size.width_px as f64 * num as f64 / size.height_px as f64 - w as f64;
            return HtmlGroupNode::element(w.abs());
        };
        if raw_width.num == 0 {
            if size.is_none() {
                let w = self.measure_ascii_with_style(alt_text, &self.current_style());
                return HtmlGroupNode::rendered_as_text(alt_text, w);
            }
            let size = size.unwrap();
            let num: i64 = match raw_height {
                None | Some(MixedNum { num: 0, .. }) => self.font_size,
                Some(h) if h.is_px => h.num as i64,
                Some(h) => self.font_size * h.num as i64 / 100,
            };
            let w = size.width_px * num / size.height_px;
            self.line.sub_pixel = size.width_px as f64 * num as f64 / size.height_px as f64 - w as f64;
            return HtmlGroupNode::element(w.abs());
        }
        let w: i64 = if raw_width.is_px {
            self.line.sub_pixel = 0.0;
            raw_width.num as i64
        } else {
            let numerator = self.font_size * raw_width.num as i64;
            let truncated = numerator / 100;
            self.line.sub_pixel = numerator as f64 / 100.0 - truncated as f64;
            truncated
        };
        HtmlGroupNode::element(w.abs())
    }

    fn shape_group_node(&mut self, type_: &str, params: &[MixedNum], alt_text: &str) -> HtmlGroupNode {
        let width_f: Option<f64> = match type_ {
            "space" => {
                if params.len() == 1 {
                    Some(self.to_pixel_f(params[0]))
                } else {
                    None
                }
            }
            "rect" => match params.len() {
                1 => {
                    if params[0].num > 0 {
                        Some(self.to_pixel_f(params[0]))
                    } else {
                        None
                    }
                }
                4 => {
                    let x = self.to_pixel_f(params[0]);
                    let w = self.to_pixel_f(params[2]);
                    let h = self.to_pixel_f(params[3]);
                    if x >= 0.0 && w > 0.0 && h > 0.0 {
                        Some(x + w)
                    } else {
                        None
                    }
                }
                _ => None,
            },
            _ => None,
        };
        let Some(width_f) = width_f else {
            let w = self.measure_ascii_with_style(alt_text, &self.current_style());
            return HtmlGroupNode::rendered_as_text(alt_text, w);
        };
        let total = self.line.sub_pixel + width_f;
        let w = total.trunc() as i64; // C# (int) 向零截断
        self.line.sub_pixel = total - w as f64;
        HtmlGroupNode::element(w)
    }

    fn to_pixel_f(&self, num: MixedNum) -> f64 {
        if num.is_px {
            num.num as f64
        } else {
            num.num as f64 * self.font_size as f64 / 100.0
        }
    }

    fn open_button_tag(
        &mut self,
        raw: &str,
        attrs: Option<Vec<(String, String)>>,
        is_button_tag: bool,
    ) -> Result<(), HtmlStrictError> {
        if self.line.cur_button.is_some() {
            return Err(HtmlStrictError { message: ERR_NESTED_BUTTON.to_string() });
        }
        let mut value: Option<String> = None;
        let mut title: Option<String> = None;
        let mut pos: Option<i32> = None;
        let mut seen = HashSet::new();
        if let Some(attrs) = &attrs {
            for (k, raw_value) in attrs {
                let key = k.to_lowercase();
                if !seen.insert(key.clone()) {
                    return Err(HtmlStrictError { message: msg_duplicate_attr(raw, k) });
                }
                let attr_value = self.unescape_attr(raw_value);
                match key.as_str() {
                    "value" => {
                        if !is_button_tag {
                            return Err(HtmlStrictError { message: msg_not_set_attr(raw, "value") });
                        }
                        value = Some(attr_value);
                    }
                    "title" => title = Some(attr_value),
                    "pos" => {
                        let p = attr_value.trim().parse::<i32>().map_err(|_| HtmlStrictError {
                            message: msg_attr_not_num(raw, k),
                        })?;
                        pos = Some(p);
                        self.line.pos_locked = true;
                    }
                    _ => return Err(HtmlStrictError { message: msg_can_not_interpret_attr_name(raw, k) }),
                }
            }
        }
        let as_button = !self.line.flag_clear_button && value.is_some();
        let title_out = if self.line.flag_clear_button && self.line.flag_clear_button_tooltip {
            None
        } else {
            title
        };
        let parsed = parse_net_long(value.as_deref());
        self.line.cur_button = Some(HtmlPrintButton {
            is_button: as_button,
            value,
            value_is_int: as_button && parsed.is_some(),
            value_int: parsed.unwrap_or(0),
            title: title_out,
            pos,
        });
        self.line.button_is_tag = is_button_tag;
        self.flush();
        self.commit_group();
        Ok(())
    }

    fn open_clear_button(&mut self, raw: &str, attrs: Option<Vec<(String, String)>>) -> Result<(), HtmlStrictError> {
        if self.line.flag_clear_button {
            return Err(HtmlStrictError { message: msg_nested_tag("clearbutton") });
        }
        if let Some(attrs) = &attrs {
            for (k, raw_value) in attrs {
                if k.to_lowercase() != "notooltip" {
                    return Err(HtmlStrictError { message: msg_can_not_interpret_attr_name(raw, k) });
                }
                let value = self.unescape_attr(raw_value).to_lowercase();
                if value == "true" {
                    self.line.flag_clear_button_tooltip = true;
                } else if value != "false" {
                    return Err(HtmlStrictError { message: msg_clear_button_value(raw, k, raw_value) });
                }
            }
        }
        self.line.flag_clear_button = true;
        Ok(())
    }

    // ---- 闭标签 ----

    fn close_tag(&mut self, raw: &str) -> Result<(), HtmlStrictError> {
        let name = raw.to_lowercase();
        let style_bit = match name.as_str() {
            "b" => STYLE_BOLD,
            "i" => STYLE_ITALIC,
            "u" => STYLE_UNDERLINE,
            "s" => STYLE_STRIKE,
            _ => 0,
        };
        if style_bit != 0 {
            if self.line.style_mask & style_bit == 0 {
                return Err(HtmlStrictError { message: msg_unexpected_close(raw) });
            }
            self.flush();
            self.line.style_mask ^= style_bit;
            return Ok(());
        }
        match name.as_str() {
            "p" => {
                if !self.line.flag_p || self.line.flag_p_closed {
                    return Err(HtmlStrictError { message: msg_unexpected_close("p") });
                }
                self.line.flag_p_closed = true;
                Ok(())
            }
            "nobr" => {
                if !self.line.flag_nobr || self.line.flag_nobr_closed {
                    return Err(HtmlStrictError { message: msg_unexpected_close("nobr") });
                }
                self.line.flag_nobr_closed = true;
                Ok(())
            }
            "font" => {
                if self.line.font_stack.is_empty() {
                    return Err(HtmlStrictError { message: msg_unexpected_close("font") });
                }
                self.flush();
                self.line.font_stack.pop();
                Ok(())
            }
            "button" => {
                if self.line.cur_button.is_none() || !self.line.button_is_tag {
                    return Err(HtmlStrictError { message: msg_unexpected_close("button") });
                }
                self.line.cur_button = None;
                self.close_button_group();
                Ok(())
            }
            "nonbutton" => {
                if self.line.cur_button.is_none() || self.line.button_is_tag {
                    return Err(HtmlStrictError { message: msg_unexpected_close("nonbutton") });
                }
                self.line.cur_button = None;
                self.close_button_group();
                Ok(())
            }
            "clearbutton" => {
                if !self.line.flag_clear_button {
                    return Err(HtmlStrictError { message: msg_unexpected_close("clearbutton") });
                }
                self.line.flag_clear_button = false;
                self.line.flag_clear_button_tooltip = false;
                Ok(())
            }
            "div" => self.close_div(),
            _ => Err(HtmlStrictError { message: msg_can_not_interpret_close(raw) }),
        }
    }

    fn close_div(&mut self) -> Result<(), HtmlStrictError> {
        let Some(frame) = self.div_frames.pop() else {
            return Err(HtmlStrictError { message: msg_unexpected_close("div") });
        };
        self.flush();
        self.line.group.clear();
        if self.line.cur_button.is_some() || self.line.style_mask != 0 || !self.line.font_stack.is_empty() {
            return Err(HtmlStrictError { message: ERR_TAG_NOT_CLOSED.to_string() });
        }
        if self.line.pos_locked {
            if !self.line.flag_nobr {
                return Err(HtmlStrictError { message: ERR_POS_WITHOUT_NOBR.to_string() });
            }
            if self.line.align != ALIGN_LEFT {
                return Err(HtmlStrictError { message: ERR_POS_NOT_LEFT.to_string() });
            }
        }
        let mut child_rows: Vec<HtmlPrintRow> = Vec::new();
        if self.collect_rows {
            if !self.line.runs.is_empty() {
                self.rows.push(HtmlPrintRow {
                    runs: std::mem::take(&mut self.line.runs),
                    align: self.align_of(self.line.align),
                    no_break: self.line.flag_nobr,
                });
            }
            child_rows = self.rows[frame.row_mark..].to_vec();
            while self.rows.len() > frame.row_mark {
                self.rows.pop();
            }
        }
        // 子行状态整体丢弃，父行状态一次换回（不再逐字段抄 17 个 saved_*）。
        self.line = frame.line;
        self.has_div = false;
        if self.line.measuring {
            self.line.group.push(HtmlGroupNode::element(0));
        }
        if self.collect_rows {
            self.line.runs.push(HtmlPrintRun {
                kind: HtmlRunKind::Div,
                text: Vec::new(),
                style: self.current_style(),
                button: self.line.cur_button.clone(),
                div_rows: child_rows,
            });
        }
        Ok(())
    }

    // ---- 属性值 ----

    fn check_mixed_num(&self, raw_tag: &str, attr_name: &str, value: &str) -> Result<(), HtmlStrictError> {
        self.parse_mixed_num(raw_tag, attr_name, value)?;
        Ok(())
    }

    fn parse_mixed_num(&self, raw_tag: &str, attr_name: &str, value: &str) -> Result<MixedNum, HtmlStrictError> {
        if let Some(num_str) = value.strip_suffix("px").or_else(|| value.strip_suffix("PX")) {
            let num = num_str.trim().parse::<i32>().map_err(|_| HtmlStrictError {
                message: msg_attr_not_num(raw_tag, attr_name),
            })?;
            return Ok(MixedNum { num, is_px: true });
        }
        let num = value.trim().parse::<i32>().map_err(|_| HtmlStrictError {
            message: msg_attr_not_num(raw_tag, attr_name),
        })?;
        Ok(MixedNum { num, is_px: false })
    }

    fn add_tag_mixed_num_arg(sb: &mut String, name: &str, num: Option<MixedNum>, font_size: i64) {
        let Some(num) = num else { return };
        if num.num == 0 {
            return;
        }
        sb.push_str(&format!(" {name}='{}'", num.builder_string(font_size)));
    }

    fn color_string(rgb: i32) -> String {
        let hex = format!("{:06X}", rgb & 0xFFFFFF);
        format!("#{hex}")
    }

    fn check_box_model(&self, raw_tag: &str, key: &str, value: &str) -> Result<(), HtmlStrictError> {
        let parts: Vec<&str> = value.split(',').collect();
        if parts.is_empty() || parts.len() > 4 {
            return Err(HtmlStrictError { message: msg_can_not_interpret_attr(value) });
        }
        for part in parts {
            self.check_mixed_num(raw_tag, key, part.trim())?;
        }
        Ok(())
    }

    fn check_color(&self, value: &str) -> Result<(), HtmlStrictError> {
        self.color_to_int(value)?;
        Ok(())
    }

    fn color_to_int(&self, value: &str) -> Result<i32, HtmlStrictError> {
        if value.is_empty() {
            return Err(HtmlStrictError { message: ERR_COLOR_REQUIRED.to_string() });
        }
        if let Some(rest) = value.strip_prefix('#') {
            let digits = strip_html_color_hex_prefix(rest);
            if digits.chars().count() <= 6 {
                let num = net_parse_int32(digits, 16)
                    .ok_or_else(|| HtmlStrictError { message: msg_bad_num_value(digits) })?;
                if num < 0 || num > 0xFFFFFF {
                    return Err(HtmlStrictError { message: msg_out_of_range_color(digits) });
                }
                return Ok(num);
            }
            let wide = net_parse_int64_hex(digits)
                .ok_or_else(|| HtmlStrictError { message: msg_bad_num_value(digits) })?;
            if wide < 0 || wide > 0xFFFFFFFF {
                return Err(HtmlStrictError { message: msg_out_of_range_color(digits) });
            }
            return Ok((wide as i32) & 0xFFFFFF);
        }
        if let Some((_, rgb)) = HTML_STRICT_COLOR_NAMES
            .iter()
            .find(|(name, _)| value.eq_ignore_ascii_case(name))
        {
            return Ok(*rgb as i32);
        }
        if value.eq_ignore_ascii_case("transparent") {
            return Err(HtmlStrictError { message: ERR_TRANSPARENT.to_string() });
        }
        if net_parse_int32(value, 16).is_some() {
            return Err(HtmlStrictError { message: msg_invalid_color_name2(value) });
        }
        Err(HtmlStrictError { message: ERR_INVALID_COLOR_NAME_RAW.to_string() })
    }

    fn check_color_list(&self, value: &str) -> Result<(), HtmlStrictError> {
        let parts: Vec<&str> = value.split(',').collect();
        if parts.is_empty() || parts.len() > 4 {
            return Err(HtmlStrictError { message: msg_can_not_interpret_attr(value) });
        }
        for part in parts {
            self.check_color(part.trim())?;
        }
        Ok(())
    }
}

fn parse_net_long(s: Option<&str>) -> Option<i64> {
    s?.trim().parse::<i64>().ok()
}

fn is_name_char(c: u16) -> bool {
    !is_space(c) && c != b'>' as u16 && c != b'=' as u16 && c != b'/' as u16
        && c != b'\'' as u16 && c != b'"' as u16 && c != b'<' as u16
}

fn is_space(c: u16) -> bool {
    c == b' ' as u16 || c == b'\t' as u16 || c == b'\r' as u16 || c == b'\n' as u16
}

fn is_attrless_name(raw: &str) -> bool {
    ["b", "i", "u", "s", "br", "nobr"]
        .iter()
        .any(|name| raw.eq_ignore_ascii_case(name))
}

fn has_hex_prefix(s: &str) -> bool {
    let mut chars = s.chars();
    matches!((chars.next(), chars.next()), (Some('0'), Some('x' | 'X')))
}

fn strip_html_color_hex_prefix(s: &str) -> &str {
    if has_hex_prefix(s) {
        &s[2..]
    } else {
        s
    }
}

fn ascii_digit(c: char, radix: u32) -> i32 {
    let d = match c {
        '0'..='9' => c as i32 - '0' as i32,
        'a'..='f' if radix == 16 => c as i32 - 'a' as i32 + 10,
        'A'..='F' if radix == 16 => c as i32 - 'A' as i32 + 10,
        _ => return -1,
    };
    if (d as u32) < radix {
        d
    } else {
        -1
    }
}

/// `Convert.ToInt32(s, 16)` 移植子集（`HtmlMethods.kt:1549-1576`）：ASCII 十六进制、
/// 可选 `+`、认一层 `0x`；`-` base16 拒绝；uint32 回绕。
fn net_parse_int32(s: &str, radix: u32) -> Option<i32> {
    if s.is_empty() || (radix != 10 && radix != 16) {
        return None;
    }
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut negative = false;
    if chars[0] == '+' || chars[0] == '-' {
        if radix == 16 {
            if chars[0] == '-' {
                return None;
            }
        } else {
            negative = chars[0] == '-';
        }
        i = 1;
    }
    if radix == 16 && i + 1 < chars.len() && chars[i] == '0' && (chars[i + 1] == 'x' || chars[i + 1] == 'X') {
        i += 2;
    }
    if i >= chars.len() {
        return None;
    }
    let mut mag = 0u64;
    while i < chars.len() {
        let d = ascii_digit(chars[i], radix);
        if d < 0 {
            return None;
        }
        mag = mag * radix as u64 + d as u64;
        if mag > 0xFFFFFFFF {
            return None;
        }
        i += 1;
    }
    if radix == 16 {
        return Some(mag as i32);
    }
    let signed = if negative { -(mag as i64) } else { mag as i64 };
    if signed < i32::MIN as i64 || signed > i32::MAX as i64 {
        return None;
    }
    Some(signed as i32)
}

/// `Convert.ToInt64(s, 16)` 移植子集（`HtmlMethods.kt:1514-1536`）：u64 溢出失败。
fn net_parse_int64_hex(s: &str) -> Option<i64> {
    let chars: Vec<char> = s.chars().collect();
    let mut i = if chars.first() == Some(&'+') { 1 } else { 0 };
    if has_hex_prefix(&s[i..]) {
        i += 2;
    }
    let mut mag = 0u64;
    let mut failed = i >= chars.len();
    while !failed && i < chars.len() {
        let d = ascii_digit(chars[i], 16);
        if d < 0 {
            failed = true;
        } else {
            let du = d as u64;
            if mag > (u64::MAX - du) / 16 {
                failed = true;
            } else {
                mag = mag * 16 + du;
                i += 1;
            }
        }
    }
    if failed {
        None
    } else {
        Some(mag as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    /// 测试度量：ASCII 半角 9px/unit（对齐 FontSize=18 的半角步进），非 ASCII unit 18px。
    fn test_measure(s: &[u16]) -> i64 {
        s.iter().map(|&u| if u < 0x80 { 9 } else { 18 }).sum()
    }
    fn identity_unescape(s: &[u16]) -> Vec<u16> {
        s.to_vec()
    }

    #[test]
    fn failed_parse_is_terminal_for_length_and_document() {
        let mut parser = HtmlStrictParser::new(units("<b>partial"), test_measure, identity_unescape);
        let first = parser.length().unwrap_err();
        assert_eq!(parser.length().unwrap_err(), first, "length must replay the original error");
        assert_eq!(parser.document().unwrap_err(), first, "document after failed length uses same terminal error");
        let mut doc_parser = HtmlStrictParser::new(units("<b>partial"), test_measure, identity_unescape);
        assert_eq!(doc_parser.document().unwrap_err(), first);
        assert_eq!(doc_parser.length().unwrap_err(), first);
        assert_eq!(doc_parser.document().unwrap_err(), first);
    }

    #[test]
    fn length_strict_parses_and_measures_first_line() {
        let mut p = HtmlStrictParser::new(units("<b>AB</b>CD"), test_measure, identity_unescape);
        assert_eq!(p.length().unwrap(), 36); // 4 个 ASCII 字符 × 9
        // 未闭合标签必须报错（严格口径，不宽容量宽）。
        let mut bad = HtmlStrictParser::new(units("<b>AB"), test_measure, identity_unescape);
        assert!(bad.length().is_err());
    }

    #[test]
    fn document_splits_br_rows_and_aligns_p() {
        let mut p = HtmlStrictParser::new(units("AB<br>CD"), test_measure, identity_unescape);
        let doc = p.document().unwrap();
        assert_eq!(doc.rows.len(), 2);
        assert_eq!(doc.rows[0].visible_text(), "AB");
        assert_eq!(doc.rows[1].visible_text(), "CD");

        let mut p2 = HtmlStrictParser::new(units("<p align='center'>X</p>"), test_measure, identity_unescape);
        let doc2 = p2.document().unwrap();
        assert_eq!(doc2.rows.len(), 1);
        assert_eq!(doc2.rows[0].align, HtmlAlign::Center);
    }

    #[test]
    fn button_value_int_and_color_validation() {
        let mut p = HtmlStrictParser::new(units("<button value='12'>GO</button>"), test_measure, identity_unescape);
        let doc = p.document().unwrap();
        let btn = doc.rows[0].runs.iter().find_map(|r| r.button.clone()).unwrap();
        assert!(btn.is_button);
        assert_eq!(btn.value_int, 12);
        assert!(btn.value_is_int);

        // 透明色名严格拒绝；#0x 前缀十六进制合法（语料 DLC 用例）。
        let mut bad = HtmlStrictParser::new(units("<font color='transparent'>x</font>"), test_measure, identity_unescape);
        assert!(bad.document().is_err());
        let mut ok = HtmlStrictParser::new(units("<font color='#0x90EE90'>x</font>"), test_measure, identity_unescape);
        assert!(ok.document().is_ok());
        // 裸十六进制（无 #）按官方怪癖拒绝（InvalidColorName2）。
        let mut bare = HtmlStrictParser::new(units("<font color='90EE90'>x</font>"), test_measure, identity_unescape);
        assert!(bare.document().is_err());
    }

    #[test]
    fn numeric_surrogate_entities_preserve_units_in_length_and_document() {
        use crate::html_entities::html_unescape_lenient;
        // 长度量宽：数值实体成对代理→两个 unit（各 18px）；孤立代理也保留为 1 个 unit 不替换。
        let mut p = HtmlStrictParser::new(
            units("<b>&#xD83D;&#xDE00;&#xD800;</b>"),
            test_measure,
            html_unescape_lenient,
        );
        assert_eq!(p.length().unwrap(), 54);
        let mut d = HtmlStrictParser::new(
            units("<b>&#xD83D;&#xDE00;&#xD800;</b>"),
            test_measure,
            html_unescape_lenient,
        );
        let doc = d.document().unwrap();
        assert_eq!(doc.rows[0].visible_text_units(), vec![0xD83D, 0xDE00, 0xD800]);
    }

    #[test]
    fn wrapping_bisects_utf16_units_not_scalar_chars() {
        // 😀 = D83D DE00 两个 unit，A 一个；test_measure 每非 ASCII unit 18px、ASCII 9px。
        // 可绘制宽 20：只能放高代理 unit（18px），不能按 scalar 把 emoji 当整字符。
        let mut p = HtmlStrictParser::new(units("😀A"), test_measure, identity_unescape)
            .with_drawable_width_px(20);
        assert_eq!(p.length().unwrap(), 18);
        // 宽 40：可放两个 unit（36px），仍放不下 A（总 45px）。
        let mut p2 = HtmlStrictParser::new(units("😀A"), test_measure, identity_unescape)
            .with_drawable_width_px(40);
        assert_eq!(p2.length().unwrap(), 36);
    }

    #[test]
    fn div_roundtrip_restores_line_state_and_merges_adjacent_text_runs() {
        let mut p = HtmlStrictParser::new(
            units("<font color='#112233'><b>P<div width='10' height='10'>C</div>Q</b></font>"),
            test_measure,
            identity_unescape,
        );
        let doc = p.document().unwrap();
        assert_eq!(doc.rows.len(), 1);
        assert_eq!(doc.rows[0].visible_text(), "PCQ");
        let runs = &doc.rows[0].runs;
        assert_eq!(runs.len(), 3);
        assert_eq!(runs[0].style.fore, Some(0x112233));
        assert_eq!(runs[0].style.style_bits, STYLE_BOLD);
        assert_eq!(runs[1].kind, HtmlRunKind::Div);
        assert_eq!(runs[1].div_rows[0].visible_text(), "C");
        assert_eq!(runs[2].text, units("Q"));
        assert_eq!(runs[2].style.fore, Some(0x112233));
        assert_eq!(runs[2].style.style_bits, STYLE_BOLD);

        // 忽略注释与相邻同风格文本合并为一个 Text run。
        let mut merged = HtmlStrictParser::new(
            units("A<!--comment-->B<b>C</b>"),
            test_measure,
            identity_unescape,
        );
        let doc = merged.document().unwrap();
        let runs = &doc.rows[0].runs;
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].text, units("AB"));
        assert_eq!(runs[0].style.style_bits, 0);
        assert_eq!(runs[1].text, units("C"));
        assert_eq!(runs[1].style.style_bits, STYLE_BOLD);
    }
}
