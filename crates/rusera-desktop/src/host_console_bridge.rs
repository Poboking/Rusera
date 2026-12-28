//! host `HostConsole` sink（C3 帧门 / ECHO 账本 / REUSELASTLINE 临时行）
//! → desktop [`DisplayState`] 的**帧边界增量消费**。
//!
//! 不整表重建：每泵拍在泵帧末调用 [`HostConsole::publish_frame_gated`]，仅当
//! `frame_published` 且 revision 前进时取 sink **尾行**（REUSELASTLINE 的替换语义已在
//! sink 内完成）；ECHO 抑制账本按增量 `consume` 摘账。消费点固定在 `NativeSession::pump_step`
//! 帧末，pending/帧边界由 `FrameFlush.revision` 与本地 `last_revision` 钉住。
//!
//! 普通控制台正文的增量通道仍是 backend `take_console_delta`（`sync` 内逐块喂
//! `DisplayState`）；本桥只补 host sink 独有的帧门/临时行/ECHO 状态，不重复搬正文。

#![forbid(unsafe_code)]

use rusera_present::{
    color, ButtonValue, ConsoleButton, ConsoleImage, DisplayState, StyleRun, TextLine,
};
use rusera_vm_host::host_logic::console_model::{
    ButtonValue as HostButtonValue, ConsoleDisplayLine, ConsoleImageRef, LineAlign, SegmentKind,
};
use rusera_vm_host::HostConsole;

/// 一次帧边界消费的读数（观测/测试用）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostConsoleFrameReport {
    /// 本拍 C3 帧门是否真的发布了新帧。
    pub frame_published: bool,
    /// 发布后的帧 revision。
    pub revision: u64,
    /// 帧口径选项快照是否需要重算。
    pub options_published: bool,
    /// 本次增量送入 DisplayState 的临时行文本（无则 `None`）。
    pub temp_line: Option<String>,
    /// 本次从 ECHO 账本摘走的虚拟回显行数。
    pub echo_consumed: i32,
}

/// 跨泵拍的增量消费游标（挂在 `NativeSession` 上，单线程使用）。
#[derive(Debug, Default)]
pub struct HostConsoleFrameConsumer {
    last_revision: u64,
    last_echo_rows: i32,
    last_temp_text: Option<String>,
}

impl HostConsoleFrameConsumer {
    pub fn new() -> Self {
        Self::default()
    }

    /// 泵帧末驱动 host 帧门发布，并把增量落进 `display`。
    pub fn drain(
        &mut self,
        console: &mut HostConsole,
        display: &mut DisplayState,
    ) -> HostConsoleFrameReport {
        let flush = console.publish_frame_gated();
        let mut report = HostConsoleFrameReport {
            frame_published: flush.frame_published,
            revision: flush.revision,
            options_published: flush.options_published,
            temp_line: None,
            echo_consumed: 0,
        };

        // 临时行：只在新发布帧时看 sink 尾行（不遍历整表）。
        if flush.frame_published && flush.revision > self.last_revision {
            self.last_revision = flush.revision;
            if console.line_sink().last_line_is_temporary() {
                let count = console.line_count();
                if count > 0 {
                    if let Some(line) = console.line_at(count - 1) {
                        let text = line.to_string();
                        if !text.is_empty() && self.last_temp_text.as_deref() != Some(text.as_str())
                        {
                            display.push_line(TextLine::from_str(&text));
                            self.last_temp_text = Some(text.clone());
                            report.temp_line = Some(text);
                        }
                    }
                }
            }
        }

        // ECHO 抑制账本：按表尾深度增量摘账（consume 语义见 SuppressedEchoLedger）。
        let rows = console.line_sink().echo_ledger().suppressed_echo_rows();
        if rows > self.last_echo_rows {
            let delta = rows - self.last_echo_rows;
            let consumed = match console.line_sink_mut().echo_ledger_mut().consume(delta) {
                Some(rest) => delta - rest,
                None => delta,
            };
            report.echo_consumed = consumed;
            self.last_echo_rows = rows.saturating_sub(consumed);
        }

        // 行表对齐：sink 与内核 `self.console` 缓冲在同一漏斗逐块镜像，CLEARLINE/CLEARTEXT
        // 在 sink 内按逻辑行尾部删、后续打印续行——帧末把 display 行表对齐到 sink 已提交行
        // （+ 在途 pending 行）。截尾/就地替换/追加都以 sink 为序，避免把清屏后同批新行当
        // 旧行删掉。
        let clear_event = console.take_clear_event();
        let sink_rows = collect_sink_rows(console);
        // 仅当本帧 sink 真的发生过行删除 / 整屏清空才把显示侧行表对齐到 sink；
        // 纯文本无删除帧走 chunk 增量通道，不做行表镜像（避免空行口径分叉回盖 chunk 行）。
        if clear_event {
            reconcile_lines(display, &sink_rows);
        }

        report
    }
}

/// 把 sink 一条显示行映射成 present [`TextLine`]：段文本按序拼接，每段一条前景/样式
/// StyleRun。字色取段 `fore_color`（`<=0` = 未设继承默认）；掩码取低 8 位。
fn sink_line_to_textline(line: &ConsoleDisplayLine) -> TextLine {
    let mut text = String::new();
    let mut style_runs = Vec::new();
    for seg in &line.segments {
        // 按钮段的 label 已由同行普通可见文本段（chunk / emit_text）承载；这里只投影正文段，
        // 不把按钮 label 再拼一遍，避免同一行两份文本（命中盒的 label 走按钮表，不占正文）。
        if seg.kind == SegmentKind::Button {
            continue;
        }
        let at = text.encode_utf16().count() as u32;
        let len = seg.text.encode_utf16().count() as u32;
        text.push_str(&seg.text);
        let fg = if seg.fore_color <= 0 {
            color::UNSET
        } else {
            color::opaque(seg.fore_color as u32)
        };
        let mask = (seg.style_mask & 0xFF) as u8;
        style_runs.push(StyleRun::span(at, len, fg, color::UNSET, mask, 0));
    }
    let alignment = match line.alignment {
        LineAlign::Center => 1u8,
        LineAlign::Right => 2u8,
        LineAlign::Left => 0u8,
    };
    let images = line.images.iter().map(map_host_image).collect();
    TextLine {
        units: text.encode_utf16().collect(),
        style_runs,
        background: color::UNSET,
        alignment,
        images,
    }
}

/// vm-host 图像记录 → present 透传记录（零拷贝字段透传，像素口径归 session/compose）。
fn map_host_image(i: &ConsoleImageRef) -> ConsoleImage {
    ConsoleImage {
        src: i.src.clone(),
        src_b: i.src_b.clone(),
        src_m: i.src_m.clone(),
        x: i.x,
        y: i.y,
        w: i.w,
        h: i.h,
        z: i.z,
        h_is_px: i.h_is_px,
        w_is_px: i.w_is_px,
        y_is_px: i.y_is_px,
        alt: i.alt.clone(),
    }
}

/// 把 sink 各行内联 `<img>` 记录解析到 DisplayState 行表下标：返回 `(display_line, 图像记录)`。
/// 行号使用与按钮相同的整行投影（见 [`resolve_display_lines`]）；session 据此把记录转成
/// gfx quad 上屏。
pub fn html_images_to_display(
    console: &HostConsole,
    display: &DisplayState,
) -> Vec<(u32, ConsoleImage)> {
    let rows = collect_sink_rows(console);
    let disp_lines: Vec<String> = display
        .snapshot()
        .console
        .lines
        .iter()
        .map(|l| l.text())
        .collect();
    let lines = resolve_display_lines(&rows, &disp_lines);
    let mut out = Vec::new();
    for (sink_idx, row) in rows.iter().enumerate() {
        if row.images.is_empty() {
            continue;
        }
        let line = lines.get(sink_idx).copied().unwrap_or(sink_idx);
        for img in &row.images {
            out.push((line as u32, map_host_image(img)));
        }
    }
    out
}

/// 收集 sink 待镜像的显示行：已提交行 + 在途 pending（含段或按钮才算一行）。
fn collect_sink_rows(console: &HostConsole) -> Vec<ConsoleDisplayLine> {
    let sink = console.line_sink();
    let mut rows: Vec<ConsoleDisplayLine> = sink.lines();
    if let Some(pending) = sink.pending_line() {
        if !pending.segments.is_empty() || !pending.buttons.is_empty() {
            rows.push(pending.clone());
        }
    }
    rows
}

/// 一行是否为「纯按钮行」：有按钮但无任何正文段。其 label 由 chunk 可见文本承载，
/// 空镜像回盖会把 label 抹掉，因此这类行跳过就地替换。
fn button_only_line(row: &ConsoleDisplayLine) -> bool {
    !row.buttons.is_empty()
        && row
            .segments
            .iter()
            .all(|s| s.text.is_empty() || s.kind == SegmentKind::Button)
}

/// 逐行对齐 display 行表到 sink 行表：同序就地替换内容变化的行；sink 少了就尾部截断；
/// sink 多了就追加。清屏由 sink 先完成尾部删除，这里照其结果对齐，不额外猜删除行数。
/// 普通空行也要覆盖 display 对应槽位（清屏后旧屏正文必须被空行顶替，不能留旧文本）；
/// 仅纯按钮行跳过覆盖。
fn reconcile_lines(display: &mut DisplayState, rows: &[ConsoleDisplayLine]) {
    let current = display.snapshot().console.lines.len();
    for (i, row) in rows.iter().enumerate() {
        if button_only_line(row) {
            continue;
        }
        let mapped = sink_line_to_textline(row);
        let _ = display.replace_line(i, mapped);
    }
    if rows.len() < current {
        let _ = display.remove_last_lines(current - rows.len());
    } else if rows.len() > current {
        for row in &rows[current..] {
            let _ = display.push_line(sink_line_to_textline(row));
        }
    }
}

/// 去掉空白（含全角空格）后的归一形态，用于整行精确对齐（不做子串猜测）。
fn align_norm(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && *c != '\u{3000}')
        .collect()
}

/// 把 sink 的每一行按顺序唯一投影到 DisplayState 行表。
///
/// 两路都保留历史行，但 display 可能多出旧屏/空行；从尾部做整行归一精确匹配，
/// 每次匹配同时消耗一个 sink 行和一个 display 行。因此重复文案（含相同按钮标签）
/// 会一一落到各自的行，不会全部命中最后一行。没有精确匹配的行按最近已对齐邻行的
/// 偏移估计；没有任何锚点时退化为尾部相对位置。全过程不做子串包含匹配。
fn resolve_display_lines(rows: &[ConsoleDisplayLine], disp_lines: &[String]) -> Vec<usize> {
    if disp_lines.is_empty() {
        return (0..rows.len()).collect();
    }
    let norm_disp: Vec<String> = disp_lines.iter().map(|line| align_norm(line)).collect();
    let norm_rows: Vec<String> = rows
        .iter()
        .map(|row| {
            let text = align_norm(&row.text_of());
            if !text.is_empty() {
                return text;
            }
            // HTML 按钮行可能只把 label 存进 buttons 表（正文段为空）；按完整 label
            // 顺序拼接仍是该行的精确文本，不做包含匹配。
            row.buttons
                .iter()
                .map(|button| align_norm(&button.label))
                .collect()
        })
        .collect();
    // 首选全局流投影：display 偶有多个 sink 行粘在同一物理行（缺换行），按归一化后的
    // 完整字符流做尾优先匹配，再把每个 sink 行的起始偏移投影回所属 display 行。
    // 不是单个 label 的子串查找，重复/前缀相似文案不会互相抢行。
    let sink_stream: String = norm_rows.concat();
    let display_stream: String = norm_disp.concat();
    if !sink_stream.is_empty() {
        if let Some(base) = display_stream.rfind(&sink_stream) {
            let mut starts = Vec::with_capacity(norm_disp.len());
            let mut cursor = 0usize;
            for line in &norm_disp {
                starts.push((cursor, cursor + line.len()));
                cursor += line.len();
            }
            let mut projected = Vec::with_capacity(rows.len());
            let mut relative = 0usize;
            for row in &norm_rows {
                if row.is_empty() {
                    projected.push(None);
                    continue;
                }
                let at = base + relative;
                let line = starts
                    .iter()
                    .position(|(start, end)| *start <= at && at < *end)
                    .unwrap_or_else(|| starts.len().saturating_sub(1));
                projected.push(Some(line));
                relative += row.len();
            }
            if projected.iter().all(Option::is_some) {
                return projected.into_iter().flatten().collect();
            }
            return fill_unmapped_lines(rows, disp_lines.len(), projected);
        }
    }
    let mut resolved: Vec<Option<usize>> = vec![None; rows.len()];
    let mut disp_cursor = norm_disp.len();
    for (sink_index, norm_sink) in norm_rows.iter().enumerate().rev() {
        if norm_sink.is_empty() {
            continue;
        }
        while disp_cursor > 0 {
            disp_cursor -= 1;
            if !norm_disp[disp_cursor].is_empty() && norm_disp[disp_cursor] == *norm_sink {
                resolved[sink_index] = Some(disp_cursor);
                break;
            }
        }
    }
    fill_unmapped_lines(rows, disp_lines.len(), resolved)
}

fn fill_unmapped_lines(
    rows: &[ConsoleDisplayLine],
    display_len: usize,
    mut resolved: Vec<Option<usize>>,
) -> Vec<usize> {
    for index in 0..rows.len() {
        if resolved[index].is_some() {
            continue;
        }
        let estimate = if let Some((next_sink, next_disp)) = resolved
            .iter()
            .enumerate()
            .skip(index + 1)
            .find_map(|(i, mapped)| mapped.map(|d| (i, d)))
        {
            next_disp.saturating_sub(next_sink - index)
        } else if let Some((prev_sink, prev_disp)) = resolved[..index]
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, mapped)| mapped.map(|d| (i, d)))
        {
            prev_disp.saturating_add(index - prev_sink)
        } else {
            index.min(display_len - 1)
        };
        resolved[index] = Some(estimate.min(display_len - 1));
    }
    resolved.into_iter().map(|line| line.unwrap_or(0)).collect()
}

/// host sink 按钮表 → present [`ConsoleButton`]（值/标签/行/列区间/组号）。
///
/// host `PlacedButton` 只带行号与半开列区间，标签/组号/字色回查对应已提交行的 `ConsoleButton`；
/// 未命中标签时退化为空标签。值保持 Int/Str 两形（Kotlin `ConsoleButton.value` 同口径）。
/// 行号经 [`resolve_display_lines`] 折算到 DisplayState 行表，保证命中几何落到真实承载行。
pub fn host_buttons_to_present(
    console: &HostConsole,
    display: &DisplayState,
) -> Vec<ConsoleButton> {
    let sink = console.line_sink();
    let lines = sink.lines();
    let rows = lines.clone();
    let disp_lines: Vec<String> = display
        .snapshot()
        .console
        .lines
        .iter()
        .map(|l| l.text())
        .collect();
    let display_lines = resolve_display_lines(&rows, &disp_lines);
    sink.buttons()
        .into_iter()
        .map(|pb| {
            let host_btn = lines.get(pb.line_index).and_then(|line| {
                line.buttons
                    .iter()
                    .find(|b| b.start_col == pb.start_col && b.end_col == pb.end_col)
            });
            let label = host_btn.map(|b| b.label.clone()).unwrap_or_default();
            let group_id = host_btn.map(|b| b.group_id).unwrap_or(-1);
            let line = display_lines
                .get(pb.line_index)
                .copied()
                .unwrap_or(pb.line_index);
            let value = match pb.value {
                HostButtonValue::Int(v) => ButtonValue::Int(v),
                HostButtonValue::Str(s) => ButtonValue::Str(s),
            };
            ConsoleButton {
                value,
                label,
                line: line as u32,
                start_col: pb.start_col as u32,
                end_col: pb.end_col as u32,
                group_id,
                color: 0,
                focused: false,
                pressed: false,
                image_box: None,
                image_blob: None,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gated_temp_line_flows_into_display_on_publish() {
        let mut console = HostConsole::new();
        let mut display = DisplayState::new();
        let mut consumer = HostConsoleFrameConsumer::new();

        // 闸关期间写临时行 → 脏帧；发布时一次性抓取。
        console.hold_frame();
        console.print_temporary_line("REUSELASTLINE-TEMP");
        let report = consumer.drain(&mut console, &mut display);
        assert!(report.frame_published, "关闸后写应在发布时产出帧");
        assert_eq!(report.temp_line.as_deref(), Some("REUSELASTLINE-TEMP"));
        let last = display
            .snapshot()
            .console
            .lines
            .last()
            .expect("临时行入显示");
        assert_eq!(String::from_utf16_lossy(&last.units), "REUSELASTLINE-TEMP");

        // 重复发布无新脏帧：不重复追加同一临时行。
        let before = display.snapshot().console.lines.len();
        let report2 = consumer.drain(&mut console, &mut display);
        assert!(!report2.frame_published);
        assert_eq!(display.snapshot().console.lines.len(), before);
    }

    #[test]
    fn sink_line_maps_alignment_to_u8() {
        use rusera_vm_host::host_logic::console_model::ConsoleSegment;
        for (align, want) in [
            (LineAlign::Left, 0u8),
            (LineAlign::Center, 1u8),
            (LineAlign::Right, 2u8),
        ] {
            let mut line = ConsoleDisplayLine::default();
            line.alignment = align;
            line.segments.push(ConsoleSegment::text("x"));
            assert_eq!(sink_line_to_textline(&line).alignment, want);
        }
    }

    #[test]
    fn suppressed_echo_ledger_is_consumed_at_frame_boundary() {
        let mut console = HostConsole::new();
        let mut display = DisplayState::new();
        let mut consumer = HostConsoleFrameConsumer::new();

        console.note_suppressed_echo_line();
        console.note_suppressed_echo_line();
        let report = consumer.drain(&mut console, &mut display);
        assert_eq!(report.echo_consumed, 2);
        assert_eq!(console.line_sink().echo_ledger().suppressed_echo_rows(), 0);

        // 无新增虚拟回显时不重复摘账。
        let report2 = consumer.drain(&mut console, &mut display);
        assert_eq!(report2.echo_consumed, 0);
    }

    #[test]
    fn html_button_maps_to_present_button_with_value() {
        let mut console = HostConsole::new();
        console.begin_html_print();
        console.project_html_line("<button value='0'>[0] 开始游戏</button>");
        console.line_sink_mut().new_line();
        let display = DisplayState::new();

        let buttons = host_buttons_to_present(&console, &display);
        assert_eq!(buttons.len(), 1);
        let b = &buttons[0];
        assert_eq!(b.value, ButtonValue::Int(0));
        assert_eq!(b.label, "[0] 开始游戏");
        assert_eq!(b.line, 0);
        assert!(b.start_col < b.end_col);
        assert_eq!(b.group_id, 0);

        // 字符串形态按钮保持 Str。
        let mut console2 = HostConsole::new();
        console2.begin_html_print();
        console2.project_html_line("<button value='menu'>继续</button>");
        console2.line_sink_mut().new_line();
        let b2 = &host_buttons_to_present(&console2, &display)[0];
        assert_eq!(b2.value, ButtonValue::Str("menu".to_string()));
    }

    /// 连续两屏：sink 裁行后 display 仍留旧屏行，按钮行号须按内容回查到新屏真实承载行，
    /// 两屏按钮命中行号都落在 display 行表范围内。
    #[test]
    fn two_screen_buttons_resolve_to_display_lines_after_clear() {
        // 第一屏：标题按钮。
        let mut console = HostConsole::new();
        console.begin_html_print();
        console.project_html_line("<button value='0'>[0] 开始游戏</button>");
        console.line_sink_mut().new_line();

        let mut display = DisplayState::new();
        display.push_text("字典加载完毕");
        display.newline();
        display.push_text("[0] 开始游戏");

        let first = host_buttons_to_present(&console, &display);
        assert_eq!(first.len(), 1);
        assert!((first[0].line as usize) < display.snapshot().console.lines.len());

        // 第二屏：sink 裁掉旧行、推进模式选择；display 不裁（复刻 chunk 通道无 clear 事件）。
        console.clear_lines();
        console.begin_html_print();
        console.project_html_line("<button value='0'>[  0]START</button>");
        console.line_sink_mut().new_line();
        console.begin_html_print();
        console.project_html_line("<button value='1'>[  1]扮演模式</button>");
        console.line_sink_mut().new_line();
        display.push_text("[  0]START");
        display.push_text("[  1]扮演模式");

        let second = host_buttons_to_present(&console, &display);
        assert_eq!(second.len(), 2);
        let disp_len = display.snapshot().console.lines.len();
        for b in &second {
            assert!((b.line as usize) < disp_len, "按钮行号越界：{}", b.line);
        }
        // 两个按钮分别落到 START / 扮演模式两行，而不是旧屏标题行。
        let first_line = display.snapshot().console.lines[second[0].line as usize].text();
        let second_line = display.snapshot().console.lines[second[1].line as usize].text();
        assert!(
            first_line.contains("START"),
            "first={first_line:?}, second={second_line:?}"
        );
        assert!(
            second_line.contains("扮演"),
            "first={first_line:?}, second={second_line:?}"
        );
    }

    #[test]
    fn clearline_tail_deletes_sink_rows_and_display_follows() {
        use rusera_vm_ports::host_state::ConsolePort;
        let mut console = HostConsole::new();
        let mut display = DisplayState::new();
        for t in ["a", "b", "c"] {
            console.push_line_str(t);
        }
        console.console_clear_lines(2);
        HostConsoleFrameConsumer::new().drain(&mut console, &mut display);
        let texts: Vec<String> = display
            .snapshot()
            .console
            .lines
            .iter()
            .map(|l| l.text())
            .collect();
        assert_eq!(texts, vec!["a"]);
    }

    #[test]
    fn cleartext_wipes_sink_rows_and_display_follows() {
        use rusera_vm_ports::host_state::ConsolePort;
        let mut console = HostConsole::new();
        let mut display = DisplayState::new();
        for t in ["a", "b"] {
            console.push_line_str(t);
        }
        console.console_clear_text();
        HostConsoleFrameConsumer::new().drain(&mut console, &mut display);
        assert!(display.snapshot().console.lines.is_empty());
    }

    #[test]
    fn duplicate_rows_project_one_to_one_without_substring_last_row_collapse() {
        use rusera_vm_host::host_logic::console_model::ConsoleSegment;
        let rows = ["继续", "继续"]
            .into_iter()
            .map(|text| {
                let mut row = ConsoleDisplayLine::default();
                row.segments.push(ConsoleSegment::text(text));
                row
            })
            .collect::<Vec<_>>();
        let display = vec![
            "旧屏".to_string(),
            "继续".to_string(),
            "间隔".to_string(),
            "继续".to_string(),
        ];
        assert_eq!(resolve_display_lines(&rows, &display), vec![1, 3]);
        // 多出重复历史行时，仍从尾部一一消耗，不回落到同一行。
        let extended = vec!["继续".to_string(), "继续".to_string(), "继续".to_string()];
        assert_eq!(resolve_display_lines(&rows, &extended), vec![1, 2]);
    }
}
