//! 槽位存档/读档编排（W15-SaveCfg P3-①）。
//!
//! 把 [`SaveBridge`]（变量面 ↔ 二进制容器）、[`SavePort`]（字节槽位端口）、备份轮转与
//! UniqueCode/版本门控串成一条可被 `rusera-vm-session` 对外调用的服务；调用方（Session /
//! realturn）不再各自散落 capture/encode/门控/备份逻辑（铁律 11 高内聚）。
//!
//! ## 语义锚
//! - 写档头序：C# `VariableEvaluator.cs:2591-2607`（`SaveToStreamBinary`：header →
//!   `EraSaveFileType.Normal` → UniqueCode → ScriptVersion → saveText → 角色数/角色块 →
//!   变量块 → EOF → EM 段 → EOF）。
//! - 读档门控序：C# `VariableEvaluator.cs:2609-2670`（`LoadFromStreamBinary`：
//!   `FileType != Normal` → `FileEE(CorruptedSaveData)`；`UniqueCodeEqualTo` 不过 →
//!   `FileEE(DifferentGame)`；`CheckVersion` 不过 → 拒读）；全局档同序见
//!   `VariableEvaluator.cs:2513-2589`（存在 → 类别 → UniqueCode → Version → apply）。
//! - 备份：Kotlin 生产为单代 `.bak` 事务回滚（`FileSystemOps.kt:488-499`，
//!   `target = "$path.bak"`，旧字节先落 `.bak` 再替换）。本服务默认 `keep_generations=1`
//!   与之一致；`keep>1` 时在 `.bak` 之上做 `.bak2..N` 多代轮转（Rust 侧扩展，
//!   原版无多代轮转，见 TODO(verify)）。
//! - 本服务只处理**游戏存档字节**（`saveNN.sav`）。625 槽 SFMT 活 RNG 状态由
//!   `rusera-vm-session` 的快照信封承载（原版经 `DUMPRAND → RANDDATA` 全局变量入档，
//!   见 `core-vm/.../StatementExecutor.kt:551-565`、`SaveFormat.kt:67`），不在此重复编码。

use std::fmt;

use rusera_vm_ports::save::{SavePort, SavePortError};
use rusera_vm_store::VariableStore;

use crate::bridge::{ApplyReport, BridgeError, BridgeOptions, SaveBridge, SaveMeta, SaveScope};
use crate::compat::{check_version, unique_code_equal_to, GameBaseData};
use crate::{decode, encode, Save, SaveError};

/// 备份轮转策略。默认单代 `.bak`（对齐 Kotlin `FileSystemOps.kt:490`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackupPolicy {
    /// 保留的备份代数：1 = 仅 `saveNN.sav.bak`；>1 时额外保留 `.bak2..=.bakN`。
    pub keep_generations: usize,
}

impl Default for BackupPolicy {
    fn default() -> Self {
        Self { keep_generations: 1 }
    }
}

/// 槽位备份能力（`SavePort` trait 属 `rusera-vm-ports`，本波不许改；
/// `FsSavePort` 在本 crate 的 `fs_port.rs` 实现此本地 trait）。
pub trait SlotBackup {
    /// 覆盖前把现有槽位内容暂存为下一代备份，不改动主档或已有备份代。
    /// `keep=0` 或目标不存在时返回 `Ok(None)`；保存成功后必须 [`SlotBackup::commit_rotation`]。
    fn rotate_before_write(
        &mut self,
        slot: i32,
        keep: usize,
    ) -> Result<Option<String>, std::io::Error>;

    /// 新档已成功落盘：提交暂存备份、推进旧代。失败实现须恢复旧主档。
    fn commit_rotation(&mut self, slot: i32) -> Result<(), std::io::Error>;

    /// 新档落盘失败：丢弃暂存备份；主档与已有备份代保持原样。
    fn abort_rotation(&mut self, slot: i32) -> Result<(), std::io::Error>;

    /// 用最新备份（`.bak`）覆盖回槽位目标；无备份返回 `Ok(false)`。
    fn restore_latest_backup(&mut self, slot: i32) -> Result<bool, std::io::Error>;
}

/// 槽位存档/读档错误（全部 `Result`，不 panic）。
#[derive(Debug)]
pub enum SlotSaveError {
    /// 槽位端口 IO/无效槽。
    Port(SavePortError),
    /// 存档容器解码失败。
    Codec(SaveError),
    /// SaveBridge 抓取/恢复失败。
    Bridge(BridgeError),
    /// 槽位无档（读档时）。
    NotFound(i32),
    /// 解码结果不是二进制容器（文本旧档不走本服务）。
    NotBinary,
    /// 文件类别不符（期望 Normal=0）。
    WrongFileType { expected: u8, found: u8 },
    /// UniqueCode 门控不过（C# `DifferentGame`）。
    UniqueCodeMismatch { expected: i64, found: i64 },
    /// 版本门控不过（C# `CheckVersion`）。
    VersionMismatch { expected: i64, found: i64 },
    /// 备份轮转/回滚 IO 失败。
    Backup(String),
}

impl fmt::Display for SlotSaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SlotSaveError::Port(e) => write!(f, "save port: {e}"),
            SlotSaveError::Codec(e) => write!(f, "save codec: {e}"),
            SlotSaveError::Bridge(e) => write!(f, "save bridge: {e}"),
            SlotSaveError::NotFound(slot) => write!(f, "save slot {slot} not found"),
            SlotSaveError::NotBinary => write!(f, "save slot is not a binary container"),
            SlotSaveError::WrongFileType { expected, found } => {
                write!(f, "wrong save file type: expected {expected}, found {found}")
            }
            SlotSaveError::UniqueCodeMismatch { expected, found } => {
                write!(f, "unique code mismatch: expected {expected}, found {found}")
            }
            SlotSaveError::VersionMismatch { expected, found } => {
                write!(f, "save version mismatch: expected {expected}, found {found}")
            }
            SlotSaveError::Backup(m) => write!(f, "backup operation failed: {m}"),
        }
    }
}

impl std::error::Error for SlotSaveError {}

impl From<SavePortError> for SlotSaveError {
    fn from(e: SavePortError) -> Self {
        SlotSaveError::Port(e)
    }
}
impl From<SaveError> for SlotSaveError {
    fn from(e: SaveError) -> Self {
        SlotSaveError::Codec(e)
    }
}
impl From<BridgeError> for SlotSaveError {
    fn from(e: BridgeError) -> Self {
        SlotSaveError::Bridge(e)
    }
}

/// 一次槽位写档请求。
pub struct SlotSaveRequest<'a> {
    pub slot: i32,
    pub store: &'a VariableStore,
    pub game_base: &'a GameBaseData,
    pub meta: SaveMeta,
    pub options: &'a BridgeOptions,
    /// 是否 gzip 压缩（配置 `ZipSaveData`；C# `Config.ZipSaveData`）。
    pub compress: bool,
    pub backup: BackupPolicy,
}

/// 写档结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotSaveOutcome {
    pub slot: i32,
    /// 实际写入字节数。
    pub bytes: usize,
    /// 写入的编码载荷（供 Session 快照信封复用，避免二次抓取）。
    pub payload: Vec<u8>,
    /// 轮转产生的主备份路径（若有）。
    pub backup_path: Option<String>,
}

/// 槽位“先暂存备份 → 主档写 → 提交/回滚备份”的单源失败分类。
#[derive(Debug)]
pub(crate) enum SlotBackupWriteError<E> {
    Backup(String),
    Write(E),
}

/// 单源槽位写事务：`slot_service::save_slot` 与 `FsSaveFacade::save_slot_bytes`
/// 都经此执行轮转/回滚，禁止各自复制一份提交顺序。
pub(crate) fn write_under_slot_backup<E: fmt::Display>(
    mut backup: Option<&mut dyn SlotBackup>,
    slot: i32,
    keep_generations: usize,
    write: impl FnOnce() -> Result<(), E>,
) -> Result<Option<String>, SlotBackupWriteError<E>> {
    let backup_path = match backup.as_deref_mut() {
        Some(b) => b
            .rotate_before_write(slot, keep_generations)
            .map_err(|e| SlotBackupWriteError::Backup(e.to_string()))?,
        None => None,
    };
    if let Err(write_error) = write() {
        if let Some(b) = backup.as_deref_mut() {
            if let Err(abort_error) = b.abort_rotation(slot) {
                return Err(SlotBackupWriteError::Backup(format!(
                    "主档写入失败（{write_error}）；丢弃暂存备份也失败：{abort_error}"
                )));
            }
        }
        return Err(SlotBackupWriteError::Write(write_error));
    }
    if let Some(b) = backup.as_deref_mut() {
        if let Err(commit_error) = b.commit_rotation(slot) {
            let cleanup = match b.abort_rotation(slot) {
                Ok(()) => String::new(),
                Err(error) => format!("；清理暂存备份失败：{error}"),
            };
            return Err(SlotBackupWriteError::Backup(format!(
                "提交备份失败（{commit_error}）{cleanup}"
            )));
        }
    }
    Ok(backup_path)
}

/// 写一个 Normal 槽位：抓取 → 编码（按配置压缩）→ 备份轮转 → 端口落盘。
///
/// 备份在 `port.save_slot` **之前**完成（Kotlin 事务序：旧字节先落 `.bak` 再替换，
/// `FileSystemOps.kt:428-429`）。`backup=None` 时跳过备份（测试/内存端口）。
pub fn save_slot(
    port: &mut dyn SavePort,
    backup: Option<&mut dyn SlotBackup>,
    req: SlotSaveRequest<'_>,
) -> Result<SlotSaveOutcome, SlotSaveError> {
    let mut save = SaveBridge::capture(
        req.store,
        SaveScope::Normal,
        req.meta.clone(),
        req.options,
    )?;
    if let Save::Binary(binary) = &mut save {
        binary.compressed = req.compress;
    }
    let payload = encode(&save);

    let backup_path = write_under_slot_backup(
        backup,
        req.slot,
        req.backup.keep_generations,
        || port.save_slot(req.slot, &payload),
    )
    .map_err(|error| match error {
        SlotBackupWriteError::Backup(message) => SlotSaveError::Backup(message),
        SlotBackupWriteError::Write(error) => error.into(),
    })?;

    Ok(SlotSaveOutcome {
        slot: req.slot,
        bytes: payload.len(),
        payload,
        backup_path,
    })
}

/// 一次槽位读档请求。
pub struct SlotLoadRequest<'a> {
    pub slot: i32,
    pub store: &'a mut VariableStore,
    pub game_base: &'a GameBaseData,
    /// 文本 Normal 槽位读侧段集；`None` = [`TextReadOptions::default`]（Classic6）。
    /// 读 PC 4.981 Float9 文本档由宿主注入 `Some(TextReadOptions { segments: Float9, .. })`
    /// （Kotlin `SaveTextFormat.kt:629`）；段集不由档内标记自动探测（标记行两版同字面量，
    /// `SaveTextFormat.kt:99,717-718`），binary 分支忽略本字段。
    pub text_read_options: Option<crate::text::TextReadOptions>,
}

/// 读档结果（门控通过并 apply 后的报告 + 头信息）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotLoadOutcome {
    pub report: ApplyReport,
    pub unique_code: i64,
    pub script_version: i64,
}

/// 读一个 Normal 槽位：端口取字节 → 解码 → 类别/UniqueCode/Version 门控 →
/// `SaveBridge::apply` 恢复进 `store`。任一门控失败都**不写 store**（门控在 apply 之前，
/// 对齐 C# `LoadFromStreamBinary` 先校验后还原）。
pub fn load_slot(
    port: &mut dyn SavePort,
    req: SlotLoadRequest<'_>,
) -> Result<SlotLoadOutcome, SlotSaveError> {
    let bytes = port
        .load_slot(req.slot)?
        .ok_or(SlotSaveError::NotFound(req.slot))?;
    let save = decode(&bytes)?;
    match &save {
        Save::Binary(binary) => {
            if binary.file_type() != 0 {
                return Err(SlotSaveError::WrongFileType {
                    expected: 0,
                    found: binary.file_type(),
                });
            }
            if !unique_code_equal_to(req.game_base, binary.unique_code) {
                return Err(SlotSaveError::UniqueCodeMismatch {
                    expected: req.game_base.game_code,
                    found: binary.unique_code,
                });
            }
            if !check_version(req.game_base, binary.script_version, None) {
                return Err(SlotSaveError::VersionMismatch {
                    expected: req.game_base.version,
                    found: binary.script_version,
                });
            }
            let report = SaveBridge::apply(&save, req.store, SaveScope::Normal)?;
            Ok(SlotLoadOutcome {
                report,
                unique_code: binary.unique_code,
                script_version: binary.script_version,
            })
        }
        Save::Text(text) => {
            // 文本 Normal 槽位（systemSaveInBinary=false）：text_normal 内部完成类别 /
            // UniqueCode / Version 门控与写回（门控失败不写 store），档头值供事件上报。
            let default_read_options = crate::text::TextReadOptions::default();
            let read_options = req
                .text_read_options
                .as_ref()
                .unwrap_or(&default_read_options);
            let loaded = crate::text_normal::load_text_normal_checked(
                &text.bytes,
                req.store,
                req.game_base,
                read_options,
            )?;
            Ok(SlotLoadOutcome {
                report: loaded.report,
                unique_code: loaded.unique_code,
                script_version: loaded.script_version,
            })
        }
    }
}

/// 显式回滚：用槽位最新备份覆盖目标（读档失败后的宿主恢复动作）。
pub fn restore_slot_backup(
    backup: &mut dyn SlotBackup,
    slot: i32,
) -> Result<bool, SlotSaveError> {
    backup
        .restore_latest_backup(slot)
        .map_err(|e| SlotSaveError::Backup(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_port::FsSavePort;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "rusera-save-slot-{tag}-{}-{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn game_base() -> GameBaseData {
        GameBaseData::new(12345, 261116).with_version_defined(Some(true))
    }

    fn system_store() -> VariableStore {
        VariableStore::new_system(1)
    }

    #[test]
    fn save_then_load_roundtrip_through_fs_port() {
        let dir = TempDir::new("roundtrip");
        let mut port = FsSavePort::new(dir.path());
        let mut backup = FsSavePort::new(dir.path());
        let store = system_store();
        let gb = game_base();
        let opts = BridgeOptions::default();

        let out = save_slot(
            &mut port,
            Some(&mut backup),
            SlotSaveRequest {
                slot: 3,
                store: &store,
                game_base: &gb,
                meta: SaveMeta {
                    unique_code: gb.game_code,
                    script_version: gb.version,
                    description: String::new(),
                },
                options: &opts,
                compress: false,
                backup: BackupPolicy::default(),
            },
        )
        .unwrap();
        assert_eq!(out.slot, 3);
        assert!(out.bytes > 0);
        assert!(out.backup_path.is_none(), "首存无旧档 → 无备份");

        let mut dst = system_store();
        let loaded = load_slot(
            &mut port,
            SlotLoadRequest {
                slot: 3,
                store: &mut dst,
                game_base: &gb,
                text_read_options: None,
            },
        )
        .unwrap();
        assert_eq!(loaded.unique_code, gb.game_code);
        assert_eq!(loaded.script_version, gb.version);
        assert!(loaded.report.mismatched.is_empty());
    }

    #[test]
    fn second_save_rotates_single_bak_and_restore_works() {
        let dir = TempDir::new("backup");
        let mut port = FsSavePort::new(dir.path());
        let mut backup = FsSavePort::new(dir.path());
        let store = system_store();
        let gb = game_base();
        let opts = BridgeOptions::default();
        let meta = SaveMeta {
            unique_code: gb.game_code,
            script_version: gb.version,
            description: String::new(),
        };

        save_slot(
            &mut port,
            Some(&mut backup),
            SlotSaveRequest {
                slot: 1,
                store: &store,
                game_base: &gb,
                meta: meta.clone(),
                options: &opts,
                compress: false,
                backup: BackupPolicy::default(),
            },
        )
        .unwrap();
        // 第二次写：旧档应被轮转成 save01.sav.bak。
        let out = save_slot(
            &mut port,
            Some(&mut backup),
            SlotSaveRequest {
                slot: 1,
                store: &store,
                game_base: &gb,
                meta,
                options: &opts,
                compress: false,
                backup: BackupPolicy::default(),
            },
        )
        .unwrap();
        let bak = out.backup_path.expect("第二次写产生 .bak");
        assert!(bak.ends_with("save01.sav.bak"), "got {bak}");
        assert!(fs::metadata(&bak).unwrap().len() > 0);

        // 回滚：.bak 覆盖回 save01.sav。
        assert!(restore_slot_backup(&mut backup, 1).unwrap());
        assert!(port.exists(1).unwrap());
    }

    struct AlwaysFailSavePort;
    impl SavePort for AlwaysFailSavePort {
        fn save_slot(&mut self, _: i32, _: &[u8]) -> Result<(), SavePortError> {
            Err(SavePortError::Io("模拟新档落盘失败".into()))
        }
        fn load_slot(&mut self, _: i32) -> Result<Option<Vec<u8>>, SavePortError> { Ok(None) }
        fn list_slots(&mut self) -> Result<Vec<rusera_vm_ports::save::SaveSlot>, SavePortError> { Ok(Vec::new()) }
        fn exists(&mut self, _: i32) -> Result<bool, SavePortError> { Ok(false) }
        fn delete(&mut self, _: i32) -> Result<bool, SavePortError> { Ok(false) }
        fn text_save(&mut self, _: &str) -> Result<(), SavePortError> { Ok(()) }
        fn text_load(&mut self) -> Result<Option<String>, SavePortError> { Ok(None) }
    }

    #[test]
    fn failed_save_keeps_primary_and_previous_backup_untouched() {
        let dir = TempDir::new("backup-rollback");
        let target = dir.path().join("save00.sav");
        let previous_backup = dir.path().join("save00.sav.bak");
        fs::write(&target, b"current-good-save").unwrap();
        fs::write(&previous_backup, b"older-backup").unwrap();

        let mut backup = FsSavePort::new(dir.path());
        let mut failing = AlwaysFailSavePort;
        let store = system_store();
        let gb = game_base();
        let opts = BridgeOptions::default();
        let error = save_slot(
            &mut failing,
            Some(&mut backup),
            SlotSaveRequest {
                slot: 0,
                store: &store,
                game_base: &gb,
                meta: SaveMeta {
                    unique_code: gb.game_code,
                    script_version: gb.version,
                    description: String::new(),
                },
                options: &opts,
                compress: false,
                backup: BackupPolicy::default(),
            },
        )
        .expect_err("failing port must surface error");
        assert!(matches!(error, SlotSaveError::Port(_)), "{error}");
        assert_eq!(fs::read(&target).unwrap(), b"current-good-save");
        assert_eq!(fs::read(&previous_backup).unwrap(), b"older-backup");
        assert!(!dir.path().join("save00.sav.bak.new").exists());
    }

    #[test]
    fn unique_code_mismatch_is_rejected_before_apply() {
        let dir = TempDir::new("codegate");
        let mut port = FsSavePort::new(dir.path());
        let store = system_store();
        let gb = game_base();
        let opts = BridgeOptions::default();
        save_slot(
            &mut port,
            None,
            SlotSaveRequest {
                slot: 0,
                store: &store,
                game_base: &gb,
                meta: SaveMeta {
                    unique_code: 999,
                    script_version: gb.version,
                    description: String::new(),
                },
                options: &opts,
                compress: false,
                backup: BackupPolicy::default(),
            },
        )
        .unwrap();

        let mut dst = system_store();
        let err = load_slot(
            &mut port,
            SlotLoadRequest {
                slot: 0,
                store: &mut dst,
                game_base: &gb,
                text_read_options: None,
            },
        )
        .unwrap_err();
        assert!(matches!(err, SlotSaveError::UniqueCodeMismatch { .. }), "{err}");
    }

    #[test]
    fn missing_slot_is_not_found() {
        let dir = TempDir::new("missing");
        let mut port = FsSavePort::new(dir.path());
        let mut dst = system_store();
        let gb = game_base();
        let err = load_slot(
            &mut port,
            SlotLoadRequest {
                slot: 42,
                store: &mut dst,
                game_base: &gb,
                text_read_options: None,
            },
        )
        .unwrap_err();
        assert!(matches!(err, SlotSaveError::NotFound(42)));
    }

    /// 一个用户整型变量 USR_INT（一维 [4]），返回 store 与其 def id。
    fn user_int_store() -> (VariableStore, u32) {
        use rusera_vm_store::{make_def, system_defs, Storage};
        let mut defs = system_defs();
        let base = defs.len() as u32;
        let col = defs
            .iter()
            .filter(|d| d.storage == Storage::GInt1)
            .map(|d| d.index + 1)
            .max()
            .unwrap_or(0);
        let mut int_def = make_def("USR_INT", Storage::GInt1, col, &[4], true);
        int_def.is_user = true;
        defs.push(int_def);
        let store = VariableStore::from_defs(defs, 0);
        (store, base)
    }

    #[test]
    fn float9_text_slot_roundtrips_user_var_with_explicit_options() {
        // r18：`SlotLoadRequest.text_read_options` 透传进文本分支（r17 接线）。写侧用 Float9
        // 段集产文本 Normal 槽位，读侧显式注入 Float9（Kotlin `SaveTextFormat.kt:629`：段集不
        // 由档内标记探测，须调用方按游戏版本传入）。
        let dir = TempDir::new("float9-svc");
        let mut port = FsSavePort::new(dir.path());
        let gb = GameBaseData::new(0, 0);
        let (mut src, iid) = user_int_store();
        src.write_int_def(iid, &[0], 77).unwrap();
        let opts = BridgeOptions {
            system_save_in_binary: false,
            text_segments: crate::text::TextExtensionSegments::Float9,
            ..BridgeOptions::default()
        };
        save_slot(
            &mut port,
            None,
            SlotSaveRequest {
                slot: 9,
                store: &src,
                game_base: &gb,
                meta: SaveMeta {
                    unique_code: 0,
                    script_version: 0,
                    description: String::new(),
                },
                options: &opts,
                compress: false,
                backup: BackupPolicy::default(),
            },
        )
        .unwrap();

        let (mut dst, _) = user_int_store();
        let loaded = load_slot(
            &mut port,
            SlotLoadRequest {
                slot: 9,
                store: &mut dst,
                game_base: &gb,
                text_read_options: Some(crate::text::TextReadOptions {
                    segments: crate::text::TextExtensionSegments::Float9,
                    ..Default::default()
                }),
            },
        )
        .unwrap();
        assert!(loaded.report.mismatched.is_empty());
        assert_eq!(dst.read_int_def(iid, &[0]).unwrap(), 77);
    }
}
