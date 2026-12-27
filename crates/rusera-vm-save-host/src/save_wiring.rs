//! Kotlin→Rust 移植：`save/SaveWiring.kt`、`save/SidecarSaveWiring.kt`、`save/GlobalSidecarSaveWiring.kt`
//! （会话级存档接线参数 + 侧车宿主端口 + aux 槽装配）。
//!
//! 三者在 Kotlin 都挂 `VariableStore.aux`（`save.wiring` / `save.sidecar` / `save.global.sidecar`），
//! 装配点唯一在 app 装配链、消费点在语句/函数层现读。Rust 侧 `rusera-vm-store` 已提供真实
//! [`AuxSlotMap`]（`VariableStore.aux`），本模块直接经它 `of`/`install`，不造空 trait。
//!
//! 与 Kotlin 的差异（注入缝，非桩）：
//! - `SidecarStoragePort`/`GlobalSidecarStoragePort` 是宿主（app 装配侧）实现的真实端口 trait：
//!   core 只负责配对事务、绑定校验时机、缺失/损坏 fail-closed 警告；分片从哪来、恢复后交还谁由宿主回答；
//! - `csv_plan` 现为强类型 [`ModCsvInjectionPlan`]（rusera-vm-vars 变量域计划，W28-L5r4 接入）；
//!   `ModCsvValueBag` 值袋在 `crate::mod_save`（R2CV 段），`SidecarRestoreResult.csv_payload`
//!   仍以原始 CSV 字节承载（宿主解码），不伪造类型；
//! - `transactionRoot` 为相对游戏根的 String（与 `NioSaveTransactionIo` 同根）。
//!
//! ## 工作区接线状态（2026-12-27 全仓 rg）
//!
//! `SaveWiring::install`、`SidecarSaveWiring::install`、`GlobalSidecarSaveWiring::install`
//! 除本模块单测外无生产调用者；宿主装配须在会话启动时把配置/侧车 port 装入
//! `VariableStore.aux`，否则消费点 `::of(&aux)` 返回 `None` 并走调用方缺省路径。
//! - `SaveWiring`：由 app/session 装配根在加载 `emuera.config` 与 `GAMEBASE.CSV` 后调用
//!   `SaveWiring::install(&mut store.aux, config, save_data_nos, em_sets, script_version_defined)`；
//!   save 语句/读档门控调用方现读 `SaveWiring::of(&store.aux)`，不要各自复制配置。
//! - `SidecarSaveWiring`：宿主实现 `SidecarStoragePort`（含 `capture_chunks`/`capture_rt2_bytes`/
//!   `restore_rt2`），装入 `store.aux`；需要 CSV 关键字查询时成对设置
//!   `with_csv_keyword_index` 与 `with_csv_keyword_fingerprint`。
//! - `GlobalSidecarSaveWiring`：宿主实现 `GlobalSidecarStoragePort`（global 全局档同族）。
//!
//! 锚点：`SaveWiring.kt:36`、`SidecarSaveWiring.kt:112`、`GlobalSidecarSaveWiring.kt:85`、
//! `SidecarSaveWiring.kt:167`（PendingOrphanGc）。

use rusera_vm_store::{AuxSlotError, AuxSlotMap};
use rusera_vm_vars::ModCsvInjectionPlan;

use crate::error::SaveError;
use crate::mod_save::PackageChunk;
use crate::sidecar::SidecarBinding;
use crate::em_save_sets::EmSaveSets;
use crate::fs_global::SaveConfig;

/// 装配冲突：aux 槽类型不符，或重复安装时后到参数与已装接线不一致。
///
/// 重复安装只在全部可比较参数一致时保持幂等；不一致时显式报错并保留先装对象，
/// 不再把后到的 `SAVENOS`/段集/事务根等参数静默丢掉。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WiringInstallError {
    Slot(AuxSlotError),
    ParameterConflict { slot: &'static str, field: &'static str },
}

impl std::fmt::Display for WiringInstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Slot(error) => error.fmt(f),
            Self::ParameterConflict { slot, field } => write!(
                f,
                "存档接线 `{slot}` 已装配，重复安装的 `{field}` 与先装值不一致"
            ),
        }
    }
}

impl std::error::Error for WiringInstallError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Slot(error) => Some(error),
            Self::ParameterConflict { .. } => None,
        }
    }
}

impl From<AuxSlotError> for WiringInstallError {
    fn from(error: AuxSlotError) -> Self {
        Self::Slot(error)
    }
}

// ===== SaveWiring（落盘策略 + SAVENOS 读数） =====

/// 一会话一份的存档接线参数（`SaveWiring.kt:36`）。
#[derive(Debug, Clone)]
pub struct SaveWiring {
    /// 落盘策略（二进制/压缩/sav 子目录/文本行尾与编码）；Rust 侧对应 `fs_global::SaveConfig`。
    pub config: SaveConfig,
    /// `Config.SaveDataNos` 生效值（夹取 20..80）。
    pub save_data_nos: i32,
    /// Map/Xml/DT 扩展段名字表；缺省 `EmSaveSets::EMPTY`。
    pub em_sets: EmSaveSets,
    /// `GameBase.ScriptVersionDefined` 宿主级覆盖；`None` = 不覆盖、由版本闸退级。
    pub script_version_defined: Option<bool>,
}

impl SaveWiring {
    /// aux 槽名（`SaveWiring.kt:67`）。
    pub const AUX_SLOT: &'static str = "save.wiring";

    pub fn new(
        config: SaveConfig,
        save_data_nos: i32,
        em_sets: EmSaveSets,
        script_version_defined: Option<bool>,
    ) -> Self {
        Self {
            config,
            save_data_nos,
            em_sets,
            script_version_defined,
        }
    }

    /// 现读；未装配返回 `None`（`SaveWiring.kt:70`）。
    pub fn of(aux: &AuxSlotMap) -> Option<&SaveWiring> {
        aux.peek(Self::AUX_SLOT)
    }

    /// 装配（只建一次；重复调用保留先装的那份，`SaveWiring.kt:82`）。
    /// 重复调用参数相同则幂等成功；任一参数不同返回
    /// [`WiringInstallError::ParameterConflict`] 且不改动先装接线。
    pub fn install(
        aux: &mut AuxSlotMap,
        config: SaveConfig,
        save_data_nos: i32,
        em_sets: EmSaveSets,
        script_version_defined: Option<bool>,
    ) -> Result<&mut SaveWiring, WiringInstallError> {
        if let Some(existing) = aux.peek::<SaveWiring>(Self::AUX_SLOT) {
            let conflict = if existing.config != config {
                Some("config")
            } else if existing.save_data_nos != save_data_nos {
                Some("save_data_nos")
            } else if existing.em_sets != em_sets {
                Some("em_sets")
            } else if existing.script_version_defined != script_version_defined {
                Some("script_version_defined")
            } else {
                None
            };
            if let Some(field) = conflict {
                return Err(WiringInstallError::ParameterConflict {
                    slot: Self::AUX_SLOT,
                    field,
                });
            }
        }
        aux.slot_or_init(Self::AUX_SLOT, || {
            SaveWiring::new(config, save_data_nos, em_sets, script_version_defined)
        })
        .map_err(WiringInstallError::from)
    }
}

// ===== 侧车分片分组 / 恢复读数 =====

/// 一次槽档抓取的分片分组：激活分片（重新抓取）与孤儿分片（逐字节透传）（`SidecarSaveWiring.kt:17`）。
#[derive(Debug, Clone, Default)]
pub struct SidecarChunkGroups {
    pub active_chunks: Vec<PackageChunk>,
    pub orphan_chunks: Vec<PackageChunk>,
}

/// 一次 `.rt2` 恢复的读数（`SidecarSaveWiring.kt:29`）。
#[derive(Debug, Clone)]
pub struct SidecarRestoreResult {
    /// `true` = 绑定吻合且分段已交还宿主；`false` = 绑定失配/容器损坏/恢复中途失败。
    pub applied: bool,
    /// 已激活包的 Mod CSV 注入值原始字节（未激活包片原样透传，不在此列）。
    pub csv_payload: Vec<u8>,
    /// `true` = 端口已在同一 prepare/commit 内应用 CSV，FileSystemOps 不再二次写入。
    pub csv_applied: bool,
}

impl SidecarRestoreResult {
    pub fn not_applied() -> Self {
        Self {
            applied: false,
            csv_payload: Vec::new(),
            csv_applied: false,
        }
    }
}

/// mod 存储侧车的宿主端口（`SidecarSaveWiring.kt:48`）。宿主（app 装配侧）实现。
pub trait SidecarStoragePort: Send {
    /// 抓取本槽 mod 分片组（激活 + 孤儿）；`csv` 为本轮 Mod CSV 注入值原始字节（空 = 短路口径）。
    fn capture_chunks(&self, csv: &[u8]) -> SidecarChunkGroups;

    /// 抓取 `.rt2` 容器字节（宿主内部经 SaveService.captureBundle + SidecarSaveBundle.encode）。
    fn capture_rt2_bytes(
        &self,
        binding: SidecarBinding,
        active_chunks: &[PackageChunk],
        orphan_chunks: &[PackageChunk],
    ) -> Result<Vec<u8>, SaveError>;

    /// 读档恢复：解码 → SaveService.restoreBundle → 分段交还宿主；失败须经 [`SidecarStoragePort::warn`] 留痕。
    fn restore_rt2(&self, bytes: &[u8], binding: SidecarBinding) -> SidecarRestoreResult;

    /// 警告面（fail-closed 出口）：.rt2 缺失/损坏/绑定失配时留痕，不静默丢。
    fn warn(&self, message: &str);
}

/// 显式跨设备恢复能力（`SidecarSaveWiring.kt:85`）；同设备恢复仍走严格冲突路径。
pub trait CrossDeviceSidecarStoragePort: SidecarStoragePort {
    fn restore_rt2_cross_device(
        &self,
        bytes: &[u8],
        binding: SidecarBinding,
        cross_device: bool,
    ) -> SidecarRestoreResult;
}

/// global.rt2 侧车宿主端口（`GlobalSidecarSaveWiring.kt:25`）。
pub trait GlobalSidecarStoragePort: Send {
    /// 抓取 global.rt2 的 mod GLOBAL 分片组（激活 + 孤儿）。
    fn capture_global_chunks(&self) -> SidecarChunkGroups;

    /// 抓取 global.rt2 容器字节（宿主经 SaveService.captureGlobalBundle + encode）。
    fn capture_global_rt2_bytes(
        &self,
        binding: SidecarBinding,
        active_chunks: &[PackageChunk],
        orphan_chunks: &[PackageChunk],
    ) -> Result<Vec<u8>, SaveError>;

    /// LOADGLOBAL 恢复：绑定校验 + global 形状闸 → 分片交还；`true` = Applied。
    fn restore_global_rt2(&self, bytes: &[u8], binding: SidecarBinding) -> bool;

    fn warn(&self, message: &str);
}

// ===== SidecarSaveWiring（槽档接线参数） =====

/// 槽档侧车接线的会话级参数（`SidecarSaveWiring.kt:112`）。
///
/// # 重复安装 / opaque 句柄约束
///
/// `port` 与 `csv_keyword_index` 是 trait object / 闭包，Rust 无稳定值等价比较。
/// 同一 `AUX_SLOT` 只应由唯一装配根安装一次；需要替换宿主 port 或回调时，先调用
/// [`SidecarSaveWiring::uninstall`] 再安装新接线。重复安装时先装对象保留，全部可比较字段
/// 必须一致；宿主可经 [`SidecarSaveWiring::with_port_fingerprint`] 与
/// [`SidecarSaveWiring::with_csv_keyword_fingerprint`] 附稳定指纹，指纹会参与严格比较
/// （`Some` 与 `None` 也不等价），用于捕获同根但宿主实现漂移。
pub struct SidecarSaveWiring {
    pub port: Box<dyn SidecarStoragePort>,
    /// 配对事务（journal/.part/.bak/目标）磁盘根；生产 = 游戏根。
    pub transaction_root: String,
    /// Mod 注入 CSV 位计划（rusera-vm-vars 强类型）；`None` = 不采集。
    pub csv_plan: Option<ModCsvInjectionPlan>,
    /// 存档期关键字 → 当下注册表下标的查询面；`None` = 不接。
    pub csv_keyword_index: Option<Box<dyn Fn(&str, &str) -> Option<i32> + Send + Sync>>,
    /// 宿主 port 实现的可选稳定指纹；重复安装按 `Option<String>` 严格比较。
    pub port_fingerprint: Option<String>,
    /// 关键字查询闭包的可选稳定指纹；重复安装按 `Option<String>` 严格比较。
    pub csv_keyword_index_fingerprint: Option<String>,
}

impl SidecarSaveWiring {
    pub const AUX_SLOT: &'static str = "save.sidecar";
    /// 延后孤儿 GC 的 aux 槽名（`SidecarSaveWiring.kt:129`）。
    pub const PENDING_GC_SLOT: &'static str = "save.sidecar.gc.pending";

    pub fn new(port: Box<dyn SidecarStoragePort>, transaction_root: impl Into<String>) -> Self {
        Self {
            port,
            transaction_root: transaction_root.into(),
            csv_plan: None,
            csv_keyword_index: None,
            port_fingerprint: None,
            csv_keyword_index_fingerprint: None,
        }
    }

    /// 为 opaque 宿主 port 附稳定指纹（例如 `"desktop-store/v1"`）；同会话重复安装须一致。
    pub fn with_port_fingerprint(mut self, fingerprint: impl Into<String>) -> Self {
        self.port_fingerprint = Some(fingerprint.into());
        self
    }

    /// 为关键字查询闭包附稳定指纹；与 `with_csv_keyword_index` 成对设置。
    pub fn with_csv_keyword_fingerprint(mut self, fingerprint: impl Into<String>) -> Self {
        self.csv_keyword_index_fingerprint = Some(fingerprint.into());
        self
    }

    pub fn with_csv_plan(mut self, plan: ModCsvInjectionPlan) -> Self {
        self.csv_plan = Some(plan);
        self
    }

    pub fn with_csv_keyword_index(
        mut self,
        index: Box<dyn Fn(&str, &str) -> Option<i32> + Send + Sync>,
    ) -> Self {
        self.csv_keyword_index = Some(index);
        self
    }

    /// 现读；未装配返回 `None`（`SidecarSaveWiring.kt:132`）。
    pub fn of(aux: &AuxSlotMap) -> Option<&SidecarSaveWiring> {
        aux.peek(Self::AUX_SLOT)
    }

    /// 显式卸载当前侧车接线，供宿主在同一会话替换 opaque port/闭包后重新安装。
    pub fn uninstall(aux: &mut AuxSlotMap) -> bool {
        aux.remove(Self::AUX_SLOT).is_some()
    }

    /// 登记一条一次性孤儿 GC 待办（`SidecarSaveWiring.kt:142`）；install 成功后整表执行一次并清空。
    pub fn defer_orphan_gc(
        aux: &mut AuxSlotMap,
        action: impl FnOnce() + Send + 'static,
    ) -> Result<(), AuxSlotError> {
        aux.slot_or_init(Self::PENDING_GC_SLOT, PendingOrphanGc::default)?
            .actions
            .push(Box::new(action));
        Ok(())
    }

    /// 装配（只建一次；重复调用保留先装份）。装配成功后把 defer 登记的待办执行一遍（仅一次）。
    /// 重复安装的事务根/CSV 计划/关键字查询面存在性/可选指纹必须与先装值一致，否则显式冲突。
    /// opaque `port` 与闭包对象本体无法逐值比较；同槽替换须先 [`Self::uninstall`]。
    pub fn install(
        aux: &mut AuxSlotMap,
        wiring: SidecarSaveWiring,
    ) -> Result<&mut SidecarSaveWiring, WiringInstallError> {
        if let Some(existing) = aux.peek::<SidecarSaveWiring>(Self::AUX_SLOT) {
            let conflict = if existing.transaction_root != wiring.transaction_root {
                Some("transaction_root")
            } else if existing.csv_plan != wiring.csv_plan {
                Some("csv_plan")
            } else if existing.csv_keyword_index.is_some()
                != wiring.csv_keyword_index.is_some()
            {
                Some("csv_keyword_index")
            } else if existing.port_fingerprint != wiring.port_fingerprint {
                Some("port_fingerprint")
            } else if existing.csv_keyword_index_fingerprint
                != wiring.csv_keyword_index_fingerprint
            {
                Some("csv_keyword_index_fingerprint")
            } else {
                None
            };
            if let Some(field) = conflict {
                return Err(WiringInstallError::ParameterConflict {
                    slot: Self::AUX_SLOT,
                    field,
                });
            }
        }
        // 先排空待办（一次性），再装接线；避免与返回的 &mut 借用冲突。
        if let Some(pending) = aux.get_mut::<PendingOrphanGc>(Self::PENDING_GC_SLOT) {
            pending.drain();
        }
        aux.slot_or_init(Self::AUX_SLOT, || wiring)
            .map_err(WiringInstallError::from)
    }

    /// 已执行延后孤儿 GC 中发生 panic 的诊断（按执行顺序保留 panic 消息）。
    /// panic 仍不阻断余下待办或装配；宿主可取走检查，避免「对齐 runCatching」变成无痕吞错。
    pub fn pending_orphan_gc_panics(aux: &AuxSlotMap) -> Vec<String> {
        aux.peek::<PendingOrphanGc>(Self::PENDING_GC_SLOT)
            .map(|pending| pending.panics.clone())
            .unwrap_or_default()
    }
}

/// 延后孤儿 GC 待办表（`SidecarSaveWiring.kt:167`）；一次性语义 = drain 后置空，再调即 no-op。
#[derive(Default)]
struct PendingOrphanGc {
    actions: Vec<Box<dyn FnOnce() + Send>>,
    panics: Vec<String>,
}

impl PendingOrphanGc {
    fn drain(&mut self) {
        let actions = std::mem::take(&mut self.actions);
        for (index, action) in actions.into_iter().enumerate() {
            // 对齐 Kotlin runCatching：单条待办 panic 不阻断其余待办与装配。
            if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(action)) {
                let message = if let Some(text) = payload.downcast_ref::<&str>() {
                    (*text).to_string()
                } else if let Some(text) = payload.downcast_ref::<String>() {
                    text.clone()
                } else {
                    "<non-string panic payload>".to_string()
                };
                self.panics.push(format!("deferred orphan GC action #{index} panicked: {message}"));
            }
        }
    }
}

// ===== GlobalSidecarSaveWiring（global.rt2 接线参数） =====

/// global.rt2 侧车接线的会话级参数（`GlobalSidecarSaveWiring.kt:85`）。
///
/// opaque `port` 的重复安装规则同 [`SidecarSaveWiring`]：先装保留、可比较参数必须一致，
/// 可选指纹用于识别宿主实现漂移；替换前先调用 [`GlobalSidecarSaveWiring::uninstall`]。
pub struct GlobalSidecarSaveWiring {
    pub port: Box<dyn GlobalSidecarStoragePort>,
    pub transaction_root: String,
    /// 宿主 port 实现的可选稳定指纹；重复安装按 `Option<String>` 严格比较。
    pub port_fingerprint: Option<String>,
}

impl GlobalSidecarSaveWiring {
    pub const AUX_SLOT: &'static str = "save.global.sidecar";

    pub fn new(port: Box<dyn GlobalSidecarStoragePort>, transaction_root: impl Into<String>) -> Self {
        Self {
            port,
            transaction_root: transaction_root.into(),
            port_fingerprint: None,
        }
    }

    /// 为 opaque 宿主 port 附稳定指纹；同会话重复安装须一致。
    pub fn with_port_fingerprint(mut self, fingerprint: impl Into<String>) -> Self {
        self.port_fingerprint = Some(fingerprint.into());
        self
    }

    pub fn of(aux: &AuxSlotMap) -> Option<&GlobalSidecarSaveWiring> {
        aux.peek(Self::AUX_SLOT)
    }

    /// 显式卸载当前 global 侧车接线，供同一会话替换 opaque port 后重新安装。
    pub fn uninstall(aux: &mut AuxSlotMap) -> bool {
        aux.remove(Self::AUX_SLOT).is_some()
    }

    /// 装配（只建一次；重复调用保留先装份，`GlobalSidecarSaveWiring.kt:99`）。
    pub fn install(
        aux: &mut AuxSlotMap,
        wiring: GlobalSidecarSaveWiring,
    ) -> Result<&mut GlobalSidecarSaveWiring, WiringInstallError> {
        if let Some(existing) = aux.peek::<GlobalSidecarSaveWiring>(Self::AUX_SLOT) {
            let conflict = if existing.transaction_root != wiring.transaction_root {
                Some("transaction_root")
            } else if existing.port_fingerprint != wiring.port_fingerprint {
                Some("port_fingerprint")
            } else {
                None
            };
            if let Some(field) = conflict {
                return Err(WiringInstallError::ParameterConflict {
                    slot: Self::AUX_SLOT,
                    field,
                });
            }
        }
        aux.slot_or_init(Self::AUX_SLOT, || wiring)
            .map_err(WiringInstallError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn test_config() -> SaveConfig {
        SaveConfig {
            use_save_folder: false,
            system_save_in_binary: true,
            compress_save_data: false,
            save_data_nos: 20,
        }
    }

    #[test]
    fn save_wiring_install_is_idempotent() {
        let mut aux = AuxSlotMap::new();
        SaveWiring::install(&mut aux, test_config(), 20, EmSaveSets::EMPTY, None).unwrap();
        assert_eq!(SaveWiring::of(&aux).unwrap().save_data_nos, 20);
        // 完全相同参数重复安装保持幂等。
        SaveWiring::install(&mut aux, test_config(), 20, EmSaveSets::EMPTY, None).unwrap();
        assert_eq!(SaveWiring::of(&aux).unwrap().save_data_nos, 20);
        assert_eq!(SaveWiring::of(&aux).unwrap().script_version_defined, None);

        // 后到参数不同必须显式报冲突，且不覆盖先装接线。
        let error =
            SaveWiring::install(&mut aux, test_config(), 80, EmSaveSets::EMPTY, Some(true))
                .unwrap_err();
        assert_eq!(
            error,
            WiringInstallError::ParameterConflict {
                slot: SaveWiring::AUX_SLOT,
                field: "save_data_nos",
            }
        );
        assert_eq!(SaveWiring::of(&aux).unwrap().save_data_nos, 20);
        assert_eq!(SaveWiring::of(&aux).unwrap().script_version_defined, None);

        let mut other_config = test_config();
        other_config.compress_save_data = true;
        let error = SaveWiring::install(
            &mut aux,
            other_config,
            20,
            EmSaveSets::EMPTY,
            None,
        )
        .unwrap_err();
        assert_eq!(
            error,
            WiringInstallError::ParameterConflict {
                slot: SaveWiring::AUX_SLOT,
                field: "config",
            }
        );
        assert_eq!(SaveWiring::of(&aux).unwrap().save_data_nos, 20);
    }

    struct FakeSidecarPort;
    impl SidecarStoragePort for FakeSidecarPort {
        fn capture_chunks(&self, _csv: &[u8]) -> SidecarChunkGroups {
            SidecarChunkGroups::default()
        }
        fn capture_rt2_bytes(
            &self,
            _binding: SidecarBinding,
            _active: &[PackageChunk],
            _orphan: &[PackageChunk],
        ) -> Result<Vec<u8>, SaveError> {
            Ok(Vec::new())
        }
        fn restore_rt2(&self, _bytes: &[u8], _binding: SidecarBinding) -> SidecarRestoreResult {
            SidecarRestoreResult::not_applied()
        }
        fn warn(&self, _message: &str) {}
    }

    struct FakeGlobalPort;
    impl GlobalSidecarStoragePort for FakeGlobalPort {
        fn capture_global_chunks(&self) -> SidecarChunkGroups {
            SidecarChunkGroups::default()
        }
        fn capture_global_rt2_bytes(
            &self,
            _binding: SidecarBinding,
            _active: &[PackageChunk],
            _orphan: &[PackageChunk],
        ) -> Result<Vec<u8>, SaveError> {
            Ok(Vec::new())
        }
        fn restore_global_rt2(&self, _bytes: &[u8], _binding: SidecarBinding) -> bool {
            false
        }
        fn warn(&self, _message: &str) {}
    }

    #[test]
    fn sidecar_deferred_gc_drains_once_on_install() {
        let mut aux = AuxSlotMap::new();
        let hits = Arc::new(AtomicUsize::new(0));
        let h1 = hits.clone();
        SidecarSaveWiring::defer_orphan_gc(&mut aux, move || {
            h1.fetch_add(1, Ordering::SeqCst);
        }).unwrap();
        let h2 = hits.clone();
        SidecarSaveWiring::defer_orphan_gc(&mut aux, move || {
            h2.fetch_add(1, Ordering::SeqCst);
        }).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        let wiring = SidecarSaveWiring::new(Box::new(FakeSidecarPort), "save-root");
        SidecarSaveWiring::install(&mut aux, wiring).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert!(SidecarSaveWiring::of(&aux).is_some());

        // 第二次 install 不再重跑已排空的待办。
        let wiring2 = SidecarSaveWiring::new(Box::new(FakeSidecarPort), "save-root");
        SidecarSaveWiring::install(&mut aux, wiring2).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn sidecar_deferred_gc_panic_is_recorded_and_does_not_block_later_actions_or_install() {
        let mut aux = AuxSlotMap::new();
        let hits = Arc::new(AtomicUsize::new(0));
        let first = hits.clone();
        SidecarSaveWiring::defer_orphan_gc(&mut aux, move || {
            first.fetch_add(1, Ordering::SeqCst);
        }).unwrap();
        SidecarSaveWiring::defer_orphan_gc(&mut aux, || panic!("orphan gc boom")).unwrap();
        let last = hits.clone();
        SidecarSaveWiring::defer_orphan_gc(&mut aux, move || {
            last.fetch_add(1, Ordering::SeqCst);
        }).unwrap();
        let wiring = SidecarSaveWiring::new(Box::new(FakeSidecarPort), "save-root");
        SidecarSaveWiring::install(&mut aux, wiring).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 2, "panic 后的待办仍执行");
        assert!(SidecarSaveWiring::of(&aux).is_some(), "诊断不得阻断装配");
        let panics = SidecarSaveWiring::pending_orphan_gc_panics(&aux);
        assert_eq!(panics.len(), 1, "{panics:?}");
        assert!(panics[0].contains("#1") && panics[0].contains("orphan gc boom"), "{panics:?}");
        // 一次性排空：再次 install 不重复动作也不重复记 panic。
        let wiring2 = SidecarSaveWiring::new(Box::new(FakeSidecarPort), "save-root");
        SidecarSaveWiring::install(&mut aux, wiring2).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(SidecarSaveWiring::pending_orphan_gc_panics(&aux), panics);
    }

    #[test]
    fn sidecar_csv_plan_is_strong_typed_slot() {
        // W28-L5r4：csv_plan 从 Box<dyn Any> 不透明槽换成 rusera-vm-vars 强类型计划。
        let wiring = SidecarSaveWiring::new(Box::new(FakeSidecarPort), "root")
            .with_csv_plan(ModCsvInjectionPlan::default());
        let plan = wiring.csv_plan.expect("csv_plan 已装配");
        assert!(plan.is_empty());
    }

    #[test]
    fn global_sidecar_install_and_of() {
        let mut aux = AuxSlotMap::new();
        let wiring = GlobalSidecarSaveWiring::new(Box::new(FakeGlobalPort), "save-root");
        GlobalSidecarSaveWiring::install(&mut aux, wiring).unwrap();
        assert_eq!(GlobalSidecarSaveWiring::of(&aux).unwrap().transaction_root, "save-root");
        let conflicting = GlobalSidecarSaveWiring::new(Box::new(FakeGlobalPort), "other-root");
        let error = match GlobalSidecarSaveWiring::install(&mut aux, conflicting) {
            Err(error) => error,
            Ok(_) => panic!("different transaction root must be rejected"),
        };
        assert_eq!(
            error,
            WiringInstallError::ParameterConflict {
                slot: GlobalSidecarSaveWiring::AUX_SLOT,
                field: "transaction_root",
            }
        );
        assert_eq!(GlobalSidecarSaveWiring::of(&aux).unwrap().transaction_root, "save-root");
    }

    #[test]
    fn sidecar_install_rejects_different_transaction_root_without_losing_first() {
        let mut aux = AuxSlotMap::new();
        let first = SidecarSaveWiring::new(Box::new(FakeSidecarPort), "save-root");
        SidecarSaveWiring::install(&mut aux, first).unwrap();
        let conflicting = SidecarSaveWiring::new(Box::new(FakeSidecarPort), "other-root");
        let error = match SidecarSaveWiring::install(&mut aux, conflicting) {
            Err(error) => error,
            Ok(_) => panic!("different transaction root must be rejected"),
        };
        assert_eq!(
            error,
            WiringInstallError::ParameterConflict {
                slot: SidecarSaveWiring::AUX_SLOT,
                field: "transaction_root",
            }
        );
        assert_eq!(SidecarSaveWiring::of(&aux).unwrap().transaction_root, "save-root");
    }

    #[test]
    fn sidecar_opaque_handles_use_fingerprint_constraint_and_explicit_uninstall() {
        let mut aux = AuxSlotMap::new();
        let first = SidecarSaveWiring::new(Box::new(FakeSidecarPort), "save-root")
            .with_port_fingerprint("host-store/v1")
            .with_csv_keyword_index(Box::new(|_table, _keyword| Some(7)))
            .with_csv_keyword_fingerprint("keyword-index/v1");
        SidecarSaveWiring::install(&mut aux, first).unwrap();

        let same = SidecarSaveWiring::new(Box::new(FakeSidecarPort), "save-root")
            .with_port_fingerprint("host-store/v1")
            .with_csv_keyword_index(Box::new(|_table, _keyword| Some(7)))
            .with_csv_keyword_fingerprint("keyword-index/v1");
        SidecarSaveWiring::install(&mut aux, same).unwrap();

        let port_drift = SidecarSaveWiring::new(Box::new(FakeSidecarPort), "save-root")
            .with_port_fingerprint("host-store/v2")
            .with_csv_keyword_index(Box::new(|_table, _keyword| Some(7)))
            .with_csv_keyword_fingerprint("keyword-index/v1");
        let error = match SidecarSaveWiring::install(&mut aux, port_drift) {
            Err(error) => error,
            Ok(_) => panic!("different port fingerprint must be rejected"),
        };
        assert_eq!(
            error,
            WiringInstallError::ParameterConflict {
                slot: SidecarSaveWiring::AUX_SLOT,
                field: "port_fingerprint",
            }
        );

        let keyword_drift = SidecarSaveWiring::new(Box::new(FakeSidecarPort), "save-root")
            .with_port_fingerprint("host-store/v1")
            .with_csv_keyword_index(Box::new(|_table, _keyword| Some(8)))
            .with_csv_keyword_fingerprint("keyword-index/v2");
        let error = match SidecarSaveWiring::install(&mut aux, keyword_drift) {
            Err(error) => error,
            Ok(_) => panic!("different keyword fingerprint must be rejected"),
        };
        assert_eq!(
            error,
            WiringInstallError::ParameterConflict {
                slot: SidecarSaveWiring::AUX_SLOT,
                field: "csv_keyword_index_fingerprint",
            }
        );

        let without_fingerprint = SidecarSaveWiring::new(Box::new(FakeSidecarPort), "save-root")
            .with_csv_keyword_index(Box::new(|_table, _keyword| Some(7)))
            .with_csv_keyword_fingerprint("keyword-index/v1");
        let error = match SidecarSaveWiring::install(&mut aux, without_fingerprint) {
            Err(error) => error,
            Ok(_) => panic!("Some vs None fingerprint presence is a conflict"),
        };
        assert_eq!(
            error,
            WiringInstallError::ParameterConflict {
                slot: SidecarSaveWiring::AUX_SLOT,
                field: "port_fingerprint",
            }
        );
        let existing = SidecarSaveWiring::of(&aux).unwrap();
        assert_eq!(existing.port_fingerprint.as_deref(), Some("host-store/v1"));
        assert_eq!(
            existing.csv_keyword_index_fingerprint.as_deref(),
            Some("keyword-index/v1")
        );
        assert_eq!(
            (existing.csv_keyword_index.as_ref().unwrap())("TABLE", "KEY"),
            Some(7)
        );

        // 显式卸载是替换 opaque host port/闭包的唯一入口；无 uninstall 时先装项保持不变。
        assert!(SidecarSaveWiring::uninstall(&mut aux));
        assert!(SidecarSaveWiring::of(&aux).is_none());
        assert!(!SidecarSaveWiring::uninstall(&mut aux));
        let replacement = SidecarSaveWiring::new(Box::new(FakeSidecarPort), "save-root")
            .with_port_fingerprint("host-store/v2");
        SidecarSaveWiring::install(&mut aux, replacement).unwrap();
        assert_eq!(
            SidecarSaveWiring::of(&aux).unwrap().port_fingerprint.as_deref(),
            Some("host-store/v2")
        );
    }

    #[test]
    fn global_sidecar_fingerprint_and_explicit_uninstall() {
        let mut aux = AuxSlotMap::new();
        let first = GlobalSidecarSaveWiring::new(Box::new(FakeGlobalPort), "save-root")
            .with_port_fingerprint("global-store/v1");
        GlobalSidecarSaveWiring::install(&mut aux, first).unwrap();
        let same = GlobalSidecarSaveWiring::new(Box::new(FakeGlobalPort), "save-root")
            .with_port_fingerprint("global-store/v1");
        GlobalSidecarSaveWiring::install(&mut aux, same).unwrap();
        let drift = GlobalSidecarSaveWiring::new(Box::new(FakeGlobalPort), "save-root")
            .with_port_fingerprint("global-store/v2");
        let error = match GlobalSidecarSaveWiring::install(&mut aux, drift) {
            Err(error) => error,
            Ok(_) => panic!("different global port fingerprint must be rejected"),
        };
        assert_eq!(
            error,
            WiringInstallError::ParameterConflict {
                slot: GlobalSidecarSaveWiring::AUX_SLOT,
                field: "port_fingerprint",
            }
        );
        assert_eq!(
            GlobalSidecarSaveWiring::of(&aux).unwrap().port_fingerprint.as_deref(),
            Some("global-store/v1")
        );
        assert!(GlobalSidecarSaveWiring::uninstall(&mut aux));
        let replacement = GlobalSidecarSaveWiring::new(Box::new(FakeGlobalPort), "save-root")
            .with_port_fingerprint("global-store/v2");
        GlobalSidecarSaveWiring::install(&mut aux, replacement).unwrap();
        assert_eq!(
            GlobalSidecarSaveWiring::of(&aux).unwrap().port_fingerprint.as_deref(),
            Some("global-store/v2")
        );
    }
}
