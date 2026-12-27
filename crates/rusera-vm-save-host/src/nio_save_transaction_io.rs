//! Kotlin→Rust 移植：`save/NioSaveTransactionIo.kt`（[`SaveTransactionIo`] 的生产 std::fs 实现）。
//!
//! 全部路径相对 `root` 解析（根 = 游戏存档根，应用私有目录，不走 SAF）。语义逐条对齐端口契约：
//! - `read`：不存在返回 `Ok(None)`，其它读错 `Err`（Rust 端口不把错误糊成 None）；
//! - `write`：复用 [`crate::fs_atomic::atomic_write`]（同目录临时件 + `sync_all` + 原子换名），
//!   与槽位/全局写入共用唯一写核；失败即 `Err`；
//! - `fsync`：文件不存在视为成功（幂等）；
//! - `rename`：同目录定序换名，目标已存在则替换（`std::fs::rename` 在 Windows/Linux 均替换）；
//! - `delete`：幂等；
//! - `available_bytes`：探测不到 / 读数 ≤0 一律返回 [`AVAILABLE_UNKNOWN`]，**不许返 0、不许冒泡**。
//!
//! 防越界：相对路径经词法归一（`.``/`..`/前缀）后必须仍落在 `root` 内，`..` 逃逸当场 `Err`。
//!
//! 与 Kotlin 的差异（注入缝，非桩）：
//! - Kotlin 走 `FileSystemPort`（JVM/Android 后端）；Rust 本 crate 纯 std，直接 `std::fs`；
//! - 跨平台可用空间无稳定 std API，故以 `with_available_probe` 注入（宿主在桌面接
//!   `statvfs`/`GetDiskFreeSpaceEx`，Android 接 `statvfs`/`usableSpace`）；未注入时 fail-open 返哨兵；
//! - `SaveDiagnostics` 以可选引用注入（Kotlin 为静态 object）。
//!
//! 锚点：`NioSaveTransactionIo.kt:31`（类）、`:45`（resolve）、`:53`（read）、`:66`（write）、
//! `:81`（rename）、`:85`（delete）、`:99`（availableBytes）。

use std::path::{Component, Path, PathBuf};

use crate::save_diagnostics::SaveDiagnostics;
use crate::save_transaction_io::{SaveIoErrorKind, SaveTransactionIo, SaveTransactionIoError, AVAILABLE_UNKNOWN};

/// 生产事务 I/O（`NioSaveTransactionIo.kt:31`）。
pub struct NioSaveTransactionIo<'a> {
    root: PathBuf,
    available_probe: Option<Box<dyn Fn(&Path) -> i64 + Send + Sync>>,
    diagnostics: Option<&'a SaveDiagnostics>,
}

impl<'a> NioSaveTransactionIo<'a> {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: normalize_path(&root.into()),
            available_probe: None,
            diagnostics: None,
        }
    }

    /// 注入根卷可用字节探针（返回 >0 才采信；≤0/缺失按探测失败 fail-open）。
    pub fn with_available_probe<F>(mut self, probe: F) -> Self
    where
        F: Fn(&Path) -> i64 + Send + Sync + 'static,
    {
        self.available_probe = Some(Box::new(probe));
        self
    }

    pub fn with_diagnostics(mut self, diagnostics: &'a SaveDiagnostics) -> Self {
        self.diagnostics = Some(diagnostics);
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 词法归一后校验仍在根内（`NioSaveTransactionIo.kt:45` resolve）。
    fn resolve(&self, path: &str) -> Result<PathBuf, SaveTransactionIoError> {
        let p = Path::new(path);
        let joined = if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.root.join(p)
        };
        let normalized = normalize_path(&joined);
        if !normalized.starts_with(&self.root) {
            return Err(SaveTransactionIoError::new(
                SaveIoErrorKind::InvalidPath,
                format!("事务路径越出存档根: {path}"),
            ));
        }
        Ok(normalized)
    }

    fn note(&self, detail: &str) {
        if let Some(d) = self.diagnostics {
            // 留痕 path 位用固定 token，绝不把游戏根绝对路径塞进会随错误报告出网的缓冲。
            d.note("SAVETX", "<transactionRoot>", detail);
        }
    }
}

impl SaveTransactionIo for NioSaveTransactionIo<'_> {
    fn read(&self, path: &str) -> Result<Option<Vec<u8>>, SaveTransactionIoError> {
        let target = self.resolve(path)?;
        match std::fs::read(&target) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(SaveTransactionIoError::with_source(SaveIoErrorKind::ReadWrite, e)),
        }
    }

    fn write(&self, path: &str, bytes: &[u8]) -> Result<(), SaveTransactionIoError> {
        let target = self.resolve(path)?;
        // 单一落盘写核：避免事务成员与槽位/全局档出现两套原子性/持久化语义。
        crate::fs_atomic::atomic_write(&target, bytes)
            .map(|_| ())
            .map_err(|error| {
                SaveTransactionIoError::new(
                    SaveIoErrorKind::ReadWrite,
                    format!("事务写入 {} 失败: {error}", target.display()),
                )
            })
    }

    fn fsync(&self, path: &str) -> Result<(), SaveTransactionIoError> {
        let target = self.resolve(path)?;
        if !target.is_file() {
            return Ok(());
        }
        let file = std::fs::File::options()
            .write(true)
            .open(&target)
            .map_err(|e| SaveTransactionIoError::with_source(SaveIoErrorKind::Sync, e))?;
        file.sync_all().map_err(|e| SaveTransactionIoError::with_source(SaveIoErrorKind::Sync, e))?;
        Ok(())
    }

    fn replace_atomic(&self, path: &str, bytes: &[u8]) -> Result<(), SaveTransactionIoError> {
        let target = self.resolve(path)?;
        crate::fs_atomic::atomic_write(&target, bytes)
            .map(|_| ())
            .map_err(|error| SaveTransactionIoError::new(SaveIoErrorKind::AtomicReplace, format!("journal 原子替换失败: {error}")))
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), SaveTransactionIoError> {
        let from_path = self.resolve(from)?;
        let to_path = self.resolve(to)?;
        if let Some(parent) = to_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| SaveTransactionIoError::with_source(SaveIoErrorKind::Rename, e))?;
        }
        std::fs::rename(&from_path, &to_path).map_err(|e| SaveTransactionIoError::with_source(SaveIoErrorKind::Rename, e))?;
        Ok(())
    }

    fn delete(&self, path: &str) -> Result<(), SaveTransactionIoError> {
        let target = self.resolve(path)?;
        match std::fs::remove_file(&target) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(SaveTransactionIoError::with_source(SaveIoErrorKind::ReadWrite, e)),
        }
    }

    fn available_bytes(&self) -> i64 {
        let Some(probe) = &self.available_probe else {
            return AVAILABLE_UNKNOWN;
        };
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| probe(&self.root))) {
            Ok(free) if free > 0 => free,
            Ok(free) => {
                self.note(&format!("空间探测读数={free}（视同探测失败）"));
                AVAILABLE_UNKNOWN
            }
            Err(_) => {
                self.note("空间探测 panic（视同探测失败）");
                AVAILABLE_UNKNOWN
            }
        }
    }
}

/// 词法归一：处理 `.`/`..`/根前缀，不触碰文件系统（不要求路径存在）。
fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
            Component::RootDir => out.push(std::path::MAIN_SEPARATOR.to_string()),
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("w25-l5-nio-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn write_read_rename_delete_roundtrip_and_traversal_guard() {
        let root = temp_root("rt");
        let io = NioSaveTransactionIo::new(&root);
        io.write("save0.sav.part", b"NEW").unwrap();
        assert_eq!(io.read("save0.sav.part").unwrap(), Some(b"NEW".to_vec()));
        let leftovers: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".rusera-save-") || name.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "atomic write must not leave temp files: {leftovers:?}");
        io.rename("save0.sav.part", "save0.sav").unwrap();
        assert_eq!(io.read("save0.sav").unwrap(), Some(b"NEW".to_vec()));
        assert!(io.read("save0.sav.part").unwrap().is_none());
        io.fsync("save0.sav").unwrap();
        io.delete("save0.sav").unwrap();
        assert!(io.read("save0.sav").unwrap().is_none());
        // 幂等删除。
        io.delete("save0.sav").unwrap();
        // `..` 逃逸被拒。
        assert!(io.write("../escape.bin", b"x").is_err());
        assert!(io.read("../escape.bin").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn available_bytes_fail_open_without_probe_and_with_nonpositive() {
        let root = temp_root("av");
        let io = NioSaveTransactionIo::new(&root);
        assert_eq!(io.available_bytes(), AVAILABLE_UNKNOWN);
        let io2 = NioSaveTransactionIo::new(&root).with_available_probe(|_| 0);
        assert_eq!(io2.available_bytes(), AVAILABLE_UNKNOWN);
        let io3 = NioSaveTransactionIo::new(&root).with_available_probe(|_| 12345);
        assert_eq!(io3.available_bytes(), 12345);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn io_errors_expose_stage_kind_and_preserve_message_and_source() {
        use std::error::Error;
        let root = temp_root("classified");
        let io = NioSaveTransactionIo::new(&root);
        let escaped = io.write("../escape.bin", b"x").unwrap_err();
        assert_eq!(escaped.kind(), SaveIoErrorKind::InvalidPath);
        assert_eq!(escaped.message(), "事务路径越出存档根: ../escape.bin");
        assert_eq!(escaped.to_string(), escaped.message());
        assert!(escaped.io_source().is_none());
        assert!(escaped.source().is_none());

        let missing = io.rename("absent.part", "target.sav").unwrap_err();
        assert_eq!(missing.kind(), SaveIoErrorKind::Rename);
        let source = missing.io_source().expect("OS rename error retained as typed io::Error");
        assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(missing.message(), source.to_string(), "展示文案保持原 OS 文案");
        assert_eq!(missing.to_string(), source.to_string());
        assert!(missing.source().is_some(), "Error::source 链保留底层 io::Error");
        let memory = crate::save_transaction_io::MemorySaveTransactionIo::new();
        let absent = SaveTransactionIo::rename(&memory, "none", "dst").unwrap_err();
        assert_eq!(absent.kind(), SaveIoErrorKind::MissingPath);
        assert_eq!(absent.message(), "rename 源缺失: none");
        let _ = std::fs::remove_dir_all(&root);
    }
}
