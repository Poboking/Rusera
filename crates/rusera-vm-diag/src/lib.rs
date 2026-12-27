//! rusera-vm-diag：运行时诊断与诊断快照（W28-L5 移植）。
//!
//! 语义锚：`core-vm/src/jvmMain/kotlin/com/rusera/port/core/diag/` 与 `.../snapshot/`。
//! - [`snapshot_codec`] ← `snapshot/RuntimeSnapshot.kt`（RTSNP1 二进制容器 + gzip + 截断）
//! - [`snapshot_diff`] ← `snapshot/RuntimeSnapshotDiff.kt`（首差定位，纯函数）
//! - [`snapshot_sections`] ← `snapshot/RuntimeSnapshotSections.kt`（采集器，注入只读面）
//! - [`error_report_upload`] ← `diag/ErrorReportUpload.kt`（上报端点纯判定）
//! - [`page_trail`] ← `diag/PageFunctionTrail.kt`（进帧函数下标环形流水）
//! - [`runtime_diagnostics`] ← `diag/RuntimeDiagnostics.kt`（有界诊断总线 + JSONL + 摘要）
//! - [`error_report`] ← `diag/ErrorReport.kt`（报告纯渲染 + 文件名 + 文件读留痕）
//!
//! 未移植（JVM 强耦合，见交付覆盖表）：`ProgramDiagnostics.kt`（java.lang.reflect + AST 深耦合）、
//! `LiveSetCensus.kt`（JVM 反射内存普查）、`LockWatch.kt`（JVM 锁插桩/线程槽）。
//! 纯核心层：不碰网络/文件系统/Android API；IO 与宿主采集由调用方注入。
//!
//! # 接线状态（冻结，L29-P3-1）
//! 截至本轮审计，本 crate 在 crates/ 内**没有生产下游**（仅自身单测消费）；快照采集/差异/上报
//! 判定均未被会话壳实际调用。行为以本 crate 单测与 Kotlin 权威文件为准，API 冻结至宿主接线轮，
//! 接线时须补真实 `SectionFaces`/诊断总线调用链验证。

pub mod error_report;
pub mod error_report_upload;
pub mod page_trail;
pub mod runtime_diagnostics;
pub mod snapshot_codec;
pub mod snapshot_diff;
pub mod snapshot_sections;

pub use error_report::{ErrorReport, FileReadAttempt, FileReadTrail};
pub use error_report_upload::ErrorReportUpload;
pub use page_trail::PageFunctionTrail;
pub use runtime_diagnostics::{
    diagnostic_summaries_of, DiagnosticDomain, DiagnosticOutcome, DiagnosticRecord,
    DiagnosticSummary, RuntimeDiagnostics,
};
pub use snapshot_codec::{
    Snapshot, SnapshotError, SnapshotHeader, SnapshotSection, SnapshotValue, RuntimeSnapshot,
    RuntimeSnapshotAutoDump,
};
pub use snapshot_diff::{RuntimeSnapshotDiff, SnapshotDivergence, SnapshotDiffResult};
pub use snapshot_sections::{RuntimeSnapshotSections, SectionFaces};
