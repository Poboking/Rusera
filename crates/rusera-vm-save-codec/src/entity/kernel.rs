//! 实体内核实现（Kotlin `EntityKernel.kt` 1:1 port；[`IEntityKernel`] 唯一后端）。
//!
//! 存储形态：SoA 列式 + Handle Table（`EntityKernel.kt:6-14`）。
//! - Handle Table：generations/pkgBySlot/states/archetypeBySlot 与槽平行，`handleSlot` 直接寻址，
//!   存活 = 槽在界内 && 全位域比对（悬空/复用按不存在处理）；
//! - 组件列：大写归一字段名 → Long/Vec<Option<String>> 列，按需建列；
//! - 关系边：出边/入边两张邻接表，边值只存出边一份。
//!
//! 声明事务先行：schema/关系/原型构造期冻结，运行期不隐式建列/建关系类型。
//! generation 到顶槽永不复用（退休），fail-closed 防 ABA。
//!
//! Rust 侧用 `RefCell<KernelInner>` 承载可变状态：内核被 SaveService / 投射器 / 同步器
//! 以共享 `&` 引用注入（宿主单线程串行化，无重入突变）。锚：`EntityKernel.kt:31-653`。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};

use crate::entity::contracts::{
    ComponentFieldSpec, ComponentFieldType, ComponentSchema, EntityArchetype, EntityLifecycle,
    IEntityKernel, RelationshipSchema,
};
use crate::entity::error::{EntityError, EntityErrorKind};
use crate::entity::id_codec::{EntityIdCodec, MAX_GENERATION, MAX_PKG_SHORT_ID};
use crate::entity::snapshot::{
    EdgeSnapshot, EntitySnapshot, FieldSnapshot, IntLongPair, IntStringPair, SlotSnapshot,
};

/// 槽容量硬上界（fail-closed；5000 实体基准的 100 倍余量）。锚：`:651`。
const MAX_CAPACITY: usize = 1 << 20;

/// 一条出边：对端 EntityId + 边值（值只存出边这一份）。锚：`:136`。
#[derive(Debug, Clone)]
struct RelationEdge {
    to: i64,
    value: i64,
}

/// 内核全部可变状态（`RefCell` 内）。
struct KernelInner {
    field_types: HashMap<String, ComponentFieldSpec>,
    relation_schemas: HashMap<String, RelationshipSchema>,
    inverse_of: HashMap<String, String>,
    archetype_keys: HashSet<String>,

    capacity: usize,
    generations: Vec<i32>,
    pkg_by_slot: Vec<i32>,
    states: Vec<i32>,
    archetype_by_slot: Vec<Option<String>>,
    free_slots: VecDeque<i32>,
    retired_slots: HashSet<i32>,
    live_count: i32,
    live_capacity_high_water: i32,

    int_columns: HashMap<String, Vec<i64>>,
    str_columns: HashMap<String, Vec<Option<String>>>,

    out_edges: HashMap<i64, HashMap<String, Vec<RelationEdge>>>,
    in_edges: HashMap<i64, HashMap<String, Vec<i64>>>,
    /// `(from, kind, to) -> first out_edges position`，查询 O(1)；每次 Vec 变更同步重建受影响 kind。
    out_edge_index: HashMap<i64, HashMap<String, HashMap<i64, usize>>>,
}

/// 实体内核（Kotlin `class EntityKernel`）。
pub struct EntityKernel {
    inner: RefCell<KernelInner>,
}

impl EntityKernel {
    /// 构造：声明快照冻结 + 字段跨 schema 冲突兜底校验。锚：`EntityKernel.kt:31-96`。
    pub fn new(
        schemas: impl IntoIterator<Item = ComponentSchema>,
        relationship_schemas: impl IntoIterator<Item = RelationshipSchema>,
        archetypes: impl IntoIterator<Item = EntityArchetype>,
        initial_capacity: usize,
    ) -> Result<Self, EntityError> {
        if initial_capacity == 0 {
            return Err(EntityError::with_kind(
                EntityErrorKind::InvalidArgument,
                "初始容量必须为正: 0",
            ));
        }
        let mut field_types: HashMap<String, ComponentFieldSpec> = HashMap::new();
        for schema in schemas {
            for f in schema.fields {
                let key = crate::entity::upper_key(&f.name);
                if let Some(prev) = field_types.get(&key) {
                    if prev.type_ != f.type_ || prev.is_entity_ref != f.is_entity_ref {
                        return Err(EntityError::new(format!(
                            "字段 {key} 跨 schema 声明冲突（声明事务应已拦，内核快照构造兜底）"
                        )));
                    }
                } else {
                    field_types.insert(key, f);
                }
            }
        }
        let mut relation_schemas: HashMap<String, RelationshipSchema> = HashMap::new();
        for r in relationship_schemas {
            let key = crate::entity::upper_key(&r.name);
            if relation_schemas.insert(key, r.clone()).is_some() {
                return Err(EntityError::new(format!(
                    "关系类型 {} 重复（声明事务应已拦）",
                    r.name
                )));
            }
        }
        let mut inverse_of: HashMap<String, String> = HashMap::new();
        // 派生反向 schema 必须在全部显式声明收齐之后补（见 Kotlin 注释 :69-77）。
        let auto_inverse: Vec<RelationshipSchema> = relation_schemas
            .values()
            .filter(|r| r.auto_inverse)
            .cloned()
            .collect();
        for r in auto_inverse {
            let inv_name = r.inverse_name.clone().unwrap_or_default();
            let inv_key = crate::entity::upper_key(&inv_name);
            relation_schemas.entry(inv_key.clone()).or_insert_with(|| RelationshipSchema {
                name: inv_name.clone(),
                directed: true,
                dedupe_edges: r.dedupe_edges,
                cascade_on_destroy: r.cascade_on_destroy,
                auto_inverse: false,
                inverse_name: None,
            });
            inverse_of.insert(crate::entity::upper_key(&r.name), inv_key);
        }
        let archetype_keys: HashSet<String> = archetypes
            .into_iter()
            .map(|a| crate::entity::upper_key(&a.name))
            .collect();

        let inner = KernelInner {
            field_types,
            relation_schemas,
            inverse_of,
            archetype_keys,
            capacity: initial_capacity,
            generations: vec![0; initial_capacity],
            pkg_by_slot: vec![0; initial_capacity],
            states: vec![0; initial_capacity],
            archetype_by_slot: vec![None; initial_capacity],
            free_slots: VecDeque::new(),
            retired_slots: HashSet::new(),
            live_count: 0,
            live_capacity_high_water: 0,
            int_columns: HashMap::new(),
            str_columns: HashMap::new(),
            out_edges: HashMap::new(),
            in_edges: HashMap::new(),
            out_edge_index: HashMap::new(),
        };
        Ok(Self {
            inner: RefCell::new(inner),
        })
    }

    /// 当前存活实体数（诊断/配额面）。锚：`:122`。
    pub fn live_count(&self) -> i32 {
        self.inner.borrow().live_count
    }

    /// 只允许灌入空内核的恢复（Kotlin `restore`）。锚：`:507-511`。
    pub fn restore(&self, snapshot: EntitySnapshot) -> Result<(), EntityError> {
        self.require_empty_for_restore()?;
        self.validate_restore(&snapshot)?;
        self.inner.borrow_mut().load(snapshot);
        Ok(())
    }

    fn require_empty_for_restore(&self) -> Result<(), EntityError> {
        let inner = self.inner.borrow();
        if inner.live_count != 0
            || inner.live_capacity_high_water != 0
            || !inner.int_columns.is_empty()
            || !inner.str_columns.is_empty()
            || !inner.out_edges.is_empty()
            || !inner.in_edges.is_empty()
        {
            return Err(EntityError::with_kind(
                EntityErrorKind::InvalidState,
                "restore 只允许灌入空内核——当前已有实体/列/边（混档恢复拒绝）",
            ));
        }
        Ok(())
    }
}

impl IEntityKernel for EntityKernel {
    fn create(&self, pkg_short_id: i32, archetype: &str) -> Result<i64, EntityError> {
        if !(1..=MAX_PKG_SHORT_ID).contains(&pkg_short_id) {
            return Err(EntityError::with_kind(
                EntityErrorKind::InvalidArgument,
                format!("pkgShortId 越域: {pkg_short_id}（合法 1..{MAX_PKG_SHORT_ID}）"),
            ));
        }
        let arch_key = crate::entity::canonical_key(archetype);
        let mut inner = self.inner.borrow_mut();
        if !inner.archetype_keys.contains(arch_key.as_ref()) {
            return Err(EntityError::with_kind(
                EntityErrorKind::NotFound,
                format!("原型未注册: {archetype}"),
            ));
        }
        let Some(slot) = inner.allocate_slot() else {
            return Err(EntityError::with_kind(
                EntityErrorKind::CapacityExceeded,
                format!(
                    "实体槽容量耗尽：已达 MAX_CAPACITY={MAX_CAPACITY}，拒绝用 NULL 冒充成功创建"
                ),
            ));
        };
        // 槽复用必须清组件列残值。
        for col in inner.int_columns.values_mut() {
            col[slot as usize] = 0;
        }
        for col in inner.str_columns.values_mut() {
            col[slot as usize] = None;
        }
        inner.states[slot as usize] = EntityLifecycle::ACTIVE;
        inner.archetype_by_slot[slot as usize] = Some(arch_key.into_owned());
        inner.pkg_by_slot[slot as usize] = pkg_short_id;
        inner.live_count += 1;
        Ok(EntityIdCodec::encode(
            pkg_short_id,
            inner.generations[slot as usize],
            slot,
        )?)
    }

    fn destroy(&self, id: i64) -> bool {
        let mut inner = self.inner.borrow_mut();
        let Some(slot) = inner.slot_of(id) else {
            return false;
        };
        inner.states[slot as usize] = 0;
        inner.archetype_by_slot[slot as usize] = None;
        inner.live_count -= 1;
        inner.remove_edges_of(id);
        if inner.generations[slot as usize] >= MAX_GENERATION {
            inner.retired_slots.insert(slot);
        } else {
            inner.generations[slot as usize] += 1;
            inner.free_slots.push_back(slot);
        }
        true
    }

    fn exists(&self, id: i64) -> bool {
        self.inner.borrow().slot_of(id).is_some()
    }

    fn state_of(&self, id: i64) -> i32 {
        let inner = self.inner.borrow();
        match inner.slot_of(id) {
            Some(slot) => inner.states[slot as usize],
            None => 0,
        }
    }

    fn set_state(&self, id: i64, state: i32) -> bool {
        if !EntityLifecycle::is_valid(state) {
            return false;
        }
        let mut inner = self.inner.borrow_mut();
        let Some(slot) = inner.slot_of(id) else {
            return false;
        };
        inner.states[slot as usize] = state;
        true
    }

    fn get_int(&self, id: i64, field: &str) -> i64 {
        let inner = self.inner.borrow();
        let Some(slot) = inner.slot_of(id) else {
            return 0;
        };
        let key = crate::entity::canonical_key(field);
        if inner.field_types.get(key.as_ref()).map(|s| s.type_) != Some(ComponentFieldType::Int) {
            return 0;
        }
        inner.int_columns.get(key.as_ref()).map(|c| c[slot as usize]).unwrap_or(0)
    }

    fn set_int(&self, id: i64, field: &str, value: i64) -> bool {
        let mut inner = self.inner.borrow_mut();
        let Some(slot) = inner.slot_of(id) else {
            return false;
        };
        let key = crate::entity::canonical_key(field);
        if inner.field_types.get(key.as_ref()).map(|s| s.type_) != Some(ComponentFieldType::Int) {
            return false;
        }
        let cap = inner.capacity;
        if let Some(col) = inner.int_columns.get_mut(key.as_ref()) {
            col[slot as usize] = value;
            return true;
        }
        let col = inner.int_columns.entry(key.into_owned()).or_insert_with(|| vec![0; cap]);
        col[slot as usize] = value;
        true
    }

    fn get_str(&self, id: i64, field: &str) -> String {
        let inner = self.inner.borrow();
        let Some(slot) = inner.slot_of(id) else {
            return String::new();
        };
        let key = crate::entity::canonical_key(field);
        if inner.field_types.get(key.as_ref()).map(|s| s.type_) != Some(ComponentFieldType::Str) {
            return String::new();
        }
        inner
            .str_columns
            .get(key.as_ref())
            .and_then(|c| c[slot as usize].clone())
            .unwrap_or_default()
    }

    fn set_str(&self, id: i64, field: &str, value: &str) -> bool {
        let mut inner = self.inner.borrow_mut();
        let Some(slot) = inner.slot_of(id) else {
            return false;
        };
        let key = crate::entity::canonical_key(field);
        if inner.field_types.get(key.as_ref()).map(|s| s.type_) != Some(ComponentFieldType::Str) {
            return false;
        }
        let cap = inner.capacity;
        if let Some(col) = inner.str_columns.get_mut(key.as_ref()) {
            col[slot as usize] = Some(value.to_string());
            return true;
        }
        let col = inner
            .str_columns
            .entry(key.into_owned())
            .or_insert_with(|| vec![None; cap]);
        col[slot as usize] = Some(value.to_string());
        true
    }

    fn add_relation(&self, from: i64, kind: &str, to: i64) -> bool {
        let mut inner = self.inner.borrow_mut();
        let key = crate::entity::canonical_key(kind);
        if !inner.relation_schemas.contains_key(key.as_ref()) {
            return false;
        }
        if inner.slot_of(from).is_none() || inner.slot_of(to).is_none() {
            return false;
        }
        let dedupe = inner.relation_schemas[key.as_ref()].dedupe_edges;
        if !inner.write_edge(from, key.as_ref(), to, dedupe, 0) {
            return false;
        }
        if let Some(inv) = inner.inverse_of.get(key.as_ref()).cloned() {
            inner.write_edge(to, inv.as_str(), from, dedupe, 0);
        }
        true
    }

    fn has_relation_kind(&self, kind: &str) -> bool {
        self.relation_schema_of(kind).is_some()
    }

    fn relation_schema_of(&self, kind: &str) -> Option<RelationshipSchema> {
        let key = crate::entity::canonical_key(kind);
        self.inner
            .borrow()
            .relation_schemas
            .get(key.as_ref())
            .cloned()
    }

    fn remove_relation(&self, from: i64, kind: &str, to: i64) -> bool {
        let mut inner = self.inner.borrow_mut();
        let key = crate::entity::canonical_key(kind);
        if !inner.relation_schemas.contains_key(key.as_ref()) {
            return false;
        }
        let directed = inner.relation_schemas[key.as_ref()].directed;
        let removed = inner.unlink(from, key.as_ref(), to)
            || (!directed && inner.unlink(to, key.as_ref(), from));
        if let Some(inv) = inner.inverse_of.get(key.as_ref()).cloned() {
            inner.unlink(to, inv.as_str(), from);
        }
        removed
    }

    fn has_relation(&self, from: i64, kind: &str, to: i64) -> bool {
        let inner = self.inner.borrow();
        let key = crate::entity::canonical_key(kind);
        if inner.find_edge(from, key.as_ref(), to).is_some() {
            return true;
        }
        if inner.relation_schemas.get(key.as_ref()).map(|s| !s.directed).unwrap_or(false) {
            return inner.find_edge(to, key.as_ref(), from).is_some();
        }
        false
    }

    fn get_relation_value(&self, from: i64, kind: &str, to: i64) -> i64 {
        let inner = self.inner.borrow();
        let key = crate::entity::canonical_key(kind);
        if let Some(e) = inner.find_edge(from, key.as_ref(), to) {
            return e.value;
        }
        if inner.relation_schemas.get(key.as_ref()).map(|s| !s.directed).unwrap_or(false) {
            return inner.find_edge(to, key.as_ref(), from).map(|e| e.value).unwrap_or(0);
        }
        0
    }

    fn set_relation_value(&self, from: i64, kind: &str, to: i64, value: i64) -> bool {
        let mut inner = self.inner.borrow_mut();
        let key = crate::entity::canonical_key(kind);
        if !inner.relation_schemas.contains_key(key.as_ref()) {
            return false;
        }
        if let Some(e) = inner.find_edge_mut(from, key.as_ref(), to) {
            e.value = value;
            return true;
        }
        if inner.relation_schemas[key.as_ref()].directed == false {
            if let Some(e) = inner.find_edge_mut(to, key.as_ref(), from) {
                e.value = value;
                return true;
            }
        }
        false
    }

    fn query(&self, archetype: &str, state: i32) -> Result<Vec<i64>, EntityError> {
        if state != 0 && !EntityLifecycle::is_valid(state) {
            return Err(EntityError::with_kind(
                EntityErrorKind::InvalidArgument,
                format!("生命周期状态非法: {state}"),
            ));
        }
        let arch_key = crate::entity::canonical_key(archetype);
        let inner = self.inner.borrow();
        if !inner.archetype_keys.contains(arch_key.as_ref()) {
            return Err(EntityError::with_kind(
                EntityErrorKind::NotFound,
                format!("原型未注册: {archetype}"),
            ));
        }
        let mut out = Vec::with_capacity(inner.live_count as usize);
        for slot in 0..inner.live_capacity_high_water as usize {
            let st = inner.states[slot];
            if st == 0 {
                continue;
            }
            if state != 0 && st != state {
                continue;
            }
            if inner.archetype_by_slot[slot].as_deref() != Some(arch_key.as_ref()) {
                continue;
            }
            out.push(EntityIdCodec::encode(
                inner.pkg_by_slot[slot],
                inner.generations[slot],
                slot as i32,
            )?);
        }
        Ok(out)
    }

    fn query_relations(&self, id: i64, kind: &str, outgoing: bool) -> Vec<i64> {
        let inner = self.inner.borrow();
        let key = crate::entity::canonical_key(kind);
        if outgoing {
            inner
                .out_edges
                .get(&id)
                .and_then(|m| m.get(key.as_ref()))
                .map(|list| list.iter().map(|e| e.to).collect())
                .unwrap_or_default()
        } else {
            inner
                .in_edges
                .get(&id)
                .and_then(|m| m.get(key.as_ref()))
                .cloned()
                .unwrap_or_default()
        }
    }

    fn export_snapshot(&self) -> Result<EntitySnapshot, EntityError> {
        Ok(self.inner.borrow().export_snapshot())
    }

    fn validate_restore(&self, snapshot: &EntitySnapshot) -> Result<(), EntityError> {
        self.inner.borrow().validate_restore(snapshot)
    }

    fn replace_restore(&self, snapshot: EntitySnapshot) -> Result<(), EntityError> {
        self.validate_restore(&snapshot)?;
        let mut inner = self.inner.borrow_mut();
        inner.generations.fill(0);
        inner.states.fill(0);
        inner.archetype_by_slot.fill(None);
        inner.pkg_by_slot.fill(0);
        inner.int_columns.clear();
        inner.str_columns.clear();
        inner.out_edges.clear();
        inner.in_edges.clear();
        inner.out_edge_index.clear();
        inner.free_slots.clear();
        inner.retired_slots.clear();
        inner.live_count = 0;
        inner.live_capacity_high_water = 0;
        inner.load(snapshot);
        Ok(())
    }
}

impl KernelInner {
    /// 全位域比对取槽号；不存在（悬空/复用/NULL/非良构）返回 None。锚：`:214-226`。
    fn slot_of(&self, id: i64) -> Option<i32> {
        if !EntityIdCodec::is_well_formed(id) || EntityIdCodec::is_null(id) {
            return None;
        }
        let slot = EntityIdCodec::handle_slot_of(id);
        if slot < 0 || slot >= self.live_capacity_high_water {
            return None;
        }
        let slot_u = slot as usize;
        if self.states[slot_u] == 0 {
            return None;
        }
        if !EntityIdCodec::matches(
            id,
            self.pkg_by_slot[slot_u],
            self.generations[slot_u],
            slot,
        ) {
            return None;
        }
        Some(slot)
    }

    fn allocate_slot(&mut self) -> Option<i32> {
        if let Some(slot) = self.free_slots.pop_back() {
            return Some(slot);
        }
        let slot = self.live_capacity_high_water;
        if slot as usize == self.capacity {
            if self.capacity >= MAX_CAPACITY {
                return None;
            }
            let new_cap = (self.capacity * 2).min(MAX_CAPACITY);
            self.generations.resize(new_cap, 0);
            self.states.resize(new_cap, 0);
            self.archetype_by_slot.resize(new_cap, None);
            self.pkg_by_slot.resize(new_cap, 0);
            self.grow_all_columns(new_cap);
            self.capacity = new_cap;
        }
        self.live_capacity_high_water = slot + 1;
        Some(slot)
    }

    fn grow_all_columns(&mut self, new_cap: usize) {
        for col in self.int_columns.values_mut() {
            if col.len() < new_cap {
                col.resize(new_cap, 0);
            }
        }
        for col in self.str_columns.values_mut() {
            if col.len() < new_cap {
                col.resize(new_cap, None);
            }
        }
    }

    /// 内部写边（不含 autoInverse 递归）；dedupe 命中返回 false，不留空表残留。锚：`:295-309`。
    fn write_edge(
        &mut self,
        from: i64,
        key: &str,
        to: i64,
        dedupe: bool,
        value: i64,
    ) -> bool {
        // 调用方保证 `key` 已是规范大写键（add_relation/remove 走 canonical_key，
        // load 预先把快照关系名表规范化一次）；此处不再逐边重编码。
        if dedupe {
            if self.find_edge(from, key, to).is_some() {
                return false;
            }
            if self.relation_schemas.get(key).map(|s| !s.directed).unwrap_or(false) {
                if let Some(back) = self.in_edges.get(&from).and_then(|m| m.get(key)) {
                    if back.contains(&to) {
                        return false;
                    }
                }
            }
        }
        let out_list = self.out_edges
            .entry(from)
            .or_default()
            .entry(key.to_string())
            .or_default();
        let position = out_list.len();
        out_list.push(RelationEdge { to, value });
        self.out_edge_index
            .entry(from)
            .or_default()
            .entry(key.to_string())
            .or_default()
            .entry(to)
            .or_insert(position);
        self.in_edges
            .entry(to)
            .or_default()
            .entry(key.to_string())
            .or_default()
            .push(from);
        true
    }

    fn find_edge(&self, from: i64, key: &str, to: i64) -> Option<&RelationEdge> {
        let position = *self
            .out_edge_index
            .get(&from)
            .and_then(|kinds| kinds.get(key))
            .and_then(|targets| targets.get(&to))?;
        self.out_edges.get(&from).and_then(|m| m.get(key))?.get(position)
    }

    fn find_edge_mut(&mut self, from: i64, key: &str, to: i64) -> Option<&mut RelationEdge> {
        let position = *self
            .out_edge_index
            .get(&from)
            .and_then(|kinds| kinds.get(key))
            .and_then(|targets| targets.get(&to))?;
        self.out_edges
            .get_mut(&from)
            .and_then(|m| m.get_mut(key))
            .and_then(|list| list.get_mut(position))
    }

    fn rebuild_out_edge_index(&mut self, from: i64, key: &str) {
        let positions: Option<HashMap<i64, usize>> = self.out_edges.get(&from).and_then(|kinds| {
            kinds.get(key).map(|edges| {
                let mut map = HashMap::new();
                for (index, edge) in edges.iter().enumerate() {
                    map.entry(edge.to).or_insert(index);
                }
                map
            })
        });
        if let Some(from_kinds) = self.out_edge_index.get_mut(&from) {
            if let Some(positions) = positions {
                from_kinds.insert(key.to_string(), positions);
            } else {
                from_kinds.remove(key);
                if from_kinds.is_empty() {
                    self.out_edge_index.remove(&from);
                }
            }
        }
    }

    /// 摘一条边（双向同步）；不存在返回 false。锚：`:327-343`。
    fn unlink(&mut self, from: i64, key: &str, to: i64) -> bool {
        let Some(idx) = self.out_edge_index.get(&from).and_then(|m| m.get(key)).and_then(|m| m.get(&to)).copied() else {
            return false;
        };
        let Some(out) = self.out_edges.get_mut(&from).and_then(|m| m.get_mut(key)) else {
            return false;
        };
        out.remove(idx);
        self.rebuild_out_edge_index(from, key);
        if let Some(ins) = self.in_edges.get_mut(&to).and_then(|m| m.get_mut(key)) {
            ins.retain(|f| *f != from);
        }
        // 清理空表（先摘出边，再摘入边）。
        let out_empty = self
            .out_edges
            .get(&from)
            .and_then(|m| m.get(key))
            .map(|v| v.is_empty())
            .unwrap_or(false);
        if out_empty {
            if let Some(m) = self.out_edges.get_mut(&from) {
                m.remove(key);
                if m.is_empty() {
                    self.out_edges.remove(&from);
                }
            }
        }
        let in_empty = self
            .in_edges
            .get(&to)
            .and_then(|m| m.get(key))
            .map(|v| v.is_empty())
            .unwrap_or(false);
        if in_empty {
            if let Some(m) = self.in_edges.get_mut(&to) {
                m.remove(key);
                if m.is_empty() {
                    self.in_edges.remove(&to);
                }
            }
        }
        true
    }

    /// 清 [id] 为端点的全部边（无条件全 kind 清，双向同步）。锚：`:422-443`。
    fn remove_edges_of(&mut self, id: i64) {
        self.out_edge_index.remove(&id);
        if let Some(out) = self.out_edges.remove(&id) {
            for (kind, edges) in out {
                for edge in &edges {
                    if let Some(ins) = self.in_edges.get_mut(&edge.to).and_then(|m| m.get_mut(&kind)) {
                        ins.retain(|f| *f != id);
                        if ins.is_empty() {
                            if let Some(m) = self.in_edges.get_mut(&edge.to) {
                                m.remove(&kind);
                                if m.is_empty() {
                                    self.in_edges.remove(&edge.to);
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(ins) = self.in_edges.remove(&id) {
            for (kind, froms) in ins {
                for from in froms {
                    if let Some(out) = self.out_edges.get_mut(&from).and_then(|m| m.get_mut(&kind)) {
                        if let Some(idx) = out.iter().position(|e| e.to == id) {
                            out.remove(idx);
                        }
                        if out.is_empty() {
                            if let Some(m) = self.out_edges.get_mut(&from) {
                                m.remove(&kind);
                                if m.is_empty() {
                                    self.out_edges.remove(&from);
                                }
                            }
                        }
                    }
                    self.rebuild_out_edge_index(from, &kind);
                }
            }
        }
    }

    fn export_snapshot(&self) -> EntitySnapshot {
        let mut archetype_idx: HashMap<String, i32> = HashMap::new();
        let mut archetype_names: Vec<String> = Vec::new();
        let mut slot_snaps = Vec::with_capacity(self.live_capacity_high_water as usize);
        for slot in 0..self.live_capacity_high_water as usize {
            let st = self.states[slot];
            let arch = self.archetype_by_slot[slot].clone();
            let idx = match arch {
                None => 0,
                Some(a) => {
                    if let Some(&i) = archetype_idx.get(&a) {
                        i
                    } else {
                        let i = archetype_names.len() as i32;
                        archetype_names.push(a.clone());
                        archetype_idx.insert(a, i);
                        i
                    }
                }
            };
            slot_snaps.push(SlotSnapshot {
                slot: slot as i32,
                generation: self.generations[slot],
                pkg_short_id: self.pkg_by_slot[slot],
                state: st,
                archetype_idx: idx,
            });
        }
        // 快照字节必须由状态唯一决定：HashMap 仅作索引，写出顺序由声明名显式排序。
        let mut field_snaps = Vec::with_capacity(self.field_types.len());
        let mut field_names: Vec<&str> = self.field_types.keys().map(String::as_str).collect();
        field_names.sort_unstable();
        for name in field_names {
            let spec = &self.field_types[name];
            let mut values = Vec::new();
            let mut str_values = Vec::new();
            match spec.type_ {
                ComponentFieldType::Int => {
                    if let Some(col) = self.int_columns.get(name) {
                        for slot in 0..self.live_capacity_high_water as usize {
                            if self.states[slot] != 0 && col[slot] != 0 {
                                values.push(IntLongPair {
                                    slot: slot as i32,
                                    value: col[slot],
                                });
                            }
                        }
                    }
                }
                ComponentFieldType::Str => {
                    if let Some(col) = self.str_columns.get(name) {
                        for slot in 0..self.live_capacity_high_water as usize {
                            if self.states[slot] != 0 {
                                if let Some(v) = &col[slot] {
                                    str_values.push(IntStringPair {
                                        slot: slot as i32,
                                        value: v.clone(),
                                    });
                                }
                            }
                        }
                    }
                }
            }
            field_snaps.push(FieldSnapshot {
                name: name.to_string(),
                type_: spec.type_,
                is_entity_ref: spec.is_entity_ref,
                int_values: values,
                str_values,
            });
        }
        let mut kind_names: Vec<String> = self
            .out_edges
            .values()
            .flat_map(|kinds| kinds.keys().cloned())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        kind_names.sort_unstable();
        let kind_idx: HashMap<&str, i32> = kind_names
            .iter()
            .enumerate()
            .map(|(i, name)| (name.as_str(), i as i32))
            .collect();
        let mut edges = Vec::new();
        for (id, kinds) in &self.out_edges {
            for (kind, edges_of_kind) in kinds {
                let idx = kind_idx[kind.as_str()];
                for e in edges_of_kind {
                    edges.push(EdgeSnapshot {
                        from: *id,
                        kind_idx: idx,
                        to: e.to,
                        value: e.value,
                    });
                }
            }
        }
        edges.sort_unstable_by_key(|e| (e.from, e.kind_idx, e.to, e.value));
        EntitySnapshot::new(slot_snaps, archetype_names, field_snaps, kind_names, edges)
    }

    fn validate_restore(&self, snapshot: &EntitySnapshot) -> Result<(), EntityError> {
        for name in &snapshot.archetypes {
            if !self.archetype_keys.contains(&crate::entity::upper_key(name)) {
                return Err(EntityError::new(format!("快照原型未注册: {name}")));
            }
        }
        for kind in &snapshot.relation_kinds {
            if !self.relation_schemas.contains_key(&crate::entity::upper_key(kind)) {
                return Err(EntityError::new(format!("快照关系类型未注册: {kind}")));
            }
        }
        for f in &snapshot.fields {
            let key = crate::entity::upper_key(&f.name);
            let Some(spec) = self.field_types.get(&key) else {
                return Err(EntityError::new(format!("快照字段未注册: {}", f.name)));
            };
            if spec.type_ != f.type_ {
                return Err(EntityError::new(format!(
                    "快照字段 {} 类型不符: 快照 {:?} 声明 {:?}",
                    f.name, f.type_, spec.type_
                )));
            }
            if spec.is_entity_ref != f.is_entity_ref {
                return Err(EntityError::new(format!(
                    "快照字段 {} 的 entity-ref 旗标不符: 快照 {} 声明 {}",
                    f.name, f.is_entity_ref, spec.is_entity_ref
                )));
            }
            if f.is_entity_ref && f.type_ != ComponentFieldType::Int {
                return Err(EntityError::new(format!(
                    "快照 entity-ref 字段 {} 必须是 INT",
                    f.name
                )));
            }
            if f.is_entity_ref {
                for p in &f.int_values {
                    if !EntityIdCodec::is_well_formed(p.value) {
                        return Err(EntityError::new(format!(
                            "快照 entity-ref 字段 {} 的值非良构: {:#x}",
                            f.name, p.value as u64
                        )));
                    }
                }
            }
        }
        let mut seen_slots: HashSet<i32> = HashSet::new();
        let mut max_slot = -1i32;
        for s in &snapshot.slots {
            if s.slot < 0 {
                return Err(EntityError::new(format!("快照槽号为负: {}", s.slot)));
            }
            if !seen_slots.insert(s.slot) {
                return Err(EntityError::new(format!("快照槽 {} 重复", s.slot)));
            }
            if s.state != 0 && !EntityLifecycle::is_valid(s.state) {
                return Err(EntityError::new(format!(
                    "快照生命周期状态非法: {}",
                    s.state
                )));
            }
            if !(1..=MAX_PKG_SHORT_ID).contains(&s.pkg_short_id) {
                return Err(EntityError::new(format!(
                    "快照包短 ID 越域: {}",
                    s.pkg_short_id
                )));
            }
            if s.state != 0 && !(0..snapshot.archetypes.len() as i32).contains(&s.archetype_idx) {
                return Err(EntityError::new(format!(
                    "快照原型下标越界: {}",
                    s.archetype_idx
                )));
            }
            max_slot = max_slot.max(s.slot);
        }
        if max_slot >= MAX_CAPACITY as i32 {
            return Err(EntityError::new(format!(
                "快照槽容量越界: {}",
                max_slot + 1
            )));
        }
        let mut entity_ids: HashSet<i64> = HashSet::with_capacity(snapshot.slots.len() * 2);
        for s in &snapshot.slots {
            if s.state != 0 {
                let id = EntityIdCodec::encode(s.pkg_short_id, s.generation, s.slot)?;
                if !entity_ids.insert(id) {
                    return Err(EntityError::new(format!(
                        "快照活 EntityId 重复: {:#x}",
                        id as u64
                    )));
                }
            }
        }
        for f in &snapshot.fields {
            for p in &f.int_values {
                if !seen_slots.contains(&p.slot) {
                    return Err(EntityError::new(format!(
                        "快照整型字段槽越界: {}[{}]",
                        f.name, p.slot
                    )));
                }
            }
            for p in &f.str_values {
                if !seen_slots.contains(&p.slot) {
                    return Err(EntityError::new(format!(
                        "快照字符串字段槽越界: {}[{}]",
                        f.name, p.slot
                    )));
                }
            }
        }
        for e in &snapshot.edges {
            if !(0..snapshot.relation_kinds.len() as i32).contains(&e.kind_idx) {
                return Err(EntityError::new(format!(
                    "快照关系类型下标越界: {}",
                    e.kind_idx
                )));
            }
            if !entity_ids.contains(&e.from) || !entity_ids.contains(&e.to) {
                return Err(EntityError::new(format!(
                    "快照边端点不在实体集里（悬空边拒绝）：{:#x} → {:#x}",
                    e.from as u64, e.to as u64
                )));
            }
        }
        Ok(())
    }

    fn load(&mut self, snapshot: EntitySnapshot) {
        let mut max_slot = -1i32;
        for s in &snapshot.slots {
            max_slot = max_slot.max(s.slot);
        }
        self.ensure_capacity_for((max_slot + 1) as usize);
        for s in &snapshot.slots {
            let slot = s.slot as usize;
            self.states[slot] = s.state;
            self.generations[slot] = s.generation;
            self.pkg_by_slot[slot] = s.pkg_short_id;
            if s.state != 0 {
                self.archetype_by_slot[slot] =
                    Some(snapshot.archetypes[s.archetype_idx as usize].clone());
                self.live_count += 1;
            }
        }
        self.live_capacity_high_water = max_slot + 1;
        for f in &snapshot.fields {
            let key = crate::entity::upper_key(&f.name);
            match f.type_ {
                ComponentFieldType::Int => {
                    let col = self.int_columns.entry(key).or_insert_with(|| vec![0; self.capacity]);
                    for p in &f.int_values {
                        col[p.slot as usize] = p.value;
                    }
                }
                ComponentFieldType::Str => {
                    let col = self
                        .str_columns
                        .entry(key)
                        .or_insert_with(|| vec![None; self.capacity]);
                    for p in &f.str_values {
                        col[p.slot as usize] = Some(p.value.clone());
                    }
                }
            }
        }
        // 空闲/退休槽重建：退休判据 = generation 顶格。
        for slot in 0..self.live_capacity_high_water as usize {
            if self.states[slot] == 0 {
                if self.generations[slot] >= MAX_GENERATION {
                    self.retired_slots.insert(slot as i32);
                } else {
                    self.free_slots.push_back(slot as i32);
                }
            }
        }
        // 恢复载荷来自外部：关系名表先一次性规范化，再供全部边索引（等价于逐边 upper_key）。
        let kinds: Vec<String> = snapshot
            .relation_kinds
            .iter()
            .map(|kind| crate::entity::upper_key(kind))
            .collect();
        for e in &snapshot.edges {
            let kind = &kinds[e.kind_idx as usize];
            self.write_edge(e.from, kind, e.to, false, e.value);
        }
    }

    fn ensure_capacity_for(&mut self, min_capacity: usize) {
        if min_capacity <= self.capacity {
            return;
        }
        let mut new_cap = self.capacity;
        while new_cap < min_capacity {
            new_cap *= 2;
        }
        self.generations.resize(new_cap, 0);
        self.states.resize(new_cap, 0);
        self.archetype_by_slot.resize(new_cap, None);
        self.pkg_by_slot.resize(new_cap, 0);
        self.grow_all_columns(new_cap);
        self.capacity = new_cap;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kernel() -> EntityKernel {
        let schema = ComponentSchema::new(
            "mod.test",
            "Hero",
            vec![
                ComponentFieldSpec::new("LEVEL", ComponentFieldType::Int, false).unwrap(),
                ComponentFieldSpec::new("PARTNER", ComponentFieldType::Int, true).unwrap(),
                ComponentFieldSpec::new("NAME", ComponentFieldType::Str, false).unwrap(),
            ],
        )
        .unwrap();
        let rel = RelationshipSchema::new("KIN", true, true, false, false, None).unwrap();
        let arch = EntityArchetype::new("Hero", vec!["Hero".to_string()]).unwrap();
        EntityKernel::new(vec![schema], vec![rel], vec![arch], 8).unwrap()
    }

    #[test]
    fn create_set_get_and_destroy_generation() {
        let k = kernel();
        let id = k.create(2, "Hero").unwrap();
        assert!(k.exists(id));
        assert_eq!(k.state_of(id), EntityLifecycle::ACTIVE);
        assert!(k.set_int(id, "LEVEL", 9));
        assert_eq!(k.get_int(id, "LEVEL"), 9);
        assert!(k.set_str(id, "NAME", "Alice"));
        assert_eq!(k.get_str(id, "NAME"), "Alice");
        assert!(k.destroy(id));
        assert!(!k.exists(id));
        // 槽复用：generation 递增，旧 id 悬空
        let id2 = k.create(2, "Hero").unwrap();
        assert_ne!(id, id2);
        assert!(!k.exists(id));
        assert!(k.exists(id2));
    }

    #[test]
    fn relations_and_auto_inverse() {
        let schema = ComponentSchema::new("m", "A", vec![]).unwrap();
        let rel = RelationshipSchema::new("KIN", true, true, false, true, Some("KIN_OF".to_string())).unwrap();
        let arch = EntityArchetype::new("A", vec!["A".to_string()]).unwrap();
        let k = EntityKernel::new(vec![schema], vec![rel], vec![arch], 8).unwrap();
        let a = k.create(2, "A").unwrap();
        let b = k.create(2, "A").unwrap();
        assert!(k.add_relation(a, "KIN", b));
        assert!(k.has_relation(a, "KIN", b));
        assert!(k.has_relation(b, "KIN_OF", a));
        assert_eq!(k.query_relations(a, "KIN", true), vec![b]);
        assert_eq!(k.query_relations(b, "KIN_OF", true), vec![a]);
        assert!(k.set_relation_value(a, "KIN", b, 100));
        assert_eq!(k.get_relation_value(a, "KIN", b), 100);
        assert!(k.remove_relation(a, "KIN", b));
        assert!(!k.has_relation(a, "KIN", b));
        assert!(!k.has_relation(b, "KIN_OF", a));
    }

    #[test]
    fn snapshot_export_restore_roundtrip_and_replace() {
        let k = kernel();
        let a = k.create(2, "Hero").unwrap();
        let b = k.create(2, "Hero").unwrap();
        k.set_int(a, "LEVEL", 7);
        k.set_str(a, "NAME", "A");
        k.add_relation(a, "KIN", b);
        let snap = k.export_snapshot().unwrap();
        assert_eq!(snap.slots.len(), 2);
        assert_eq!(snap.edges.len(), 1);

        let k2 = kernel();
        k2.restore(snap.clone()).unwrap();
        assert_eq!(k2.live_count(), 2);
        assert_eq!(k2.get_int(a, "LEVEL"), 7);
        assert_eq!(k2.get_str(a, "NAME"), "A");
        assert!(k2.has_relation(a, "KIN", b));

        // 非空内核 restore 拒绝
        let k3 = kernel();
        k3.create(2, "Hero").unwrap();
        assert!(k3.restore(snap.clone()).is_err());

        // replace_restore 预检失败保持原样
        let mut bad = snap.clone();
        bad.edges[0].to = 0xDEAD_BEEF;
        let before = k2.export_snapshot().unwrap();
        assert!(k2.replace_restore(bad).is_err());
        let after = k2.export_snapshot().unwrap();
        assert_eq!(before, after);
        // 合法替换
        k2.replace_restore(snap).unwrap();
        assert_eq!(k2.live_count(), 2);
    }

    #[test]
    fn query_filters_state_and_archetype() {
        let k = kernel();
        let a = k.create(2, "Hero").unwrap();
        let _b = k.create(2, "Hero").unwrap();
        k.set_state(a, EntityLifecycle::RETIRED);
        let active = k.query("Hero", EntityLifecycle::ACTIVE).unwrap();
        assert_eq!(active, vec![_b]);
        let retired = k.query("Hero", EntityLifecycle::RETIRED).unwrap();
        assert_eq!(retired, vec![a]);
        assert!(k.query("Nope", 0).is_err());
        assert!(k.query("Hero", 99).is_err());
    }

    #[test]
    fn snapshot_export_is_canonical_across_independent_hash_maps() {
        let build = || {
            let k = kernel();
            let a = k.create(2, "Hero").unwrap();
            let b = k.create(2, "Hero").unwrap();
            k.set_int(a, "LEVEL", 9);
            k.set_str(b, "NAME", "B");
            k.add_relation(a, "KIN", b);
            k.add_relation(b, "KIN", a);
            k.export_snapshot().unwrap()
        };
        let left = build();
        let right = build();
        let names: Vec<&str> = left.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["LEVEL", "NAME", "PARTNER"]);
        assert_eq!(left.relation_kinds, vec!["KIN".to_string()]);
        assert_eq!(
            crate::entity::payload_codec::encode(&left).unwrap(),
            crate::entity::payload_codec::encode(&right).unwrap(),
            "独立内核的同态快照必须编码为相同字节"
        );
    }

    #[test]
    fn restore_normalizes_relation_kind_names_before_indexing_edges() {
        let source = kernel();
        let a = source.create(2, "Hero").unwrap();
        let b = source.create(2, "Hero").unwrap();
        assert!(source.add_relation(a, "kin", b));
        assert!(source.set_relation_value(a, "Kin", b, 321));
        let mut snapshot = source.export_snapshot().unwrap();
        snapshot.relation_kinds[0] = "kIn".to_string();
        let restored = kernel();
        restored.restore(snapshot).unwrap();
        assert!(restored.has_relation(a, "KIN", b));
        assert_eq!(restored.get_relation_value(a, "kin", b), 321);
        assert!(restored.set_relation_value(a, "KiN", b, 654));
        assert_eq!(restored.query_relations(a, "kin", true), vec![b]);
        assert_eq!(restored.export_snapshot().unwrap().relation_kinds, vec!["KIN".to_string()]);
        assert!(restored.remove_relation(a, "kin", b));
        assert!(!restored.has_relation(a, "KIN", b));
    }

    #[test]
    fn create_reports_capacity_exhaustion_instead_of_returning_null_success() {
        let schema = ComponentSchema::new("m", "A", vec![]).unwrap();
        let arch = EntityArchetype::new("A", vec!["A".to_string()]).unwrap();
        let k = EntityKernel::new(vec![schema], vec![], vec![arch], MAX_CAPACITY).unwrap();
        // 测试直接推进水位到容量顶，与百万次 create 后 allocate_slot 的状态等价。
        k.inner.borrow_mut().live_capacity_high_water = MAX_CAPACITY as i32;
        let error = k.create(2, "A").expect_err("capacity exhaustion must be an error, not NULL id");
        assert!(error.message.contains("实体槽容量耗尽"), "{}", error.message);
        assert!(error.message.contains(&MAX_CAPACITY.to_string()), "{}", error.message);
        assert_eq!(k.live_count(), 0);
        assert!(!k.exists(EntityIdCodec::NULL));
    }

    #[test]
    fn edge_lookup_index_stays_consistent_across_unlink_destroy_and_reinsert() {
        let k = kernel();
        let a = k.create(2, "Hero").unwrap();
        let b = k.create(2, "Hero").unwrap();
        let c = k.create(2, "Hero").unwrap();
        let d = k.create(2, "Hero").unwrap();
        for to in [b, c, d] { assert!(k.add_relation(a, "kin", to)); }
        assert!(k.set_relation_value(a, "KIN", b, 1));
        assert!(k.set_relation_value(a, "KIN", c, 2));
        assert!(k.set_relation_value(a, "KIN", d, 3));
        // 删中间项后 Vec 下标前移，索引必须重建到新位置而非悬空/错指。
        assert!(k.remove_relation(a, "KIN", b));
        assert!(!k.has_relation(a, "KIN", b));
        assert_eq!(k.get_relation_value(a, "KIN", c), 2);
        assert_eq!(k.get_relation_value(a, "KIN", d), 3);
        assert!(k.set_relation_value(a, "KIN", d, 30));
        assert_eq!(k.get_relation_value(a, "KIN", d), 30);
        // destroy 第三目标同时清理其入边列表，剩余 d 仍能命中正确值。
        assert!(k.destroy(c));
        assert!(!k.has_relation(a, "KIN", c));
        assert_eq!(k.get_relation_value(a, "KIN", d), 30);
        assert!(k.remove_relation(a, "KIN", d));
        assert!(!k.has_relation(a, "KIN", d));
        assert!(k.add_relation(a, "kin", d));
        assert!(k.has_relation(a, "KIN", d));
    }
}
