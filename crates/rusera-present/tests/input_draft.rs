//! L14-P3-6：`ConsoleView.input` 行草稿进入真实合成帧（Text / Number / Str）。
//!
//! 断言的是 FrameIR 输出（文本 run 与布局），不依赖 GPU；时间固定不变，证明草稿
//! 出现与输入即时更新不依赖闪烁计时 tick。

use rusera_present::{
    ComposerConfig, ConsoleFrameComposer, ConsoleView, DisplaySnapshot, InputForm, InputKind,
    InputRequest, TextLine,
};
use frame_ir::Frame;

fn snapshot(lines: &[&str], input: Option<InputRequest>, generation: u64) -> DisplaySnapshot {
    DisplaySnapshot {
        generation,
        console: ConsoleView {
            lines: lines.iter().map(|s| TextLine::from_str(s)).collect(),
            input,
            ..ConsoleView::default()
        },
        canvas_width: 320,
        canvas_height: 160,
        now_ms: 0,
        ..DisplaySnapshot::default()
    }
}

fn request(kind: InputKind, draft: &str, has_default: bool, default_int: i64) -> InputRequest {
    InputRequest {
        kind,
        form: InputForm::Value,
        has_default,
        default_int,
        default_str: draft.to_string(),
        ..InputRequest::default()
    }
}

fn texts(frame: &Frame<'_>) -> Vec<String> {
    (0..frame.text_run_count())
        .map(|i| frame.text_string(frame.text_run(i)).to_string())
        .collect()
}

fn compose_one(snap: &DisplaySnapshot) -> rusera_present::ComposedFrame {
    let mut composer = ConsoleFrameComposer::new(ComposerConfig::new(320, 160));
    composer.compose(snap)
}

#[test]
fn text_number_and_str_drafts_render_as_console_line_with_underscore_cursor() {
    // Text（present InputKind::Generic）、Number（Int，原始行缓冲 042 保留前导零）、
    // Str（InputKind::Str，UTF-16 文本）三类草稿都成为真实文本 run，且尾随常亮 `_` 光标。
    let cases = [
        (
            "text",
            request(InputKind::Generic, "hero", true, 0),
            "hero_",
        ),
        ("number", request(InputKind::Int, "042", true, 42), "042_"),
        ("str", request(InputKind::Str, "編集中", true, 0), "編集中_"),
    ];
    for (name, req, expected) in cases {
        let frame = compose_one(&snapshot(&["prompt"], Some(req), 1));
        assert_eq!(
            frame.lines.len(),
            2,
            "{name}: prompt + synthetic draft line"
        );
        assert_eq!(frame.lines[1].line_index, 1, "{name}: synthetic line index");
        let d = Frame::decode(&frame.bytes).expect("decode");
        let runs = texts(&d);
        // L13-P4-7：合成器随帧持有的 FrameMeta 可直接零解析借用，结果与 decode 逐项一致。
        let view = frame.frame();
        assert_eq!(view.header, d.header);
        assert_eq!(frame.frame_meta().header(), d.header);
        assert_eq!(texts(&view), runs);
        assert!(
            runs.iter().any(|t| t == "prompt"),
            "{name}: prompt run {runs:?}"
        );
        assert!(
            runs.iter().any(|t| t == expected),
            "{name}: draft run {expected:?} missing from {runs:?}"
        );
        assert_eq!(runs.iter().filter(|t| t.as_str() == expected).count(), 1);
        assert_eq!(
            frame.text_runs as usize,
            d.text_run_count(),
            "{name}: ComposedFrame report must count draft run"
        );
    }
}

#[test]
fn numeric_line_falls_back_to_default_int_and_empty_draft_still_shows_cursor() {
    // 程序默认值（无原始缓冲）→ 数字行按十进制显示 default_int。
    let numeric_default = request(InputKind::Int, "", true, -7);
    let frame = compose_one(&snapshot(&["N?"], Some(numeric_default), 1));
    let d = Frame::decode(&frame.bytes).unwrap();
    assert!(
        texts(&d).iter().any(|t| t == "-7_"),
        "numeric fallback must render default_int, got {:?}",
        texts(&d)
    );

    // 空草稿 + has_default=false：仍绘制 `_` 光标行，证明正在等待文本输入。
    let empty = request(InputKind::Str, "", false, 0);
    let frame = compose_one(&snapshot(&["name?"], Some(empty), 1));
    let d = Frame::decode(&frame.bytes).unwrap();
    assert!(texts(&d).iter().any(|t| t == "name?"));
    let last = d.text_run(d.text_run_count() - 1);
    assert_eq!(d.text_string(last), "_", "empty draft only shows cursor");
    assert_eq!(frame.text_runs, 2, "prompt + cursor-only draft line");
}

#[test]
fn draft_update_recomposes_at_same_now_ms_and_marks_draft_line_dirty() {
    let mut composer = ConsoleFrameComposer::new(ComposerConfig::new(320, 160));
    let s1 = snapshot(&["prompt"], Some(request(InputKind::Str, "ab", true, 0)), 1);
    let f1 = composer.compose(&s1);
    // 同一 now_ms（0）不眨眼：只改草稿 → 新帧文本变化、草稿槽位脏，不依赖 tick。
    let s2 = snapshot(
        &["prompt"],
        Some(request(InputKind::Str, "abç", true, 0)),
        2,
    );
    let f2 = composer.compose(&s2);
    assert_eq!(f1.now_ms, f2.now_ms);
    assert_ne!(f1.bytes, f2.bytes, "draft edit must change emitted frame");
    assert!(
        f2.dirty.iter().any(|d| d.slot == 1 && d.line_index == 1),
        "only draft line slot should be dirty, got {:?}",
        f2.dirty
    );
    let d2 = Frame::decode(&f2.bytes).unwrap();
    let runs = texts(&d2);
    assert!(
        runs.iter().any(|t| t == "abç_"),
        "updated draft in frame: {runs:?}"
    );
    assert!(!runs.iter().any(|t| t == "ab_"));

    // 输入结束（input=None）：合成草稿行消失，回到仅 prompt 的基线。
    let s3 = snapshot(&["prompt"], None, 3);
    let f3 = composer.compose(&s3);
    assert_eq!(f3.lines.len(), 1);
    let d3 = Frame::decode(&f3.bytes).unwrap();
    assert_eq!(texts(&d3), vec!["prompt".to_string()]);
    assert!(
        f3.dirty.iter().any(|d| d.slot == 1),
        "removed draft slot dirtied"
    );
}

#[test]
fn non_draft_input_forms_keep_frame_byte_identical_to_no_input() {
    for form in [
        InputForm::EnterKey,
        InputForm::AnyKey,
        InputForm::Void,
        InputForm::Button,
        InputForm::PrimitiveMouseKey,
    ] {
        let baseline = compose_one(&snapshot(&["wait"], None, 1));
        let mut req = request(InputKind::Generic, "ignored", true, 0);
        req.form = form;
        let with = compose_one(&snapshot(&["wait"], Some(req), 1));
        assert_eq!(
            baseline.bytes, with.bytes,
            "form {form:?} must not add a console draft line"
        );
        assert_eq!(with.lines.len(), 1);
    }
}

#[test]
fn draft_line_follows_tail_but_respects_fixed_scroll_window() {
    let lines: Vec<String> = (0..10).map(|i| format!("line-{i}")).collect();
    let refs: Vec<&str> = lines.iter().map(|s| s.as_str()).collect();
    let req = request(InputKind::Generic, "draft", true, 0);
    let snap = snapshot(&refs, Some(req.clone()), 1);
    let mut composer = ConsoleFrameComposer::new(ComposerConfig::new(320, 160));
    // cap = 5（(160-16)/28=5）；10 行 + 草稿 → 尾部跟随显示 line-6..line-9 + draft_。
    let f = composer.compose(&snap);
    assert_eq!(f.lines.len(), 5);
    let d = Frame::decode(&f.bytes).unwrap();
    let runs = texts(&d);
    assert_eq!(runs.first().map(String::as_str), Some("line-6"));
    assert_eq!(runs.last().map(String::as_str), Some("draft_"));
    assert_eq!(f.scroll_top, 6);

    // 固定上滚到顶：草稿不在可见窗口就不抢行，仍显示 line-0..line-4。
    let mut scrolled = snap.clone();
    scrolled.console.scroll_state.follow_tail = false;
    scrolled.console.scroll_state.top_line = 0;
    let mut composer2 = ConsoleFrameComposer::new(ComposerConfig::new(320, 160));
    let f2 = composer2.compose(&scrolled);
    let d2 = Frame::decode(&f2.bytes).unwrap();
    let runs2 = texts(&d2);
    assert_eq!(runs2.first().map(String::as_str), Some("line-0"));
    assert_eq!(runs2.last().map(String::as_str), Some("line-4"));
    assert!(!runs2.iter().any(|t| t.contains("draft_")));
}
