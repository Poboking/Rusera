//! 跨设备导入的 EntityId 重映射表（Kotlin `EntityIdRemapTable.kt` 1:1 port）。
//!
//! 只做「单个 EntityId 的位域改写」最内层动作：保留 generation/handleSlot、只换 pkg 段；
//! NULL 原样透传；未映射包原样不动；非良构 Long 拒绝；映射必须单射。
//! 锚：`EntityIdRemapTable.kt:23-84`。

use std::collections::HashMap;

use crate::entity::error::EntityError;
use crate::entity::id_codec::{EntityIdCodec, CORE_PKG_SHORT_ID, MAX_PKG_SHORT_ID};

/// 旧短 ID → 新短 ID 重映射表（只含真正变化的项）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EntityIdRemapTable {
    short_id_map: HashMap<i32, i32>,
}

impl EntityIdRemapTable {
    /// 恒等表（无需重映射；remap 只做良构校验后原样返回）。锚：`:54`。
    pub fn identity() -> Self {
        Self {
            short_id_map: HashMap::new(),
        }
    }

    /// 构造重映射表。逐项 fail-closed：域合法、1 号内核包不参与、映射单射、恒等项允许。
    /// 锚：`EntityIdRemapTable.kt:62-82`。
    pub fn of(mappings: HashMap<i32, i32>) -> Result<Self, EntityError> {
        if mappings.is_empty() {
            return Ok(Self::identity());
        }
        let mut seen_targets: HashMap<i32, i32> = HashMap::new();
        // 诊断顺序只由源短 ID 决定，不随 HashMap 随机种子变化。
        let mut ordered: Vec<(i32, i32)> = mappings.iter().map(|(&old, &new)| (old, new)).collect();
        ordered.sort_unstable_by_key(|(old, _)| *old);
        for (old, new) in ordered {
            if !(1..=MAX_PKG_SHORT_ID).contains(&old) {
                return Err(EntityError::new(format!(
                    "重映射源短 ID 越域: {old}（合法 1..{MAX_PKG_SHORT_ID}）"
                )));
            }
            if !(1..=MAX_PKG_SHORT_ID).contains(&new) {
                return Err(EntityError::new(format!(
                    "重映射目标短 ID 越域: {new}（源 {old}）"
                )));
            }
            if old == CORE_PKG_SHORT_ID || new == CORE_PKG_SHORT_ID {
                return Err(EntityError::new(format!(
                    "内核包短 ID 1 不参与跨设备重映射：{old} → {new}"
                )));
            }
            if let Some(&prev) = seen_targets.get(&new) {
                return Err(EntityError::new(format!(
                    "重映射目标短 ID {new} 被两个源复用：{prev} 与 {old}（等价于合并两个独立分支的实体集合，v1 不支持）"
                )));
            }
            seen_targets.insert(new, old);
        }
        Ok(Self {
            short_id_map: mappings,
        })
    }

    /// 旧短 ID → 新短 ID（不可变副本）。锚：`:27`。
    pub fn mappings(&self) -> &HashMap<i32, i32> {
        &self.short_id_map
    }

    pub fn is_empty(&self) -> bool {
        self.short_id_map.is_empty()
    }

    /// 该旧短 ID 的目标；未映射 = None。锚：`:32`。
    pub fn target_short_id_of(&self, old_short_id: i32) -> Option<i32> {
        self.short_id_map.get(&old_short_id).copied()
    }

    /// 重映射一个 EntityId。NULL 原样返回；未映射包原样返回；其余只换 pkg 段。
    /// 非 NULL 但非良构返回 [`EntityError`]。锚：`EntityIdRemapTable.kt:42-50`。
    pub fn remap(&self, id: i64) -> Result<i64, EntityError> {
        if EntityIdCodec::is_null(id) {
            return Ok(EntityIdCodec::NULL);
        }
        if !EntityIdCodec::is_well_formed(id) {
            return Err(EntityError::new(format!(
                "不是良构 EntityId，拒绝重映射：{:#x}（声明为 entity-ref 的槽里出现了非实体值）",
                id as u64
            )));
        }
        let old = EntityIdCodec::pkg_short_id_of(id);
        let Some(&new) = self.short_id_map.get(&old) else {
            return Ok(id);
        };
        EntityIdCodec::encode(
            new,
            EntityIdCodec::generation_of(id),
            EntityIdCodec::handle_slot_of(id),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remap_replaces_only_pkg_segment() {
        let table = EntityIdRemapTable::of(HashMap::from([(2, 9)])).unwrap();
        let id = EntityIdCodec::encode(2, 5, 0x100).unwrap();
        let mapped = table.remap(id).unwrap();
        assert_eq!(EntityIdCodec::pkg_short_id_of(mapped), 9);
        assert_eq!(EntityIdCodec::generation_of(mapped), 5);
        assert_eq!(EntityIdCodec::handle_slot_of(mapped), 0x100);
    }

    #[test]
    fn null_and_unmapped_passthrough() {
        let table = EntityIdRemapTable::of(HashMap::from([(2, 9)])).unwrap();
        assert_eq!(table.remap(0).unwrap(), 0);
        let id = EntityIdCodec::encode(3, 1, 1).unwrap();
        assert_eq!(table.remap(id).unwrap(), id);
    }

    #[test]
    fn rejects_ill_formed_and_non_injective() {
        let table = EntityIdRemapTable::of(HashMap::from([(2, 9)])).unwrap();
        assert!(table.remap(-1).is_err());
        assert!(EntityIdRemapTable::of(HashMap::from([(2, 9), (3, 9)])).is_err());
        assert!(EntityIdRemapTable::of(HashMap::from([(1, 9)])).is_err());
        assert!(EntityIdRemapTable::of(HashMap::from([(2, 1)])).is_err());
    }

    #[test]
    fn validation_errors_are_selected_in_source_id_order_across_hash_seeds() {
        for _ in 0..12 {
            let mut invalid = HashMap::new();
            for old in [-5, -9, -2] {
                invalid.insert(old, 7);
            }
            let error = EntityIdRemapTable::of(invalid).unwrap_err();
            assert!(error.message.contains("源短 ID 越域: -9"), "{}", error.message);

            // 插入顺序故意打乱；按源 ID 排序后先登记 3→2，再在 7→2 处报告 3 与 7 复用。
            let mut collision = HashMap::new();
            for old in [9, 3, 7] {
                collision.insert(old, 2);
            }
            let error = EntityIdRemapTable::of(collision).unwrap_err();
            assert!(
                error.message.contains("目标短 ID 2 被两个源复用：3 与 7"),
                "{}",
                error.message
            );
        }
    }
}
