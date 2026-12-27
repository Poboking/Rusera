//! Kotlin→Rust 移植：`save/SaveDiagnostics.kt:41`（存档写失败留痕口，**只诊断，不改语义**）。
//!
//! 原版 `SaveTo` 把整段落盘包在 `catch { return false }`（VariableEvaluator.cs:2666-2669），
//! 异常本体在移植侧没有出口。本模块提供：环形缓冲留痕、上屏摘要（取走即清空）、
//! 宿主失败观察者、同 op 上报冷却闸（10 分钟）。**不抛异常、不改返回值、core 自己不落盘不上报**。
//!
//! Rust 适配：Kotlin `object SaveDiagnostics` 进程单例 → 可注入实例 [`SaveDiagnostics`]
//! （`Mutex`/`RwLock` 内部态 + 可注入时钟），宿主在接线波拥有一个实例；本 crate 不做静态可变全局。
//! 观察者回调在环形缓冲入队之后、锁外（以 Arc 快照分发，允许重入）执行，其 panic 经
//! `catch_unwind` 吞掉，绝不冒进存档主路径（对齐 `SaveDiagnostics.kt:185-213`）。
//!
//! 锚：`SaveDiagnostics.kt:41`（object）、`:44` PREFIX、`:47` RING、`:68` recordSaveFailure、
//! `:73` consumeSaveFailure、`:92` Failure、`:115` onFailure、`:126` ALERT_COOLDOWN_MINUTES、
//! `:146` claimFailureAlert、`:168` report、`:224` note、`:237` snapshot、`:240` clear。

use std::collections::{HashMap, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// logcat / 测试输出里一眼可认的前缀（`SaveDiagnostics.kt:44`）。
pub const PREFIX: &str = "[rusera][save]";
/// 环形缓冲深度（`SaveDiagnostics.kt:47`）。
pub const RING_CAPACITY: usize = 16;
/// 同一 op 两次主动上报之间的冷却窗口（分钟）（`SaveDiagnostics.kt:126`）。
pub const ALERT_COOLDOWN_MINUTES: i64 = 10;
/// 冷却窗口毫秒形态（`SaveDiagnostics.kt:129`）。
pub const ALERT_COOLDOWN_MS: u64 = ALERT_COOLDOWN_MINUTES as u64 * 60 * 1000;

/// 一次写失败的可上报摘要（只给宿主上报链读，不含异常对象本身）（`SaveDiagnostics.kt:92`）。
#[derive(Debug, Clone)]
pub struct SaveFailure {
    pub op: String,
    pub path: String,
    pub stage: String,
    pub error_class: String,
    pub message: Option<String>,
}

/// 失败观察者：每次 [`SaveDiagnostics::report`] 落地一条后同步回调一次（`SaveDiagnostics.kt:115`）。
pub type FailureObserver = Box<dyn Fn(&SaveFailure) + Send + Sync>;

/// 存档失败诊断留痕器（实例由宿主拥有；测试可 `new` + `with_clock`）。
pub struct SaveDiagnostics {
    ring: Mutex<VecDeque<String>>,
    last_summary: Mutex<Option<String>>,
    alert_stamps: Mutex<HashMap<String, u64>>,
    clock: Mutex<Box<dyn Fn() -> u64 + Send + Sync>>,
    observer: RwLock<Option<Arc<dyn Fn(&SaveFailure) + Send + Sync>>>,
}

impl Default for SaveDiagnostics {
    fn default() -> Self {
        Self::new()
    }
}

impl SaveDiagnostics {
    pub fn new() -> Self {
        Self {
            ring: Mutex::new(VecDeque::with_capacity(RING_CAPACITY)),
            last_summary: Mutex::new(None),
            alert_stamps: Mutex::new(HashMap::new()),
            clock: Mutex::new(Box::new(default_clock_ms)),
            observer: RwLock::new(None),
        }
    }

    /// 注入时钟（单测用；生产走墙钟）。
    pub fn with_clock<F>(mut self, clock: F) -> Self
    where
        F: Fn() -> u64 + Send + Sync + 'static,
    {
        self.clock = Mutex::new(Box::new(clock));
        self
    }

    /// 安装/卸载失败观察者（宿主 app 壳安装；core 自己不装）。
    pub fn set_on_failure(&self, observer: Option<FailureObserver>) {
        let observer = observer.map(Arc::from);
        *self.observer.write().expect("observer lock") = observer;
    }

    /// 记录（或传 None 清空）最近一次存档失败的上屏摘要（`SaveDiagnostics.kt:68`）。
    pub fn record_save_failure(&self, summary: Option<String>) {
        *self.last_summary.lock().expect("summary lock") = summary;
    }

    /// 取走并清空上屏摘要；没有现场返回 None（`SaveDiagnostics.kt:73`）。
    pub fn consume_save_failure(&self) -> Option<String> {
        self.last_summary.lock().expect("summary lock").take()
    }

    /// 争一次「本 op 现在可以上报」的名额：true=放行并记下时刻，false=冷却中（`SaveDiagnostics.kt:146`）。
    ///
    /// 时钟回拨（NTP 校时）按「冷却已过」处理：负差值不在 `0..COOLDOWN` 区间 ⇒ 放行，宁多报不吞现场。
    pub fn claim_failure_alert(&self, op: &str) -> bool {
        let now = self.now_ms();
        let mut stamps = self.alert_stamps.lock().expect("stamps lock");
        let cooling = match stamps.get(op) {
            Some(&last) => {
                let diff = now as i64 - last as i64;
                diff >= 0 && diff < ALERT_COOLDOWN_MS as i64
            }
            None => false,
        };
        if cooling {
            false
        } else {
            stamps.insert(op.to_string(), now);
            true
        }
    }

    /// 记一次写失败（`SaveDiagnostics.kt:168`）。本函数跑在失败 catch 块里，**永远不抛**。
    ///
    /// `error_class`/`message` 是被吞异常的类全名与消息（Rust 侧由调用方以
    /// `std::any::type_name::<E>()` 与 `e.to_string()` 提供）；`context` 为落盘现场快照，
    /// `stack` 为可选完整栈文本（Rust 无 JVM 栈，宿主可传 backtrace 或空串）。
    pub fn report(
        &self,
        op: &str,
        path: &str,
        stage: &str,
        error_class: &str,
        message: Option<&str>,
        context: &str,
        stack: &str,
    ) {
        let mut line = format!(
            "{PREFIX} {op} 失败 stage={stage} path={path} {error_class}: {}",
            message.unwrap_or("")
        );
        if !context.is_empty() {
            line.push('\n');
            line.push_str(&format!("{PREFIX} 现场 {context}"));
        }
        if !stack.is_empty() {
            line.push('\n');
            line.push_str(stack);
        }
        self.push_ring(line);
        // 观察者在环形缓冲入队之后通知；其 panic 仍只记入环形缓冲，绝不冒进主路径，也不直接写宿主 stderr。
        let failure = SaveFailure {
            op: op.to_string(),
            path: path.to_string(),
            stage: stage.to_string(),
            error_class: error_class.to_string(),
            message: message.map(str::to_string),
        };
        self.notify_failure(&failure);
    }

    /// 记一条「不是失败但值得留痕」的现场（如原子换名失败、已退原地覆盖）（`SaveDiagnostics.kt:224`）。
    pub fn note(&self, op: &str, path: &str, detail: &str) {
        let line = format!("{PREFIX} {op} 退路 path={path} {detail}");
        self.push_ring(line);
    }

    fn push_ring(&self, line: String) {
        let mut ring = self.ring.lock().expect("ring lock");
        ring.push_back(line);
        while ring.len() > RING_CAPACITY {
            ring.pop_front();
        }
    }

    /// 最近的失败摘要（最新在后）；空 = 本会话没失败过（`SaveDiagnostics.kt:237`）。
    pub fn snapshot(&self) -> Vec<String> {
        self.ring.lock().expect("ring lock").iter().cloned().collect()
    }

    /// 清空环形缓冲与上报冷却表（`SaveDiagnostics.kt:240`）。**不清**上屏摘要（对齐 Kotlin）。
    pub fn clear(&self) {
        self.ring.lock().expect("ring lock").clear();
        self.alert_stamps.lock().expect("stamps lock").clear();
    }

    fn notify_failure(&self, failure: &SaveFailure) {
        // 只克隆 Arc 并立即放锁：回调内 report/set_on_failure 不会重入同一把锁。
        let observer = self.observer.read().expect("observer lock").clone();
        if let Some(observer) = observer {
            let outcome = catch_unwind(AssertUnwindSafe(|| observer(failure)));
            if outcome.is_err() {
                self.push_ring(format!("{PREFIX} 失败观察者抛异常（已忽略）"));
            }
        }
    }

    fn now_ms(&self) -> u64 {
        let clock = self.clock.lock().expect("clock lock");
        match catch_unwind(AssertUnwindSafe(|| clock())) {
            Ok(now) => now,
            Err(_) => default_clock_ms(),
        }
    }
}

fn default_clock_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    #[test]
    fn ring_caps_and_observer_sees_enqueued_failure_then_panic_swallowed() {
        let diag = SaveDiagnostics::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = Arc::clone(&seen);
        diag.set_on_failure(Some(Box::new(move |f: &SaveFailure| {
            seen_clone.lock().unwrap().push(f.op.clone());
        })));

        for _ in 0..18 {
            diag.report("SAVEDATA", "slot/1.sav", "write", "java.io.IOException", Some("boom"), "", "");
        }
        assert_eq!(diag.snapshot().len(), RING_CAPACITY);
        assert_eq!(seen.lock().unwrap().len(), 18, "每次 report 都回调观察者");
        assert!(diag.snapshot().last().unwrap().contains("stage=write"));

        // 观察者 panic 被吞：report 不抛、环形缓冲继续增长。
        diag.set_on_failure(Some(Box::new(|_f: &SaveFailure| panic!("observer boom"))));
        diag.report("SAVEGLOBAL", "g.sav", "encode", "E", None, "ctx", "stack");
        assert_eq!(diag.snapshot().len(), RING_CAPACITY);
        assert!(diag.snapshot().last().unwrap().contains("失败观察者抛异常"), "输出由宿主消费环形缓冲，不由内核写 stderr");
        let joined = diag.snapshot().join("\n");
        assert!(joined.contains("现场 ctx") && joined.contains("stack"), "context/stack 必须保留在缓冲诊断中");
    }

    #[test]
    fn save_failure_summary_is_take_and_clear() {
        let diag = SaveDiagnostics::new();
        assert_eq!(diag.consume_save_failure(), None);
        diag.record_save_failure(Some("一句话现场".into()));
        assert_eq!(diag.consume_save_failure(), Some("一句话现场".into()));
        assert_eq!(diag.consume_save_failure(), None, "取走即失效");
        diag.record_save_failure(None);
        assert_eq!(diag.consume_save_failure(), None);
    }

    #[test]
    fn failure_observer_can_reenter_report_and_replace_itself_without_deadlock() {
        let diag = Arc::new(SaveDiagnostics::new());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls_in = Arc::clone(&calls);
        let weak = Arc::downgrade(&diag);
        diag.set_on_failure(Some(Box::new(move |_failure| {
            let call = calls_in.fetch_add(1, Ordering::SeqCst);
            if call == 0 {
                // 模拟观察者上报失败后再次触发诊断；旧实现持有 observer.write 会自锁死。
                if let Some(inner) = weak.upgrade() {
                    inner.report("NESTED", "slot/2.sav", "notify", "E", None, "", "");
                }
            }
        })));
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = Arc::clone(&diag);
        std::thread::spawn(move || {
            worker.report("OUTER", "slot/1.sav", "write", "E", None, "", "");
            let _ = tx.send(());
        });
        rx.recv_timeout(std::time::Duration::from_secs(3)).expect("observer reentry must not deadlock");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(diag.snapshot().len(), 2);
        // 回调线程外替换/卸载也已完成，无残留写锁。
        diag.set_on_failure(None);
        diag.report("AFTER_UNINSTALL", "slot/3.sav", "write", "E", None, "", "");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn claim_cooldown_blocks_then_allows_and_rollback_allows() {
        let clock = Arc::new(AtomicU64::new(1000));
        let diag = SaveDiagnostics::new().with_clock({
            let c = Arc::clone(&clock);
            move || c.load(Ordering::SeqCst)
        });

        assert!(diag.claim_failure_alert("SAVEDATA")); // 1000 放行
        clock.store(2000, Ordering::SeqCst);
        assert!(!diag.claim_failure_alert("SAVEDATA"), "冷却窗口内拒绝");
        clock.store(1000 + ALERT_COOLDOWN_MS + 1, Ordering::SeqCst);
        assert!(diag.claim_failure_alert("SAVEDATA"), "冷却已过放行");
        // 时钟回拨（now < last）按冷却已过处理。
        clock.store(50_000, Ordering::SeqCst);
        assert!(diag.claim_failure_alert("SAVEDATA"), "回拨不冻死");
        // clear 清空冷却表。
        diag.clear();
        assert!(diag.claim_failure_alert("SAVEDATA"));
    }
}
