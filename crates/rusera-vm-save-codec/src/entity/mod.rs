//! 实体内核域（Kotlin `core-vm/.../core/entity/**` 完整 Rust 化）。
//!
//! 覆盖 13 个 Kotlin 文件 + commonMain 契约：
//! - [`id_codec`]：EntityId 位域编解码（v6.1-u ABI-1）；
//! - [`contracts`]：Component/Relationship/Archetype 声明 + [`IEntityKernel`] / [`ICharaSlotProjector`] 端口；
//! - [`kernel`]：SoA 列式实体内核（快照/恢复/替换）；
//! - [`snapshot`] / [`payload_codec`]：中间快照与 `.rt2` 实体段大端编解码；
//! - [`package_registry`]：包短 ID 注册表（身份层）；
//! - [`remap_table`] / [`import_plan`]：跨设备重映射与导入计划；
//! - [`deriver`]：确定性实体派生；
//! - [`query_plan`]：QueryPlan 执行器 + KernelQueryApi；
//! - [`virtual_chara_no`]：虚拟 NO 注册表 + 角色下标解析器；
//! - [`relation_sync`]：原生 RELATION 矩阵 ↔ 实体图投影同步器；
//! - （Active Roster Pinning 的旧 fake 原型已删除：生产实现统一收敛于
//!   [`real_chara_projector::RealCharaSlotProjector`]，不再保留第二套 roster 映射）；
//! - [`real_chara_projector`]：生产角色槽投射桥（store 端口可注入）。
//!
//! 领域语义全部收敛在本 crate；runtime/session 只做装配与 store 适配器。

pub mod beio;
pub mod contracts;
pub mod deriver;
pub mod error;
pub mod id_codec;
pub mod import_plan;
pub mod kernel;
pub mod package_registry;
pub mod payload_codec;
pub mod query_plan;
pub mod real_chara_projector;
pub mod relation_sync;
pub mod remap_table;
pub mod snapshot;
pub mod virtual_chara_no;

pub use contracts::{
    ComponentFieldSpec, ComponentFieldType, ComponentSchema, EntityArchetype, EntityLifecycle,
    ICharaSlotProjector, IEntityKernel, RelationshipSchema,
};
pub use deriver::DeterministicDeriver;
pub use error::{EntityError, EntityErrorKind, RegistryConflictError, RegistryConflictKind};
pub use id_codec::{EntityIdCodec, CORE_PKG_SHORT_ID, MAX_GENERATION, MAX_PKG_SHORT_ID, NULL};
pub use import_plan::EntityIdImportPlan;
pub use kernel::EntityKernel;
pub use package_registry::{
    PackageRegistrySnapshot, PackageShortIdRegistry, CORE_PACKAGE_ID, FORMAT_VERSION as REGISTRY_FORMAT_VERSION,
    MAGIC as REGISTRY_MAGIC,
};
pub use payload_codec as entity_payload;
pub use query_plan::{
    EntityState, IntCompareOp, KernelQueryApi, QueryExpr, QueryPlan, QueryPlanExecutor,
    StrCompareOp, EntityRefCompareOp,
};
pub use real_chara_projector::{
    CharaStorePort, CharaStoreRelationBridge, NativeCharaField, RealCharaSlotProjector,
};
pub use relation_sync::{
    RelationProjectionBridge, RelationProjectionSynchronizer, RelationWriteBackReport, RosterRow,
    UnwrittenChange, UnwrittenReason,
};
pub use remap_table::EntityIdRemapTable;
pub use snapshot::{
    EdgeSnapshot, EntitySnapshot, FieldSnapshot, IntLongPair, IntStringPair, SlotSnapshot,
};
pub use virtual_chara_no::{
    VirtualCharaIndexResolver, VirtualCharaNoRegistry, VirtualNoSnapshot, VIRTUAL_NO_BASE,
};

/// 字段/关系/原型名大写归一（与 Kotlin `String.uppercase()` 对 ASCII 标识符同构；
/// 走共享大小写表，避免宿主 Locale 差异）。
pub(crate) fn upper_key(name: &str) -> String {
    // 组件字段/关系名常见纯 ASCII：一次分配完成大写，避免三层 UTF-16 临时分配。
    if name.is_ascii() {
        return name.to_ascii_uppercase();
    }
    let units: Vec<u16> = name.encode_utf16().collect();
    String::from_utf16_lossy(&rusera_vm_text::case::upper_units(&units))
}

/// 热路径零分配规范键：纯 ASCII 且已是大写时直接借用；含小写 ASCII 才 `to_ascii_uppercase`；
/// 非 ASCII 走共享大小写表（与 Kotlin `String.uppercase()` 同口径）。
/// 语义恒等于 [`upper_key`] 的结果，供 `get_*/set_*/add_relation` 等按 `&str` 查表用。
pub fn canonical_key(name: &str) -> std::borrow::Cow<'_, str> {
    if name.is_ascii() {
        if name.bytes().any(|b| b.is_ascii_lowercase()) {
            std::borrow::Cow::Owned(name.to_ascii_uppercase())
        } else {
            std::borrow::Cow::Borrowed(name)
        }
    } else {
        std::borrow::Cow::Owned(upper_key(name))
    }
}

#[cfg(test)]
mod upper_key_regression_tests {
    use super::*;

    #[test]
    fn ascii_fast_path_matches_shared_upper_table_including_mixed_unicode() {
        for name in ["", "avatar.id", "Master", "__native_chara__", "NO", "x-y_Z9"] {
            let units: Vec<u16> = name.encode_utf16().collect();
            assert_eq!(upper_key(name), String::from_utf16_lossy(&rusera_vm_text::case::upper_units(&units)), "{name}");
            assert_eq!(upper_key(name), name.to_uppercase());
        }
        for name in ["Ｍａｓｔｅｒ", "関係", "Straße", "İstanbul", "café"] {
            let units: Vec<u16> = name.encode_utf16().collect();
            assert_eq!(upper_key(name), String::from_utf16_lossy(&rusera_vm_text::case::upper_units(&units)), "{name}");
        }
    }

    #[test]
    fn canonical_key_borrows_canonical_ascii_and_matches_upper_key() {
        for name in ["", "LEVEL", "NO", "KIN", "Master", "avatar.id", " Μ", "関係", "Straße", "İstanbul"] {
            assert_eq!(canonical_key(name).as_ref(), upper_key(name).as_str(), "{name}");
        }
        assert!(matches!(canonical_key("LEVEL"), std::borrow::Cow::Borrowed("LEVEL")));
        assert!(matches!(canonical_key("level"), std::borrow::Cow::Owned(_)));
    }
}
