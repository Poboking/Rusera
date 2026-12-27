//! save crate 内的**生产存档组合门面**（Kotlin `save/FileSystemOps.kt` 文件流程子集的 Rust 对应）。
//!
//! 此前各 FS 钩子各自独立：[`crate::FsGameSave`]（exec `GameSave` 语句族：槽位/chara/var）、
//! [`crate::FsGlobalSave`]（`SAVEGLOBAL`/`LOADGLOBAL`）、[`crate::fs_port::FsSavePort`]（槽位字节 +
//! `.bak` 备份代）、[`crate::migration::RootedMigrationIo`]（`sav/` 旧档迁移）、
//! [`crate::save_transaction::SaveTransaction`] + [`crate::nio_save_transaction_io::NioSaveTransactionIo`]
//! （崩溃事务恢复）。本门面把这些**已存在的件**按「槽位 → 全局 → 迁移 → 崩溃恢复」串成一个
//! 可在 save crate 内用 TempDir 端到端验证的生产入口，**不重写** SaveBridge 抓取/编码/门控语义
//! （store 级槽位编码仍走 [`crate::slot_service::save_slot`] / [`crate::FsGameSave`]）。
//!
//! ## 职责边界（不越界）
//! - **槽位字节流程**：`save_slot_bytes`（备份轮转 + 原子写）/ `load_slot_bytes` / `list_slots` /
//!   `delete_slot` / `restore_slot_backup`。字节由调用方经 SaveBridge 产出，门面只负责落盘组合。
//! - **全局档**：字节级 `save_global_bytes`/`load_global_bytes`（原子写核 + `global.sav` 路径），
//!   以及 store 级薄委托 `save_global_store`/`load_global_store`（[`crate::FsGlobalSave`]）。
//! - **旧档迁移**：`migrate_save_folder` 直接驱动 [`crate::migration::migrate`]（含 `sav/` 目录面与
//!   不覆盖 `File.Move` 语义）。
//! - **崩溃恢复**：`recover_slot` 用 [`NioSaveTransactionIo`] + [`SaveTransaction::recover_and_execute`]
//!   跑 recover → [`crate::recovery::plan`] → [`crate::save_plan_executor::SavePlanExecutor`]。
//! - **侧车（`.rt2` 跨设备分片）**：真实存储端口 [`crate::save_wiring::SidecarStoragePort`] /
//!   [`crate::save_wiring::GlobalSidecarStoragePort`] 由 app/desktop 宿主实现并经
//!   `AuxSlotMap` 装配（禁改 host/desktop）；save crate 只提供配对事务、绑定校验与
//!   [`crate::sidecar`] 纯编解码。门面**不**在 crate 内伪造侧车 FS 实现。
//!
//! 后缀权威（Kotlin `FileSystemOps.kt:395-397`，r16 核对）：侧车容器 = `saveNN.sav.rt2`
//! （[`crate::inventory::CONTAINER_SUFFIX`]），崩溃事务 journal = `saveNN.sav.journal`；
//! [`crate::inventory::companion_paths`] 后缀表已 1:1 对齐，[`FsSaveFacade::recover_slot`] 用 `.journal`。
//!
//! 锚点：`FileSystemOps.kt:284`（saveData）、`:720`（loadData）、`:870`（delData）、`:1122`（saveGlobal）、
//! `:1172`（loadGlobal）、`:940`（saveGlobalPair）；`SaveFolderMigration.kt:274`（migrate）；
//! `SaveTransaction.kt:355`（recover）。

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

use rusera_vm_exec::GlobalSave;
use rusera_vm_ports::save::{SavePort, SaveSlot};
use rusera_vm_store::VariableStore;

use crate::fs_atomic::{FsWriteError, FsWriteReport};
use crate::fs_global::{FsGlobalSave, SaveConfig};
use crate::fs_port::FsSavePort;
use crate::migration::{self, MigrationResult, RootedMigrationIo, SaveFolderConfig};
use crate::slot_service::{
    self, write_under_slot_backup, SlotBackupWriteError, SlotSaveError,
};
use crate::nio_save_transaction_io::NioSaveTransactionIo;
use crate::save_plan_executor::SaveExecutionResult;
use crate::save_transaction::{SaveTransaction, SaveTransactionError, SaveTransactionErrorKind};

/// 一次槽位字节写的收口（备份路径供宿主诊断/快照信封复用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotBytesWrite {
    pub slot: i32,
    /// 实际写入字节数。
    pub bytes: usize,
    /// 备份轮转产生的主备份路径（`keep_generations=0` 或旧档不存在时为 `None`）。
    pub backup_path: Option<String>,
}

/// 游戏存档根上的生产组合门面（纯 std 文件 IO；不持内核/会话状态）。
pub struct FsSaveFacade {
    /// 配置/种子根（只读 emuera.config/GAMEBASE.CSV）；与写入根分离时两者可不同。
    seed_root: PathBuf,
    /// 可写存档根；槽位、全局档、迁移、恢复 journal 都以它为根。
    root: PathBuf,
    config: SaveConfig,
    /// 槽位字节端口（`SavePort`）。
    slot_port: FsSavePort,
    /// 槽位备份端口（`SlotBackup`）；`slot_service` 要求 port/backup 为两个独立实例。
    slot_backup: FsSavePort,
    /// 全局档钩子（store 级 + 路径）。
    global: FsGlobalSave,
    /// `sav/` 旧档迁移目录面。
    migration_io: RootedMigrationIo,
    config_error: Option<crate::SaveError>,
}

impl FsSaveFacade {
    /// 以宿主 `game_root`（realturn `--game-root` / desktop `--game-dir` / Android 私有目录）建门面；
    /// 配置读 `<root>/emuera.config`，槽位/全局/迁移组件按同一 `use_save_folder` 装配。
    pub fn new(game_root: &Path) -> Self {
        match Self::try_new(game_root) {
            Ok(facade) => facade,
            Err(error) => Self::with_config_failure(game_root, game_root, error),
        }
    }

    /// 可诊断构造：emuera.config 的 IO 错误原样返回；文件不存在仍得到默认配置。
    pub fn try_new(game_root: &Path) -> Result<Self, crate::SaveError> {
        Self::try_new_with_write_root(game_root, game_root)
    }

    /// 只读种子根（配置/GameBase）与可写存档根分离的生产装配；两边共用同一份配置快照。
    pub fn try_new_with_write_root(
        game_root: &Path,
        write_root: &Path,
    ) -> Result<Self, crate::SaveError> {
        let config = SaveConfig::try_from_emuera_config(&game_root.join("emuera.config"))?;
        Ok(Self::from_config(game_root, write_root, config))
    }

    /// 兼容构造（失败保存 config_error 并阻断操作）。
    pub fn new_with_write_root(game_root: &Path, write_root: &Path) -> Self {
        match Self::try_new_with_write_root(game_root, write_root) {
            Ok(facade) => facade,
            Err(error) => Self::with_config_failure(game_root, write_root, error),
        }
    }

    fn from_config(game_root: &Path, write_root: &Path, config: SaveConfig) -> Self {
        let slot_port = FsSavePort::new(write_root).with_save_folder(config.use_save_folder);
        let slot_backup = FsSavePort::new(write_root).with_save_folder(config.use_save_folder);
        let global = FsGlobalSave::new_with_write_root(game_root, write_root)
            .with_save_config(config.clone());
        let migration_io = RootedMigrationIo::new(write_root);
        Self {
            seed_root: game_root.to_path_buf(),
            root: write_root.to_path_buf(),
            config,
            slot_port,
            slot_backup,
            global,
            migration_io,
            config_error: None,
        }
    }

    fn with_config_failure(game_root: &Path, write_root: &Path, error: crate::SaveError) -> Self {
        let config = SaveConfig::default();
        let slot_port = FsSavePort::new(write_root).with_save_folder(config.use_save_folder);
        let slot_backup = FsSavePort::new(write_root).with_save_folder(config.use_save_folder);
        Self {
            seed_root: game_root.to_path_buf(),
            root: write_root.to_path_buf(),
            config,
            slot_port,
            slot_backup,
            global: FsGlobalSave::new_with_write_root(game_root, write_root),
            migration_io: RootedMigrationIo::new(write_root),
            config_error: Some(error),
        }
    }

    /// 构造时配置 IO 分类错误；`try_new` 成功时为 None。
    pub fn config_error(&self) -> Option<&crate::SaveError> {
        self.config_error.as_ref().or_else(|| self.global.config_error())
    }

    fn require_config(&self) -> Result<(), String> {
        self.config_error().map_or(Ok(()), |error| Err(error.to_string()))
    }

    /// 游戏存档根。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 配置/种子根（`emuera.config`/`GAMEBASE.CSV` 的只读来源）。
    pub fn seed_root(&self) -> &Path {
        &self.seed_root
    }

    /// 生效的存档配置（`emuera.config` 解析视图）。
    pub fn config(&self) -> &SaveConfig {
        &self.config
    }

    /// 全局档完整路径（`<root>/sav/global.sav` 或 `<root>/global.sav`）。
    pub fn global_path(&self) -> &Path {
        self.global.path()
    }

    // ===== 槽位字节流程（备份轮转 + 原子写） =====

    /// 写一个槽位字节档：先按 `keep_generations` 轮转 `.bak` 代，再经原子写核落盘。
    ///
    /// 字节由调用方经 [`crate::SaveBridge`] 编码产出；store 级抓取/门控请用
    /// [`crate::slot_service::save_slot`] 或 [`crate::FsGameSave`]。
    pub fn save_slot_bytes(
        &mut self,
        slot: i32,
        bytes: &[u8],
        keep_generations: usize,
    ) -> Result<SlotBytesWrite, rusera_vm_ports::save::SavePortError> {
        self.require_config().map_err(rusera_vm_ports::save::SavePortError::Io)?;
        let slot_port = &mut self.slot_port;
        let slot_backup = &mut self.slot_backup;
        let backup_path = write_under_slot_backup(
            Some(slot_backup),
            slot,
            keep_generations,
            || slot_port.save_slot(slot, bytes),
        )
        .map_err(|error| match error {
            SlotBackupWriteError::Backup(message) => {
                rusera_vm_ports::save::SavePortError::Io(format!(
                    "slot {slot} backup transaction failed: {message}"
                ))
            }
            SlotBackupWriteError::Write(error) => error,
        })?;
        Ok(SlotBytesWrite {
            slot,
            bytes: bytes.len(),
            backup_path,
        })
    }

    /// 读槽位字节；缺失返回 `Ok(None)`（候选路径按 `use_save_folder` 顺序）。
    pub fn load_slot_bytes(
        &mut self,
        slot: i32,
    ) -> Result<Option<Vec<u8>>, rusera_vm_ports::save::SavePortError> {
        self.require_config().map_err(rusera_vm_ports::save::SavePortError::Io)?;
        self.slot_port.load_slot(slot)
    }

    /// 列全部槽位（id 升序、去重双目录同名）。
    pub fn list_slots(&mut self) -> Result<Vec<SaveSlot>, rusera_vm_ports::save::SavePortError> {
        self.require_config().map_err(rusera_vm_ports::save::SavePortError::Io)?;
        self.slot_port.list_slots()
    }

    /// 删除槽位；缺失幂等返回 `Ok(false)`。
    pub fn delete_slot(
        &mut self,
        slot: i32,
    ) -> Result<bool, rusera_vm_ports::save::SavePortError> {
        self.require_config().map_err(rusera_vm_ports::save::SavePortError::Io)?;
        self.slot_port.delete(slot)
    }

    /// 用槽位最新 `.bak` 覆盖目标（读档失败后的宿主恢复动作）；无备份返回 `Ok(false)`。
    pub fn restore_slot_backup(&mut self, slot: i32) -> Result<bool, SlotSaveError> {
        self.require_config().map_err(|message| SlotSaveError::Port(rusera_vm_ports::save::SavePortError::Io(message)))?;
        slot_service::restore_slot_backup(&mut self.slot_backup, slot)
    }

    // ===== 全局档（字节级 + store 级薄委托） =====

    /// 原子写全局档字节（路径随 `use_save_folder`）。
    pub fn save_global_bytes(&self, bytes: &[u8]) -> Result<FsWriteReport, FsWriteError> {
        self.require_config().map_err(FsWriteError)?;
        crate::fs_atomic::atomic_write(self.global.path(), bytes)
    }

    /// 读全局档字节；缺失返回 `Ok(None)`。
    pub fn load_global_bytes(&self) -> Result<Option<Vec<u8>>, std::io::Error> {
        self.require_config().map_err(|message| std::io::Error::new(std::io::ErrorKind::InvalidData, message))?;
        match fs::read(self.global.path()) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// store 级 `SAVEGLOBAL`：经 [`FsGlobalSave`] 抓取/编码/落盘（binary/文本按配置）。
    pub fn save_global_store(&mut self, store: &VariableStore) -> Result<(), String> {
        self.require_config()?;
        self.global.save_global(store)
    }

    /// store 级 `LOADGLOBAL`：门控 + 还原进 `store`；缺档/门控失败返回 `false`（不抛）。
    pub fn load_global_store(&mut self, store: &mut VariableStore) -> bool {
        if self.config_error.is_some() {
            return false;
        }
        self.global.load_global(store)
    }

    // ===== 旧档迁移 =====

    /// 驱动 `sav/` 旧档迁移（`SaveFolderMigration.kt:274`）。`prompt` 为原版弹框应答
    /// （生产宿主接 UI；测试可传 `|_, _| true` 自动接受）。侧车孤儿 GC 门由宿主 wiring 接线，
    /// 本门面传 `None`（迁移主流程不依赖侧车）。
    pub fn migrate_save_folder(
        &self,
        prompt: &dyn Fn(&str, &str) -> bool,
    ) -> MigrationResult {
        if let Some(error) = self.config_error() {
            let message = error.to_string();
            return MigrationResult {
                outcome: crate::migration::MigrationOutcome::ConfigError,
                moved: Vec::new(),
                failed_file: None,
                notice: Some(crate::migration::MigrationDialog::new(
                    "存档配置读取失败",
                    &message,
                )),
                io_errors: Vec::new(),
            };
        }
        let config = SaveFolderConfig::new(self.config.use_save_folder);
        migration::migrate(
            Some(&self.migration_io as &dyn migration::SaveFolderIo),
            &config,
            prompt,
            None,
        )
    }

    // ===== 崩溃事务恢复 =====

    /// 对槽位 `saveNN.sav.journal` 跑 recover → plan → 执行（`SaveTransaction.recover_and_execute`）。
    ///
    /// `hasher` 为事务 SHA-256 文本器；生产可传 `rusera_vm_types::sha256::sha256_hex`（全仓唯一实现），
    /// 单测可用确定性假体注入以核对事务状态机。
    /// 盘上无 journal 返回 [`SaveExecutionResult::NoJournal`]（旧档原样，非错误）。
    pub fn recover_slot(
        &self,
        slot: i32,
        hasher: &dyn Fn(&[u8]) -> String,
    ) -> Result<SaveExecutionResult, SaveTransactionError> {
        self.require_config().map_err(|e| SaveTransactionError::new(SaveTransactionErrorKind::Other, e))?;
        // use_save_folder 时槽档与 journal 同在 <root>/sav；事务 IO 根必须一致，
        // 否则恢复会漏看 sav/ 内的 journal，误报 NoJournal。
        let io_root = if self.config.use_save_folder {
            self.root.join("sav")
        } else {
            self.root.clone()
        };
        let io = NioSaveTransactionIo::new(&io_root);
        // 事务 journal 后缀 = `.journal`（Kotlin FileSystemOps.kt:397 sidecarJournalPathOf）；
        // `.rt2` 是侧车容器后缀（FileSystemOps.kt:395 / inventory::CONTAINER_SUFFIX），二者不可混用。
        let journal_path = crate::fs_port::slot_journal_name(slot);
        let mut tx = SaveTransaction::new(&io, journal_path, hasher, None)?;
        tx.recover_and_execute()
    }
}
