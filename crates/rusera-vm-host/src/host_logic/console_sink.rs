//! `LineBufferConsoleSink.kt` 可映射打印/查询状态机的 headless 等价（主体子集）。
//!
//! 落：显示行缓冲、pending 续行、`print/print_line/print_plain/print_button/new_line/clear_text`、
//! 行查询 `lines/tail_text/snapshot/frame_snapshot/resize/segments_of/text_of/width_of/buttons`、
//! 选项/等待快照 `current_options/current_wait/set_wait`、样式快照 `set_fore/set_back/set_*`、
//! 最大行数淘汰。
//!
//! **显式剩余（不造桩）**：HTML div 块布局/像素锚点（`buildDivBlock`/`splitHtmlLines`/
//! `parseDivSpec`）、帧发布门与节流（`fireFramePublished`/`flushGateOnce`）、日志 journal 环
//! （`journalAppendLocked` 等）、自动按钮分组/折行（`splitAutoButtons`/`buildRows`/`layoutRows`/
//! `flushPending`/`appendGroup`）、`REUSELASTLINE` 临时行与 suppressed-echo 计数、协程/线程同步。
//! 这些依赖渲染层几何或宿主时钟/协程，留待渲染端口与 exec 接线批次；本结构是真实可跑的
//! 行缓冲状态机，不是空壳。

use super::button_string::split_button;
use super::console_layout::{line_width, segment_width, segments_of, text_of};
use super::console_model::{
    ButtonValue, ConsoleButton, ConsoleDisplayLine, ConsoleImageRef, ConsoleOptionSnapshot,
    ConsoleSegment, ConsoleWaitRequest, HtmlOption, LineAlign, PlacedButton, SegmentKind,
};
use super::console_options::OptionOrigin;
use crate::console_generation::{ButtonGeneration, FrameFlush, FrameGate, GenerationInput};
use crate::reuse_line::{
    decide_temporary_line, SuppressedEchoLedger, TemporaryLineAction,
};

/// 控制台当前样式快照（入段时固化，`LineBufferConsoleSink.kt:331-338`）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConsoleStyleState {
    pub fore: Option<i32>,
    pub back: Option<i32>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub font_name: String,
    pub alignment: LineAlign,
    pub redraw: i64,
}

/// headless 行缓冲控制台（挂 `HostConsole`，VM 单线程，无静态全局）。
#[derive(Clone, Debug, Default)]
pub struct LineBufferConsole {
    width: i32,
    max_lines: usize,
    print_c_width: i32,
    lines: Vec<ConsoleDisplayLine>,
    published: Vec<ConsoleDisplayLine>,
    pending: Option<ConsoleDisplayLine>,
    serial: i64,
    generation: i64,
    options: Vec<ConsoleOptionSnapshot>,
    wait: Option<ConsoleWaitRequest>,
    style: ConsoleStyleState,
    deleted_lines: u64,
    frame_dirty: bool,
    /// W28-L2：帧发布门（C3 状态机；默认启用，闸开时写侧直通）。
    frame_gate: FrameGate,
    /// W28-L2：按钮选项世代状态机（C3）。
    button_gen: ButtonGeneration,
    /// W28-L2：ECHO-INPUT 抑制档虚拟回显账本（REUSELASTLINE 同批接线）。
    echo_ledger: SuppressedEchoLedger,
    /// 末条已提交显示行是否为 REUSELASTLINE 临时行。
    last_line_temporary: bool,
    /// 自上一次被桥接消费起，是否发生过整行尾部删除 / 整屏清空（CLEARLINE/CLEARTEXT）。
    /// 桥据此决定要不要把显示侧行表对齐到 sink；纯文本无删除帧不做行表镜像。
    clear_event: bool,
    /// 显示可见状态（行表 / published / pending / options / style / 世代 / 宽度 / 帧门）的
    /// 单调修订号：每次可见变更 +1（wrapping）。FFI 显示缓存以修订号代替整表深克隆比较，
    /// 命中只需 O(1) 比较。不参与等价判定（`PartialEq` 忽略）。
    revision: u64,
}

impl PartialEq for LineBufferConsole {
    fn eq(&self, other: &Self) -> bool {
        self.width == other.width
            && self.max_lines == other.max_lines
            && self.print_c_width == other.print_c_width
            && self.lines == other.lines
            && self.published == other.published
            && self.pending == other.pending
            && self.serial == other.serial
            && self.generation == other.generation
            && self.options == other.options
            && self.wait == other.wait
            && self.style == other.style
            && self.deleted_lines == other.deleted_lines
            && self.frame_dirty == other.frame_dirty
            && self.frame_gate == other.frame_gate
            && self.button_gen == other.button_gen
            && self.echo_ledger == other.echo_ledger
            && self.last_line_temporary == other.last_line_temporary
            && self.clear_event == other.clear_event
    }
}

impl Eq for LineBufferConsole {}

impl LineBufferConsole {
    pub fn new(width: i32, max_lines: usize) -> Self {
        Self {
            width,
            max_lines,
            print_c_width: 0,
            ..Self::default()
        }
    }

    pub fn width(&self) -> i32 {
        self.width
    }

    /// 可见显示状态修订号（任何影响 SESSION_DISPLAY 输出的 sink 变更都会推进）。
    pub fn revision(&self) -> u64 {
        self.revision
    }

    #[inline]
    fn touch_rev(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    /// 当前可点按钮世代（`lastButtonGeneration`）：无按钮页面上也已前移，
    /// 用来判定屏幕上保留的旧按钮是否还属于本页。
    pub fn current_button_generation(&self) -> i64 {
        self.button_gen.last_generation_value()
    }

    /// `resize`（`LineBufferConsoleSink.kt:737`）：headless 不做重排，仅更新宽度并返回是否变化。
    pub fn resize(&mut self, new_width: i32) -> bool {
        let changed = self.width != new_width;
        self.width = new_width;
        if changed {
            self.touch_rev();
        }
        changed
    }

    pub fn max_lines(&self) -> usize {
        self.max_lines
    }

    pub fn set_max_lines(&mut self, max: usize) {
        self.max_lines = max;
        let before = self.lines.len();
        self.trim();
        if self.lines.len() != before {
            self.touch_rev();
        }
    }

    pub fn print_c_width(&self) -> i32 {
        self.print_c_width
    }

    pub fn set_print_c_width(&mut self, width: i32) {
        self.print_c_width = width;
        self.touch_rev();
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub fn deleted_lines(&self) -> u64 {
        self.deleted_lines
    }

    // ── 查询侧（:654-975） ──

    /// `lines()`（:654）：不可变快照拷贝。
    pub fn lines(&self) -> Vec<ConsoleDisplayLine> {
        self.lines.clone()
    }

    /// 零拷贝借用已提交行表：供显示帧编码等只读消费方避免整表深克隆（数万次堆分配）。
    /// 已入表行不可原地修改（删除只经 pop/truncate/remove/clear），serial 单调不复用。
    pub fn lines_slice(&self) -> &[ConsoleDisplayLine] {
        &self.lines
    }

    /// 已发布帧快照的只读借用视图（帧门关时桥层只读它，避免每片 clone 整表）。
    pub fn published_slice(&self) -> &[ConsoleDisplayLine] {
        &self.published
    }

    /// 尚未提交的当前续行（pending；屏上可见的在途行）。
    pub fn pending_line(&self) -> Option<&ConsoleDisplayLine> {
        self.pending.as_ref()
    }

    /// `tailText(max)`（:683）：末尾 `max` 条逻辑行的纯文本。
    pub fn tail_text(&self, max: usize) -> Vec<String> {
        let start = self.lines.len().saturating_sub(max);
        self.lines[start..].iter().map(text_of).collect()
    }

    /// `PopDisplayingLines` 的 headless 侧：取走尚未落行的 pending 行（不提交到 lines）。
    pub fn take_pending_line(&mut self) -> Option<ConsoleDisplayLine> {
        let taken = self.pending.take();
        if taken.is_some() {
            self.touch_rev();
        }
        taken
    }

    /// `pending` 是否为空（`printBuffer.IsEmpty`）。
    pub fn printing_buffer_empty(&self) -> bool {
        self.pending.is_none()
    }

    /// `snapshot()`（:691）。
    pub fn snapshot(&self) -> Vec<ConsoleDisplayLine> {
        self.lines.clone()
    }

    /// `frameSnapshot()`（:706）：最近一次发布的帧。
    pub fn frame_snapshot(&self) -> Vec<ConsoleDisplayLine> {
        self.published.clone()
    }

    /// 发布当前行到帧快照（帧发布门的 headless 等价；真实节流/回调为剩余项）。
    pub fn publish_frame(&mut self) {
        // 已发布且期间没有写侧变更（frame_dirty=false）时，published 与 lines 同源，
        // 不再整表深克隆；持字快照仍是独立所有权，写侧后续变更不会污染定格帧。
        if !self.frame_dirty && self.published.len() == self.lines.len() {
            return;
        }
        self.published = self.lines.clone();
        self.frame_dirty = false;
        self.touch_rev();
    }

    pub fn frame_dirty(&self) -> bool {
        self.frame_dirty
    }

    pub fn segments_of(&self, line: &ConsoleDisplayLine) -> Vec<super::console_model::PlacedSegment> {
        segments_of(line)
    }

    pub fn text_of(&self, line: &ConsoleDisplayLine) -> String {
        text_of(line)
    }

    pub fn width_of(&self, line: &ConsoleDisplayLine) -> i32 {
        line_width(line)
    }

    /// `buttons()`（:949）：展平为带行号的半开区间表。
    pub fn buttons(&self) -> Vec<PlacedButton> {
        let mut out = Vec::new();
        for (li, line) in self.lines.iter().enumerate() {
            for b in &line.buttons {
                out.push(PlacedButton {
                    line_index: li,
                    start_col: b.start_col,
                    end_col: b.end_col,
                    value: b.value.clone(),
                });
            }
        }
        out
    }

    /// `currentOptions()`（:967）。
    pub fn current_options(&self) -> Vec<ConsoleOptionSnapshot> {
        self.options.clone()
    }

    /// 零拷贝借用当前选项栏（只读展示编码用，避免每次 `current_options()` 深克隆）。
    pub fn options_slice(&self) -> &[ConsoleOptionSnapshot] {
        &self.options
    }

    /// `currentWait()`（:975）。
    pub fn current_wait(&self) -> Option<ConsoleWaitRequest> {
        self.wait.clone()
    }

    pub fn set_wait(&mut self, request: ConsoleWaitRequest) {
        self.generation = request.generation;
        self.options = request.options.clone();
        self.wait = Some(request);
        self.touch_rev();
    }

    pub fn clear_wait(&mut self) {
        self.wait = None;
        self.touch_rev();
    }

    /// `markGenerationUpdated()`（:1137）。
    pub fn mark_generation_updated(&mut self) {
        self.generation += 1;
        self.touch_rev();
    }

    pub fn generation(&self) -> i64 {
        self.generation
    }

    // ── 样式快照（:4350-4381） ──

    pub fn style(&self) -> &ConsoleStyleState {
        &self.style
    }

    pub fn set_fore(&mut self, rgb: Option<i32>) {
        self.style.fore = rgb;
        self.touch_rev();
    }

    pub fn set_back(&mut self, rgb: Option<i32>) {
        self.style.back = rgb;
        self.touch_rev();
    }

    pub fn set_bold(&mut self, on: bool) {
        self.style.bold = on;
        self.touch_rev();
    }

    pub fn set_italic(&mut self, on: bool) {
        self.style.italic = on;
        self.touch_rev();
    }

    pub fn set_underline(&mut self, on: bool) {
        self.style.underline = on;
        self.touch_rev();
    }

    pub fn set_strike(&mut self, on: bool) {
        self.style.strike = on;
        self.touch_rev();
    }

    pub fn set_font_name(&mut self, name: impl Into<String>) {
        self.style.font_name = name.into();
        self.touch_rev();
    }

    pub fn set_alignment(&mut self, align: LineAlign) {
        self.style.alignment = align;
        self.touch_rev();
    }

    pub fn set_redraw(&mut self, redraw: i64) {
        self.style.redraw = redraw;
        self.touch_rev();
    }

    /// `resetStyle`：清显式色/字体样式，对齐回左（RESETCOLOR/RESETBGCOLOR/FONTSTYLE 等）。
    pub fn reset_style(&mut self) {
        self.style = ConsoleStyleState::default();
        self.touch_rev();
    }

    // ── W28-L2：C3 帧门/按钮世代 + REUSELASTLINE/ECHO 接线（w26_l4 纯核的真实消费点） ──

    pub fn frame_gate(&self) -> &FrameGate {
        &self.frame_gate
    }

    pub fn frame_gate_mut(&mut self) -> &mut FrameGate {
        self.touch_rev();
        &mut self.frame_gate
    }

    /// `holdFrame()`：关闸（一屏一帧关闭时 no-op）。
    pub fn hold_frame(&mut self) {
        self.frame_gate.hold_frame();
        self.touch_rev();
    }

    /// 输入/限时等待边界的整帧发布（C# `Await` 的 `RefreshStrings(force_Paint: true)`，
    /// `EmueraConsole.cs:847`；Kotlin `LineBufferConsoleSink.publishFrame`）：
    /// 解冻帧发布门并把当前行表抓成已发布快照。
    pub fn publish_frame_now(&mut self) {
        let _ = self.frame_gate.publish_frame();
        self.publish_frame();
        self.touch_rev();
    }

    /// `REDRAW` 语句的帧门动作（与纯样式字段 `set_redraw` 分离：`sync_host_style` 在
    /// SETCOLOR/ALIGNMENT 后也会调 `set_redraw`，不能在那里开关闸）：
    /// 边界先把当前整页抓成定格快照；bit0=0（None）随即关闸，冻结期内 `CLEARLINE`/重印
    /// 只改活表 `lines`，不改 `published`（C# `EmueraConsole.cs:1805-1806`）；bit1（REDRAW 2）
    /// 因本边界已抓快照而完成一次强制重绘、仍保持关闸。bit0=1（Normal）保持开闸。
    pub fn apply_redraw_gate(&mut self, mode: i64) {
        self.publish_frame_now();
        if mode & 1 == 0 {
            self.hold_frame();
        }
    }

    /// `flushGateOnce()`：脏帧整份抓取进 `published`，返回决策信号。
    pub fn flush_frame_gate_once(&mut self) -> FrameFlush {
        let flush = self.frame_gate.flush_gate_once();
        if flush.frame_published {
            self.publish_frame();
        }
        self.touch_rev();
        flush
    }

    /// `publishFrame()`：解冻 + 一次性 flush + 抓帧。
    pub fn publish_frame_gated(&mut self) -> FrameFlush {
        let flush = self.frame_gate.publish_frame();
        if flush.frame_published {
            self.publish_frame();
        }
        self.touch_rev();
        flush
    }

    pub fn button_generation(&self) -> &ButtonGeneration {
        &self.button_gen
    }

    pub fn button_generation_mut(&mut self) -> &mut ButtonGeneration {
        self.touch_rev();
        &mut self.button_gen
    }

    /// `newGeneration(request)`：输入等待入口推进世代；选项脏转发帧门。
    pub fn new_button_generation(&mut self, input: GenerationInput) {
        self.button_gen.new_generation(input);
        if self.button_gen.options_dirty() {
            self.frame_gate.mark_options_dirty();
        }
        self.touch_rev();
    }

    /// `stampButtonGeneration()`：按钮构造时盖当前世代并置选项脏。
    pub fn stamp_button_generation(&mut self) -> i64 {
        let generation = self.button_gen.stamp_button_generation();
        self.frame_gate.mark_options_dirty();
        self.touch_rev();
        generation
    }

    /// `isCurrentGeneration(value, publishedSubmitValues)`：提交值是否属当前帧选项集。
    pub fn is_current_button_generation(&self, value: &str, published_submit_values: &[String]) -> bool {
        crate::console_generation::is_current_generation(value, published_submit_values)
    }

    pub fn echo_ledger(&self) -> &SuppressedEchoLedger {
        &self.echo_ledger
    }

    /// W28-L6：desktop 帧边界增量消费 ECHO 账本（`consume` 摘账）。
    pub fn echo_ledger_mut(&mut self) -> &mut SuppressedEchoLedger {
        self.touch_rev();
        &mut self.echo_ledger
    }

    /// `noteSuppressedEchoLine()`：ECHO-INPUT 抑制档记一笔虚拟回显。
    pub fn note_suppressed_echo_line(&mut self) {
        self.echo_ledger.note_suppressed_echo_line();
    }

    /// 末条已提交行是否为 REUSELASTLINE 临时行。
    pub fn last_line_is_temporary(&self) -> bool {
        self.last_line_temporary
    }

    /// `printTemporaryLine`（`LineBufferConsoleSink.kt:2140-2152`）：
    /// 末行已是临时行则替换，否则追加一条临时行；空文本 no-op。
    pub fn print_temporary_line(&mut self, text: &str) {
        let action = decide_temporary_line(self.last_line_temporary, text.is_empty());
        // W28-L6：临时行也是显示写；关闸期间必须置 C3 帧门脏（与 print/print_plain_line/
        // new_line/clear_text 同口径，写侧契约见 console_generation.rs:88-94），否则
        // hold_frame 后发布帧不会携带 REUSELASTLINE 临时行。
        if !matches!(action, TemporaryLineAction::NoOp) {
            self.frame_gate.note_write();
            self.touch_rev();
        }
        match action {
            TemporaryLineAction::NoOp => {}
            TemporaryLineAction::Append => {
                let mut line = ConsoleDisplayLine {
                    is_line_end: true,
                    is_temporary: true,
                    alignment: self.style.alignment,
                    ..ConsoleDisplayLine::default()
                };
                line.segments
                    .push(self.current_segment(text.to_string(), SegmentKind::Text));
                self.push_line(line);
            }
            TemporaryLineAction::ReplaceLast => {
                if self.lines.last().map(|l| l.is_temporary).unwrap_or(false) {
                    self.lines.pop();
                    self.deleted_lines += 1;
                }
                let mut line = ConsoleDisplayLine {
                    is_line_end: true,
                    is_temporary: true,
                    alignment: self.style.alignment,
                    ..ConsoleDisplayLine::default()
                };
                line.segments
                    .push(self.current_segment(text.to_string(), SegmentKind::Text));
                self.push_line(line);
            }
        }
    }

    // ── 打印面（:4385-4500 的 headless 行缓冲子集） ──

    fn current_segment(&self, text: String, kind: SegmentKind) -> ConsoleSegment {
        let mut mask = 0i32;
        if self.style.bold {
            mask |= 1;
        }
        if self.style.italic {
            mask |= 2;
        }
        if self.style.strike {
            mask |= 4;
        }
        if self.style.underline {
            mask |= 8;
        }
        ConsoleSegment {
            text,
            fore_color: self.style.fore.unwrap_or(0xFFC0_C0C0u32 as i32),
            style_mask: mask,
            font_name: self.style.font_name.clone(),
            kind,
            html_option: false,
        }
    }

    /// 追加文本到当前 pending 行（不换行；对应 `bufferPrint` lineEnd=false）。
    pub fn print(&mut self, text: &str) {
        self.frame_gate.note_write();
        self.touch_rev();
        let seg = self.current_segment(text.to_string(), SegmentKind::Text);
        self.pending
            .get_or_insert_with(|| ConsoleDisplayLine {
                alignment: self.style.alignment,
                ..ConsoleDisplayLine::default()
            })
            .segments
            .push(seg);
    }

    /// 追加一段原始 HTML 到当前 pending 行（HTML_PRINT 直行交给渲染层展平：
    /// 保留 `<shape space>`/`<div xpos>`/`<p align>`/`<img>` 等布局信息）。
    pub fn print_html(&mut self, raw: &str, align: LineAlign) {
        self.print_html_owned(raw.to_string(), align);
    }

    /// 与 [`Self::print_html`] 同语义但直接接管已编码的原始 HTML 行字符串，
    /// 省去存段时的整行二次复制（HTML_PRINT 逐行热路径）。
    pub fn print_html_owned(&mut self, raw: String, align: LineAlign) {
        self.frame_gate.note_write();
        self.touch_rev();
        let seg = self.current_segment(raw, SegmentKind::Html);
        let line = self.pending.get_or_insert_with(|| ConsoleDisplayLine {
            alignment: align,
            ..ConsoleDisplayLine::default()
        });
        line.alignment = align;
        line.segments.push(seg);
    }

    /// 打印一行并换行（`printLine`）。
    pub fn print_line(&mut self, text: &str) {
        self.print(text);
        self.new_line();
    }

    /// 打印单行纯文本（`printPlainwithSingleLine` 的 headless 形态：独立成行、不折）。
    pub fn print_plain_line(&mut self, text: &str) {
        self.frame_gate.note_write();
        self.touch_rev();
        let seg = self.current_segment(text.to_string(), SegmentKind::Plain);
        let mut line = ConsoleDisplayLine {
            is_line_end: true,
            no_break: true,
            alignment: self.style.alignment,
            ..ConsoleDisplayLine::default()
        };
        line.segments.push(seg);
        self.push_line(line);
    }

    /// 打印一个按钮段（`bufferButton`，:4401）：段 + 行内半开区间按钮。
    pub fn print_button(&mut self, label: &str, value: ButtonValue) {
        self.frame_gate.note_write();
        self.touch_rev();
        let generation = self.stamp_button_generation();
        let seg = self.current_segment(label.to_string(), SegmentKind::Button);
        let line = self
            .pending
            .get_or_insert_with(|| ConsoleDisplayLine::default());
        let start = line_width(line);
        // 精确文本区间：label 段紧接在现有段之后追加，其 UTF-16 区间 = 现有可见文本长度起、标号长度止。
        let text_start: i32 = line
            .segments
            .iter()
            .map(|s| s.text.encode_utf16().count())
            .sum::<usize>() as i32;
        let text_end: i32 = text_start + label.encode_utf16().count() as i32;
        line.segments.push(seg);
        let end = line_width(line);
        line.buttons.push(ConsoleButton {
            start_col: start,
            end_col: end,
            value,
            origin: crate::host_logic::console_options::OptionOrigin::Explicit,
            label: label.to_string(),
            generation,
            group_id: -1,
            color_rgb: self.style.fore,
            text_start,
            text_end,
        });
    }

    /// HTML `<button>` 落 pending 行：行内半开区间按钮（`extractHtmlOptions` 投影结果）。
    ///
    /// 按钮 label 只记在命中表 `line.buttons`，不进正文 `segments`——正文由同行普通可见段
    /// （emit_text 的 visible）承载，避免同一行两份文本。
    ///
    /// 与 [`Self::print_button`] 的差别：值/标签/列区间/组号/字色全部由 HTML 抽取器给定，
    /// 起源记 [`OptionOrigin::Html`]。列区间是抽取器按可见文本半角格算的近似；续行合并时的
    /// 前行偏移平移归渲染层（`mergeRows` 已有平移语义，此处不重复折算）。
    pub fn push_html_option(&mut self, opt: &HtmlOption) {
        self.frame_gate.note_write();
        self.touch_rev();
        let generation = self.stamp_button_generation();
        let line = self
            .pending
            .get_or_insert_with(|| ConsoleDisplayLine::default());
        line.buttons.push(ConsoleButton {
            start_col: opt.start_col,
            end_col: opt.end_col,
            value: opt.value.clone(),
            origin: OptionOrigin::Html,
            label: opt.label.clone(),
            generation,
            group_id: opt.group_id,
            color_rgb: opt.color_rgb,
            text_start: -1,
            text_end: -1,
        });
    }

    /// HTML `<img>` 记录挂到 pending 行：图像线索不进正文段，只登记行级 `images` 列表。
    pub fn push_html_images(&mut self, refs: &[ConsoleImageRef]) {
        if refs.is_empty() {
            return;
        }
        self.frame_gate.note_write();
        self.touch_rev();
        let line = self
            .pending
            .get_or_insert_with(|| ConsoleDisplayLine::default());
        line.images.extend(refs.iter().cloned());
    }

    /// 结束当前 pending 行为一条显示行（`newLine`/flush）。pending 为空的裸 Newline 不落空行。
    pub fn new_line(&mut self) {
        self.frame_gate.note_write();
        self.touch_rev();
        if let Some(mut line) = self.pending.take() {
            line.is_line_end = true;
            let has_direct_html = line
                .segments
                .iter()
                .any(|s| s.kind == SegmentKind::Html && !s.html_option);
            if !has_direct_html {
                line.alignment = self.style.alignment;
            }
            self.push_line(line);
        }
    }

    /// 清空显示行与 pending（`clearText`；世代/序号单调保留）。
    pub fn clear_text(&mut self) {
        self.frame_gate.note_write();
        self.touch_rev();
        self.lines.clear();
        self.published.clear();
        self.pending = None;
        self.options.clear();
        self.wait = None;
        self.clear_event = true;
        self.frame_dirty = true;
    }

    /// 取走「本帧发生过行删除/整屏清空」事件（消费即复位）。
    pub fn take_clear_event(&mut self) -> bool {
        std::mem::replace(&mut self.clear_event, false)
    }

    /// CLEARLINE：从尾部删除最多 `count` 条已提交显示行（`clear_console_lines` 的 sink 等价；
    /// pending 续行保留，与 C# 删已显示行一致）。
    ///
    /// W28-L2：先经 [`SuppressedEchoLedger::consume`] 折算 ECHO-INPUT 虚拟回显行；
    /// 返回 `None` 表示整次删除都花在虚拟账上，不得再进真行表（避免 CLEARLINE 0 怪癖）。
    pub fn remove_last_lines(&mut self, count: usize) {
        self.frame_gate.note_write();
        self.touch_rev();
        let Some(effective) = self.echo_ledger.consume(count as i32) else {
            return;
        };
        let n = effective.max(0) as usize;
        let n = n.min(self.lines.len());
        if n > 0 {
            self.lines.truncate(self.lines.len() - n);
            self.deleted_lines += n as u64;
            self.clear_event = true;
            self.frame_dirty = true;
            self.last_line_temporary = self
                .lines
                .last()
                .map(|l| l.is_temporary)
                .unwrap_or(false);
        }
    }

    /// 行尾自动按钮切分（对应 Kotlin `LineBufferConsoleSink.splitAutoButtons` /
    /// 原版 `PrintStringBuffer.fromCssToButton`）：普通文本里的 `[123]` 在行提交前切为
    /// `SegmentKind::Button` 段并登记同源的 `ConsoleButton`（Int 值 + 当前世代）。
    ///
    /// 只处理连续的 `SegmentKind::Text` 段（显式 PRINTBUTTON / HTML / PRINTPLAIN 断组），
    /// 拼串后调用 [`split_button`]，按字符区间把切分结果映射回段；可选片合并为一段按钮，
    /// 文本与宽度不变，保证既有显式按钮列区间不漂移。HTML 段不参与。
    fn split_auto_buttons(&mut self, line: &mut ConsoleDisplayLine) {
        let has_candidate = line.segments.iter().any(|s| {
            s.kind == SegmentKind::Text && (s.text.contains('[') || s.text.contains(']'))
        });
        if !has_candidate {
            return;
        }
        let old_segments = std::mem::take(&mut line.segments);
        let mut new_segments: Vec<ConsoleSegment> = Vec::with_capacity(old_segments.len() + 4);
        let mut new_auto_buttons: Vec<ConsoleButton> = Vec::new();
        let mut utf16_cursor: i32 = 0;
        let mut col: i32 = 0;
        let mut i = 0usize;
        while i < old_segments.len() {
            if old_segments[i].kind != SegmentKind::Text {
                let seg = &old_segments[i];
                col += segment_width(seg);
                utf16_cursor += seg.text.encode_utf16().count() as i32;
                new_segments.push(seg.clone());
                i += 1;
                continue;
            }
            let run_start = i;
            while i < old_segments.len() && old_segments[i].kind == SegmentKind::Text {
                i += 1;
            }
            let run = &old_segments[run_start..i];
            let joined: String = run.iter().map(|s| s.text.as_str()).collect();
            if !joined.contains('[') || !joined.contains(']') {
                for seg in run {
                    col += segment_width(seg);
                    utf16_cursor += seg.text.encode_utf16().count() as i32;
                    new_segments.push(seg.clone());
                }
                continue;
            }
            let pieces = split_button(&joined);
            if pieces.len() == 1 && !pieces[0].can_select {
                for seg in run {
                    col += segment_width(seg);
                    utf16_cursor += seg.text.encode_utf16().count() as i32;
                    new_segments.push(seg.clone());
                }
                continue;
            }
            let mut seg_idx = 0usize;
            let mut seg_char_start = 0usize;
            let mut seg_chars: Vec<char> = run[0].text.chars().collect();
            let mut piece_char_start = 0usize;
            for piece in pieces {
                let piece_chars = piece.text.chars().count();
                let p_start = piece_char_start;
                let p_end = p_start + piece_chars;
                piece_char_start = p_end;
                if piece_chars == 0 {
                    continue;
                }
                if piece.can_select {
                    while seg_idx < run.len() && seg_char_start + seg_chars.len() <= p_start {
                        seg_char_start += seg_chars.len();
                        seg_idx += 1;
                        if seg_idx < run.len() {
                            seg_chars = run[seg_idx].text.chars().collect();
                        }
                    }
                    let style_src = if seg_idx < run.len() {
                        &run[seg_idx]
                    } else {
                        run.last().expect("run is non-empty")
                    };
                    let generation = self.stamp_button_generation();
                    let mut seg = style_src.clone();
                    seg.text = piece.text.clone();
                    seg.kind = SegmentKind::Button;
                    let start_col = col;
                    col += segment_width(&seg);
                    let text_start = utf16_cursor;
                    utf16_cursor += piece.text.encode_utf16().count() as i32;
                    let text_end = utf16_cursor;
                    new_segments.push(seg);
                    new_auto_buttons.push(ConsoleButton {
                        start_col,
                        end_col: col,
                        value: ButtonValue::Int(piece.input),
                        origin: OptionOrigin::AutoText,
                        label: piece.text.trim().to_string(),
                        generation,
                        group_id: -1,
                        color_rgb: Some(style_src.fore_color),
                        text_start,
                        text_end,
                    });
                } else {
                    let mut cur = p_start;
                    while cur < p_end {
                        while seg_idx < run.len() && seg_char_start + seg_chars.len() <= cur {
                            seg_char_start += seg_chars.len();
                            seg_idx += 1;
                            if seg_idx < run.len() {
                                seg_chars = run[seg_idx].text.chars().collect();
                            }
                        }
                        if seg_idx >= run.len() {
                            break;
                        }
                        let seg_end = seg_char_start + seg_chars.len();
                        let take_end = p_end.min(seg_end);
                        let local_start = cur - seg_char_start;
                        let local_end = take_end - seg_char_start;
                        let chunk: String = seg_chars[local_start..local_end].iter().collect();
                        let mut seg = run[seg_idx].clone();
                        seg.text = chunk;
                        col += segment_width(&seg);
                        utf16_cursor += seg.text.encode_utf16().count() as i32;
                        new_segments.push(seg);
                        cur = take_end;
                    }
                }
            }
        }
        line.segments = new_segments;
        if !new_auto_buttons.is_empty() {
            line.buttons.extend(new_auto_buttons);
            line.buttons.sort_by_key(|b| (b.text_start.max(0), b.start_col));
        }
    }

    fn push_line(&mut self, mut line: ConsoleDisplayLine) {
        self.touch_rev();
        self.split_auto_buttons(&mut line);
        self.serial += 1;
        line.serial = self.serial;
        // 每条入队显示行都是逻辑行首排：Kotlin 渲染层（ConsoleLogSync.submit）按
        // isLogicalLine 计数回撤旧尾部；缺省会误判成「折行续排」，导致整屏快照替换时
        // 旧页尾永不回撤而逐回合堆叠（标题→模式选择→开局设定重复叠屏）。
        // 宽度折行由渲染层 LineFolder 负责，并只在首排保留本标记。
        line.is_logical_line = true;
        self.lines.push(line);
        self.trim();
        self.frame_dirty = true;
        // 真实打印发生：ECHO 抑制深度归零；末行临时标记随提交行更新。
        self.echo_ledger.note_real_print();
        self.last_line_temporary = self.lines.last().map(|l| l.is_temporary).unwrap_or(false);
    }

    fn trim(&mut self) {
        if self.max_lines == 0 {
            return;
        }
        let excess = self.lines.len().saturating_sub(self.max_lines);
        if excess == 0 {
            return;
        }
        // 一次性丢掉最旧前缀，避免逐行 remove(0) 造成 O(n²) 搬移。
        self.lines.drain(..excess);
        self.deleted_lines += excess as u64;
    }
}

#[cfg(test)]
mod w28_l2_wiring_tests {
    use super::*;
    use crate::console_generation::GenerationInput;

    #[test]
    fn temporary_line_append_replace_and_normal_print_resets_flag() {
        let mut sink = LineBufferConsole::new(80, 100);
        sink.print_temporary_line("a");
        assert_eq!(sink.line_count(), 1);
        assert!(sink.last_line_is_temporary());
        sink.print_temporary_line("b");
        assert_eq!(sink.line_count(), 1, "连续 REUSELASTLINE 替换末行");
        assert_eq!(sink.tail_text(1), vec!["b"]);
        sink.print_line("normal");
        assert!(!sink.last_line_is_temporary());
        sink.print_temporary_line("c");
        assert_eq!(sink.line_count(), 3, "末行非临时 ⇒ 追加");
        assert_eq!(sink.tail_text(1), vec!["c"]);
        let before = sink.line_count();
        sink.print_temporary_line("");
        assert_eq!(sink.line_count(), before, "空文本 no-op");
    }

    #[test]
    fn suppressed_echo_ledger_folds_clearline_before_real_rows() {
        let mut sink = LineBufferConsole::new(80, 100);
        sink.print_plain_line("r1");
        sink.print_plain_line("r2");
        sink.print_plain_line("r3");
        sink.note_suppressed_echo_line();
        sink.note_suppressed_echo_line();
        sink.remove_last_lines(1);
        assert_eq!(sink.line_count(), 3, "CLEARLINE 1 折虚拟行，真行不动");
        sink.remove_last_lines(5);
        assert_eq!(sink.line_count(), 0, "余量交真行表截断");
    }

    #[test]
    fn frame_gate_hold_note_write_then_gated_publish_captures() {
        let mut sink = LineBufferConsole::new(80, 100);
        sink.hold_frame();
        sink.print("x");
        sink.new_line();
        assert!(sink.frame_gate().is_dirty());
        let flush = sink.publish_frame_gated();
        assert!(flush.frame_published);
        assert_eq!(flush.revision, 1);
        assert_eq!(sink.frame_snapshot().len(), 1);
        assert_eq!(sink.frame_snapshot()[0].text_of(), "x");
    }

    #[test]
    fn button_generation_stamp_and_current_check() {
        let mut sink = LineBufferConsole::new(80, 100);
        sink.new_button_generation(GenerationInput::new(10, true));
        assert_eq!(sink.button_generation().new_generation_value(), 1);
        let gen = sink.stamp_button_generation();
        assert_eq!(gen, 1);
        assert!(sink.is_current_button_generation("1", &["1".to_string()]));
        assert!(!sink.is_current_button_generation("9", &["1".to_string()]));
        assert!(!sink.is_current_button_generation("1", &[]), "空集不放行");
    }

    #[test]
    fn redraw_none_freezes_published_snapshot_against_clearline_and_partial_reprint() {
        let mut sink = LineBufferConsole::new(80, 100);
        sink.print_line("OLD_MAP");
        sink.print_line("OLD_BOT");
        // 整帧发布后进 REDRAW 0：先把完整旧页抓成定格帧再关闸。
        sink.apply_redraw_gate(0);
        assert!(!sink.frame_gate().is_open());

        // CLEARLINE 删旧页 + 画到一半的半页重印（未画底部按钮）：
        // 活表已变，但 published 必须原样冻结在完整旧页。
        sink.remove_last_lines(2);
        sink.print_line("NEW_MAP_ONLY");
        let snap = sink.frame_snapshot();
        let texts: Vec<String> = snap.iter().map(|l| sink.text_of(l)).collect();
        assert_eq!(texts, vec!["OLD_MAP".to_string(), "OLD_BOT".to_string()]);
        assert_eq!(sink.line_count(), 1, "活表此时确实只有半页 1 行");

        // REDRAW 1 解冻：整份新页一次性进 published。
        sink.print_line("NEW_BOT");
        sink.apply_redraw_gate(1);
        assert!(sink.frame_gate().is_open());
        let after: Vec<String> = sink.frame_snapshot().iter().map(|l| sink.text_of(l)).collect();
        assert_eq!(
            after,
            vec!["NEW_MAP_ONLY".to_string(), "NEW_BOT".to_string()]
        );
    }

    #[test]
    fn redraw_2_force_repaints_once_but_keeps_gate_closed() {
        let mut sink = LineBufferConsole::new(80, 100);
        sink.print_line("FORCE");
        sink.apply_redraw_gate(2);
        assert!(!sink.frame_gate().is_open(), "REDRAW 2 后仍处 None 关闸态");
        assert_eq!(sink.frame_snapshot().len(), 1);
        sink.remove_last_lines(1);
        assert_eq!(sink.frame_snapshot().len(), 1, "REDRAW 2 后活表清空不改定格帧");
    }

    #[test]
    fn input_wait_publish_frame_now_reopens_and_snapshots_full_page() {
        let mut sink = LineBufferConsole::new(80, 100);
        sink.apply_redraw_gate(0);
        sink.print_line("PAGE");
        assert_eq!(sink.frame_snapshot().len(), 0, "冻结段未发半页");
        sink.publish_frame_now();
        assert!(sink.frame_gate().is_open());
        assert_eq!(sink.frame_snapshot().len(), 1);
    }
}

#[cfg(test)]
mod auto_button_tests {
    use super::*;

    #[test]
    fn inline_bracket_options_become_current_generation_buttons() {
        let mut sink = LineBufferConsole::new(120, 100);
        sink.print_line("[0]采用 [1]不采纳 [2]素质变动说明");
        sink.publish_frame_now();
        let snap = sink.frame_snapshot();
        assert_eq!(snap.len(), 1);
        let line = &snap[0];
        let vals: Vec<Option<i64>> = line.buttons.iter().map(|b| b.value.as_i64()).collect();
        assert_eq!(vals, vec![Some(0), Some(1), Some(2)]);
        assert!(line.segments.iter().all(|s| s.kind != SegmentKind::Text));
        assert!(line.buttons.iter().all(|b| b.origin == OptionOrigin::AutoText));
    }

    #[test]
    fn single_bracket_line_keeps_whitespace_form() {
        let mut sink = LineBufferConsole::new(120, 100);
        sink.print_line("[ 61] 魔法DLC(如果要选择种族,建议先行开启)");
        sink.publish_frame_now();
        let snap = sink.frame_snapshot();
        let line = &snap[0];
        assert_eq!(line.buttons.len(), 1);
        assert_eq!(line.buttons[0].value.as_i64(), Some(61));
        assert_eq!(sink.text_of(line), "[ 61] 魔法DLC(如果要选择种族,建议先行开启)");
    }

    #[test]
    fn plain_text_line_has_no_auto_buttons() {
        let mut sink = LineBufferConsole::new(120, 100);
        sink.print_line("普通文本 [abc] 不是数字按钮");
        sink.publish_frame_now();
        let snap = sink.frame_snapshot();
        assert!(snap[0].buttons.is_empty());
    }
}

