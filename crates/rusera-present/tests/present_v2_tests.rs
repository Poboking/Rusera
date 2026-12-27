//! rusera-present B2/B3 定向单测：颜色/样式/等待态/输入/按钮/gfx/状态机/
//! 文本切段/光标闪烁/图形 quad/脏区/跳过 present。

use std::collections::HashMap;

use rusera_present::*;
use frame_ir::Frame;

fn cfg() -> ComposerConfig {
    ComposerConfig::new(320, 160) // 8px 边距、28px 行高 → 5 行容量；font 24 → 半角 12
}

fn snap_lines(lines: &[&str], generation: u64) -> DisplaySnapshot {
    let mut s = DisplaySnapshot {
        generation,
        ..DisplaySnapshot::default()
    };
    s.console.lines = lines.iter().map(|l| TextLine::from_str(l)).collect();
    s
}

// ---------- 模型 ----------

/// 固有入口（desktop 现状）与 `&mut dyn Composer` 多态入口共用同一实现：首帧、reset 后
/// 再合成、config 读数必须完全一致（兼容层不允许成为第二份逻辑）。
#[test]
fn inherent_and_trait_composer_paths_share_single_impl() {
    let snap = snap_lines(&["alpha", "beta"], 7);
    let mut direct = ConsoleFrameComposer::new(cfg());
    let mut poly = ConsoleFrameComposer::new(cfg());

    let a = direct.compose(&snap);
    let b = (&mut poly as &mut dyn Composer).compose(&snap);
    assert_eq!(a.bytes, b.bytes, "first frame must be byte-identical");

    let a = direct.compose_at(&snap, 1234);
    let b = (&mut poly as &mut dyn Composer).compose_at(&snap, 1234);
    assert_eq!(
        a.bytes, b.bytes,
        "external-clock frame must be byte-identical"
    );

    assert_eq!(
        direct.config().canvas_width,
        (&poly as &dyn Composer).config().canvas_width
    );
    assert_eq!(
        direct.config().line_height_px,
        (&poly as &dyn Composer).config().line_height_px
    );

    direct.reset();
    (&mut poly as &mut dyn Composer).reset();
    let a = direct.compose(&snap);
    let b = (&mut poly as &mut dyn Composer).compose(&snap);
    assert_eq!(a.bytes, b.bytes, "reset through either path must match");
}

#[test]
fn color_encoding_and_sentinels() {
    assert_eq!(color::UNSET, 0);
    assert!(!color::is_set(color::UNSET));
    assert!(color::is_set(color::DEFAULT_FORE));
    assert_eq!(color::opaque(0x12_3456), 0xFF12_3456);
    assert_eq!(color::opaque(0xAA_123456), 0xFF12_3456);
    assert_eq!(color::from_rgb(192, 192, 192), color::DEFAULT_FORE);
    assert_eq!(color::rgb24(0xFF12_3456), 0x12_3456);
    assert_eq!(color::alpha(0xFF12_3456), 0xFF);
    assert!(color::is_opaque(color::DEFAULT_BACK));
    // UNSET 的 alpha 为 0：不是任何 opaque() 能产出的颜色。
    assert!(!color::is_opaque(color::UNSET));
}

#[test]
fn style_run_span_fields_and_end() {
    let s = StyleRun::span(2, 3, 0xFFFF0000, 0xFF0000FF, style_mask::BOLD, 9)
        .with_mask(style_mask::BOLD | style_mask::UNDERLINE)
        .with_font(11)
        .with_bg(0xFF010203);
    assert_eq!(s.kind, style_kind::COLOR);
    assert_eq!(s.at, 2);
    assert_eq!(s.len, 3);
    assert_eq!(s.end(), Some(5));
    assert_eq!(s.style_mask, style_mask::BOLD | style_mask::UNDERLINE);
    assert_eq!(s.font_id, 11);
    assert_eq!(s.bg, 0xFF01_0203);

    let tail = StyleRun::color(4, 0xFF00FF00);
    assert_eq!(tail.end(), None, "len=0 是尾部片段");
    assert_eq!(tail.color, 0xFF00_FF00);
    assert_eq!(tail.bg, color::UNSET);
    let d = StyleRun::default();
    assert_eq!(d.color, color::UNSET);
    assert_eq!(d.style_mask, 0);
    assert_eq!(d.end(), None);
}

#[test]
fn text_line_push_styled_and_background() {
    let mut line = TextLine::new().with_background(0x0011_2233);
    assert_eq!(line.background, 0x0011_2233);
    let mut st = StyleRun::span(99, 0, 0xFFFF_0000, color::UNSET, style_mask::BOLD, 0);
    st.len = 0;
    line.push_styled("ab", st);
    line.push_styled("あ", StyleRun::span(0, 0, 0xFF00_FF00, color::UNSET, 0, 0));
    assert_eq!(line.text(), "abあ");
    assert_eq!(line.units.len(), 3);
    assert_eq!(line.style_runs.len(), 2);
    assert_eq!(line.style_runs[0].at, 0, "at 强制为写入点");
    assert_eq!(line.style_runs[0].len, 2, "len=0 补成该段 UTF-16 长度");
    assert_eq!(line.style_runs[1].at, 2);
    assert_eq!(line.style_runs[1].len, 1);
}

#[test]
fn resolve_line_spans_tail_override_and_carry() {
    // 6 个 unit：run0 尾部红（at2）、run1 显式 [4,6) 绿/蓝底/下划线/字体 3。
    let mut line = TextLine::from_str("abcdef");
    line.style_runs.push(StyleRun::color(2, 0xFFFF_0000));
    line.style_runs.push(StyleRun::span(
        4,
        2,
        0xFF00_FF00,
        0xFF00_00FF,
        style_mask::UNDERLINE,
        3,
    ));
    let spans = resolve_line_spans(&line);
    assert_eq!(spans.len(), 3);
    assert_eq!(
        spans[0],
        ResolvedSpan {
            start: 0,
            end: 2,
            fg: color::UNSET,
            bg: color::UNSET,
            style_mask: 0,
            font_id: 0
        }
    );
    assert_eq!(spans[1].start, 2);
    assert_eq!(spans[1].end, 4);
    assert_eq!(spans[1].fg, 0xFFFF_0000);
    assert_eq!(spans[1].bg, color::UNSET);
    assert_eq!(spans[2].start, 4);
    assert_eq!(spans[2].end, 6);
    assert_eq!(spans[2].fg, 0xFF00_FF00);
    assert_eq!(spans[2].bg, 0xFF00_00FF);
    assert_eq!(spans[2].style_mask, style_mask::UNDERLINE);
    assert_eq!(spans[2].font_id, 3);

    // 样式累积：BOLD 之后只改颜色的片段仍保留 BOLD（mask=0 沿用上一区间）。
    let mut line2 = TextLine::from_str("abcd");
    line2.style_runs.push(StyleRun::span(
        0,
        2,
        color::UNSET,
        color::UNSET,
        style_mask::BOLD,
        0,
    ));
    line2
        .style_runs
        .push(StyleRun::span(2, 2, 0xFFFF_0000, color::UNSET, 0, 0));
    let sp2 = resolve_line_spans(&line2);
    assert_eq!(sp2.len(), 2);
    assert_eq!(sp2[0].style_mask, style_mask::BOLD);
    assert_eq!(
        sp2[1].style_mask,
        style_mask::BOLD,
        "颜色片段不清掉已有粗体"
    );
    assert_eq!(sp2[1].fg, 0xFFFF_0000);

    // 显式快照的 mask=0 是清除而不是继承：FONTSTYLE 0 必须关掉粗体。
    let mut cleared = TextLine::from_str("abcd");
    cleared.style_runs.push(StyleRun::explicit(
        0,
        2,
        color::UNSET,
        color::UNSET,
        style_mask::BOLD,
        0,
    ));
    cleared
        .style_runs
        .push(StyleRun::explicit(2, 2, 0xFF00_0000, color::UNSET, 0, 0));
    let cleared_spans = resolve_line_spans(&cleared);
    assert_eq!(cleared_spans.len(), 2);
    assert_eq!(cleared_spans[0].style_mask, style_mask::BOLD);
    assert_eq!(
        cleared_spans[1].style_mask, 0,
        "explicit mask 0 clears bold"
    );
    assert_eq!(cleared_spans[1].fg, 0xFF00_0000);

    // 有界样式结束后回到默认；中间空隙后的新 run 不继承旧段样式。
    let mut bounded = TextLine::from_str("abcdef");
    bounded.style_runs.push(StyleRun::explicit(
        0,
        2,
        0xFFFF_0000,
        0xFF0000FF,
        style_mask::BOLD,
        7,
    ));
    let bounded_spans = resolve_line_spans(&bounded);
    assert_eq!(bounded_spans.len(), 2);
    assert_eq!(bounded_spans[0].end, 2);
    assert_eq!(
        bounded_spans[1],
        ResolvedSpan {
            start: 2,
            end: 6,
            fg: color::UNSET,
            bg: color::UNSET,
            style_mask: 0,
            font_id: 0,
        }
    );

    let mut gapped = TextLine::from_str("abcdef");
    gapped.style_runs.push(StyleRun::explicit(
        0,
        2,
        0xFFFF_0000,
        color::UNSET,
        style_mask::BOLD,
        7,
    ));
    gapped
        .style_runs
        .push(StyleRun::span(4, 2, 0xFF00FF00, color::UNSET, 0, 0));
    let gapped_spans = resolve_line_spans(&gapped);
    assert_eq!(gapped_spans.len(), 3);
    assert_eq!(gapped_spans[1].fg, color::UNSET);
    assert_eq!(gapped_spans[1].style_mask, 0);
    assert_eq!(gapped_spans[2].start, 4);
    assert_eq!(gapped_spans[2].fg, 0xFF00FF00);
    assert_eq!(
        gapped_spans[2].style_mask, 0,
        "gap must reset inherited bold/font"
    );
    assert_eq!(gapped_spans[2].font_id, 0);

    // 相邻同样式合并；旧单属性 kind 折算进 mask。
    let mut line3 = TextLine::from_str("abc");
    line3.style_runs.push(StyleRun::color(0, 0xFFFF_0000));
    line3
        .style_runs
        .push(StyleRun::span(1, 2, 0xFFFF_0000, color::UNSET, 0, 0));
    let sp3 = resolve_line_spans(&line3);
    assert_eq!(sp3.len(), 1);
    assert_eq!(
        sp3[0],
        ResolvedSpan {
            start: 0,
            end: 3,
            fg: 0xFFFF_0000,
            bg: color::UNSET,
            style_mask: 0,
            font_id: 0
        }
    );

    let mut line4 = TextLine::from_str("xy");
    let mut legacy = StyleRun::color(0, color::UNSET);
    legacy.kind = style_kind::UNDERLINE;
    line4.style_runs.push(legacy);
    let sp4 = resolve_line_spans(&line4);
    assert_eq!(sp4.len(), 1);
    assert_eq!(sp4[0].style_mask, style_mask::UNDERLINE);
    assert_eq!(
        sp4[0].fg,
        color::UNSET,
        "legacy kind 不带颜色时 fg 仍为未设"
    );

    // 无效片段（at 越界）被丢弃；空行无 span。
    let mut line5 = TextLine::from_str("ab");
    line5
        .style_runs
        .push(StyleRun::span(5, 1, 0xFFFF_0000, color::UNSET, 0, 0));
    let sp5 = resolve_line_spans(&line5);
    assert_eq!(sp5.len(), 1);
    assert_eq!(sp5[0].start, 0);
    assert!(resolve_line_spans(&TextLine::new()).is_empty());
}

#[test]
fn halfwidth_and_prefix_widths_with_surrogates() {
    // 半角 ASCII 全部区间（含可打印头尾）。
    for ch in [' ', '!', '0', 'A', 'Z', 'a', 'z', '~'] {
        assert!(is_halfwidth(ch), "{ch:?} must be halfwidth ASCII");
    }
    // 全角 ASCII / 数字 / 符号与 CJK 表意文字全为全角。
    for ch in ['Ａ', 'Ｚ', '０', '９', '！', 'あ', 'ア', '漢', '、', '　'] {
        assert!(!is_halfwidth(ch), "{ch:?} must be fullwidth");
    }
    // 控制字符边界与 CellWidth 半角判定特例。
    for ch in ['\u{0}', '\u{1F}', '\u{7F}', '\u{80}', '\u{A5}', '\u{203E}'] {
        assert!(is_halfwidth(ch), "{ch:?} must be halfwidth per CellWidth");
    }
    assert!(
        !is_halfwidth('\u{81}'),
        "U+0081 is outside halfwidth control range"
    );
    // 半角片假名段（FF61..=FF9F）vs 全角片假名/段外边界。
    for ch in ['\u{FF61}', '｡', 'ｱ', 'ﾟ', '\u{FF9F}'] {
        assert!(is_halfwidth(ch), "{ch:?} must be halfwidth katakana");
    }
    for ch in ['\u{FFA0}', '\u{FFDC}', '\u{FFE8}', '\u{FFEE}'] {
        assert!(
            !is_halfwidth(ch),
            "{ch:?} must be fullwidth outside FF61..=FF9F"
        );
    }
    // 组合字符（combining mark）与补充平面 emoji 都按全角码点。
    assert!(
        !is_halfwidth('\u{0301}'),
        "combining acute is not halfwidth"
    );
    assert!(!is_halfwidth('😀'));
    assert!(is_halfwidth('a'));
    assert!(is_halfwidth(' '));
    assert!(is_halfwidth('ｱ')); // U+FF71 半角片假名
    assert!(!is_halfwidth('あ'));
    assert!(!is_halfwidth('😀'));
    // 与 vm-text `CellWidth` 对齐的区间：半角假名段到 FF9F、0x80 算半角；FFDC 及
    // 半角符号 FFE8..FFEE 算全角（锚 `rusera-vm-text/src/width.rs:21-29`）。
    assert!(is_halfwidth('\u{FF9F}'));
    assert!(is_halfwidth('\u{80}'));
    assert!(!is_halfwidth('\u{FFDC}'));
    assert!(!is_halfwidth('\u{FFE8}'));
    assert!(!is_halfwidth('\u{FFEE}'));

    // 😀(U+1F600) = 2 个 unit 全角 20；'a' 半角 10。
    let units = [0xD83D, 0xDE00, 'a' as u16];
    let p = unit_prefix_widths(&units, 20.0, 10.0);
    assert_eq!(p, vec![0.0, 20.0, 20.0, 30.0]);

    // 混合行：半角 ASCII + 半角假名 + 全角假名 + 组合字符 + 代理对 emoji。
    let mixed: Vec<u16> = "aｱあ\u{0301}😀".encode_utf16().collect();
    assert_eq!(
        unit_prefix_widths(&mixed, 20.0, 10.0),
        vec![0.0, 10.0, 20.0, 40.0, 60.0, 80.0, 80.0]
    );
    // 与 rusera-vm-text 真源逐标量对齐（全 Unicode scalar，含未分配/补充平面）。
    for cp in 0u32..=0x10FFFF {
        if let Some(ch) = char::from_u32(cp) {
            assert_eq!(
                is_halfwidth(ch),
                rusera_vm_text::width::is_half_width(cp as i32),
                "present must delegate halfwidth to vm-text at U+{cp:04X}"
            );
        }
    }

    // 孤立高代理项按 1 个全角占位宽。
    let lone = [0xD800, 'a' as u16];
    let p2 = unit_prefix_widths(&lone, 20.0, 10.0);
    assert_eq!(p2, vec![0.0, 20.0, 30.0]);
    // 孤立低代理项同样按全角占位，后接半角仍推进正确。
    let lone_low = [0xDE00, 'a' as u16];
    assert_eq!(
        unit_prefix_widths(&lone_low, 20.0, 10.0),
        vec![0.0, 20.0, 30.0]
    );
    assert_eq!(unit_prefix_widths(&[], 20.0, 10.0), vec![0.0]);
}

#[test]
fn wait_state_variants_and_timeouts() {
    let w = WaitState::AwaitingAnyKey;
    assert!(w.is_waiting());
    assert!(w.is_awaiting_input());
    assert_eq!(w.deadline_ms(), None);
    assert_eq!(w.limit_ms(), None);
    assert_eq!(w.tag(), "AwaitingAnyKey");

    let t = WaitState::AwaitingTime { until_ms: 1234 };
    assert!(t.is_waiting());
    assert!(!t.is_awaiting_input());
    assert_eq!(t.deadline_ms(), Some(1234), "AwaitingTime 是绝对截止时刻");
    assert_eq!(t.limit_ms(), None, "绝对时刻不得从相对时长口子读出");
    assert_eq!(t.tag(), "AwaitingTime");

    let txt = WaitState::AwaitingText {
        max_len: 8,
        timeout_ms: 0,
    };
    assert!(txt.is_awaiting_input());
    assert_eq!(txt.limit_ms(), None, "timeout_ms == 0 视作无超时");
    assert_eq!(txt.deadline_ms(), None, "相对时长不得从绝对截止口子读出");
    assert_eq!(
        WaitState::AwaitingNumber {
            min: 1,
            max: 99,
            timeout_ms: 500
        }
        .limit_ms(),
        Some(500)
    );
    assert_eq!(
        WaitState::AwaitingNumber {
            min: 1,
            max: 99,
            timeout_ms: 0
        }
        .limit_ms(),
        None
    );
    assert!(WaitState::AwaitingButton.is_awaiting_input());
    assert!(!WaitState::Idle.is_waiting());
    assert!(!WaitState::Running.is_waiting());
    assert_eq!(WaitState::default(), WaitState::Idle);
    // Copy 语义：赋值不移动。
    let copy = w;
    assert_eq!(copy, WaitState::AwaitingAnyKey);
    assert_eq!(w, WaitState::AwaitingAnyKey);
}

#[test]
fn input_request_defaults_and_buttons() {
    let r = InputRequest::default();
    assert_eq!(r.kind, InputKind::Generic);
    assert_eq!(r.form, InputForm::Value);
    assert!(!r.one_input);
    assert!(!r.has_default);
    assert_eq!(r.default_int, 0);
    assert_eq!(r.default_str, "");
    assert_eq!(r.time_limit_ms, None);
    assert!(r.macro_enabled);
    assert_eq!(InputForm::default(), InputForm::Value);
    assert_eq!(InputKind::default(), InputKind::Generic);
    let r2 = InputRequest {
        kind: InputKind::Int,
        has_default: true,
        default_int: 42,
        ..Default::default()
    };
    assert_ne!(r, r2);

    let b = ConsoleButton {
        value: ButtonValue::Int(7),
        label: "OK".to_string(),
        line: 2,
        start_col: 3,
        end_col: 5,
        group_id: -1,
        color: color::UNSET,
        ..ConsoleButton::default()
    };
    assert_eq!(b.value, ButtonValue::Int(7));
    assert_eq!(ButtonValue::default(), ButtonValue::Int(0));
    assert_eq!(b.label, "OK");
    assert_ne!(b.value, ButtonValue::Str("7".to_string()));
}

#[test]
fn view_scroll_gfx_and_snapshot_defaults() {
    let sc = ScrollState::default();
    assert_eq!(sc.top_line, 0);
    assert!(sc.follow_tail);
    assert_eq!(sc.line_height_px, 0);
    assert_eq!(sc.viewport_height_px, 0);
    assert_eq!(sc.total_lines, 0);

    let v = ConsoleView::default();
    assert!(v.lines.is_empty());
    assert_eq!(v.cursor, Cursor::default());
    assert_eq!(v.wait_state, WaitState::Idle);
    assert_eq!(v.scroll_state, sc);
    assert!(v.input.is_none());
    assert!(v.buttons.is_empty());
    assert_eq!(v.default_fore, color::UNSET);
    assert_eq!(v.default_back, color::UNSET);

    let g = GfxBufferRef::default();
    assert_eq!(g.fmt, gfx_format::RGBA8);
    assert_eq!(g.alpha, 255);
    assert!(!g.visible);
    assert!(g.blob.is_none());
    assert_eq!(gfx_format::bytes_per_pixel(gfx_format::RGBA8), 4);
    assert_eq!(gfx_format::bytes_per_pixel(gfx_format::R8), 1);

    let s = DisplaySnapshot::empty().with_now(777);
    assert_eq!(s.generation, 0);
    assert_eq!(s.now_ms, 777);
    assert!(!s.needs_present());
    assert_eq!(s.pending_present, false);
    assert_eq!(s.presented_generation, 0);
    assert_eq!(s.canvas_width, 0);
}

#[test]
fn display_snapshot_needs_present_and_mark_presented() {
    let mut s = DisplaySnapshot::default();
    assert!(!s.needs_present());
    s.pending_present = true; // generation=0 不大于 presented=0
    assert!(!s.needs_present());
    s.generation = 3;
    assert!(s.needs_present());
    assert!(s.mark_presented_in(2));
    assert_eq!(s.presented_generation, 2);
    assert!(s.needs_present(), "代次未追平仍待呈现");
    assert!(s.mark_presented_in(3));
    assert_eq!(s.presented_generation, 3);
    assert!(!s.pending_present);
    assert!(!s.needs_present());
    assert!(!s.mark_presented_in(3), "同代次回报不算变化");
    // pending_present 为真但代次早已呈现过 → 不触发。
    s.pending_present = true;
    assert!(!s.needs_present());
}

#[test]
fn display_state_generation_rules() {
    let mut st = DisplayState::new();
    assert_eq!(st.generation(), 0);
    assert!(!st.pending_present());
    assert!(!st.push_text(""), "空串不算变化");
    assert_eq!(st.snapshot().generation, 0);

    assert!(st.push_text("hi"));
    assert_eq!(st.generation(), 1);
    assert!(st.pending_present());
    assert_eq!(st.snapshot().console.cursor, Cursor { line: 0, column: 2 });
    assert_eq!(st.snapshot().console.lines[0].text(), "hi");

    assert!(!st.set_cursor(Cursor { line: 0, column: 2 }));
    assert!(st.set_cursor(Cursor { line: 0, column: 1 }));
    assert_eq!(st.generation(), 2);

    // 时钟不涨代次。
    st.set_now(900);
    assert_eq!(st.generation(), 2);
    assert_eq!(st.snapshot().now_ms, 900);
    assert_eq!(DisplaySource::snapshot_at(&st, 1234).now_ms, 1234);
    assert_eq!(DisplaySource::snapshot_at(&st, 1234).generation, 2);
    assert_eq!(DisplaySource::now_ms(&st), 900);
    assert_eq!(DisplaySource::generation(&st), 2);

    // mark_presented 不涨代次，追平时清 pending。
    assert!(st.mark_presented(2));
    assert!(!st.pending_present());
    assert_eq!(st.generation(), 2);
    assert!(!st.mark_presented(1), "旧代次不回头");

    // 各种 mutator 的「变了才涨」口径。
    assert!(st.newline());
    let g = st.generation();
    assert!(st.push_styled(
        "x",
        StyleRun::span(0, 0, 0xFFFF_0000, color::UNSET, style_mask::BOLD, 0)
    ));
    assert_eq!(st.generation(), g + 1);
    let g = st.generation();
    assert!(st.push_line(TextLine::from_str("row")));
    assert_eq!(st.generation(), g + 1);
    let g = st.generation();
    assert!(st.set_wait_state(WaitState::AwaitingButton));
    assert!(!st.set_wait_state(WaitState::AwaitingButton));
    assert_eq!(st.generation(), g + 1);
    let g = st.generation();
    assert!(st.set_input(Some(InputRequest::default())));
    assert!(!st.set_input(Some(InputRequest::default())));
    assert_eq!(st.generation(), g + 1);
    let g = st.generation();
    assert!(st.set_buttons(vec![ConsoleButton::default()]));
    assert!(!st.set_buttons(vec![ConsoleButton::default()]));
    assert_eq!(st.generation(), g + 1);
    let g = st.generation();
    assert!(st.set_scroll(ScrollState {
        top_line: 2,
        ..ScrollState::default()
    }));
    assert!(!st.set_scroll(ScrollState {
        top_line: 2,
        ..ScrollState::default()
    }));
    assert_eq!(st.generation(), g + 1);
    let g = st.generation();
    assert!(st.set_default_colors(color::DEFAULT_FORE, color::DEFAULT_BACK));
    assert!(!st.set_default_colors(color::DEFAULT_FORE, color::DEFAULT_BACK));
    assert_eq!(st.generation(), g + 1);

    let g = st.generation();
    let mut buf = GfxBufferRef {
        id: 1,
        w: 2,
        h: 2,
        blob: Some(7),
        visible: true,
        ..GfxBufferRef::default()
    };
    assert!(st.put_gfx(buf));
    assert!(!st.put_gfx(buf));
    buf.generation = 1;
    assert!(st.put_gfx(buf));
    assert!(!st.put_gfx(buf));
    assert_eq!(st.generation(), g + 2);
    assert!(!st.remove_gfx(99));
    assert!(st.remove_gfx(1));
    assert!(st.snapshot().gfx.is_empty());
    assert!(st.snapshot().pending_present);

    let g = st.generation();
    assert!(st.set_canvas_size(640, 360));
    assert!(!st.set_canvas_size(640, 360));
    assert_eq!(st.generation(), g + 1);

    assert!(st.clear_console());
    assert!(!st.clear_console());
    assert!(st.snapshot().console.lines.is_empty());
    assert_eq!(st.snapshot().console.default_fore, color::DEFAULT_FORE);
    // DisplayState 的 DisplaySource::snapshot 与 snapshot_owned 同内容。
    assert_eq!(DisplaySource::snapshot(&st), st.snapshot_owned());
}

// ---------- 合成器 ----------

#[test]
fn styled_line_splits_into_runs_with_style_table() {
    let mut line = TextLine::from_str("abcd");
    line.style_runs.push(StyleRun::span(
        2,
        2,
        0xFFFF_0000,
        color::UNSET,
        style_mask::BOLD | style_mask::UNDERLINE,
        0,
    ));
    let mut snap = snap_lines(&[], 1);
    snap.console.lines = vec![line];
    let mut composer = ConsoleFrameComposer::new(cfg());
    let f = composer.compose(&snap);
    assert_eq!(f.text_runs, 2);
    assert_eq!(f.style_count, 2, "base + 粗体下划线红");
    assert_eq!(f.lines.len(), 1, "行盒仍是整行一条");
    assert_eq!(f.rects, 0);
    assert_eq!(f.quads, 0);

    let d = Frame::decode(&f.bytes).unwrap();
    assert_eq!(d.text_style_count(), 2);
    assert_eq!(d.text_run_count(), 2);
    let r0 = d.text_run(0);
    assert_eq!(d.text_string(r0), "ab");
    assert_eq!(r0.color_argb, 0xFFFF_FFFF);
    assert_eq!(r0.style_id, 0);
    assert_eq!(r0.box_, [8.0, 8.0, 24.0, 28.0]);
    let r1 = d.text_run(1);
    assert_eq!(d.text_string(r1), "cd");
    assert_eq!(r1.color_argb, 0xFFFF_0000);
    assert_ne!(r1.style_id, 0);
    assert_eq!(r1.box_, [32.0, 8.0, 24.0, 28.0]);
    let st = d.text_style(r1.style_id as usize);
    assert_eq!(st.weight, 700, "BOLD 走 bold_weight");
    assert_eq!(
        st.flags & frame_ir::text_style_flags::UNDERLINE,
        frame_ir::text_style_flags::UNDERLINE
    );
    assert_eq!(st.flags & frame_ir::text_style_flags::ITALIC, 0);
    let base = d.text_style(0);
    assert_eq!(base.weight, 400);
    assert_eq!(base.flags, 0);
    // 整行盒仍在 lines。
    assert_eq!(f.lines[0].rect, [8.0, 8.0, 304.0, 28.0]);
}

#[test]
fn line_and_segment_backgrounds_emit_rects() {
    let mut l0 = TextLine::from_str("ab").with_background(0x0011_2233);
    l0.style_runs
        .push(StyleRun::span(0, 2, color::UNSET, 0x0000_FF00, 0, 0));
    let l1 = TextLine::from_str("cd").with_background(0x0011_2233);
    let mut snap = snap_lines(&[], 1);
    snap.console.lines = vec![l0, l1];
    let mut composer = ConsoleFrameComposer::new(cfg());
    let f = composer.compose(&snap);
    assert_eq!(f.rects, 3);
    assert_eq!(f.text_runs, 2);
    let d = Frame::decode(&f.bytes).unwrap();
    assert_eq!(d.rect_count(), 3);
    // l0 行底色 → 段底色（盖在行底色上）→ l1 行底色。
    let r0 = d.rect(0);
    assert_eq!((r0.x, r0.y, r0.w, r0.h), (8.0, 8.0, 304.0, 28.0));
    assert_eq!(r0.color, 0xFF11_2233);
    let r1 = d.rect(1);
    assert_eq!((r1.x, r1.y, r1.w, r1.h), (8.0, 8.0, 24.0, 28.0));
    assert_eq!(r1.color, 0xFF00_FF00);
    let r2 = d.rect(2);
    assert_eq!((r2.x, r2.y), (8.0, 36.0));
    assert_eq!(r2.color, 0xFF11_2233);
}

#[test]
fn cursor_rect_position_blink_and_dirty_regions() {
    let mut c = cfg();
    c.show_cursor = true;
    let mut snap = snap_lines(&["abc", "def"], 1);
    snap.console.cursor = Cursor { line: 1, column: 2 };
    let mut composer = ConsoleFrameComposer::new(c);

    let f0 = composer.compose_at(&snap, 0);
    assert!(f0.cursor_visible);
    assert_eq!(f0.rects, 1);
    let d = Frame::decode(&f0.bytes).unwrap();
    assert_eq!(d.rect_count(), 1);
    let r = d.rect(0);
    assert_eq!((r.x, r.y, r.w, r.h), (8.0 + 24.0, 36.0, 2.0, 28.0));
    assert_eq!(r.color, 0xFFFF_FFFF);
    assert_eq!(f0.dirty_regions.len(), 1);
    assert_eq!(f0.dirty_regions[0].kind, DirtyKind::Cursor);
    assert_eq!(f0.dirty_regions[0].rect, [32.0, 36.0, 2.0, 28.0]);
    assert!(f0.needs_present());

    // 同一时刻重合成：无脏。
    let f1 = composer.compose_at(&snap, 0);
    assert!(f1.dirty.is_empty());
    assert!(f1.dirty_regions.is_empty());
    assert!(!f1.needs_present());

    // 500ms：闪烁相位 = 1（灭）。
    let f2 = composer.compose_at(&snap, 500);
    assert!(!f2.cursor_visible);
    assert_eq!(f2.rects, 0);
    assert_eq!(f2.dirty_regions.len(), 1, "旧光标位要清掉");
    assert_eq!(f2.dirty_regions[0].kind, DirtyKind::Cursor);
    assert_eq!(f2.dirty_regions[0].rect, [32.0, 36.0, 2.0, 28.0]);
    let d2 = Frame::decode(&f2.bytes).unwrap();
    assert_eq!(d2.rect_count(), 0);

    // 1000ms：重新亮。
    let f3 = composer.compose_at(&snap, 1000);
    assert!(f3.cursor_visible);
    assert_eq!(f3.dirty_regions.len(), 1);

    // 光标移到第 2 行 col 0：旧位与新位各一条脏区。
    let mut snap2 = snap.clone();
    snap2.console.cursor = Cursor { line: 1, column: 0 };
    let f4 = composer.compose_at(&snap2, 1000);
    assert_eq!(f4.rects, 1);
    assert_eq!(f4.dirty_regions.len(), 2);
    assert!(f4.dirty_regions.iter().all(|r| r.kind == DirtyKind::Cursor));
    assert_eq!(f4.dirty_regions[0].rect, [32.0, 36.0, 2.0, 28.0]);
    assert_eq!(f4.dirty_regions[1].rect, [8.0, 36.0, 2.0, 28.0]);

    // 光标所在行不在可视窗口（容量 5，6 行 → top=1，光标 line=0）：不出光标。
    let mut cfg2 = cfg();
    cfg2.show_cursor = true;
    let mut composer3 = ConsoleFrameComposer::new(cfg2);
    let mut snap3 = snap_lines(&["0", "1", "2", "3", "4", "5"], 1);
    snap3.console.cursor = Cursor { line: 0, column: 0 };
    let f5 = composer3.compose_at(&snap3, 0);
    assert!(!f5.cursor_visible);
    assert_eq!(f5.rects, 0);
    assert!(f5.dirty_regions.is_empty());
}

struct MapBlobs(HashMap<BlobId, Vec<u8>>);

impl GfxBlobSource for MapBlobs {
    fn rgba8(&self, blob: BlobId) -> Option<&[u8]> {
        self.0.get(&blob).map(Vec::as_slice)
    }
}

#[test]
fn gfx_buffer_upload_quad_and_dirty() {
    let mut blobs = MapBlobs(HashMap::new());
    blobs.0.insert(77, vec![255u8; 2 * 2 * 4]);
    let mut snap = snap_lines(&["x"], 1);
    let mut buf = GfxBufferRef {
        id: 9,
        w: 2,
        h: 2,
        fmt: gfx_format::RGBA8,
        blob: Some(77),
        generation: 1,
        x: 10,
        y: 20,
        z: 5,
        visible: true,
        alpha: 128,
        ..GfxBufferRef::default()
    };
    snap.gfx.push(buf);
    let mut composer = ConsoleFrameComposer::new(cfg());
    composer.set_gfx_residency_enabled(true);
    let f = composer.compose_with_blobs(&snap, 0, &blobs);
    assert_eq!(f.quads, 1);
    assert_eq!(f.uploads, 1);
    assert_eq!(f.rects, 0);
    assert_eq!(f.dirty_regions.len(), 1);
    assert_eq!(f.dirty_regions[0].kind, DirtyKind::Gfx);
    assert_eq!(f.dirty_regions[0].rect, [10.0, 20.0, 2.0, 2.0]);

    let d = Frame::decode(&f.bytes).unwrap();
    assert_eq!(d.upload_count(), 1);
    assert_eq!(d.quad_count(), 1);
    let q = d.quad(0);
    assert_eq!(q.id, 9);
    assert_eq!((q.dx, q.dy, q.dw, q.dh), (10.0, 20.0, 2.0, 2.0));
    assert_eq!((q.u0, q.v0, q.u1, q.v1), (0.0, 0.0, 1.0, 1.0));
    assert_eq!(q.z, 5);
    assert_ne!(q.flags & frame_ir::quad_flags::TEX_STANDALONE, 0);
    assert_eq!(q.color, (128u32 << 24) | 0x00FF_FFFF);

    // 同内容重合成：无脏区；纹理未换代 ⇒ 只发零字节 touch，不再整幅重传。
    let f2 = composer.compose_with_blobs(&snap, 0, &blobs);
    assert!(f2.dirty_regions.is_empty());
    assert_eq!(f2.quads, 1);
    assert_eq!(
        f2.uploads, 0,
        "unchanged gfx reuses resident texture via touch only"
    );
    let d2 = Frame::decode(&f2.bytes).unwrap();
    assert_eq!(d2.upload_count(), 1);
    assert_eq!(
        d2.upload(0).data_len,
        0,
        "touch entry carries zero payload bytes"
    );

    // 移位 + 换代：旧位置脏区 + 新 quad。
    buf.x = 12;
    buf.generation = 2;
    snap.gfx[0] = buf;
    let f3 = composer.compose_with_blobs(&snap, 0, &blobs);
    assert_eq!(
        f3.uploads, 1,
        "generation change forces full payload upload"
    );
    assert_eq!(f3.dirty_regions.len(), 1);
    assert_eq!(f3.dirty_regions[0].rect, [10.0, 20.0, 2.0, 2.0]);
    assert_eq!(Frame::decode(&f3.bytes).unwrap().quad(0).dx, 12.0);

    // 不可见：不传不画，旧位置脏。
    buf.visible = false;
    snap.gfx[0] = buf;
    let f4 = composer.compose_with_blobs(&snap, 0, &blobs);
    assert_eq!(f4.quads, 0);
    assert_eq!(f4.uploads, 0);
    assert_eq!(f4.dirty_regions.len(), 1);
    assert_eq!(f4.dirty_regions[0].kind, DirtyKind::Gfx);

    // blob 源缺失 / 像素长度不符：不画（也不崩）。
    buf.visible = true;
    snap.gfx[0] = buf;
    let f5 = composer.compose_with_blobs(&snap, 0, &MapBlobs(HashMap::new()));
    assert_eq!(f5.quads, 0);
    let mut short = MapBlobs(HashMap::new());
    short.0.insert(77, vec![0u8; 3]);
    let f6 = composer.compose_with_blobs(&snap, 0, &short);
    assert_eq!(f6.quads, 0);
    // compose_at（无 blob 源）：gfx 不画。
    let f7 = composer.compose_at(&snap, 0);
    assert_eq!(f7.quads, 0);
    assert_eq!(f7.uploads, 0);
}

#[test]
fn default_color_change_marks_all_lines_dirty() {
    let mut composer = ConsoleFrameComposer::new(cfg());
    let snap = snap_lines(&["a", "b", "c"], 1);
    let f1 = composer.compose(&snap);
    assert_eq!(f1.dirty.len(), 3);
    let f2 = composer.compose(&snap);
    assert!(f2.dirty.is_empty());

    let mut snap2 = snap.clone();
    snap2.console.default_fore = color::DEFAULT_FORE;
    let f3 = composer.compose(&snap2);
    assert_eq!(f3.dirty.len(), 3, "默认前景色改了 → 所有可视行重画");
    let d = Frame::decode(&f3.bytes).unwrap();
    assert_eq!(d.text_run(0).color_argb, color::DEFAULT_FORE);
    assert_eq!(d.header.bg_color, 0xFF00_0000, "未设默认背景仍用配置背景");

    // 默认背景改了 → 帧头背景 + 全部行脏。
    let mut snap3 = snap2.clone();
    snap3.console.default_back = 0xFF20_2020;
    let f4 = composer.compose(&snap3);
    assert_eq!(f4.dirty.len(), 3);
    assert_eq!(
        Frame::decode(&f4.bytes).unwrap().header.bg_color,
        0xFF20_2020
    );
}

#[test]
fn scroll_fixed_window_when_follow_tail_false() {
    let lines: Vec<&str> = ["0", "1", "2", "3", "4", "5", "6"].to_vec();
    let mut snap = snap_lines(&lines, 1);
    let mut composer = ConsoleFrameComposer::new(cfg());
    // 默认 follow_tail=true：与旧口径一致（尾随）。
    let f = composer.compose(&snap);
    assert_eq!(f.scroll_top, 2);
    assert_eq!(
        Frame::decode(&f.bytes)
            .unwrap()
            .text_string(Frame::decode(&f.bytes).unwrap().text_run(0)),
        "2"
    );

    snap.console.scroll_state = ScrollState {
        top_line: 1,
        follow_tail: false,
        ..ScrollState::default()
    };
    let f2 = composer.compose(&snap);
    assert_eq!(f2.scroll_top, 1);
    let d2 = Frame::decode(&f2.bytes).unwrap();
    assert_eq!(d2.text_run_count(), 5);
    assert_eq!(d2.text_string(d2.text_run(0)), "1");
    assert_eq!(d2.text_string(d2.text_run(4)), "5");
    assert_eq!(f2.lines[0].line_index, 1);
    assert_eq!(f2.lines[4].line_index, 5);

    // top_line 越界夹到最后一行的窗口起点。
    snap.console.scroll_state = ScrollState {
        top_line: 999,
        follow_tail: false,
        ..ScrollState::default()
    };
    let f3 = composer.compose(&snap);
    assert_eq!(f3.scroll_top, 6);
    assert_eq!(f3.text_runs, 1);
}

#[test]
fn generation_tracker_plan_skip_and_force() {
    let mut composer = ConsoleFrameComposer::new(cfg());
    let mut snap = snap_lines(&["aa", "bb"], 1);
    let mut tracker = GenerationTracker::new();

    let f1 = composer.compose(&snap);
    let e1 = tracker.plan(&f1);
    assert_eq!(
        e1,
        PresentEvent::Present {
            generation: 1,
            dirty: 2,
            regions: 0
        }
    );
    assert!(e1.is_present());
    assert_eq!(e1.tag(), "Present");
    assert_eq!(tracker.presented_generation(), Some(1));
    assert_eq!(tracker.dirty().len(), 2);

    // 同内容同代次：合成无脏 → 跳过。
    let f2 = composer.compose(&snap);
    assert!(!f2.needs_present());
    assert_eq!(tracker.plan(&f2), PresentEvent::Skipped { generation: 1 });
    assert_eq!(e1.generation(), 1);
    assert_eq!(PresentEvent::Skipped { generation: 1 }.tag(), "Skipped");
    assert!(!PresentEvent::Skipped { generation: 1 }.is_present());

    // 强制一次。
    tracker.request_present();
    let e3 = tracker.plan(&f2);
    assert_eq!(
        e3,
        PresentEvent::Present {
            generation: 1,
            dirty: 0,
            regions: 0
        }
    );
    assert_eq!(tracker.plan(&f2), PresentEvent::Skipped { generation: 1 });

    // 改一行：Present 带脏。
    snap.console.lines[0] = TextLine::from_str("aa!");
    snap.generation = 2;
    let f3 = composer.compose(&snap);
    let e4 = tracker.plan(&f3);
    assert_eq!(
        e4,
        PresentEvent::Present {
            generation: 2,
            dirty: 1,
            regions: 0
        }
    );

    // 代次变了但可见内容没变（如只改等待态）：合成无脏 → 跳过 present。
    snap.generation = 3;
    snap.console.wait_state = WaitState::AwaitingButton;
    let f4 = composer.compose(&snap);
    assert!(f4.dirty.is_empty());
    assert!(f4.dirty_regions.is_empty());
    assert_eq!(tracker.plan(&f4), PresentEvent::Skipped { generation: 3 });
    assert_eq!(tracker.presented_generation(), Some(2));
}

#[test]
fn display_state_composer_tracker_end_to_end() {
    let mut state = DisplayState::new();
    state.push_text("hello");
    let mut composer = ConsoleFrameComposer::new(cfg());
    let mut tracker = GenerationTracker::new();

    let f1 = composer.compose(&state.snapshot_owned());
    assert_eq!(f1.generation, 1);
    let d1 = Frame::decode(&f1.bytes).unwrap();
    assert_eq!(d1.text_string(d1.text_run(0)), "hello");
    assert_eq!(
        tracker.plan(&f1),
        PresentEvent::Present {
            generation: 1,
            dirty: 1,
            regions: 0
        }
    );
    state.mark_presented(1);
    assert!(!state.pending_present());

    // 只改等待态：代次涨，但合成无脏 → 跳过。
    state.set_wait_state(WaitState::AwaitingNumber {
        min: 0,
        max: 9,
        timeout_ms: 1000,
    });
    assert_eq!(state.generation(), 2);
    let f2 = composer.compose(&state.snapshot_owned());
    assert_eq!(f2.generation, 2);
    assert_eq!(tracker.plan(&f2), PresentEvent::Skipped { generation: 2 });

    // 追加文本：脏行 1 条。
    state.push_text("!");
    assert_eq!(state.generation(), 3);
    let f3 = composer.compose(&state.snapshot_owned());
    let d3 = Frame::decode(&f3.bytes).unwrap();
    assert_eq!(d3.text_string(d3.text_run(0)), "hello!");
    assert_eq!(
        tracker.plan(&f3),
        PresentEvent::Present {
            generation: 3,
            dirty: 1,
            regions: 0
        }
    );
}

#[test]
fn snapshot_canvas_override_and_composer_trait_object() {
    // 快照画布 320x300 → 容量 floor((300-16)/28)=10 → 7 行全显示。
    let snap = DisplaySnapshot {
        generation: 1,
        canvas_width: 320,
        canvas_height: 300,
        ..DisplaySnapshot::default()
    };
    let mut snap = snap;
    snap.console.lines = ["0", "1", "2", "3", "4", "5", "6"]
        .iter()
        .map(|s| TextLine::from_str(s))
        .collect();
    let mut composer = ConsoleFrameComposer::new(cfg());
    {
        let c: &mut dyn Composer = &mut composer;
        let f = c.compose(&snap);
        assert_eq!(f.text_runs, 7);
        assert_eq!(f.scroll_top, 0);
        let d = Frame::decode(&f.bytes).unwrap();
        assert_eq!((d.header.canvas_w, d.header.canvas_h), (320, 300));
        assert_eq!(c.config().canvas_width, 320);
        let f2 = c.compose_at(&snap, 1234);
        assert_eq!(f2.now_ms, 1234);
    }
    composer.reset();
    let f3 = composer.compose(&snap);
    assert_eq!(f3.dirty.len(), 7, "reset 后全脏");

    // DisplaySnapshot 自身实现 DisplaySource。
    let src = snap.clone();
    assert_eq!(DisplaySource::generation(&src), 1);
    assert_eq!(DisplaySource::now_ms(&src), 0);
    assert_eq!(DisplaySource::snapshot_at(&src, 55).now_ms, 55);
}

#[test]
fn unpaired_surrogate_in_styled_segment_does_not_panic() {
    let mut line = TextLine::new();
    line.units = vec![0xD800, 'a' as u16];
    line.style_runs
        .push(StyleRun::span(0, 1, 0xFFFF_0000, color::UNSET, 0, 0));
    line.style_runs
        .push(StyleRun::span(1, 1, 0xFF00_FF00, color::UNSET, 0, 0));
    let mut snap = snap_lines(&[], 1);
    snap.console.lines = vec![line];
    let mut composer = ConsoleFrameComposer::new(cfg());
    let f = composer.compose(&snap);
    assert_eq!(f.text_runs, 2);
    let d = Frame::decode(&f.bytes).unwrap();
    assert_eq!(d.text_run_count(), 2);
    // 孤立代理项切片折成 U+FFFD（UTF-8 3 字节）。
    assert_eq!(d.text_string(d.text_run(0)), "\u{FFFD}");
    assert_eq!(d.text_string(d.text_run(1)), "a");
}
