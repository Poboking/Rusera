//! 长页忙碌指示器的纯显示态载荷（`EVENTTRAIN` 等长段）。
//!
//! 移植自 `core/host/BusyIndicator.kt:30-63`。只装瞬时读数，不进任何缓冲、不改显示行；
//! 渲染层每帧读 [`BusyIndicator::elapsed_at`] 推进横带动画。单线程内核无 `@Volatile`，
//! 由 HostBundle 持有不可变实例、宿主检查点重发。

/// 忙碌指示态。锚：BusyIndicator.kt:30-33。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BusyIndicator {
    /// 本页已消耗墙钟毫秒（检查点形态）或起点读数（运行中形态，恒 0）。
    pub elapsed_ms: i64,
    /// 运行中形态的单调时钟起点（纳秒）；`None` = 检查点形态，只读 `elapsed_ms`。
    /// 起点恰好读数为 0 也是合法的 `Some(0)`，不再与「无起点」混淆。
    pub started_at_nanos: Option<i64>,
}

impl BusyIndicator {
    /// 指示器开始上屏的最小页时长（毫秒）；唯一阈值定义。锚：BusyIndicator.kt:53。
    pub const MIN_ELAPSED_MS: i64 = 1_000;

    /// 检查点形态：只给已跑毫秒。
    pub fn checkpoint(elapsed_ms: i64) -> Self {
        Self { elapsed_ms, started_at_nanos: None }
    }

    /// 运行中形态：已跑 0ms、起点 = 调用方给的单调时钟纳秒。锚：BusyIndicator.kt:61-62。
    pub fn started_now(now_nanos: i64) -> Self {
        Self { elapsed_ms: 0, started_at_nanos: Some(now_nanos) }
    }

    /// 读这一刻的已跑毫秒：无起点戳原样返回；有起点戳按 `now_nanos` 推进（下限 0）。
    /// 锚：BusyIndicator.kt:40-43。`now_nanos` 由调用方注入以便测试（纯函数）。
    pub fn elapsed_at(&self, now_nanos: i64) -> i64 {
        match self.started_at_nanos {
            None => self.elapsed_ms,
            Some(start) => self.elapsed_ms + now_nanos.saturating_sub(start).max(0) / 1_000_000,
        }
    }
}
