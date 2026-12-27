//! 更新清单数据模型。
//!
//! 语义锚：`core-vm/src/jvmMain/kotlin/com/rusera/port/core/update/UpdateManifest.kt`
//! （`Artifact` :109、`ApkChannel` :116、`ApkPatch` :135、`AssetsChannel` :141、
//! `ModPatchChannel` :153、`UpdateInfo` :171）与 `UpdatePolicy.kt`（`DataArtifactKind` :793、
//! `MirrorHealth` :813）。

/// 一个可下载文件：名字 + 声明字节数 + 声明摘要（三者缺一不可，由解析器保证）。
/// 锚 `UpdateManifest.kt:109-113`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Artifact {
    pub file_name: String,
    pub size_bytes: i64,
    pub sha256_hex: String,
}

impl Artifact {
    pub fn new(file_name: impl Into<String>, size_bytes: i64, sha256_hex: impl Into<String>) -> Self {
        Self {
            file_name: file_name.into(),
            size_bytes,
            sha256_hex: sha256_hex.into(),
        }
    }
}

/// APK 通道：整包换版本。锚 `UpdateManifest.kt:116-120`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApkChannel {
    pub version_code: i64,
    pub version_name: String,
    pub artifact: Artifact,
}

/// 整包通道的代码补丁包（`apk-patch-*`）。锚 `UpdateManifest.kt:135-138`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApkPatch {
    pub artifact: Artifact,
    pub min_version_code: i64,
}

/// 数据通道：只换游戏根下的产物与语料，不动 dex。锚 `UpdateManifest.kt:141-144`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetsChannel {
    pub version: i64,
    pub artifact: Artifact,
}

/// 官方 mod 修复补丁通道（`modpatch-<pkg>-*`）。锚 `UpdateManifest.kt:153-157`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModPatchChannel {
    pub package_id: String,
    pub version: i64,
    pub artifact: Artifact,
}

/// 一份合法清单的读数。锚 `UpdateManifest.kt:171-251`。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdateInfo {
    pub format: i32,
    pub generated: String,
    pub note: String,
    pub apk: Option<ApkChannel>,
    pub assets: Option<AssetsChannel>,
    pub mirrors: Vec<String>,
    pub warnings: Vec<String>,
    pub assets_full: Option<Artifact>,
    pub assets_delta: Option<Artifact>,
    pub assets_base_version: i64,
    pub apk_cert_sha256: String,
    pub apk_patch: Option<ApkPatch>,
    pub rollout_percentage: i32,
    pub manifest_signature: String,
    pub sig_alg: String,
    pub sig_key_id: String,
    pub min_supported_version: i64,
    pub assets_block_delta: Option<Artifact>,
    pub mod_patches: Vec<ModPatchChannel>,
}

/// `UpdatePolicy.data_artifact_kind` 的读数：这一版数据通道实际会下哪一档。
/// 锚 `UpdatePolicy.kt:793-805`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataArtifactKind {
    /// 块级差量包。
    BlockDelta,
    /// 文件级差量包。
    FileDelta,
    /// 全量数据包。
    Full,
    /// 数据通道不成立。
    None,
}

/// 一条内置源的镜像健康度（core 层纯数据，app 侧负责持久化与写回）。
/// 锚 `UpdatePolicy.kt:813-816`。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MirrorHealth {
    pub consecutive_failures: i32,
    pub last_success_millis: i64,
}
