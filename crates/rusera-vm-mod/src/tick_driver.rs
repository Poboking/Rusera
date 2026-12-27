//! Kotlin→Rust 移植：`mod/GameTickDriver.kt:23`（游戏节拍驱动器，§20.2 ABI-10 Candidate）。
//!
//! 一个节拍固定为「先派发相位、再跑到期任务」：相位处理器推进世界状态，任务处理器在同一节拍内
//! 看到相位推进后的状态；两步各自失败隔离、互不阻塞。无相位处理器、无任务时 tick 完全旁路。
//!
//! Rust 适配：Kotlin `PhaseRegistry` / `JobScheduler` / `RuntimeDiagnostics` / `ModTimingLedger`
//! 以本模块定义的注入 trait 承载（`PhaseDispatcher` / `JobRunner` / `TickDiagnostics` / `TickTimer`），
//! 宿主装配波把既有 `job.rs` 调度器与已移植 `ModTimingLedger` 适配进来；本 crate 仍零依赖、不造静态全局。
//! `tick_turn` 按宿主时钟给出的相位计划逐相位派发，再以空相位跑到期任务恰好一次。
//!
//! 锚：`GameTickDriver.kt:23`（类）、`:31` tick、`:49` tickTurn、`:54` tickTurnOnce、`:94` tickOnce、
//! `:123` GameTickReport、`:148` TimePhaseKey。

/// 回合边界节拍的收尾模式：布尔旗标改为穷举枚举，调用点语义自明。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnJobMode {
    /// 只派发计划内相位，不跑到期任务。
    PhasesOnly,
    /// 相位派发完成后，以空相位再触发一次到期任务。
    WithDueJobs,
}

/// 游戏时间（`GameTime(day, phase)`；phase 为空表示不限相位）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GameTime {
    pub day: i64,
    pub phase: String,
}

impl GameTime {
    pub fn new(day: i64, phase: impl Into<String>) -> Self {
        Self { day, phase: phase.into() }
    }
}

/// 一次相位派发报告（`PhaseRegistry.PhaseDispatchReport` 的最小映射）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PhaseDispatchReport {
    pub fired: u32,
    pub failures: Vec<String>,
}

/// 一次任务运行报告（`JobScheduler.JobRunReport` 的最小映射；fired 为触发的实例键）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobRunReport {
    pub fired: Vec<String>,
    pub failures: Vec<String>,
}

/// 相位派发器（宿主适配 `PhaseRegistry`）。
pub trait PhaseDispatcher {
    fn dispatch(&self, time: &GameTime) -> PhaseDispatchReport;
    /// 已绑定处理器的全部相位名（用于回合边界的 notDue 诊断）。
    fn bound_phases(&self) -> Vec<String>;
}

/// 到期任务运行器（宿主适配 `JobScheduler`）。
pub trait JobRunner {
    fn run_due(&self, time: &GameTime) -> JobRunReport;
}

/// 节拍耗时测量（宿主适配 `ModTimingLedger.measureValue`）；缺省 no-op。
pub trait TickTimer {
    fn measure(&self, package_id: &str, operation: &str, f: &mut dyn FnMut());
}

/// 节拍诊断面（宿主适配 `RuntimeDiagnostics.record`）。
pub trait TickDiagnostics {
    fn record_phase(
        &self,
        day: i64,
        phase: &str,
        fired: u32,
        failure_count: usize,
        reason_code: &str,
    );
}

/// 一次节拍的合并报告（`GameTickReport.kt:123`）。
#[derive(Debug, Clone, Default)]
pub struct GameTickReport {
    pub time: GameTime,
    pub phase: PhaseDispatchReport,
    pub jobs: JobRunReport,
    /// 本拍计划发生的相位（tick 恒空；tick_turn 为边界相位集合，大写归一）。
    pub planned_phases: Vec<String>,
    /// 已绑处理器但本拍未到点的相位（诊断 SKIPPED / PHASE_NOT_DUE）。
    pub not_due_phases: Vec<String>,
}

impl GameTickReport {
    pub fn fired_phase_handlers(&self) -> u32 {
        self.phase.fired
    }
    pub fn fired_jobs(&self) -> usize {
        self.jobs.fired.len()
    }
    pub fn has_failures(&self) -> bool {
        !self.phase.failures.is_empty() || !self.jobs.failures.is_empty()
    }
    pub fn failure_count(&self) -> usize {
        self.phase.failures.len() + self.jobs.failures.len()
    }
}

/// 游戏节拍驱动器（`GameTickDriver.kt:23`）。
pub struct GameTickDriver<'a> {
    phases: &'a dyn PhaseDispatcher,
    jobs: &'a dyn JobRunner,
    timer: Option<&'a dyn TickTimer>,
    diagnostics: Option<&'a dyn TickDiagnostics>,
    package_id: String,
}

impl<'a> GameTickDriver<'a> {
    pub fn new(phases: &'a dyn PhaseDispatcher, jobs: &'a dyn JobRunner, package_id: impl Into<String>) -> Self {
        Self { phases, jobs, timer: None, diagnostics: None, package_id: package_id.into() }
    }

    pub fn with_timer(mut self, timer: &'a dyn TickTimer) -> Self {
        self.timer = Some(timer);
        self
    }

    pub fn with_diagnostics(mut self, diagnostics: &'a dyn TickDiagnostics) -> Self {
        self.diagnostics = Some(diagnostics);
        self
    }

    /// 推进一个节拍：相位派发在前，任务触发在后（`:31`）。
    pub fn tick(&self, time: GameTime) -> GameTickReport {
        match self.timer {
            Some(timer) => {
                let mut report = None;
                timer.measure(&self.package_id, "tick", &mut || {
                    report = Some(self.tick_once(&time));
                });
                report.unwrap_or_default()
            }
            None => self.tick_once(&time),
        }
    }

    /// 推进一个「回合边界」节拍：先按 phase_plan 逐相位真派发，再以空相位跑到期任务一次（`:49`）。
    pub fn tick_turn(&self, day: i64, phase_plan: &[String], jobs: TurnJobMode) -> GameTickReport {
        match self.timer {
            Some(timer) => {
                let mut report = None;
                timer.measure(&self.package_id, "tick", &mut || {
                    report = Some(self.tick_turn_once(day, phase_plan, jobs));
                });
                report.unwrap_or_default()
            }
            None => self.tick_turn_once(day, phase_plan, jobs),
        }
    }

    fn tick_once(&self, time: &GameTime) -> GameTickReport {
        let phase_report = self.phases.dispatch(time);
        let job_report = self.jobs.run_due(time);
        if let Some(diag) = self.diagnostics {
            let reason_code = if time.phase.is_empty() {
                "NO_PHASE"
            } else if phase_report.fired > 0 {
                "OK"
            } else {
                "NO_HANDLERS"
            };
            diag.record_phase(
                time.day,
                &time.phase,
                phase_report.fired,
                phase_report.failures.len(),
                reason_code,
            );
        }
        GameTickReport {
            time: time.clone(),
            phase: phase_report,
            jobs: job_report,
            planned_phases: Vec::new(),
            not_due_phases: Vec::new(),
        }
    }

    fn tick_turn_once(&self, day: i64, phase_plan: &[String], jobs: TurnJobMode) -> GameTickReport {
        // 大写归一、去空白、去空、保首次出现序去重（`TextCase.upper(it.trim())` + distinct）。
        let mut seen = std::collections::HashSet::new();
        let mut planned: Vec<String> = Vec::new();
        for p in phase_plan {
            let up = p.trim().to_uppercase();
            if up.is_empty() || !seen.insert(up.clone()) {
                continue;
            }
            planned.push(up);
        }
        let mut phase_fired = 0u32;
        let mut phase_failures = Vec::new();
        for phase in &planned {
            let report = self.phases.dispatch(&GameTime::new(day, phase.clone()));
            phase_fired += report.fired;
            phase_failures.extend(report.failures.iter().cloned());
            if let Some(diag) = self.diagnostics {
                let reason = if report.fired > 0 { "OK" } else { "NO_HANDLERS" };
                diag.record_phase(day, phase, report.fired, report.failures.len(), reason);
            }
        }

        let bound: std::collections::BTreeSet<String> = self.phases.bound_phases().into_iter().collect();
        let planned_set: std::collections::BTreeSet<String> = planned.iter().cloned().collect();
        let not_due: Vec<String> = bound.difference(&planned_set).cloned().collect();
        if let Some(diag) = self.diagnostics {
            for phase in &not_due {
                diag.record_phase(day, phase, 0, 0, "PHASE_NOT_DUE");
            }
        }

        let job_time = GameTime::new(day, "");
        let job_report = if jobs == TurnJobMode::WithDueJobs {
            self.jobs.run_due(&job_time)
        } else {
            JobRunReport::default()
        };

        GameTickReport {
            time: job_time,
            phase: PhaseDispatchReport { fired: phase_fired, failures: phase_failures },
            jobs: job_report,
            planned_phases: planned,
            not_due_phases: not_due,
        }
    }
}

/// `TIME` 读数 → 自定义相位键的单一换算口（`GameTickDriver.kt:148` TimePhaseKey）。
///
/// 引擎不引入时段语义：本口只给确定性键 `"time." + <TIME 原值>`（十进制原样拼缀，含 0 与负值）；
/// `ticks = None`（宿主 TIME 读数不可用）⇒ 空串 = 无相位（fail-open，与页边界不派发 time 相位同形）。
pub struct TimePhaseKey;

impl TimePhaseKey {
    pub const PREFIX: &str = "time.";

    pub fn of(ticks: Option<i64>) -> String {
        match ticks {
            None => String::new(),
            Some(ticks) => format!("{}{}", Self::PREFIX, ticks),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    struct FakePhases {
        fired: u32,
        bound: Vec<String>,
        dispatched: Rc<RefCell<Vec<String>>>,
    }
    impl PhaseDispatcher for FakePhases {
        fn dispatch(&self, time: &GameTime) -> PhaseDispatchReport {
            self.dispatched.borrow_mut().push(time.phase.clone());
            PhaseDispatchReport { fired: self.fired, failures: Vec::new() }
        }
        fn bound_phases(&self) -> Vec<String> {
            self.bound.clone()
        }
    }
    struct FakeJobs {
        fired: usize,
        ran: Rc<RefCell<bool>>,
    }
    impl JobRunner for FakeJobs {
        fn run_due(&self, _time: &GameTime) -> JobRunReport {
            *self.ran.borrow_mut() = true;
            JobRunReport { fired: (0..self.fired).map(|i| format!("job{i}")).collect(), failures: Vec::new() }
        }
    }

    #[test]
    fn tick_runs_phase_then_jobs_and_aggregates() {
        let dispatched = Rc::new(RefCell::new(Vec::new()));
        let ran = Rc::new(RefCell::new(false));
        let phases = FakePhases { fired: 1, bound: vec![], dispatched: dispatched.clone() };
        let jobs = FakeJobs { fired: 2, ran: ran.clone() };
        let driver = GameTickDriver::new(&phases, &jobs, "pkg");
        let report = driver.tick(GameTime::new(10, "DAY_START"));
        assert_eq!(report.fired_phase_handlers(), 1);
        assert_eq!(report.fired_jobs(), 2);
        assert!(!report.has_failures());
        assert_eq!(*dispatched.borrow(), vec!["DAY_START"]);
        assert!(*ran.borrow());
    }

    #[test]
    fn tick_turn_normalizes_plan_not_due_and_optional_jobs() {
        let dispatched = Rc::new(RefCell::new(Vec::new()));
        let ran = Rc::new(RefCell::new(false));
        let phases = FakePhases {
            fired: 1,
            bound: vec!["DAY_START".into(), "DAY_END".into(), "ACTION_POINT".into()],
            dispatched: dispatched.clone(),
        };
        let jobs = FakeJobs { fired: 0, ran: ran.clone() };
        let driver = GameTickDriver::new(&phases, &jobs, "pkg");
        let report = driver.tick_turn(
            1,
            &["DAY_END".into(), "day_start".into(), "  ".into(), "DAY_END".into()],
            TurnJobMode::PhasesOnly,
        );
        assert_eq!(report.planned_phases, vec!["DAY_END", "DAY_START"], "distinct 保首次出现序");
        assert_eq!(report.not_due_phases, vec!["ACTION_POINT"]);
        assert_eq!(report.phase.fired, 2); // 两相位各 fired=1
        assert!(!*ran.borrow(), "run_jobs=false 时不跑任务");
        assert_eq!(dispatched.borrow().len(), 2);
    }

    #[test]
    fn time_phase_key_shape() {
        assert_eq!(TimePhaseKey::of(Some(720918)), "time.720918");
        assert_eq!(TimePhaseKey::of(Some(-1)), "time.-1");
        assert_eq!(TimePhaseKey::of(None), "");
    }
}
