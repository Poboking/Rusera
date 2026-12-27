//! 进程级内存预算装配点（MEMBUDGET-1 接线）：唯一持有 [`MemoryLedger`] 的 HostBundle 字段。
//!
//! 移植自 `core/host/MemoryGovernor.kt:35-165`。Kotlin `object MemoryGovernor` 是 JVM 进程单例；
//! Rust 铁律 4 禁静态可变全局，故落为 `HostBundle.memory_governor` 持有的 struct（每 VM 一份，
//! 与 `store.aux` 同生命周期）。`Runtime.getRuntime().maxMemory()` 读数由宿主经
//! `HeapLimit` 注入；旧数值调用点可继续传 `i64::MAX`/0，由 `From<i64>` 在入口归一为
//! `Unknown`，内部判式只使用显式枚举。
//!
//! 逐出回调 `shed` 由宿主注入「逐出不带护栏的在屏外缓冲」；未注册时 `shed` 恒 0（拿不到额度
//! ⇒ `DecodeGate.acquire` 返回 [`ImageLoadFailure`]，不静默降级）。三源 hooks（在屏 gid / 宽限期
//! 字节 / 解码在飞资源名）只作观测记账，逐出裁决仍由宿主在 shed 闭包内用护单表完成。

use std::collections::BTreeSet;

use super::decode_gate::ImageLoadFailure;
use super::memory_budget::{ByteLimit, Caps, HeapLimit, MemoryBudget, MemoryLedger};

/// 内存预算装配点（账本 + 逐出钩子 + 三源观测）。锚：MemoryGovernor.kt:35-165。
///
/// 不派生 `Debug`：`shed_hook` 是 `Box<dyn FnMut>`，闭包不实现 `Debug`。
#[derive(Default)]
pub struct MemoryGovernor {
    /// 进程/VM 唯一 SCRATCH 账本（测试按需构造独立实例，不使用生产方法复位）。
    pub ledger: MemoryLedger,
    #[cfg(test)]
    shed_hook: Option<Box<dyn FnMut(i64) -> i64>>,
    deferred_recycle_bytes: i64,
    decode_in_flight: BTreeSet<String>,
    guarded_gids: BTreeSet<i32>,
    demote_refusals: i64,
    last_demote_refusal: Option<ImageLoadFailure>,
}

impl MemoryGovernor {
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册/注销逐出钩子（入参 wanted 字节，返回实际释放字节；<=0 = 逐不出更多）。
    /// 锚：MemoryGovernor.kt:45-47。
    #[cfg(test)]
    pub fn register_shed_hook(&mut self, hook: Option<Box<dyn FnMut(i64) -> i64>>) {
        self.shed_hook = hook;
    }

    /// `DecodeGate.acquire` 的 shed 入口；未注册钩子或 wanted<=0 恒 0。锚：MemoryGovernor.kt:50-53。
    #[cfg(test)]
    pub fn shed(&mut self, wanted: i64) -> i64 {
        if wanted <= 0 {
            return 0;
        }
        match &mut self.shed_hook {
            Some(hook) => hook(wanted),
            None => 0,
        }
    }

    /// 当前堆上限派生的四类额度（不缓存：堆读数每读现取）。锚：MemoryGovernor.kt:56-57。
    pub fn caps(&self, heap_max: impl Into<HeapLimit>) -> Caps {
        MemoryBudget::caps_for(heap_max, 0)
    }

    /// Java 像素档显式额度（`heapMax/4`；未知 = `Unlimited`）。锚：MemoryGovernor.kt:60-61。
    pub fn pixel_limit(&self, heap_max: impl Into<HeapLimit>) -> ByteLimit {
        self.caps(heap_max).pixels_bytes
    }

    /// 兼容旧数值访问器：不可知映射旧 `i64::MAX` 约定。新代码改用 [`Self::pixel_limit`]。
    pub fn pixel_cap_bytes(&self, heap_max: impl Into<HeapLimit>) -> i64 {
        legacy_max(&self.pixel_limit(heap_max))
    }

    /// 临时编码缓冲显式额度（`heapMax/4`；未知/未设 = `Unlimited`）。锚：MemoryGovernor.kt:64-65。
    pub fn scratch_limit(&self, heap_max: impl Into<HeapLimit>) -> ByteLimit {
        self.caps(heap_max).scratch_bytes
    }

    /// 兼容旧数值访问器：`Unlimited` 映射旧未设约定 0。新代码改用 [`Self::scratch_limit`]。
    pub fn scratch_cap_bytes(&self, heap_max: impl Into<HeapLimit>) -> i64 {
        legacy_unset_zero(&self.scratch_limit(heap_max))
    }

    /// native 缓存档显式额度（192/384 MiB 放开档）。锚：MemoryGovernor.kt:68-69。
    pub fn native_cache_limit(&self, heap_max: impl Into<HeapLimit>) -> ByteLimit {
        self.caps(heap_max).native_cache_bytes
    }

    /// 兼容旧数值访问器。新代码改用 [`Self::native_cache_limit`]。
    pub fn native_cache_cap_bytes(&self, heap_max: impl Into<HeapLimit>) -> i64 {
        legacy_unset_zero(&self.native_cache_limit(heap_max))
    }

    /// 代码缓存档显式额度（`codeCacheBytes` 未接 = 有限 0）。锚：MemoryGovernor.kt:72-73。
    pub fn code_cache_limit(&self, heap_max: impl Into<HeapLimit>) -> ByteLimit {
        self.caps(heap_max).code_cache_bytes
    }

    /// 兼容旧数值访问器。新代码改用 [`Self::code_cache_limit`]。
    pub fn code_cache_cap_bytes(&self, heap_max: impl Into<HeapLimit>) -> i64 {
        legacy_unset_zero(&self.code_cache_limit(heap_max))
    }

    /// 语句块缓存门禁显式额度：代码档为有限 0/未接时回落临时档。锚：MemoryGovernor.kt:81-84。
    pub fn statement_block_limit(&self, heap_max: impl Into<HeapLimit>) -> ByteLimit {
        let caps = self.caps(heap_max);
        match caps.code_cache_bytes {
            ByteLimit::Bytes(code) if code <= 0 => caps.scratch_bytes,
            other => other,
        }
    }

    /// 兼容旧数值访问器：有限值原样，`Unlimited` 映射旧未设约定 0。新代码改用 [`Self::statement_block_limit`]。
    pub fn statement_block_cap_bytes(&self, heap_max: impl Into<HeapLimit>) -> i64 {
        legacy_unset_zero(&self.statement_block_limit(heap_max))
    }

    /// 预算闸里降级申请被门禁拒绝的收口：计数 + 留最近一笔诊断。锚：MemoryGovernor.kt:102-105。
    pub fn note_demote_refusal(&mut self, failure: ImageLoadFailure) {
        self.demote_refusals += 1;
        self.last_demote_refusal = Some(failure);
    }

    pub fn demote_refusal_count(&self) -> i64 {
        self.demote_refusals
    }

    pub fn last_demote_refusal(&self) -> Option<&ImageLoadFailure> {
        self.last_demote_refusal.as_ref()
    }

    /// 宽限期队列字节变化（入队 +weight、出队/回收 -weight）。锚：MemoryGovernor.kt:114-117。
    pub fn note_deferred_recycle_delta(&mut self, delta_bytes: i64) {
        if delta_bytes == 0 {
            return;
        }
        self.deferred_recycle_bytes += delta_bytes;
    }

    pub fn deferred_recycle_bytes(&self) -> i64 {
        self.deferred_recycle_bytes
    }

    /// 解码在飞资源名增删。锚：MemoryGovernor.kt:123-125。
    pub fn note_decode_in_flight(&mut self, resource: impl Into<String>, in_flight: bool) {
        let resource = resource.into();
        if in_flight {
            self.decode_in_flight.insert(resource);
        } else {
            self.decode_in_flight.remove(&resource);
        }
    }

    pub fn decode_in_flight_resources(&self) -> Vec<String> {
        self.decode_in_flight.iter().cloned().collect()
    }

    /// 护单表 gid 增删。锚：MemoryGovernor.kt:131-133。
    pub fn note_guarded_gid(&mut self, gid: i32, guarded: bool) {
        if guarded {
            self.guarded_gids.insert(gid);
        } else {
            self.guarded_gids.remove(&gid);
        }
    }

    pub fn guarded_gids(&self) -> Vec<i32> {
        self.guarded_gids.iter().copied().collect()
    }

    /// 该 gid 是否在护单表里（逐出钩子可读；不在 = 可逐出候选）。锚：MemoryGovernor.kt:139。
    pub fn is_guarded(&self, gid: i32) -> bool {
        self.guarded_gids.contains(&gid)
    }

    /// 三源合计的「已占但不可逐」字节（宽限期 native 字节；在飞/护栏只给条数）。
    /// 锚：MemoryGovernor.kt:142。
    pub fn pinned_source_bytes(&self) -> i64 {
        self.deferred_recycle_bytes
    }

    /// 一行诊断：账本行 + 三源读数。锚：MemoryGovernor.kt:145-153。
    pub fn describe(&self, heap_max: i64) -> String {
        let caps = self.caps(heap_max);
        format!(
            "{} caps[pix={} scr={} nat={} code={}] hooks[recycleBytes={} inflight={} guards={}]",
            self.ledger.describe(),
            caps.pixels_bytes,
            caps.scratch_bytes,
            caps.native_cache_bytes,
            caps.code_cache_bytes,
            self.deferred_recycle_bytes,
            self.decode_in_flight.len(),
            self.guarded_gids.len()
        )
    }

}

fn legacy_max(limit: &ByteLimit) -> i64 {
    match limit {
        ByteLimit::Unlimited => i64::MAX,
        ByteLimit::Bytes(bytes) => *bytes,
    }
}

fn legacy_unset_zero(limit: &ByteLimit) -> i64 {
    match limit {
        ByteLimit::Unlimited => 0,
        ByteLimit::Bytes(bytes) => *bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shed_invokes_registered_hook_and_zero_wanted_is_noop() {
        let mut gov = MemoryGovernor::new();
        gov.register_shed_hook(Some(Box::new(|w| if w > 0 { 5 } else { 0 })));
        assert_eq!(gov.shed(10), 5);
        assert_eq!(gov.shed(0), 0);
    }
}
