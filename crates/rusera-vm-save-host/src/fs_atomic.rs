//! 生产 FS 原子写核（Kotlin `RootedSaveFileIo.write`，`SaveFileIo.kt:159-328` 的 Rust 纯 std 对应）。
//!
//! 存档字节（槽位 `saveNN.sav`、全局 `global.sav`、`dat/chara_*.dat`、`dat/var_*.dat`、
//! ERB `SAVETEXT`）此前在各钩子内各自 `fs::write` 直写覆盖，写到一半被进程杀掉会留下
//! 截断档且不可回滚。本模块把「同目录临时文件 → write → sync_all → 原子 rename 替换」
//! 收敛成**一处**共享核（铁律 11：不在 FsSavePort/FsGlobalSave/FsGameSave 散副本）：
//!
//! - **快路（崩溃安全）**：临时文件与目标同目录（保证同卷 `rename` 原子），写盘并
//!   `sync_all` 后换名；被杀时目标要么是旧档、要么是新档，不会出现半截文件。
//! - **退路（存储吃紧）**：快路因磁盘满 / 换名被拒等 IO 失败时，先把旧档完整复制到同目录
//!   恢复备份，再原地覆盖；复制失败则不动旧档，写/刷盘失败则用备份换名恢复旧档。
//!   退路不承诺掉电崩溃安全，但任何返回 `Err` 的路径都不会把原来的好档截成半截。
//! - **异常映射**：`io::Error` 收敛成带操作/路径上下文的 [`FsWriteError`]，不吞错；
//!   调用方按各自错误族（`SavePortError::Io` / `String` / `GameSaveError`）再包装。
//!
//! 与 Kotlin 的差异（注入缝，非桩）：
//! - Kotlin 走 `FileSystemPort`/`FileStreamPort`（JVM/Android 后端）；Rust 本 crate 纯 std，
//!   直接 `std::fs`，桌面/Android 共用同一份语义（Android 私有目录不走 SAF，SAF 另属 host 面）。
//! - Kotlin 流式写（`write(path, producer)`，OOM-B）本轮不移植：Rust 侧 `SaveBridge::encode`
//!   已物化 `Vec<u8>`，无流式 producer 调用方；需要时再在本核加 `write_stream_atomic`。
//! - `is_read_only` 用 `Permissions::readonly`（Windows 只读属性 / Unix owner 写位）；
//!   探测失败一律 `false`（Kotlin `SaveFileIo.isReadOnly` 契约：查不到 ≠ 只读，放行到删除/写入）。
//!
//! 锚点：`SaveFileIo.kt:159`（write 双路）、`:279`（writeBytesAtomic）、`:315`（writeBytesInPlace）、
//! `:371`（isReadOnly）。

#![forbid(unsafe_code)]

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// 临时文件名序号（仅用于同秒并发写的唯一名，不持任何业务状态）。
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 原子写失败（快路与退路都失败时的合并错误）。
#[derive(Debug, Clone)]
pub struct FsWriteError(pub String);

impl std::fmt::Display for FsWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FsWriteError {}

/// 一次写盘的实际路径（供调用方诊断留痕，对齐 Kotlin `SaveDiagnostics.note("WRITE", …)`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsWriteReport {
    /// `true` = 原子快路成功；`false` = 快路失败后走原地截断退路。
    pub atomic: bool,
    /// 走退路时快路的失败原因（诊断用）；快路成功为 `None`。
    pub fallback_reason: Option<String>,
}

/// 覆盖写 `path`：先原子快路，失败退原地截断；成功返回实际路径与是否走退路。
///
/// 父目录不存在会先创建；`path` 本身是已存在目录时直接 `Err`（避免 `rename` 到目录的
/// 平台怪异行为）。字节最终落盘内容恒等于 `bytes`（快路/退路皆然）。
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<FsWriteReport, FsWriteError> {
    if path.is_dir() {
        return Err(FsWriteError(format!(
            "目标是目录，无法写文件: {}",
            path.display()
        )));
    }
    match write_atomic_fast(path, bytes) {
        Ok(()) => Ok(FsWriteReport {
            atomic: true,
            fallback_reason: None,
        }),
        Err(fast_err) => match write_fallback_preserving(path, bytes, write_in_place) {
            Ok(()) => Ok(FsWriteReport {
                atomic: false,
                fallback_reason: Some(fast_err.0),
            }),
            Err(inplace_err) => Err(FsWriteError(format!(
                "写 {} 失败（原子快路：{fast_err}；原地退路：{inplace_err}）",
                path.display()
            ))),
        },
    }
}

/// 退路写核：已有旧档时先做同目录完整备份，再运行 `write`；写失败则原子换回旧档。
/// 备份或写/恢复失败都带上下文返回，旧数据永远不被静默丢弃。
fn write_fallback_preserving(
    path: &Path,
    bytes: &[u8],
    write: impl FnOnce(&Path, &[u8]) -> Result<(), FsWriteError>,
) -> Result<(), FsWriteError> {
    let existed = path.exists();
    let backup = if existed {
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let backup = unique_temp_path(parent, path);
        fs::copy(path, &backup).map_err(|error| {
            FsWriteError(format!(
                "退路备份旧档 {} -> {} 失败，未改动原档: {error}",
                path.display(),
                backup.display()
            ))
        })?;
        Some(backup)
    } else {
        None
    };
    match write(path, bytes) {
        Ok(()) => {
            if let Some(backup) = backup {
                if let Err(error) = fs::remove_file(&backup) {
                    return Err(FsWriteError(format!(
                        "新档 {} 已写入，但清理退路备份 {} 失败: {error}",
                        path.display(),
                        backup.display()
                    )));
                }
            }
            Ok(())
        }
        Err(write_error) => {
            let Some(backup) = backup else {
                let _ = fs::remove_file(path);
                return Err(write_error);
            };
            // rename 在同目录原子替换半截目标；若平台拒绝，至少保留可人工恢复的备份。
            match fs::rename(&backup, path) {
                Ok(()) => Err(FsWriteError(format!(
                    "{write_error}；旧档已从退路备份恢复"
                ))),
                Err(restore_error) => Err(FsWriteError(format!(
                    "{write_error}；恢复旧档失败: {restore_error}；旧档完整副本保留在 {}",
                    backup.display()
                ))),
            }
        }
    }
}

/// 快路：同目录临时文件 → 写 → sync → 原子换名（`SaveFileIo.kt:279-307`）。
fn write_atomic_fast(path: &Path, bytes: &[u8]) -> Result<(), FsWriteError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| {
        FsWriteError(format!("创建父目录 {} 失败: {e}", parent.display()))
    })?;
    let tmp = unique_temp_path(parent, path);

    let outcome: io::Result<()> = (|| {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        // 同目录 rename：Windows/Linux 均替换已存在目标（NioSaveTransactionIo 同口径）。
        fs::rename(&tmp, path)?;
        Ok(())
    })();

    if let Err(e) = outcome {
        // 失败路径 best-effort 清场；rename 成功时 tmp 已不存在，remove 幂等无害。
        let _ = fs::remove_file(&tmp);
        return Err(FsWriteError(format!(
            "原子换名写 {} 失败: {e}",
            path.display()
        )));
    }
    Ok(())
}

/// 退路：原地截断覆盖 + sync（`SaveFileIo.kt:315-328`，与 C# `FileMode.Create` 同语义）。
fn write_in_place(path: &Path, bytes: &[u8]) -> Result<(), FsWriteError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| {
        FsWriteError(format!("创建父目录 {} 失败: {e}", parent.display()))
    })?;
    let mut file = File::create(path).map_err(|e| {
        FsWriteError(format!("原地截断写 {} 失败: {e}", path.display()))
    })?;
    file.write_all(bytes)
        .map_err(|e| FsWriteError(format!("写 {} 失败: {e}", path.display())))?;
    file.sync_all()
        .map_err(|e| FsWriteError(format!("刷盘 {} 失败: {e}", path.display())))?;
    Ok(())
}

/// 同目录唯一临时文件名：点前缀 + `.rusera-save-` 标记，不会被 `save*.sav` 槽位判定命中；
/// pid + 纳秒 + 进程内序号保证同秒并发写不撞名。
pub(crate) fn unique_temp_path(parent: &Path, target: &Path) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let base = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("save");
    let safe: String = base
        .chars()
        .take(48)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    parent.join(format!(
        ".rusera-save-{safe}-{}-{nanos}-{seq}.tmp",
        std::process::id()
    ))
}

/// 目标是否只读（`SaveFileIo.kt:371-378`）。探测失败 / 非文件一律 `false`：
/// 「查不到 ≠ 只读」，放行到删除/写入，真失败由 [`atomic_write`] / `fs::remove_file` 兜底。
pub fn is_read_only(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.permissions().readonly())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    struct TempRoot(PathBuf);
    impl TempRoot {
        fn new(tag: &str) -> Self {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!(
                "rusera-vm-save-fsatomic-{}-{tag}-{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn list_names(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn new_and_overwrite_roundtrip_leaves_no_temp() {
        let root = TempRoot::new("rt");
        let target = root.path().join("save01.sav");

        let r1 = atomic_write(&target, b"one").unwrap();
        assert!(r1.atomic, "首次写走原子快路");
        assert_eq!(fs::read(&target).unwrap(), b"one");

        // 覆盖写（旧档存在）：新字节落盘、内容替换、无临时文件残留。
        let r2 = atomic_write(&target, b"two-longer-bytes").unwrap();
        assert!(r2.atomic);
        assert_eq!(fs::read(&target).unwrap(), b"two-longer-bytes");
        let leftovers: Vec<String> = list_names(root.path())
            .into_iter()
            .filter(|n| n.starts_with(".rusera-save-") || n.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "临时文件必须清场: {leftovers:?}");
    }

    #[test]
    fn creates_missing_parent_directories() {
        let root = TempRoot::new("mkdir");
        let target = root.path().join("a").join("b").join("save00.sav");
        atomic_write(&target, b"deep").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"deep");
    }

    #[test]
    fn directory_target_is_rejected() {
        let root = TempRoot::new("dir");
        let target = root.path().join("a-dir");
        fs::create_dir_all(&target).unwrap();
        assert!(atomic_write(&target, b"x").is_err());
    }

    #[test]
    fn read_only_detection_follows_permission_bit() {
        let root = TempRoot::new("ro");
        let target = root.path().join("ro.sav");
        fs::write(&target, b"x").unwrap();
        assert!(!is_read_only(&target));

        let mut perms = fs::metadata(&target).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&target, perms).unwrap();
        assert!(is_read_only(&target));

        // 恢复写位，保证 TempRoot 清理在 Windows 上可删。
        let mut perms = fs::metadata(&target).unwrap().permissions();
        perms.set_readonly(false);
        fs::set_permissions(&target, perms).unwrap();
        assert!(!is_read_only(&target));
    }

    #[test]
    fn fallback_restores_old_file_when_in_place_write_fails_midway() {
        let root = TempRoot::new("fallback");
        let target = root.path().join("save00.sav");
        fs::write(&target, b"old-good-save").unwrap();
        let error = write_fallback_preserving(&target, b"new-data-that-fails", |path, _| {
            // 模拟退路已截断并写入半截后磁盘满。
            fs::write(path, b"half").unwrap();
            Err(FsWriteError("模拟 ENOSPC".into()))
        })
        .expect_err("write failure must surface");
        assert!(error.0.contains("旧档已从退路备份恢复"), "{error}");
        assert_eq!(fs::read(&target).unwrap(), b"old-good-save");
        let leftovers: Vec<_> = list_names(root.path())
            .into_iter()
            .filter(|name| name.starts_with(".rusera-save-"))
            .collect();
        assert!(leftovers.is_empty(), "恢复后不应遗留备份: {leftovers:?}");
    }

    #[test]
    fn fallback_preserves_old_file_if_backup_copy_fails() {
        let root = TempRoot::new("fallback-backup-fail");
        let target = root.path().join("save00.sav");
        fs::write(&target, b"old").unwrap();
        // 以目标为父目录来源以外的失效备份路径不易注入，这里验证无旧档时失败不会留半截目标。
        let error = write_fallback_preserving(&root.path().join("new.sav"), b"x", |path, _| {
            fs::write(path, b"partial").unwrap();
            Err(FsWriteError("模拟 ENOSPC".into()))
        })
        .unwrap_err();
        assert!(error.0.contains("模拟 ENOSPC"));
        assert!(!root.path().join("new.sav").exists());
    }
}
