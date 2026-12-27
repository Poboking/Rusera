//! 显示模型（会话泵的输出侧）与宿主事件。
//!
//! 本模块只认 `rusera_present` 的模型类型；内核控制台块先被归一成
//! [`ConsoleChunkView`] / [`StyledConsoleChunk`]（FFI 回放、golden 回放与 Rust 直连
//! 共用），统一经 [`apply_console_chunk`] 喂进 `rusera_present::DisplayState` 唯一累加器。
//! `generation` 在可见内容或等待态变化时单调递增；`pending_present` = 代次仍待呈现。

use rusera_present::{DisplayState, StyleRun};
use rusera_vm_exec::{ConsoleChunk as VmConsoleChunk, PrintKind};

/// 归一化控制台块（`seq` 为内核控制台序号；`newline = true` 时 `units` 为空）。
/// `fore`/`back` = 该块颜色 delta；`0` = 未设（继承行/默认），已设为不透明 ARGB。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleChunkView {
    pub seq: u64,
    pub newline: bool,
    pub units: Vec<u16>,
    pub fore: u32,
    pub back: u32,
    /// 行对齐快照（0=左 / 1=中 / 2=右）；缺省 0 保持旧行为。
    pub alignment: i32,
}

/// exec `ConsoleChunk` 的 `Option<(r,g,b)>` → `ConsoleChunkView` 打包色：
/// `None`（未设/继承默认）= `0`；`Some` = `0xFF` 不透明 ARGB（present `color::UNSET` 同口径）。
pub(crate) fn pack_rgb(c: Option<(u8, u8, u8)>) -> u32 {
    match c {
        Some((r, g, b)) => 0xFF00_0000 | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32),
        None => 0,
    }
}

/// 控制台块的只读归一化视图（[`apply_console_chunk`] 的输入抽象）。
///
/// 旧 [`ConsoleChunkView`] 只带 fore/back（parity / parity_native 回放路径，
/// 样式三字段走默认「未设」）；生产直连路径用 [`StyledConsoleChunk`] 携带
/// text_bg/font_style/font_face。两条路径共用同一个 `apply_console_chunk` 累积入口。
pub trait ConsoleChunkLike {
    fn seq(&self) -> u64;
    fn newline(&self) -> bool;
    fn units(&self) -> &[u16];
    fn fore(&self) -> u32;
    fn back(&self) -> u32;
    /// 正文衬底 `(rgb, opacity 百分比)`；`None` = 未启用。
    fn text_bg(&self) -> Option<(i64, i64)> {
        None
    }
    /// 字体样式位掩码（1 粗 / 2 斜 / 4 删除线 / 8 下划线）。
    fn font_style(&self) -> i32 {
        0
    }
    /// 字体名（UTF-16；空 = 宿主默认字体）。
    fn font_face(&self) -> &[u16] {
        &[]
    }
    /// 行对齐（0=左 / 1=中 / 2=右）；缺省 0。
    fn alignment(&self) -> i32 {
        0
    }
}

impl ConsoleChunkLike for ConsoleChunkView {
    fn seq(&self) -> u64 {
        self.seq
    }
    fn newline(&self) -> bool {
        self.newline
    }
    fn units(&self) -> &[u16] {
        &self.units
    }
    fn fore(&self) -> u32 {
        self.fore
    }
    fn back(&self) -> u32 {
        self.back
    }
    fn alignment(&self) -> i32 {
        self.alignment
    }
}

/// 带完整样式快照的控制台块（纵切）：在 [`ConsoleChunkView`] 五字段之上补
/// `text_bg` / `font_style` / `font_face`，与 exec `ConsoleChunk` 五样式字段一一对应。
///
/// `ConsoleChunkView` 字面量构造点（`tests/parity.rs`、`tests/parity_native.rs`）保持不变；
/// 带完整样式快照的消费路径（wire 映射 / 测试回放）用本类型。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StyledConsoleChunk {
    pub seq: u64,
    pub newline: bool,
    pub units: Vec<u16>,
    pub fore: u32,
    pub back: u32,
    pub text_bg: Option<(i64, i64)>,
    pub font_style: i32,
    pub font_face: Vec<u16>,
    pub alignment: i32,
}

impl ConsoleChunkLike for StyledConsoleChunk {
    fn seq(&self) -> u64 {
        self.seq
    }
    fn newline(&self) -> bool {
        self.newline
    }
    fn units(&self) -> &[u16] {
        &self.units
    }
    fn fore(&self) -> u32 {
        self.fore
    }
    fn back(&self) -> u32 {
        self.back
    }
    fn text_bg(&self) -> Option<(i64, i64)> {
        self.text_bg
    }
    fn font_style(&self) -> i32 {
        self.font_style
    }
    fn font_face(&self) -> &[u16] {
        &self.font_face
    }
    fn alignment(&self) -> i32 {
        self.alignment
    }
}

impl ConsoleChunkLike for VmConsoleChunk {
    fn seq(&self) -> u64 {
        self.seq
    }

    fn newline(&self) -> bool {
        self.kind == PrintKind::Newline
    }

    fn units(&self) -> &[u16] {
        match self.kind {
            PrintKind::Text => self.text.units(),
            PrintKind::Newline => &[],
        }
    }

    fn fore(&self) -> u32 {
        pack_rgb(self.fore)
    }

    fn back(&self) -> u32 {
        pack_rgb(self.back)
    }

    fn text_bg(&self) -> Option<(i64, i64)> {
        self.text_bg
    }

    fn font_style(&self) -> i32 {
        self.font_style
    }

    fn font_face(&self) -> &[u16] {
        self.font_face.units()
    }

    fn alignment(&self) -> i32 {
        self.alignment
    }
}

/// `TEXT_BGC` 衬底 `(rgb, opacity 百分比)` → ARGB；opacity 钳到 `0..=100` 折算 alpha。
///
/// 与 `NativeSession` 旧内联实现同口径（提取为共享 helper，避免两套）。
/// 衬底不透明度域 = 百分比 0..100（Kotlin `GraphicsSink.kt:224-227` 引 `specs/isa.yaml`
/// TEXT_BGC_ON 条；core 只原样转发两整数，折算归渲染侧）。desktop 投影按线性折算为
/// 0..255 alpha（clamp 后 `*255/100`）；蛇版 fork C# 的实机折算口径待 fork-src 就位复核。
pub(crate) fn text_bg_argb(rgb: i64, opacity: i64) -> u32 {
    let clamped = opacity.clamp(0, 100);
    let alpha = ((clamped * 255) / 100) as u32;
    (alpha << 24) | ((rgb & 0x00FF_FFFF) as u32)
}

/// 字体名（UTF-16）→ present/frame-ir 字体句柄（FNV-1a）；空名 = `0`（合成器基础字体）。
///
/// 语料里的 `FONTFACE` 可能写的是旧别名（`ＭＳ ゴシック`/`MS Gothic`/`黑体`…）：
/// 先经 [`crate::fonts::resolve_family_alias`] 折到九族登记名再取句柄，否则同一字体
/// 会拿到两个不同 `font_id`，字形落空。折叠只改名字，不新增族。
pub(crate) fn font_id_for_face(face_units: &[u16]) -> u32 {
    if face_units.is_empty() {
        0
    } else {
        let raw = String::from_utf16_lossy(face_units);
        frame_ir::font_id(crate::fonts::resolve_family_alias(&raw))
    }
}

/// 归一化块样式字段 → [`StyleRun`] 四元组 `(fg, bg, mask, font_id)`。
///
/// 口径与 `NativeSession::sync` 逐块消费一致：
/// - `fg` 已是不透明 ARGB（[`pack_rgb`]），`0` = 未设；
/// - 衬底 `text_bg` 优先于 `back`（TEXT_BGC 覆盖 SETBGCOLOR 通道）；
/// - `mask` 取 `font_style` 低 8 位（1 粗 / 2 斜 / 4 删 / 8 下划线，对齐 present `style_mask`）；
/// - `font_id` 由 `font_face` 名 FNV 派生，空名 = `0`。
pub(crate) fn resolve_chunk_style(
    fore: u32,
    back: u32,
    text_bg: Option<(i64, i64)>,
    font_style: i32,
    font_face: &[u16],
) -> (u32, u32, u8, u32) {
    let bg = text_bg
        .map(|(rgb, opacity)| text_bg_argb(rgb, opacity))
        .unwrap_or(back);
    let mask = (font_style as u32 & 0xFF) as u8;
    let font_id = font_id_for_face(font_face);
    (fore, bg, mask, font_id)
}

/// 该块是否携带任一可见样式（前景 / 背景 / 衬底 / 字体位 / 字体名）。
pub(crate) fn chunk_has_style(
    fore: u32,
    back: u32,
    text_bg: Option<(i64, i64)>,
    font_style: i32,
    font_face: &[u16],
) -> bool {
    fore != 0 || back != 0 || text_bg.is_some() || font_style != 0 || !font_face.is_empty()
}

/// 把一条已归一控制台块写入唯一生产累加器 `DisplayState`。
///
/// 生产会话、FFI/golden 回放、wire 样式测试都走这一入口；不再维护第二套 lines/buttons/
/// wait_state 累加器。返回本次是否真实改变可见显示（空 Text 块不改变、不涨代次）。
pub fn apply_console_chunk<T: ConsoleChunkLike + ?Sized>(
    display: &mut DisplayState,
    chunk: &T,
) -> bool {
    if chunk.newline() {
        return display.newline();
    }
    let units = chunk.units();
    if units.is_empty() {
        return false;
    }
    let (fg, bg, mask, font_id) = resolve_chunk_style(
        chunk.fore(),
        chunk.back(),
        chunk.text_bg(),
        chunk.font_style(),
        chunk.font_face(),
    );
    if chunk_has_style(
        chunk.fore(),
        chunk.back(),
        chunk.text_bg(),
        chunk.font_style(),
        chunk.font_face(),
    ) {
        let run = StyleRun::explicit(0, 0, fg, bg, mask, font_id);
        display.push_styled_units_aligned(units, run, chunk.alignment())
    } else {
        display.push_units_aligned(units, chunk.alignment())
    }
}

/// 批量回放控制台块到 `DisplayState`；返回是否至少一块产生可见变化。
pub fn apply_console_chunks<'a, I, T>(display: &mut DisplayState, chunks: I) -> bool
where
    I: IntoIterator<Item = &'a T>,
    T: ConsoleChunkLike + 'a,
{
    let mut changed = false;
    for chunk in chunks {
        changed |= apply_console_chunk(display, chunk);
    }
    changed
}

/// 输入请求类型（与 present `InputKind` 同形，供宿主事件精确区分数值/文本等待）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputKind {
    Generic,
    Int,
    Str,
}

impl From<rusera_present::InputKind> for InputKind {
    fn from(kind: rusera_present::InputKind) -> Self {
        match kind {
            rusera_present::InputKind::Generic => Self::Generic,
            rusera_present::InputKind::Int => Self::Int,
            rusera_present::InputKind::Str => Self::Str,
        }
    }
}

/// 宿主事件（契约 §2.5.3 的 M6 事件子集；纯 Rust 值，不依赖 wire 编码）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionEvent {
    /// 新控制台块（`seq` = 该块的内核序号）。
    ConsoleUpdated { seq: u64 },
    /// 屏幕可能需要重画（`generation` = 新代次）。
    Present { generation: u64, urgent: bool },
    /// 内核等待输入。
    InputRequested { kind: InputKind },
    /// 内核等待时间点（宿主在 `until_ms` 之后调 `resume`）。
    AwaitingTime { until_ms: u64 },
    /// 顶层函数返回。
    ScriptFinished { has_value: bool, int: i64 },
    /// 宿主侧日志（abort/OOM 等）。
    Log { message: String },
}

impl SessionEvent {
    /// 事件标签名（报告/调试用）。
    pub fn tag(&self) -> &'static str {
        match self {
            SessionEvent::ConsoleUpdated { .. } => "ConsoleUpdated",
            SessionEvent::Present { .. } => "Present",
            SessionEvent::InputRequested { .. } => "InputRequested",
            SessionEvent::AwaitingTime { .. } => "AwaitingTime",
            SessionEvent::ScriptFinished { .. } => "ScriptFinished",
            SessionEvent::Log { .. } => "Log",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusera_present::{ButtonValue, ConsoleButton, WaitState};

    fn view(seq: u64, newline: bool, text: &str, fore: u32, back: u32) -> ConsoleChunkView {
        ConsoleChunkView {
            seq,
            newline,
            units: text.encode_utf16().collect(),
            fore,
            back,
            alignment: 0,
        }
    }

    #[test]
    fn colored_chunk_registers_style_run_default_chunk_inherits() {
        let mut m = DisplayState::new();
        let fg = 0xFF_1122_33;
        assert!(apply_console_chunks(
            &mut m,
            &[view(0, false, "ab", fg, 0), view(1, false, "cd", 0, 0)]
        ));
        let snap = m.snapshot();
        let line = &snap.console.lines[0];
        assert_eq!(line.text(), "abcd");
        assert_eq!(line.style_runs.len(), 1, "仅带色段登记一条 run");
        let r = &line.style_runs[0];
        assert_eq!((r.at, r.len), (0, 2));
        assert_eq!(r.color, fg);
        assert_eq!(r.bg, 0);
    }

    #[test]
    fn zero_color_chunks_leave_style_runs_empty() {
        let mut m = DisplayState::new();
        assert!(apply_console_chunks(
            &mut m,
            &[view(0, false, "x", 0, 0), view(1, true, "", 0, 0)]
        ));
        assert!(m
            .snapshot()
            .console
            .lines
            .iter()
            .all(|line| line.style_runs.is_empty()));
    }

    #[test]
    fn styled_chunk_consumes_text_bg_mask_font_face() {
        let mut m = DisplayState::new();
        let face = "Saitamaar".encode_utf16().collect::<Vec<_>>();
        let chunk = StyledConsoleChunk {
            seq: 0,
            newline: false,
            units: "ab".encode_utf16().collect(),
            fore: 0xFF_1122_33,
            back: 0,
            text_bg: Some((0x00_3366_99, 50)),
            font_style: 0b1011, // 粗体 | 斜体 | 下划线（1|2|8）
            font_face: face,
            alignment: 0,
        };
        assert!(apply_console_chunk(&mut m, &chunk));
        let snap = m.snapshot();
        let line = &snap.console.lines[0];
        assert_eq!(line.text(), "ab");
        assert_eq!(line.style_runs.len(), 1);
        let r = &line.style_runs[0];
        assert_eq!((r.at, r.len), (0, 2));
        assert_eq!(r.color, 0xFF_1122_33);
        // text_bg 优先于 back；50% opacity 线性折算 alpha = 127（0x7F）。
        assert_eq!(r.bg, 0x7F_3366_99);
        assert_eq!(r.style_mask, 0b1011);
        assert_eq!(r.font_id, frame_ir::font_id("Saitamaar"));
    }

    #[test]
    fn alignment_freezes_on_first_chunk_continuation_keeps_it() {
        let mut m = DisplayState::new();
        let center = StyledConsoleChunk {
            seq: 0,
            newline: false,
            units: "abc".encode_utf16().collect(),
            fore: 0,
            back: 0,
            text_bg: None,
            font_style: 0,
            font_face: Vec::new(),
            alignment: 1,
        };
        // 续写块对齐回落到左：首块冻结的居中不得被覆写。
        let tail_left = StyledConsoleChunk {
            seq: 1,
            newline: false,
            units: "d".encode_utf16().collect(),
            fore: 0,
            back: 0,
            text_bg: None,
            font_style: 0,
            font_face: Vec::new(),
            alignment: 0,
        };
        assert!(apply_console_chunks(&mut m, &[center, tail_left]));
        assert_eq!(m.snapshot().console.lines[0].text(), "abcd");
        assert_eq!(m.snapshot().console.lines[0].alignment, 1);
    }

    #[test]
    fn resolve_chunk_style_text_bg_overrides_back_and_mask_low_byte() {
        let (fg, bg, mask, font_id) = resolve_chunk_style(
            0xFF_0000_01,
            0xFF_0000_02,
            Some((0x123456, 100)),
            0x1FF,
            &[],
        );
        assert_eq!(fg, 0xFF_0000_01);
        assert_eq!(bg, 0xFF_123456, "text_bg 100% 不透明且覆盖 back");
        assert_eq!(mask, 0xFF, "mask 取 font_style 低 8 位");
        assert_eq!(font_id, 0);
        // 无 text_bg 时回退 back。
        let (_, bg2, _, _) = resolve_chunk_style(0, 0xFF_AABB_CC, None, 0, &[]);
        assert_eq!(bg2, 0xFF_AABB_CC);
    }

    #[test]
    fn newline_starts_fresh_line_colored_chunk_on_new_line() {
        let mut m = DisplayState::new();
        let fg = 0xFF_0000_FF;
        assert!(apply_console_chunks(
            &mut m,
            &[
                view(0, false, "ab", 0, 0),
                view(1, true, "", 0, 0),
                view(2, false, "cd", fg, 0),
            ]
        ));
        let snap = m.snapshot();
        assert_eq!(snap.console.lines.len(), 2);
        assert!(snap.console.lines[0].style_runs.is_empty());
        let l1 = &snap.console.lines[1];
        assert_eq!(l1.text(), "cd");
        assert_eq!(l1.style_runs.len(), 1);
        assert_eq!(l1.style_runs[0].color, fg);
    }

    fn button(label: &str, value: i64, line: u32, start: u32, end: u32) -> ConsoleButton {
        ConsoleButton {
            value: ButtonValue::Int(value),
            label: label.to_string(),
            line,
            start_col: start,
            end_col: end,
            group_id: -1,
            color: 0,
            focused: false,
            pressed: false,
            image_box: None,
            image_blob: None,
        }
    }

    #[test]
    fn buttons_empty_by_default_and_project_to_snapshot() {
        let mut m = DisplayState::new();
        assert!(m.snapshot().console.buttons.is_empty());

        let btns = vec![button("前进", 1, 0, 0, 2), button("后退", 2, 0, 2, 4)];
        let changed = m.set_buttons(btns.clone());
        assert!(changed, "首次写表应视为变化");
        assert_eq!(m.snapshot().console.buttons, btns);

        let same = m.set_buttons(btns);
        assert!(!same, "整表等值替换不算变化");
    }

    #[test]
    fn shared_adapter_preserves_display_state_generation_semantics() {
        let mut state = DisplayState::new();
        let initial = state.snapshot().generation;
        assert!(!apply_console_chunk(&mut state, &view(0, false, "", 0, 0)));
        assert_eq!(
            state.snapshot().generation,
            initial,
            "empty text is not a visible mutation"
        );
        assert!(apply_console_chunk(&mut state, &view(1, false, "x", 0, 0)));
        let after_text = state.snapshot().generation;
        assert!(after_text > initial);
        assert!(!state.set_wait_state(WaitState::Idle));
        assert_eq!(
            state.snapshot().generation,
            after_text,
            "same wait state must not bump"
        );
        assert!(state.set_wait_state(WaitState::Returned));
        assert!(state.mark_presented(state.snapshot().generation));
        assert!(!state.pending_present());
    }
}
