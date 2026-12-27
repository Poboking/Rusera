//! [`crate::html_strict::HtmlStrictParser`] 的**自包含默认适配**（W28-L5r5 任务②）。
//!
//! 生产路径的 `measure`/`unescape`/`measure_styled`/`image_size_of` 应由宿主注入真实实现
//! （`rusera-vm-exec/src/html.rs` 的 `HtmlMeasure` 接缝、`HtmlMethods.htmlUnescape`、
//! 宿主图元表）；本模块只提供**离线可跑、可注入替换**的兜底默认，使解析器在无宿主时也能
//! 构造并产出结构正确的显示行。所有默认均为纯函数、无文件访问、无静态可变全局（铁律 4/5）。
//!
//! 语义锚：
//! - 默认量宽 = 全角按字号、半角按半字号的近似（`debug_text::approx_display_width`，
//!   与 `HtmlMethods.approxTextWidth` 的 headless 近似同口径，TODO(verify) 与宿主字体度量对拍）；
//! - 实体还原委托 [`crate::html_entities`]：忠实移植 `HtmlMethods.htmlUnescape`
//!   （权威仅 6 个命名实体 + 数字引用 + 错误语义）；本默认走 lenient 注入适配，
//!   生产应注入 `html_unescape_strict` 并把错误转 CodeEE；
//! - 图片尺寸只提供纯字节头解析（`image_size_from_bytes`）；默认构造不按 ERB 的 `src`
//!   读宿主文件，未知尺寸走缺图 AltText 分支，真实尺寸只能由宿主图元表适配器注入。

use crate::html_display::HtmlPrintStyle;
use crate::html_strict::ImagePixelSize;

/// 默认参考字号（与 `HtmlStrictParser::new` 的 `font_size=18` 对齐；`HtmlStrict.kt:1505` 附近）。
pub const DEFAULT_FONT_SIZE_PX: i64 = 18;

/// UTF-16 units 等宽近似（Kotlin `approxTextWidth` `:1129-1138`）：逐码点
/// `codePointAt`+`charCount`，全角=字号、半角=字号/2（TAB/奇数字号沿用官方两条已知近似）。
/// 孤立代理单元经 `code_point_at` 返回自身数值、计 1 unit，与 Kotlin 相同。
pub fn approx_width_units(units: &[u16], font_size: i64) -> i64 {
    let mut width = 0i64;
    let mut i = 0usize;
    while i < units.len() {
        let cp = rusera_vm_text::code_point_at(units, i);
        width += if rusera_vm_text::is_full_width(cp) { font_size } else { font_size / 2 };
        i += rusera_vm_text::char_count(cp);
    }
    width
}

/// 默认纯文本像素宽（UTF-16 units；全角=字号，半角=字号/2）。宿主应注入真实字体度量替换。
pub fn default_text_width(s: &[u16]) -> i64 {
    approx_width_units(s, DEFAULT_FONT_SIZE_PX)
}

/// 默认样式分段量宽：兜底不区分粗/斜体推进（CJK 等宽近似下样式不改 advance），
/// 直接回退基础量宽；真实样式度量由宿主 `measure_styled` 注入（TODO(verify) 粗体字宽）。
pub fn default_measure_styled(s: &[u16], _style: &HtmlPrintStyle) -> i64 {
    default_text_width(s)
}

/// 默认 HTML 实体还原（UTF-16 units）：委托 [`crate::html_entities::html_unescape_lenient`]
/// （权威 6 命名实体 + 数字引用；非法实体原样保留不吞字符）。生产宿主应注入
/// [`crate::html_entities::html_unescape_strict`] 并把错误转 CodeEE。
pub fn default_html_unescape(s: &[u16]) -> Vec<u16> {
    crate::html_entities::html_unescape_lenient(s)
}

/// 解析图片文件头尺寸（不解码像素）。支持 PNG / JPEG / GIF；无法识别返回 `None`。
pub fn image_size_from_bytes(bytes: &[u8]) -> Option<ImagePixelSize> {
    if bytes.len() >= 24 && bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        // PNG IHDR：签名 8 字节 + 长度 4 + "IHDR" 4，宽/高各 4 字节大端（偏移 16/20）。
        let w = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?) as i64;
        let h = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?) as i64;
        return Some(ImagePixelSize { width_px: w, height_px: h });
    }
    if bytes.len() >= 6 && &bytes[0..6] == b"GIF87a" || bytes.len() >= 6 && &bytes[0..6] == b"GIF89a" {
        // GIF 逻辑屏幕描述符：宽/高各 2 字节小端（偏移 6/8）。
        let w = u16::from_le_bytes(bytes.get(6..8)?.try_into().ok()?) as i64;
        let h = u16::from_le_bytes(bytes.get(8..10)?.try_into().ok()?) as i64;
        return Some(ImagePixelSize { width_px: w, height_px: h });
    }
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        return jpeg_size(bytes);
    }
    None
}

/// 扫描 JPEG 标记段找 SOF0/SOF2（基线/渐进）帧头取宽高。
fn jpeg_size(bytes: &[u8]) -> Option<ImagePixelSize> {
    let mut i = 2usize;
    while i + 4 <= bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        // 跳过填充 0xFF。
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        let marker = bytes[i];
        i += 1;
        // 无长度标记（D8 本身、D9 EOI、01、D0-D7 RSTn）。
        if marker == 0xD8 || marker == 0xD9 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        if i + 2 > bytes.len() {
            return None;
        }
        let seg_len = u16::from_be_bytes(bytes.get(i..i + 2)?.try_into().ok()?) as usize;
        if seg_len < 2 || i + seg_len > bytes.len() {
            return None;
        }
        // SOF0=C0, SOF1=C1, SOF2=C2, SOF3=C3, SOF5=C5, SOF6=C6, SOF7=C7, SOF9=C9..SOF11=CB, SOF13=CD..SOF15=CF。
        let is_sof = matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF);
        if is_sof {
            // 段内：长度(2) + 精度(1) + 高(2) + 宽(2)。
            let h = u16::from_be_bytes(bytes.get(i + 3..i + 5)?.try_into().ok()?) as i64;
            let w = u16::from_be_bytes(bytes.get(i + 5..i + 7)?.try_into().ok()?) as i64;
            return Some(ImagePixelSize { width_px: w, height_px: h });
        }
        i += seg_len;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescape_numeric_and_named() {
        let u = |s: &str| -> Vec<u16> { s.encode_utf16().collect() };
        let text = |v: &[u16]| -> String { String::from_utf16(v).unwrap() };
        assert_eq!(default_html_unescape(&u("&lt;b&gt;")), u("<b>"));
        assert_eq!(default_html_unescape(&u("&#65;")), u("A"));
        assert_eq!(default_html_unescape(&u("&#x41;")), u("A"));
        assert_eq!(default_html_unescape(&u("a&amp;b")), u("a&b"));
        // 未知实体原样保留，不吞字符。
        assert_eq!(default_html_unescape(&u("&nosuchentity;")), u("&nosuchentity;"));
        // 裸 & 不破坏。
        assert_eq!(default_html_unescape(&u("a & b")), u("a & b"));
        // 代理实体：成对/孤立都原样保留为 units。
        assert_eq!(default_html_unescape(&u("&#xD83D;&#xDE00;&#xD800;")), vec![0xD83D, 0xDE00, 0xD800]);
        assert_eq!(text(&default_html_unescape(&u("&#x41;"))), "A");
    }

    #[test]
    fn image_headers_png_gif_and_garbage() {
        // 1x1 PNG 的最小 IHDR 布局（签名 + IHDR 头 + 宽高）。
        let mut png = Vec::new();
        png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        png.extend_from_slice(&[0, 0, 0, 13]);
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&100u32.to_be_bytes());
        png.extend_from_slice(&200u32.to_be_bytes());
        assert_eq!(image_size_from_bytes(&png), Some(ImagePixelSize { width_px: 100, height_px: 200 }));

        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&320u16.to_le_bytes());
        gif.extend_from_slice(&240u16.to_le_bytes());
        assert_eq!(image_size_from_bytes(&gif), Some(ImagePixelSize { width_px: 320, height_px: 240 }));

        assert_eq!(image_size_from_bytes(b"not an image"), None);
    }

    #[test]
    fn default_width_positive_for_cjk_and_ascii() {
        let u = |s: &str| -> Vec<u16> { s.encode_utf16().collect() };
        assert!(default_text_width(&u("あいう")) > 0);
        assert!(default_text_width(&u("abc")) > 0);
        // 全角宽于半角（同字数）。
        assert!(default_text_width(&u("あ")) > default_text_width(&u("a")));
        // 孤立代理按 1 unit 全角计宽，与 Kotlin approxTextWidth/displayCells 同口径。
        assert_eq!(default_text_width(&[0xD800]), DEFAULT_FONT_SIZE_PX);
    }
}
