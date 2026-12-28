//! W25-L4 批次 B1：GraphicsBuffer 预算公式 / LRU 逐出与 releaseUnused / PNG 降级晋升 + strokeRect。
//! 锚：`core/host/GraphicsBuffer.kt:1956-2016,2308-2920,1380-1407,3016-3094`。

use rusera_vm_host::graphics_buffer::GraphicsPool;
use rusera_vm_host::host_logic::{
    default_native_pixel_budget_bytes, default_pixel_budget_bytes, heap_headroom_pixel_budget,
    heap_safety_line_bytes, shared_native_pixel_budget_bytes, shared_pixel_budget_bytes,
    stroke_rect, ByteLimit, GraphicsEvictionController, NativePixelQuota,
};

const MIB: i64 = 1024 * 1024;

#[test]
fn budget_formulas_match_kotlin_caps_and_overrides() {
    let max = 512 * MIB;
    // pixel = max/4 = 128 MiB；native = min(max/2, 384 MiB) = 256 MiB。
    assert_eq!(default_pixel_budget_bytes(max), ByteLimit::Bytes(128 * MIB));
    assert_eq!(default_native_pixel_budget_bytes(max), ByteLimit::Bytes(256 * MIB));
    // 1 GiB 档 native 被 384 MiB 天花板截断。
    assert_eq!(default_native_pixel_budget_bytes(1024 * MIB), ByteLimit::Bytes(384 * MIB));
    // 不可知堆 → Unlimited（闸不生效），不是数值 MAX。
    assert_eq!(default_pixel_budget_bytes(i64::MAX), ByteLimit::Unlimited);
    assert_eq!(default_native_pixel_budget_bytes(0), ByteLimit::Unlimited);

    // 像素覆写：>0 生效；0/负回落默认。
    assert_eq!(shared_pixel_budget_bytes(max, Some(100)), ByteLimit::Bytes(100));
    assert_eq!(shared_pixel_budget_bytes(max, Some(0)), ByteLimit::Bytes(128 * MIB));
    assert_eq!(shared_pixel_budget_bytes(max, Some(-1)), ByteLimit::Bytes(128 * MIB));
    assert_eq!(shared_pixel_budget_bytes(max, None), ByteLimit::Bytes(128 * MIB));

    // native 覆写：>=0 即生效（0 = 关 native 路）；负数回落。
    assert_eq!(shared_native_pixel_budget_bytes(max, Some(0)), ByteLimit::Bytes(0));
    assert_eq!(shared_native_pixel_budget_bytes(max, Some(12345)), ByteLimit::Bytes(12345));
    assert_eq!(shared_native_pixel_budget_bytes(max, Some(-1)), ByteLimit::Bytes(256 * MIB));

    // 安全线 = max*80%（整数先除后乘，与 Kotlin 同序）。
    assert_eq!(heap_safety_line_bytes(max), ByteLimit::Bytes(max / 100 * 80));
    assert_eq!(heap_safety_line_bytes(i64::MAX), ByteLimit::Unlimited);

    // 堆余量：安全线 − max(0, 已用 − 驻留)，下限 0。
    let used = max * 9 / 10;
    let resident = 128 * MIB;
    let ByteLimit::Bytes(line) = heap_safety_line_bytes(max) else { panic!("known heap") };
    let expected = ByteLimit::Bytes((line - (used - resident).max(0)).max(0));
    assert_eq!(heap_headroom_pixel_budget(used, resident, max), expected);
    // 非像素占用 ≥ 安全线 → 余量夹 0。
    assert_eq!(heap_headroom_pixel_budget(max, 0, max), ByteLimit::Bytes(0));
    // 并发换代一瞬 resident > used：非像素夹 0，余量回到整条安全线。
    assert_eq!(heap_headroom_pixel_budget(used, i64::MAX, max), ByteLimit::Bytes(line));
    assert_eq!(heap_headroom_pixel_budget(0, 0, i64::MAX), ByteLimit::Unlimited);

    // 有限 0 是「关闭」而非「不限」；Unlimited 也不与任意有限值相等。
    let mut disabled = NativePixelQuota::with_limit(ByteLimit::Bytes(0));
    assert!(!disabled.try_reserve(1));
    assert_eq!(disabled.resident_bytes(), 0);
    let mut unlimited = NativePixelQuota::with_limit(ByteLimit::Unlimited);
    assert!(unlimited.try_reserve(i64::MAX));
    assert_eq!(unlimited.resident_bytes(), i64::MAX);
}

#[test]
fn lru_evict_and_release_unused_dispose_real_buffers() {
    let mut pool = GraphicsPool::default();
    pool.get(1).create(10, 10); // 400 B
    pool.get(2).create(20, 10); // 800 B
    pool.get(3).create(5, 5); // 100 B

    let mut c = GraphicsEvictionController::new();
    c.note_created(1, 10, 10);
    c.note_created(2, 20, 10);
    c.note_created(3, 5, 5);
    c.touch(1); // 访问序：2,3,1（1 最近）

    // 预算 300、护持 1：先退最旧的 2（800），再退 3（100），1 被护持停。
    let rep = c.evict_lru_dispose_within_budget(&mut pool, 300, Some(1));
    assert_eq!(rep.disposed, 2);
    assert_eq!(rep.freed_bytes, 900);
    assert!(pool.peek(1).unwrap().is_created());
    assert!(!pool.peek(2).unwrap().is_created());
    assert!(!pool.peek(3).unwrap().is_created());

    // releaseUnused：排除 1，最小面积 20；2/3 被 dispose 并摘壳，只剩 1。
    let mut pool2 = GraphicsPool::default();
    pool2.get(1).create(10, 10);
    pool2.get(2).create(20, 10);
    pool2.get(3).create(5, 5);
    let mut c2 = GraphicsEvictionController::new();
    let exclude = std::collections::HashSet::from([1]);
    let r = c2.release_unused(&mut pool2, &exclude, 20, None);
    assert_eq!(r.count, 2);
    assert_eq!(r.bytes, 900);
    assert_eq!(pool2.len(), 1);
    assert!(pool2.peek(1).unwrap().is_created());

    // 预算已满足时早退（不 dispose）。
    let mut pool3 = GraphicsPool::default();
    pool3.get(1).create(10, 10);
    let mut c3 = GraphicsEvictionController::new();
    c3.note_created(1, 10, 10);
    let r3 = c3.release_unused(&mut pool3, &Default::default(), 0, Some(10_000));
    assert_eq!(r3.count, 0);
    assert!(pool3.peek(1).unwrap().is_created());
}

#[test]
fn png_demote_promote_roundtrip_and_stroke_rect_and_revision() {
    let mut pool = GraphicsPool::default();
    pool.get(7).create(4, 4);
    pool.get(7).set_pixel(0, 0, 0xFFFF_0000);

    let mut c = GraphicsEvictionController::new();
    c.note_created(7, 4, 4);
    let freed = c.demote_to_png(&mut pool, 7).expect("PNG 降级应成功");
    assert!(freed >= 0);
    assert!(c.is_demoted(7));
    assert!(c.demoted_png_bytes(7).unwrap() > 0);
    assert!(!pool.peek(7).unwrap().is_created()); // 原始像素已释放

    assert!(c.promote_from_png(&mut pool, 7));
    let b = pool.peek(7).unwrap();
    assert!(b.is_created());
    assert_eq!((b.width(), b.height()), (4, 4));
    assert_eq!(b.pixel_at(0, 0), 0xFFFF_0000);
    assert!(!c.is_demoted(7));

    // 写代数 / 最近写时刻。
    c.note_write(7, 100);
    c.note_write(7, 250);
    assert_eq!(c.pixel_revision(7), 2);
    assert_eq!(c.ms_since_last_write(7, 300), 50);
    assert_eq!(c.ms_since_last_write(99, 300), i64::MAX);

    // strokeRect 只描边：四角/边为绿，内部不被染。
    let mut pool2 = GraphicsPool::default();
    let b = pool2.get(1);
    b.create(5, 5);
    // Kotlin strokeRect：right/bottom 为排他上界（`until cx1`），5×5 上末描边在 (3,3)。
    stroke_rect(b, 0, 0, 4, 4, 0xFF00_FF00, 1);
    assert_eq!(b.pixel_at(0, 0), 0xFF00_FF00);
    assert_eq!(b.pixel_at(3, 3), 0xFF00_FF00);
    assert_eq!(b.pixel_at(2, 0), 0xFF00_FF00);
    assert_ne!(b.pixel_at(2, 2), 0xFF00_FF00);
    // 排他上界外的 (4,4) 不被描到。
    assert_ne!(b.pixel_at(4, 4), 0xFF00_FF00);
}

#[test]
fn demoted_credential_changes_on_every_demotion_even_same_payload_size() {
    let mut pool = GraphicsPool::default();
    let mut c = GraphicsEvictionController::new();
    pool.get(9).create(4, 4);
    pool.get(9).set_pixel(0, 0, 0xFF00_0000);
    c.note_created(9, 4, 4);
    c.demote_to_png(&mut pool, 9).unwrap();
    let first = c.demoted_credential(9).expect("first demotion credential");
    let first_len = c.demoted_png_bytes(9).unwrap();
    assert!(c.promote_from_png(&mut pool, 9));
    assert_eq!(c.demoted_credential(9), None, "promoted buffer has no demoted credential");
    c.demote_to_png(&mut pool, 9).unwrap();
    let second = c.demoted_credential(9).expect("second demotion credential");
    assert_eq!(c.demoted_png_bytes(9).unwrap(), first_len, "same content keeps same PNG length");
    assert_ne!(first, second, "credential must be a monotonic generation, not payload length");
}

#[test]
fn demoted_png_payload_is_evictable_under_budget_and_release_unused() {
    // 预算逐出路径
    let mut pool = GraphicsPool::default();
    let mut c = GraphicsEvictionController::new();
    pool.get(21).create(4, 4);
    pool.get(21).set_pixel(0, 0, 0xFF00_FF00);
    c.note_created(21, 4, 4);
    c.demote_to_png(&mut pool, 21).unwrap();
    let png_len = c.demoted_png_bytes(21).unwrap() as i64;
    assert_eq!(c.resident_bytes(), png_len, "demoted payload is the resident bytes");
    assert!(!pool.peek(21).unwrap().is_created());
    let report = c.evict_lru_dispose_within_budget(&mut pool, 1, None);
    assert_eq!(report.disposed, 1, "demoted payload must be an eviction candidate");
    assert_eq!(report.freed_bytes, png_len);
    assert_eq!(c.resident_bytes(), 0);
    assert_eq!(c.demoted_png_bytes(21), None);
    assert_eq!(c.demoted_credential(21), None);

    // release_unused 路径
    let mut pool2 = GraphicsPool::default();
    let mut c2 = GraphicsEvictionController::new();
    pool2.get(22).create(4, 4);
    pool2.get(22).set_pixel(0, 0, 0xFFFF_0000);
    c2.note_created(22, 4, 4);
    c2.demote_to_png(&mut pool2, 22).unwrap();
    let png_len2 = c2.demoted_png_bytes(22).unwrap() as i64;
    let result = c2.release_unused(&mut pool2, &Default::default(), 0, Some(0));
    assert_eq!(result.count, 1);
    assert_eq!(result.bytes, png_len2);
    assert_eq!(c2.resident_bytes(), 0);
    assert_eq!(c2.demoted_png_bytes(22), None);
}
