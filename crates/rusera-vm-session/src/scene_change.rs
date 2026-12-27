//! 场景切换边界一次性消费（W28-L4，`ProcessRuntime.kt:2198-2211`）。
//!
//! `requestSceneChange` 在语句执行中置位；语句边界 `consumeSceneChangeBoundary`
//! 一次性取走标志并旁路通知 `beginHost.onSceneChanged()`。回调异常吞在本层
//! （Kotlin `runCatching` 同口径），绝不影响语句执行语义。
//!
//! 注意：本类型只负责「标志 + 旁路回调」的边界语义；真正的场景切换（重画标题、
//! 清屏、重载脚本）由宿主/上层在回调里完成，跨 crate 接线见最终交付清单。
#![forbid(unsafe_code)]

use std::panic::{catch_unwind, AssertUnwindSafe};

/// 场景切换请求的语句边界闸门（单线程，无内部可变性共享）。
#[derive(Clone, Debug, Default)]
pub struct SceneChangeBoundary {
    pending: bool,
}

impl SceneChangeBoundary {
    pub fn new() -> Self {
        Self::default()
    }

    /// 请求一次场景切换（`ProcessRuntime.kt:2198-2200`）。
    /// 重复请求只保留一个待消费标志（同一次切换不重复排队）。
    pub fn request_scene_change(&mut self) {
        self.pending = true;
    }

    pub fn is_pending(&self) -> bool {
        self.pending
    }

    /// 语句边界消费（`ProcessRuntime.kt:2207-2211`）。
    ///
    /// 无待处理直接返回；有则**先清标志**（一次性，避免同一次切换在每条语句上
    /// 重复触发），再旁路调用 `on_scene_changed`。回调 panic 被吞掉，标志保持已清。
    pub fn consume_scene_change_boundary<F>(&mut self, on_scene_changed: F)
    where
        F: FnOnce(),
    {
        if !self.pending {
            return;
        }
        self.pending = false;
        let _ = catch_unwind(AssertUnwindSafe(on_scene_changed));
    }

    /// 只取走标志、不发回调（无宿主装配或测试断言用）。
    pub fn take_pending(&mut self) -> bool {
        std::mem::take(&mut self.pending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn request_then_consume_fires_once() {
        let mut b = SceneChangeBoundary::new();
        let calls = Cell::new(0u32);
        b.request_scene_change();
        assert!(b.is_pending());
        b.consume_scene_change_boundary(|| calls.set(calls.get() + 1));
        assert_eq!(calls.get(), 1);
        assert!(!b.is_pending());
        // 第二次消费不重复触发。
        b.consume_scene_change_boundary(|| calls.set(calls.get() + 1));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn consume_without_request_is_noop() {
        let mut b = SceneChangeBoundary::new();
        let calls = Cell::new(0u32);
        b.consume_scene_change_boundary(|| calls.set(1));
        assert_eq!(calls.get(), 0);
        assert!(!b.is_pending());
    }

    #[test]
    fn callback_panic_is_swallowed_and_flag_cleared() {
        let mut b = SceneChangeBoundary::new();
        b.request_scene_change();
        b.consume_scene_change_boundary(|| panic!("host boom"));
        assert!(!b.is_pending());
        b.consume_scene_change_boundary(|| {});
    }

    #[test]
    fn repeated_request_coalesces() {
        let mut b = SceneChangeBoundary::new();
        b.request_scene_change();
        b.request_scene_change();
        assert!(b.is_pending());
        b.consume_scene_change_boundary(|| {});
        assert!(!b.is_pending());
    }
}

/// exec 场景闸门端口实现（exec src/scene_gate.rs）：r14 起由 session 构造期注入
/// `KernelExec.w28_scene_gate`，CALLSHARP SCENECHANGED 经 exec 端口置位；session tick
/// 经 kernel 端口消费。exec 语句循环自身的边界消费仍为后续接线。
impl rusera_vm_exec::SceneChangeBoundaryPort for SceneChangeBoundary {
    fn request_scene_change(&mut self) {
        self.request_scene_change();
    }

    fn is_pending(&self) -> bool {
        self.is_pending()
    }

    fn consume_scene_change_boundary(&mut self) {
        self.consume_scene_change_boundary(|| {});
    }
}
