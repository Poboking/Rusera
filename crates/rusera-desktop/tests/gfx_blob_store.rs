//! 宿主端口骨架单测：`GfxBlobStore`（`GfxBlobSource` 实现）与
//! `ConsoleFrameComposer::compose_with_blobs` 的最小闭环。
//!
//! 断言的是：宿主登记的 RGBA8 字节能让 `DisplaySnapshot.gfx` 的可见缓冲
//! 在 FrameIR v5 帧里落成 1 次纹理上传 + 1 条 QuadInst（id / 摆位 / z / alpha / 独立纹理位），
//! 且未知句柄、移除句柄、长度不符时不画也不崩。

use rusera_desktop::GfxBlobStore;
use rusera_present::{
    gfx_format, ComposerConfig, ConsoleFrameComposer, DisplaySnapshot, DisplayState, GfxBufferRef,
};
use frame_ir::Frame;

fn gfx_buf(id: u32, blob: Option<u64>) -> GfxBufferRef {
    GfxBufferRef {
        id,
        w: 2,
        h: 2,
        fmt: gfx_format::RGBA8,
        blob,
        generation: 1,
        x: 10,
        y: 20,
        z: 5,
        visible: true,
        alpha: 200,
        ..GfxBufferRef::default()
    }
}

fn composer() -> ConsoleFrameComposer {
    ConsoleFrameComposer::new(ComposerConfig::new(320, 160))
}

#[test]
fn blob_store_drives_gfx_quad_through_compose_with_blobs() {
    let mut store = GfxBlobStore::new();
    assert!(store.is_empty());
    assert!(store.insert(77, vec![255u8; 2 * 2 * 4]).is_none());
    assert_eq!(store.len(), 1);
    assert!(store.contains(77));

    // 宿主端口 → DisplayState.put_gfx → 快照。
    let mut state = DisplayState::default();
    assert!(state.put_gfx(gfx_buf(9, Some(77))));
    let snap = state.snapshot();

    let mut c = composer();
    let f = c.compose_with_blobs(&snap, 0, &store);
    assert_eq!(f.quads, 1);
    assert_eq!(f.uploads, 1);
    let d = Frame::decode(&f.bytes).unwrap();
    assert_eq!(d.upload_count(), 1);
    assert_eq!(d.quad_count(), 1);
    let q = d.quad(0);
    assert_eq!(q.id, 9);
    assert_eq!((q.dx, q.dy, q.dw, q.dh), (10.0, 20.0, 2.0, 2.0));
    assert_eq!(q.z, 5);
    assert_eq!(q.color, (200u32 << 24) | 0x00FF_FFFF);
    assert_ne!(q.flags & frame_ir::quad_flags::TEX_STANDALONE, 0);

    // 未知句柄：不画不崩（同一合成器复用，脏区仍记旧 gfx）。
    let empty = GfxBlobStore::new();
    let f_unknown = c.compose_with_blobs(&snap, 0, &empty);
    assert_eq!(f_unknown.quads, 0);
    assert_eq!(f_unknown.uploads, 0);

    // 移除后不画。
    assert!(store.remove(77).is_some());
    assert!(!store.contains(77));
    let f_removed = c.compose_with_blobs(&snap, 0, &store);
    assert_eq!(f_removed.quads, 0);
}

#[test]
fn blob_store_length_mismatch_is_skipped_without_panic() {
    let mut store = GfxBlobStore::new();
    store.insert(88, vec![0u8; 3]); // 2x2 RGBA8 需 16 字节
    let mut snap = DisplaySnapshot::default();
    snap.gfx.push(gfx_buf(10, Some(88)));
    let mut c = composer();
    let f = c.compose_with_blobs(&snap, 0, &store);
    assert_eq!(f.quads, 0);
    assert_eq!(f.uploads, 0);
}

#[test]
fn blob_store_clear_and_replace_round_trip() {
    let mut store = GfxBlobStore::new();
    store.insert(1, vec![1u8; 16]);
    let old = store.insert(1, vec![2u8; 16]);
    assert_eq!(old.map(|v| v.len()), Some(16));
    assert_eq!(store.get(1), Some(&vec![2u8; 16][..]));
    store.clear();
    assert!(store.is_empty());
    assert_eq!(store.get(1), None);
}
