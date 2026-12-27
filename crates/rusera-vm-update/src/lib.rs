//! rusera-vm-update：侧载更新通道的纯 JVM 语义层（W28-L5 移植）。
//!
//! 语义锚：`core-vm/src/jvmMain/kotlin/com/rusera/port/core/update/`
//! - [`policy`] ← `UpdatePolicy.kt`（镜像序/文件名/摘要/版本/空间/差量选件/灰度/健康度）
//! - [`model`] ← `UpdateManifest.kt` 数据模型（Artifact/UpdateInfo/各通道）
//! - [`manifest`] ← `UpdateManifest.kt`（清单文本解析，消费侧宽容）
//! - [`block_delta`] ← `BlockDeltaManifest.kt`（块级差量可选组）
//! - [`signature`] ← `ManifestSignature.kt`（RSA-2048 SHA256withRSA 清单本体验签）
//! - [`decision`] ← `UpdateCheckDecision.kt`（UPDATECHECK 0–5 决策表 + 宿主缝）
//! - [`telemetry`] ← `UpdateTelemetry.kt`（漏斗遥测基座；解析用 serde_json、编码保 Kotlin 键序）
//!
//! 纯核心层：不碰网络/文件系统/Android API；HTTP、下载、持久化、弹框由宿主注入。
//!
//! # 接线状态（冻结，L29-P3-1）
//! 截至本轮审计，本 crate 在 crates/ 内**没有生产下游**（仅自身单测消费）。语义按 Kotlin 权威
//! 移植并经单测/正例验签向量验证，但不应被误认为已接入更新管线；接入方须在宿主侧显式调用
//! [`signature::verify`]、[`decision`] 与 [`telemetry`]，并补充真实调用链对拍。API 冻结至接线轮。

pub mod block_delta;
pub mod decision;
pub mod manifest;
pub mod model;
pub mod policy;
pub mod signature;
pub mod telemetry;

/// Kotlin/JVM `String.length` 口径：UTF-16 code unit 数（BMP 1、增补标量 2）。
#[inline]
pub(crate) fn text_units(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

pub use block_delta::{BlockDeltaManifest, BlockDeltaRead};
pub use decision::{
    ask_message, after_fetch, decide as update_check_decide, precheck, FetchOutcome, Precheck,
    RemoteInfo, UpdateCheckHost, ASK_TITLE, RESULT_DECLINED, RESULT_ERROR, RESULT_FORBIDDEN,
    RESULT_NO_NETWORK, RESULT_OPENED, RESULT_UP_TO_DATE,
};
pub use manifest::{ManifestRead, UpdateManifest};
pub use model::{
    ApkChannel, ApkPatch, Artifact, AssetsChannel, DataArtifactKind, MirrorHealth, ModPatchChannel,
    UpdateInfo,
};
pub use policy::UpdatePolicy;
pub use signature::Verdict;
pub use telemetry::{UpdateTelemetry, UpdateTelemetryEvent, UpdateTelemetryStorage};
