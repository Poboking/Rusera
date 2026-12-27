//! W28-L4 场景切换边界的 exec 语句层消费接口
//! （Kotlin `ProcessRuntime.kt:2198-2211`）。
//!
//! 具体状态机在 session crate（`SceneChangeBoundary`，`rusera-vm-session/src/scene_change.rs`）；
//! exec 语句循环（`vm.rs`/`dispatch.rs`，本 lane 禁改）后续在语句边界调用本 trait 的
//! [`SceneChangeBoundaryPort::consume_scene_change_boundary`]。当前只定义接口契约，
//! 不接 dispatch/vm，消费点接线见最终交付清单。
//!
//! 语义：`request_scene_change` 置位（重复请求合并为一个待消费标志）；
//! 消费时**先清标志**再旁路回调，回调异常由实现吞掉（Kotlin `runCatching` 同口径），
//! 绝不影响语句执行语义。
//!
//! W28-L4 r14：`KernelExec` 持有本端口（`w28_scene_gate`），CALLSHARP `SCENECHANGED`
//! 经 [`KernelExec::note_callsharp_scene_signal`] 置位；session 构造期注入
//! `SceneChangeBoundary`，tick 边界经 [`KernelExec::consume_scene_change_gate`] 消费并回调
//! 宿主 hook。exec 语句循环自身的边界消费（vm/dispatch）仍为后续接线。
#![forbid(unsafe_code)]

/// 语句边界场景切换闸门端口（exec 消费面；session 具体类型实现）。
pub trait SceneChangeBoundaryPort: Send {
    /// 请求一次场景切换（`ProcessRuntime.kt:2198-2200`）。
    fn request_scene_change(&mut self);

    /// 是否有未消费请求。
    fn is_pending(&self) -> bool;

    /// 语句边界一次性消费（`ProcessRuntime.kt:2207-2211`）。
    /// 无 pending 直接返回；有则先清标志，再执行旁路通知（异常吞在实现层）。
    fn consume_scene_change_boundary(&mut self);
}

/// CALLSHARP 显式切场景入口名（Kotlin `SceneSignalBridge.kt:34`，注册表 uppercase 归一）。
pub const SCENE_CHANGED_METHOD: &str = "SCENECHANGED";

impl<S: crate::source::FlatStmtSource> crate::vm::KernelExec<S> {
    /// 注入场景切换闸门（`None` = 不接场景信号，CALLSHARP SCENECHANGED 仅走既有派发）。
    pub fn set_scene_change_gate(
        &mut self,
        gate: Option<Box<dyn SceneChangeBoundaryPort>>,
    ) {
        self.w28_scene_gate = gate;
    }

    /// 经闸门请求一次场景切换（重复请求由实现合并）。
    pub fn request_scene_change(&mut self) {
        if let Some(gate) = self.w28_scene_gate.as_mut() {
            gate.request_scene_change();
        }
    }

    /// 闸门是否有未消费请求。
    pub fn scene_gate_pending(&self) -> bool {
        self.w28_scene_gate
            .as_ref()
            .map_or(false, |g| g.is_pending())
    }

    /// 经闸门一次性消费（清标志；旁路回调由 session 层在 tick 边界装配）。
    pub fn consume_scene_change_gate(&mut self) {
        if let Some(gate) = self.w28_scene_gate.as_mut() {
            gate.consume_scene_change_boundary();
        }
    }

    /// CALLSHARP 方法名 → 场景切换触发：仅 `SCENECHANGED`（大小写不敏感）置位，
    /// 其余方法名无操作（Kotlin `sceneSignalMethods` 只注册这一个 native 方法）。
    pub(crate) fn note_callsharp_scene_signal(&mut self, method_name: &str) {
        if method_name.eq_ignore_ascii_case(SCENE_CHANGED_METHOD) {
            self.request_scene_change();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 最小契约桩：验证 trait 形状可供未来 exec 消费点使用。
    struct MockGate {
        pending: bool,
        consumed: u32,
    }

    impl SceneChangeBoundaryPort for MockGate {
        fn request_scene_change(&mut self) {
            self.pending = true;
        }
        fn is_pending(&self) -> bool {
            self.pending
        }
        fn consume_scene_change_boundary(&mut self) {
            if !self.pending {
                return;
            }
            self.pending = false;
            self.consumed += 1;
        }
    }

    #[test]
    fn port_contract_coalesces_and_consumes_once() {
        let mut g = MockGate { pending: false, consumed: 0 };
        assert!(!g.is_pending());
        g.consume_scene_change_boundary();
        assert_eq!(g.consumed, 0);
        g.request_scene_change();
        g.request_scene_change();
        assert!(g.is_pending());
        g.consume_scene_change_boundary();
        assert!(!g.is_pending());
        assert_eq!(g.consumed, 1);
        g.consume_scene_change_boundary();
        assert_eq!(g.consumed, 1);
    }

    use std::sync::{Arc, Mutex};

    /// 记录 request/consume/notify 顺序的真实闸门桩（合并语义照 session 实现）。
    struct RecordingGate {
        pending: bool,
        log: Arc<Mutex<Vec<&'static str>>>,
    }

    impl SceneChangeBoundaryPort for RecordingGate {
        fn request_scene_change(&mut self) {
            self.log.lock().unwrap().push("request");
            self.pending = true;
        }
        fn is_pending(&self) -> bool {
            self.pending
        }
        fn consume_scene_change_boundary(&mut self) {
            if self.pending {
                self.pending = false;
                self.log.lock().unwrap().push("consume+notify");
            }
        }
    }

    fn kernel_without_gate() -> crate::vm::KernelExec<crate::source::FlatImage> {
        let mut b = crate::source::ProgramBuilder::new();
        b.globals(0, 0);
        b.add_stmt(
            crate::source::OP_RETURN,
            crate::source::Site::Return { expr: crate::source::NO_EXPR },
        );
        let end = b.stmt_count();
        b.add_func(crate::source::FuncMeta {
            name: "MAIN".to_string(),
            entry: 0,
            end,
            local_int: 0,
            local_str: 0,
            arg_int: 0,
            arg_str: 0,
            int_required: 0,
            str_required: 0,
            int_defaults: Vec::new(),
            str_defaults: Vec::new(),
        });
        let img = b.finish().expect("valid image");
        crate::vm::KernelExec::new(img, crate::vm::ExecConfig::default())
    }

    #[test]
    fn kernel_routes_callsharp_scene_signal_to_gate_and_coalesces() {
        let mut k = kernel_without_gate();
        // 未注入闸门：所有入口都是安全 no-op，不伪造 pending。
        assert!(!k.scene_gate_pending());
        k.request_scene_change();
        k.note_callsharp_scene_signal(SCENE_CHANGED_METHOD);
        k.consume_scene_change_gate();
        assert!(!k.scene_gate_pending());

        let log = Arc::new(Mutex::new(Vec::new()));
        k.set_scene_change_gate(Some(Box::new(RecordingGate {
            pending: false,
            log: log.clone(),
        })));
        // 大小写不敏感命中 SCENECHANGED；其它方法名不请求；重复命中只合并为一个待消费标志。
        k.note_callsharp_scene_signal("scenechanged");
        k.note_callsharp_scene_signal("OTHER_METHOD");
        k.note_callsharp_scene_signal("SceneChanged");
        assert!(k.scene_gate_pending());
        k.consume_scene_change_gate();
        assert!(!k.scene_gate_pending());
        k.consume_scene_change_gate(); // 无 pending 不再通知
        assert_eq!(*log.lock().unwrap(), vec!["request", "request", "consume+notify"]);

        // 显式请求入口同样透传；解绑后恢复 no-op。
        k.request_scene_change();
        assert!(k.scene_gate_pending());
        k.set_scene_change_gate(None);
        assert!(!k.scene_gate_pending());
        k.request_scene_change();
        assert!(!k.scene_gate_pending());
    }
}