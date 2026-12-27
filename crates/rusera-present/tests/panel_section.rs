//! W28-L6：CharaPanel 在 ConsoleFrameComposer 的专属右栏分区（不混入控制台尾行）。

use rusera_present::{
    palam_bar_text, CharaBar, CharaPanelData, CharaPanelFamily, CharaPanelRow, ComposerConfig,
    ConsoleButton, ConsoleFrameComposer, DirtyKind, DisplayState, TextLine,
};
use frame_ir::Frame;

fn sample_panel() -> CharaPanelData {
    CharaPanelData {
        target: 1,
        family: Some(CharaPanelFamily::Palam),
        title: "能力".to_string(),
        rows: vec![CharaPanelRow {
            label: "体力".to_string(),
            value: "100".to_string(),
            bar: Some(CharaBar {
                filled: 80,
                total: 100,
                mark: '█',
            }),
        }],
    }
}

#[test]
fn panel_section_emits_dedicated_runs_and_background() {
    let mut composer = ConsoleFrameComposer::new(ComposerConfig::new(800, 600));
    let state = DisplayState::new();
    let snapshot = state.snapshot();

    let empty = composer.compose(&snapshot);
    assert!(!empty.bytes.is_empty());
    assert_eq!(composer.chara_panels().len(), 0);

    composer.set_chara_panels(vec![sample_panel()]);
    assert_eq!(composer.chara_panels().len(), 1);

    let framed = composer.compose(&snapshot);
    assert!(
        framed.text_runs > empty.text_runs,
        "面板文本 run 应增量：empty={} framed={}",
        empty.text_runs,
        framed.text_runs
    );
    assert!(
        framed.rects > empty.rects,
        "面板背景板应新增 rect：empty={} framed={}",
        empty.rects,
        framed.rects
    );
    // 解码真帧：面板右栏文本必须完整拼出「标题 + 标签 + 条 + 值」，且同一行内
    // 各 run 的 box.x 严格递增（不靠只数 run 个数假绿）。
    let empty_dec = Frame::decode(&empty.bytes).unwrap();
    let framed_dec = Frame::decode(&framed.bytes).unwrap();
    assert!(framed_dec.text_run_count() > empty_dec.text_run_count());
    let panel_runs: Vec<_> = (empty_dec.text_run_count()..framed_dec.text_run_count())
        .map(|i| framed_dec.text_run(i))
        .collect();
    let mut joined = String::new();
    for r in &panel_runs {
        joined.push_str(framed_dec.text_string(*r));
    }
    let expected = format!("能力体力 {} 100", palam_bar_text(80, 100, '█'));
    assert_eq!(
        joined, expected,
        "面板右栏文本必须逐字符等于标题+标签+条+值"
    );
    for pair in panel_runs.windows(2) {
        if (pair[1].box_[1] - pair[0].box_[1]).abs() < 1e-3 {
            assert!(
                pair[1].box_[0] > pair[0].box_[0],
                "同一行面板 run 的 box.x 必须严格递增：{:?} then {:?}",
                pair[0].box_,
                pair[1].box_
            );
        } else {
            assert!(pair[1].box_[1] > pair[0].box_[1], "后续面板行应向下排");
        }
    }

    composer.set_chara_panels(Vec::new());
    assert_eq!(composer.chara_panels().len(), 0);
}

#[test]
fn panel_styled_segments_advance_horizontally_and_clear_bold() {
    let mut composer = ConsoleFrameComposer::new(ComposerConfig::new(800, 600));
    let state = DisplayState::new();
    composer.set_chara_panels(vec![sample_panel()]);
    let frame = composer.compose(state.snapshot());
    let decoded = Frame::decode(&frame.bytes).unwrap();
    let runs: Vec<_> = (0..decoded.text_run_count())
        .map(|i| decoded.text_run(i))
        .collect();
    assert_eq!(
        runs.len(),
        6,
        "title + label + delimiter + bar + delimiter + value"
    );
    // 标题/标签粗体；条与值显式清零粗体，且每个后续 run 的 x 在前一段之后。
    let title_style = decoded.text_style(runs[0].style_id as usize);
    let bar_style = decoded.text_style(runs[3].style_id as usize);
    assert_eq!(title_style.weight, 700);
    assert_eq!(bar_style.weight, 400, "bar span must clear inherited bold");
    for pair in runs.windows(2) {
        if pair[1].box_[1] == pair[0].box_[1] {
            assert!(
                pair[1].box_[0] > pair[0].box_[0],
                "panel runs overlap on same line: {:?} then {:?}",
                pair[0].box_,
                pair[1].box_
            );
        }
    }
}

#[test]
fn button_focus_and_panel_changes_produce_dirty_regions() {
    let cfg = ComposerConfig::new(800, 600);
    let mut composer = ConsoleFrameComposer::new(cfg);
    let mut state = DisplayState::new();
    state.push_text("button");
    state.set_buttons(vec![ConsoleButton {
        label: "button".into(),
        line: 0,
        start_col: 0,
        end_col: 6,
        ..ConsoleButton::default()
    }]);
    let first = composer.compose(state.snapshot());
    assert!(first.text_runs > 0);

    // 文本行未变，只改按钮 pressed/focused。
    let mut buttons = state.snapshot().console.buttons.clone();
    buttons[0].pressed = true;
    buttons[0].focused = true;
    {
        let st = state.snapshot_owned();
        assert_eq!(st.console.lines, vec![TextLine::from_str("button")]);
    }
    assert!(state.set_buttons(buttons));
    let second = composer.compose(state.snapshot());
    assert!(!second.dirty.is_empty());
    assert!(second
        .dirty_regions
        .iter()
        .any(|r| r.kind == DirtyKind::Background));

    // 只改面板也要产生整屏背景脏区（右栏不在 TextLine 比较中）。
    composer.set_chara_panels(vec![sample_panel()]);
    let third = composer.compose(state.snapshot());
    assert!(third
        .dirty_regions
        .iter()
        .any(|r| r.kind == DirtyKind::Background));
    assert!(third.rects > second.rects);
}
