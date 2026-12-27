//! rusera-present 定向单测：模型 / 合成器 / 脏矩形 / trait 边界。

use rusera_present::*;
use frame_ir::Frame;

fn snapshot_with(lines: &[&str], generation: u64) -> DisplaySnapshot {
    let mut s = DisplaySnapshot {
        generation,
        ..DisplaySnapshot::default()
    };
    s.console.lines = lines.iter().map(|l| TextLine::from_str(l)).collect();
    s.console.wait_state = WaitState::Running;
    s
}

fn cfg() -> ComposerConfig {
    ComposerConfig::new(320, 160) // 8px 边距、28px 行高 → 5 行容量
}

#[test]
fn text_line_utf16_roundtrip_and_style_runs() {
    let mut line = TextLine::from_str("abc");
    assert_eq!(line.text(), "abc");
    assert_eq!(line.len_units(), 3);
    line.push_units(&[0xD83D, 0xDE00]); // U+1F600 代理对
    line.style_runs.push(StyleRun::color(3, 0xFFFF0000));
    assert_eq!(line.len_units(), 5);
    assert_eq!(line.text(), "abc😀");
    assert_eq!(line.style_runs[0].kind, style_kind::COLOR);
    assert!(TextLine::new().is_empty());
}

#[test]
fn config_capacity_and_defaults() {
    let c = cfg();
    assert_eq!(c.visible_line_capacity(), 5); // (160-16)/28 = 5.14
    let tiny = ComposerConfig::new(100, 8);
    assert_eq!(tiny.visible_line_capacity(), 0);
    let d = ComposerConfig::new(2400, 1350);
    assert_eq!(d.font_family, "Saitamaar");
    assert_eq!(d.font_size_px, 24.0);
}

#[test]
fn compose_produces_decodable_v5_frame_with_expected_runs() {
    let mut composer = ConsoleFrameComposer::new(cfg());
    let snap = snapshot_with(&["one", "two", "three"], 7);
    let frame = composer.compose(&snap);
    assert_eq!(frame.generation, 7);
    assert_eq!(frame.text_runs, 3);
    assert_eq!(frame.scroll_top, 0);
    assert_eq!(frame.lines.len(), 3);
    // 行盒：x = margin_x, y = margin_y + slot*line_height
    assert_eq!(frame.lines[0].rect, [8.0, 8.0, 304.0, 28.0]);
    assert_eq!(frame.lines[1].rect, [8.0, 36.0, 304.0, 28.0]);
    assert_eq!(frame.lines[2].line_index, 2);

    let decoded = Frame::decode(&frame.bytes).expect("composed frame must decode as FrameIR");
    assert_eq!(decoded.header.version, 5);
    assert_eq!(decoded.header.generation, 7);
    assert_eq!(decoded.header.screen_key, cfg().screen_key);
    assert_eq!(
        (decoded.header.canvas_w, decoded.header.canvas_h),
        (320, 160)
    );
    assert_eq!(decoded.header.bg_color, 0xFF00_0000);
    assert_eq!(decoded.text_style_count(), 1);
    assert_eq!(decoded.text_run_count(), 3);
    let st = decoded.text_style(0);
    assert_eq!(st.font_id, frame_ir::font_id("Saitamaar"));
    assert_eq!(st.size_q, 24 * 16);
    assert_eq!(st.line_height_q, 28 * 16);
    assert_eq!(st.weight, 400);
    assert_eq!(st.align, 0);
    assert_eq!(st.wrap, 0);

    let expected = ["one", "two", "three"];
    for (i, want) in expected.iter().enumerate() {
        let run = decoded.text_run(i);
        assert_eq!(decoded.text_string(run), *want, "run {i} text");
        assert_eq!(run.style_id, 0);
        assert_eq!(run.color_argb, 0xFFFF_FFFF);
        assert_eq!(run.flags, 0, "pre-wrapped line run must not set WRAP");
        assert_eq!(run.box_, frame.lines[i].rect);
    }
    // 第一帧：全部可视行脏。
    assert_eq!(frame.dirty.len(), 3);
    assert_eq!(frame.dirty[2].slot, 2);
    assert_eq!(frame.dirty[2].line_index, 2);
}

#[test]
fn compose_center_right_shift_left_edge_and_left_stays_put() {
    let mut composer = ConsoleFrameComposer::new(cfg());
    let mk = |align: u8| {
        let mut l = TextLine::from_str("ab");
        l.alignment = align;
        l
    };
    let mut snap = DisplaySnapshot {
        generation: 1,
        ..DisplaySnapshot::default()
    };
    snap.console.wait_state = WaitState::Running;
    snap.console.lines = vec![mk(0), mk(1), mk(2)];
    let frame = composer.compose(&snap);
    assert_eq!(frame.text_runs, 3);
    let decoded = Frame::decode(&frame.bytes).expect("composed frame must decode");
    let x: Vec<f32> = (0..3).map(|i| decoded.text_run(i).box_[0]).collect();
    assert_eq!(x[0], 8.0, "左对齐起点 = 左边距");
    assert!(x[1] > 8.0, "居中起点右移");
    assert!(x[2] > x[1], "靠右起点在居中之后");
    assert!(x.iter().all(|&v| v >= 8.0), "偏移不得把行首推出左边界");
}

#[test]
fn display_state_aligned_freezes_on_first_chunk_continuation_keeps_it() {
    let mut st = DisplayState::new();
    // 首块居中，续写块对齐回落左：冻结值不得被覆写。
    st.push_units_aligned("ab".encode_utf16().collect::<Vec<u16>>().as_slice(), 1);
    st.push_units_aligned("cd".encode_utf16().collect::<Vec<u16>>().as_slice(), 0);
    let line = &st.snapshot().console.lines[0];
    assert_eq!(line.text(), "abcd");
    assert_eq!(line.alignment, 1);

    // 带样式续写同样冻结首块对齐。
    let mut st2 = DisplayState::new();
    st2.push_styled_aligned("x", StyleRun::color(0, 0xFFFF0000), 2);
    assert_eq!(st2.snapshot().console.lines[0].alignment, 2);

    // 未带对齐的普通续写保持左对齐缺省。
    let mut st3 = DisplayState::new();
    st3.push_text("plain");
    assert_eq!(st3.snapshot().console.lines[0].alignment, 0);
}

#[test]
fn dirty_lines_track_only_changed_slots() {
    let mut composer = ConsoleFrameComposer::new(cfg());
    let snap = snapshot_with(&["aa", "bb", "cc"], 1);
    let f1 = composer.compose(&snap);
    assert_eq!(f1.dirty.len(), 3);

    // 同一快照（generation 变但内容未变）：不脏。
    let mut snap2 = snap.clone();
    snap2.generation = 2;
    let f2 = composer.compose(&snap2);
    assert!(
        f2.dirty.is_empty(),
        "unchanged content must yield no dirty lines"
    );
    assert_eq!(f2.generation, 2);
    assert_ne!(
        f1.content_hash(),
        f2.content_hash(),
        "generation is in frame header"
    );

    // 改中间一行：只脏槽位 1。
    let mut snap3 = snap2.clone();
    snap3.console.lines[1] = TextLine::from_str("bb!");
    snap3.generation = 3;
    let f3 = composer.compose(&snap3);
    assert_eq!(f3.dirty.len(), 1);
    assert_eq!(f3.dirty[0].slot, 1);
    assert_eq!(f3.dirty[0].line_index, 1);
    assert_eq!(f3.dirty[0].rect, [8.0, 36.0, 304.0, 28.0]);

    // 追加第 4 行：只有新槽位 3 脏。
    let mut snap4 = snap3.clone();
    snap4.console.lines.push(TextLine::from_str("dd"));
    snap4.generation = 4;
    let f4 = composer.compose(&snap4);
    assert_eq!(f4.dirty.len(), 1);
    assert_eq!(f4.dirty[0].slot, 3);
    assert_eq!(f4.dirty[0].line_index, 3);
}

#[test]
fn tail_follow_window_scrolls_with_overflow() {
    let mut composer = ConsoleFrameComposer::new(cfg()); // 容量 5
    let snap = snapshot_with(&["0", "1", "2", "3", "4", "5", "6"], 9);
    let f = composer.compose(&snap);
    assert_eq!(f.text_runs, 5);
    assert_eq!(f.scroll_top, 2);
    assert_eq!(f.lines[0].line_index, 2);
    assert_eq!(f.lines[4].line_index, 6);
    let d = Frame::decode(&f.bytes).unwrap();
    assert_eq!(d.text_string(d.text_run(0)), "2");
    assert_eq!(d.text_string(d.text_run(4)), "6");

    // 再追加一行：每个槽位内容都变了 → 5 条脏矩形。
    let mut snap2 = snap.clone();
    snap2.console.lines.push(TextLine::from_str("7"));
    snap2.generation = 10;
    let f2 = composer.compose(&snap2);
    assert_eq!(f2.scroll_top, 3);
    assert_eq!(f2.dirty.len(), 5);
    assert!(f2.dirty.iter().enumerate().all(|(i, d)| d.slot == i));
}

#[test]
fn empty_snapshot_composes_background_only_frame() {
    let mut composer = ConsoleFrameComposer::new(cfg());
    let f = composer.compose(&DisplaySnapshot::empty());
    let d = Frame::decode(&f.bytes).unwrap();
    assert_eq!(f.text_runs, 0);
    assert_eq!(d.text_run_count(), 0);
    assert_eq!(d.header.generation, 0);
    assert!(f.dirty.is_empty());
    // 极小画布（容量 0）不产出任何 run。
    let mut tiny = ConsoleFrameComposer::new(ComposerConfig::new(64, 8));
    let ft = tiny.compose(&snapshot_with(&["x"], 1));
    assert_eq!(ft.text_runs, 0);
    assert_eq!(Frame::decode(&ft.bytes).unwrap().text_run_count(), 0);
}

#[test]
fn compose_is_deterministic_across_composers_and_snapshots_are_isolated() {
    let snap = snapshot_with(&["det", "erministic"], 42);
    let mut a = ConsoleFrameComposer::new(cfg());
    let mut b = ConsoleFrameComposer::new(cfg());
    let fa = a.compose(&snap);
    let fb = b.compose(&snap);
    assert_eq!(fa.bytes, fb.bytes);
    assert_eq!(fa.content_hash(), fb.content_hash());
    assert_eq!(fa.dirty, fb.dirty);
    assert_eq!(a.frames(), 1);
    assert_eq!(b.frames(), 1);
    a.reset();
    let fc = a.compose(&snap);
    assert_eq!(
        fc.dirty.len(),
        2,
        "reset must make next compose fully dirty"
    );
}

struct FakeSource(DisplaySnapshot);
impl DisplaySource for FakeSource {
    fn generation(&self) -> u64 {
        self.0.generation
    }
    fn snapshot(&self) -> DisplaySnapshot {
        self.0.clone()
    }
}

struct RecordingPresenter {
    seen: Vec<(u64, u64, usize)>,
}
impl Presenter for RecordingPresenter {
    fn name(&self) -> &str {
        "recording"
    }
    fn present(
        &mut self,
        frame: &ComposedFrame,
        capture: bool,
    ) -> Result<PresentOutcome, PresentError> {
        self.seen
            .push((frame.generation, frame.content_hash(), frame.dirty.len()));
        Ok(PresentOutcome {
            stats: PresentStats {
                generation: frame.generation,
                lines: frame.text_runs as u32,
                text_runs: frame.text_runs as u32,
                dirty: frame.dirty.len() as u32,
                submitted: true,
                ..PresentStats::default()
            },
            capture: if capture {
                Some(CapturedImage {
                    width: 1,
                    height: 1,
                    rgba: vec![0, 0, 0, 255],
                })
            } else {
                None
            },
        })
    }
}

#[test]
fn display_source_composer_and_presenter_traits_decouple_ends() {
    let src = FakeSource(snapshot_with(&["hello"], 3));
    assert_eq!(src.generation(), 3);
    let mut composer = ConsoleFrameComposer::new(cfg());
    let frame = composer.compose(&src.snapshot());
    let mut presenter = RecordingPresenter { seen: Vec::new() };
    let out = presenter.present(&frame, true).unwrap();
    assert_eq!(out.stats.generation, 3);
    assert_eq!(out.stats.lines, 1);
    assert!(out.capture.is_some());
    assert_eq!(presenter.seen, vec![(3, frame.content_hash(), 1)]);

    let mut tracker = GenerationTracker::new();
    // plan() 是唯一裁决口：首帧 Present → 同代次再问 Skipped → 换代且有脏行 Present。
    assert!(tracker.plan(&frame).is_present());
    assert!(
        !tracker.plan(&frame).is_present(),
        "same generation is skipped"
    );
    assert_eq!(tracker.dirty().len(), 1);
    assert_eq!(tracker.presented_generation(), Some(3));
    let next = composer.compose(&snapshot_with(&["hello", "world"], 4));
    let event = tracker.plan(&next);
    assert!(
        event.is_present(),
        "new generation with visible changes presents"
    );
    assert_eq!(tracker.presented_generation(), Some(4));
    assert!(!tracker.dirty().is_empty());
}

#[test]
fn retirement_gates_keep_production_c_abi_alive() {
    // 三条件未全达：不得提前删生产 C ABI / JNA。
    assert!(
        !retirement_ready(),
        "gates must stay open until all three met"
    );
    let map: std::collections::HashMap<&str, bool> = RETIREMENT_GATES.into_iter().collect();
    assert_eq!(map["dual-path-equivalent"], true);
    assert_eq!(map["rust-desktop-default"], false);
    assert_eq!(map["android-thin-shell-switched"], false);
}
