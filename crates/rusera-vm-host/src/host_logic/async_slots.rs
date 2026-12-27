//! `core/host/async/AsyncSlots.kt:13-80` 等价：异步运行时槽名 + 玩家取消注册表。
//!
//! - [`ASYNC_DISPATCHER_SLOT`]：`AsyncDispatcher` 在每 VM [`RuntimeAux`] 上的装配槽名
//!   （`AsyncSlots.kt:13`）；访问器在 [`super::async_dispatcher`]。
//! - [`AsyncCancelRegistry`]：等待点活动令牌的每 VM 注册表（`AsyncSlots.kt:54-80`）。
//!   横带点击（UI 线程）经 [`AsyncCancelRegistry::cancel_active`] 触发取消；同一时刻只允许
//!   一个活动异步调用（CALLSHARP 同步语句，VM 线程串行）。

use std::sync::{Arc, Mutex};

use crate::host_logic::async_cancellation::CancellationToken;

/// `AsyncDispatcher` 装配槽名（`AsyncSlots.kt:13`）。
pub const ASYNC_DISPATCHER_SLOT: &str = "asyncDispatcher";

/// 玩家取消注册表槽名（`AsyncSlots.kt:34`）。
pub const ASYNC_CANCEL_REGISTRY_SLOT: &str = "asyncCancelRegistry";

/// 等待点活动令牌注册表（`AsyncSlots.kt:54`）。`register`/`cancel_active` 可来自不同线程，
/// 内部 `Mutex` 保护单字段；VM 线程串行调用 `register`。
#[derive(Clone, Default)]
pub struct AsyncCancelRegistry {
    active: Arc<Mutex<Option<Arc<dyn CancellationToken>>>>,
}

impl AsyncCancelRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记当前调用令牌；返回的守卫在 drop 时仅当活动令牌仍是本令牌才摘除
    /// （`AsyncSlots.kt:63-66`）。
    pub fn register(&self, token: Arc<dyn CancellationToken>) -> CancelRegistration {
        *self.active.lock().expect("cancel registry poisoned") = Some(token.clone());
        CancelRegistration {
            active: self.active.clone(),
            token,
        }
    }

    /// 玩家点击横带的取消入口（`AsyncSlots.kt:72-76`）。
    /// `true`=有活动调用并已发取消；`false`=当前无等待中的异步调用（点击落空，忽略）。
    pub fn cancel_active(&self, reason: &str) -> bool {
        // 先克隆令牌并释放注册表锁：token.cancel 会同步回调监听器，监听器可重入注册表。
        let token = self
            .active
            .lock()
            .expect("cancel registry poisoned")
            .clone();
        match token {
            Some(token) => {
                token.cancel(reason.to_string());
                true
            }
            None => false,
        }
    }

    /// 当前活动令牌（诊断/测试用；无活动调用为 `None`，`AsyncSlots.kt:79`）。
    pub fn active_token(&self) -> Option<Arc<dyn CancellationToken>> {
        self.active.lock().expect("cancel registry poisoned").clone()
    }
}

/// [`AsyncCancelRegistry::register`] 返回的 RAII 守卫；drop 时按指针相等摘除。
pub struct CancelRegistration {
    active: Arc<Mutex<Option<Arc<dyn CancellationToken>>>>,
    token: Arc<dyn CancellationToken>,
}

impl Drop for CancelRegistration {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.active.lock() {
            if let Some(current) = guard.as_ref() {
                if Arc::ptr_eq(current, &self.token) {
                    *guard = None;
                }
            }
        }
    }
}
