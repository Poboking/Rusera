//! 实体内核域错误（Kotlin `core/entity/**` 的 `IllegalArgumentException` /
//! `IllegalStateException` / `RegistryConflictException` 在 Rust 侧的统一承载）。
//!
//! 语义信源：`EntityKernel.kt`、`PackageShortIdRegistry.kt:206`、`EntityIdImportPlan.kt`。
//! 错误消息只进诊断；调用方按 [`EntityErrorKind`] / [`RegistryConflictKind`] 分流，
//! 不解析文本（注册表合并的「身份冲突」与「快照损坏」在类型层已可区分）。

use std::fmt;

/// 实体域失败分类。新增变体时调用方应保留通配分支。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntityErrorKind {
    /// 参数/声明不合法（越域、空名、重复声明等）。
    InvalidArgument,
    /// 当前状态不允许该操作（非空内核 restore 等）。
    InvalidState,
    /// 引用的原型/关系类型/字段未注册。
    NotFound,
    /// 槽位、短 ID、条目数等容量上界耗尽。
    CapacityExceeded,
    /// 字节流结构不合法（魔数/版本/非法标记/尾部残留等）。
    InvalidFormat,
    /// 字节流在中途截断。
    Truncated,
    /// 身份冲突（跨设备导入短 ID 分裂等），重试/合并裁决用。
    Conflict,
    /// 尚未细分类的旧调用点。
    Other,
}

impl EntityErrorKind {
    fn label(self) -> &'static str {
        match self {
            Self::InvalidArgument => "invalid-argument",
            Self::InvalidState => "invalid-state",
            Self::NotFound => "not-found",
            Self::CapacityExceeded => "capacity-exceeded",
            Self::InvalidFormat => "invalid-format",
            Self::Truncated => "truncated",
            Self::Conflict => "conflict",
            Self::Other => "other",
        }
    }
}

/// 实体域失败：分类 + 诊断消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityError {
    pub kind: EntityErrorKind,
    pub message: String,
}

impl EntityError {
    pub fn new(message: impl Into<String>) -> Self {
        Self::with_kind(EntityErrorKind::Other, message)
    }

    pub fn with_kind(kind: EntityErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for EntityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.kind == EntityErrorKind::Other {
            f.write_str(&self.message)
        } else {
            write!(f, "[{}] {}", self.kind.label(), self.message)
        }
    }
}

impl std::error::Error for EntityError {}

/// 注册表合并失败分类：冲突与损坏不再共用一个无类型消息。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistryConflictKind {
    /// 同包名在本机与导入快照中短 ID 不同。
    PackageIdCollision,
    /// 同短 ID 在本机与导入快照中属于不同包名。
    ShortIdCollision,
    /// 导入快照本身无法解码/校验失败（损坏或截断），携带原始分类。
    InvalidSnapshot(EntityErrorKind),
}

/// 注册表合并冲突（同包异 ID / 同 ID 异包）或导入快照损坏。
/// Kotlin `RegistryConflictException`（`PackageShortIdRegistry.kt:206`）——装载期拒绝，不静默择一。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryConflictError {
    pub kind: RegistryConflictKind,
    pub message: String,
}

impl RegistryConflictError {
    /// 身份冲突（默认分类为同包异 ID；具体冲突点用 [`Self::package_id_collision`] / [`Self::short_id_collision`]）。
    pub fn new(message: impl Into<String>) -> Self {
        Self::package_id_collision(message)
    }

    pub fn package_id_collision(message: impl Into<String>) -> Self {
        Self {
            kind: RegistryConflictKind::PackageIdCollision,
            message: message.into(),
        }
    }

    pub fn short_id_collision(message: impl Into<String>) -> Self {
        Self {
            kind: RegistryConflictKind::ShortIdCollision,
            message: message.into(),
        }
    }

    /// 导入快照解码失败：保留原始 [`EntityError`] 分类，不再伪装成身份冲突。
    pub fn invalid_snapshot(error: EntityError) -> Self {
        Self {
            kind: RegistryConflictKind::InvalidSnapshot(error.kind),
            message: error.message,
        }
    }

    /// 是否为真正的身份冲突（而非损坏快照）。
    pub fn is_identity_conflict(&self) -> bool {
        matches!(
            self.kind,
            RegistryConflictKind::PackageIdCollision | RegistryConflictKind::ShortIdCollision
        )
    }
}

impl fmt::Display for RegistryConflictError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RegistryConflictError {}

impl From<RegistryConflictError> for EntityError {
    fn from(e: RegistryConflictError) -> Self {
        let kind = match e.kind {
            RegistryConflictKind::InvalidSnapshot(inner) => inner,
            RegistryConflictKind::PackageIdCollision | RegistryConflictKind::ShortIdCollision => {
                EntityErrorKind::Conflict
            }
        };
        EntityError::with_kind(kind, e.message)
    }
}

impl From<crate::entity::beio::BeReadError> for EntityError {
    fn from(e: crate::entity::beio::BeReadError) -> Self {
        let kind = match e.kind {
            crate::entity::beio::BeReadErrorKind::Truncated { .. } => EntityErrorKind::Truncated,
            crate::entity::beio::BeReadErrorKind::InvalidUtf8 => EntityErrorKind::InvalidFormat,
        };
        EntityError::with_kind(kind, e.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::import_plan::EntityIdImportPlan;
    use crate::entity::package_registry::PackageShortIdRegistry;

    #[test]
    fn registry_merge_distinguishes_corruption_from_identity_conflict() {
        let mut registry = PackageShortIdRegistry::new();
        registry.allocate("mod.a").unwrap();
        let corrupt = registry.merge_snapshot(&[0u8; 20]).unwrap_err();
        assert!(
            matches!(corrupt.kind, RegistryConflictKind::InvalidSnapshot(_)),
            "{corrupt:?}"
        );
        assert!(!corrupt.is_identity_conflict());
        let entity: EntityError = corrupt.into();
        assert_eq!(entity.kind, EntityErrorKind::InvalidFormat);

        let mut target = PackageShortIdRegistry::new();
        target.allocate("mod.a").unwrap(); // id 2
        let mut imported = PackageShortIdRegistry::new();
        imported.allocate("mod.b").unwrap(); // id 2，异包
        let conflict = target.merge_snapshot(&imported.encode()).unwrap_err();
        assert_eq!(conflict.kind, RegistryConflictKind::ShortIdCollision);
        assert!(conflict.is_identity_conflict());
        let entity: EntityError = conflict.into();
        assert_eq!(entity.kind, EntityErrorKind::Conflict);
    }

    #[test]
    fn import_plan_conflict_keeps_conflict_kind() {
        let mut target = PackageShortIdRegistry::new();
        target.allocate("mod.a").unwrap();
        let mut source = PackageShortIdRegistry::new();
        source.allocate("mod.z").unwrap(); // 同 ID 异包
        let error = EntityIdImportPlan::of(&target.snapshot(), &source.encode(), false).unwrap_err();
        assert_eq!(error.kind, EntityErrorKind::Conflict, "{error}");
    }
}
