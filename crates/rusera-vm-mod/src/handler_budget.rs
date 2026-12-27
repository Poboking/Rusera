//! Kotlin→Rust 移植：`mod/ModHandlerBudget.kt`（作者处理器单次耗时预算/慢调用计数）。
//!
//! 超阈值**只记录**：不抛异常、不中断、不降级、不改返回值与调用序。Kotlin 侧诊断总线
//! （`RuntimeDiagnostics`/`DiagnosticDomain`）在本 crate 尚无对应类型，故以 `on_slow` 回调
//! 解耦：调用方把 `(package_id, operation, elapsed_nanos, threshold_nanos)` 映射到诊断记录。
//! 时钟注入（Kotlin `clock: () -> Long`），测试给假时钟即可断言数值；负耗时（时钟回拨）
//! 按「未超阈值」处理，不产生负值记录。
//! 锚：`core-vm/.../core/mod/ModHandlerBudget.kt:39`。

use std::collections::HashMap;

/// 缺省单次阈值：16ms（一帧 60Hz 预算量级）。
pub const DEFAULT_THRESHOLD_NANOS: u64 = 16_000_000;
/// 慢处理器诊断原因码（不透明字符串，工具侧按它筛）。
pub const REASON_SLOW: &str = "SLOW_HANDLER";

/// 作者处理器（hook / event / interaction）的单次耗时预算。
#[derive(Clone, Debug)]
pub struct ModHandlerBudget {
    threshold_nanos: u64,
    /// 逐包慢调用次数（键 = packageId）。
    slow_counts: HashMap<String, u64>,
}

impl ModHandlerBudget {
    /// 指定阈值构造；阈值必须为正（Kotlin `require(thresholdNanos > 0)`）。
    pub fn new(threshold_nanos: u64) -> Self {
        assert!(threshold_nanos > 0, "处理器耗时阈值必须为正（收到 {threshold_nanos} ns）");
        ModHandlerBudget { threshold_nanos, slow_counts: HashMap::new() }
    }

    /// 默认阈值 [`DEFAULT_THRESHOLD_NANOS`]。
    pub fn with_default() -> Self {
        Self::new(DEFAULT_THRESHOLD_NANOS)
    }

    /// 某包累计超阈值次数（未命中 = 0）。
    pub fn slow_count(&self, package_id: &str) -> u64 {
        self.slow_counts.get(package_id).copied().unwrap_or(0)
    }

    /// 清空全部计数（诊断总线历史不清，那是会话语义）。
    pub fn reset(&mut self) {
        self.slow_counts.clear();
    }

    /// 手工计时落账（调度器已自行取时钟、需要在处理器调用前后测量时用）：
    /// `elapsed_nanos` 超阈值则累加该包慢调用次数并回调 `on_slow`；不中断、不改返回值。
    pub fn observe(
        &mut self,
        package_id: &str,
        operation: &str,
        elapsed_nanos: u64,
        mut on_slow: impl FnMut(&str, &str, u64, u64),
    ) {
        if elapsed_nanos > self.threshold_nanos {
            *self.slow_counts.entry(package_id.to_string()).or_insert(0) += 1;
            on_slow(package_id, operation, elapsed_nanos, self.threshold_nanos);
        }
    }

    /// 计时跑一次返回 `Result` 的处理器：`block` 成功或报错都在返回前按本次耗时判定
    /// （对应 Kotlin `finally` 里仍计时；Rust 用 `Result` 而非 panic 表达处理器错误）。
    ///
    /// - `now`：纳秒时钟（测试注入假时钟）；
    /// - `on_slow`：超阈值时回调 `(package_id, operation, elapsed_nanos, threshold_nanos)`，
    ///   对应 Kotlin `diagnostics.record(...)`；`None` 语义由调用方传空闭包实现。
    pub fn run_result<T, E>(
        &mut self,
        package_id: &str,
        operation: &str,
        mut now: impl FnMut() -> u64,
        block: impl FnOnce() -> Result<T, E>,
        mut on_slow: impl FnMut(&str, &str, u64, u64),
    ) -> Result<T, E> {
        let started = now();
        let result = block();
        // saturating_sub：时钟回拨得 0，不产生负值记录（同 Kotlin 负耗时不超阈值分支）。
        let elapsed = now().saturating_sub(started);
        if elapsed > self.threshold_nanos {
            *self.slow_counts.entry(package_id.to_string()).or_insert(0) += 1;
            on_slow(package_id, operation, elapsed, self.threshold_nanos);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_slow_and_passes_through_result() {
        let mut budget = ModHandlerBudget::new(100);
        let mut ticks = [0u64, 150].into_iter();
        let mut slow = Vec::new();
        let out = budget.run_result(
            "pkg",
            "hook.phase",
            || ticks.next().unwrap(),
            || -> Result<i32, &str> { Ok(7) },
            |p, op, elapsed, threshold| slow.push((p.to_string(), op.to_string(), elapsed, threshold)),
        );
        assert_eq!(out.unwrap(), 7);
        assert_eq!(budget.slow_count("pkg"), 1);
        assert_eq!(slow, vec![("pkg".to_string(), "hook.phase".to_string(), 150, 100)]);
    }

    #[test]
    fn error_still_times_and_fast_call_not_counted() {
        let mut budget = ModHandlerBudget::with_default();
        let mut ticks = [0u64, 10].into_iter();
        let out = budget.run_result(
            "pkg",
            "ev",
            || ticks.next().unwrap(),
            || -> Result<(), &str> { Err("boom") },
            |_, _, _, _| {},
        );
        assert_eq!(out.unwrap_err(), "boom");
        assert_eq!(budget.slow_count("pkg"), 0);
    }

    #[test]
    fn reset_clears_counts() {
        let mut budget = ModHandlerBudget::new(1);
        let mut ticks = [0u64, 5].into_iter();
        let _ = budget.run_result(
            "p",
            "o",
            || ticks.next().unwrap(),
            || -> Result<(), &str> { Ok(()) },
            |_, _, _, _| {},
        );
        assert_eq!(budget.slow_count("p"), 1);
        budget.reset();
        assert_eq!(budget.slow_count("p"), 0);
    }

    #[test]
    #[should_panic(expected = "阈值必须为正")]
    fn zero_threshold_rejected() {
        let _ = ModHandlerBudget::new(0);
    }
}
