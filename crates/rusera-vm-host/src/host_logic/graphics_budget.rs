//! `core/host/GraphicsBuffer.kt` 伴生对象预算公式（:1956-2016、:3016-3094）的 headless 等价。
//!
//! 与已移植 [`super::memory_budget::MemoryBudget`] 同源：像素档 = `heapMax ÷ 4`，
//! native 档 = `min(heapMax ÷ 2, 384 MiB)`（`MemoryBudget.caps_for` 单一供给，不另造常数）。
//! Kotlin 读 `System.getProperty` / `Runtime.maxMemory`；Rust 无进程级 JVM 读数，
//! 改为宿主显式注入 `max_memory_bytes` 与 `override_bytes`（生产 driver 由 `--game-root`
//! 同批的堆配置/宿主配置传入；headless 测试显式给值）。
//!
//! 覆写纪律（`GraphicsBuffer.kt:3061-3093`）：
//! - 像素覆写：`> 0` 才生效，否则回落默认；
//! - native 覆写：`>= 0` 即生效（`0` = 关掉 native 搬迁路，退回 PNG/dispose），负数才回落。

pub use super::memory_budget::ByteLimit;
use super::memory_budget::{HeapLimit, MemoryBudget, NATIVE_SCALE_FULL};

/// 像素预算覆写性质名（`GraphicsBuffer.kt:3016`）。
pub const PIXEL_BUDGET_OVERRIDE_PROPERTY: &str = "rusera.graphics.pixelBudgetBytes";
/// native 像素预算覆写性质名（`GraphicsBuffer.kt:3026`）。
pub const NATIVE_PIXEL_BUDGET_OVERRIDE_PROPERTY: &str = "rusera.graphics.nativePixelBudgetBytes";
/// 堆安全线百分比（`GraphicsBuffer.kt:1956`）。
pub const HEAP_SAFETY_PERCENT: i64 = 80;

/// 默认像素预算 = 堆上限 ÷ 4；堆不可知返回 `Unlimited`（`GraphicsBuffer.kt:3044`）。
pub fn default_pixel_budget_bytes(max_memory_bytes: i64) -> ByteLimit {
    MemoryBudget::caps_for(HeapLimit::from_reported(max_memory_bytes), 0).pixels_bytes
}

/// 共用像素预算：覆写优先（`>0`），回落默认（`GraphicsBuffer.kt:3061`）。
pub fn shared_pixel_budget_bytes(max_memory_bytes: i64, override_bytes: Option<i64>) -> ByteLimit {
    if let Some(o) = override_bytes {
        if o > 0 {
            return ByteLimit::Bytes(o);
        }
    }
    default_pixel_budget_bytes(max_memory_bytes)
}

/// 默认 native 像素住所额度 = `min(heap ÷ 2, 384 MiB)`；不可知返回 `Unlimited`（`GraphicsBuffer.kt:3079`）。
pub fn default_native_pixel_budget_bytes(max_memory_bytes: i64) -> ByteLimit {
    MemoryBudget::caps_for(HeapLimit::from_reported(max_memory_bytes), 0).native_pixels_bytes
}

/// 生效 native 额度：覆写 `>=0` 优先（0 有效），回落默认（`GraphicsBuffer.kt:3090`）。
pub fn shared_native_pixel_budget_bytes(max_memory_bytes: i64, override_bytes: Option<i64>) -> ByteLimit {
    if let Some(o) = override_bytes {
        if o >= 0 {
            return ByteLimit::Bytes(o);
        }
    }
    default_native_pixel_budget_bytes(max_memory_bytes)
}

/// 安全线字节 = `maxMemory × 80%`；不可知返回 MAX（`GraphicsBuffer.kt:1981`）。
pub fn heap_safety_line_bytes(max_memory_bytes: i64) -> ByteLimit {
    match HeapLimit::from_reported(max_memory_bytes).known_bytes() {
        None => ByteLimit::Unlimited,
        Some(max) => {
            let bytes = max / 100 * HEAP_SAFETY_PERCENT as u64;
            ByteLimit::Bytes(if bytes > i64::MAX as u64 {
                i64::MAX
            } else {
                bytes as i64
            })
        }
    }
}

/// 堆余量像素预算 = `安全线 − max(0, 已用堆 − 池驻留)`，下限 0（`GraphicsBuffer.kt:2007`）。
///
/// 减掉 `resident_pixel_bytes` 是因为池内像素本身也在「已用堆」里，它正是本预算要放行的部分；
/// 并发换代一瞬 `used < resident` 时非像素占用夹到 0（保守放行，`GraphicsBuffer.kt:1995-1997`）。
pub fn heap_headroom_pixel_budget(
    used_heap_bytes: i64,
    resident_pixel_bytes: i64,
    max_memory_bytes: i64,
) -> ByteLimit {
    match heap_safety_line_bytes(max_memory_bytes) {
        ByteLimit::Unlimited => ByteLimit::Unlimited,
        ByteLimit::Bytes(line) => {
            let non_pixel = (used_heap_bytes - resident_pixel_bytes).max(0);
            ByteLimit::Bytes((line - non_pixel).max(0))
        }
    }
}

/// native 像素住所额度账本（`GraphicsPool.nativePixels: OffHeapPixels.Quota` 的 headless 等价）。
///
/// 真实 direct buffer 分配（Android `OffHeapPixels`）在 Rust 同步内核无等价面，**显式剩余**；
/// 本结构只落额度判式与在册计数（`try_reserve`/`release`/`apply_scale`），供逐出/降级闸决策，
/// 不伪造 native 驻留。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NativePixelQuota {
    budget: ByteLimit,
    resident_bytes: i64,
}

impl NativePixelQuota {
    pub fn new(budget_bytes: i64) -> Self {
        Self::with_limit(if budget_bytes == i64::MAX {
            ByteLimit::Unlimited
        } else {
            ByteLimit::Bytes(budget_bytes)
        })
    }

    pub fn with_limit(budget: ByteLimit) -> Self {
        Self {
            budget,
            resident_bytes: 0,
        }
    }

    pub fn budget(&self) -> ByteLimit {
        self.budget
    }

    pub fn resident_bytes(&self) -> i64 {
        self.resident_bytes
    }

    /// 只改判式、不迁移已在册像素（`GraphicsBuffer.kt:2380`）。
    pub fn set_budget(&mut self, budget: ByteLimit) {
        self.budget = budget;
    }

    /// 按进程水位缩比额度（per-mille，1000=原样）；先乘后除防尾差漂移（`GraphicsBuffer.kt:2396`）。
    pub fn apply_scale(&mut self, permille: i32, base: ByteLimit) -> ByteLimit {
        let p = permille.clamp(0, NATIVE_SCALE_FULL) as i64;
        self.budget = match base {
            ByteLimit::Unlimited => ByteLimit::Unlimited,
            ByteLimit::Bytes(base_bytes) => {
                ByteLimit::Bytes(base_bytes.saturating_mul(p) / NATIVE_SCALE_FULL as i64)
            }
        };
        self.budget
    }

    /// 准入：`Unlimited` 恒放行；否则在册 + 本笔 ≤ 额度才入账（`GraphicsBuffer.kt:2345`）。
    pub fn try_reserve(&mut self, bytes: i64) -> bool {
        if self.budget.allows(self.resident_bytes, bytes) {
            self.resident_bytes = self.resident_bytes.saturating_add(bytes);
            true
        } else {
            false
        }
    }

    pub fn release(&mut self, bytes: i64) {
        self.resident_bytes = self.resident_bytes.saturating_sub(bytes);
    }
}
