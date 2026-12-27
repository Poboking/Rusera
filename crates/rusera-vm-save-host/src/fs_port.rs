//! `FsSavePort`：`SavePort` 的最小文件系统实现（纯 `std::fs`，不依赖平台）。
//!
//! 口径对齐 Kotlin：
//! - 槽位文件名 `save{slot:02}.sav`（`SaveDataProbe.kt` `saveName`）；
//! - 槽位目录由 `use_save_folder` 决定：`Some(true)` = `sav/` 子目录、
//!   `Some(false)` = 根目录、`None`（默认）= 读写旧根目录、读取时按
//!   `SaveDataProbe.kt` `candidatePaths` 顺序先根目录后 `sav/` 兜底；
//! - 文本旧档名 `text_file` 可配置，默认 `save.sav`。**这是 Rust 侧口径：Kotlin
//!   侧没有单一的旧文本档名**（`SaveConfig.kt` 只给出二进制/文本的编码与
//!   `sav/` 前缀，文本档名由宿主 `FileSystemOps` 决定），见交付 TODO(verify)；
//! - 文本读按 `decode_detected_text` 的 BOM/UTF-8/CP932 口径解，写为 UTF-8
//!   （`SaveConfig.kt` `SaveEncode` 缺省 UTF-8）；
//! - 错误族：无效槽号 → `InvalidSlot`；文件/目录 IO 失败（读、写、删、列目录）
//!   → `Io(操作 + 路径 + 系统错误)`；`load_slot` 缺失 → `Ok(None)`，
//!   `delete` 缺失 → `Ok(false)`，目录不存在时 `list_slots` → 空表。
//!
//! 写槽/文本档经 [`crate::fs_atomic::atomic_write`] 落盘：同目录临时文件 → sync →
//! rename 原子替换，快路失败退原地截断（Kotlin `RootedSaveFileIo.write` 双路，
//! `SaveFileIo.kt:159-178`）；`.bak` 备份代轮转（[`SlotBackup`]）在写槽前由
//! `slot_service::save_slot` 调用，本端口不重复备份逻辑。

use std::fs;
use std::io;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rusera_vm_ports::save::{SavePort, SavePortError, SaveSlot};

use crate::text::decode_detected_text;

/// 文本旧档默认文件名（Rust 侧口径，见模块注释）。
pub const DEFAULT_TEXT_FILE: &str = "save.sav";

/// 基于本地目录的 `SavePort` 实现。
#[derive(Debug, Clone)]
pub struct FsSavePort {
    root: PathBuf,
    use_save_folder: Option<bool>,
    text_file: String,
    /// 已完成暂存、尚未由 save 结果提交/放弃的备份轮转（按槽位索引）。
    pending_rotations: HashMap<i32, PendingRotation>,
}

#[derive(Debug, Clone)]
struct PendingRotation {
    keep: usize,
    target: PathBuf,
    primary: PathBuf,
    stage: PathBuf,
}

impl FsSavePort {
    /// 以 `root`（宿主 `datDir`）为根；缺省 `use_save_folder = None`、
    /// 文本档 `save.sav`。
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            use_save_folder: None,
            text_file: DEFAULT_TEXT_FILE.to_string(),
            pending_rotations: HashMap::new(),
        }
    }

    pub fn with_save_folder(mut self, use_save_folder: bool) -> Self {
        self.use_save_folder = Some(use_save_folder);
        self
    }

    /// 覆盖文本旧档文件名（相对 `root`）。
    pub fn with_text_file(mut self, text_file: impl Into<String>) -> Self {
        self.text_file = text_file.into();
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 文本旧档完整路径。
    pub fn text_path(&self) -> PathBuf {
        self.root.join(&self.text_file)
    }

    /// 槽位存在的候选路径，顺序与 `candidate_paths(..., Normal, ...)` 一致。
    pub fn candidate_paths(&self, slot: i32) -> Result<Vec<PathBuf>, SavePortError> {
        if slot < 0 {
            return Err(SavePortError::InvalidSlot(slot));
        }
        let name = slot_name(slot);
        Ok(match self.use_save_folder {
            Some(true) => vec![self.root.join("sav").join(&name)],
            Some(false) => vec![self.root.join(&name)],
            None => vec![self.root.join(&name), self.root.join("sav").join(&name)],
        })
    }

    /// 写入落点：`Some(true)` → `sav/`，否则根目录。
    fn write_path(&self, slot: i32) -> Result<PathBuf, SavePortError> {
        if slot < 0 {
            return Err(SavePortError::InvalidSlot(slot));
        }
        Ok(match self.use_save_folder {
            Some(true) => self.root.join("sav").join(slot_name(slot)),
            _ => self.root.join(slot_name(slot)),
        })
    }

    /// 列槽位的目录（按 `SaveDataProbe.kt` 候选顺序）。
    fn scan_dirs(&self) -> Vec<PathBuf> {
        match self.use_save_folder {
            Some(true) => vec![self.root.join("sav")],
            Some(false) => vec![self.root.clone()],
            None => vec![self.root.clone(), self.root.join("sav")],
        }
    }
}

fn slot_name(slot: i32) -> String {
    format!("save{slot:02}.sav")
}

/// 槽位崩溃事务 journal 的规范相对名：`saveNN.sav.journal`（与 `.rt2` 侧车后缀不同）。
pub(crate) fn slot_journal_name(slot: i32) -> String {
    format!("{}.journal", slot_name(slot))
}

/// 从 `save{id}.sav` 抽 id；非槽文件名返回 `None`。
fn parse_slot_id(name: &str) -> Option<i32> {
    let digits = name.strip_prefix("save")?.strip_suffix(".sav")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<i32>().ok()
}

fn io_error(op: &str, path: &Path, error: io::Error) -> SavePortError {
    SavePortError::Io(format!("{op} {}: {error}", path.display()))
}

fn is_not_found(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound
}

impl SavePort for FsSavePort {
    fn save_slot(&mut self, slot: i32, payload: &[u8]) -> Result<(), SavePortError> {
        let path = self.write_path(slot)?;
        // 原子写核：同目录临时文件 → sync → rename 替换，快路失败退原地截断
        // （Kotlin `RootedSaveFileIo.write`，SaveFileIo.kt:159-178）；父目录由核内创建。
        crate::fs_atomic::atomic_write(&path, payload)
            .map_err(|e| SavePortError::Io(format!("save_slot write {}: {e}", path.display())))?;
        Ok(())
    }

    fn load_slot(&mut self, slot: i32) -> Result<Option<Vec<u8>>, SavePortError> {
        for path in self.candidate_paths(slot)? {
            match fs::read(&path) {
                Ok(bytes) => return Ok(Some(bytes)),
                Err(e) if is_not_found(&e) => continue,
                Err(e) => return Err(io_error("load_slot read", &path, e)),
            }
        }
        Ok(None)
    }

    fn list_slots(&mut self) -> Result<Vec<SaveSlot>, SavePortError> {
        let mut slots: Vec<SaveSlot> = Vec::new();
        let mut seen_ids: HashSet<i32> = HashSet::new();
        for dir in self.scan_dirs() {
            let entries = match fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(e) if is_not_found(&e) => continue,
                Err(e) => return Err(io_error("list_slots read_dir", &dir, e)),
            };
            let mut found: Vec<SaveSlot> = Vec::new();
            for entry in entries {
                let entry = entry.map_err(|e| io_error("list_slots entry", &dir, e))?;
                let file_name = entry.file_name();
                let Some(name) = file_name.to_str() else {
                    continue;
                };
                let Some(id) = parse_slot_id(name) else {
                    continue;
                };
                let metadata = fs::metadata(entry.path())
                    .map_err(|e| io_error("list_slots metadata", &entry.path(), e))?;
                if !metadata.is_file() {
                    continue;
                }
                found.push(SaveSlot {
                    id,
                    name: name.to_string(),
                    bytes: metadata.len(),
                });
            }
            found.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.name.cmp(&b.name)));
            for slot in found {
                // 默认双目录（旧根优先）与同目录重名（save3 / save03）只留先见者。
                if seen_ids.insert(slot.id) {
                    slots.push(slot);
                }
            }
        }
        slots.sort_by_key(|slot| slot.id);
        Ok(slots)
    }

    fn exists(&mut self, slot: i32) -> Result<bool, SavePortError> {
        for path in self.candidate_paths(slot)? {
            match fs::metadata(&path) {
                Ok(_) => return Ok(true),
                Err(e) if is_not_found(&e) => continue,
                Err(e) => return Err(io_error("exists metadata", &path, e)),
            }
        }
        Ok(false)
    }

    fn delete(&mut self, slot: i32) -> Result<bool, SavePortError> {
        for path in self.candidate_paths(slot)? {
            match fs::remove_file(&path) {
                Ok(()) => return Ok(true),
                Err(e) if is_not_found(&e) => continue,
                Err(e) => return Err(io_error("delete", &path, e)),
            }
        }
        Ok(false)
    }

    fn text_save(&mut self, text: &str) -> Result<(), SavePortError> {
        let path = self.text_path();
        crate::fs_atomic::atomic_write(&path, text.as_bytes())
            .map_err(|e| SavePortError::Io(format!("text_save write {}: {e}", path.display())))?;
        Ok(())
    }

    fn text_load(&mut self) -> Result<Option<String>, SavePortError> {
        let path = self.text_path();
        match fs::read(&path) {
            Ok(bytes) => decode_detected_text(&bytes)
                .map(Some)
                .map_err(|e| SavePortError::Io(format!("text_load decode {}: {e}", path.display()))),
            Err(e) if is_not_found(&e) => Ok(None),
            Err(e) => Err(io_error("text_load read", &path, e)),
        }
    }
}

/// 槽位备份代路径：第 1 代 = `saveNN.sav.bak`（对齐 Kotlin `FileSystemOps.kt:490`
/// 的 `target = "$path.bak"`），第 N≥2 代 = `saveNN.sav.bakN`。
fn backup_generation_path(target: &Path, generation: usize) -> PathBuf {
    let suffix = if generation == 1 {
        ".bak".to_string()
    } else {
        format!(".bak{generation}")
    };
    append_os_suffix(target, &suffix)
}

fn append_os_suffix(target: &Path, suffix: &str) -> PathBuf {
    let mut name = target.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// 同目录复制并刷盘到临时文件，再换名覆盖目标；失败不破坏原目标。
fn copy_replace(source: &Path, target: &Path) -> io::Result<()> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let tmp = crate::fs_atomic::unique_temp_path(parent, target);
    let outcome = (|| -> io::Result<()> {
        fs::copy(source, &tmp)?;
        fs::OpenOptions::new().write(true).open(&tmp)?.sync_all()?;
        fs::rename(&tmp, target)?;
        Ok(())
    })();
    if outcome.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    outcome
}

fn slot_target_for_restore(port: &FsSavePort, slot: i32) -> Result<PathBuf, io::Error> {
    port.write_path(slot)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))
}

impl FsSavePort {
    fn commit_staged(&mut self, slot: i32) -> io::Result<()> {
        let Some(rotation) = self.pending_rotations.get(&slot).cloned() else {
            return Ok(());
        };
        let outcome = (|| -> io::Result<()> {
            for generation in (2..=rotation.keep).rev() {
                let from = backup_generation_path(&rotation.target, generation - 1);
                let to = backup_generation_path(&rotation.target, generation);
                if from.is_file() {
                    copy_replace(&from, &to)?;
                }
            }
            fs::rename(&rotation.stage, &rotation.primary)
        })();
        if let Err(error) = outcome {
            // 备份代推进/主备份换名失败时恢复旧主档，返回 Err 即保持保存前语义。
            let restored = fs::read(&rotation.stage)
                .and_then(|old| {
                    crate::fs_atomic::atomic_write(&rotation.target, &old)
                        .map(|_| ())
                        .map_err(|e| io::Error::new(io::ErrorKind::Other, e.0))
                });
            return match restored {
                Ok(()) => Err(error),
                Err(restore) => Err(io::Error::new(
                    error.kind(),
                    format!("{error}；恢复旧主档也失败：{restore}"),
                )),
            };
        }
        self.pending_rotations.remove(&slot);
        Ok(())
    }
}

impl crate::slot_service::SlotBackup for FsSavePort {
    fn rotate_before_write(
        &mut self,
        slot: i32,
        keep: usize,
    ) -> Result<Option<String>, io::Error> {
        if slot < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid save slot {slot}"),
            ));
        }
        let target = slot_target_for_restore(self, slot)?;
        if keep == 0 || !target.is_file() {
            return Ok(None);
        }
        let primary = backup_generation_path(&target, 1);
        let stage = append_os_suffix(&primary, ".new");
        // 先写完整暂存副本；主档和上一代备份都不动。新档落盘成功后才提交。
        copy_replace(&target, &stage)?;
        self.pending_rotations.insert(
            slot,
            PendingRotation { keep, target, primary: primary.clone(), stage },
        );
        Ok(Some(primary.display().to_string()))
    }

    fn commit_rotation(&mut self, slot: i32) -> Result<(), io::Error> {
        if slot < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid save slot {slot}"),
            ));
        }
        self.commit_staged(slot)
    }

    fn abort_rotation(&mut self, slot: i32) -> Result<(), io::Error> {
        let Some(rotation) = self.pending_rotations.remove(&slot) else {
            return Ok(());
        };
        match fs::remove_file(&rotation.stage) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn restore_latest_backup(&mut self, slot: i32) -> Result<bool, io::Error> {
        if slot < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid save slot {slot}"),
            ));
        }
        let target = slot_target_for_restore(self, slot)?;
        let primary = backup_generation_path(&target, 1);
        if !primary.is_file() {
            return Ok(false);
        }
        copy_replace(&primary, &target)?;
        Ok(true)
    }
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    #[test]
    fn slot_journal_and_backup_names_share_the_single_slot_name_rule() {
        assert_eq!(slot_name(0), "save00.sav");
        assert_eq!(slot_name(42), "save42.sav");
        assert_eq!(slot_journal_name(0), "save00.sav.journal");
        assert_eq!(slot_journal_name(42), "save42.sav.journal");
        let target = PathBuf::from("root/sav/save07.sav");
        assert_eq!(backup_generation_path(&target, 1), PathBuf::from("root/sav/save07.sav.bak"));
        assert_eq!(backup_generation_path(&target, 3), PathBuf::from("root/sav/save07.sav.bak3"));
    }
}
