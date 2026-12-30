//! `LineBufferConsoleSink.kt` 行宽/补齐/合并纯函数（:5301-5357、:1423/:1452/:1949）。
//!
//! 半角格度量统一走 [`rusera_vm_text::width::display_cells`]（Kotlin `CellWidth.displayCells`
//! 的 Rust 等价；全角 2 格、组合字符 0 格、代理对按码位计）。HTML 段宽度先剥标签再量
//! （Kotlin `segmentWidth` 对 `Kind.HTML` 走 `visibleHtmlWidth`，:5303-5307）。

use rusera_vm_text::width::display_cells;

use super::console_model::{ConsoleDisplayLine, ConsoleSegment, PlacedSegment, SegmentKind};
use super::console_text::html_display_text;

/// 字符串半角格数（UTF-16 转码后交 `rusera-vm-text`）。
pub fn display_cells_str(s: &str) -> usize {
    let units: Vec<u16> = s.encode_utf16().collect();
    display_cells(&units)
}

/// 段宽（`LineBufferConsoleSink.kt:5303`）：HTML 段剥标签量可见文本，其余量原文。
pub fn segment_width(seg: &ConsoleSegment) -> i32 {
    let text = if seg.kind == SegmentKind::Html {
        html_display_text(&seg.text)
    } else {
        seg.text.clone()
    };
    display_cells_str(&text) as i32
}

/// 行宽（`LineBufferConsoleSink.kt:5301`）。
pub fn line_width(line: &ConsoleDisplayLine) -> i32 {
    line.segments.iter().map(segment_width).sum()
}

/// `textOf`（`LineBufferConsoleSink.kt:1452`）：拼接全部段文本。
pub fn text_of(line: &ConsoleDisplayLine) -> String {
    // 唯一实现在 ConsoleDisplayLine::text_of；这里保留自由函数入口作兼容薄委托。
    line.text_of()
}

/// `segmentsOf`（`LineBufferConsoleSink.kt:1423`）：按段宽累计起始列。
pub fn segments_of(line: &ConsoleDisplayLine) -> Vec<PlacedSegment> {
    let mut col = 0i32;
    line.segments
        .iter()
        .map(|segment| {
            let width = segment_width(segment);
            let placed = PlacedSegment {
                start_col: col,
                width_cells: width,
                segment: segment.clone(),
            };
            col += width;
            placed
        })
        .collect()
}

/// `barString`（`LineBufferConsoleSink.kt:5342`）：把 `unit` 重复到至少 `width_cells`，
/// 再逐码位裁到不超过。
pub fn bar_string(unit: &str, width_cells: i32) -> String {
    let unit_w = display_cells_str(unit) as i32;
    if unit.is_empty() || width_cells <= 0 || unit_w <= 0 {
        return String::new();
    }
    let mut out = String::from(unit);
    let mut w = unit_w;
    while w < width_cells {
        out.push_str(unit);
        w += unit_w;
    }
    while w > width_cells && !out.is_empty() {
        let ch = out.chars().last().unwrap();
        out.pop();
        w -= display_cells_str(&ch.to_string()) as i32;
    }
    out
}

/// `padC`（`LineBufferConsoleSink.kt:5314`）：PRINTC 等宽补齐；原版不截断超宽文本，
/// 只在补空格后仍超宽时从行首/行尾删空格。
pub fn pad_c(text: &str, align_right: bool, print_c_width: i32) -> String {
    if print_c_width <= 0 {
        return text.to_string();
    }
    let mut s = text.to_string();
    let mut w = display_cells_str(&s) as i32;
    if align_right {
        if w < print_c_width {
            s = format!("{}{}", " ".repeat((print_c_width - w) as usize), s);
            w = display_cells_str(&s) as i32;
            while w > print_c_width && s.starts_with(' ') {
                s.remove(0);
                w -= 1;
            }
        }
    } else if w < print_c_width + 1 {
        s.push_str(&" ".repeat((print_c_width + 1 - w) as usize));
        w = display_cells_str(&s) as i32;
        while w > print_c_width && s.ends_with(' ') {
            s.pop();
            w -= 1;
        }
    }
    s
}

/// `trimToMaxLines`（`LineBufferConsoleSink.kt:5292`）：从头删除超量行，返回删除条数。
pub fn trim_to_max_lines(lines: &mut Vec<ConsoleDisplayLine>, max_lines: usize) -> usize {
    if max_lines == 0 {
        return 0;
    }
    let deleted = lines.len().saturating_sub(max_lines);
    if deleted > 0 {
        // 单次前缀裁剪，避免逐条 remove(0) 的 O(n·k) 搬移。
        lines.drain(..deleted);
    }
    deleted
}

/// `mergeRows`（`LineBufferConsoleSink.kt:5267`）的 headless 等价：把续行段/按钮并入前行。
///
/// 按钮列号按前行宽度平移；行尾/逻辑行/临时/对齐/序号取续行（PRINTN 续行并入组首排语义）。
/// 原版还合并 journal/serial 元数据，headless 无日志环，只落显示结构合并。
pub fn merge_rows(prev: &ConsoleDisplayLine, next: &ConsoleDisplayLine) -> ConsoleDisplayLine {
    let prev_w = line_width(prev);
    // 合并后 next 的段整体接在 prev 段之后；按钮文本区间按 UTF-16 长度平移（不是半角格）。
    let prev_text_units: i32 = prev
        .segments
        .iter()
        .map(|s| s.text.encode_utf16().count() as i32)
        .sum();
    let mut segments = prev.segments.clone();
    segments.extend(next.segments.iter().cloned());
    let mut buttons = prev.buttons.clone();
    for b in &next.buttons {
        let mut shifted = b.clone();
        shifted.start_col += prev_w;
        shifted.end_col += prev_w;
        if shifted.text_start >= 0 {
            shifted.text_start += prev_text_units;
        }
        if shifted.text_end >= 0 {
            shifted.text_end += prev_text_units;
        }
        buttons.push(shifted);
    }
    ConsoleDisplayLine {
        is_line_end: next.is_line_end,
        segments,
        buttons,
        is_logical_line: prev.is_logical_line || next.is_logical_line,
        is_temporary: next.is_temporary,
        alignment: next.alignment,
        back_color: next.back_color,
        no_break: next.no_break,
        serial: next.serial,
        html_options: next.html_options.clone(),
        images: {
            let mut images = prev.images.clone();
            images.extend(next.images.iter().cloned());
            images
        },
    }
}
