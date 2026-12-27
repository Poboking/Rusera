//! Kotlin→Rust 移植：`mod/GameScheduler.kt`（`PhaseRegistry` + `JobScheduler` 运行期调度）。
//!
//! 该 Kotlin 文件合体了两类派发器（`GameScheduler.kt:27` `PhaseRegistry`、`:245` `JobScheduler`）
//! 与 `JobState`/`JobInstance`/`JobSchedulerSnapshot`（`:878-906`）。Rust 侧：
//! - 运行期用 owned `String` DTO + `Box<dyn FnMut>` 处理器（与 `event_dispatch_registry` 同口径）；
//! - 持久化 codec 复用既有 [`crate::job`]（JS4R v2，JStr 表示），本模块提供
//!   [`GameJobScheduler::encode_snapshot`] / [`GameJobScheduler::restore_from_codec`] 桥接；
//! - 耗时预算接 [`ModHandlerBudget`]、耗时账本接 [`ModTimingLedger`]（均为已落 W25-L5 模块）；
//! - `RuntimeDiagnostics` 在本 crate 尚无类型，以 [`SchedulerDiag`] trait 注入（真实记录面，非桩）；
//! - 声明快照（`DeclaredPhase/DeclaredJob/DeclaredJobTemplate/JobCatchUp`）属未移植的 patch 包，
//!   本模块以同字段 DTO 承载，待 `rusera-vm-patch` 声明注册表落地后由装配侧转换接入。
//!
//! 锚点：`GameScheduler.kt:27`（PhaseRegistry）、`:245`（JobScheduler）、`:743`（JobSlot）、
//! `:756`（JobTemplateSlot）、`:886`（JobInstance）、`:902`（JobSchedulerSnapshot）。
//!
//! 已知 Rust 映射差异（TODO(verify)）：Kotlin 处理器内重入派发由 `DispatchDepthGuard` 计数放行；
//! Rust `&mut self` 借用下同一调度器实例的处理器闭包内重入需宿主经独立句柄/`Rc<RefCell>` 接线，
//! 本模块保留深度闸计数与 `DepthExceeded` 错误面，重入借用约束留待宿主装配波次验证。

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::job::{
    decode_job_snapshot, encode_job_snapshot, JobSchedulerSnapshot as CodecSnapshot,
    JobState as CodecJobState, JobInstance as CodecJobInstance,
};
use crate::utf16::JStr;
use crate::tick_driver::GameTime;
use crate::handler_budget::{ModHandlerBudget, REASON_SLOW};
use crate::timing_ledger::ModTimingLedger;

// ===== 错误 / 诊断 =====

/// 调度器装配与派发错误（Kotlin `IllegalArgumentException` / `DispatchDepthExceededException` 的 Rust 形态）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchedulerError {
    PhaseNotDeclared(String),
    DuplicatePhaseBinding(String),
    JobSlotNotDeclared(String),
    JobTemplateNotDeclared(String),
    DuplicateJobBinding(String),
    NegativeDay(i64),
    DepthExceeded { depth: usize, max: usize },
    RestoreInvalid(String),
    ArithmeticOverflow(String),
}

impl std::fmt::Display for SchedulerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SchedulerError::PhaseNotDeclared(p) => write!(f, "相位未声明：{p}"),
            SchedulerError::DuplicatePhaseBinding(p) => write!(f, "相位重复绑定：{p}"),
            SchedulerError::JobSlotNotDeclared(p) => write!(f, "任务槽未声明：{p}"),
            SchedulerError::JobTemplateNotDeclared(p) => write!(f, "任务模板未声明：{p}"),
            SchedulerError::DuplicateJobBinding(p) => write!(f, "任务处理器重复绑定：{p}"),
            SchedulerError::NegativeDay(d) => write!(f, "触发日不能为负：{d}"),
            SchedulerError::DepthExceeded { depth, max } => {
                write!(f, "派发深度越界：depth={depth} max={max}")
            }
            SchedulerError::RestoreInvalid(m) => write!(f, "任务态恢复非法：{m}"),
            SchedulerError::ArithmeticOverflow(m) => write!(f, "调度器算术溢出：{m}"),
        }
    }
}

impl std::error::Error for SchedulerError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagDomain {
    Phase,
    Job,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagOutcome {
    Ok,
    Failed,
    Skipped,
}

/// 一条调度诊断记录（对应 Kotlin `RuntimeDiagnostics.record` 的参数面）。
#[derive(Debug, Clone)]
pub struct DiagRecord {
    pub day: i64,
    pub phase: Option<String>,
    pub domain: DiagDomain,
    pub package_id: Option<String>,
    pub key: String,
    pub outcome: DiagOutcome,
    pub reason_code: String,
    pub detail: Option<String>,
}

/// 诊断 sink 注入面；宿主把它桥接到 `RuntimeDiagnostics`（本 crate 尚无该类型）。
pub trait SchedulerDiag {
    fn record(&self, rec: DiagRecord);
}

// ===== 处理器 / 上下文 / 声明 DTO =====

#[derive(Debug, Clone)]
pub struct PhaseContext {
    pub package_id: String,
    pub phase: String,
    pub time: GameTime,
}

#[derive(Debug, Clone)]
pub struct JobContext {
    pub package_id: String,
    pub job_id: String,
    pub time: GameTime,
    pub template_key: String,
    pub instance_key: String,
    pub payload_ref: Option<i64>,
}

/// 相位处理器（Kotlin `PhaseHandler.onPhase`）；返回 `Err` 计为该处理器失败并隔离。
pub type PhaseHandler = Box<dyn FnMut(&PhaseContext) -> Result<(), String>>;
/// 作业处理器（Kotlin `JobHandler.run`）。
pub type JobHandler = Box<dyn FnMut(&JobContext) -> Result<(), String>>;

/// 相位声明（patch `DeclaredPhase` 的本 crate 最小 DTO）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseDecl {
    pub package_id: String,
    pub name: String,
}

/// 静态任务槽声明（patch `DeclaredJob.declaration` 的本 crate 最小 DTO）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobDecl {
    pub package_id: String,
    pub job_id: String,
    pub phase: String,
    pub first_day: i64,
    pub every_days: Option<i64>,
    pub priority: i32,
}

/// 动态任务补算策略（patch `JobCatchUp`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobCatchUp {
    MissOnce,
    MissSkip,
    Replay,
}

/// 动态任务模板声明（patch `DeclaredJobTemplate` 的本 crate 最小 DTO）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobTemplateDecl {
    pub package_id: String,
    pub template_key: String,
    pub phase: String,
    pub priority: i32,
    pub catch_up: JobCatchUp,
    pub max_catch_up: Option<i64>,
}

fn canonical_key(name: &str) -> String {
    crate::util::canonical_key(name)
}

/// 长度前缀的包命名空间；包名本身可含任意分隔符，不靠转义/保留字符来消歧。
fn package_prefix(package_id: &str) -> String {
    format!("{}:{}:", package_id.len(), package_id)
}

fn key_of(package_id: &str, job_id: &str) -> String {
    format!("{}{}", package_prefix(package_id), job_id)
}

fn scope_of(package_id: &str, template_key: &str) -> String {
    format!("{}{}", package_prefix(package_id), template_key)
}

// ===== PhaseRegistry =====

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct BindingKey {
    phase: String,
    package_id: String,
}

/// 一次相位派发的报告（`GameScheduler.kt:184` `PhaseDispatchReport`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PhaseRunReport {
    pub fired: usize,
    pub failures: Vec<PhaseFailure>,
}

/// 一个相位处理器的失败记录（`GameScheduler.kt:190`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseFailure {
    pub package_id: String,
    pub phase: String,
    pub cause: String,
}

/// 相位订阅句柄（Kotlin `Registration`）；`unregister` 按 token 身份移除。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseRegistration {
    key: BindingKey,
    token: u64,
}

/// 游戏相位派发器（`GameScheduler.kt:27` `PhaseRegistry`）。
pub struct PhaseRegistry {
    phases: Vec<PhaseDecl>,
    builtin_phases: HashSet<String>,
    package_rank: HashMap<String, usize>,
    handlers: HashMap<BindingKey, Vec<(u64, PhaseHandler)>>,
    next_token: u64,
    budget: Option<ModHandlerBudget>,
    timing: Option<ModTimingLedger>,
    diag: Option<Box<dyn SchedulerDiag>>,
    clock: Rc<dyn Fn() -> u64>,
    depth: usize,
    max_depth: usize,
}

impl PhaseRegistry {
    /// 从声明快照构建（`GameScheduler.kt:200` `of`）；`package_order` 缺省取声明首次出现序。
    pub fn of(
        declarations: Vec<PhaseDecl>,
        package_order: Option<Vec<String>>,
        diag: Option<Box<dyn SchedulerDiag>>,
    ) -> Self {
        let order = package_order.unwrap_or_else(|| {
            let mut seen = Vec::new();
            for d in &declarations {
                if !seen.contains(&d.package_id) {
                    seen.push(d.package_id.clone());
                }
            }
            seen
        });
        let package_rank: HashMap<String, usize> = order
            .into_iter()
            .enumerate()
            .map(|(i, p)| (p, i))
            .collect();
        Self {
            phases: declarations,
            builtin_phases: HashSet::new(),
            package_rank,
            handlers: HashMap::new(),
            next_token: 1,
            budget: None,
            timing: None,
            diag,
            clock: Rc::new(crate::util::clock_nanos),
            depth: 0,
            max_depth: DEFAULT_MAX_DEPTH,
        }
    }

    pub fn with_budget(mut self, budget: ModHandlerBudget) -> Self {
        self.budget = Some(budget);
        self
    }

    pub fn with_timing(mut self, timing: ModTimingLedger) -> Self {
        self.timing = Some(timing);
        self
    }

    pub fn with_diag(mut self, diag: Box<dyn SchedulerDiag>) -> Self {
        self.diag = Some(diag);
        self
    }

    pub fn with_clock(mut self, clock: Rc<dyn Fn() -> u64>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_max_depth(mut self, max_depth: usize) -> Self {
        self.max_depth = max_depth.max(1);
        self
    }

    /// 注入引擎固定相位名（对应 patch `BuiltinPhases.ALL`；patch 包未移植前由装配侧喂入）。
    pub fn with_builtin_phases(mut self, phases: HashSet<String>) -> Self {
        self.builtin_phases = phases.into_iter().map(|p| canonical_key(&p)).collect();
        self
    }

    pub fn declared(&self) -> &[PhaseDecl] {
        &self.phases
    }

    /// 某相位是否可用（固定相位或本事务声明相位；`GameScheduler.kt:66`）。
    pub fn is_declared(&self, name: &str) -> bool {
        let key = canonical_key(name);
        if self.builtin_phases.contains(&key) {
            return true;
        }
        self.phases.iter().any(|d| canonical_key(&d.name) == key)
    }

    /// 订阅相位；同一包对同一相位可注册多个处理器（按注册序执行）。
    pub fn subscribe(
        &mut self,
        phase: &str,
        package_id: &str,
        handler: PhaseHandler,
    ) -> Result<PhaseRegistration, SchedulerError> {
        let key = canonical_key(phase);
        if !self.is_declared(&key) {
            return Err(SchedulerError::PhaseNotDeclared(phase.to_string()));
        }
        let binding = BindingKey {
            phase: key,
            package_id: package_id.to_string(),
        };
        let token = self.next_token;
        self.next_token += 1;
        self.handlers
            .entry(binding.clone())
            .or_default()
            .push((token, handler));
        Ok(PhaseRegistration { key: binding, token })
    }

    /// 退订（按 token 身份；旧代句柄晚到不会误删新一代处理器）。
    pub fn unregister(&mut self, registration: &PhaseRegistration) {
        if let Some(list) = self.handlers.get_mut(&registration.key) {
            list.retain(|(t, _)| *t != registration.token);
            if list.is_empty() {
                self.handlers.remove(&registration.key);
            }
        }
    }

    /// 已绑定处理器的相位名（大写归一，空绑定不计；`GameScheduler.kt:95`）。
    pub fn bound_phases(&self) -> HashSet<String> {
        self.handlers
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, _)| k.phase.clone())
            .collect()
    }

    /// 派发一个相位（`GameScheduler.kt:103`）；空 phase 不派发。
    pub fn dispatch(&mut self, time: &GameTime) -> Result<PhaseRunReport, SchedulerError> {
        self.depth += 1;
        if self.depth > self.max_depth {
            self.depth -= 1;
            self.record_depth_exceeded(time, "phase");
            return Err(SchedulerError::DepthExceeded {
                depth: self.depth + 1,
                max: self.max_depth,
            });
        }
        let report = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.dispatch_inner(time)));
        self.depth -= 1;
        match report {
            Ok(report) => Ok(report),
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    fn dispatch_inner(&mut self, time: &GameTime) -> PhaseRunReport {
        let phase_key = canonical_key(&time.phase);
        if phase_key.is_empty() {
            return PhaseRunReport::default();
        }
        let mut keys: Vec<BindingKey> = self
            .handlers
            .keys()
            .filter(|k| k.phase == phase_key)
            .cloned()
            .collect();
        keys.sort_by(|a, b| {
            let ra = self.package_rank.get(&a.package_id).copied().unwrap_or(usize::MAX);
            let rb = self.package_rank.get(&b.package_id).copied().unwrap_or(usize::MAX);
            (ra, &a.package_id).cmp(&(rb, &b.package_id))
        });

        let mut report = PhaseRunReport::default();
        for key in &keys {
            let tokens: Vec<u64> = self
                .handlers
                .get(key)
                .map(|v| v.iter().map(|(t, _)| *t).collect())
                .unwrap_or_default();
            for token in tokens {
                self.invoke_phase_handler(key, token, time, &mut report);
            }
        }
        self.record_phase_dispatch(time, &phase_key, report.fired, report.failures.len());
        report
    }

    fn invoke_phase_handler(
        &mut self,
        key: &BindingKey,
        token: u64,
        time: &GameTime,
        report: &mut PhaseRunReport,
    ) {
        let package_id = key.package_id.clone();
        let phase = key.phase.clone();
        let ctx = PhaseContext {
            package_id: package_id.clone(),
            phase: phase.clone(),
            time: time.clone(),
        };
        let t0 = (self.clock)();
        let outcome = self
            .handlers
            .get_mut(key)
            .and_then(|list| list.iter_mut().find(|(t, _)| *t == token))
            .map(|(_, h)| h(&ctx))
            .unwrap_or(Ok(()));
        let elapsed = (self.clock)().saturating_sub(t0);
        report.fired += 1;

        let mut diag = self.diag.as_mut();
        if let Some(budget) = self.budget.as_mut() {
            budget.observe(&package_id, &phase, elapsed, |p, op, e, th| {
                if let Some(d) = diag.as_deref_mut() {
                    d.record(DiagRecord {
                        day: time.day,
                        phase: Some(phase.clone()),
                        domain: DiagDomain::Phase,
                        package_id: Some(p.to_string()),
                        key: op.to_string(),
                        outcome: DiagOutcome::Ok,
                        reason_code: REASON_SLOW.to_string(),
                        detail: Some(format!("elapsed={e};threshold={th}")),
                    });
                }
            });
        }
        if let Some(timing) = self.timing.as_mut() {
            timing.record(&package_id, &format!("phase.{phase}"), elapsed as i64);
        }

        match outcome {
            Ok(()) => {}
            Err(cause) => {
                report.failures.push(PhaseFailure {
                    package_id: package_id.clone(),
                    phase: phase.clone(),
                    cause: cause.clone(),
                });
                self.record_phase_failure(time, &phase, &package_id, &cause);
            }
        }
    }

    fn record_phase_failure(&self, time: &GameTime, phase: &str, package_id: &str, cause: &str) {
        if let Some(diag) = self.diag.as_ref() {
            diag.record(DiagRecord {
                day: time.day,
                phase: if time.phase.trim().is_empty() { None } else { Some(time.phase.clone()) },
                domain: DiagDomain::Phase,
                package_id: Some(package_id.to_string()),
                key: phase.to_string(),
                outcome: DiagOutcome::Failed,
                reason_code: "HANDLER_THREW".to_string(),
                detail: Some(cause.to_string()),
            });
        }
    }

    fn record_phase_dispatch(&self, time: &GameTime, phase: &str, fired: usize, failure_count: usize) {
        if let Some(diag) = self.diag.as_ref() {
            let (outcome, reason) = if fired > 0 {
                (DiagOutcome::Ok, "OK")
            } else {
                (DiagOutcome::Skipped, "NO_HANDLERS")
            };
            diag.record(DiagRecord {
                day: time.day,
                phase: if time.phase.trim().is_empty() { None } else { Some(time.phase.clone()) },
                domain: DiagDomain::Phase,
                package_id: None,
                key: phase.to_string(),
                outcome,
                reason_code: reason.to_string(),
                detail: Some(format!("fired={fired};failures={failure_count}")),
            });
        }
    }

    fn record_depth_exceeded(&self, time: &GameTime, domain: &str) {
        if let Some(diag) = self.diag.as_ref() {
            diag.record(DiagRecord {
                day: time.day,
                phase: if time.phase.trim().is_empty() { None } else { Some(time.phase.clone()) },
                domain: if domain == "job" { DiagDomain::Job } else { DiagDomain::Phase },
                package_id: None,
                key: "run".to_string(),
                outcome: DiagOutcome::Failed,
                reason_code: REASON_DEPTH_EXCEEDED.to_string(),
                detail: Some(format!("depth={};maxDepth={}", self.depth + 1, self.max_depth)),
            });
        }
    }
}

// ===== JobScheduler =====

/// 一条静态任务槽（`GameScheduler.kt:743`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobSlot {
    pub package_id: String,
    pub job_id: String,
    pub phase: String,
    pub first_day: i64,
    pub every_days: Option<i64>,
    pub priority: i32,
    pub order: usize,
}

impl JobSlot {
    pub fn key(&self) -> String {
        key_of(&self.package_id, &self.job_id)
    }
}

/// 一条动态任务模板（`GameScheduler.kt:756`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobTemplateSlot {
    pub package_id: String,
    pub template_key: String,
    pub phase: String,
    pub priority: i32,
    pub catch_up: JobCatchUp,
    pub max_catch_up: Option<i64>,
    pub order: usize,
}

impl JobTemplateSlot {
    pub fn scope_key(&self) -> String {
        scope_of(&self.package_id, &self.template_key)
    }
}

/// 动态任务实例（`GameScheduler.kt:886`；运行期 String 模型，持久化见 [`crate::job`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeJobInstance {
    pub package_id: String,
    pub template_key: String,
    pub seq: i64,
    pub at_day: i64,
    pub payload_ref: Option<i64>,
    pub state: CodecJobState,
}

impl RuntimeJobInstance {
    pub fn instance_key(&self) -> String {
        format!(
            "{}{}:{}#{}",
            package_prefix(&self.package_id),
            self.template_key.len(),
            self.template_key,
            self.seq
        )
    }
}

/// `REPLAY` 补算截断记录（`GameScheduler.kt:733`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatchUpTruncation {
    pub instance_key: String,
    pub requested: i64,
    pub applied: i64,
}

impl CatchUpTruncation {
    pub fn reason_code(&self) -> &'static str {
        CATCHUP_TRUNCATED
    }
}

/// 一个任务处理器失败记录（`GameScheduler.kt:725`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRunFailure {
    pub package_id: String,
    pub job_id: String,
    pub cause: String,
    pub instance_key: Option<String>,
}

/// 一次调度运行报告（`GameScheduler.kt:713`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobRunSummary {
    pub fired: Vec<JobSlot>,
    pub failures: Vec<JobRunFailure>,
    pub fired_instances: Vec<RuntimeJobInstance>,
    pub skipped: Vec<String>,
    pub truncations: Vec<CatchUpTruncation>,
}

/// 任务态运行期快照（`GameScheduler.kt:902`；codec 桥见 [`GameJobScheduler::encode_snapshot`]）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SchedulerSnapshot {
    pub next_fire_days: HashMap<String, i64>,
    pub instances: Vec<RuntimeJobInstance>,
    pub next_seq_by_template: HashMap<String, i64>,
}

/// 作业处理器绑定句柄。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRegistration {
    key: String,
    token: u64,
}

/// 定时/周期任务调度器（`GameScheduler.kt:245` `JobScheduler`）。
pub struct GameJobScheduler {
    slots: Vec<JobSlot>,
    next_fire: HashMap<String, i64>,
    templates: Vec<JobTemplateSlot>,
    instance_by_id: HashMap<String, RuntimeJobInstance>,
    next_seq: HashMap<String, i64>,
    handlers: HashMap<String, (u64, JobHandler)>,
    template_handlers: HashMap<String, (u64, JobHandler)>,
    template_by_scope: HashMap<String, JobTemplateSlot>,
    template_order: HashMap<String, usize>,
    next_token: u64,
    budget: Option<ModHandlerBudget>,
    timing: Option<ModTimingLedger>,
    diag: Option<Box<dyn SchedulerDiag>>,
    clock: Rc<dyn Fn() -> u64>,
    depth: usize,
    max_depth: usize,
}

const DONE: i64 = i64::MAX;
const CATCHUP_TRUNCATED: &str = "CATCHUP_TRUNCATED";
const REASON_DEPTH_EXCEEDED: &str = "DEPTH_EXCEEDED";
const DEFAULT_MAX_DEPTH: usize = 32; // TODO(verify): 对齐 DispatchDepthGuard.DEFAULT_MAX_DEPTH 实测值

impl GameJobScheduler {
    /// 从声明快照构建（`GameScheduler.kt:781` `of`）；fail-closed 校验重复声明与快照恢复。
    pub fn of(
        declarations: Vec<JobDecl>,
        snapshot: Option<&SchedulerSnapshot>,
        templates: Vec<JobTemplateDecl>,
        diag: Option<Box<dyn SchedulerDiag>>,
    ) -> Result<Self, SchedulerError> {
        let mut slots: Vec<JobSlot> = declarations
            .into_iter()
            .enumerate()
            .map(|(index, d)| JobSlot {
                package_id: d.package_id,
                job_id: d.job_id,
                phase: canonical_key(&d.phase),
                first_day: d.first_day,
                every_days: d.every_days,
                priority: d.priority,
                order: index,
            })
            .collect();
        slots.sort_by(|a, b| (a.priority, a.order).cmp(&(b.priority, b.order)));

        let mut static_keys = HashSet::new();
        for slot in &slots {
            if !static_keys.insert(slot.key()) {
                return Err(SchedulerError::RestoreInvalid(format!(
                    "静态任务重复声明：{}/{}",
                    slot.package_id, slot.job_id
                )));
            }
        }

        let mut template_slots: Vec<JobTemplateSlot> = templates
            .into_iter()
            .enumerate()
            .map(|(index, t)| JobTemplateSlot {
                package_id: t.package_id,
                template_key: t.template_key,
                phase: canonical_key(&t.phase),
                priority: t.priority,
                catch_up: t.catch_up,
                max_catch_up: t.max_catch_up,
                order: index,
            })
            .collect();
        template_slots.sort_by(|a, b| (a.priority, a.order).cmp(&(b.priority, b.order)));

        let mut template_scopes = HashSet::new();
        for t in &template_slots {
            if !template_scopes.insert(t.scope_key()) {
                return Err(SchedulerError::RestoreInvalid(format!(
                    "任务模板重复声明：{}/{}",
                    t.package_id, t.template_key
                )));
            }
        }

        let template_by_scope: HashMap<String, JobTemplateSlot> =
            template_slots.iter().map(|t| (t.scope_key(), t.clone())).collect();
        let template_order: HashMap<String, usize> = template_slots
            .iter()
            .map(|t| (t.scope_key(), t.order))
            .collect();

        let prepared = Self::prepare_restore(snapshot, &template_by_scope, &slots, &HashMap::new())?;

        Ok(Self {
            slots,
            next_fire: prepared.next_fire,
            templates: template_slots,
            instance_by_id: prepared.instances,
            next_seq: prepared.next_seq,
            handlers: HashMap::new(),
            template_handlers: HashMap::new(),
            template_by_scope,
            template_order,
            next_token: 1,
            budget: None,
            timing: None,
            diag,
            clock: Rc::new(crate::util::clock_nanos),
            depth: 0,
            max_depth: DEFAULT_MAX_DEPTH,
        })
    }

    pub fn with_budget(mut self, budget: ModHandlerBudget) -> Self {
        self.budget = Some(budget);
        self
    }
    pub fn with_timing(mut self, timing: ModTimingLedger) -> Self {
        self.timing = Some(timing);
        self
    }
    pub fn with_diag(mut self, diag: Box<dyn SchedulerDiag>) -> Self {
        self.diag = Some(diag);
        self
    }
    pub fn with_clock(mut self, clock: Rc<dyn Fn() -> u64>) -> Self {
        self.clock = clock;
        self
    }
    pub fn with_max_depth(mut self, max_depth: usize) -> Self {
        self.max_depth = max_depth.max(1);
        self
    }

    pub fn slots(&self) -> &[JobSlot] {
        &self.slots
    }
    pub fn templates(&self) -> &[JobTemplateSlot] {
        &self.templates
    }

    /// 绑定静态任务槽处理器（`GameScheduler.kt:287`）；未声明/重复绑定拒绝。
    pub fn bind(
        &mut self,
        package_id: &str,
        job_id: &str,
        handler: JobHandler,
    ) -> Result<JobRegistration, SchedulerError> {
        let key = key_of(package_id, job_id);
        if !self.slots.iter().any(|s| s.key() == key) {
            return Err(SchedulerError::JobSlotNotDeclared(key));
        }
        if self.handlers.contains_key(&key) {
            return Err(SchedulerError::DuplicateJobBinding(key));
        }
        let token = self.next_token;
        self.next_token += 1;
        self.handlers.insert(key.clone(), (token, handler));
        Ok(JobRegistration { key, token })
    }

    /// 绑定动态模板处理器（`GameScheduler.kt:306`）。
    pub fn bind_template(
        &mut self,
        package_id: &str,
        template_key: &str,
        handler: JobHandler,
    ) -> Result<JobRegistration, SchedulerError> {
        let scope = scope_of(package_id, template_key);
        if !self.template_by_scope.contains_key(&scope) {
            return Err(SchedulerError::JobTemplateNotDeclared(scope));
        }
        if self.template_handlers.contains_key(&scope) {
            return Err(SchedulerError::DuplicateJobBinding(scope));
        }
        let token = self.next_token;
        self.next_token += 1;
        self.template_handlers.insert(scope.clone(), (token, handler));
        Ok(JobRegistration { key: scope, token })
    }

    /// 退订（按 token 身份；`GameScheduler.kt:292`）。
    pub fn unregister(&mut self, registration: &JobRegistration) {
        if let Some((token, _)) = self.handlers.get(&registration.key) {
            if *token == registration.token {
                self.handlers.remove(&registration.key);
            }
        }
        if let Some((token, _)) = self.template_handlers.get(&registration.key) {
            if *token == registration.token {
                self.template_handlers.remove(&registration.key);
            }
        }
    }

    /// 按模板创建待触发实例（`GameScheduler.kt:326`）；返回实例键。
    pub fn schedule_once(
        &mut self,
        package_id: &str,
        template_key: &str,
        at_day: i64,
        payload_ref: Option<i64>,
    ) -> Result<String, SchedulerError> {
        if at_day < 0 {
            return Err(SchedulerError::NegativeDay(at_day));
        }
        let scope = scope_of(package_id, template_key);
        if !self.template_by_scope.contains_key(&scope) {
            return Err(SchedulerError::JobTemplateNotDeclared(scope));
        }
        let seq = self.next_seq.get(&scope).copied().unwrap_or(0);
        let next = seq.checked_add(1).ok_or_else(|| {
            SchedulerError::ArithmeticOverflow(format!(
                "模板 {scope} 的实例序号已到 i64::MAX，不能继续分配"
            ))
        })?;
        self.next_seq.insert(scope.clone(), next);
        let instance = RuntimeJobInstance {
            package_id: package_id.to_string(),
            template_key: template_key.to_string(),
            seq,
            at_day,
            payload_ref,
            state: CodecJobState::Pending,
        };
        let key = instance.instance_key();
        self.instance_by_id.insert(key.clone(), instance);
        Ok(key)
    }

    /// 取消待触发实例（`GameScheduler.kt:347`）；不存在/已完成/已取消 ⇒ false（幂等）。
    pub fn cancel(&mut self, package_id: &str, instance_key: &str) -> bool {
        let Some(instance) = self.instance_by_id.get_mut(instance_key) else {
            return false;
        };
        if instance.package_id != package_id || instance.state != CodecJobState::Pending {
            return false;
        }
        instance.state = CodecJobState::Canceled;
        true
    }

    /// 改期待触发实例（`GameScheduler.kt:360`）；同 day ⇒ true 且不改。
    pub fn reschedule(&mut self, package_id: &str, instance_key: &str, at_day: i64) -> Result<bool, SchedulerError> {
        if at_day < 0 {
            return Err(SchedulerError::NegativeDay(at_day));
        }
        let Some(instance) = self.instance_by_id.get_mut(instance_key) else {
            return Ok(false);
        };
        if instance.package_id != package_id || instance.state != CodecJobState::Pending {
            return Ok(false);
        }
        if instance.at_day == at_day {
            return Ok(true);
        }
        instance.at_day = at_day;
        Ok(true)
    }

    /// 全部实例（确定性序：atDay 升序 + 实例键；`GameScheduler.kt:371`）。
    pub fn instances(&self) -> Vec<RuntimeJobInstance> {
        let mut list: Vec<RuntimeJobInstance> = self.instance_by_id.values().cloned().collect();
        list.sort_by(|a, b| (a.at_day, a.instance_key()).cmp(&(b.at_day, b.instance_key())));
        list
    }

    /// 当前应触发的静态槽（不推进状态；`GameScheduler.kt:375`）。
    pub fn due_jobs(&self, now: &GameTime, active_packages: Option<&HashSet<String>>) -> Vec<JobSlot> {
        if self.slots.is_empty() {
            return Vec::new();
        }
        let phase_key = canonical_key(&now.phase);
        let mut due = Vec::new();
        for slot in &self.slots {
            if let Some(active) = active_packages {
                if !active.contains(&slot.package_id) {
                    continue;
                }
            }
            let Some(next) = self.next_fire.get(&slot.key()).copied() else {
                continue;
            };
            if next == DONE || next > now.day {
                continue;
            }
            if !phase_key.is_empty() && slot.phase != phase_key {
                continue;
            }
            due.push(slot.clone());
        }
        due.sort_by(|a, b| (a.priority, a.order).cmp(&(b.priority, b.order)));
        due
    }

    /// 本拍到期静态槽与动态实例统一推进（`GameScheduler.kt:396`）。
    pub fn run_due(
        &mut self,
        now: &GameTime,
        active_packages: Option<&HashSet<String>>,
    ) -> Result<JobRunSummary, SchedulerError> {
        self.depth += 1;
        if self.depth > self.max_depth {
            self.depth -= 1;
            self.record_depth_exceeded(now, "job");
            return Err(SchedulerError::DepthExceeded {
                depth: self.depth + 1,
                max: self.max_depth,
            });
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.run_due_inner(now, active_packages)
        }));
        self.depth -= 1;
        match result {
            Ok(result) => Ok(result),
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    fn run_due_inner(
        &mut self,
        now: &GameTime,
        active_packages: Option<&HashSet<String>>,
    ) -> JobRunSummary {
        let due = self.due_jobs(now, active_packages);
        let instances = self.due_instances(now, active_packages);
        if due.is_empty() && instances.is_empty() {
            return JobRunSummary::default();
        }

        let mut summary = JobRunSummary::default();
        for slot in due {
            let key = slot.key();
            let current = self.next_fire.get(&key).copied().unwrap_or(slot.first_day);
            self.next_fire.insert(key.clone(), Self::advance(&slot, current, now.day));
            if self.handlers.contains_key(&key) {
                summary.fired.push(slot.clone());
                self.run_slot_handler(&slot, now, &mut summary.failures);
            }
        }

        for instance in instances {
            let scope = scope_of(&instance.package_id, &instance.template_key);
            let Some(template) = self.template_by_scope.get(&scope).cloned() else {
                continue;
            };
            let has_handler = self.template_handlers.contains_key(&scope);
            self.run_instance_catch_up(
                &template,
                &instance,
                has_handler,
                now,
                &mut summary,
            );
        }

        summary
    }

    fn run_slot_handler(&mut self, slot: &JobSlot, now: &GameTime, failures: &mut Vec<JobRunFailure>) {
        let key = slot.key();
        let ctx = JobContext {
            package_id: slot.package_id.clone(),
            job_id: slot.job_id.clone(),
            time: now.clone(),
            template_key: String::new(),
            instance_key: String::new(),
            payload_ref: None,
        };
        let t0 = (self.clock)();
        let outcome = match self.handlers.get_mut(&key) {
            Some((_, h)) => h(&ctx),
            None => Err("handler missing".to_string()),
        };
        let elapsed = (self.clock)().saturating_sub(t0);
        self.observe_job_metrics(&slot.package_id, &slot.job_id, elapsed, now);
        match outcome {
            Ok(()) => self.record_job(now, &slot.package_id, &slot.key(), DiagOutcome::Ok, "OK", None),
            Err(cause) => {
                failures.push(JobRunFailure {
                    package_id: slot.package_id.clone(),
                    job_id: slot.job_id.clone(),
                    cause: cause.clone(),
                    instance_key: None,
                });
                self.record_job(now, &slot.package_id, &slot.key(), DiagOutcome::Failed, "HANDLER_THREW", Some(&cause));
            }
        }
    }

    fn run_instance_catch_up(
        &mut self,
        template: &JobTemplateSlot,
        instance: &RuntimeJobInstance,
        has_handler: bool,
        now: &GameTime,
        out: &mut JobRunSummary,
    ) {
        match template.catch_up {
            JobCatchUp::MissOnce => {
                if has_handler {
                    out.fired_instances.push(instance.clone());
                    self.run_instance_handler(template, instance, &GameTime::new(now.day, &now.phase), out);
                }
            }
            JobCatchUp::MissSkip => {
                if instance.at_day < now.day {
                    out.skipped.push(instance.instance_key());
                } else if has_handler {
                    out.fired_instances.push(instance.clone());
                    self.run_instance_handler(template, instance, &GameTime::new(now.day, &now.phase), out);
                }
            }
            JobCatchUp::Replay => {
                let diff = now.day.saturating_sub(instance.at_day);
                let requested = diff.saturating_add(1);
                let limit = template.max_catch_up.unwrap_or(0);
                let applied = requested.min(limit);
                if requested > limit {
                    out.truncations.push(CatchUpTruncation {
                        instance_key: instance.instance_key(),
                        requested,
                        applied,
                    });
                }
                if has_handler {
                    out.fired_instances.push(instance.clone());
                    let mut i = 0i64;
                    while i < applied {
                        let t = GameTime::new(instance.at_day + i, &now.phase);
                        self.run_instance_handler(template, instance, &t, out);
                        i += 1;
                    }
                }
            }
        }
        if let Some(stored) = self.instance_by_id.get_mut(&instance.instance_key()) {
            stored.state = CodecJobState::Done;
        }
    }

    fn run_instance_handler(
        &mut self,
        template: &JobTemplateSlot,
        instance: &RuntimeJobInstance,
        time: &GameTime,
        out: &mut JobRunSummary,
    ) {
        let scope = template.scope_key();
        let ctx = JobContext {
            package_id: instance.package_id.clone(),
            job_id: instance.template_key.clone(),
            time: time.clone(),
            template_key: instance.template_key.clone(),
            instance_key: instance.instance_key(),
            payload_ref: instance.payload_ref,
        };
        let t0 = (self.clock)();
        let outcome = match self.template_handlers.get_mut(&scope) {
            Some((_, h)) => h(&ctx),
            None => Err("handler missing".to_string()),
        };
        let elapsed = (self.clock)().saturating_sub(t0);
        self.observe_job_metrics(&instance.package_id, &instance.template_key, elapsed, time);
        match outcome {
            Ok(()) => self.record_job(time, &instance.package_id, &instance.instance_key(), DiagOutcome::Ok, "OK", None),
            Err(cause) => {
                out.failures.push(JobRunFailure {
                    package_id: instance.package_id.clone(),
                    job_id: instance.template_key.clone(),
                    cause: cause.clone(),
                    instance_key: Some(instance.instance_key()),
                });
                self.record_job(time, &instance.package_id, &instance.instance_key(), DiagOutcome::Failed, "HANDLER_THREW", Some(&cause));
            }
        }
    }

    fn observe_job_metrics(&mut self, package_id: &str, operation: &str, elapsed: u64, time: &GameTime) {
        let mut diag = self.diag.as_mut();
        if let Some(budget) = self.budget.as_mut() {
            budget.observe(package_id, operation, elapsed, |p, op, e, th| {
                if let Some(d) = diag.as_deref_mut() {
                    d.record(DiagRecord {
                        day: time.day,
                        phase: if time.phase.trim().is_empty() { None } else { Some(time.phase.clone()) },
                        domain: DiagDomain::Job,
                        package_id: Some(p.to_string()),
                        key: op.to_string(),
                        outcome: DiagOutcome::Ok,
                        reason_code: REASON_SLOW.to_string(),
                        detail: Some(format!("elapsed={e};threshold={th}")),
                    });
                }
            });
        }
        if let Some(timing) = self.timing.as_mut() {
            timing.record(package_id, &format!("job.{operation}"), elapsed as i64);
        }
    }

    fn record_job(
        &self,
        time: &GameTime,
        package_id: &str,
        key: &str,
        outcome: DiagOutcome,
        reason_code: &str,
        cause: Option<&str>,
    ) {
        if let Some(diag) = self.diag.as_ref() {
            diag.record(DiagRecord {
                day: time.day,
                phase: if time.phase.trim().is_empty() { None } else { Some(time.phase.clone()) },
                domain: DiagDomain::Job,
                package_id: Some(package_id.to_string()),
                key: key.to_string(),
                outcome,
                reason_code: reason_code.to_string(),
                detail: cause.map(str::to_string),
            });
        }
    }

    fn record_depth_exceeded(&self, time: &GameTime, domain: &str) {
        if let Some(diag) = self.diag.as_ref() {
            diag.record(DiagRecord {
                day: time.day,
                phase: if time.phase.trim().is_empty() { None } else { Some(time.phase.clone()) },
                domain: if domain == "job" { DiagDomain::Job } else { DiagDomain::Phase },
                package_id: None,
                key: "runDue".to_string(),
                outcome: DiagOutcome::Failed,
                reason_code: REASON_DEPTH_EXCEEDED.to_string(),
                detail: Some(format!("depth={};maxDepth={}", self.depth + 1, self.max_depth)),
            });
        }
    }

    fn due_instances(&self, now: &GameTime, active_packages: Option<&HashSet<String>>) -> Vec<RuntimeJobInstance> {
        if self.instance_by_id.is_empty() {
            return Vec::new();
        }
        let phase_key = canonical_key(&now.phase);
        let mut list: Vec<RuntimeJobInstance> = self
            .instance_by_id
            .values()
            .filter(|i| self.is_instance_due(i, now.day, &phase_key, active_packages))
            .cloned()
            .collect();
        list.sort_by(|a, b| {
            let sa = scope_of(&a.package_id, &a.template_key);
            let sb = scope_of(&b.package_id, &b.template_key);
            let pa = self.template_by_scope.get(&sa).map(|t| t.priority).unwrap_or(i32::MAX);
            let pb = self.template_by_scope.get(&sb).map(|t| t.priority).unwrap_or(i32::MAX);
            let oa = self.template_order.get(&sa).copied().unwrap_or(usize::MAX);
            let ob = self.template_order.get(&sb).copied().unwrap_or(usize::MAX);
            (pa, oa, a.at_day, a.instance_key()).cmp(&(pb, ob, b.at_day, b.instance_key()))
        });
        list
    }

    fn is_instance_due(
        &self,
        instance: &RuntimeJobInstance,
        day: i64,
        phase_key: &str,
        active_packages: Option<&HashSet<String>>,
    ) -> bool {
        let package_ok = active_packages.map(|a| a.contains(&instance.package_id)).unwrap_or(true);
        if !package_ok || instance.state != CodecJobState::Pending || instance.at_day > day {
            return false;
        }
        let scope = scope_of(&instance.package_id, &instance.template_key);
        self.template_by_scope
            .get(&scope)
            .map(|t| phase_key.is_empty() || t.phase == phase_key)
            .unwrap_or(false)
    }

    /// 某任务下次触发日（`GameScheduler.kt:624`）；未声明返回 None。
    pub fn next_fire_day(&self, package_id: &str, job_id: &str) -> Option<i64> {
        self.next_fire.get(&key_of(package_id, job_id)).copied()
    }

    /// 任务态快照（`GameScheduler.kt:628`）。
    pub fn snapshot(&self) -> SchedulerSnapshot {
        SchedulerSnapshot {
            next_fire_days: self.next_fire.clone(),
            instances: self.instances().into_iter().collect(),
            next_seq_by_template: self.next_seq.clone(),
        }
    }

    /// 完整校验任务态但不写调度器（`GameScheduler.kt:651` `validateRestore`）。
    pub fn validate_restore(&self, snapshot: &SchedulerSnapshot) -> Result<(), SchedulerError> {
        Self::prepare_restore(Some(snapshot), &self.template_by_scope, &self.slots, &self.next_fire)
            .map(|_| ())
    }

    /// 用持久快照覆盖任务态（`GameScheduler.kt:655` `restore`）。
    pub fn restore(&mut self, snapshot: &SchedulerSnapshot) -> Result<(), SchedulerError> {
        let prepared = Self::prepare_restore(
            Some(snapshot),
            &self.template_by_scope,
            &self.slots,
            &self.next_fire,
        )?;
        self.next_fire.clear();
        self.next_fire.extend(prepared.next_fire);
        self.instance_by_id.clear();
        self.instance_by_id.extend(prepared.instances);
        self.next_seq.clear();
        self.next_seq.extend(prepared.next_seq);
        Ok(())
    }

    /// 装载失败回滚：只恢复本包动态任务态（`GameScheduler.kt:666`）。
    pub fn restore_package_state(&mut self, package_id: &str, snapshot: &SchedulerSnapshot) {
        let prefix = package_prefix(package_id);
        self.instance_by_id.retain(|k, _| !k.starts_with(&prefix));
        for instance in &snapshot.instances {
            if instance.package_id == package_id {
                self.instance_by_id.insert(instance.instance_key(), instance.clone());
            }
        }
        self.next_seq.retain(|k, _| !k.starts_with(&prefix));
        for (scope, next) in &snapshot.next_seq_by_template {
            if scope.starts_with(&prefix) {
                self.next_seq.insert(scope.clone(), *next);
            }
        }
    }

    fn prepare_restore(
        snapshot: Option<&SchedulerSnapshot>,
        template_by_scope: &HashMap<String, JobTemplateSlot>,
        slots: &[JobSlot],
        fallback_next_fire: &HashMap<String, i64>,
    ) -> Result<PreparedJobRestore, SchedulerError> {
        let mut restored_next_fire = HashMap::new();
        // 只按已声明静态槽取值：快照缺失则回退现态（restore）或 first_day（of）；负值 fail-closed。
        for slot in slots {
            let next = snapshot
                .and_then(|s| s.next_fire_days.get(&slot.key()).copied())
                .or_else(|| fallback_next_fire.get(&slot.key()).copied())
                .unwrap_or(slot.first_day);
            if next < 0 {
                return Err(SchedulerError::RestoreInvalid(format!(
                    "任务态下次触发日不能为负: {}={next}",
                    slot.key()
                )));
            }
            restored_next_fire.insert(slot.key(), next);
        }

        let mut restored_instances = HashMap::new();
        if let Some(snap) = snapshot {
            for instance in &snap.instances {
                if instance.seq < 0 || instance.at_day < 0 {
                    return Err(SchedulerError::RestoreInvalid(format!(
                        "任务实例序号/触发日不能为负：{}",
                        instance.instance_key()
                    )));
                }
                let scope = scope_of(&instance.package_id, &instance.template_key);
                if !template_by_scope.contains_key(&scope) {
                    return Err(SchedulerError::RestoreInvalid(format!(
                        "任务实例引用了未声明的模板：{}",
                        instance.instance_key()
                    )));
                }
                if restored_instances.insert(instance.instance_key(), instance.clone()).is_some() {
                    return Err(SchedulerError::RestoreInvalid(format!(
                        "任务实例键重复：{}",
                        instance.instance_key()
                    )));
                }
            }
        }

        let mut restored_seq = HashMap::new();
        if let Some(snap) = snapshot {
            for (scope, next) in &snap.next_seq_by_template {
                if *next < 0 {
                    return Err(SchedulerError::RestoreInvalid(format!(
                        "任务实例序号表不能为负：{scope}={next}"
                    )));
                }
                restored_seq.insert(scope.clone(), *next);
            }
        }
        for instance in restored_instances.values() {
            let scope = scope_of(&instance.package_id, &instance.template_key);
            let floor = instance.seq.checked_add(1).ok_or_else(|| {
                SchedulerError::RestoreInvalid(format!(
                    "任务实例序号为 i64::MAX，无法恢复单调下界：{}",
                    instance.instance_key()
                ))
            })?;
            if restored_seq.get(&scope).copied().unwrap_or(0) < floor {
                restored_seq.insert(scope, floor);
            }
        }
        Ok(PreparedJobRestore {
            next_fire: restored_next_fire,
            instances: restored_instances,
            next_seq: restored_seq,
        })
    }

    /// 一次性任务完成后返回 DONE；周期任务推进到严格大于当前日的下一周期点（`GameScheduler.kt:865`）。
    fn advance(slot: &JobSlot, current: i64, now_day: i64) -> i64 {
        let Some(every) = slot.every_days else {
            return DONE;
        };
        if every <= 0 {
            return DONE; // Kotlin require(every>0)；装配期已保证，这里 fail-safe 不推进。
        }
        if current == DONE {
            return DONE;
        }
        let missed = (now_day - current) / every;
        let Some(steps) = missed.checked_add(1) else {
            return DONE;
        };
        if steps > (i64::MAX - current) / every {
            return DONE;
        }
        current + steps * every
    }

    // ===== job.rs JS4R v2 codec 桥 =====

    /// 运行期快照 → JS4R v2 codec 快照。
    pub fn to_codec_snapshot(&self) -> CodecSnapshot {
        let snap = self.snapshot();
        CodecSnapshot {
            next_fire_days: snap
                .next_fire_days
                .into_iter()
                .map(|(k, v)| (JStr::from_str(&k), v))
                .collect(),
            instances: snap
                .instances
                .into_iter()
                .map(|i| CodecJobInstance {
                    package_id: JStr::from_str(&i.package_id),
                    template_key: JStr::from_str(&i.template_key),
                    seq: i.seq,
                    at_day: i.at_day,
                    payload_ref: i.payload_ref,
                    state: i.state,
                })
                .collect(),
            next_seq_by_template: snap
                .next_seq_by_template
                .into_iter()
                .map(|(k, v)| (JStr::from_str(&k), v))
                .collect(),
        }
    }

    /// 编码为 JS4R v2 字节（接 [`crate::job::encode_job_snapshot`]）。
    pub fn encode_snapshot(&self) -> Result<Vec<u8>, crate::error::ModCompatError> {
        encode_job_snapshot(&self.to_codec_snapshot())
    }

    /// 从 JS4R v2 字节解码并覆盖恢复（接 [`crate::job::decode_job_snapshot`]）。
    pub fn restore_from_codec(&mut self, bytes: &[u8]) -> Result<(), crate::error::ModCompatError> {
        let codec = decode_job_snapshot(bytes)?;
        let snap = SchedulerSnapshot {
            next_fire_days: codec
                .next_fire_days
                .into_iter()
                .map(|(k, v)| Ok((k.to_string_checked()?, v)))
                .collect::<Result<HashMap<_, _>, crate::error::ModCompatError>>()?,
            instances: codec
                .instances
                .into_iter()
                .map(|i| {
                    Ok(RuntimeJobInstance {
                        package_id: i.package_id.to_string_checked()?,
                        template_key: i.template_key.to_string_checked()?,
                        seq: i.seq,
                        at_day: i.at_day,
                        payload_ref: i.payload_ref,
                        state: i.state,
                    })
                })
                .collect::<Result<Vec<_>, crate::error::ModCompatError>>()?,
            next_seq_by_template: codec
                .next_seq_by_template
                .into_iter()
                .map(|(k, v)| Ok((k.to_string_checked()?, v)))
                .collect::<Result<HashMap<_, _>, crate::error::ModCompatError>>()?,
        };
        self.restore(&snap)
            .map_err(|e| crate::error::ModCompatError::field(e.to_string()))
    }
}

struct PreparedJobRestore {
    next_fire: HashMap<String, i64>,
    instances: HashMap<String, RuntimeJobInstance>,
    next_seq: HashMap<String, i64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn phase_registry() -> PhaseRegistry {
        let decls = vec![PhaseDecl {
            package_id: "pkg".to_string(),
            name: "DAY_START".to_string(),
        }];
        PhaseRegistry::of(decls, None, None)
    }

    #[test]
    fn phase_dispatch_order_and_failure_isolation() {
        let mut reg = phase_registry();
        let order = Rc::new(RefCell::new(Vec::new()));
        let o1 = order.clone();
        reg.subscribe("DAY_START", "pkg", Box::new(move |_ctx| {
            o1.borrow_mut().push("a");
            Ok(())
        }))
        .unwrap();
        let o2 = order.clone();
        reg.subscribe("DAY_START", "pkg", Box::new(move |_ctx| {
            o2.borrow_mut().push("b");
            Err("boom".to_string())
        }))
        .unwrap();
        let report = reg.dispatch(&GameTime::new(1, "day_start")).unwrap();
        assert_eq!(report.fired, 2);
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].cause, "boom");
        assert_eq!(*order.borrow(), vec!["a", "b"]);
    }

    #[test]
    fn phase_unknown_rejected_and_empty_phase_no_dispatch() {
        let mut reg = phase_registry();
        assert!(reg.subscribe("NOPE", "pkg", Box::new(|_| Ok(()))).is_err());
        let report = reg.dispatch(&GameTime::new(1, "")).unwrap();
        assert_eq!(report.fired, 0);
    }

    fn job_scheduler() -> GameJobScheduler {
        let jobs = vec![JobDecl {
            package_id: "pkg".to_string(),
            job_id: "once".to_string(),
            phase: String::new(),
            first_day: 0,
            every_days: None,
            priority: 0,
        }];
        GameJobScheduler::of(jobs, None, vec![], None).unwrap()
    }

    #[test]
    fn static_one_shot_fires_once_then_done() {
        let mut sched = job_scheduler();
        let fired = Rc::new(RefCell::new(0u32));
        let f = fired.clone();
        sched.bind("pkg", "once", Box::new(move |_ctx| {
            *f.borrow_mut() += 1;
            Ok(())
        }))
        .unwrap();
        let r1 = sched.run_due(&GameTime::new(0, ""), None).unwrap();
        assert_eq!(r1.fired.len(), 1);
        let r2 = sched.run_due(&GameTime::new(5, ""), None).unwrap();
        assert_eq!(r2.fired.len(), 0);
        assert_eq!(*fired.borrow(), 1);
        assert_eq!(sched.next_fire_day("pkg", "once"), Some(DONE));
    }

    #[test]
    fn dynamic_miss_once_and_replay_catchup() {
        let templates = vec![
            JobTemplateDecl {
                package_id: "pkg".to_string(),
                template_key: "once".to_string(),
                phase: String::new(),
                priority: 0,
                catch_up: JobCatchUp::MissOnce,
                max_catch_up: None,
            },
            JobTemplateDecl {
                package_id: "pkg".to_string(),
                template_key: "replay".to_string(),
                phase: String::new(),
                priority: 1,
                catch_up: JobCatchUp::Replay,
                max_catch_up: Some(3),
            },
        ];
        let mut sched = GameJobScheduler::of(vec![], None, templates, None).unwrap();
        let calls = Rc::new(RefCell::new(Vec::new()));
        let c = calls.clone();
        sched.bind_template("pkg", "once", Box::new(move |ctx| {
            c.borrow_mut().push(format!("once@{}", ctx.time.day));
            Ok(())
        }))
        .unwrap();
        let c2 = calls.clone();
        sched.bind_template("pkg", "replay", Box::new(move |ctx| {
            c2.borrow_mut().push(format!("replay@{}", ctx.time.day));
            Ok(())
        }))
        .unwrap();

        sched.schedule_once("pkg", "once", 0, None).unwrap();
        sched.schedule_once("pkg", "replay", 0, None).unwrap();
        let report = sched.run_due(&GameTime::new(10, ""), None).unwrap();
        // MISS_ONCE 只补一次（day=10）；REPLAY 上限 3 次（day 0,1,2）。
        assert_eq!(report.fired_instances.len(), 2);
        assert_eq!(report.truncations.len(), 1);
        assert_eq!(report.truncations[0].requested, 11);
        assert_eq!(report.truncations[0].applied, 3);
        let calls = calls.borrow();
        assert!(calls.contains(&"once@10".to_string()));
        assert!(calls.contains(&"replay@0".to_string()));
        assert!(calls.contains(&"replay@1".to_string()));
        assert!(calls.contains(&"replay@2".to_string()));
    }

    fn template_scheduler() -> GameJobScheduler {
        let templates = vec![JobTemplateDecl {
            package_id: "pkg".to_string(),
            template_key: "once".to_string(),
            phase: String::new(),
            priority: 0,
            catch_up: JobCatchUp::MissOnce,
            max_catch_up: None,
        }];
        GameJobScheduler::of(vec![], None, templates, None).unwrap()
    }

    #[test]
    fn snapshot_codec_roundtrip() {
        let mut sched = template_scheduler();
        sched.schedule_once("pkg", "once", 3, Some(42)).unwrap();
        let bytes = sched.encode_snapshot().unwrap();
        let mut restored = template_scheduler();
        restored.restore_from_codec(&bytes).unwrap();
        let snap = restored.snapshot();
        assert_eq!(snap.instances.len(), 1);
        assert_eq!(snap.instances[0].at_day, 3);
        assert_eq!(snap.instances[0].payload_ref, Some(42));
        // seq=0 的实例恢复后序号表下限抬到 1，读档后新实例接续不前移。
        assert_eq!(snap.next_seq_by_template.get(&scope_of("pkg", "once")), Some(&1));
    }
}
