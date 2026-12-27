//! Legacy mod asset compatibility boundary (K8a / M5a).
//!
//! Pure-Rust readers, writers and migration helpers for the mod formats that
//! predate or sit beside the Rust kernel:
//!
//! - `MST1` mod storage sections (`ModStorageSection.kt`), v1/v2 readers;
//! - `DS2R` v2 decision state (`DecisionStateCodec.kt`);
//! - `JS4R` v2 scheduler state (`JobSchedulerStateCodec.kt`);
//! - `RUSERD01` durable interaction checkpoints (`DurableInteractionRuntime.kt`);
//! - `.rt2` sidecar save bundles (`SidecarSaveBundle.kt`).
//!
//! This crate is the boundary layer only. It never executes ERB, never hosts
//! a mod runtime and never touches the kernel. All decoders are fail-closed
//! and return structured errors instead of panicking.

#![forbid(unsafe_code)]

pub mod binary;
pub mod decision;
pub mod durable;
pub mod entity_ref;
pub mod error;
pub mod job;
pub mod mst1;
pub mod sidecar;
pub mod utf16;
mod util;

// ===== mod 领域模块：派发/事件/依赖/预算/日志/权限/登记表/时序/版本闸/调度/钩子 =====
pub mod com_dispatch_trigger;
pub mod event_dispatch_registry;
pub mod dependency_plan;
pub mod handler_budget;
pub mod log_buffer;
pub mod permissions;
pub mod strings_registry;
pub mod timing_ledger;
pub mod version_gate;
pub mod turn_phase_clock;
pub mod tick_driver;
pub mod scoped_write_gate;
pub mod service_registry;
pub mod scheduler;
pub mod hook_pipeline;

pub mod witness_frame;
pub mod lexicon_registry;
pub mod milestone_registry;

// 外部旧波次路径兼容别名；crate 内与新增调用一律使用上述领域模块名。
pub use dependency_plan as w25_l5_mod_dependency_plan;
pub use scheduler as w25_l5_game_scheduler;
pub use tick_driver as w25_l5_game_tick_driver;
pub use witness_frame as w26_l5_witness_frame;
pub use lexicon_registry as w26_l5_lexicon_registry;
pub use milestone_registry as w26_l5_milestone_registry;
pub use com_dispatch_trigger as w25_l5_com_dispatch_trigger;
pub use event_dispatch_registry as w25_l5_event_dispatch_registry;
pub use handler_budget as w25_l5_mod_handler_budget;
pub use hook_pipeline as w25_l5_hook_pipeline;
pub use log_buffer as w25_l5_mod_log_buffer;
pub use permissions as w25_l5_mod_permission;
pub use scoped_write_gate as w25_l5_mod_scoped_write_gate;
pub use service_registry as w25_l5_mod_service_registry;
pub use strings_registry as w25_l5_mod_strings_registry;
pub use timing_ledger as w25_l5_mod_timing_ledger;
pub use turn_phase_clock as w25_l5_turn_phase_clock;
pub use version_gate as w25_l5_mod_version_gate;

pub use entity_ref::{
    decode_declarations, encode_declarations, EntityRefDeclaration, EntityRefScope,
};
pub use error::{ErrorKind, ModCompatError};
pub use handler_budget::{ModHandlerBudget, DEFAULT_THRESHOLD_NANOS, REASON_SLOW};
pub use log_buffer::{ModLogBuffer, MOD_LOG_BUFFER_CAPACITY};
pub use permissions::{DeclaredPermissions, ModPermission};
pub use turn_phase_clock::{builtin_phases, TurnPhaseClock};
pub use version_gate::ModInstallFailure;
pub use com_dispatch_trigger::ComDispatchTrigger;
pub use event_dispatch_registry::{
    EventBucket, EventDispatchError, EventDispatchRegistry, EventRegistration,
};
pub use dependency_plan::{
    plan_mod_install, InstalledEntry, ModDependencyFailure, ModDependencyInput, ModInstallPlan,
    ModRejection,
};
pub use strings_registry::{ModStringsRegistry, DEFAULT_MOD_LANGUAGE};
pub use timing_ledger::{ModTimingLedger, ModTimingSample};
pub use tick_driver::{
    GameTickDriver, GameTickReport, GameTime, JobRunReport, PhaseDispatchReport, PhaseDispatcher,
    JobRunner, TickDiagnostics, TickTimer, TimePhaseKey, TurnJobMode,
};
pub use scoped_write_gate::{
    ModScopedWrite, ModScopedWriteError, ModScopedWriteGate, VarDefSnapshot, WriteGrantDeclaration,
};
pub use service_registry::{
    FailClosedServices, ModServiceRegistry, ModServiceRegistryImpl, PackageServiceRegistry,
    ServiceEntry, ServiceRegistryError,
};
pub use scheduler::{
    CatchUpTruncation, DiagDomain, DiagOutcome, DiagRecord, GameJobScheduler, JobCatchUp,
    JobContext, JobDecl, JobRegistration, JobRunFailure, JobRunSummary, JobSlot, JobTemplateDecl,
    JobTemplateSlot, PhaseContext, PhaseDecl, PhaseRegistration, PhaseRegistry, PhaseRunReport,
    PhaseFailure, RuntimeJobInstance, SchedulerDiag, SchedulerError, SchedulerSnapshot,
};
pub use hook_pipeline::{
    DeclaredHook, HookContext, HookDiagnostics, HookDiagOutcome, HookDiagRecord, HookError,
    HookFailure, HookOutcome, HookPhase, HookRegistration, HookRegistrationView, HookResult,
    HookSlot, ModCallArg, ModValue, SelectorClaim,
};
pub use witness_frame::{
    WitnessFrame, WitnessFrameReader, WitnessLayout, WitnessMember,
    WitnessStoreReader, DEFAULT_MAX_MEMBERS,
};
pub use lexicon_registry::{LexiconEntry, LexiconError, LexiconRegistry, LexiconRng};
pub use milestone_registry::{
    MilestoneApiAdapter, MilestoneHandler, MilestoneHost, MilestoneRegistry,
};
