//! 图形帧快照定向测试（headless 出图接口，不碰上屏）。
//!
//! 覆盖：
//! 1. 快照反映 GDRAWG / SPRITECREATE 之后的**合成后缓冲**像素（下游只贴纹理，不重算 blit）；
//! 2. CBG 层按 depth 降序排列，未入层缓冲整幅追加；
//! 3. 无调用连续两次快照相等（幂等）；
//! 4. 缓冲尺寸 / RGBA8 长度 = w*h*4。
//!
//! 像素全部由 GCREATE + GSETCOLOR 程序构造（契约允许的最小 fixture），不读图片生成。

use rusera_vm_host::{GfxLayerSnapshot, HostBundle};
use rusera_vm_types::{ErbStr, Value};

fn s(text: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(text)))
}
fn i(v: i64) -> Option<Value> {
    Some(Value::Int(v))
}

/// 构造 4x4 源缓冲：c = 0xFF000000 | (x<<16) | (y<<8)。
fn make_source_buffer(h: &mut HostBundle, gid: i64) {
    assert_eq!(
        h.invoke_stateful_named("GCREATE", &[i(gid), i(4), i(4)]).unwrap(),
        Value::Int(1)
    );
    for y in 0..4 {
        for x in 0..4 {
            let c = 0xFF00_0000 | ((x as u32) << 16) | ((y as u32) << 8);
            assert_eq!(
                h.invoke_stateful_named("GSETCOLOR", &[i(gid), i(c as i64), i(x), i(y)])
                    .unwrap(),
                Value::Int(1)
            );
        }
    }
}

fn rgba_pixel(layer: &GfxLayerSnapshot, x: i32, y: i32) -> [u8; 4] {
    let idx = (y as usize * layer.w as usize + x as usize) * 4;
    [
        layer.rgba8[idx],
        layer.rgba8[idx + 1],
        layer.rgba8[idx + 2],
        layer.rgba8[idx + 3],
    ]
}

#[test]
fn snapshot_reflects_composed_buffers_and_cbg_order() {
    let mut h = HostBundle::new();
    make_source_buffer(&mut h, 1);
    // 目标 6x6：GDRAWG 把源矩形 (1,1,2,2) 贴到 (2,1)，1:1。
    assert_eq!(
        h.invoke_stateful_named("GCREATE", &[i(2), i(6), i(6)]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        h.invoke_stateful_named(
            "GDRAWG",
            &[i(2), i(1), i(2), i(1), i(2), i(2), i(1), i(1), i(2), i(2)]
        )
        .unwrap(),
        Value::Int(1)
    );
    // 登记静态精灵 FACE ← 缓冲 1（2 参，整幅）。
    assert_eq!(
        h.invoke_stateful_named("SPRITECREATE", &[s("FACE"), i(1)]).unwrap(),
        Value::Int(1)
    );

    // 两条 CBG 层：depth 20 挂缓冲 1，depth 10 挂合成后缓冲 2。
    assert_eq!(
        h.invoke_stateful_named("CBGSETG", &[i(1), i(0), i(0), i(20)])
            .unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        h.invoke_stateful_named("CBGSETG", &[i(2), i(3), i(4), i(10)])
            .unwrap(),
        Value::Int(1)
    );

    let layers = h.gfx_frame_snapshot();
    assert_eq!(layers.len(), 2, "两个已创建缓冲各一层");

    // 上屏顺序 = depth 降序：20 → 10。
    assert_eq!(layers[0].z, 20);
    assert_eq!(layers[1].z, 10);
    assert_eq!(layers[0].id, 1);
    assert_eq!(layers[1].id, 2);

    // 纹理尺寸与 RGBA8 长度。
    let src = &layers[0];
    assert_eq!((src.w, src.h), (4, 4));
    assert_eq!(src.rgba8.len(), 4 * 4 * 4);
    let composed = &layers[1];
    assert_eq!((composed.w, composed.h), (6, 6));
    assert_eq!(composed.rgba8.len(), 6 * 6 * 4);

    // 合成后缓冲 2 的像素 = blit 源矩形对应像素（下游不再重算 blit）。
    assert_eq!(rgba_pixel(composed, 2, 1), [0x01, 0x01, 0x00, 0xFF]);
    assert_eq!(rgba_pixel(composed, 3, 2), [0x02, 0x02, 0x00, 0xFF]);
    // 目标区外保持透明黑。
    assert_eq!(rgba_pixel(composed, 0, 0), [0, 0, 0, 0]);

    // 源缓冲 1 首像素 = 0xFF000000（x=0,y=0）。
    assert_eq!(rgba_pixel(src, 0, 0), [0x00, 0x00, 0x00, 0xFF]);

    // 放置矩形：CBG 层 x/y 落位；精灵记录整幅源矩形。
    assert_eq!((src.x, src.y), (0, 0));
    assert_eq!((src.dst_w, src.dst_h), (4, 4));
    assert_eq!((src.sx, src.sy, src.sw, src.sh), (0, 0, 4, 4));
    assert_eq!((composed.x, composed.y), (3, 4));
    assert_eq!((composed.dst_w, composed.dst_h), (6, 6));
    assert!(src.visible && composed.visible);
}

#[test]
fn unreferenced_buffer_gets_full_frame_placement() {
    let mut h = HostBundle::new();
    assert_eq!(
        h.invoke_stateful_named("GCREATE", &[i(3), i(3), i(2)]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        h.invoke_stateful_named("GSETCOLOR", &[i(3), i(0xFF11_2233), i(0), i(0)])
            .unwrap(),
        Value::Int(1)
    );

    let layers = h.gfx_frame_snapshot();
    assert_eq!(layers.len(), 1);
    let layer = &layers[0];
    assert_eq!(layer.id, 3);
    assert_eq!((layer.w, layer.h), (3, 2));
    assert_eq!(layer.rgba8.len(), 3 * 2 * 4);
    assert_eq!((layer.x, layer.y), (0, 0));
    assert_eq!((layer.dst_w, layer.dst_h), (3, 2));
    assert_eq!((layer.sx, layer.sy, layer.sw, layer.sh), (0, 0, 3, 2));
    assert!(layer.visible);
    assert_eq!(rgba_pixel(layer, 0, 0), [0x11, 0x22, 0x33, 0xFF]);
}

#[test]
fn snapshot_is_idempotent_without_intervening_calls() {
    let mut h = HostBundle::new();
    make_source_buffer(&mut h, 1);
    assert_eq!(
        h.invoke_stateful_named("GCREATE", &[i(2), i(6), i(6)]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        h.invoke_stateful_named(
            "GDRAWG",
            &[i(2), i(1), i(0), i(0), i(6), i(6), i(0), i(0), i(4), i(4)]
        )
        .unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        h.invoke_stateful_named("CBGSETG", &[i(2), i(1), i(2), i(5)])
            .unwrap(),
        Value::Int(1)
    );

    let first = h.gfx_frame_snapshot();
    let second = h.gfx_frame_snapshot();
    assert_eq!(first, second, "无调用连续两次快照相等");
    assert!(!first.is_empty());
}

#[test]
fn empty_host_snapshot_is_empty() {
    let h = HostBundle::new();
    assert!(h.gfx_frame_snapshot().is_empty());
}
