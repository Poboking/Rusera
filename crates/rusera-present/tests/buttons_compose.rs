//! 按钮绘制侧定向单测：合成器消费 `ConsoleView.buttons`，按下态发半透明白底色矩形，
//! 命中表与绘制矩形同一份算式；普通态不铺底色（锚 `render/.../view/RunChrome.kt`）。
//!
//! 几何单源：[`button_rects`]（浮点）与 [`button_hit_areas`]（整数半开）共用同一把尺。

use rusera_present::*;
use frame_ir::Frame;

fn cfg() -> ComposerConfig {
    ComposerConfig::new(320, 160)
}

fn snap(lines: &[&str], buttons: Vec<ConsoleButton>) -> DisplaySnapshot {
    let mut s = DisplaySnapshot {
        generation: 1,
        ..DisplaySnapshot::default()
    };
    s.console.lines = lines.iter().map(|l| TextLine::from_str(l)).collect();
    s.console.buttons = buttons;
    s
}

fn button(line: u32, start_col: u32, end_col: u32) -> ConsoleButton {
    ConsoleButton {
        line,
        start_col,
        end_col,
        ..ConsoleButton::default()
    }
}

#[test]
fn pressed_button_emits_band_rect_matching_hit_area() {
    let mut b = button(0, 0, 2);
    b.pressed = true;
    let snap = snap(&["ab"], vec![b]);

    let f = ConsoleFrameComposer::new(cfg()).compose(&snap);
    let d = Frame::decode(&f.bytes).unwrap();

    // 一条按下态底色矩形（行背景/光标之外）。
    assert_eq!(d.rect_count(), 1);
    let r = d.rect(0);
    // 命中表整数矩形与绘制浮点矩形同源。
    let areas = button_hit_areas(&snap.console, &f.lines, &cfg(), None);
    assert_eq!(areas.len(), 1);
    let [hx, hy, hw, hh] = areas[0].rect();
    assert_eq!([r.x, r.y, r.w, r.h], [hx as f32, hy as f32, hw as f32, hh as f32]);
    // 合成结果里的按钮几何与命中表一致。
    assert_eq!(f.button_rects.len(), 1);
    assert_eq!(f.button_rects[0].rect, [hx as f32, hy as f32, hw as f32, hh as f32]);
    // 按下态底色 = 0x66FFFFFF（半透明白）。
    assert_eq!(r.color, 0x66FF_FFFF);
}

#[test]
fn idle_button_emits_no_band_but_keeps_geometry() {
    let snap = snap(&["ab"], vec![button(0, 0, 2)]);
    let f = ConsoleFrameComposer::new(cfg()).compose(&snap);
    let d = Frame::decode(&f.bytes).unwrap();

    // 普通态：不铺底色（原版按钮就是普通文字）。
    assert_eq!(d.rect_count(), 0);
    // 几何仍导出，供宿主命中/后续高亮渲染复用。
    let areas = button_hit_areas(&snap.console, &f.lines, &cfg(), None);
    assert_eq!(areas.len(), 1);
    assert_eq!(f.button_rects.len(), 1);
    let [hx, hy, hw, hh] = areas[0].rect();
    assert_eq!(f.button_rects[0].rect, [hx as f32, hy as f32, hw as f32, hh as f32]);
}

#[test]
fn focused_button_keeps_geometry_without_band() {
    let mut b = button(0, 1, 3);
    b.focused = true;
    b.color = 0xFFFF_FF00;
    let snap = snap(&["aあb"], vec![b]);
    let f = ConsoleFrameComposer::new(cfg()).compose(&snap);
    let d = Frame::decode(&f.bytes).unwrap();

    // 焦点态不铺底色；字色在下方切段测试里断言。
    assert_eq!(d.rect_count(), 0);
    let areas = button_hit_areas(&snap.console, &f.lines, &cfg(), None);
    assert_eq!(areas.len(), 1);
    let [hx, hy, hw, hh] = areas[0].rect();
    assert_eq!(f.button_rects[0].rect, [hx as f32, hy as f32, hw as f32, hh as f32]);
}

#[test]
fn focused_button_segment_renders_button_color() {
    let mut b = button(0, 0, 2);
    b.focused = true;
    b.color = 0xFFFF_FF00; // 焦点黄
    let snap = snap(&["abc"], vec![b]);
    let f = ConsoleFrameComposer::new(cfg()).compose(&snap);
    let d = Frame::decode(&f.bytes).unwrap();

    // 切段："ab" 焦点黄，"c" 默认前景白。
    assert_eq!(d.text_run_count(), 2);
    let r0 = d.text_run(0);
    assert_eq!(d.text_string(r0), "ab");
    assert_eq!(r0.color_argb, 0xFFFF_FF00);
    let r1 = d.text_run(1);
    assert_eq!(d.text_string(r1), "c");
    assert_eq!(r1.color_argb, 0xFFFF_FFFF);
}

#[test]
fn focused_button_without_color_inherits_default_fore() {
    let mut b = button(0, 1, 3);
    b.focused = true;
    // color 留 UNSET：焦点段继承所在行前景（默认白）。
    let snap = snap(&["aあb"], vec![b]);
    let f = ConsoleFrameComposer::new(cfg()).compose(&snap);
    let d = Frame::decode(&f.bytes).unwrap();

    assert_eq!(d.text_run_count(), 2);
    let r0 = d.text_run(0);
    assert_eq!(d.text_string(r0), "a");
    assert_eq!(r0.color_argb, 0xFFFF_FFFF);
    let r1 = d.text_run(1);
    assert_eq!(d.text_string(r1), "あb");
    assert_eq!(r1.color_argb, 0xFFFF_FFFF);
}

#[test]
fn focused_split_partial_over_style_run() {
    // 整行红色样式；焦点按钮 [1,2) 只覆盖中段，切成 红-黄-红 三段。
    let mut line = TextLine::from_str("abc");
    line.style_runs = vec![StyleRun::span(0, 3, 0xFFFF_0000, color::UNSET, 0, 0)];
    let mut b = button(0, 1, 2);
    b.focused = true;
    b.color = 0xFFFF_FF00;
    let mut snap = snap(&[], vec![b]);
    snap.console.lines = vec![line];
    let f = ConsoleFrameComposer::new(cfg()).compose(&snap);
    let d = Frame::decode(&f.bytes).unwrap();

    assert_eq!(d.text_run_count(), 3);
    let texts: Vec<&str> = (0..d.text_run_count()).map(|i| d.text_string(d.text_run(i))).collect();
    assert_eq!(texts, vec!["a", "b", "c"]);
    // 焦点段用按钮黄；两侧非焦点段沿用样式段红。
    assert_eq!(d.text_run(0).color_argb, 0xFFFF_0000);
    assert_eq!(d.text_run(1).color_argb, 0xFFFF_FF00);
    assert_eq!(d.text_run(2).color_argb, 0xFFFF_0000);
}

#[test]
fn pressed_band_emits_before_text_run_in_command_stream() {
    let mut b = button(0, 0, 2);
    b.pressed = true;
    let snap = snap(&["ab"], vec![b]);
    let f = ConsoleFrameComposer::new(cfg()).compose(&snap);
    let d = Frame::decode(&f.bytes).unwrap();

    // 在命令流里定位第一条底色 RECT 与第一条 TEXT；底色必须先于文本发射。
    let mut band_pos: Option<usize> = None;
    let mut text_pos: Option<usize> = None;
    for i in 0..d.cmd_count() {
        let cmd = d.cmd(i);
        if cmd.op == frame_ir::cmd_op::RECT && band_pos.is_none() {
            band_pos = Some(i);
        }
        if cmd.op == frame_ir::cmd_op::TEXT && text_pos.is_none() {
            text_pos = Some(i);
        }
    }
    assert!(band_pos.is_some(), "应有底色矩形命令");
    assert!(text_pos.is_some(), "应有文本命令");
    assert!(band_pos.unwrap() < text_pos.unwrap(), "底色必须在文本下层（先发射）");
}

#[test]
fn button_rects_and_hit_areas_share_one_formula_across_lines() {
    let snap = snap(&["abc", "aあb"], vec![button(0, 0, 3), button(1, 1, 3)]);
    let f = ConsoleFrameComposer::new(cfg()).compose(&snap);
    let rects = button_rects(&snap.console, &f.lines, &cfg(), None);
    let areas = button_hit_areas(&snap.console, &f.lines, &cfg(), None);

    assert_eq!(rects.len(), areas.len());
    for (r, a) in rects.iter().zip(areas.iter()) {
        assert_eq!(r.button_index, a.button_index);
        assert_eq!(r.line_index, a.line_index);
        let [hx, hy, hw, hh] = a.rect();
        assert_eq!(r.rect, [hx as f32, hy as f32, hw as f32, hh as f32]);
    }
    // 按钮下标回指快照表。
    assert_eq!(snap.console.buttons[rects[0].button_index].line, 0);
}
