//! L13-P4-7：`FrameBuilder::encode_indexed` 随编码同步产出 `FrameMeta`；
//! `FrameMeta::view` 零解析借出的 `Frame` 与 `Frame::decode` 逐项等价，字节与原 `encode` 相同。

use frame_ir::{quad_flags, Clip, Frame, FrameBuilder, QuadInst, RectInst, TextRun, TextStyle};

#[test]
fn encode_indexed_view_matches_decode_without_rescanning_bytes() {
    let mut b = FrameBuilder::new_v5(240, 160);
    b.generation(7)
        .screen_key(11)
        .background(0xFF12_3456)
        .camera(1.0, 2.0, 3.0, 4.0);
    b.upload_persistent_rgba8(
        42,
        2,
        2,
        &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
    );
    b.rect(RectInst::solid(1.0, 2.0, 30.0, 40.0, 0xFFFF_0000));
    b.begin_layer(128, 0);
    b.text_style(valid_style());
    let (off, len) = b.push_text("hello");
    b.text_run(TextRun {
        box_: [4.0, 8.0, 120.0, 28.0],
        str_off: off,
        str_len: len,
        style_id: 0,
        color_argb: 0xFFFF_FFFF,
        flags: 0,
        pad: 0,
        pad2: 0,
        clip: Clip::NONE,
    });
    b.text_advances(0, &[3.5, 7.25]);
    b.quad(QuadInst {
        id: 42,
        dx: 10.0,
        dy: 20.0,
        dw: 2.0,
        dh: 2.0,
        u0: 0.0,
        v0: 0.0,
        u1: 1.0,
        v1: 1.0,
        color: 0xFFFF_FFFF,
        z: 3,
        flags: quad_flags::TEX_STANDALONE,
        blend: 0,
        clip: Clip::NONE,
    });
    b.end_layer();

    let legacy_bytes = b.encode();
    let (bytes, meta) = b.encode_indexed();
    assert_eq!(
        bytes, legacy_bytes,
        "encode/indexed bytes must stay identical"
    );
    assert_eq!(meta.layout(), frame_ir::Layout::V5);

    let decoded = Frame::decode(&bytes).expect("legacy decode valid");
    let view = meta.view(&bytes);

    assert_eq!(view.header, decoded.header);
    assert_eq!(meta.header(), decoded.header);
    assert_eq!(view.header, meta.header());
    assert_eq!(view.layout, decoded.layout);
    assert_eq!(view.upload_count(), decoded.upload_count());
    assert_eq!(view.upload(0), decoded.upload(0));
    assert_eq!(
        view.upload_pixels(&view.upload(0)),
        &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
    );
    assert_eq!(
        view.upload_pixels(&view.upload(0)),
        decoded.upload_pixels(&decoded.upload(0))
    );
    assert_eq!(view.quad_count(), decoded.quad_count());
    assert_eq!(view.quad(0), decoded.quad(0));
    assert_eq!(view.quad_matrix_index(0), decoded.quad_matrix_index(0));
    assert_eq!(view.rect_count(), decoded.rect_count());
    assert_eq!(view.rect(0), decoded.rect(0));
    assert_eq!(view.cmd_count(), decoded.cmd_count());
    assert_eq!(view.spec_count(), decoded.spec_count());
    assert_eq!(view.dirty_rect_count(), decoded.dirty_rect_count());
    assert_eq!(view.text_style_count(), decoded.text_style_count());
    assert_eq!(view.text_style(0), decoded.text_style(0));
    assert_eq!(view.text_run_count(), decoded.text_run_count());
    assert_eq!(view.text_run(0), decoded.text_run(0));
    assert_eq!(view.text_pool(), decoded.text_pool());
    assert_eq!(view.text_string(view.text_run(0)), "hello");
    assert_eq!(view.text_advances(0), decoded.text_advances(0));
    assert_eq!(view.text_advances(0), Some(&[3.5, 7.25][..]));
    assert_eq!(view.ruby_count(), decoded.ruby_count());
}

#[test]
fn encode_indexed_keeps_v4_bytes_and_view_equivalent() {
    let mut b = FrameBuilder::new(64, 32);
    b.generation(1).background(0xFF00_00FF);
    b.text_style(valid_style());
    let (off, len) = b.push_text("v4");
    b.text_run(TextRun {
        box_: [0.0, 0.0, 30.0, 20.0],
        str_off: off,
        str_len: len,
        style_id: 0,
        color_argb: 0xFFFF_FFFF,
        flags: 0,
        pad: 0,
        pad2: 0,
        clip: Clip::NONE,
    });
    let legacy = b.encode();
    let (bytes, meta) = b.encode_indexed();
    assert_eq!(bytes, legacy);
    let d = Frame::decode(&bytes).unwrap();
    let v = meta.view(&bytes);
    assert_eq!(v.header, d.header);
    assert_eq!(v.layout, frame_ir::Layout::V4);
    assert_eq!(v.text_string(v.text_run(0)), "v4");
    assert!(v.text_advances(0).is_none());
    assert_eq!(v.dirty_rect_count(), d.dirty_rect_count());
}

fn valid_style() -> TextStyle {
    let mut style = TextStyle::default();
    style.size_q = 384; // 24 px * 16
    style
}
