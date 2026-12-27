//! Kotlin→Rust 移植：`mod/ComDispatchTrigger.kt:25`（COM 派发只读观察缝）。
//!
//! 引擎在每次按名派发（`FunctionHookWiring.dispatchCall` 漏斗）路由查表/hook 槽/原函数之前
//! 询问 `matches`；命中后调一次 `on_com_dispatch`。触发器只做只读观察 + 证据送交互管线，
//! 不得改游戏状态。关态（未安装）= 派发路径只多一次空判，逐字节零漂移。
//!
//! Rust 侧以 trait 承载；生产装配（`ModRuntimeHost`/`FunctionHookWiring`）在后续波次注入。

/// COM 派发触发器（`ComDispatchTrigger.kt:25`）。
pub trait ComDispatchTrigger: Send + Sync {
    /// 本次派发的函数键（调用点原样）是否算一次互动发起；热路径禁重活，建议 O(1) 集合判断。
    fn matches(&self, function_key: &str) -> bool;

    /// 命中后的只读观察回调（VM 线程；禁阻塞 IO/长计算）。
    fn on_com_dispatch(&self, function_key: &str);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingTrigger {
        hits: AtomicUsize,
    }
    impl ComDispatchTrigger for CountingTrigger {
        fn matches(&self, function_key: &str) -> bool {
            function_key.eq_ignore_ascii_case("USERCOM")
        }
        fn on_com_dispatch(&self, _function_key: &str) {
            self.hits.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn matches_and_callback_only_on_hit() {
        let t = CountingTrigger {
            hits: AtomicUsize::new(0),
        };
        assert!(t.matches("USERCOM"));
        assert!(!t.matches("USERINIT"));
        if t.matches("USERCOM") {
            t.on_com_dispatch("USERCOM");
        }
        assert_eq!(t.hits.load(Ordering::SeqCst), 1);
    }
}
