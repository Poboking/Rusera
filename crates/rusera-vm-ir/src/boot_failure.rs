//! 开机装载失败分类（移植自 core/loader/BootFailure.kt:36-160）。
//!
//! 宿主按 [`BootFailureKind`] 挑屏幕文案，本模块不生成排版。判定次序固定为
//! 「堆不足 > 缺失产物 > 文件系统 > 格式损坏 > 其它」：沿 `source()` 链有界扫描，
//! 外层格式异常包裹内层 `NotFound` 时仍按真实原因归类。
//!
//! 与 JVM 版差异：Rust 分配失败默认 abort/panic，没有可捕获的 `OutOfMemoryError`，
//! 故 [`BootFailureKind::HeapTooSmall`] 仅由装载期内存预检（[`crate::error::LoadError::Budget`]）
//! 或宿主显式注入触发；真实 OOM 不可经本分类捕获。明确阻塞：装载期内存预检/宿主注入在
//! rusera-vm-host（本波独占面不含 host crate），`BootFailureKind::HeapTooSmall` 已就绪待接线。

use std::error::Error;
use std::fmt;

use crate::error::LoadError;

/// 堆不足的唯一文案（移植自 BootFailure.kt:99-100；待迁入三语文案表，见项目铁律 §6）。
pub const HEAP_SHORTAGE_TEXT: &str =
    "堆不足（largeHeap 已开；挡位由系统决定，应用无法调高，仍不足请用 ≥6 GB RAM 机型）";

/// 开机装载失败分支（宿主按它选屏幕文案）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootFailureKind {
    /// 堆/内存不足（装载前预检不足；Rust 无捕获式 OOM）。
    HeapTooSmall,
    /// 产物文件不存在（program.erbc / program.meta）。
    MissingArtifact,
    /// 产物存在但容器/侧车格式坏（magic/版本/段表/计数/侧车语法）。
    CorruptArtifact,
    /// 文件存在、格式未必坏，但打不开/映射不了（占用/权限/地址空间）。
    MappingFailed,
    /// 其余运行期错误（脚本 CodeEE、装配期校验等）。
    Other,
}

/// [`BootFailure::classify_load_error`] / [`BootFailure::classify_source`] 的分类结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootFailure {
    pub kind: BootFailureKind,
    /// 装载器可读原文（一般带产物路径）；`MissingArtifact` 时为缺失路径，
    /// `HeapTooSmall` 时固定为 [`HEAP_SHORTAGE_TEXT`]。
    pub detail: Option<String>,
}

impl BootFailure {
    pub fn new(kind: BootFailureKind, detail: Option<String>) -> Self {
        Self { kind, detail }
    }

    /// 分类装载层 [`LoadError`]。
    pub fn classify_load_error(e: &LoadError) -> Self {
        match e {
            LoadError::Budget { .. } => {
                Self::new(BootFailureKind::HeapTooSmall, Some(HEAP_SHORTAGE_TEXT.to_owned()))
            }
            LoadError::Io(_) => {
                let detail = e.io_message().map(str::to_string);
                if e.io_kind() == Some(std::io::ErrorKind::NotFound) {
                    Self::new(BootFailureKind::MissingArtifact, detail)
                } else {
                    Self::new(BootFailureKind::MappingFailed, detail)
                }
            }
            LoadError::Format(_)
            | LoadError::UnsupportedVersion { .. }
            | LoadError::Truncated { .. }
            | LoadError::PoolIndex { .. }
            | LoadError::Meta(_)
            | LoadError::StmtIdx(_) => {
                Self::new(BootFailureKind::CorruptArtifact, Some(e.to_string()))
            }
        }
    }

    /// 分类底层 [`std::io::Error`]：`NotFound` → 缺失，其余（权限/占用/地址空间）→ 映射失败。
    pub fn classify_io(e: &std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::NotFound {
            Self::new(BootFailureKind::MissingArtifact, Some(e.to_string()))
        } else {
            Self::new(BootFailureKind::MappingFailed, Some(e.to_string()))
        }
    }

    /// 沿 `source()` 链有界（≤16 层）分类任意错误；无法归类进 [`BootFailureKind::Other`]。
    pub fn classify_source<E: Error + 'static>(err: &E) -> Self {
        let mut heap = false;
        let mut missing: Option<String> = None;
        let mut mapping: Option<String> = None;
        let mut corrupt: Option<String> = None;

        let mut cur: Option<&(dyn Error + 'static)> = Some(err);
        let mut depth = 0u32;
        while let Some(node) = cur {
            if let Some(le) = node.downcast_ref::<LoadError>() {
                match le {
                    LoadError::Budget { .. } => heap = true,
                    LoadError::Io(_) => {
                        let detail = le.io_message().map(str::to_string);
                        if le.io_kind() == Some(std::io::ErrorKind::NotFound) {
                            if missing.is_none() {
                                missing = detail;
                            }
                        } else if mapping.is_none() {
                            mapping = detail;
                        }
                    }
                    _ => {
                        if corrupt.is_none() {
                            corrupt = Some(le.to_string());
                        }
                    }
                }
            }
            if let Some(io) = node.downcast_ref::<std::io::Error>() {
                if io.kind() == std::io::ErrorKind::NotFound {
                    if missing.is_none() {
                        missing = Some(io.to_string());
                    }
                } else if mapping.is_none() {
                    mapping = Some(io.to_string());
                }
            }
            cur = node.source();
            depth += 1;
            if depth >= MAX_CAUSE_DEPTH {
                break;
            }
        }

        if heap {
            return Self::new(BootFailureKind::HeapTooSmall, Some(HEAP_SHORTAGE_TEXT.to_owned()));
        }
        if let Some(d) = missing {
            return Self::new(BootFailureKind::MissingArtifact, Some(d));
        }
        if let Some(d) = mapping {
            return Self::new(BootFailureKind::MappingFailed, Some(d));
        }
        if let Some(d) = corrupt {
            return Self::new(BootFailureKind::CorruptArtifact, Some(d));
        }
        Self::new(BootFailureKind::Other, Some(err.to_string()))
    }
}

/// `cause` 链最多看这么多层（正常链路 ≤4：包装 → IO → …）。
const MAX_CAUSE_DEPTH: u32 = 16;

impl fmt::Display for BootFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.kind {
            BootFailureKind::HeapTooSmall => "heap-too-small",
            BootFailureKind::MissingArtifact => "missing-artifact",
            BootFailureKind::CorruptArtifact => "corrupt-artifact",
            BootFailureKind::MappingFailed => "mapping-failed",
            BootFailureKind::Other => "other",
        };
        match &self.detail {
            Some(d) => write!(f, "{kind}: {d}"),
            None => write!(f, "{kind}"),
        }
    }
}

impl std::error::Error for BootFailure {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_not_found_is_missing_others_mapping() {
        let nf = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert_eq!(BootFailure::classify_io(&nf).kind, BootFailureKind::MissingArtifact);
        let perm = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert_eq!(BootFailure::classify_io(&perm).kind, BootFailureKind::MappingFailed);
    }

    #[test]
    fn load_error_family_mapping() {
        assert_eq!(
            BootFailure::classify_load_error(&LoadError::Format("bad magic".into())).kind,
            BootFailureKind::CorruptArtifact
        );
        let budget = LoadError::Budget { requested: 1, committed: 0, limit: 1 };
        let b = BootFailure::classify_load_error(&budget);
        assert_eq!(b.kind, BootFailureKind::HeapTooSmall);
        assert_eq!(b.detail.as_deref(), Some(HEAP_SHORTAGE_TEXT));
        assert_eq!(
            BootFailure::classify_load_error(&LoadError::Io("open failed".into())).kind,
            BootFailureKind::MappingFailed
        );
        let nf = LoadError::from(std::io::Error::from(std::io::ErrorKind::NotFound));
        assert_eq!(nf.io_kind(), Some(std::io::ErrorKind::NotFound));
        assert_eq!(nf.io_message(), Some("entity not found"));
        assert_eq!(nf.to_string(), "io: entity not found");
        let classified = BootFailure::classify_load_error(&nf);
        assert_eq!(classified.kind, BootFailureKind::MissingArtifact);
        assert_eq!(classified.detail.as_deref(), Some("entity not found"));
        assert_eq!(BootFailure::classify_source(&nf).kind, BootFailureKind::MissingArtifact);
    }

    #[test]
    fn source_chain_classifies_concrete_errors() {
        let nf = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert_eq!(BootFailure::classify_source(&nf).kind, BootFailureKind::MissingArtifact);
        let fmt = LoadError::Format("bad magic".into());
        assert_eq!(BootFailure::classify_source(&fmt).kind, BootFailureKind::CorruptArtifact);
        let budget = LoadError::Budget { requested: 1, committed: 0, limit: 1 };
        assert_eq!(BootFailure::classify_source(&budget).kind, BootFailureKind::HeapTooSmall);
    }
}
