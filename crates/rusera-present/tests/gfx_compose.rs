//! W12-DISPLAY2 合成器缺口定向单测：BGRA8 上传转换、源子矩形（uv）、目标尺寸、
//! 裁剪矩形、层序（z 稳定升序）、混合透传，以及非法子矩形的拒画。
//!
//! 锚：C# `GDRAWG(ID, srcID, destX, destY, destWidth, destHeight, srcX, srcY,
//! srcWidth, srcHeight)` 把 `srcRect` 与 `destRect` 分开传入 `DrawBitmap`
//! （`emuera-skia-4.981/Emuera/UI/Game/image/GraphicsImage.cs:522-534`；带 CM 版
//! `:539-560`）。层序按 z 稳定升序发射（compose.rs gfx 排序块，C# zdepth 锚
//! EmueraConsole.cs:45/64/623-669）；alpha 混合由 canvas/skia 提交层按 `blend` 字段
//! 合成，present 只透传 `GfxBufferRef.blend`/alpha，不实现屏幕混合核（C# 侧混合在
//! GraphicsImage.DrawBitmap 经 GDI+/Skia 完成，无独立纯函数锚）。

use std::collections::HashMap;

use rusera_present::*;
use frame_ir::{cmd_op, Clip, Frame};

struct MapBlobs(HashMap<BlobId, Vec<u8>>);

impl GfxBlobSource for MapBlobs {
    fn rgba8(&self, blob: BlobId) -> Option<&[u8]> {
        self.0.get(&blob).map(Vec::as_slice)
    }
}

fn cfg() -> ComposerConfig {
    ComposerConfig::new(320, 160)
}

fn buf(id: u32, w: u32, h: u32, fmt: u8, blob: u64) -> GfxBufferRef {
    GfxBufferRef {
        id,
        w,
        h,
        fmt,
        blob: Some(blob),
        generation: 1,
        x: 10,
        y: 20,
        z: 0,
        visible: true,
        alpha: 255,
        ..GfxBufferRef::default()
    }
}

fn snap_with(gfx: Vec<GfxBufferRef>) -> DisplaySnapshot {
    let mut s = DisplaySnapshot {
        generation: 1,
        ..DisplaySnapshot::default()
    };
    s.gfx = gfx;
    s
}

#[test]
fn bgra8_is_converted_to_rgba8_before_upload() {
    // 2x1 BGRA：像素0 = B1,G2,R3,A4；像素1 = B10,G20,R30,A40。
    let mut blobs = MapBlobs(HashMap::new());
    blobs.0.insert(7, vec![1, 2, 3, 4, 10, 20, 30, 40]);
    let snap = snap_with(vec![buf(3, 2, 1, gfx_format::BGRA8, 7)]);

    let f = ConsoleFrameComposer::new(cfg()).compose_with_blobs(&snap, 0, &blobs);
    assert_eq!(f.uploads, 1);
    assert_eq!(f.quads, 1);

    let d = Frame::decode(&f.bytes).unwrap();
    assert_eq!(d.upload_count(), 1);
    let u = d.upload(0);
    assert_eq!((u.id, u.w, u.h), (3, 2, 1));
    assert_eq!(u.format, frame_ir::AtlasFormat::Rgba8);
    // 上传字节已交换 R/B：R3,G2,B1,A4 / R30,G20,B10,A40。
    assert_eq!(
        d.upload_pixels(&u),
        &[3, 2, 1, 4, 30, 20, 10, 40][..],
        "BGRA8 上传前必须逐像素交换 R/B"
    );

    let q = d.quad(0);
    assert_eq!((q.u0, q.v0, q.u1, q.v1), (0.0, 0.0, 1.0, 1.0));
    assert_eq!((q.dw, q.dh), (2.0, 1.0));
}

#[test]
fn src_rect_maps_to_uv_subrect_and_dest_size_independent_of_source() {
    let mut blobs = MapBlobs(HashMap::new());
    blobs.0.insert(1, vec![9u8; 4 * 4 * 4]);
    let mut b = buf(5, 4, 4, gfx_format::RGBA8, 1);
    b.x = 5;
    b.y = 6;
    b.dw = 8;
    b.dh = 4;
    b.src_rect = [1, 2, 2, 1];
    let snap = snap_with(vec![b]);

    let f = ConsoleFrameComposer::new(cfg()).compose_with_blobs(&snap, 0, &blobs);
    let d = Frame::decode(&f.bytes).unwrap();
    let q = d.quad(0);
    assert_eq!((q.dx, q.dy), (5.0, 6.0));
    // destRect 的宽高独立于 srcRect（C# GraphicsImage.cs:522-534 同口径）。
    assert_eq!((q.dw, q.dh), (8.0, 4.0));
    assert_eq!((q.u0, q.v0, q.u1, q.v1), (0.25, 0.5, 0.75, 0.75));

    // 脏矩形按目标矩形（不是缓冲原尺寸）。
    assert_eq!(f.dirty_regions.len(), 1);
    assert_eq!(f.dirty_regions[0].kind, DirtyKind::Gfx);
    assert_eq!(f.dirty_regions[0].rect, [5.0, 6.0, 8.0, 4.0]);

    // dw/dh 为 0 = 用原尺寸。
    let mut b2 = buf(6, 4, 4, gfx_format::RGBA8, 1);
    assert_eq!((b2.dw, b2.dh), (0, 0));
    b2.src_rect = [0, 0, 4, 4];
    let f2 = ConsoleFrameComposer::new(cfg()).compose_with_blobs(&snap_with(vec![b2]), 0, &blobs);
    let d2 = Frame::decode(&f2.bytes).unwrap();
    let q2 = d2.quad(0);
    assert_eq!((q2.dw, q2.dh), (4.0, 4.0));
    assert_eq!((q2.u0, q2.v0, q2.u1, q2.v1), (0.0, 0.0, 1.0, 1.0));
}

#[test]
fn dest_size_change_marks_old_rect_dirty() {
    let mut blobs = MapBlobs(HashMap::new());
    blobs.0.insert(1, vec![0u8; 2 * 2 * 4]);
    let mut composer = ConsoleFrameComposer::new(cfg());
    let mut b = buf(9, 2, 2, gfx_format::RGBA8, 1);
    b.dw = 4;
    let f1 = composer.compose_with_blobs(&snap_with(vec![b]), 0, &blobs);
    assert_eq!(f1.dirty_regions[0].rect, [10.0, 20.0, 4.0, 2.0]);

    b.dw = 8;
    let f2 = composer.compose_with_blobs(&snap_with(vec![b]), 0, &blobs);
    assert_eq!(f2.dirty_regions.len(), 1);
    assert_eq!(f2.dirty_regions[0].rect, [10.0, 20.0, 4.0, 2.0]);
    let d2 = Frame::decode(&f2.bytes).unwrap();
    assert_eq!((d2.quad(0).dw, d2.quad(0).dh), (8.0, 2.0));
}

#[test]
fn clip_rect_passes_through_and_empty_box_means_no_clip() {
    let mut blobs = MapBlobs(HashMap::new());
    blobs.0.insert(1, vec![0u8; 2 * 2 * 4]);
    let mut clipped = buf(1, 2, 2, gfx_format::RGBA8, 1);
    clipped.clip = [5, 6, 20, 30];
    let mut empty = buf(2, 2, 2, gfx_format::RGBA8, 1);
    empty.clip = [10, 10, 5, 5]; // x1 <= x0：空盒 = 不裁剪
    let snap = snap_with(vec![clipped, empty]);

    let f = ConsoleFrameComposer::new(cfg()).compose_with_blobs(&snap, 0, &blobs);
    let d = Frame::decode(&f.bytes).unwrap();
    let q0 = d.quad(0);
    assert_eq!(q0.id, 1);
    assert_eq!(q0.clip, Clip::rect(5.0, 6.0, 20.0, 30.0));
    assert!(q0.clip.is_active());
    let q1 = d.quad(1);
    assert_eq!(q1.id, 2);
    assert_eq!(q1.clip, Clip::NONE);
    assert!(!q1.clip.is_active());
}

#[test]
fn quads_are_emitted_in_stable_ascending_z_order() {
    let mut blobs = MapBlobs(HashMap::new());
    for i in 0..=4u64 {
        blobs.0.insert(i, vec![0u8; 2 * 2 * 4]);
    }
    // 快照顺序：z=5(id1), z=-1(id2), z=2(id3), z=-1(id4)。
    let mut g = Vec::new();
    for (id, z) in [(1u32, 5i16), (2, -1), (3, 2), (4, -1)] {
        let mut b = buf(id, 2, 2, gfx_format::RGBA8, id as u64);
        b.z = z;
        g.push(b);
    }
    let f = ConsoleFrameComposer::new(cfg()).compose_with_blobs(&snap_with(g), 0, &blobs);
    assert_eq!(f.quads, 4);
    let d = Frame::decode(&f.bytes).unwrap();
    let ids: Vec<u64> = (0..d.quad_count()).map(|i| d.quad(i).id).collect();
    // z 升序；同 z（-1）保持快照顺序 2 在 4 前（稳定排序）。
    assert_eq!(ids, vec![2, 4, 3, 1]);
    let zs: Vec<i16> = (0..d.quad_count()).map(|i| d.quad(i).z).collect();
    assert_eq!(zs, vec![-1, -1, 2, 5]);
    // 上传也按同一发射序。
    let ups: Vec<u64> = (0..d.upload_count()).map(|i| d.upload(i).id).collect();
    assert_eq!(ups, vec![2, 4, 3, 1]);
}

#[test]
fn unchanged_gfx_is_touched_not_reuploaded_and_generation_change_reuploads() {
    let mut blobs = MapBlobs(HashMap::new());
    let payload = [1u8, 2, 3, 255].repeat(4);
    blobs.0.insert(7, payload.clone());
    let mut b = buf(3, 2, 2, gfx_format::RGBA8, 7);
    let mut snap = snap_with(vec![b]);
    let mut composer = ConsoleFrameComposer::new(cfg());
    composer.set_gfx_residency_enabled(true);
    let first = composer.compose_with_blobs(&snap, 0, &blobs);
    assert_eq!(first.uploads, 1, "first frame carries full pixels");
    let d1 = Frame::decode(&first.bytes).unwrap();
    assert_eq!(d1.upload(0).data_len, 16);

    // 同 id/同 generation/同尺寸/同格式：只发零字节 touch，不再转换/拷贝/重传整图。
    let second = composer.compose_with_blobs(&snap, 0, &blobs);
    assert_eq!(
        second.uploads, 0,
        "unchanged resident gfx must not be re-uploaded"
    );
    assert_eq!(
        second.quads, 1,
        "quad still drawn against the resident texture"
    );
    let decoded = Frame::decode(&second.bytes).unwrap();
    assert_eq!(decoded.upload_count(), 1, "one zero-byte touch entry");
    let touch = decoded.upload(0);
    assert_eq!(
        (touch.id, touch.data_len),
        (3, 0),
        "touch_texture carries no payload"
    );
    assert_ne!(touch.flags & frame_ir::upload_flags::PERSISTENT, 0);
    assert!(
        second.bytes.len() < first.bytes.len(),
        "touch-only frame must be smaller than the full-payload frame"
    );

    // generation 换代：整幅重传新内容（不再是 touch）。
    b.generation = 2;
    snap.gfx[0] = b;
    let third = composer.compose_with_blobs(&snap, 0, &blobs);
    assert_eq!(third.uploads, 1, "new generation forces full upload");
    let d3 = Frame::decode(&third.bytes).unwrap();
    let up = d3.upload(0);
    assert_eq!(up.data_len, 16);
    assert_eq!(d3.upload_pixels(&up), &payload[..]);

    // 渲染侧回报纹理丢失（LRU 淘汰/设备重建）：同代次也必须重新整幅上传。
    composer.note_missing_textures(&[3]);
    let fourth = composer.compose_with_blobs(&snap, 0, &blobs);
    assert_eq!(
        fourth.uploads, 1,
        "missing-texture feedback invalidates upload memory"
    );
    let d4 = Frame::decode(&fourth.bytes).unwrap();
    assert_eq!(d4.upload(0).data_len, 16);

    // reset() 清空脏记忆的同时清空上传记忆。
    composer.reset();
    let fifth = composer.compose_with_blobs(&snap, 0, &blobs);
    assert_eq!(
        fifth.uploads, 1,
        "reset() forgets uploaded gfx and re-sends pixels"
    );
}

#[test]
fn gfx_upload_cache_invalidates_on_format_or_size_change_without_reconverting_on_hit() {
    let mut blobs = MapBlobs(HashMap::new());
    // 2x1 BGRA：像素0 = B1,G2,R3,A4；像素1 = B10,G20,R30,A40。
    blobs.0.insert(7, vec![1, 2, 3, 4, 10, 20, 30, 40]);
    let mut b = buf(4, 2, 1, gfx_format::BGRA8, 7);
    let mut snap = snap_with(vec![b]);
    let mut composer = ConsoleFrameComposer::new(cfg());
    composer.set_gfx_residency_enabled(true);
    let first = composer.compose_with_blobs(&snap, 0, &blobs);
    assert_eq!(first.uploads, 1);
    let d1 = Frame::decode(&first.bytes).unwrap();
    assert_eq!(
        d1.upload_pixels(&d1.upload(0)),
        &[3, 2, 1, 4, 30, 20, 10, 40][..]
    );

    // 同 BGRA 再来一帧：命中缓存，不再做逐像素 R/B 交换，也不带载荷。
    let second = composer.compose_with_blobs(&snap, 0, &blobs);
    assert_eq!(second.uploads, 0);
    let d2 = Frame::decode(&second.bytes).unwrap();
    assert_eq!(d2.upload(0).data_len, 0);

    // 格式变化（同 id/generation/尺寸）：缓存失效并重传，新格式直接 RGBA。
    b.fmt = gfx_format::RGBA8;
    snap.gfx[0] = b;
    let third = composer.compose_with_blobs(&snap, 0, &blobs);
    assert_eq!(third.uploads, 1, "format change invalidates cache");
    let d3 = Frame::decode(&third.bytes).unwrap();
    assert_eq!(
        d3.upload_pixels(&d3.upload(0)),
        &[1, 2, 3, 4, 10, 20, 30, 40][..]
    );

    // 尺寸变化：缓存失效并重传。
    let mut big = buf(4, 4, 1, gfx_format::RGBA8, 7);
    big.w = 4;
    blobs.0.insert(7, vec![9u8; 16]);
    snap.gfx[0] = big;
    let fourth = composer.compose_with_blobs(&snap, 0, &blobs);
    assert_eq!(fourth.uploads, 1, "size change invalidates cache");
    let d4 = Frame::decode(&fourth.bytes).unwrap();
    assert_eq!(d4.upload(0).w, 4);
    assert_eq!(d4.upload(0).data_len, 16);
}

/// 安全默认：未接入渲染回执的宿主（desktop 现状）默认 fail-open，每帧整幅上传；
/// 只有显式开启驻留快路径后才可能只发 touch；开启后依赖 `note_missing_textures`
/// 失效，退回关闭时立即清记忆且下一帧恢复整幅上传。
#[test]
fn gfx_residency_defaults_to_fail_open_and_requires_explicit_opt_in() {
    let mut blobs = MapBlobs(HashMap::new());
    let payload = [9u8, 8, 7, 255].repeat(4);
    blobs.0.insert(7, payload.clone());
    let snap = snap_with(vec![buf(3, 2, 2, gfx_format::BGRA8, 7)]);
    let mut composer = ConsoleFrameComposer::new(cfg());
    assert!(
        !composer.gfx_residency_enabled(),
        "safe default must be opt-in"
    );

    // 默认：两帧都是完整载荷（BGRA→RGBA 每帧转换），不可能出现只有 touch 的帧。
    for _ in 0..2 {
        let f = composer.compose_with_blobs(&snap, 0, &blobs);
        assert_eq!(f.uploads, 1);
        let d = Frame::decode(&f.bytes).unwrap();
        assert_eq!(
            d.upload(0).data_len,
            16,
            "fail-open frame always carries pixels"
        );
        assert_eq!(d.upload_pixels(&d.upload(0)), &[7, 8, 9, 255].repeat(4)[..]);
        assert!(
            composer.resident_gfx_ids().is_empty(),
            "no residency memory while disabled"
        );
    }

    // 显式开启：首帧冷上传建立驻留记忆，次帧才允许零字节 touch。
    composer.set_gfx_residency_enabled(true);
    let cold = composer.compose_with_blobs(&snap, 0, &blobs);
    assert_eq!(cold.uploads, 1);
    assert_eq!(composer.resident_gfx_ids(), vec![3]);
    let hit = composer.compose_with_blobs(&snap, 0, &blobs);
    assert_eq!(hit.uploads, 0);
    assert_eq!(Frame::decode(&hit.bytes).unwrap().upload(0).data_len, 0);

    // 渲染回执：被淘汰 id 从记忆移除，下一帧重新整幅上传。
    composer.note_missing_textures(&[3]);
    assert!(composer.resident_gfx_ids().is_empty());
    let healed = composer.compose_with_blobs(&snap, 0, &blobs);
    assert_eq!(healed.uploads, 1);
    assert_eq!(Frame::decode(&healed.bytes).unwrap().upload(0).data_len, 16);

    // 退回安全默认：清空驻留记忆，下一帧整幅上传。
    composer.set_gfx_residency_enabled(false);
    assert!(composer.resident_gfx_ids().is_empty());
    let off = composer.compose_with_blobs(&snap, 0, &blobs);
    assert_eq!(off.uploads, 1);
    assert_eq!(Frame::decode(&off.bytes).unwrap().upload(0).data_len, 16);
}

#[test]
fn negative_ypos_inline_image_emits_before_its_line_text_and_nonnegative_after() {
    let mut blobs = MapBlobs(HashMap::new());
    for id in [11u32, 12, 13] {
        blobs.0.insert(u64::from(id), vec![0u8; 2 * 2 * 4]);
    }
    // cfg 行高 28px；宿主把 ypos 投影为 y = parent_line * 28 + ypos。
    let mk = |id: u32, line: u32, y: i32| {
        let mut b = buf(id, 2, 2, gfx_format::RGBA8, u64::from(id));
        b.kind = GfxComponentKind::ImageLayer;
        b.parent_line = Some(line);
        b.y = y;
        b
    };
    let above0 = mk(11, 0, -5); // 行 0 上方：y < 0*28
    let above1 = mk(12, 1, 24); // 行 1 上方：ypos = -4
    let below1 = mk(13, 1, 31); // 行 1 下方：ypos = +3
    let mut snap = snap_with(vec![below1, above1, above0]);
    snap.console.lines = vec![TextLine::from_str("L0"), TextLine::from_str("L1")];

    let f = ConsoleFrameComposer::new(cfg()).compose_with_blobs(&snap, 0, &blobs);
    assert_eq!(f.quads, 3);
    let d = Frame::decode(&f.bytes).unwrap();
    let mut text_pos: HashMap<u32, usize> = HashMap::new();
    let mut quad_pos: HashMap<u64, usize> = HashMap::new();
    for i in 0..d.cmd_count() {
        let c = d.cmd(i);
        match c.op {
            cmd_op::TEXT => {
                text_pos.insert(c.index, i);
            }
            cmd_op::QUAD => {
                quad_pos.insert(d.quad(c.index as usize).id, i);
            }
            _ => {}
        }
    }
    assert!(
        quad_pos[&11] < text_pos[&0],
        "line0 上方图必须早于 line0 文字"
    );
    assert!(
        quad_pos[&12] < text_pos[&1],
        "line1 上方图必须早于 line1 文字"
    );
    assert!(
        quad_pos[&12] > text_pos[&0],
        "line1 上方图仍晚于上一行文字（按行序）"
    );
    assert!(
        quad_pos[&13] > text_pos[&1],
        "ypos>=0 的图仍在 line1 文字之后"
    );
}

#[test]
fn offscreen_inline_images_emit_in_parent_line_then_id_order() {
    let mut blobs = MapBlobs(HashMap::new());
    for id in [1u32, 3, 9] {
        blobs.0.insert(u64::from(id), vec![0u8; 2 * 2 * 4]);
    }
    let mk = |id: u32, line: u32| {
        let mut b = buf(id, 2, 2, gfx_format::RGBA8, u64::from(id));
        b.parent_line = Some(line);
        b
    };
    let forward = vec![mk(3, 5), mk(9, 2), mk(1, 2)];
    let reversed = vec![mk(1, 2), mk(9, 2), mk(3, 5)];
    let f1 = ConsoleFrameComposer::new(cfg()).compose_with_blobs(&snap_with(forward), 0, &blobs);
    let f2 = ConsoleFrameComposer::new(cfg()).compose_with_blobs(&snap_with(reversed), 0, &blobs);
    assert_eq!(
        f1.bytes, f2.bytes,
        "frame bytes must not depend on gfx input order"
    );
    let d = Frame::decode(&f1.bytes).unwrap();
    let ids: Vec<u64> = (0..d.quad_count()).map(|i| d.quad(i).id).collect();
    assert_eq!(ids, vec![1, 9, 3]);
}

#[test]
fn blend_mode_is_passed_through_to_quad() {
    let mut blobs = MapBlobs(HashMap::new());
    blobs.0.insert(1, vec![0u8; 2 * 2 * 4]);
    let mut b = buf(1, 2, 2, gfx_format::RGBA8, 1);
    b.blend = 3;
    let f = ConsoleFrameComposer::new(cfg()).compose_with_blobs(&snap_with(vec![b]), 0, &blobs);
    let d = Frame::decode(&f.bytes).unwrap();
    assert_eq!(d.quad(0).blend, 3);
    assert_ne!(d.quad(0).flags & frame_ir::quad_flags::TEX_STANDALONE, 0);
}

#[test]
fn out_of_bounds_or_zero_src_rect_skips_draw_without_panicking() {
    let mut blobs = MapBlobs(HashMap::new());
    blobs.0.insert(1, vec![0u8; 4 * 4 * 4]);
    for rect in [[3, 0, 2, 1], [0, 4, 1, 1], [1, 1, 0, 1], [0, 0, 1, 0]] {
        let mut b = buf(1, 4, 4, gfx_format::RGBA8, 1);
        b.src_rect = rect;
        let f = ConsoleFrameComposer::new(cfg()).compose_with_blobs(&snap_with(vec![b]), 0, &blobs);
        assert_eq!(f.uploads, 0, "越界子矩形 {rect:?} 不应上传");
        assert_eq!(f.quads, 0, "越界子矩形 {rect:?} 不应画 quad");
    }
}

#[test]
fn short_bgra_payload_is_skipped() {
    // BGRA8 载荷长度不足 w*h*4：拒画且不崩。
    let mut blobs = MapBlobs(HashMap::new());
    blobs.0.insert(1, vec![0u8; 3 * 4 * 4 - 1]);
    let f = ConsoleFrameComposer::new(cfg()).compose_with_blobs(
        &snap_with(vec![buf(1, 4, 4, gfx_format::BGRA8, 1)]),
        0,
        &blobs,
    );
    assert_eq!((f.uploads, f.quads), (0, 0));
}

#[test]
fn r8_expands_to_grayscale_rgba8_before_upload() {
    // 2x2 R8：单通道按灰度展开 `[v, v, v, 255]`（本地离线兼容口径，权威锚与阻塞见 compose.rs R8 注释）。
    let mut blobs = MapBlobs(HashMap::new());
    blobs.0.insert(2, vec![10, 20, 30, 40]);
    let f = ConsoleFrameComposer::new(cfg()).compose_with_blobs(
        &snap_with(vec![buf(2, 2, 2, gfx_format::R8, 2)]),
        0,
        &blobs,
    );
    assert_eq!((f.uploads, f.quads), (1, 1));
    let d = Frame::decode(&f.bytes).unwrap();
    let u = d.upload(0);
    assert_eq!(
        d.upload_pixels(&u),
        &[10, 10, 10, 255, 20, 20, 20, 255, 30, 30, 30, 255, 40, 40, 40, 255][..]
    );

    // 载荷长度不足 w*h*1：拒画。
    let mut short = MapBlobs(HashMap::new());
    short.0.insert(3, vec![0u8; 3]);
    let f2 = ConsoleFrameComposer::new(cfg()).compose_with_blobs(
        &snap_with(vec![buf(3, 2, 2, gfx_format::R8, 3)]),
        0,
        &short,
    );
    assert_eq!((f2.uploads, f2.quads), (0, 0));
}

#[test]
fn inline_image_is_emitted_within_line_order_after_line1_before_line2() {
    // 内联 `<img>`（带 parent_line）并入文本行序流：随所属行文字之后发射，下一行文字
    // 照常压在它之上。顺序断言（不比像素）：quad 命令落在第 1 行 TEXT 之后、第 2 行
    // TEXT 之前。对齐 C# HTML 节点按文档序绘制（EmueraConsole.cs:1958-2007）。
    let mut blobs = MapBlobs(HashMap::new());
    blobs.0.insert(1, vec![0u8; 2 * 2 * 4]);
    let mut img = buf(7, 2, 2, gfx_format::RGBA8, 1);
    img.kind = GfxComponentKind::ImageLayer;
    img.parent_line = Some(0);

    let mut snap = snap_with(vec![img]);
    snap.console.lines = vec![
        TextLine::from_str("L1"),
        TextLine::from_str("L2"),
        TextLine::from_str("L3"),
    ];

    let f = ConsoleFrameComposer::new(cfg()).compose_with_blobs(&snap, 0, &blobs);
    assert_eq!(f.quads, 1);
    let d = Frame::decode(&f.bytes).unwrap();

    let mut text_pos: HashMap<u32, usize> = HashMap::new();
    let mut quad_pos: Option<usize> = None;
    for i in 0..d.cmd_count() {
        let c = d.cmd(i);
        match c.op {
            cmd_op::TEXT => {
                text_pos.insert(c.index, i);
            }
            cmd_op::QUAD => {
                quad_pos = Some(i);
            }
            _ => {}
        }
    }
    let q = quad_pos.expect("内联图应发射一条 quad");
    let p_l1 = text_pos[&0];
    let p_l2 = text_pos[&1];
    assert!(
        p_l1 < q,
        "内联图应在第 1 行文字之后发射（流位置 {p_l1} >= {q}）"
    );
    assert!(
        q < p_l2,
        "内联图应在第 2 行文字之前发射（流位置 {q} >= {p_l2}）"
    );
}
