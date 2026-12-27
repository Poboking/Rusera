//! 纯跨设备导入计划（Kotlin `EntityIdImportPlan.kt` 1:1 port）。
//!
//! 目标注册表只读；计划产出后才允许提交。同设备模式双向冲突 fail-closed；
//! 跨设备模式按源包名字典序从目标 nextId 水位依次给每个非 core 源包分配新短 ID，
//! 因此目标视图与源字节相同即计划相同。
//! 锚：`EntityIdImportPlan.kt:11-124`。

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::entity::error::{EntityError, EntityErrorKind, RegistryConflictError};
use crate::entity::id_codec::{EntityIdCodec, MAX_PKG_SHORT_ID};
use crate::entity::package_registry::{PackageRegistrySnapshot, PackageShortIdRegistry, CORE_PACKAGE_ID};
use crate::entity::remap_table::EntityIdRemapTable;
use crate::entity::snapshot::EntitySnapshot;
use crate::entity::virtual_chara_no::VirtualNoSnapshot;

/// 一次导入的完整计划（注册表字节 + 重映射表 + 合并后注册表快照）。
#[derive(Debug, Clone)]
pub struct EntityIdImportPlan {
    pub registry_bytes: Vec<u8>,
    pub remap_table: EntityIdRemapTable,
    pub merged_registry: PackageRegistrySnapshot,
    source_entries: BTreeMap<String, i32>,
    /// 源注册表短 ID 集合：remapped 热路径 O(1) 归属校验，不再每槽线性扫 entries.values()。
    source_ids: HashSet<i32>,
}

impl EntityIdImportPlan {
    /// 源注册表包含的包名集合。锚：`:17`。
    pub fn source_package_ids(&self) -> impl Iterator<Item = &String> {
        self.source_entries.keys()
    }

    /// 先重映射实体图，再检查活 EntityId 单射；重复引用字段/边不属于本闸。锚：`:19-31`。
    pub fn remapped(&self, snapshot: &EntitySnapshot) -> Result<EntitySnapshot, EntityError> {
        require_unique_live_ids(snapshot, "导入前")?;
        for slot in &snapshot.slots {
            if slot.state != 0 && !self.source_ids.contains(&slot.pkg_short_id) {
                return Err(EntityError::new(format!(
                    "实体归属包短 ID {} 不在源注册表",
                    slot.pkg_short_id
                )));
            }
        }
        let remapped = snapshot.remapped(&self.remap_table)?;
        require_unique_live_ids(&remapped, "重映射后")?;
        Ok(remapped)
    }

    /// 虚拟 NO 绑定与实体图使用同一张重映射表。锚：`:34-38`。
    pub fn remapped_virtual_nos(
        &self,
        snapshot: &VirtualNoSnapshot,
    ) -> Result<VirtualNoSnapshot, EntityError> {
        let mut entries = HashMap::with_capacity(snapshot.entries.len());
        for (&no, &id) in &snapshot.entries {
            entries.insert(no, self.remap_table.remap(id)?);
        }
        Ok(VirtualNoSnapshot {
            entries,
            next_candidate: snapshot.next_candidate,
        })
    }

    /// 构造导入计划。
    ///
    /// - `cross_device=false`：同设备严格 merge（同包异 ID / 同 ID 异包即冲突），重映射恒等。
    /// - `cross_device=true`：按源包名字典序确定性重分配短 ID。
    /// 锚：`EntityIdImportPlan.kt:51-102`。
    pub fn of(
        target: &PackageRegistrySnapshot,
        source_bytes: &[u8],
        cross_device: bool,
    ) -> Result<Self, EntityError> {
        let source = PackageShortIdRegistry::decode(source_bytes)?.snapshot();
        let mut entries: BTreeMap<String, i32> = target.entries.clone().into_iter().collect();
        let mut locks: HashSet<i32> = target.locked_ids.clone();
        let mut next_id = target.next_id;

        if !cross_device {
            let owner_by_id: HashMap<i32, &str> = entries.iter().map(|(name, &id)| (id, name.as_str())).collect();
            for (name, id) in &source.entries {
                if let Some(&mine) = entries.get(name) {
                    if mine != *id {
                        return Err(RegistryConflictError::package_id_collision(format!(
                            "包 [{name}] 短 ID 分裂：本地 {mine} vs 快照 {id}"
                        ))
                        .into());
                    }
                }
                if let Some(occupant) = owner_by_id.get(id) {
                    if *occupant != name.as_str() {
                        return Err(RegistryConflictError::short_id_collision(format!(
                            "短 ID {id} 分裂：本地 [{occupant}] vs 快照 [{name}]"
                        ))
                        .into());
                    }
                }
            }
            entries.extend(source.entries.clone());
            locks.extend(source.locked_ids.clone());
            next_id = next_id.max(source.next_id);
            let registry_bytes =
                PackageShortIdRegistry::encode_snapshot(&entries, next_id, &locks);
            let source_ids = source.entries.values().copied().collect();
            return Ok(Self {
                registry_bytes,
                remap_table: EntityIdRemapTable::identity(),
                merged_registry: PackageRegistrySnapshot {
                    entries: entries.clone(),
                    next_id,
                    locked_ids: locks.clone(),
                },
                source_entries: source.entries,
                source_ids,
            });
        }

        // 跨设备：确定性重分配。
        let mut mappings: HashMap<i32, i32> = HashMap::new();
        let mut sorted_source: Vec<(&String, &i32)> = source.entries.iter().collect();
        sorted_source.sort_by(|a, b| a.0.cmp(b.0));
        for (name, old_id) in sorted_source {
            if name == CORE_PACKAGE_ID {
                continue;
            }
            if next_id > MAX_PKG_SHORT_ID {
                return Err(EntityError::with_kind(
                    EntityErrorKind::CapacityExceeded,
                    format!("跨设备导入 pkgShortId 容量耗尽（上界 {MAX_PKG_SHORT_ID}）"),
                ));
            }
            let new_id = next_id;
            next_id += 1;
            if *old_id != new_id {
                mappings.insert(*old_id, new_id);
            }
            entries.insert(name.clone(), new_id);
            if source.locked_ids.contains(old_id) {
                locks.insert(new_id);
            }
        }
        let used_ids: HashSet<i32> = entries.values().copied().collect();
        let valid_locks: HashSet<i32> = locks.into_iter().filter(|l| used_ids.contains(l)).collect();
        let registry_bytes =
            PackageShortIdRegistry::encode_snapshot(&entries, next_id, &valid_locks);
        let remap_table = EntityIdRemapTable::of(mappings)?;
        let source_ids = source.entries.values().copied().collect();
        Ok(Self {
            registry_bytes,
            remap_table,
            merged_registry: PackageRegistrySnapshot {
                entries: entries.clone(),
                next_id,
                locked_ids: valid_locks.clone(),
            },
            source_entries: source.entries,
            source_ids,
        })
    }
}

/// 活 EntityId 单射闸（导入前/重映射后各跑一次）。锚：`:40-47`。
fn require_unique_live_ids(snapshot: &EntitySnapshot, phase: &str) -> Result<(), EntityError> {
    let mut seen = HashSet::new();
    for slot in &snapshot.slots {
        if slot.state == 0 {
            continue;
        }
        let id = EntityIdCodec::encode(slot.pkg_short_id, slot.generation, slot.slot)?;
        if !seen.insert(id) {
            return Err(EntityError::new(format!(
                "{phase} 活 EntityId 重复：{:#x}",
                id as u64
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::snapshot::{SlotSnapshot, EntitySnapshot};

    fn target_snapshot() -> PackageRegistrySnapshot {
        let mut reg = PackageShortIdRegistry::new();
        reg.allocate("mod.a").unwrap(); // 2
        reg.snapshot()
    }

    #[test]
    fn same_device_merge_identity_remap() {
        let target = target_snapshot();
        let mut source = PackageShortIdRegistry::new();
        source.allocate("mod.a").unwrap(); // 2 同 ID
        source.allocate("mod.b").unwrap(); // 3
        let plan = EntityIdImportPlan::of(&target, &source.encode(), false).unwrap();
        assert!(plan.remap_table.is_empty());
        assert_eq!(plan.merged_registry.entries.get("mod.b"), Some(&3));
    }

    #[test]
    fn same_device_conflict_rejected() {
        let target = target_snapshot(); // mod.a=2
        let mut source = PackageShortIdRegistry::new();
        source.allocate("mod.z").unwrap(); // 2 同 ID 异包
        assert!(EntityIdImportPlan::of(&target, &source.encode(), false).is_err());
    }

    #[test]
    fn cross_device_reassigns_deterministically() {
        let target = target_snapshot(); // mod.a=2, next=3
        let mut source = PackageShortIdRegistry::new();
        source.allocate("mod.x").unwrap(); // 2
        source.allocate("mod.y").unwrap(); // 3
        let plan = EntityIdImportPlan::of(&target, &source.encode(), true).unwrap();
        // 源包按字典序 mod.x→3, mod.y→4（target 水位 3 起）
        assert_eq!(plan.merged_registry.entries.get("mod.x"), Some(&3));
        assert_eq!(plan.merged_registry.entries.get("mod.y"), Some(&4));
        assert_eq!(plan.remap_table.target_short_id_of(2), Some(3));
        assert_eq!(plan.remap_table.target_short_id_of(3), Some(4));
    }

    #[test]
    fn remapped_snapshot_changes_pkg_segment() {
        let target = target_snapshot();
        let mut source = PackageShortIdRegistry::new();
        source.allocate("mod.x").unwrap(); // 2
        let plan = EntityIdImportPlan::of(&target, &source.encode(), true).unwrap();
        let id = EntityIdCodec::encode(2, 1, 5).unwrap();
        let snap = EntitySnapshot::new(
            vec![SlotSnapshot {
                slot: 5,
                generation: 1,
                pkg_short_id: 2,
                state: 1,
                archetype_idx: 0,
            }],
            vec!["A".to_string()],
            vec![],
            vec![],
            vec![],
        );
        let remapped = plan.remapped(&snap).unwrap();
        let new_id = EntityIdCodec::encode(3, 1, 5).unwrap();
        assert_eq!(remapped.slots[0].pkg_short_id, 3);
        // 产出快照必须换包短ID且保留 generation/slot，原快照不被就地改写。
        let mapped_id = EntityIdCodec::encode(
            remapped.slots[0].pkg_short_id,
            remapped.slots[0].generation,
            remapped.slots[0].slot,
        ).unwrap();
        assert_eq!(mapped_id, new_id);
        assert_ne!(mapped_id, id);
        assert_eq!(snap.slots[0].pkg_short_id, 2);
        assert_eq!(remapped.slots[0].generation, 1);
        assert_eq!(remapped.slots[0].slot, 5);
        assert_ne!(id, new_id);
    }
}
