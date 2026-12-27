//! `core/host/GraphicsBuffer.kt` `GraphicsPool`（:2308-2920）可映射段的 headless 控制器。
//!
//! 既有 [`crate::graphics_buffer::GraphicsPool`] 是 BTreeMap（id 序、惰性登记），被
//! `HostGraphicsState` 与 `HostSprite` 共享；本控制器**不替换**它，而是在其外维护：
//! - LRU 访问序（`VecDeque<i32>`，头部最久未访问，对应 Kotlin accessOrder LinkedHashMap）；
//! - 池级驻留字节账（`resident_bytes`，可从池 + 降级 PNG 载荷重算）；
//! - native 额度账本（[`super::graphics_budget::NativePixelQuota`]，真实 off-heap 为剩余项）；
//! - 写代数/最近写时刻侧表（`writeRevision`/`lastWriteAtMs`，:323-354）；
//! - PNG 降级载荷（`demoted_png`，headless 无损闭包等价；Kotlin `PngPayloadStore` mmap 为剩余项）。
//!
//! 逐出语义映射（不造桩）：
//! - [`GraphicsEvictionController::release_unused`] 逐字对应 `releaseUnusedLocked`
//!   （:2891-2915）：跳过未创建/排除名单/小图，dispose 后摘空壳；Kotlin 的 `fileSource`
//!   跳过在 Rust 无文件源字段，暂为 no-op（延迟文件源留 B1b）。
//! - [`GraphicsEvictionController::evict_lru_dispose_within_budget`] 是 headless 预算逐出：
//!   按 LRU 序 dispose 最久未访问的已创建缓冲直到驻留 ≤ 预算。Kotlin 第一档「可重解 deferred
//!   退回未解码态」依赖 `fileSource`/延迟解码（Rust GCREATEFROMFILE 现 eager 解码），**显式剩余**；
//!   本方法落的是 dispose 释放档（与 `releaseUnused` 同一条真实释放路径），不假装能重解。
//! - [`GraphicsEvictionController::demote_to_png`] / [`promote_from_png`] 落无损 PNG 降级/晋升
//!   （`demotePixelsToPng`/`encodeForDemote` 的 headless 等价）；native direct buffer 迁移为剩余项。

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use crate::graphics_buffer::{GraphicsBuffer, GraphicsPool};
use crate::host_logic::graphics_budget::{ByteLimit, NativePixelQuota};
use crate::host_logic::graphics_buffer_ops::{decode_png_rgba, encode_png_demote, pixel_bytes};

/// `releaseUnused` 读数（`GraphicsBuffer.kt:2842` 的 `ReleaseResult`）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReleaseResult {
    pub count: u32,
    pub bytes: i64,
}

/// 预算逐出读数。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EvictReport {
    pub disposed: u32,
    pub freed_bytes: i64,
}

/// PNG 降级失败（编码失败；对应 Kotlin `ImageLoadFailure` 门禁拒单的 headless 形态）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DemoteError {
    pub id: i32,
    pub reason: String,
}

impl std::fmt::Display for DemoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "图形缓冲 {} PNG 降级失败：{}", self.id, self.reason)
    }
}

impl std::error::Error for DemoteError {}

/// 图形池逐出/记账控制器（挂 `HostGraphicsState`，VM 单线程，无静态全局）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GraphicsEvictionController {
    /// LRU 访问戳：id → 单调递增 touch 序号（小者更旧）。touch 为 O(1)。
    lru_order: HashMap<i32, u64>,
    lru_clock: u64,
    /// 池内当前驻留字节（像素阵列 + 降级 PNG 载荷）。
    resident_bytes: i64,
    /// native 像素额度账本（真实 off-heap 分配为剩余项）。
    native: NativePixelQuota,
    /// 写代数（`GraphicsBuffer.writeRevision`，:324）。
    write_revision: HashMap<i32, u64>,
    /// 最近写时刻（单调毫秒；0 = 从未写，:339）。
    last_write_ms: HashMap<i32, u64>,
    /// 降级态 PNG 载荷（id → 编码字节；Kotlin 闭包/`PngPayloadStore` 的 headless 等价）。
    demoted_png: HashMap<i32, Vec<u8>>,
    /// 已降级 id 集合（`isPixelsDemoted`）。
    demoted: HashSet<i32>,
    /// 降级世代凭据：每次成功降级单调递增，同一 id 重新降级即使 PNG 字节数相同也换代。
    demotion_seq: u64,
    demoted_seq: HashMap<i32, u64>,
}

impl GraphicsEvictionController {
    pub fn new() -> Self {
        Self::default()
    }

    /// 访问序更新：把 id 移到 LRU 尾部（最近访问）；不存在则登记（`GraphicsPool.get` accessOrder）。
    pub fn touch(&mut self, id: i32) {
        self.lru_clock = self.lru_clock.wrapping_add(1);
        self.lru_order.insert(id, self.lru_clock);
    }

    /// 登记一次创建（驻留 + 访问序）。
    pub fn note_created(&mut self, id: i32, width: i32, height: i32) {
        self.touch(id);
        self.resident_bytes = self
            .resident_bytes
            .saturating_add(pixel_bytes(width, height));
    }

    /// 登记一次 dispose（扣驻留、清 LRU/降级态）。
    pub fn note_disposed(&mut self, id: i32, width: i32, height: i32) {
        self.resident_bytes = self
            .resident_bytes
            .saturating_sub(pixel_bytes(width, height));
        self.lru_order.remove(&id);
        self.demoted.remove(&id);
        self.demoted_png.remove(&id);
        self.demoted_seq.remove(&id);
    }

    /// 从池 + 降级载荷重算驻留字节（不依赖逐语句 note 埋点，逐出前调用保证读数正确）。
    pub fn sync_resident_from_pool(&mut self, pool: &GraphicsPool) {
        let mut total = 0i64;
        for id in pool.ids() {
            if let Some(buf) = pool.peek(id) {
                if let Some(png) = self.demoted_png.get(&id) {
                    total = total.saturating_add(png.len() as i64);
                } else if buf.is_created() {
                    total = total.saturating_add(pixel_bytes(buf.width(), buf.height()));
                }
            }
        }
        self.resident_bytes = total;
    }

    pub fn resident_bytes(&self) -> i64 {
        self.resident_bytes
    }

    pub fn native_resident_bytes(&self) -> i64 {
        self.native.resident_bytes()
    }

    pub fn native_budget(&self) -> ByteLimit {
        self.native.budget()
    }

    pub fn set_native_budget(&mut self, budget: ByteLimit) {
        self.native.set_budget(budget);
    }

    pub fn apply_native_scale(&mut self, permille: i32, base: ByteLimit) -> ByteLimit {
        self.native.apply_scale(permille, base)
    }

    /// 一笔图形写入口（`bumpWriteRevision`，:351）；`now_ms` 由宿主时钟注入。
    pub fn note_write(&mut self, id: i32, now_ms: u64) {
        let rev = self.write_revision.entry(id).or_insert(0);
        *rev += 1;
        self.last_write_ms.insert(id, now_ms);
    }

    pub fn pixel_revision(&self, id: i32) -> u64 {
        self.write_revision.get(&id).copied().unwrap_or(0)
    }

    /// 距最近写的毫秒数；从未写返回 `i64::MAX`（`msSinceLastWrite`，:344）。
    pub fn ms_since_last_write(&self, id: i32, now_ms: u64) -> i64 {
        match self.last_write_ms.get(&id) {
            None => i64::MAX,
            Some(at) => now_ms.saturating_sub(*at) as i64,
        }
    }

    pub fn is_demoted(&self, id: i32) -> bool {
        self.demoted.contains(&id)
    }

    pub fn demoted_png_bytes(&self, id: i32) -> Option<usize> {
        self.demoted_png.get(&id).map(|v| v.len())
    }

    /// 降级凭据：每次成功降级分配单调世代号（内容/长度相同也不会撞号）。
    /// 对应 Kotlin `demotedCredential` 的宿主句柄身份语义。
    pub fn demoted_credential(&self, id: i32) -> Option<u64> {
        self.demoted_seq.get(&id).copied()
    }

    /// 丢弃一份已降级的 PNG 载荷并归还其驻留字节（逐出/释放路径用；无载荷返回 None）。
    fn release_demoted_payload(&mut self, id: i32) -> Option<i64> {
        let png = self.demoted_png.remove(&id)?;
        self.demoted.remove(&id);
        self.demoted_seq.remove(&id);
        let bytes = png.len() as i64;
        self.resident_bytes = self.resident_bytes.saturating_sub(bytes);
        Some(bytes)
    }

    /// 按 LRU 序 dispose 最久未访问的已创建缓冲，直到驻留 ≤ `budget`（`budget<=0` = 尽量退）。
    /// `protect` 永不逐出（对应 `evictDeferredPixelsWithinBudget` 的 protect 护持，:2587）。
    pub fn evict_lru_dispose_within_budget(
        &mut self,
        pool: &mut GraphicsPool,
        budget: i64,
        protect: Option<i32>,
    ) -> EvictReport {
        self.sync_resident_from_pool(pool);
        let mut report = EvictReport::default();
        // 候选堆一次建好（戳唯一，按旧→新出堆），避免每轮全表找最旧导致 O(n²)。
        let mut candidates: BinaryHeap<Reverse<(u64, i32)>> = self
            .lru_order
            .iter()
            .map(|(id, stamp)| Reverse((*stamp, *id)))
            .collect();
        loop {
            if budget > 0 && self.resident_bytes <= budget {
                break;
            }
            let Some(Reverse((_, id))) = candidates.pop() else {
                break;
            };
            if Some(id) == protect {
                continue;
            }
            let eligible = self.demoted_png.contains_key(&id)
                || pool.peek(id).map_or(false, GraphicsBuffer::is_created);
            if !eligible {
                self.lru_order.remove(&id);
                continue;
            }
            self.lru_order.remove(&id);
            if let Some(freed) = self.release_demoted_payload(id) {
                pool.get(id).dispose(); // 已是降级空壳，幂等
                report.disposed += 1;
                report.freed_bytes = report.freed_bytes.saturating_add(freed);
                continue;
            }
            // 候选筛选已要求非降级路径必须存在且 is_created；消失或未创建是内部不变量破坏，
            // 不再静默折成 (0,0) 少记释放账。
            let (w, h) = pool
                .peek(id)
                .filter(|b| b.is_created())
                .map(|b| (b.width(), b.height()))
                .expect("LRU eviction candidate must be an existing created buffer");
            let bytes = pixel_bytes(w, h);
            pool.get(id).dispose();
            self.resident_bytes = self.resident_bytes.saturating_sub(bytes);
            self.demoted.remove(&id);
            self.demoted_png.remove(&id);
            self.demoted_seq.remove(&id);
            report.disposed += 1;
            report.freed_bytes = report.freed_bytes.saturating_add(bytes);
        }
        report
    }

    /// 真 dispose 画过的缓冲（`releaseUnusedLocked`，:2891-2915）。
    ///
    /// - `exclude`：永不 dispose 的身份集合（Kotlin `Set<GraphicsBuffer>` / `SpriteEvictScratch`）；
    /// - `min_pixels`：面积小于此值跳过；
    /// - `budget`：`Some` 时驻留 ≤ 预算即停；`None` 不看预算；
    /// - dispose 后摘空壳条目（:2916）。
    pub fn release_unused(
        &mut self,
        pool: &mut GraphicsPool,
        exclude: &HashSet<i32>,
        min_pixels: i64,
        budget: Option<i64>,
    ) -> ReleaseResult {
        self.sync_resident_from_pool(pool);
        if let Some(b) = budget {
            if self.resident_bytes <= b {
                return ReleaseResult::default();
            }
        }
        let ids: Vec<i32> = pool.ids().collect();
        let mut result = ReleaseResult::default();
        for id in ids {
            if let Some(b) = budget {
                if self.resident_bytes <= b {
                    break;
                }
            }
            if exclude.contains(&id) {
                continue;
            }
            let Some(buf) = pool.peek(id) else { continue };
            if !buf.is_created() {
                // 降级态虽无像素表面，PNG 载荷仍计入驻留：预算逐出必须能丢掉它。
                if let Some(freed) = self.release_demoted_payload(id) {
                    pool.get(id).dispose();
                    result.count += 1;
                    result.bytes = result.bytes.saturating_add(freed);
                }
                continue;
            }
            let area = buf.width() as i64 * buf.height() as i64;
            if area < min_pixels {
                continue;
            }
            let bytes = pixel_bytes(buf.width(), buf.height());
            pool.get(id).dispose();
            pool.remove(id); // 摘空壳（:2916）
            self.lru_order.remove(&id);
            self.demoted.remove(&id);
            self.demoted_png.remove(&id);
            self.demoted_seq.remove(&id);
            self.resident_bytes = self.resident_bytes.saturating_sub(bytes);
            result.count += 1;
            result.bytes = result.bytes.saturating_add(bytes);
        }
        result
    }

    /// 把缓冲像素无损压成 PNG 载荷并释放原始像素（`demotePixelsToPng` headless 等价）。
    /// 成功返回释放的**原始像素字节**（恒非负，对齐 Kotlin 逐出计数）；PNG 载荷字节另计入
    /// `resident_bytes` 账（旧像素 − 新载荷）。编码失败返回 [`DemoteError`]，不吞错。
    pub fn demote_to_png(&mut self, pool: &mut GraphicsPool, id: i32) -> Result<i64, DemoteError> {
        let old_bytes;
        let png = {
            let Some(buf) = pool.peek(id) else {
                return Err(DemoteError {
                    id,
                    reason: "缓冲不存在".to_string(),
                });
            };
            if !buf.is_created() {
                return Err(DemoteError {
                    id,
                    reason: "缓冲未创建".to_string(),
                });
            }
            old_bytes = pixel_bytes(buf.width(), buf.height());
            encode_png_demote(buf).map_err(|err| DemoteError {
                id,
                reason: err.to_string(),
            })?
        };
        let png_len = png.len() as i64;
        pool.get(id).dispose();
        self.demoted_png.insert(id, png);
        self.demoted.insert(id);
        self.demotion_seq = self.demotion_seq.wrapping_add(1).max(1);
        self.demoted_seq.insert(id, self.demotion_seq);
        self.resident_bytes = self
            .resident_bytes
            .saturating_sub(old_bytes)
            .saturating_add(png_len);
        Ok(old_bytes)
    }

    /// 从 PNG 载荷透明晋升回像素表面（首次真读时；`pixelsIfResident` 的 headless 等价）。
    /// 解码/建表面失败返回 `false`（不造透明图、不吞错）。
    pub fn promote_from_png(&mut self, pool: &mut GraphicsPool, id: i32) -> bool {
        let Some(png) = self.demoted_png.get(&id).cloned() else {
            return false;
        };
        let Some((w, h, pixels)) = decode_png_rgba(&png) else {
            return false;
        };
        let png_len = png.len() as i64;
        let ok = pool.get(id).create_from_argb(w, h, pixels);
        if !ok {
            return false;
        }
        self.demoted.remove(&id);
        self.demoted_png.remove(&id);
        self.demoted_seq.remove(&id);
        self.resident_bytes = self
            .resident_bytes
            .saturating_sub(png_len)
            .saturating_add(pixel_bytes(w as i32, h as i32));
        self.touch(id);
        true
    }
}
