//! Kotlin→Rust 移植：`mod/ModTimingLedger.kt:51`（逐 mod 耗时账本，§18.5 诊断面扩展）。
//!
//! 耗时是统计不是事件，故独立于 `RuntimeDiagnostics` 事件流。键 = `(packageId, scope)`，
//! 只记聚合量（count/total/max/last），不保留逐次样本。时间源与日志 sink 注入，测试给假时钟。
//! 写入只在 VM 线程，故不加锁（与 HookPipeline/ModContextImpl 同口径，ADR-003 单线程）。
//!
//! 锚：`ModTimingLedger.kt:51`（类）、`:90`（record）、`:115`（measureValue）、
//! `:152`（overBudgetPackages）、`:193`（常量）。

use std::collections::{HashMap, HashSet};
use std::time::SystemTime;

/// 一个 `(packageId, scope)` 的聚合读数快照（`ModTimingLedger.kt:180` 的 TimingSample 形状）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModTimingSample {
    pub scope: String,
    pub count: i64,
    pub total_nanos: i64,
    pub max_nanos: i64,
    pub average_nanos: i64,
    pub last_nanos: i64,
}

#[derive(Debug, Clone)]
struct Sample {
    package_id: String,
    scope: String,
    count: i64,
    total_nanos: i64,
    max_nanos: i64,
    last_nanos: i64,
}

/// 逐 mod 耗时账本（`ModTimingLedger.kt:51`）。
pub struct ModTimingLedger {
    clock: Box<dyn Fn() -> i64>,
    log_sink: Box<dyn Fn(&str)>,
    /// 键 = `lower(packageId) + U+001F + scope`。
    samples: HashMap<String, Sample>,
    /// 每包已记的不同 scope 数（lower packageId）。
    scope_counts: HashMap<String, i32>,
    /// 已打过 scope 数到顶 WARN 的包（lower packageId；每包只警告一次）。
    warned_packages: HashSet<String>,
}

impl ModTimingLedger {
    /// 注入时钟与日志 sink（`ModTimingLedger.kt:51` 构造参数）。
    pub fn new(clock: impl Fn() -> i64 + 'static, log_sink: impl Fn(&str) + 'static) -> Self {
        Self {
            clock: Box::new(clock),
            log_sink: Box::new(log_sink),
            samples: HashMap::new(),
            scope_counts: HashMap::new(),
            warned_packages: HashSet::new(),
        }
    }

    /// 缺省墙钟（SystemTime 自 UNIX 纪元纳秒；差值口径，时钟回拨在测量路径夹到 0）。
    pub fn with_system_clock() -> Self {
        Self::new(default_nanos, |_| {})
    }

    /// 当前时钟读数（供「先取起点、再手工落账」的调用点用；`ModTimingLedger.kt:77`）。
    pub fn start_nanos(&self) -> i64 {
        (self.clock)()
    }

    /// 记一笔耗时到 `(packageId, scope)`（`ModTimingLedger.kt:90`）。
    ///
    /// 非法输入（空白 scope / 超长 scope / 负 nanos）panic，与 Kotlin `require` 同口径，
    /// 且抛在动账本之前；单包 scope 数到顶后新 scope 只 WARN 一次并忽略（不抛）。
    pub fn record(&mut self, package_id: &str, scope: &str, nanos: i64) {
        assert!(!scope.trim().is_empty(), "耗时 scope 不能为空或空白：[{scope}]（{package_id}）");
        assert!(
            scope.encode_utf16().count() <= Self::MAX_SCOPE_LENGTH,
            "耗时 scope 过长：length={} > {}（{package_id}；拒绝而不是截断）",
            scope.encode_utf16().count(),
            Self::MAX_SCOPE_LENGTH
        );
        assert!(nanos >= 0, "耗时不能为负：nanos={nanos}（{package_id} scope=[{scope}]）");

        let package_key = package_id.to_lowercase();
        let key = format!("{package_key}{}{scope}", Self::KEY_SEPARATOR);
        if !self.samples.contains_key(&key) {
            let distinct = self.scope_counts.get(&package_key).copied().unwrap_or(0);
            if distinct >= Self::MAX_DISTINCT_SCOPES {
                self.warn_scope_limit(package_id, scope);
                return;
            }
            self.scope_counts.insert(package_key.clone(), distinct + 1);
        }
        let sample = self.samples.entry(key).or_insert_with(|| Sample {
            package_id: package_id.to_string(),
            scope: scope.to_string(),
            count: 0,
            total_nanos: 0,
            max_nanos: 0,
            last_nanos: 0,
        });
        sample.count += 1;
        sample.total_nanos += nanos;
        if nanos > sample.max_nanos {
            sample.max_nanos = nanos;
        }
        sample.last_nanos = nanos;
    }

    /// 包一段代码并记账（`ModTimingLedger.kt:115`）；时钟回拨差值按 0 记。
    pub fn measure_value<T>(&mut self, package_id: &str, scope: &str, block: impl FnOnce() -> T) -> T {
        let started = (self.clock)();
        let result = block();
        let elapsed = ((self.clock)() - started).max(0);
        self.record(package_id, scope, elapsed);
        result
    }

    /// 全量快照（按总耗时降序；`ModTimingLedger.kt:125`）。
    pub fn snapshot(&self) -> Vec<ModTimingSample> {
        self.sorted_samples(|_| true)
    }

    /// 某 mod 自己的快照（packageId 精确匹配；`ModTimingLedger.kt:128`）。
    pub fn for_package(&self, package_id: &str) -> Vec<ModTimingSample> {
        self.sorted_samples(|s| s.package_id == package_id)
    }

    /// 累计耗时严格超过 `budget_nanos` 的包名集合（`ModTimingLedger.kt:152`）。
    /// `None` 或 `<=0` 恒返回空集；返回原样 packageId，顺序不保证。
    pub fn over_budget_packages(&self, budget_nanos: Option<i64>) -> HashSet<String> {
        let Some(budget) = budget_nanos else {
            return HashSet::new();
        };
        if budget <= 0 {
            return HashSet::new();
        }
        let mut totals: HashMap<String, i64> = HashMap::new();
        for s in self.samples.values() {
            *totals.entry(s.package_id.clone()).or_insert(0) += s.total_nanos;
        }
        totals
            .into_iter()
            .filter(|(_, total)| *total > budget)
            .map(|(pkg, _)| pkg)
            .collect()
    }

    /// 清空全部读数并复位 scope 上限计数（`ModTimingLedger.kt:161`）。
    pub fn reset(&mut self) {
        self.samples.clear();
        self.scope_counts.clear();
        self.warned_packages.clear();
    }

    /// 只清某个 mod 的读数并复位其上限计数（`ModTimingLedger.kt:168`）。
    pub fn reset_package(&mut self, package_id: &str) {
        let package_key = package_id.to_lowercase();
        let prefix = format!("{package_key}{}", Self::KEY_SEPARATOR);
        self.samples.retain(|k, _| !k.starts_with(&prefix));
        self.scope_counts.remove(&package_key);
        self.warned_packages.remove(&package_key);
    }

    fn sorted_samples(&self, filter: impl Fn(&Sample) -> bool) -> Vec<ModTimingSample> {
        let mut rows: Vec<&Sample> = self.samples.values().filter(|s| filter(s)).collect();
        rows.sort_by(|a, b| {
            b.total_nanos
                .cmp(&a.total_nanos)
                .then_with(|| a.scope.cmp(&b.scope))
        });
        rows.into_iter()
            .map(|s| ModTimingSample {
                scope: s.scope.clone(),
                count: s.count,
                total_nanos: s.total_nanos,
                max_nanos: s.max_nanos,
                average_nanos: if s.count == 0 { 0 } else { s.total_nanos / s.count },
                last_nanos: s.last_nanos,
            })
            .collect()
    }

    fn warn_scope_limit(&mut self, package_id: &str, scope: &str) {
        let package_key = package_id.to_lowercase();
        if !self.warned_packages.insert(package_key) {
            return;
        }
        (self.log_sink)(&format!(
            "[{package_id}][WARN] mod.timing 本包已记满 {} 个 scope，忽略新 scope=[{scope}]（既有 scope 继续累加；要腾位置请先 context.timing.reset()）",
            Self::MAX_DISTINCT_SCOPES
        ));
    }

    /// 单个 scope 最大字符数（`ModTimingLedger.kt:193`）。
    pub const MAX_SCOPE_LENGTH: usize = 128;
    /// 单包最多不同 scope 数（`ModTimingLedger.kt:196`）。
    pub const MAX_DISTINCT_SCOPES: i32 = 256;
    /// 键分隔符（U+001F，包名与 scope 都不会含；`ModTimingLedger.kt:199`）。
    const KEY_SEPARATOR: char = '\u{001F}';
}

fn default_nanos() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aggregates_and_sorts_snapshot() {
        let mut ledger = ModTimingLedger::new(|| 0, |_| {});
        ledger.record("pkgA", "tick", 10);
        ledger.record("pkgA", "tick", 30);
        ledger.record("pkgA", "load", 100);
        let snap = ledger.snapshot();
        assert_eq!(snap.len(), 2);
        assert_eq!(snap[0].scope, "load");
        assert_eq!(snap[0].total_nanos, 100);
        assert_eq!(snap[1].scope, "tick");
        assert_eq!(snap[1].count, 2);
        assert_eq!(snap[1].total_nanos, 40);
        assert_eq!(snap[1].max_nanos, 30);
        assert_eq!(snap[1].average_nanos, 20);
        assert_eq!(snap[1].last_nanos, 30);

        let only_a = ledger.for_package("pkgA");
        assert_eq!(only_a.len(), 2);
        assert!(ledger.for_package("pkgB").is_empty());
    }

    #[test]
    fn scope_limit_warns_once_then_ignores() {
        let warns = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let warns_sink = warns.clone();
        let mut ledger = ModTimingLedger::new(|| 0, move |m| {
            warns_sink.lock().unwrap().push(m.to_string());
        });
        for i in 0..ModTimingLedger::MAX_DISTINCT_SCOPES {
            ledger.record("p", &format!("s{i}"), 1);
        }
        ledger.record("p", "overflow", 1);
        let captured = warns.lock().unwrap();
        assert_eq!(captured.len(), 1);
        assert!(captured[0].contains("已记满 256"));
        drop(captured);
        assert_eq!(ledger.for_package("p").len(), ModTimingLedger::MAX_DISTINCT_SCOPES as usize);
        ledger.reset();
        assert!(ledger.snapshot().is_empty());
    }

    #[test]
    fn over_budget_strict_and_reset_package() {
        let mut ledger = ModTimingLedger::new(|| 0, |_| {});
        ledger.record("a", "s", 100);
        ledger.record("b", "s", 50);
        assert!(ledger.over_budget_packages(Some(100)).is_empty()); // 恰好等于不算超
        let over = ledger.over_budget_packages(Some(99));
        assert_eq!(over, HashSet::from(["a".to_string()]));
        assert!(ledger.over_budget_packages(None).is_empty());
        assert!(ledger.over_budget_packages(Some(0)).is_empty());

        ledger.reset_package("a");
        assert!(ledger.for_package("a").is_empty());
        assert_eq!(ledger.for_package("b").len(), 1);
    }
}
