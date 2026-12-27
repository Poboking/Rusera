//! W28-L1：`core/host/async/AsyncWait.kt` 的 VM 线程等待点状态机 + 同步降级驱动。
//!
//! 语义锚（Kotlin 源 `core-vm/src/jvmMain/kotlin/com/rusera/port/core/host/async/AsyncWait.kt`）：
//! - 终态 `AsyncWaitOutcome.Completed/Failed(cancelled,reason)`：`:17-27`；
//! - 循环节奏（泵邮箱 → 心跳 → 取事件 → 取消/超时）：`:44-54,176-253`；
//! - Chunk→appendLiveLine、Done→合并出参+清行+排空退出、Fail→清行+非取消诊断：`:214-235`；
//! - 无事件先查 token（静默取消）再查墙钟/单调双截止（超时报非取消 + 诊断）：`:238-251`；
//! - 派发被拒：Noop 静默同步降级，真实运行时被拒先打降级诊断：`:142-149`；
//! - 同步降级在 VM 线程原地跑方法体（`runSyncFallback`）：`:260-279`。
//!
//! Rust 落地口径：
//! - 事件队列/派发器/取消令牌/流出口复用 W25-L4 `host_logic::async_dispatcher` 与
//!   `async_cancellation`（`AsyncEvent`/`AsyncDispatcher`/`EventQueue`/`AsyncStreamSink`）；
//! - 出参槽合并（`NativeParam`）依赖 exec/fn 面（本 lane 禁改），本模块不复制；带锚阻塞
//!   = `run_async_wait` 的 Done 分支（Kotlin AsyncWait.kt:214-235 合并出参 + 清行 + 排空退出），
//!   待 Q10 exec/fn 派发槽接线后在该分支补 `NativeParam` 合并；
//! - 纯决策核 [`AsyncWaitCore`] 不碰线程/时钟，单测直接喂事件与时刻；[`run_async_wait`]
//!   是生产驱动（sleep 轮询，等价 Kotlin `condition.awaitNanos(16ms)` 的节奏）。

#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::host_logic::async_cancellation::{CancellationToken, NeverCancelled, SessionCancellationToken};
use crate::host_logic::async_dispatcher::{
    AsyncCallContext, AsyncDispatcher, AsyncEvent, AsyncStreamSink, EventQueue, NoopStreamSink,
};

/// 事件队列 poll 超时（毫秒）：取消/超时检测最坏延迟（`AsyncWait.kt:73`）。
pub const POLL_MS: u64 = 16;

/// 每轮邮箱泵预算（毫秒）；单次条数上限由实现保证 ≤64（`AsyncWait.kt:79`）。
pub const PUMP_BUDGET_MS: u64 = 2;

/// 超时诊断文案前缀（语言中立；`AsyncWait.kt:82`）。
pub const TIMEOUT_DIAGNOSTIC_PREFIX: &str = "异步调用超时";

/// 一次异步 CALLSHARP 等待的终态（`AsyncWaitOutcome`，`:17-27`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AsyncWaitOutcome {
    /// 正常完成（Done 事件或同步降级跑完）。
    Completed,
    /// 失败/取消/超时；`cancelled=true` 为玩家取消/会话关闭（无诊断行）。
    Failed {
        cancelled: bool,
        reason: Option<String>,
    },
}

/// 等待点可调参数（生产驱动用；`timeout_ms=0` 时由调用方给方法默认值）。
#[derive(Clone, Copy, Debug)]
pub struct AsyncWaitConfig {
    pub poll_ms: u64,
    pub pump_budget_ms: u64,
    pub default_timeout_ms: u64,
}

impl Default for AsyncWaitConfig {
    fn default() -> Self {
        Self {
            poll_ms: POLL_MS,
            pump_budget_ms: PUMP_BUDGET_MS,
            default_timeout_ms: 30_000,
        }
    }
}

/// 等待循环纯决策核：持有双截止（墙钟 + 单调兜底）与取消令牌。
///
/// 不碰线程与 IO：[`AsyncWaitCore::handle_event`] 处理工作线程事件，
/// [`AsyncWaitCore::tick`] 在无事件时做取消/超时判定。
pub struct AsyncWaitCore {
    deadline_wall_ms: u64,
    deadline_mono_ns: u64,
    timeout_ms: u64,
    token: Arc<SessionCancellationToken>,
}

impl AsyncWaitCore {
    /// `now_wall_ms`/`now_mono_ns` 由调用方注入（测试确定性；生产取系统时钟）。
    pub fn new(timeout_ms: u64, now_wall_ms: u64, now_mono_ns: u64) -> Self {
        let timeout = timeout_ms.max(1);
        Self {
            deadline_wall_ms: now_wall_ms.saturating_add(timeout),
            deadline_mono_ns: now_mono_ns.saturating_add(timeout.saturating_mul(1_000_000)),
            timeout_ms: timeout,
            token: Arc::new(SessionCancellationToken::new()),
        }
    }

    /// 传给派发器/工作线程的取消令牌（与本核同一实例）。
    pub fn token_arc(&self) -> Arc<dyn CancellationToken> {
        self.token.clone()
    }

    pub fn timeout_ms(&self) -> u64 {
        self.timeout_ms
    }

    /// 处理一个事件；返回 `Some(outcome)` 表示等待结束（调用方负责清流式残留）。
    /// 锚：`AsyncWait.kt:214-235`。
    pub fn handle_event(
        &mut self,
        event: AsyncEvent,
        stream: &mut dyn AsyncStreamSink,
        diagnostic: &mut dyn FnMut(&str),
    ) -> Option<AsyncWaitOutcome> {
        match event {
            AsyncEvent::Chunk { text } => {
                stream.append_live_line(&text);
                None
            }
            AsyncEvent::Done => {
                stream.clear_live_line();
                Some(AsyncWaitOutcome::Completed)
            }
            AsyncEvent::Fail {
                cancelled,
                reason,
                diagnostic: event_diag,
            } => {
                stream.clear_live_line();
                if !cancelled {
                    let line = event_diag
                        .as_deref()
                        .or(reason.as_deref())
                        .unwrap_or("异步调用失败");
                    diagnostic(line);
                }
                Some(AsyncWaitOutcome::Failed { cancelled, reason })
            }
        }
    }

    /// 无事件轮询：先取消（静默），再墙钟/单调双截止超时（非取消 + 诊断）。
    /// 锚：`AsyncWait.kt:238-251`。
    pub fn tick(
        &mut self,
        now_wall_ms: u64,
        now_mono_ns: u64,
        stream: &mut dyn AsyncStreamSink,
        diagnostic: &mut dyn FnMut(&str),
    ) -> Option<AsyncWaitOutcome> {
        if self.token.is_cancelled() {
            stream.clear_live_line();
            return Some(AsyncWaitOutcome::Failed {
                cancelled: true,
                reason: self.token.reason(),
            });
        }
        if now_wall_ms >= self.deadline_wall_ms || now_mono_ns >= self.deadline_mono_ns {
            self.token.cancel("超时".to_string());
            stream.clear_live_line();
            diagnostic(&format!("{TIMEOUT_DIAGNOSTIC_PREFIX}（{}ms）", self.timeout_ms));
            return Some(AsyncWaitOutcome::Failed {
                cancelled: false,
                reason: Some("timeout".to_string()),
            });
        }
        None
    }
}

fn now_wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn now_mono_ns() -> u64 {
    Instant::now().elapsed().as_nanos() as u64
}

/// 生产驱动：派发 → 事件循环；派发被拒走 VM 线程同步降级。
///
/// - `make_job` 是可重复调用的工厂（派发与同步降级各取一份闭包）；
/// - `notify_reject=false` 对应缺省 `NoopAsyncDispatcher`（静默降级，保金标逐字节不变）；
///   `true` 对应装了真实运行时却被拒（先打一行降级诊断，`AsyncWait.kt:144-146`）；
/// - `heartbeat` 每轮 VM 线程心跳（宿主可选接看门狗）；`diagnostic` 非取消失败/超时出口。
pub fn run_async_wait<D, F>(
    dispatcher: &mut D,
    generation: i64,
    timeout_ms: u64,
    stream: &mut dyn AsyncStreamSink,
    heartbeat: &mut dyn FnMut(u64),
    diagnostic: &mut dyn FnMut(&str),
    make_job: F,
    notify_reject: bool,
) -> AsyncWaitOutcome
where
    D: AsyncDispatcher,
    F: Fn() -> Box<dyn FnOnce(&mut AsyncCallContext) + Send>,
{
    run_async_wait_with_config(
        dispatcher,
        generation,
        timeout_ms,
        AsyncWaitConfig::default(),
        stream,
        heartbeat,
        diagnostic,
        make_job,
        notify_reject,
    )
}

/// 带显式配置的等待驱动：`poll_ms` 是无事件轮询间隔，`pump_budget_ms` 是每轮邮箱泵预算，
/// `default_timeout_ms` 仅在 `timeout_ms == 0` 时生效。三个配置字段均参与真实循环。
#[allow(clippy::too_many_arguments)]
pub fn run_async_wait_with_config<D, F>(
    dispatcher: &mut D,
    generation: i64,
    timeout_ms: u64,
    config: AsyncWaitConfig,
    stream: &mut dyn AsyncStreamSink,
    heartbeat: &mut dyn FnMut(u64),
    diagnostic: &mut dyn FnMut(&str),
    make_job: F,
    notify_reject: bool,
) -> AsyncWaitOutcome
where
    D: AsyncDispatcher,
    F: Fn() -> Box<dyn FnOnce(&mut AsyncCallContext) + Send>,
{
    let effective_timeout = if timeout_ms > 0 {
        timeout_ms
    } else {
        config.default_timeout_ms
    };
    let poll_ms = config.poll_ms.max(1);
    let mut core = AsyncWaitCore::new(effective_timeout, now_wall_ms(), now_mono_ns());
    let deadline_wall = core.deadline_wall_ms;
    let token = core.token_arc();
    let queue = EventQueue::new();

    let accepted = dispatcher.dispatch(
        generation,
        deadline_wall,
        token,
        Box::new(queue.clone()),
        make_job(),
    );

    if !accepted {
        if notify_reject {
            diagnostic("异步运行时不可用，已降级为同步执行");
        }
        return run_sync_fallback(make_job, effective_timeout, diagnostic);
    }

    loop {
        // 1) 先泵邮箱：等待期别的 VmCommand 不被饿死（预算 2ms，≤64 条由实现保证）。
        dispatcher.pump(config.pump_budget_ms);
        // 2) VM 心跳标记。
        heartbeat(now_wall_ms());
        // 3) 取事件（无事件睡 poll 节奏，保证取消/超时及时响应）。
        if let Some(event) = queue.pop() {
            if let Some(outcome) = core.handle_event(event, stream, diagnostic) {
                dispatcher.pump(config.pump_budget_ms); // 排空邮箱后退出
                stream.clear_live_line();
                return outcome;
            }
            continue;
        }
        // 4) 无事件：先取消再超时。
        if let Some(outcome) = core.tick(now_wall_ms(), now_mono_ns(), stream, diagnostic) {
            return outcome;
        }
        std::thread::sleep(Duration::from_millis(poll_ms));
    }
}

/// 同步降级：VM 线程原地跑方法体（`AsyncWait.kt:260-279`）。
/// 方法体内部自行收口失败；这里只兜未捕获 panic，绝不把异常抛给语料。
fn run_sync_fallback<F>(
    make_job: F,
    timeout_ms: u64,
    diagnostic: &mut dyn FnMut(&str),
) -> AsyncWaitOutcome
where
    F: Fn() -> Box<dyn FnOnce(&mut AsyncCallContext) + Send>,
{
    let token: Arc<dyn CancellationToken> = Arc::new(NeverCancelled);
    let deadline = now_wall_ms().saturating_add(timeout_ms);
    let mut ctx = AsyncCallContext::new(
        token,
        Some(deadline),
        Some(Box::new(NoopStreamSink)),
    );
    let job = make_job();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&mut ctx)));
    match result {
        Ok(()) => AsyncWaitOutcome::Completed,
        Err(_) => {
            diagnostic("异步调用同步降级执行失败");
            AsyncWaitOutcome::Failed {
                cancelled: false,
                reason: Some("panic".to_string()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // 仅测试用：生产路径不构造 NoopAsyncDispatcher（顶部生产 use 不含它，避免 unused 警告）。
    use crate::host_logic::async_dispatcher::NoopAsyncDispatcher;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct RecStream {
        lines: Vec<String>,
        cleared: bool,
    }
    impl AsyncStreamSink for RecStream {
        fn append_live_line(&mut self, text: &str) {
            self.lines.push(text.to_string());
        }
        fn clear_live_line(&mut self) {
            self.cleared = true;
        }
    }

    #[test]
    fn chunk_done_and_fail_decisions() {
        let mut core = AsyncWaitCore::new(10_000, 1000, 0);
        let mut stream = RecStream {
            lines: Vec::new(),
            cleared: false,
        };
        let mut diag = Vec::new();
        let mut d = |s: &str| diag.push(s.to_string());
        assert!(core
            .handle_event(AsyncEvent::Chunk { text: "a".into() }, &mut stream, &mut d)
            .is_none());
        assert_eq!(stream.lines, vec!["a"]);
        let out = core
            .handle_event(AsyncEvent::Done, &mut stream, &mut d)
            .unwrap();
        assert_eq!(out, AsyncWaitOutcome::Completed);
        assert!(stream.cleared);

        let mut core2 = AsyncWaitCore::new(10_000, 1000, 0);
        let mut s2 = RecStream {
            lines: Vec::new(),
            cleared: false,
        };
        let mut diag2 = Vec::new();
        let mut d2 = |s: &str| diag2.push(s.to_string());
        let out = core2
            .handle_event(
                AsyncEvent::Fail {
                    cancelled: false,
                    reason: Some("boom".into()),
                    diagnostic: Some("诊断".into()),
                },
                &mut s2,
                &mut d2,
            )
            .unwrap();
        assert_eq!(
            out,
            AsyncWaitOutcome::Failed {
                cancelled: false,
                reason: Some("boom".into())
            }
        );
        assert_eq!(diag2, vec!["诊断"]);
    }

    #[test]
    fn cancel_is_silent_and_timeout_diagnoses() {
        let mut core = AsyncWaitCore::new(10_000, 1000, 0);
        core.token.cancel("玩家取消".to_string());
        let mut stream = RecStream {
            lines: Vec::new(),
            cleared: false,
        };
        let mut diag = Vec::new();
        let mut d = |s: &str| diag.push(s.to_string());
        let out = core.tick(1000, 0, &mut stream, &mut d).unwrap();
        assert_eq!(
            out,
            AsyncWaitOutcome::Failed {
                cancelled: true,
                reason: Some("玩家取消".into())
            }
        );
        assert!(diag.is_empty(), "玩家取消不写诊断行");

        let mut core2 = AsyncWaitCore::new(1, 1000, 0); // 墙钟截止 1001ms
        let mut s2 = RecStream {
            lines: Vec::new(),
            cleared: false,
        };
        let mut diag2 = Vec::new();
        let mut d2 = |s: &str| diag2.push(s.to_string());
        let out = core2.tick(1001, 1_000_000, &mut s2, &mut d2).unwrap();
        assert_eq!(
            out,
            AsyncWaitOutcome::Failed {
                cancelled: false,
                reason: Some("timeout".into())
            }
        );
        assert!(diag2[0].contains(TIMEOUT_DIAGNOSTIC_PREFIX));
    }

    #[test]
    fn noop_dispatcher_falls_back_to_sync_job() {
        let mut dispatcher = NoopAsyncDispatcher;
        let counter = Arc::new(AtomicU32::new(0));
        let c = counter.clone();
        let mut stream = NoopStreamSink;
        let mut heartbeat = |_: u64| {};
        let mut diagnostic = |_: &str| {};
        let out = run_async_wait(
            &mut dispatcher,
            0,
            1000,
            &mut stream,
            &mut heartbeat,
            &mut diagnostic,
            move || {
                let c = c.clone();
                Box::new(move |_ctx: &mut AsyncCallContext| {
                    c.fetch_add(1, Ordering::SeqCst);
                })
            },
            false,
        );
        assert_eq!(out, AsyncWaitOutcome::Completed);
        assert_eq!(counter.load(Ordering::SeqCst), 1);
    }
}

#[cfg(test)]
mod host_p4_async_overflow_tests {
    use super::*;

    #[test]
    fn deadline_construction_saturates_instead_of_panicking_or_wrapping() {
        let c = AsyncWaitCore::new(u64::MAX, u64::MAX - 5, u64::MAX - 10);
        assert_eq!(c.deadline_wall_ms, u64::MAX);
        assert_eq!(c.deadline_mono_ns, u64::MAX);
        let n = AsyncWaitCore::new(15, 1_000, 2_000);
        assert_eq!(n.deadline_wall_ms, 1_015);
        assert_eq!(n.deadline_mono_ns, 2_000 + 15_000_000);
    }
}

#[cfg(test)]
mod host_async_event_roundtrip_tests {
    use super::*;

    struct RecStream {
        lines: Vec<String>,
        cleared: bool,
    }

    impl AsyncStreamSink for RecStream {
        fn append_live_line(&mut self, text: &str) {
            self.lines.push(text.to_string());
        }
        fn clear_live_line(&mut self) {
            self.cleared = true;
        }
    }

    /// 真实工作线程派发器：把 owned sink 移入上下文，任务在线程内回投 Chunk/Done。
    #[derive(Default)]
    struct WorkerDispatcher {
        budgets: Vec<u64>,
    }

    impl AsyncDispatcher for WorkerDispatcher {
        fn pump(&mut self, budget_ms: u64) -> u32 {
            self.budgets.push(budget_ms);
            0
        }
        fn current_generation(&self) -> i64 {
            0
        }
        fn dispatch(
            &mut self,
            _generation: i64,
            deadline_ms: u64,
            token: Arc<dyn CancellationToken>,
            sink: Box<dyn crate::host_logic::async_dispatcher::AsyncEventSink>,
            job: Box<dyn FnOnce(&mut AsyncCallContext) + Send>,
        ) -> bool {
            std::thread::spawn(move || {
                let mut ctx =
                    AsyncCallContext::new(token, Some(deadline_ms), None).with_events(sink);
                job(&mut ctx);
                ctx.emit_event(AsyncEvent::Done);
            });
            true
        }
    }

    #[test]
    fn worker_thread_events_return_through_owned_sink() {
        let mut dispatcher = WorkerDispatcher::default();
        let mut stream = RecStream {
            lines: Vec::new(),
            cleared: false,
        };
        let mut diag = Vec::new();
        let config = AsyncWaitConfig {
            poll_ms: 5,
            pump_budget_ms: 77,
            default_timeout_ms: 50,
        };
        let out = run_async_wait_with_config(
            &mut dispatcher,
            3,
            1_000,
            config,
            &mut stream,
            &mut |_| {},
            &mut |line| diag.push(line.to_string()),
            || {
                Box::new(|ctx: &mut AsyncCallContext| {
                    ctx.emit_event(AsyncEvent::Chunk {
                        text: "live".to_string(),
                    });
                })
            },
            false,
        );
        assert_eq!(out, AsyncWaitOutcome::Completed);
        assert_eq!(stream.lines, vec!["live"]);
        assert!(stream.cleared);
        assert!(diag.is_empty());
        assert!(!dispatcher.budgets.is_empty());
        assert!(dispatcher.budgets.iter().all(|budget| *budget == 77));
    }

    #[derive(Default)]
    struct PollDispatcher {
        sink: Option<std::sync::Mutex<Box<dyn crate::host_logic::async_dispatcher::AsyncEventSink>>>,
        budgets: Vec<u64>,
    }

    impl AsyncDispatcher for PollDispatcher {
        fn pump(&mut self, budget_ms: u64) -> u32 {
            self.budgets.push(budget_ms);
            if self.budgets.len() >= 2 {
                if let Some(sink) = self.sink.as_ref() {
                    sink.lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .emit(AsyncEvent::Done);
                }
            }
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
            sink: Box<dyn crate::host_logic::async_dispatcher::AsyncEventSink>,
            _job: Box<dyn FnOnce(&mut AsyncCallContext) + Send>,
        ) -> bool {
            self.sink = Some(std::sync::Mutex::new(sink));
            true
        }
    }

    #[test]
    fn config_poll_and_pump_budget_actually_drive_wait_loop() {
        let mut dispatcher = PollDispatcher::default();
        let mut stream = RecStream {
            lines: Vec::new(),
            cleared: false,
        };
        let config = AsyncWaitConfig {
            poll_ms: 20,
            pump_budget_ms: 13,
            default_timeout_ms: 10_000,
        };
        let started = Instant::now();
        let out = run_async_wait_with_config(
            &mut dispatcher,
            0,
            1_000,
            config,
            &mut stream,
            &mut |_| {},
            &mut |_| {},
            || Box::new(|_ctx: &mut AsyncCallContext| {}),
            false,
        );
        let elapsed = started.elapsed();
        assert_eq!(out, AsyncWaitOutcome::Completed);
        assert!(
            elapsed >= Duration::from_millis(15),
            "poll_ms=20 must be used before the second pump; elapsed={elapsed:?}"
        );
        assert!(dispatcher.budgets.len() >= 2);
        assert!(dispatcher.budgets.iter().all(|budget| *budget == 13));
    }
}
