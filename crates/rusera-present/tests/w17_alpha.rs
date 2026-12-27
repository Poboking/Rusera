//! W17-L5 present 半透明 alpha 收口：
//! - 行背景 / 样式段背景（text_bg）/ 前景 / 光标不再被 `color::opaque()` 强制 alpha=255；
//! - 显式 alpha（如 `TEXT_BGC` 换算出的 `0x7f336699`）原样进入 headless FrameIR 颜色位；
//! - 旧 24 位 RGB（`0x00RRGGBB`）仍按不透明补 `0xFF`，既有不透明用例行为不变。
//!
//! 合成口径：present 只把 straight ARGB 写进 `RectInst.color` / `TextRun.color_argb`，
//! 自身不做像素 blend；canvas 后端取 alpha 字节走 `PREMULTIPLIED_ALPHA_BLENDING`
//! （内部 Rgba8、surface Bgra8Unorm）。

use rusera_present::*;
use frame_ir::Frame;

fn cfg() -> ComposerConfig {
    ComposerConfig::new(320, 160)
}

fn compose(snap: &DisplaySnapshot) -> ComposedFrame {
    let mut composer = ConsoleFrameComposer::new(cfg());
    composer.compose(snap)
}

#[test]
fn resolve_preserves_explicit_alpha_and_defaults_legacy_rgb() {
    // 半透明 / 不透明显式 ARGB 一律保留，不强制 255。
    assert_eq!(color::resolve(0x7f33_6699), 0x7f33_6699);
    assert_eq!(color::resolve(0x6600_ff00), 0x6600_ff00);
    assert_eq!(color::resolve(0xFF33_6699), 0xFF33_6699);
    // 旧 24 位 RGB（alpha 字节为 0、RGB 非 0）补不透明，保持 W16 行为。
    assert_eq!(color::resolve(0x0033_6699), 0xFF33_6699);
    assert_eq!(color::resolve(0x0000_ff00), 0xFF00_ff00);
    // UNSET 原样（调用方另有 is_set 守卫）。
    assert_eq!(color::resolve(color::UNSET), color::UNSET);
}

#[test]
fn line_and_segment_backgrounds_keep_semitransparent_alpha_in_frame() {
    // TEXT_BGC 0x7f336699（约 50% 不透明）行底；段底 0x66 绿；前景 0x80 红。
    let mut line = TextLine::from_str("ab").with_background(0x7f33_6699);
    line.style_runs.push(StyleRun::span(
        0,
        2,
        0x80FF_0000,
        0x6600_ff00,
        0,
        0,
    ));
    let mut snap = DisplaySnapshot {
        generation: 1,
        ..DisplaySnapshot::default()
    };
    snap.console.lines = vec![line];

    let f = compose(&snap);
    let d = Frame::decode(&f.bytes).expect("headless frame decode");
    assert_eq!(d.rect_count(), 2, "行底 + 段底");
    // r0 = 行背景，r1 = 样式段背景（盖在行底上）。
    assert_eq!(d.rect(0).color, 0x7f33_6699, "行背景 alpha 必须保留");
    assert_eq!(d.rect(1).color, 0x6600_ff00, "text_bg 段背景 alpha 必须保留");
    assert_eq!(d.text_run_count(), 1);
    assert_eq!(d.text_run(0).color_argb, 0x80FF_0000, "半透明前景 alpha 保留");
}

#[test]
fn opaque_and_legacy_rgb_backgrounds_stay_opaque() {
    // 既有不透明用例：显式 0xFF 不变；旧 0x00RRGGBB 经 resolve 补 0xFF。
    let l0 = TextLine::from_str("ab").with_background(0xFF33_6699);
    let l1 = TextLine::from_str("cd").with_background(0x0033_6699);
    let mut snap = DisplaySnapshot {
        generation: 1,
        ..DisplaySnapshot::default()
    };
    snap.console.lines = vec![l0, l1];

    let f = compose(&snap);
    let d = Frame::decode(&f.bytes).expect("headless frame decode");
    assert_eq!(d.rect_count(), 2);
    assert_eq!(d.rect(0).color, 0xFF33_6699);
    assert_eq!(d.rect(1).color, 0xFF33_6699, "旧 24 位 RGB 补不透明");
}

#[test]
fn cursor_rect_keeps_semitransparent_alpha() {
    let mut c = cfg();
    c.show_cursor = true;
    c.cursor_color_argb = 0x7fFF_FFFF;
    let mut snap = DisplaySnapshot {
        generation: 1,
        ..DisplaySnapshot::default()
    };
    snap.console.lines = vec![TextLine::from_str("a")];
    snap.console.cursor = Cursor { line: 0, column: 0 };

    let mut composer = ConsoleFrameComposer::new(c);
    let f = composer.compose_at(&snap, 0);
    assert_eq!(f.rects, 1);
    let d = Frame::decode(&f.bytes).unwrap();
    assert_eq!(d.rect(0).color, 0x7fFF_FFFF, "光标 alpha 保留");
}
