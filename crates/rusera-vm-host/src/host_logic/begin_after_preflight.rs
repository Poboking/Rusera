//! 「堆预检闸 → 允许起并行任务」两步动作序状态机（CMP-18 接缝，纯逻辑）。
//!
//! 移植自 `core/host/BeginAfterPreflight.kt:19-49`。闸拒绝（[`BeginAfterPreflight::reject`]）
//! 之后 [`BeginAfterPreflight::begin`] 恒返回 [`BeginError::Rejected`] 且**一次都不调** `start`；只有放行路径
//! 才起任务。`begin` 幂等（重复调用返回同一实例），因为 `close()` 与新装载可能读同一句柄。
//! Rust 单线程无需 Kotlin 的 `synchronized` 锁；`start` 以 `FnOnce` 持有、首次 begin 消费。

/// 预检闸 + 延迟启动句柄。锚：BeginAfterPreflight.kt:19。
pub struct BeginAfterPreflight<T, F>
where
    F: FnOnce() -> T,
{
    rejected: bool,
    begun: Option<T>,
    start: Option<F>,
}

impl<T, F> BeginAfterPreflight<T, F>
where
    F: FnOnce() -> T,
{
    pub fn new(start: F) -> Self {
        Self { rejected: false, begun: None, start: Some(start) }
    }

    /// 闸是否已拒绝（失败屏路径应为 true）。锚：BeginAfterPreflight.kt:25。
    pub fn is_rejected(&self) -> bool {
        self.rejected
    }

    /// 是否已经起过并行任务。锚：BeginAfterPreflight.kt:28。
    pub fn is_begun(&self) -> bool {
        self.begun.is_some()
    }

    /// 闸拒绝：之后 `begin` 永不起任务（幂等）。锚：BeginAfterPreflight.kt:31-33。
    pub fn reject(&mut self) {
        self.rejected = true;
    }

    /// 放行路径上起任务；幂等。
    ///
    /// `Ok(&T)` = 已起/复用的实例；`Err(Rejected)` = 闸已拒绝，调用方不许再往下走；
    /// `Err(StartUnavailable)` = 启动器已被消费却未产出实例（仅启动闭包 panic 展开后可观测）。
    /// 锚：BeginAfterPreflight.kt:40-48。
    pub fn begin(&mut self) -> Result<&T, BeginError> {
        if self.rejected {
            return Err(BeginError::Rejected);
        }
        if self.begun.is_some() {
            return Ok(self.begun.as_ref().expect("checked begun"));
        }
        let Some(start) = self.start.take() else {
            return Err(BeginError::StartUnavailable);
        };
        let created = start();
        Ok(self.begun.insert(created))
    }
}

/// `begin` 的明确失败态：拒绝与「启动器已耗尽」分开，不再挤压进 `Option::None`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeginError {
    Rejected,
    StartUnavailable,
}

impl std::fmt::Display for BeginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected => f.write_str("preflight rejected"),
            Self::StartUnavailable => f.write_str("preflight starter already consumed"),
        }
    }
}

impl std::error::Error for BeginError {}
