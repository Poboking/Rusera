//! `core/host/async/AsyncDispatcher.kt:38-89` + `AsyncNativeMethod.kt:65-72`
//! （`AsyncCallContext`/`StreamSink`）等价的**同步内核端口**。
//!
//! Kotlin `AsyncDispatcher.dispatch` 吃 `suspend (AsyncCallContext) -> Unit` 协程块，
//! 由 `core-async` 在工作线程跑；Rust 同步内核无协程运行时，本批把可映射的面落为：
//! - [`AsyncEvent`] / [`AsyncEventSink`] / [`EventQueue`]：工作线程 → VM 线程的结果事件
//!   （Chunk/Done/Fail，`AsyncDispatcher.kt:40-50`），队列保序、非阻塞入队；
//! - [`AsyncStreamSink`] / [`NoopStreamSink`]：流式临时行出口（`AsyncNativeMethod.kt:67`）；
//! - [`AsyncCallContext`]：token / 墙钟截止 / 流出口 / 诊断出口；
//! - [`AsyncDispatcher`] trait：`pump`（VM 线程排空邮箱，≤64 条）、`current_generation`、
//!   同步 `dispatch`（job 闭包）；[`NoopAsyncDispatcher`] 恒拒 → 等待点降级同步执行
//!   （`AsyncDispatcher.kt:77-89`，非桩：这是 Kotlin 既有的「无运行时」缺省实现）。
//!
//! **显式剩余（不造桩）**：生产工作线程/协程派发（`core-async` 等价物）、真实 `pump`
//! 邮箱与 `VmCommand` 应用、`AsyncNativeMethod` 的 `NativeParam` 出参槽回写（依赖
//! exec/builtins 的 `NativeParam` 面，本批未接入）。

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use crate::host_logic::async_cancellation::CancellationToken;
use crate::host_logic::async_slots::ASYNC_DISPATCHER_SLOT;
use crate::host_logic::runtime_aux::{AuxTypeError, RuntimeAux};

/// 工作线程回投给 VM 线程的结果事件（`AsyncDispatcher.kt:40-50`）。
#[derive(Debug, Clone)]
pub enum AsyncEvent {
    /// 流式文本块（保序、可合并但不得乱序）。
    Chunk { text: String },
    /// 方法体正常返回。
    Done,
    /// 失败/取消/超时；`cancelled=true` 为玩家取消/会话关闭（无诊断行）。
    Fail {
        cancelled: bool,
        reason: Option<String>,
        diagnostic: Option<String>,
    },
}

/// 事件回投口（实现方在工作线程调用，必须非阻塞；`AsyncDispatcher.kt:47`）。
pub trait AsyncEventSink: Send {
    fn emit(&mut self, event: AsyncEvent);
}

/// 本地保序事件队列（headless/测试与真实邮箱的最小等价；`AsyncWait.kt:114-120`）。
#[derive(Clone, Default)]
pub struct EventQueue {
    events: Arc<Mutex<VecDeque<AsyncEvent>>>,
}

impl EventQueue {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn push(&self, event: AsyncEvent) {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push_back(event);
    }
    pub fn pop(&self) -> Option<AsyncEvent> {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pop_front()
    }
    pub fn len(&self) -> usize {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl AsyncEventSink for EventQueue {
    fn emit(&mut self, event: AsyncEvent) {
        self.push(event);
    }
}

/// 流式临时行出口（`AsyncNativeMethod.kt:67` 的 `StreamSink`）。
pub trait AsyncStreamSink: Send {
    fn append_live_line(&mut self, text: &str);
    fn clear_live_line(&mut self);
}

/// 空流出口（headless/同步降级；`AsyncWait.kt:312` 的 `NoopStreamSink`）。
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopStreamSink;

impl AsyncStreamSink for NoopStreamSink {
    fn append_live_line(&mut self, _text: &str) {}
    fn clear_live_line(&mut self) {}
}

/// 一次异步调用的上下文（`AsyncNativeMethod.kt:65-72`）。
pub struct AsyncCallContext {
    pub token: Arc<dyn CancellationToken>,
    /// 绝对截止墙钟毫秒；`None` 明确表示不限（不再用 `u64::MAX` 充当哨兵）。
    pub deadline_ms: Option<u64>,
    pub stream: Option<Box<dyn AsyncStreamSink>>,
    diagnostics: Option<Box<dyn FnMut(&str) + Send>>,
    /// 派发器交给本次调用的 owned 事件回投口；工作线程经 [`Self::emit_event`] 回投。
    events: Option<Box<dyn AsyncEventSink>>,
}

impl AsyncCallContext {
    pub fn new(
        token: Arc<dyn CancellationToken>,
        deadline_ms: Option<u64>,
        stream: Option<Box<dyn AsyncStreamSink>>,
    ) -> Self {
        Self {
            token,
            deadline_ms,
            stream,
            diagnostics: None,
            events: None,
        }
    }

    /// 绑定本次调用的 owned 事件回投口（由 `AsyncDispatcher::dispatch` 构造上下文时调用）。
    pub fn with_events(mut self, events: Box<dyn AsyncEventSink>) -> Self {
        self.events = Some(events);
        self
    }

    /// 工作线程回投一条事件；同步降级上下文未绑定回投口时为 no-op。
    pub fn emit_event(&mut self, event: AsyncEvent) {
        if let Some(sink) = self.events.as_mut() {
            sink.emit(event);
        }
    }

    /// 诊断行出口（不含凭据；由宿主决定日志/上屏，`AsyncNativeMethod.kt:71`）。
    pub fn set_diagnostics(&mut self, sink: Box<dyn FnMut(&str) + Send>) {
        self.diagnostics = Some(sink);
    }

    pub fn diagnostics(&mut self, line: &str) {
        if let Some(sink) = self.diagnostics.as_mut() {
            sink(line);
        }
    }
}

/// 异步运行时端口（`AsyncDispatcher.kt:38-69`）。
pub trait AsyncDispatcher: Send + Sync {
    /// VM 线程每轮调用：排空邮箱/应用待处理命令，返回实际应用条数（实现方须 ≤64）。
    fn pump(&mut self, budget_ms: u64) -> u32;
    /// 当前会话代际（关闭/读档/切场景后由宿主递增）。
    fn current_generation(&self) -> i64;
    /// 派发一次异步调用。`true`=已受理；`false`=无运行时/关闭/背压，等待点据此降级为
    /// VM 线程同步执行（`AsyncDispatcher.kt:51-57`）。
    ///
    /// `sink` 是 owned 且 `Send` 的回投口：受理后派发器须把它移入工作线程执行的
    /// [`AsyncCallContext`]（`AsyncCallContext::new(..).with_events(sink)`），任务经
    /// [`AsyncCallContext::emit_event`] 回投 `Chunk`/`Done`/`Fail`。
    fn dispatch(
        &mut self,
        generation: i64,
        deadline_ms: u64,
        token: Arc<dyn CancellationToken>,
        sink: Box<dyn AsyncEventSink>,
        job: Box<dyn FnOnce(&mut AsyncCallContext) + Send>,
    ) -> bool;
}

/// 缺省异步运行时：恒拒派发、泵恒 0、代际恒 0（`AsyncDispatcher.kt:77-89`）。
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopAsyncDispatcher;

impl AsyncDispatcher for NoopAsyncDispatcher {
    fn pump(&mut self, _budget_ms: u64) -> u32 {
        0
    }
    fn current_generation(&self) -> i64 {
        0
    }
    fn dispatch(
        &mut self,
        _generation: i64,
        _deadline_ms: u64,
        _token: Arc<dyn CancellationToken>,
        _sink: Box<dyn AsyncEventSink>,
        _job: Box<dyn FnOnce(&mut AsyncCallContext) + Send>,
    ) -> bool {
        false
    }
}

/// 取当前 VM 的异步运行时；未安装返回 `Ok(None)`（**不建槽**，`AsyncSlots.kt:19-20`）。
pub fn async_dispatcher(aux: &RuntimeAux) -> Result<Option<&dyn AsyncDispatcher>, AuxTypeError> {
    Ok(aux.peek::<Box<dyn AsyncDispatcher>>(ASYNC_DISPATCHER_SLOT)?.map(|b| &**b))
}

/// 宿主装配点：把真实 [`AsyncDispatcher`] 装进 VM 的 aux 槽（`AsyncSlots.kt:26-28`）。
pub fn install_async_dispatcher(
    aux: &mut RuntimeAux,
    dispatcher: Box<dyn AsyncDispatcher>,
) -> Result<(), AuxTypeError> {
    aux.slot(ASYNC_DISPATCHER_SLOT, move || dispatcher)
        .map(|_| ())
}
