//! 运行期诊断总线（移植 `diag/RuntimeDiagnostics.kt`）。
//!
//! 有界环形缓冲 + 订阅推送 + JSON lines 导出 + 失败归因摘要；无 UI、无墙钟、无静态可变全局
//! （Kotlin `:106-117`）。状态全部挂实例，`enabled` 用原子量做关闭态零构造快旁路（Kotlin `:130-134`）。
//! 回调在实例锁外按注册序同步派发，单 listener panic 被隔离（Kotlin `:143-147`、`:294-301`）。

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// 诊断域（Kotlin `DiagnosticDomain`，`:15`；顺序即对外可观测面，EVENT 末尾追加）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiagnosticDomain {
    Phase,
    Job,
    Hook,
    Interaction,
    Decision,
    Action,
    Save,
    Event,
}

impl DiagnosticDomain {
    pub fn as_str(self) -> &'static str {
        match self {
            DiagnosticDomain::Phase => "PHASE",
            DiagnosticDomain::Job => "JOB",
            DiagnosticDomain::Hook => "HOOK",
            DiagnosticDomain::Interaction => "INTERACTION",
            DiagnosticDomain::Decision => "DECISION",
            DiagnosticDomain::Action => "ACTION",
            DiagnosticDomain::Save => "SAVE",
            DiagnosticDomain::Event => "EVENT",
        }
    }
}

/// 诊断结果四态（Kotlin `DiagnosticOutcome`，`:23`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiagnosticOutcome {
    Ok,
    Skipped,
    Failed,
    Rejected,
}

impl DiagnosticOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            DiagnosticOutcome::Ok => "OK",
            DiagnosticOutcome::Skipped => "SKIPPED",
            DiagnosticOutcome::Failed => "FAILED",
            DiagnosticOutcome::Rejected => "REJECTED",
        }
    }
}

/// 一条诊断记录（Kotlin `DiagnosticRecord`，`:47-57`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticRecord {
    pub seq: i64,
    pub day: Option<i64>,
    pub phase: Option<String>,
    pub domain: DiagnosticDomain,
    pub package_id: Option<String>,
    pub key: String,
    pub outcome: DiagnosticOutcome,
    pub reason_code: String,
    pub detail: Option<String>,
}

/// 失败归因摘要条目（Kotlin `DiagnosticSummary`，`:66-71`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticSummary {
    pub domain: DiagnosticDomain,
    pub package_id: Option<String>,
    pub outcome: DiagnosticOutcome,
    pub count: i32,
}

/// 失败归因摘要聚合纯函数（Kotlin `diagnosticSummariesOf`，`:88-99`）。
/// 只收 FAILED/REJECTED；分组键 (domain, packageId, outcome)；count 降序、同数按 key 字典序。
pub fn diagnostic_summaries_of(records: impl IntoIterator<Item = DiagnosticRecord>) -> Vec<DiagnosticSummary> {
    let mut counts: HashMap<(DiagnosticDomain, Option<String>, DiagnosticOutcome), i32> = HashMap::new();
    for r in records {
        if r.outcome != DiagnosticOutcome::Failed && r.outcome != DiagnosticOutcome::Rejected {
            continue;
        }
        let key = (r.domain, r.package_id.clone(), r.outcome);
        *counts.entry(key).or_insert(0) += 1;
    }
    let mut summaries: Vec<DiagnosticSummary> = counts
        .into_iter()
        .map(|((domain, package_id, outcome), count)| DiagnosticSummary { domain, package_id, outcome, count })
        .collect();
    // 结构化 tie-break：None（引擎）与 Some("<engine>") 天然分层，不用字符串拼接，
    // 也不依赖 HashMap 迭代序；count 降序 → domain → package_id → outcome。
    summaries.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| (a.domain as u8).cmp(&(b.domain as u8)))
            .then_with(|| a.package_id.as_deref().cmp(&b.package_id.as_deref()))
            .then_with(|| (a.outcome as u8).cmp(&(b.outcome as u8)))
    });
    summaries
}

struct Subscriber {
    id: u64,
    listener: Arc<dyn Fn(&DiagnosticRecord) + Send + Sync>,
}

struct Inner {
    /// 开关的权威副本（与 `enabled` 原子缓存同一把锁下更新）。
    enabled: bool,
    capacity: usize,
    ring: Vec<Option<DiagnosticRecord>>,
    head: usize,
    count: usize,
    seq: i64,
    subscribers: Vec<Subscriber>,
    next_sub_id: u64,
}

/// 订阅撤销句柄（Kotlin `Registration`，`:337-345`；撤销幂等）。
pub struct Subscription {
    id: u64,
    inner: std::sync::Weak<Mutex<Inner>>,
}

impl Subscription {
    pub fn unregister(&self) {
        if let Some(inner) = self.inner.upgrade() {
            let mut g = lock_inner(&inner);
            g.subscribers.retain(|s| s.id != self.id);
        }
    }
}

/// 诊断总线是尽力而为的旁路：锁中毒后继续使用内部数据（各入口策略一致，不 panic）。
fn lock_inner(inner: &Mutex<Inner>) -> std::sync::MutexGuard<'_, Inner> {
    inner.lock().unwrap_or_else(|e| e.into_inner())
}

/// 运行期诊断总线（Kotlin `class RuntimeDiagnostics`，`:182`）。
pub struct RuntimeDiagnostics {
    enabled: AtomicBool,
    inner: Arc<Mutex<Inner>>,
}

impl RuntimeDiagnostics {
    /// 构造；capacity >= 1（Kotlin `:187-189`）。
    pub fn new(capacity: usize, start_enabled: bool) -> Result<Self, String> {
        if capacity < 1 {
            return Err(format!("RuntimeDiagnostics 容量必须 >= 1（收到 {capacity}）"));
        }
        Ok(Self {
            enabled: AtomicBool::new(start_enabled),
            inner: Arc::new(Mutex::new(Inner {
                enabled: start_enabled,
                capacity,
                ring: (0..capacity).map(|_| None).collect(),
                head: 0,
                count: 0,
                seq: 0,
                subscribers: Vec::new(),
                next_sub_id: 1,
            })),
        })
    }

    /// 关闭态实例（capacity=1, start_enabled=false，Kotlin `:477`）。
    pub fn disabled() -> Self {
        Self::new(1, false).expect("capacity=1 合法")
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// 开关诊断（会话级）；false 清环/seq 归零，true 从空环 seq=1 重启；同态 no-op（Kotlin `:231-240`）。
    pub fn set_enabled(&self, enabled: bool) {
        let mut g = lock_inner(&self.inner);
        if g.enabled == enabled {
            return;
        }
        g.enabled = enabled;
        self.enabled.store(enabled, Ordering::Relaxed);
        g.ring.iter_mut().for_each(|slot| *slot = None);
        g.head = 0;
        g.count = 0;
        g.seq = 0;
    }

    /// 记一条诊断（Kotlin `record`，`:260-302`）。detail 仅开启态求值一次，panic 吞成占位串。
    pub fn record<F>(
        &self,
        day: Option<i64>,
        phase: Option<&str>,
        domain: DiagnosticDomain,
        package_id: Option<&str>,
        key: &str,
        outcome: DiagnosticOutcome,
        reason_code: &str,
        detail: Option<F>,
    ) where
        F: FnOnce() -> String,
    {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        // detail 闭包在锁外求值（可能分配/回调用户代码），避免持锁执行外部代码。
        let detail_text = detail.map(evaluate_detail);
        let dispatch = {
            let mut g = lock_inner(&self.inner);
            if !g.enabled {
                return;
            }
            g.seq += 1;
            let record = DiagnosticRecord {
                seq: g.seq,
                day,
                phase: phase.map(str::to_string),
                domain,
                package_id: package_id.map(str::to_string),
                key: key.to_string(),
                outcome,
                reason_code: reason_code.to_string(),
                detail: detail_text,
            };
            let listeners: Vec<Arc<dyn Fn(&DiagnosticRecord) + Send + Sync>> =
                g.subscribers.iter().map(|s| s.listener.clone()).collect();
            let head = g.head;
            let dispatch = if listeners.is_empty() {
                // 无订阅者：记录直接移入环，零克隆。
                g.ring[head] = Some(record);
                None
            } else {
                // 有订阅者：克隆入环、原值锁外派发（监听器不持锁且无需为改造再克隆）。
                g.ring[head] = Some(record.clone());
                Some(record)
            };
            g.head = wrap(head + 1, g.capacity);
            if g.count < g.capacity {
                g.count += 1;
            }
            (dispatch, listeners)
        };
        // 锁外派发；单 listener panic 隔离，并在 stderr 留痕而非完全吞掉。
        if let Some(record) = &dispatch.0 {
            for listener in dispatch.1 {
                if catch_unwind(AssertUnwindSafe(|| listener(record))).is_err() {
                    eprintln!(
                        "runtime diagnostics listener panicked (seq={}); remaining listeners continue",
                        record.seq
                    );
                }
            }
        }
    }

    /// 当前环不可变副本，最旧 → 最新（Kotlin `snapshot`，`:309`）。
    pub fn snapshot(&self) -> Vec<DiagnosticRecord> {
        let g = lock_inner(&self.inner);
        snapshot_locked(&g)
    }

    /// 最近 n 条（最旧 → 最新；n<=0 空，Kotlin `latest`，`:316-330`）。
    pub fn latest(&self, n: usize) -> Vec<DiagnosticRecord> {
        if n == 0 {
            return Vec::new();
        }
        let g = lock_inner(&self.inner);
        if g.count == 0 {
            return Vec::new();
        }
        let take = n.min(g.count);
        let first = g.head as isize - take as isize;
        let mut out = Vec::with_capacity(take);
        for i in 0..take {
            let idx = physical(first + i as isize, g.capacity);
            if let Some(r) = &g.ring[idx] {
                out.push(r.clone());
            }
        }
        out
    }

    /// 订阅推送；返回撤销句柄（Kotlin `subscribe`，`:337-345`）。
    pub fn subscribe<F>(&self, listener: F) -> Subscription
    where
        F: Fn(&DiagnosticRecord) + Send + Sync + 'static,
    {
        let id = {
            let mut g = lock_inner(&self.inner);
            let id = g.next_sub_id;
            g.next_sub_id += 1;
            g.subscribers.push(Subscriber { id, listener: Arc::new(listener) });
            id
        };
        Subscription { id, inner: Arc::downgrade(&self.inner) }
    }

    /// JSON lines 导出（九键固定序、转义规则，Kotlin `exportJsonLines`，`:353-362`）。
    pub fn export_json_lines(&self) -> String {
        let rows = self.snapshot();
        if rows.is_empty() {
            return String::new();
        }
        let mut sb = String::with_capacity(rows.len() * 160);
        for row in &rows {
            // 统一走成熟 JSON 库；DiagnosticRecord 的 Serialize 固定九键顺序与值映射。
            match serde_json::to_string(row) {
                Ok(line) => {
                    sb.push_str(&line);
                    sb.push('\n');
                }
                Err(e) => eprintln!("runtime diagnostics JSON encode failed (seq={}): {e}", row.seq),
            }
        }
        sb
    }

    /// 失败归因摘要（Kotlin `failureSummary`，`:371-372`）。
    pub fn failure_summary(&self) -> Vec<DiagnosticSummary> {
        diagnostic_summaries_of(self.snapshot())
    }
}

fn snapshot_locked(g: &Inner) -> Vec<DiagnosticRecord> {
    if g.count == 0 {
        return Vec::new();
    }
    let first = g.head as isize - g.count as isize;
    let mut out = Vec::with_capacity(g.count);
    for i in 0..g.count {
        let idx = physical(first + i as isize, g.capacity);
        if let Some(r) = &g.ring[idx] {
            out.push(r.clone());
        }
    }
    out
}

fn physical(i: isize, capacity: usize) -> usize {
    let m = i % capacity as isize;
    if m < 0 {
        (m + capacity as isize) as usize
    } else {
        m as usize
    }
}

fn wrap(i: usize, capacity: usize) -> usize {
    if i == capacity { 0 } else { i }
}

fn evaluate_detail<F: FnOnce() -> String>(detail: F) -> String {
    match catch_unwind(AssertUnwindSafe(detail)) {
        Ok(s) => s,
        Err(_) => "<detail failed: panic>".to_string(),
    }
}

impl serde::Serialize for DiagnosticRecord {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeStruct;
        // 九键固定序与旧手写编码/Kotlin audit 面一致；字段名 package 对应 Rust package_id。
        let mut st = serializer.serialize_struct("DiagnosticRecord", 9)?;
        st.serialize_field("seq", &self.seq)?;
        st.serialize_field("day", &self.day)?;
        st.serialize_field("phase", &self.phase)?;
        st.serialize_field("domain", self.domain.as_str())?;
        st.serialize_field("package", &self.package_id)?;
        st.serialize_field("key", &self.key)?;
        st.serialize_field("outcome", self.outcome.as_str())?;
        st.serialize_field("reason", &self.reason_code)?;
        st.serialize_field("detail", &self.detail)?;
        st.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_evicts_but_seq_monotonic_and_ordered() {
        let bus = RuntimeDiagnostics::new(2, true).unwrap();
        for _ in 1..=5 {
            bus.record(Some(1), Some("p"), DiagnosticDomain::Job, None, "k", DiagnosticOutcome::Ok, "r", None::<fn() -> String>);
        }
        let snap = bus.snapshot();
        assert_eq!(snap.len(), 2);
        assert_eq!(snap[0].seq, 4);
        assert_eq!(snap[1].seq, 5);
        assert_eq!(bus.latest(1)[0].seq, 5);
    }

    #[test]
    fn disabled_zero_cost_and_reset_on_enable() {
        let bus = RuntimeDiagnostics::disabled();
        assert!(!bus.is_enabled());
        bus.record(None, None, DiagnosticDomain::Save, None, "k", DiagnosticOutcome::Ok, "r", None::<fn() -> String>);
        assert!(bus.snapshot().is_empty());
        bus.set_enabled(true);
        bus.record(None, None, DiagnosticDomain::Save, None, "k", DiagnosticOutcome::Ok, "r", None::<fn() -> String>);
        assert_eq!(bus.snapshot()[0].seq, 1);
    }

    #[test]
    fn summaries_filter_sort_and_jsonl_shape() {
        let bus = RuntimeDiagnostics::new(64, true).unwrap();
        bus.record(None, None, DiagnosticDomain::Job, Some("mod.a"), "k", DiagnosticOutcome::Failed, "r", None::<fn() -> String>);
        bus.record(None, None, DiagnosticDomain::Job, Some("mod.a"), "k", DiagnosticOutcome::Failed, "r", None::<fn() -> String>);
        bus.record(None, None, DiagnosticDomain::Action, None, "k", DiagnosticOutcome::Rejected, "r", None::<fn() -> String>);
        bus.record(None, None, DiagnosticDomain::Action, None, "k", DiagnosticOutcome::Ok, "r", None::<fn() -> String>);
        let sum = bus.failure_summary();
        assert_eq!(sum.len(), 2);
        assert_eq!(sum[0].count, 2);
        assert_eq!(sum[0].package_id.as_deref(), Some("mod.a"));
        let json = bus.export_json_lines();
        assert!(json.starts_with("{\"seq\":1,\"day\":null,\"phase\":null,\"domain\":\"JOB\""));
        assert!(json.ends_with("}\n"));
    }
}

#[cfg(test)]
mod host_builtins_fix_tests {
    use super::*;

    #[test]
    fn failure_summary_distinguishes_none_from_literal_engine_package() {
        let bus = RuntimeDiagnostics::new(16, true).unwrap();
        // 先插入 Some("<engine>")，再插入 None：结果必须按结构化键把 None 排前。
        bus.record(None, None, DiagnosticDomain::Action, Some("<engine>"), "k", DiagnosticOutcome::Failed, "r", None::<fn() -> String>);
        bus.record(None, None, DiagnosticDomain::Action, None, "k", DiagnosticOutcome::Failed, "r", None::<fn() -> String>);
        let summary = bus.failure_summary();
        assert_eq!(summary.len(), 2);
        assert_eq!(summary[0].package_id, None);
        assert_eq!(summary[1].package_id.as_deref(), Some("<engine>"));
        // 两键均存在但不相等：None 必须排在 Some 前面。
        assert_ne!(summary[0].package_id, summary[1].package_id);
    }

    #[test]
    fn poisoned_lock_is_recovered_consistently_across_all_entry_points() {
        let bus = Arc::new(RuntimeDiagnostics::new(8, true).unwrap());
        bus.record(None, None, DiagnosticDomain::Save, None, "k", DiagnosticOutcome::Ok, "r", None::<fn() -> String>);
        let bus2 = bus.clone();
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _g = bus2.inner.lock().unwrap();
            panic!("poison the diagnostics mutex");
        }));
        // 中毒后 record/snapshot/subscribe/set_enabled 都继续工作，不静默丢、不 panic。
        bus.record(None, None, DiagnosticDomain::Save, None, "k2", DiagnosticOutcome::Failed, "r", None::<fn() -> String>);
        assert_eq!(bus.snapshot().len(), 2);
        let sub = bus.subscribe(|_| {});
        sub.unregister();
        bus.set_enabled(false);
        bus.set_enabled(true);
        assert!(bus.snapshot().is_empty());
    }

    #[test]
    fn detail_is_evaluated_once_on_record_not_in_disabled_state() {
        let bus = RuntimeDiagnostics::disabled();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c = calls.clone();
        bus.record(None, None, DiagnosticDomain::Save, None, "k", DiagnosticOutcome::Ok, "r", Some(move || {
            c.fetch_add(1, Ordering::Relaxed);
            "detail".to_string()
        }));
        assert_eq!(calls.load(Ordering::Relaxed), 0, "disabled fast path must not run detail");
        bus.set_enabled(true);
        let c = calls.clone();
        bus.record(None, None, DiagnosticDomain::Save, None, "k", DiagnosticOutcome::Ok, "r", Some(move || {
            c.fetch_add(1, Ordering::Relaxed);
            "detail".to_string()
        }));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(bus.snapshot()[0].detail.as_deref(), Some("detail"));
    }
}

#[cfg(test)]
mod host_p4_json_serializer_tests {
    use super::*;

    #[test]
    fn export_json_lines_uses_serde_with_fixed_nine_key_order_and_roundtrips_controls() {
        let bus = RuntimeDiagnostics::new(8, true).unwrap();
        bus.record(
            Some(-3),
            Some("phase\"x"),
            DiagnosticDomain::Interaction,
            None,
            "key\\slash",
            DiagnosticOutcome::Skipped,
            "reason\tcontrol",
            Some(|| "line1\nline2\u{0008}\u{001f}".to_string()),
        );
        let json = bus.export_json_lines();
        assert_eq!(json.lines().count(), 1);
        assert!(json.starts_with("{\"seq\":1,\"day\":-3,\"phase\":\"phase\\\"x\",\"domain\":\"INTERACTION\",\"package\":null,\"key\":\"key\\\\slash\",\"outcome\":\"SKIPPED\",\"reason\":\"reason\\tcontrol\",\"detail\":"), "{json}");
        let v: serde_json::Value = serde_json::from_str(json.trim()).unwrap();
        assert_eq!(v["seq"], 1);
        assert_eq!(v["day"], -3);
        assert_eq!(v["phase"], "phase\"x");
        assert_eq!(v["domain"], "INTERACTION");
        assert!(v["package"].is_null());
        assert_eq!(v["key"], "key\\slash");
        assert_eq!(v["outcome"], "SKIPPED");
        assert_eq!(v["reason"], "reason\tcontrol");
        assert_eq!(v["detail"], "line1\nline2\u{0008}\u{001f}");
        assert_eq!(v.as_object().unwrap().len(), 9);
    }
}
