//! 统一内存账本（MEMBUDGET-1 / W1-W3）：四类额度镜像 + 统一压力指标 + SCRATCH 票据账本。
//!
//! 移植自 `core/host/MemoryBudget.kt:37-719`。Kotlin 版 `Ledger` 自带 `synchronized` 锁；
//! Rust 内核单线程、`MemoryGovernor` 由 `HostBundle` 持有，故 `MemoryLedger` 用普通 struct
//! （无 `Mutex`），状态挂 HostBundle 而非静态可变全局（铁律 4）。
//!
//! 与 `rusera-vm-ports::budget::HeapBudget`（charge/grant 计费 + 毒化）是两套口径：
//! 本模块是「四类额度镜像 + 压力归一 + 临时解码票据」，后者是已分配字节的计费账本。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Java 堆读数上限：读不到（`Unknown`）与真实读数（`Known(u64)`）分离。
///
/// 旧宿主读数以 `<=0` 或 `i64::MAX` 表示未知；仅 [`From<i64>`] 兼容入口做这一归一，
/// 进入本域后所有判式都按枚举分支，不再把未知当 0 或当无穷大参与算术。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeapLimit {
    Unknown,
    Known(u64),
}

impl Default for HeapLimit {
    fn default() -> Self {
        Self::Unknown
    }
}

impl From<i64> for HeapLimit {
    fn from(reported: i64) -> Self {
        if reported <= 0 || reported == i64::MAX {
            Self::Unknown
        } else {
            Self::Known(reported as u64)
        }
    }
}

impl HeapLimit {
    /// 显式构造已知容量；`Known(0)` 是真实的零容量，不折叠成 `Unknown`。
    pub const fn known(bytes: u64) -> Self {
        Self::Known(bytes)
    }

    /// 兼容旧读数传感器：`<=0` 或 `i64::MAX` 是未知哨兵。
    pub const fn from_reported(reported: i64) -> Self {
        if reported <= 0 || reported == i64::MAX {
            Self::Unknown
        } else {
            Self::Known(reported as u64)
        }
    }

    pub const fn known_bytes(self) -> Option<u64> {
        match self {
            Self::Unknown => None,
            Self::Known(bytes) => Some(bytes),
        }
    }

    pub const fn is_unknown(self) -> bool {
        matches!(self, Self::Unknown)
    }
}

/// 内存上限：`Unlimited` 表示该通路不设上限，`Bytes(n)` 表示有限额度（含 `Bytes(0)` = 彻底关闭）。
///
/// 原图形预算的唯一额度类型下沉到本域，Caps/Limits/Reading 与图形共用，避免 `MAX`/0 兼任哨兵。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ByteLimit {
    Unlimited,
    Bytes(i64),
}

impl Default for ByteLimit {
    fn default() -> Self {
        // 与旧 NativePixelQuota::default() 的 budget=0 保持同语义：默认关闭 native 通路。
        Self::Bytes(0)
    }
}

impl From<i64> for ByteLimit {
    fn from(value: i64) -> Self {
        // 旧额度/账本 API 以 <=0 或 i64::MAX 表示「未设上限」；有限 0 需显式传 ByteLimit::Bytes(0)。
        if value <= 0 || value == i64::MAX {
            Self::Unlimited
        } else {
            Self::Bytes(value)
        }
    }
}

impl std::fmt::Display for ByteLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unlimited => f.write_str("Unlimited"),
            Self::Bytes(bytes) => write!(f, "{bytes}"),
        }
    }
}

impl ByteLimit {
    pub const fn bytes(self) -> Option<i64> {
        match self {
            Self::Unlimited => None,
            Self::Bytes(bytes) => Some(bytes),
        }
    }

    pub const fn is_unlimited(self) -> bool {
        matches!(self, Self::Unlimited)
    }

    pub const fn allows(self, resident: i64, additional: i64) -> bool {
        match self {
            Self::Unlimited => true,
            Self::Bytes(limit) => resident.saturating_add(additional) <= limit,
        }
    }

    fn saturating_add(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unlimited, _) | (_, Self::Unlimited) => Self::Unlimited,
            (Self::Bytes(a), Self::Bytes(b)) => Self::Bytes(a.max(0).saturating_add(b.max(0))),
        }
    }
}

const fn u64_to_i64_sat(value: u64) -> i64 {
    if value > i64::MAX as u64 {
        i64::MAX
    } else {
        value as i64
    }
}

const fn heap_known(limit: HeapLimit) -> Option<u64> {
    limit.known_bytes()
}

/// 四类额度（金额字节；`ByteLimit::Unlimited` 与有限 `Bytes(0)` 显式分离）。锚：MemoryBudget.kt:40-52。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetClass {
    /// 常驻：装载基线、变量池、语句树常驻面，不可回收只观测。
    Resident,
    /// 可回收缓存：像素池、代码缓存、native 表、降级位图。
    Evictable,
    /// 临时解码：IntArray/Bitmap 副本、CSV 行缓冲、降级 PNG 编码缓冲，用完即还。
    Scratch,
    /// 安全余量：ART 1% 死线之上、UI 帧临时分配，谁都不许花。
    Reserve,
}

/// 资源保护状态（正交于 [`BudgetClass`]，不是第五类预算）。锚：MemoryBudget.kt:64-70。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protection {
    Unpinned,
    Pinned,
}

/// 压力三档（观测口径；W1 只打标不触发动作）。锚：MemoryBudget.kt:74。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressure {
    Normal,
    Tight,
    Critical,
}

/// `TIGHT` 下界：填充率 88%。锚：MemoryBudget.kt:77。
pub const TIGHT_INDEX: f64 = 0.88;
/// `CRITICAL` 下界：填充率 94%。锚：MemoryBudget.kt:80。
pub const CRITICAL_INDEX: f64 = 0.94;
/// 临时解码额度初值份额 `heap/4`。锚：MemoryBudget.kt:89。
pub const SCRATCH_SHARE_DIVISOR: i64 = 4;
/// Java 像素池额度分母 `heapMax ÷ 4`（唯一一份）。锚：MemoryBudget.kt:181。
pub const PIXEL_CAP_DIVISOR: i64 = 4;
/// 工作表缓存保守档 192 MiB。锚：MemoryBudget.kt:184。
pub const NATIVE_CACHE_CONSERVATIVE_BYTES: i64 = 192 * 1024 * 1024;
/// 工作表缓存放开档 384 MiB。锚：MemoryBudget.kt:187。
pub const NATIVE_CACHE_GENEROUS_BYTES: i64 = 384 * 1024 * 1024;
/// native 像素住所额度封顶 384 MiB。锚：MemoryBudget.kt:199。
pub const NATIVE_PIXEL_CAP_CEILING: i64 = NATIVE_CACHE_GENEROUS_BYTES;
/// native 像素住所额度分母 `heapMax ÷ 2`。锚：MemoryBudget.kt:216。
pub const NATIVE_PIXEL_CAP_DIVISOR: i64 = 2;
/// native 缩放满分 per-mille。锚：MemoryBudget.kt:415。
pub const NATIVE_SCALE_FULL: i32 = 1000;
/// native 缩放主动回收线 0.80。锚：MemoryBudget.kt:418。
pub const NATIVE_SCALE_LOOSER_FLOOR: f64 = 0.80;
/// `pssFill >= 0.80` 给 60%。锚：MemoryBudget.kt:421。
pub const NATIVE_SCALE_LEAN: i32 = 600;
/// `pssFill >= 0.88` 给 40%。锚：MemoryBudget.kt:424。
pub const NATIVE_SCALE_TIGHT: i32 = 400;
/// `pssFill >= 0.94` 给 25%。锚：MemoryBudget.kt:427。
pub const NATIVE_SCALE_CRITICAL: i32 = 250;

const BYTES_PER_MIB: i64 = 1024 * 1024;
const PERCENT_SCALE: i64 = 100;

/// 一份额度镜像。锚：MemoryBudget.kt:108-129。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    pub pixels: ByteLimit,
    pub code: ByteLimit,
    pub native_caches: ByteLimit,
    pub scratch: ByteLimit,
    pub reserve: ByteLimit,
    pub native_pixels: ByteLimit,
}

impl Limits {
    /// 可回收缓存合计（像素+代码+native 缓存+native 像素住所）；这是额度不是占用。
    /// 任一项 `Unlimited` 时结果 `Unlimited`；有限项用饱和加法，不回绕。
    pub fn evictable_total(&self) -> ByteLimit {
        self.pixels
            .saturating_add(self.code)
            .saturating_add(self.native_caches)
            .saturating_add(self.native_pixels)
    }
    /// 四类合计（常驻按 0 计，因为它没有上限）。
    pub fn total_cap(&self) -> ByteLimit {
        self.evictable_total()
            .saturating_add(self.scratch)
            .saturating_add(self.reserve)
    }
}

/// 一次读数；每个字节读数显式 `Unknown` / `Known(u64)`（不再用 -1 哨兵）。
/// 锚：MemoryBudget.kt:144-162。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    pub heap_used: HeapLimit,
    pub heap_max: HeapLimit,
    pub pss_bytes: HeapLimit,
    pub process_ceiling_bytes: HeapLimit,
    pub native_cache_bytes: HeapLimit,
    pub pss_calibrated: bool,
    pub dalvik_pss_bytes: HeapLimit,
    pub native_pss_bytes: HeapLimit,
    pub other_pss_bytes: HeapLimit,
}

impl Default for Reading {
    fn default() -> Self {
        Self {
            heap_used: HeapLimit::Unknown,
            heap_max: HeapLimit::Unknown,
            pss_bytes: HeapLimit::Unknown,
            process_ceiling_bytes: HeapLimit::Unknown,
            native_cache_bytes: HeapLimit::Unknown,
            pss_calibrated: false,
            dalvik_pss_bytes: HeapLimit::Unknown,
            native_pss_bytes: HeapLimit::Unknown,
            other_pss_bytes: HeapLimit::Unknown,
        }
    }
}

impl Reading {
    /// PSS 分支有效：已校准 + pss 与分母都在。锚：MemoryBudget.kt:160-161。
    pub fn pss_usable(&self) -> bool {
        self.pss_calibrated
            && self.pss_bytes.known_bytes().is_some()
            && self
                .process_ceiling_bytes
                .known_bytes()
                .is_some_and(|v| v > 0)
    }
}

/// 显式覆盖两项派生额度；缺省 `None` 按份额从 heapMax 派生。锚：MemoryBudget.kt:171。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Overrides {
    pub scratch: Option<ByteLimit>,
    pub reserve: Option<ByteLimit>,
}

/// 从堆上限派生的四类额度（W2 唯一供给点）。锚：MemoryBudget.kt:227-245。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    pub pixels_bytes: ByteLimit,
    pub code_cache_bytes: ByteLimit,
    pub native_cache_bytes: ByteLimit,
    pub scratch_bytes: ByteLimit,
    pub reserve_bytes: ByteLimit,
    pub native_pixels_bytes: ByteLimit,
}

impl Caps {
    /// 换成 [`Limits`]（账本读法）。
    pub fn to_limits(&self) -> Limits {
        Limits {
            pixels: self.pixels_bytes,
            code: self.code_cache_bytes,
            native_caches: self.native_cache_bytes,
            scratch: self.scratch_bytes,
            reserve: self.reserve_bytes,
            native_pixels: self.native_pixels_bytes,
        }
    }
}

/// 统一内存预算纯函数 + 票据账本（`MemoryBudget` object 的 Rust 等价）。
pub struct MemoryBudget;

impl MemoryBudget {
    /// 从堆上限派生四类额度。锚：MemoryBudget.kt:262-280。
    ///
    /// 接受 `HeapLimit` 或旧 `i64`（兼容适配只在入口做一次）：
    /// - `Unknown`：像素/native 住所/临时档为 `Unlimited`（档不生效），native 缓存保守档，reserve 无；
    /// - `Known(n)`：全部有限 `Bytes(...)`，含真实零容量 `Known(0)`，超大 `n` 饱和到 `i64::MAX`。
    pub fn caps_for(heap_max: impl Into<HeapLimit>, code_cache_bytes: i64) -> Caps {
        let known = heap_known(heap_max.into());
        let bytes = |value: u64| ByteLimit::Bytes(u64_to_i64_sat(value));
        let pixels_bytes = match known {
            Some(max) => bytes(max / PIXEL_CAP_DIVISOR as u64),
            None => ByteLimit::Unlimited,
        };
        let scratch_bytes = match known {
            Some(max) => bytes(max / SCRATCH_SHARE_DIVISOR as u64),
            None => ByteLimit::Unlimited,
        };
        let reserve_bytes = match known {
            Some(max) => bytes(super::heap_reserve::reserve_bytes(HeapLimit::Known(max))),
            None => ByteLimit::Bytes(0),
        };
        let native_pixels_bytes = match known {
            Some(max) => bytes(
                (max / NATIVE_PIXEL_CAP_DIVISOR as u64)
                    .min(NATIVE_PIXEL_CAP_CEILING as u64),
            ),
            None => ByteLimit::Unlimited,
        };
        let generous = known.is_some_and(|max| {
            super::memory_tier::is_generous(0, u64_to_i64_sat(max))
        });
        Caps {
            pixels_bytes,
            code_cache_bytes: ByteLimit::Bytes(code_cache_bytes.max(0)),
            native_cache_bytes: ByteLimit::Bytes(if generous {
                NATIVE_CACHE_GENEROUS_BYTES
            } else {
                NATIVE_CACHE_CONSERVATIVE_BYTES
            }),
            scratch_bytes,
            reserve_bytes,
            native_pixels_bytes,
        }
    }

    /// 各 owner 现有上限拼成镜像；堆未知时 scratch 派生为 `Unlimited`，reserve 为有限 0。
    /// 参数接受显式容量类型或旧 `i64`（经 `From` 兼容适配）。锚：MemoryBudget.kt:283-299。
    pub fn limits_of(
        heap_max: impl Into<HeapLimit>,
        pixels: impl Into<ByteLimit>,
        code: impl Into<ByteLimit>,
        native_caches: impl Into<ByteLimit>,
        overrides: Overrides,
        native_pixels: impl Into<ByteLimit>,
    ) -> Limits {
        let known = heap_known(heap_max.into());
        let scratch = overrides.scratch.unwrap_or_else(|| match known {
            Some(max) => ByteLimit::Bytes(u64_to_i64_sat(
                max / SCRATCH_SHARE_DIVISOR as u64,
            )),
            None => ByteLimit::Unlimited,
        });
        let reserve = overrides.reserve.unwrap_or_else(|| match known {
            Some(max) => ByteLimit::Bytes(u64_to_i64_sat(
                super::heap_reserve::reserve_bytes(HeapLimit::Known(max)),
            )),
            None => ByteLimit::Bytes(0),
        });
        Limits {
            pixels: pixels.into(),
            code: code.into(),
            native_caches: native_caches.into(),
            scratch,
            reserve,
            native_pixels: native_pixels.into(),
        }
    }

    /// 统一压力指标 `max(Java 堆填充率, PSS 填充率)`；两项都不参与返回 0。锚：MemoryBudget.kt:319-336。
    pub fn index_of(reading: &Reading) -> f64 {
        let heap = match (
            reading.heap_used.known_bytes(),
            reading.heap_max.known_bytes(),
        ) {
            (Some(used), Some(max)) if max > 0 => used as f64 / max as f64,
            _ => -1.0,
        };
        let pss = if reading.pss_usable() {
            reading.pss_bytes.known_bytes().unwrap_or(0) as f64
                / reading.process_ceiling_bytes.known_bytes().unwrap_or(1) as f64
        } else {
            -1.0
        };
        match (heap < 0.0, pss < 0.0) {
            (true, true) => 0.0,
            (true, false) => pss,
            (false, true) => heap,
            _ => heap.max(pss),
        }
    }

    /// 指标 → 三档（闭区间下沿）。锚：MemoryBudget.kt:339-343。
    pub fn pressure_of(index: f64) -> Pressure {
        if index >= CRITICAL_INDEX {
            Pressure::Critical
        } else if index >= TIGHT_INDEX {
            Pressure::Tight
        } else {
            Pressure::Normal
        }
    }

    /// 这一笔还能不能给的可花额度（只由 Java 堆决定；PSS 不进来）。锚：MemoryBudget.kt:351-354。
    pub fn spendable_bytes(heap_used: i64, heap_max: impl Into<HeapLimit>) -> i64 {
        // used=0 是有效读数（已用为零）；只有负数才是旧「未知」。
        let used = if heap_used < 0 {
            HeapLimit::Unknown
        } else {
            HeapLimit::Known(heap_used as u64)
        };
        Self::spendable_bytes_typed(used, heap_max.into())
    }

    /// 显式读数版：任一未知或 used >= max 返回 0；超大差额饱和到 `i64::MAX`。
    pub fn spendable_bytes_typed(heap_used: HeapLimit, heap_max: HeapLimit) -> i64 {
        let (Some(used), Some(max)) = (heap_used.known_bytes(), heap_max.known_bytes()) else {
            return 0;
        };
        let Some(headroom) = max.checked_sub(used) else {
            return 0;
        };
        if headroom == 0 {
            return 0;
        }
        let reserve = super::heap_reserve::reserve_bytes(HeapLimit::Known(max));
        let spendable = if headroom > reserve {
            headroom - reserve
        } else {
            headroom / super::heap_reserve::INSIDE_RESERVE_DIVISOR as u64
        };
        u64_to_i64_sat(spendable)
    }

    /// native 侧自认上限 = native 缓存 + native 像素住所；任一 `Unlimited` 则总数 `Unlimited`。
    /// 锚：MemoryBudget.kt:372-376。
    pub fn native_total_bytes(caps: &Caps) -> ByteLimit {
        caps.native_cache_bytes
            .saturating_add(caps.native_pixels_bytes)
    }

    /// 进程 PSS 填充率；读不到/未标定返回 -1。锚：MemoryBudget.kt:384-385。
    pub fn pss_fill_of(reading: &Reading) -> f64 {
        if reading.pss_usable() {
            reading.pss_bytes.known_bytes().unwrap_or(0) as f64
                / reading.process_ceiling_bytes.known_bytes().unwrap_or(1) as f64
        } else {
            -1.0
        }
    }

    /// W3 水位 → native 额度缩比（per-mille）；PSS 不可用恒 FULL。锚：MemoryBudget.kt:406-412。
    pub fn native_scale_for(pss_fill: f64) -> i32 {
        if pss_fill < 0.0 {
            NATIVE_SCALE_FULL
        } else if pss_fill >= CRITICAL_INDEX {
            NATIVE_SCALE_CRITICAL
        } else if pss_fill >= TIGHT_INDEX {
            NATIVE_SCALE_TIGHT
        } else if pss_fill >= NATIVE_SCALE_LOOSER_FLOOR {
            NATIVE_SCALE_LEAN
        } else {
            NATIVE_SCALE_FULL
        }
    }

    /// 一行诊断文案；`-1` 字段写 `?`。锚：MemoryBudget.kt:435-469。
    pub fn describe(limits: &Limits, reading: &Reading, native_label: &str) -> String {
        let index = Self::index_of(reading);
        let heap_text = match (
            reading.heap_used.known_bytes(),
            reading.heap_max.known_bytes(),
        ) {
            (Some(used), Some(max)) if max > 0 => format!(
                "{}/{} ({}%)",
                mib_u64(used),
                mib_u64(max),
                percent(used, max)
            ),
            _ => "?/?".to_string(),
        };
        let pss_text = if let Some(pss) = reading.pss_bytes.known_bytes() {
            let mut parts = format!("{}MiB", mib_u64(pss));
            match reading.process_ceiling_bytes.known_bytes().filter(|v| *v > 0) {
                Some(ceiling) => {
                    parts.push_str(&format!("/{}", mib_u64(ceiling)));
                    if reading.pss_calibrated {
                        parts.push_str(&format!(" ({}%)", percent(pss, ceiling)));
                    } else {
                        parts.push_str(" (uncal)");
                    }
                }
                None if reading.pss_calibrated => parts.push_str(" (?%)"),
                None => parts.push_str(" (uncal)"),
            }
            if reading.dalvik_pss_bytes.known_bytes().is_some()
                || reading.native_pss_bytes.known_bytes().is_some()
            {
                parts.push_str(&format!(
                    " dv={} nat={} oth={}",
                    mib_heap(reading.dalvik_pss_bytes),
                    mib_heap(reading.native_pss_bytes),
                    mib_heap(reading.other_pss_bytes)
                ));
            }
            parts
        } else {
            "?/?".to_string()
        };
        let band = match Self::pressure_of(index) {
            Pressure::Normal => "ok",
            Pressure::Tight => "tight",
            Pressure::Critical => "crit",
        };
        format!(
            "heap {heap_text} · pss {pss_text} · {band} · cap px{} code{} nat{} natpx{} scr{} rsv{} · nat-live {native_label}",
            mib_limit(limits.pixels),
            mib_limit(limits.code),
            mib_limit(limits.native_caches),
            mib_limit(limits.native_pixels),
            mib_limit(limits.scratch),
            mib_limit(limits.reserve)
        )
    }
}

fn mib_u64(bytes: u64) -> u64 {
    bytes / BYTES_PER_MIB as u64
}

fn mib_heap(bytes: HeapLimit) -> String {
    match bytes.known_bytes() {
        Some(value) => mib_u64(value).to_string(),
        None => "?".to_string(),
    }
}

fn mib_limit(limit: ByteLimit) -> String {
    match limit {
        ByteLimit::Unlimited => "Unlimited".to_string(),
        ByteLimit::Bytes(bytes) if bytes < 0 => "?".to_string(),
        ByteLimit::Bytes(bytes) => (bytes / BYTES_PER_MIB).to_string(),
    }
}

fn percent(part: u64, whole: u64) -> String {
    if whole == 0 {
        "?".to_string()
    } else {
        ((part as u128 * PERCENT_SCALE as u128) / whole as u128).to_string()
    }
}

/// 一笔临时额度票据。锚：MemoryBudget.kt:484-489。
#[derive(Clone, Debug)]
pub struct Grant {
    pub bytes: i64,
    pub serial: i64,
    /// 结清标记：`Clone` 出的票据副本共享同一状态（幂等结清作用于票据本身，不只作用于副本）。
    settled: Arc<AtomicBool>,
}

impl PartialEq for Grant {
    fn eq(&self, other: &Self) -> bool {
        self.bytes == other.bytes && self.serial == other.serial
    }
}

impl Eq for Grant {}

/// 临时解码额度账本（W1 记账；W3 兼作门禁 + 原子转交）。锚：MemoryBudget.kt:504-718。
#[derive(Debug, Default)]
pub struct MemoryLedger {
    in_flight: i64,
    peak: i64,
    enters: i64,
    denials: i64,
    serial: i64,
    evictable_bytes: i64,
    transferred: i64,
    shed_credit: i64,
    shed_credits: i64,
    /// 门禁是否武装；默认 false = 只记账永不拒（接线方显式打开）。锚：MemoryBudget.kt:532-533。
    pub enabled: bool,
}

impl MemoryLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// 申请一笔临时额度；拿得到返回票据，拿不到返回 None 并记一次拒单。锚：MemoryBudget.kt:545-562。
    ///
    /// `cap` 接受显式 [`ByteLimit`] 或旧 `i64`：旧 `<=0`/`i64::MAX` 经 `From` 视为 `Unlimited`；
    /// 显式 `ByteLimit::Bytes(0)` 是真实零额度，会拒绝正申请。
    pub fn request(&mut self, bytes: i64, cap: impl Into<ByteLimit>) -> Option<Grant> {
        let cap = cap.into();
        if bytes < 0 {
            return None;
        }
        if bytes == 0 {
            self.serial += 1;
            return Some(Grant { bytes: 0, serial: self.serial, settled: Arc::new(AtomicBool::new(false)) });
        }
        if !self.enabled || self.admits_locked(bytes, cap) {
            if self.enabled {
                self.consume_shed_credit_locked(bytes, cap);
            }
            self.in_flight += bytes;
            self.enters += 1;
            self.serial += 1;
            if self.in_flight > self.peak {
                self.peak = self.in_flight;
            }
            Some(Grant { bytes, serial: self.serial, settled: Arc::new(AtomicBool::new(false)) })
        } else {
            self.denials += 1;
            None
        }
    }

    /// 判式本体：`inFlight + bytes <= cap + shedCredit`（armed 唯一放行口）。锚：MemoryBudget.kt:570-574。
    fn admits_locked(&self, bytes: i64, cap: ByteLimit) -> bool {
        let base_cap = match cap {
            ByteLimit::Unlimited => return true,
            ByteLimit::Bytes(limit) => limit.max(0),
        };
        let headroom = u128::from(base_cap as u64) + u128::from(self.shed_credit.max(0) as u64);
        headroom > 0
            && u128::from(bytes.max(0) as u64) <= headroom
            && u128::from(self.in_flight.max(0) as u64)
                <= headroom - u128::from(bytes.max(0) as u64)
    }

    /// 放款成功时核销 shed 余量（只核销超出无抵免余量的短缺口）。锚：MemoryBudget.kt:580-588。
    fn consume_shed_credit_locked(&mut self, bytes: i64, cap: ByteLimit) {
        if self.shed_credit <= 0 {
            return;
        }
        let base_cap = match cap {
            ByteLimit::Unlimited => 0,
            ByteLimit::Bytes(limit) => limit.max(0),
        };
        let plain_room = if base_cap > self.in_flight { base_cap - self.in_flight } else { 0 };
        let short = if bytes > plain_room { bytes - plain_room } else { 0 };
        if short > 0 {
            self.shed_credit = if self.shed_credit > short { self.shed_credit - short } else { 0 };
        }
    }

    /// 回收器实际释放字节回写账本（先抵在飞、超出进一次性 shedCredit）。锚：MemoryBudget.kt:603-615。
    pub fn credit_shed(&mut self, freed_bytes: i64) -> i64 {
        if freed_bytes <= 0 {
            return 0;
        }
        let off_in_flight = freed_bytes.min(self.in_flight);
        self.in_flight -= off_in_flight;
        let rest = freed_bytes - off_in_flight;
        if rest > 0 {
            self.shed_credit = self.shed_credit.saturating_add(rest);
        }
        self.shed_credits += 1;
        freed_bytes
    }

    /// 归还一笔票据（幂等；重复归还或零额票据不改账）。锚：MemoryBudget.kt:618-626。
    pub fn release(&mut self, grant: Grant) {
        if grant.bytes <= 0 || grant.settled.swap(true, Ordering::AcqRel) {
            return;
        }
        self.in_flight -= grant.bytes;
        if self.in_flight < 0 {
            self.in_flight = 0;
        }
    }

    /// 原子转交：票据出账 + 最终资源入 EVICTABLE 账。锚：MemoryBudget.kt:634-646。
    pub fn transfer(&mut self, grant: Grant, final_bytes: i64) {
        if grant.settled.swap(true, Ordering::AcqRel) {
            return;
        }
        if grant.bytes > 0 {
            self.in_flight -= grant.bytes;
            if self.in_flight < 0 {
                self.in_flight = 0;
            }
        }
        if final_bytes > 0 {
            self.evictable_bytes += final_bytes;
        }
        self.transferred += 1;
    }

    /// 免票记账（W1 口径，保留）。锚：MemoryBudget.kt:649-656。
    pub fn enter(&mut self, bytes: i64) {
        if bytes <= 0 {
            return;
        }
        self.in_flight += bytes;
        self.enters += 1;
        if self.in_flight > self.peak {
            self.peak = self.in_flight;
        }
    }

    /// 归还一笔（与 enter 成对；多还钳 0）。锚：MemoryBudget.kt:659-665。
    pub fn exit(&mut self, bytes: i64) {
        if bytes <= 0 {
            return;
        }
        self.in_flight -= bytes;
        if self.in_flight < 0 {
            self.in_flight = 0;
        }
    }

    /// 记一次申请被拒。锚：MemoryBudget.kt:668-670。
    pub fn note_denial(&mut self) {
        self.denials += 1;
    }

    pub fn in_flight_bytes(&self) -> i64 {
        self.in_flight
    }
    pub fn peak_bytes(&self) -> i64 {
        self.peak
    }
    pub fn enter_count(&self) -> i64 {
        self.enters
    }
    pub fn denial_count(&self) -> i64 {
        self.denials
    }
    pub fn evictable_bytes(&self) -> i64 {
        self.evictable_bytes
    }
    pub fn transferred_count(&self) -> i64 {
        self.transferred
    }
    pub fn shed_credit_bytes(&self) -> i64 {
        self.shed_credit
    }
    pub fn shed_credit_count(&self) -> i64 {
        self.shed_credits
    }

    /// 记账行：`scr in=.. peak=.. enters=.. denials=.. evict=.. xfer=..`（MiB）。锚：MemoryBudget.kt:712-717。
    pub fn describe(&self) -> String {
        format!(
            "scr in={} peak={} enters={} denials={} evict={} xfer={}",
            self.in_flight / BYTES_PER_MIB,
            self.peak / BYTES_PER_MIB,
            self.enters,
            self.denials,
            self.evictable_bytes / BYTES_PER_MIB,
            self.transferred
        )
    }
}
