//! HTML_PRINT 一行的宿主侧投影：可见文本 / 按钮命中 / 图片线索 / 对齐。
//!
//! core 侧（Kotlin `LineBufferConsoleSink.printHtml`）只把 HTML 原文存成 `Kind.HTML` 段，
//! 标签解析、样式、按钮命中归渲染层（`HtmlRunFlatten`）。Rust 桌面链目前缺这层接线，
//! 导致标题屏把 `<p>/<font>/<button>/<div>/<img>` 原样打上屏。本模块是桌面链的最小落点：
//! 对一条已经按 `<br>`/裸换行切好的原始 HTML 行，抽出：
//!
//! - [`HtmlLineProjection::visible`]：剥标签、还原实体后的可见文本（标签字符不上屏）；
//! - [`HtmlLineProjection::buttons`]：`<button value>` 命中表（值 / 标签 / 列区间 / 组号 / 字色）；
//! - [`HtmlLineProjection::images`]：本行内联 `<img>` 结构化记录（资源名 + 原始尺寸/偏移与单位标记；像素帧解析、纵横比回落、字号/行高换算归渲染层，这里只登记线索）；
//! - [`HtmlLineProjection::align`]：`<p align>` 行对齐。
//!
//! 宽容口径：认不出的标签丢掉标记、保留其间文本，不抛错（对齐 Kotlin `HtmlRunFlatten` 文档，
//! 而非 `HtmlStrictParser` 的严格错误路）。严格解析结果（带逐段样式/字体栈）由
//! `rusera-vm-fn::HtmlStrictParser` 承担，本模块不复刻第二份状态机。
//!
//! 语义锚：Kotlin `LineBufferConsoleSink.kt:2846-2904`（printHtml）、`HtmlRunFlatten.kt`
//! （宽容展平）；C# `EmueraConsole.PrintHtml`（EmueraConsole.cs:3203-3227）、
//! `HtmlManager.Html2DisplayLine`（HtmlManager.cs:517）/ `Html2ButtonList`（:522）。

use super::console_model::{ConsoleImageRef, HtmlOption, LineAlign};
use super::console_text::{
    extract_html_options, find_ci, find_tag_end, html_attribute, html_display_text,
    html_unescape_entities, ClearButtonScan,
};

/// 一条 HTML 显示行的投影。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HtmlLineProjection {
    /// 剥标签 + 实体还原后的可见文本（上屏正文；不含任何 `<...>` 标记）。
    pub visible: String,
    /// 本行 `<button>` 命中表（clearbutton 区间内的按钮已由抽取器剔除）。
    pub buttons: Vec<HtmlOption>,
    /// 本行内联 `<img>` 记录（顺序 = 出现顺序；图像线索，不进正文段）。
    pub images: Vec<ConsoleImageRef>,
    /// 本行 `<p align>` 对齐（缺省 = 左）。
    pub align: LineAlign,
}

/// 解析 `300px` / `-10` / 裸数字：返回 `(数值, 是否 px)`；认不出返回 `None`。
/// 单位口径对齐 Kotlin `mixedNum`（`HtmlRunFlatten.kt:1710-1720`）：带 `px`（忽略大小写）
/// 即像素态，否则为百分比态。
fn parse_mixed_num(raw: &str) -> Option<(i32, bool)> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    let has_px_suffix = bytes.len() >= 2 && bytes[bytes.len() - 2..].eq_ignore_ascii_case(b"px");
    let is_px = has_px_suffix;
    let no_unit = if has_px_suffix {
        trimmed[..trimmed.len() - 2].trim()
    } else {
        trimmed
    };
    no_unit.parse::<i32>().ok().map(|n| (n, is_px))
}

/// 解析一条 `<p align='...'>` 开标签属性段为对齐值。
fn align_of_attrs(attrs: &str) -> LineAlign {
    match html_attribute(attrs, "align").as_deref() {
        Some(a) => match a.to_ascii_lowercase().as_str() {
            "center" => LineAlign::Center,
            "right" => LineAlign::Right,
            _ => LineAlign::Left,
        },
        None => LineAlign::Left,
    }
}

/// 扫出一行内全部 `<img …>` 结构化记录（src/width/height/ypos/xpos/srcb/srcm）。
///
/// 标签名边界：`<image` 不算 `<img`。属性缺失的几何字段落 0（缺省口径由渲染层解析）。
fn collect_image_refs(raw: &str) -> Vec<ConsoleImageRef> {
    let mut images = Vec::new();
    let bytes = raw.as_bytes();
    let mut pos = 0usize;
    while pos < raw.len() {
        let Some(open) = find_ci(raw, "<img", pos) else {
            break;
        };
        let after = open + "<img".len();
        let boundary = bytes.get(after).copied().map(|c| {
            c.is_ascii_whitespace() || c == b'>' || c == b'/'
        });
        if boundary != Some(true) {
            pos = after;
            continue;
        }
        let Some(end) = find_tag_end(raw, after) else {
            break;
        };
        let attrs = &raw[after..end];
        let src = html_attribute(attrs, "src").map(|s| html_unescape_entities(&s));
        if let Some(src) = src.filter(|s| !s.is_empty()) {
            let opt_attr = |name: &str| -> Option<String> {
                html_attribute(attrs, name).and_then(|v| {
                    let v = html_unescape_entities(&v);
                    (!v.is_empty()).then_some(v)
                })
            };
            let num = |name: &str| -> (i32, bool) {
                html_attribute(attrs, name)
                    .and_then(|v| parse_mixed_num(&v))
                    .unwrap_or((0, false))
            };
            let (w, w_is_px) = num("width");
            let (h, h_is_px) = num("height");
            let (y, y_is_px) = num("ypos");
            // 缺图回落文本：重建 `<img …>` 标签（C# `ConsoleImagePart.AltText`，:46-58）。
            let alt = format!("<img{}>", attrs.trim_end());
            images.push(ConsoleImageRef {
                src,
                src_b: opt_attr("srcb"),
                src_m: opt_attr("srcm"),
                x: num("xpos").0,
                y,
                w,
                h,
                z: 0,
                h_is_px,
                w_is_px,
                y_is_px,
                alt,
            });
        }
        pos = end + 1;
    }
    images
}

/// 扫出本行首个 `<p align=...>` 的对齐。
fn align_of_line(raw: &str) -> LineAlign {
    let bytes = raw.as_bytes();
    let mut pos = 0usize;
    while pos < raw.len() {
        let Some(open) = raw[pos..].find("<p").map(|p| pos + p) else {
            break;
        };
        let after = open + "<p".len();
        let boundary = bytes.get(after).copied().map(|c| c.is_ascii_whitespace() || c == b'>' || c == b'/');
        if boundary != Some(true) {
            pos = after;
            continue;
        }
        let Some(end) = find_tag_end(raw, after) else {
            break;
        };
        // 边界已保证标签名就是 `p`（`<pre>` 在前一步被边界剔除）。
        return align_of_attrs(&raw[after..end]);
    }
    LineAlign::Left
}

/// 投影一条原始 HTML 行。
///
/// `clear` / `sources` / `next_group` 是跨 `<br>` 串级状态（clearbutton 区间、按钮源编号），
/// 由调用方在整次 HTML_PRINT 的逐行循环里持有；语义对齐 Kotlin `extractHtmlOptions` 入参。
pub fn project_html_line(
    raw: &str,
    clear: &mut ClearButtonScan,
    sources: &mut Vec<(String, i32)>,
    next_group: &mut i32,
) -> HtmlLineProjection {
    let visible = html_display_text(raw);
    let buttons = extract_html_options(raw, clear, sources, next_group);
    let images = collect_image_refs(raw);
    let align = align_of_line(raw);
    HtmlLineProjection { visible, buttons, images, align }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::console_model::ButtonValue;

    fn project(raw: &str) -> HtmlLineProjection {
        let mut clear = ClearButtonScan::default();
        let mut sources = Vec::new();
        let mut next_group = 0i32;
        project_html_line(raw, &mut clear, &mut sources, &mut next_group)
    }

    #[test]
    fn visible_text_strips_tags_and_unescapes() {
        let p = project("<p align='CENTER'><font color='#C0C0C0'><b>4.981 - 版</b></font>");
        assert_eq!(p.visible, "4.981 - 版");
        assert!(!p.visible.contains('<'));
        let p2 = project("A &amp; B &lt; C &nbsp; D");
        // 统一到 rusera-vm-fn units 核心的权威口径：nbsp→ASCII 空格（Kotlin HtmlManager :1425-1432）。
        assert_eq!(p2.visible, "A & B < C   D");
    }

    #[test]
    fn button_value_and_label_extracted() {
        let p = project("<shape type='space' param='841px'><button value='0'>[0] 开始游戏</button>");
        assert_eq!(p.visible, "[0] 开始游戏");
        assert_eq!(p.buttons.len(), 1);
        let b = &p.buttons[0];
        assert_eq!(b.value, ButtonValue::Int(0));
        assert_eq!(b.label, "[0] 开始游戏");
        assert!(b.start_col < b.end_col);
    }

    #[test]
    fn string_button_value_kept_as_string() {
        let p = project("<button value='menu'>继续</button>");
        assert_eq!(p.buttons.len(), 1);
        assert_eq!(p.buttons[0].value, ButtonValue::Str("menu".to_string()));
    }

    #[test]
    fn img_resource_registered_but_not_visible() {
        let p = project("<p align='center'><img src='TW_title' height='3500'></p>");
        assert_eq!(p.images.len(), 1);
        assert_eq!(p.images[0].src, "TW_title");
        assert_eq!(p.images[0].h, 3500);
        assert_eq!(p.visible, "");
        assert_eq!(p.align, LineAlign::Center);
    }

    #[test]
    fn img_record_parses_geometry_and_keeps_surrounding_text() {
        let p = project("<img src='X' height=40 ypos=-10>x");
        // ① 文本里不残留 `<img`/`src=` 字面量。
        assert!(!p.visible.contains("<img"));
        assert!(!p.visible.contains("src="));
        // ② 图像记录被产出一条，字段正确。
        assert_eq!(p.images.len(), 1);
        let img = &p.images[0];
        assert_eq!(img.src, "X");
        assert_eq!(img.y, -10);
        assert_eq!(img.h, 40);
        assert_eq!(img.w, 0);
        assert_eq!(img.x, 0);
        // 裸数字 = 百分比态（非 px）。
        assert!(!img.h_is_px);
        assert!(!img.y_is_px);
        assert!(!img.w_is_px);
        // ③ 同段其他文字仍正常。
        assert_eq!(p.visible, "x");
    }

    #[test]
    fn img_parses_srcb_srcm_and_width_px() {
        let p = project("<img src='main' srcb='off' srcm='map' width='120px' height='60px' ypos='4px'>");
        assert_eq!(p.images.len(), 1);
        let img = &p.images[0];
        assert_eq!(img.src, "main");
        assert_eq!(img.src_b.as_deref(), Some("off"));
        assert_eq!(img.src_m.as_deref(), Some("map"));
        assert_eq!(img.w, 120);
        assert_eq!(img.h, 60);
        assert_eq!(img.y, 4);
        assert!(img.w_is_px);
        assert!(img.h_is_px);
        assert!(img.y_is_px);
        assert_eq!(p.visible, "");
    }

    #[test]
    fn align_center_detected() {
        let p = project("<p align='CENTER'>居中标题</p>");
        assert_eq!(p.align, LineAlign::Center);
        assert_eq!(p.visible, "居中标题");
    }

    #[test]
    fn clearbutton_drops_inner_button() {
        let mut clear = ClearButtonScan::default();
        let mut sources = Vec::new();
        let mut next_group = 0i32;
        let first = project_html_line("<clearbutton>", &mut clear, &mut sources, &mut next_group);
        assert!(first.buttons.is_empty());
        let second = project_html_line("<button value='34'>34</button>", &mut clear, &mut sources, &mut next_group);
        assert!(second.buttons.is_empty(), "clearbutton 区间内按钮不可点");
        let third = project_html_line("</clearbutton><button value='1'>1</button>", &mut clear, &mut sources, &mut next_group);
        assert_eq!(third.buttons.len(), 1);
    }
}

#[cfg(test)]
mod host_p4_html_case_tests {
    use super::*;

    #[test]
    fn mixed_num_units_and_img_tag_are_ascii_case_insensitive() {
        for raw in ["300px", "300PX", "300Px", "300pX", " 300Px "] {
            assert_eq!(parse_mixed_num(raw), Some((300, true)), "raw={raw:?}");
        }
        assert_eq!(parse_mixed_num("-10"), Some((-10, false)));
        assert_eq!(parse_mixed_num("abcPX"), None);
        let imgs = collect_image_refs("<IMG src='a.png' width='100Px' height='20pX'>x<img src='b.png'>");
        assert_eq!(imgs.len(), 2, "{imgs:?}");
        assert_eq!(imgs[0].src, "a.png");
        assert_eq!((imgs[0].w, imgs[0].w_is_px), (100, true));
        assert_eq!((imgs[0].h, imgs[0].h_is_px), (20, true));
        assert_eq!(imgs[1].src, "b.png");
        // <image 不算 <img 标签边界。
        assert!(collect_image_refs("<image src='no.png'>").is_empty());
    }
}
