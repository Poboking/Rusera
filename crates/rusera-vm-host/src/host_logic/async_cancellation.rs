//! `core/host/async/CancellationToken.kt:19-141` 等价：引擎内部唯一取消面。
//!
//! Kotlin 接口 = 「一个布尔 + 一个动作」，协程侧由 `core-async` 适配；Rust 同步内核
//! 落为 [`CancellationToken`] trait（`Send + Sync`，允许 UI/驱动线程 `cancel`）。
//! - [`NeverCancelled`]：headless/单测/非会话期（`CancellationToken.kt:54-59`）。
//! - [`SessionCancellationToken`]：一局一个，首次 cancel 记录原因（先到者胜），
//!   支持 [`SessionCancellationToken::subscribe`] 同步监听（`CancellationToken.kt:70-137`）。
//!
//! 与 Kotlin 的差异：Kotlin `cancel` 可来自任意线程、`@Volatile` 无重锁；Rust 用
//! `std::sync::Mutex` 保护状态与监听表（临界区极小，VM 单线程下无竞争）。监听器在锁外
//! 回调，避免重入死锁；监听器 panic 被 `catch_unwind` 兜住，不反向影响 `cancel`。

use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex};

/// 取消不是错误：等待点用它区分「被撤销」与「真失败」（`CancellationToken.kt:140`）。
#[derive(Debug, Clone)]
pub struct AsyncCancelled {
    pub reason: String,
}

impl std::fmt::Display for AsyncCancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "异步调用已取消：{}", self.reason)
    }
}

impl std::error::Error for AsyncCancelled {}

/// 取消令牌端口（`CancellationToken.kt:19-30`）。
pub trait CancellationToken: Send + Sync {
    fn is_cancelled(&self) -> bool;
    /// 取消原因（诊断面；未取消为 `None`）。
    fn reason(&self) -> Option<String>;
    fn cancel(&self, reason: String);
    /// 等待点每轮开头调用；已取消即返回 [`AsyncCancelled`]（`CancellationToken.kt:29`）。
    fn throw_if_cancelled(&self) -> Result<(), AsyncCancelled>;

    /// 取消时同步通知监听者（`CancelNotifier.kt:48-51`）；默认无监听能力。
    fn on_cancel(&self, listener: Box<dyn FnMut() + Send>) -> Option<CancelSubscription> {
        let _ = listener;
        None
    }
}

/// 永不取消（`CancellationToken.kt:54-59`）。
#[derive(Debug, Default, Clone, Copy)]
pub struct NeverCancelled;

impl CancellationToken for NeverCancelled {
    fn is_cancelled(&self) -> bool {
        false
    }
    fn reason(&self) -> Option<String> {
        None
    }
    fn cancel(&self, _reason: String) {}
    fn throw_if_cancelled(&self) -> Result<(), AsyncCancelled> {
        Ok(())
    }
}

struct SessionState {
    cancelled: bool,
    reason: Option<String>,
    next_id: u64,
    listeners: Vec<(u64, Box<dyn FnMut() + Send>)>,
}

/// 一局一个的会话令牌（`CancellationToken.kt:70-137`）。
#[derive(Clone)]
pub struct SessionCancellationToken {
    inner: Arc<Mutex<SessionState>>,
}

impl SessionCancellationToken {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(SessionState {
                cancelled: false,
                reason: None,
                next_id: 1,
                listeners: Vec::new(),
            })),
        }
    }

    /// 注册取消监听；注册时若已取消则立即在当前线程回调一次（`CancellationToken.kt:115-132`）。
    /// 返回的句柄 drop/close 时只注销监听、不取消令牌。
    pub fn subscribe(&self, listener: Box<dyn FnMut() + Send>) -> CancelSubscription {
        let mut immediate_listener: Option<Box<dyn FnMut() + Send>> = None;
        let id = {
            let mut st = self.inner.lock().expect("cancellation lock poisoned");
            let id = st.next_id;
            st.next_id += 1;
            if st.cancelled {
                // 已取消：不进表，锁外立即回调，避免与 cancel 快照重复。
                immediate_listener = Some(listener);
            } else {
                st.listeners.push((id, listener));
            }
            id
        };
        if let Some(mut l) = immediate_listener {
            let _ = std::panic::catch_unwind(AssertUnwindSafe(|| l()));
        }
        CancelSubscription {
            inner: self.inner.clone(),
            id,
            active: true,
        }
    }
}

impl Default for SessionCancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancellationToken for SessionCancellationToken {
    fn is_cancelled(&self) -> bool {
        self.inner.lock().expect("cancellation lock poisoned").cancelled
    }

    fn reason(&self) -> Option<String> {
        self.inner
            .lock()
            .expect("cancellation lock poisoned")
            .reason
            .clone()
    }

    fn cancel(&self, reason: String) {
        let snapshot = {
            let mut st = self.inner.lock().expect("cancellation lock poisoned");
            if st.cancelled {
                return; // 首次 cancel 先到者胜，后续不改写原因（CancellationToken.kt:95-98）。
            }
            st.cancelled = true;
            st.reason = Some(reason);
            st.listeners.drain(..).collect::<Vec<_>>()
        };
        // 先置位再回调：监听者看到的 is_cancelled 必须已是 true；锁外回调可安全重入。
        for (_, mut listener) in snapshot {
            let _ = std::panic::catch_unwind(AssertUnwindSafe(|| listener()));
        }
    }

    fn throw_if_cancelled(&self) -> Result<(), AsyncCancelled> {
        let st = self.inner.lock().expect("cancellation lock poisoned");
        if st.cancelled {
            Err(AsyncCancelled {
                reason: st.reason.clone().unwrap_or_else(|| "会话已关闭".to_string()),
            })
        } else {
            Ok(())
        }
    }

    fn on_cancel(&self, listener: Box<dyn FnMut() + Send>) -> Option<CancelSubscription> {
        Some(self.subscribe(listener))
    }
}

/// `subscribe` 返回的句柄；`close`/drop 幂等，只注销监听、不取消令牌
/// （`CancellationToken.kt:129-131`）。
pub struct CancelSubscription {
    inner: Arc<Mutex<SessionState>>,
    id: u64,
    active: bool,
}

impl CancelSubscription {
    /// 只注销监听，不取消令牌；幂等。
    pub fn close(mut self) {
        self.unregister();
        self.active = false;
    }

    fn unregister(&self) {
        if let Ok(mut st) = self.inner.lock() {
            st.listeners.retain(|(lid, _)| *lid != self.id);
        }
    }
}

impl Drop for CancelSubscription {
    fn drop(&mut self) {
        if self.active {
            self.unregister();
        }
    }
}
