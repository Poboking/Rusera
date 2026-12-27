//! 实体内核中间快照形态（Kotlin `EntitySnapshot.kt` 1:1 port）。
//!
//! 三层职责：快照（数据形态，可遍历可重映射）↔ 字节（持久形态，`EntityPayloadCodec`）
//! ↔ 内核（运行形态，`EntityKernel::replace_restore`）。
//!
//! 稀疏口径：槽表含全部已触碰槽（state=0 空槽也在，空槽 generation 必须随快照走防 ABA）；
//! 字段列只含非默认值（int ≠ 0 / str ≠ null）。跨设备重映射覆盖两面 + 槽身份。
//! 锚：`EntitySnapshot.kt:26-99`。

use crate::entity::error::EntityError;
use crate::entity::id_codec::EntityIdCodec;
use crate::entity::remap_table::EntityIdRemapTable;
use crate::entity::contracts::ComponentFieldType;

/// 一个槽：槽号 + 三段身份 + 生命周期状态。锚：`:40-46`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotSnapshot {
    pub slot: i32,
    pub generation: i32,
    pub pkg_short_id: i32,
    pub state: i32,
    pub archetype_idx: i32,
}

/// (槽号, long 值) 对。锚：`:66`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntLongPair {
    pub slot: i32,
    pub value: i64,
}

/// (槽号, 字符串值) 对。锚：`:69`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntStringPair {
    pub slot: i32,
    pub value: String,
}

/// 一个字段：声明（名/类型/entity-ref 旗标）+ 稀疏值。锚：`:49-55`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSnapshot {
    pub name: String,
    pub type_: ComponentFieldType,
    pub is_entity_ref: bool,
    pub int_values: Vec<IntLongPair>,
    pub str_values: Vec<IntStringPair>,
}

/// 一条关系边（端点是完整 EntityId，value 是边值/关系度）。锚：`:63`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeSnapshot {
    pub from: i64,
    pub kind_idx: i32,
    pub to: i64,
    pub value: i64,
}

/// 实体内核快照（`EntitySnapshot.kt:26-37`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntitySnapshot {
    /// 活槽表（槽序即快照序；restore 按此灌回）。
    pub slots: Vec<SlotSnapshot>,
    /// 原型名表（归一，槽表下标引用）。
    pub archetypes: Vec<String>,
    /// 字段快照（稀疏值）。
    pub fields: Vec<FieldSnapshot>,
    /// 关系类型名表（归一，边下标引用）。
    pub relation_kinds: Vec<String>,
    /// 关系边（端点是完整 EntityId）。
    pub edges: Vec<EdgeSnapshot>,
}

impl EntitySnapshot {
    pub fn new(
        slots: Vec<SlotSnapshot>,
        archetypes: Vec<String>,
        fields: Vec<FieldSnapshot>,
        relation_kinds: Vec<String>,
        edges: Vec<EdgeSnapshot>,
    ) -> Self {
        Self {
            slots,
            archetypes,
            fields,
            relation_kinds,
            edges,
        }
    }

    /// 按重映射表产出新快照（本快照不变）。`EntityIdRemapTable.remap` 的非良构拒绝原样传播。
    /// 锚：`EntitySnapshot.kt:76-98`。
    pub fn remapped(&self, table: &EntityIdRemapTable) -> Result<EntitySnapshot, EntityError> {
        if table.is_empty() {
            return Ok(self.clone());
        }
        let mut new_slots: Vec<SlotSnapshot> = Vec::with_capacity(self.slots.len());
        for s in &self.slots {
            new_slots.push(SlotSnapshot {
                slot: s.slot,
                generation: s.generation,
                pkg_short_id: table.target_short_id_of(s.pkg_short_id).unwrap_or(s.pkg_short_id),
                state: s.state,
                archetype_idx: s.archetype_idx,
            });
        }
        let mut new_fields: Vec<FieldSnapshot> = Vec::with_capacity(self.fields.len());
        for f in &self.fields {
            if !f.is_entity_ref {
                new_fields.push(f.clone());
                continue;
            }
            let mut int_values = Vec::with_capacity(f.int_values.len());
            for p in &f.int_values {
                int_values.push(IntLongPair {
                    slot: p.slot,
                    value: table.remap(p.value)?,
                });
            }
            new_fields.push(FieldSnapshot {
                name: f.name.clone(),
                type_: f.type_,
                is_entity_ref: true,
                int_values,
                str_values: f.str_values.clone(),
            });
        }
        // 边值不是引用，重映射只换两端点（值原样带走）。
        let mut new_edges: Vec<EdgeSnapshot> = Vec::with_capacity(self.edges.len());
        for e in &self.edges {
            new_edges.push(EdgeSnapshot {
                from: table.remap(e.from)?,
                kind_idx: e.kind_idx,
                to: table.remap(e.to)?,
                value: e.value,
            });
        }
        Ok(EntitySnapshot {
            slots: new_slots,
            archetypes: self.archetypes.clone(),
            fields: new_fields,
            relation_kinds: self.relation_kinds.clone(),
            edges: new_edges,
        })
    }
}

/// 快照内活 EntityId 集合（导入计划重复活 ID 闸用；`EntityIdImportPlan.kt:40-47`）。
pub fn live_entity_ids(snapshot: &EntitySnapshot) -> std::collections::HashSet<i64> {
    snapshot
        .slots
        .iter()
        .filter(|s| s.state != 0)
        .filter_map(|s| EntityIdCodec::encode(s.pkg_short_id, s.generation, s.slot).ok())
        .collect()
}
