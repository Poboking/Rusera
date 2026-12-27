//! `core/host/async/GameAsyncWiring.kt:41-140` 等价：异步运行时宿主装配门面。
//!
//! Kotlin 是 `object` 单例 + aux 槽两层；Rust 铁律 4 禁静态可变全局，落为实例 struct
//! [`GameAsyncWiring`]（状态挂 `HostBundle`），`install/uninstall` 显式传 `&mut RuntimeAux`。
//!
//! - [`GenerationCounter`]：core-vm 侧会话代际（`GameAsyncWiring.kt:105-118`）。
//! - [`GenerationBoundDispatcher`]：包装真实 dispatcher，`current_generation` 恒读门面计数器
//!   （`GameAsyncWiring.kt:124-139`），使语句层经 aux 槽读到的代际与 `bump_generation` 一致。
//!
//! **显式剩余**：Kotlin 单参 `install(dispatcher)` 依赖进程级 `boundAux` 单例；Rust 无全局，
//! 改为必传 `aux` 的 [`GameAsyncWiring::install`]。宿主须把 `bump_generation` 返回值同步给
//! core-async 会话作用域（`GameAsyncWiring.kt:92-96`），该适配在生产 driver 侧。

use std::sync::{Arc, Mutex};

use crate::host_logic::async_dispatcher::{install_async_dispatcher, AsyncDispatcher};
use crate::host_logic::async_slots::ASYNC_DISPATCHER_SLOT;
use crate::host_logic::runtime_aux::{AuxTypeError, RuntimeAux};

/// 会话代际计数器（`GameAsyncWiring.kt:105-118`）；`Mutex` 保证任意线程可读可递增。
#[derive(Default)]
pub struct GenerationCounter {
    value: Mutex<i64>,
}

impl GenerationCounter {
    pub fn increment_and_get(&self) -> i64 {
        let mut value = self.value.lock().expect("generation poisoned");
        *value += 1;
        *value
    }

    pub fn get(&self) -> i64 {
        *self.value.lock().expect("generation poisoned")
    }

    pub fn reset(&self) {
        *self.value.lock().expect("generation poisoned") = 0;
    }
}

/// 代际绑定包装器：dispatch/pump 委托真实实现，`current_generation` 恒读门面计数器
/// （`GameAsyncWiring.kt:124-139`）。
pub struct GenerationBoundDispatcher {
    delegate: Box<dyn AsyncDispatcher>,
    generation: Arc<GenerationCounter>,
}

impl AsyncDispatcher for GenerationBoundDispatcher {
    fn pump(&mut self, budget_ms: u64) -> u32 {
        self.delegate.pump(budget_ms)
    }

    fn current_generation(&self) -> i64 {
        self.generation.get()
    }

    fn dispatch(
        &mut self,
        generation: i64,
        deadline_ms: u64,
        token: Arc<dyn crate::host_logic::async_cancellation::CancellationToken>,
        sink: Box<dyn crate::host_logic::async_dispatcher::AsyncEventSink>,
        job: Box<dyn FnOnce(&mut crate::host_logic::async_dispatcher::AsyncCallContext) + Send>,
    ) -> bool {
        self.delegate
            .dispatch(generation, deadline_ms, token, sink, job)
    }
}

/// 异步运行时宿主装配门面（`GameAsyncWiring.kt:41`）。
#[derive(Default)]
pub struct GameAsyncWiring {
    generation: Arc<GenerationCounter>,
}

impl GameAsyncWiring {
    pub fn new() -> Self {
        Self::default()
    }

    /// 共享代际计数器句柄（供生产 driver 同步给 core-async 会话作用域）。
    pub fn generation_handle(&self) -> Arc<GenerationCounter> {
        self.generation.clone()
    }

    /// 主装配入口：先摘旧槽再装代际绑定包装器（`GameAsyncWiring.kt:64-69`）。
    /// 必须在 VM 启动前或 VM 线程调用（`GameAsyncWiring.kt:30-33`）。
    pub fn install(
        &self,
        aux: &mut RuntimeAux,
        dispatcher: Box<dyn AsyncDispatcher>,
    ) -> Result<(), AuxTypeError> {
        aux.remove(ASYNC_DISPATCHER_SLOT);
        self.generation.reset();
        let bound = GenerationBoundDispatcher {
            delegate: dispatcher,
            generation: self.generation.clone(),
        };
        install_async_dispatcher(aux, Box::new(bound))
    }

    /// 卸下当前会话 dispatcher 并复位代际；幂等（`GameAsyncWiring.kt:85-89`）。
    pub fn uninstall(&self, aux: &mut RuntimeAux) {
        aux.remove(ASYNC_DISPATCHER_SLOT);
        self.generation.reset();
    }

    /// 会话代际递增（读档/切场景/换会话时由宿主调用），返回递增后的新代际
    /// （`GameAsyncWiring.kt:96`）。`reason` 仅诊断用，不参与逻辑。
    pub fn bump_generation(&self, _reason: &str) -> i64 {
        self.generation.increment_and_get()
    }

    /// 当前 core-vm 侧会话代际（未安装时恒 0）。
    pub fn current_generation(&self) -> i64 {
        self.generation.get()
    }
}
