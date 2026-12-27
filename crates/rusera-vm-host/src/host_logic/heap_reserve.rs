//! Java 堆保留线准入（OOM-B2）：按需长内存在分配前的纯判式。
//!
//! 移植自 `core/host/HeapReserve.kt:52-129`。Kotlin 版每读现取 `Runtime`（core 禁静态可变）；
//! Rust headless 内核无 JVM 堆读数，故 `max_bytes`/`free_bytes` 全部由调用方注入，
//! 本模块只保留与运行时无关的纯公式。与 `rusera-vm-ports::budget::HeapBudget`（charge/grant
//! 记账账本）分工：本模块是「还能不能长」的保留线准入，后者是已分配字节的计费/毒化。

/// 保留线占堆上限份额（分母）：512 MiB 挡 = 32 MiB。锚：HeapReserve.kt:55。
pub const RESERVE_DIVISOR: i64 = 16;
/// 保留线下限 24 MiB（小堆挡 max/16 仅 16 MiB，抬到观测临时量之上）。锚：HeapReserve.kt:64。
pub const RESERVE_MIN_BYTES: i64 = 24 * 1024 * 1024;
/// 保留线上限 64 MiB（再大就是从图形预算硬抢）。锚：HeapReserve.kt:67。
pub const RESERVE_MAX_BYTES: i64 = 64 * 1024 * 1024;
/// 已掉进保留线后，一笔最多能动剩余空闲的几分之一。锚：HeapReserve.kt:70。
pub const INSIDE_RESERVE_DIVISOR: i64 = 4;

use super::memory_budget::HeapLimit;

/// 该堆上限的保留线：`max/16` 夹到 `[24 MiB, 64 MiB]`；`Unknown` 或 `Known(0)` 取下限。
/// 锚：HeapReserve.kt:78-81。
pub fn reserve_bytes(max_bytes: impl Into<HeapLimit>) -> u64 {
    match max_bytes.into().known_bytes() {
        Some(max) if max > 0 => (max / RESERVE_DIVISOR as u64)
            .clamp(RESERVE_MIN_BYTES as u64, RESERVE_MAX_BYTES as u64),
        _ => RESERVE_MIN_BYTES as u64,
    }
}

/// 准入判式（闭区间）：`free - need >= reserve(max)` 才放行；负 need 按 0。
/// 锚：HeapReserve.kt:89-92。
pub fn admit(free_bytes: i64, max_bytes: impl Into<HeapLimit>, need_bytes: i64) -> bool {
    let need = need_bytes.max(0) as u64;
    let Some(free) = u64::try_from(free_bytes).ok() else {
        return false;
    };
    let reserve = reserve_bytes(max_bytes);
    free.checked_sub(need).is_some_and(|remain| remain >= reserve)
}

/// 可花额度：空闲在保留线之上只许花超出部分；已掉进保留线只许花剩余的 1/4。
/// 锚：HeapReserve.kt:108-116。
pub fn spendable_bytes(headroom_bytes: i64, max_bytes: impl Into<HeapLimit>) -> i64 {
    if headroom_bytes <= 0 {
        return 0;
    }
    let headroom = headroom_bytes as u64;
    let reserve = reserve_bytes(max_bytes);
    let spendable = if headroom > reserve {
        headroom - reserve
    } else {
        headroom / INSIDE_RESERVE_DIVISOR as u64
    };
    if spendable > i64::MAX as u64 {
        i64::MAX
    } else {
        spendable as i64
    }
}
