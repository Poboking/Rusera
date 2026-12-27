//! 宿主文件系统边界：本 crate 中唯一直接触达 `std::fs` / `SavePort` 的实现模块。
//!
//! `std-fs`（由默认 `c-abi` 隐含开启）只负责让 [`StdHostFs`] 接真实宿主实现；
//! `--no-default-features` 关闭它后，`handle` 的文件/快照/槽位分发仍只调用注入的
//! [`HostFs`] trait（可注入纯内存或平台 SAF 实现）；仅默认 [`StdHostFs`] 的文件与
//! 保存端口工厂明确返回 `Unsupported`/“built without std-fs”，不会静默 no-op。
//!
//! [`HostFs`] 是分发层唯一文件/保存端口；[`StdHostFs`] 为标准宿主适配器。
//! 可在构造句柄时注入自定义实现（测试可用内存实现，Android 可接 SAF/URI 适配器），
//! 业务分发不感知 `FsSavePort`、`std::fs` 或 `.snap/.sav` 同目录布局；快照父目录策略与
//! 槽位目录布局都留在 trait 默认实现/ `StdHostFs` 中。

use std::io;
use std::path::{Path, PathBuf};

use rusera_vm_ports::save::SavePort;
use rusera_vm_save::slot_service::SlotBackup;

/// 经 canonicalize 解析后的 ERBC 三文件真实路径。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedErbcPaths {
    pub erbc: PathBuf,
    pub meta: PathBuf,
    pub stmt_idx: PathBuf,
}

/// 可注入的宿主文件/保存端口。
pub trait HostFs: Send + Sync {
    fn open_artifact_probe(&self, path: &str) -> io::Result<(bool, Vec<u8>)>;
    fn read_magic4(&self, path: &Path) -> Option<[u8; 4]>;
    fn read_file(&self, path: &Path) -> io::Result<Vec<u8>>;
    fn resolve_erbc_paths(
        &self,
        erbc_path: &str,
        meta_path: &str,
        stmt_path: &str,
    ) -> Result<ResolvedErbcPaths, String>;
    fn create_save_port(&self, root: PathBuf) -> Result<Box<dyn SavePort>, String>;
    fn create_backup_port(&self, root: PathBuf) -> Result<Box<dyn SlotBackup>, String>;
    /// 快照写档端口：默认把槽位 `.sav` 与快照 `.snap` 放在同一父目录。
    ///
    /// 父目录推导属于默认宿主布局策略，留在 trait 边界；kernel 分发只传快照路径。
    /// 平台宿主（如 Android SAF/URI）可覆盖为任意存储实现，域逻辑无需感知目录。
    fn create_snapshot_port(&self, snapshot_path: &Path) -> Result<Box<dyn SavePort>, String> {
        self.create_save_port(snapshot_save_root(snapshot_path))
    }
    /// 快照备份端口；默认与 [`HostFs::create_snapshot_port`] 使用同一父目录。
    fn create_snapshot_backup_port(
        &self,
        snapshot_path: &Path,
    ) -> Result<Box<dyn SlotBackup>, String> {
        self.create_backup_port(snapshot_save_root(snapshot_path))
    }
}

/// 默认宿主布局：快照同目录承载槽位；空/无父目录回落到当前目录 `.`。
fn snapshot_save_root(snapshot_path: &Path) -> PathBuf {
    snapshot_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

/// 标准宿主适配器：真实 `std::fs` + `FsSavePort`；未开 `std-fs` 时文件方法明确失败。
#[derive(Debug, Clone, Copy, Default)]
pub struct StdHostFs;

impl HostFs for StdHostFs {
    fn open_artifact_probe(&self, path: &str) -> io::Result<(bool, Vec<u8>)> {
        open_artifact_probe(path)
    }

    fn read_magic4(&self, path: &Path) -> Option<[u8; 4]> {
        read_magic4(path)
    }

    fn read_file(&self, path: &Path) -> io::Result<Vec<u8>> {
        read_file(path)
    }

    fn resolve_erbc_paths(
        &self,
        erbc_path: &str,
        meta_path: &str,
        stmt_path: &str,
    ) -> Result<ResolvedErbcPaths, String> {
        resolve_erbc_paths(erbc_path, meta_path, stmt_path)
    }

    fn create_save_port(&self, root: PathBuf) -> Result<Box<dyn SavePort>, String> {
        #[cfg(feature = "std-fs")]
        {
            Ok(Box::new(save_port(root)))
        }
        #[cfg(not(feature = "std-fs"))]
        {
            let _ = root;
            Err("rusera-kernel-ffi built without std-fs feature".to_string())
        }
    }

    fn create_backup_port(&self, root: PathBuf) -> Result<Box<dyn SlotBackup>, String> {
        #[cfg(feature = "std-fs")]
        {
            Ok(Box::new(save_port(root)))
        }
        #[cfg(not(feature = "std-fs"))]
        {
            let _ = root;
            Err("rusera-kernel-ffi built without std-fs feature".to_string())
        }
    }
}

/// 只读探测 4 字节魔数；非 ERBC 才继续读余下全部字节。
#[cfg_attr(not(any(test, feature = "std-fs")), allow(dead_code))]
pub(crate) fn read_artifact_probe<R: io::Read>(reader: &mut R) -> io::Result<(bool, Vec<u8>)> {
    let mut head = Vec::with_capacity(4);
    let mut buf = [0u8; 4];
    while head.len() < 4 {
        let n = reader.read(&mut buf[..4 - head.len()])?;
        if n == 0 {
            break;
        }
        head.extend_from_slice(&buf[..n]);
    }
    if head == b"ERBC" {
        return Ok((true, Vec::new()));
    }
    let mut bytes = head;
    reader.read_to_end(&mut bytes)?;
    Ok((false, bytes))
}

#[cfg(feature = "std-fs")]
mod enabled {
    use super::*;
    use std::fs::File;
    use std::io::Read as _;

    pub(crate) fn open_artifact_probe(path: &str) -> io::Result<(bool, Vec<u8>)> {
        let mut file = File::open(path)?;
        read_artifact_probe(&mut file)
    }

    /// 只读 4 字节魔数；短文件/打开失败返回 `None`，由调用方按既有 ERIM/IO 路径处理。
    pub(crate) fn read_magic4(path: &Path) -> Option<[u8; 4]> {
        let mut f = File::open(path).ok()?;
        let mut head = [0u8; 4];
        f.read_exact(&mut head).ok()?;
        Some(head)
    }

    pub(crate) fn read_file(path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }

    /// 打开真实宿主保存端口；根目录与快照同目录的既有约定只存在于本模块。
    pub(crate) fn save_port(root: std::path::PathBuf) -> rusera_vm_save::fs_port::FsSavePort {
        rusera_vm_save::fs_port::FsSavePort::new(root)
    }

    fn resolve_regular(label: &str, supplied: &str) -> Result<PathBuf, String> {
        let supplied_path = Path::new(supplied);
        let canon = supplied_path
            .canonicalize()
            .map_err(|e| format!("{label}: supplied sidecar {supplied} unavailable: {e}"))?;
        if !canon.is_file() {
            return Err(format!(
                "{label}: supplied sidecar {} is not a regular file",
                supplied_path.display()
            ));
        }
        Ok(canon)
    }

    pub(crate) fn resolve_erbc_paths(
        erbc_path: &str,
        meta_path: &str,
        stmt_path: &str,
    ) -> Result<ResolvedErbcPaths, String> {
        let erbc_raw = Path::new(erbc_path);
        let erbc = erbc_raw
            .canonicalize()
            .map_err(|e| format!("erbc: supplied {erbc_path} unavailable: {e}"))?;
        if !erbc.is_file() {
            return Err(format!(
                "erbc: supplied {} is not a regular file",
                erbc_raw.display()
            ));
        }
        Ok(ResolvedErbcPaths {
            erbc,
            meta: resolve_regular("meta", meta_path)?,
            stmt_idx: resolve_regular("stmt_idx", stmt_path)?,
        })
    }

    #[cfg(test)]
    pub(crate) fn validate_erbc_sidecars(
        erbc_path: &str,
        meta_path: &str,
        stmt_path: &str,
    ) -> Result<(), String> {
        resolve_erbc_paths(erbc_path, meta_path, stmt_path).map(|_| ())
    }
}

#[cfg(all(test, feature = "std-fs"))]
pub(crate) use enabled::validate_erbc_sidecars;
#[cfg(feature = "std-fs")]
pub(crate) use enabled::{
    open_artifact_probe, read_file, read_magic4, resolve_erbc_paths, save_port,
};

#[cfg(not(feature = "std-fs"))]
fn unsupported<T>() -> io::Result<T> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "rusera-kernel-ffi built without std-fs feature",
    ))
}

#[cfg(not(feature = "std-fs"))]
mod portable {
    use super::*;

    pub(crate) fn open_artifact_probe(_path: &str) -> io::Result<(bool, Vec<u8>)> {
        unsupported()
    }

    pub(crate) fn read_magic4(_path: &Path) -> Option<[u8; 4]> {
        None
    }

    pub(crate) fn read_file(_path: &Path) -> io::Result<Vec<u8>> {
        unsupported()
    }

    pub(crate) fn resolve_erbc_paths(
        _erbc_path: &str,
        _meta_path: &str,
        _stmt_path: &str,
    ) -> Result<ResolvedErbcPaths, String> {
        Err("filesystem path resolution requires std-fs feature".to_string())
    }

    #[cfg(test)]
    pub(crate) fn validate_erbc_sidecars(
        erbc_path: &str,
        meta_path: &str,
        stmt_path: &str,
    ) -> Result<(), String> {
        resolve_erbc_paths(erbc_path, meta_path, stmt_path).map(|_| ())
    }
}

#[cfg(all(test, not(feature = "std-fs")))]
pub(crate) use portable::validate_erbc_sidecars;
#[cfg(not(feature = "std-fs"))]
pub(crate) use portable::{open_artifact_probe, read_file, read_magic4, resolve_erbc_paths};

#[cfg(all(test, not(feature = "std-fs")))]
mod tests {
    use super::*;

    #[test]
    fn portable_build_reports_unsupported_instead_of_silent_success() {
        let p = Path::new("not-present.erbc");
        let e = open_artifact_probe("not-present.erbc").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::Unsupported);
        assert_eq!(read_magic4(p), None);
        let e = read_file(p).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::Unsupported);
        let e = validate_erbc_sidecars("a", "b", "c").unwrap_err();
        assert!(e.contains("std-fs"), "{e}");
    }
}

#[cfg(test)]
mod port_contract_tests {
    use super::*;
    use std::sync::Mutex;

    /// 只记录端口工厂收到的根目录并返回注入错误；不依赖 std-fs，默认与便携构建都编译。
    struct RootRecorder {
        roots: Mutex<Vec<PathBuf>>,
    }

    impl RootRecorder {
        fn new() -> Self {
            Self {
                roots: Mutex::new(Vec::new()),
            }
        }
    }

    impl HostFs for RootRecorder {
        fn open_artifact_probe(&self, _path: &str) -> io::Result<(bool, Vec<u8>)> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "recorder"))
        }
        fn read_magic4(&self, _path: &Path) -> Option<[u8; 4]> {
            None
        }
        fn read_file(&self, _path: &Path) -> io::Result<Vec<u8>> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "recorder"))
        }
        fn resolve_erbc_paths(
            &self,
            _erbc_path: &str,
            _meta_path: &str,
            _stmt_path: &str,
        ) -> Result<ResolvedErbcPaths, String> {
            Err("recorder".to_string())
        }
        fn create_save_port(&self, root: PathBuf) -> Result<Box<dyn SavePort>, String> {
            self.roots.lock().unwrap().push(root);
            Err("injected snapshot save port".to_string())
        }
        fn create_backup_port(&self, root: PathBuf) -> Result<Box<dyn SlotBackup>, String> {
            self.roots.lock().unwrap().push(root);
            Err("injected snapshot backup port".to_string())
        }
    }

    #[test]
    fn snapshot_parent_layout_is_a_trait_policy_and_custom_hosts_receive_it() {
        let host = RootRecorder::new();
        let e = host
            .create_snapshot_port(Path::new("game/saves/slot.snap"))
            .err()
            .expect("recorder rejects port creation");
        assert_eq!(e, "injected snapshot save port");
        let e = host
            .create_snapshot_backup_port(Path::new("game/saves/slot.snap"))
            .err()
            .expect("recorder rejects backup creation");
        assert_eq!(e, "injected snapshot backup port");
        let roots = host.roots.lock().unwrap();
        assert_eq!(roots.len(), 2);
        assert!(roots.iter().all(|r| r == Path::new("game/saves")));

        assert_eq!(snapshot_save_root(Path::new("slot.snap")), Path::new("."));
        assert_eq!(
            snapshot_save_root(Path::new("game/slot.snap")),
            Path::new("game")
        );
    }
}
