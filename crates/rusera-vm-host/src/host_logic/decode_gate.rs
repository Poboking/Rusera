//! 解码门禁（MEMBUDGET-1 / W3）：估峰 → 申请 → 逐出 → 解码 → 转交 五步协议编排。
//!
//! 移植自 `core/host/DecodeGate.kt:29-136`。`acquire` 拿不到票据时按压力档逐出后重申请，
//! 最多 [`MAX_SHED_ROUNDS`] 轮，仍失败返回 [`ImageLoadFailure`]（Kotlin 抛异常），
//! **绝不返回同尺寸透明图**；`settle` 成功走 `transfer`、失败走 `release`，两出口幂等。
//! 本模块只做协议编排，不碰具体解码器与在屏判定（shed 回调由宿主注入护单表裁决）。

#[cfg(test)]
use super::memory_budget::{Grant, MemoryLedger};
use std::fmt;

/// 解码期同时存活像素副本系数：K=2.0（Java IntArray + native Bitmap 各一份）。锚：DecodeGate.kt:35。
pub const DEFAULT_COPY_FACTOR: f64 = 2.0;
/// 逐出后重申请最大轮数。锚：DecodeGate.kt:38。
pub const MAX_SHED_ROUNDS: u32 = 2;
/// 每像素字节数（ARGB_8888）。锚：DecodeGate.kt:41。
const BYTES_PER_PIXEL: i64 = 4;

/// 估峰值 `4·w·h·K`，向上取整到字节；`w/h<=0` 返回 0，`copies<1.0` 钳到 1.0。
/// 锚：DecodeGate.kt:49-56。
pub fn estimate_peak(width: i32, height: i32, copies: f64) -> i64 {
    if width <= 0 || height <= 0 {
        return 0;
    }
    let k = if copies < 1.0 { 1.0 } else { copies };
    let pixels = width as i64 * height as i64;
    let exact = pixels as f64 * BYTES_PER_PIXEL as f64 * k;
    // ceil 一步向上取整；NaN→0、+∞/超范围饱和到 i64::MAX（不再手写比较后 +1 溢出）。
    exact.ceil() as i64
}

/// 解码失败（MEMBUDGET-1 / W3）：带诊断字段的可返回失败，取代静默透明图。
/// 锚：DecodeGate.kt:127-136。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageLoadFailure {
    pub reason: String,
    /// 细粒度失败原因（`reason` 保持 Kotlin 口径 `SCRATCH_QUOTA`）：区分峰值超 cap、
    /// 没有任何可逐出字节、或逐出轮数耗尽仍不足。
    pub cause: String,
    pub resource: String,
    pub peak: i64,
    pub available: i64,
    pub shed_bytes: i64,
}

impl ImageLoadFailure {
    pub fn new(reason: impl Into<String>, resource: impl Into<String>, peak: i64, available: i64, shed_bytes: i64) -> Self {
        Self { reason: reason.into(), cause: String::new(), resource: resource.into(), peak, available, shed_bytes }
    }
}

impl fmt::Display for ImageLoadFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "image load failed: reason={} cause={} resource={} peak={} available={} shed={}",
            self.reason, self.cause, self.resource, self.peak, self.available, self.shed_bytes
        )
    }
}

impl std::error::Error for ImageLoadFailure {}

/// 一次解码申请：拿到票据才能进解码；拿不到带诊断返回 [`ImageLoadFailure`]。
/// 锚：DecodeGate.kt:69-101。
#[cfg(test)]
pub fn acquire(
    ledger: &mut MemoryLedger,
    resource: &str,
    peak: i64,
    cap: i64,
    shed: &mut impl FnMut(i64) -> i64,
) -> Result<Grant, ImageLoadFailure> {
    if let Some(grant) = ledger.request(peak, cap) {
        return Ok(grant);
    }
    let mut released = 0i64;
    let mut rounds = 0u32;
    while rounds < MAX_SHED_ROUNDS {
        let wanted = peak - released;
        let freed = if wanted <= 0 { 0 } else { shed(wanted) };
        if freed <= 0 {
            break;
        }
        released += freed;
        // 逐出实际释放字节回写账本（先抵 inFlight、余量抬升有效 cap），否则重申请保守误拒。
        ledger.credit_shed(freed);
        if let Some(retry) = ledger.request(peak, cap) {
            return Ok(retry);
        }
        rounds += 1;
    }
    let cause = if released == 0 {
        if peak > cap { "PEAK_EXCEEDS_CAP" } else { "NO_RECLAIMABLE_BYTES" }
    } else {
        "SHED_ROUNDS_EXHAUSTED"
    };
    let mut failure = ImageLoadFailure::new("SCRATCH_QUOTA", resource, peak, cap, released);
    failure.cause = cause.to_string();
    Err(failure)
}

/// 结清票据：成功 `transfer`（出账 + 入 EVICTABLE），失败 `release`；两出口幂等。
/// 锚：DecodeGate.kt:109-116。
#[cfg(test)]
pub fn settle(ledger: &mut MemoryLedger, grant: Grant, success: bool, final_bytes: i64) {
    if success {
        ledger.transfer(grant, final_bytes);
    } else {
        ledger.release(grant);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acquire_sheds_and_retries_then_reports_failure() {
        let mut ledger = MemoryLedger::new();
        ledger.enabled = true;
        let mut calls = 0;
        let grant = acquire(&mut ledger, "sheet.png", 150, 100, &mut |wanted| {
            calls += 1;
            if calls == 1 {
                assert_eq!(wanted, 150);
                60
            } else {
                0
            }
        })
        .expect("shed 后重申请应成功");
        assert_eq!(grant.bytes, 150);

        let mut ledger = MemoryLedger::new();
        ledger.enabled = true;
        let err = acquire(&mut ledger, "x.png", 100, 10, &mut |_| 0).unwrap_err();
        assert_eq!(err.reason, "SCRATCH_QUOTA");
        assert_eq!(err.shed_bytes, 0);
        assert!(err.to_string().contains("x.png"));
    }

    #[test]
    fn settle_transfers_on_success_and_releases_on_failure() {
        let mut ledger = MemoryLedger::new();
        let g = ledger.request(10, 100).unwrap();
        settle(&mut ledger, g, true, 40);
        assert_eq!(ledger.evictable_bytes(), 40);
        assert_eq!(ledger.in_flight_bytes(), 0);
        let g = ledger.request(10, 100).unwrap();
        settle(&mut ledger, g, false, 0);
        assert_eq!(ledger.in_flight_bytes(), 0);
    }
}
