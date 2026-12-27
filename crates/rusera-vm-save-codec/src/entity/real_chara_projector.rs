//! 真实角色槽投射桥（Kotlin `RealCharaSlotProjector.kt` 1:1 port；M5-2 生产落点）。
//!
//! 管 EntityId ↔ 原生角色行投射映射生命周期 + 注水/脱水时序 + 退场指针清扫 +
//! 行操作钩子 + 原生 RELATION 格读写 + 活动期行变更闸。业务字段的注水/脱水映射由
//! [`NativeCharaField`] 域清单声明；本类本身只硬编码原生角色协议所需的 `NO` 虚拟号列
//! 与 MASTER/TARGET/ASSI 指针（行置换/退场清扫/关系投射），不硬编码其他游戏业务列名。
//!
//! ## Rust 接线破环（与 Kotlin 循环依赖破法同构）
//!
//! Kotlin 中 projector 持 `VariableStore`、store 又持 projector 钩子；Rust 侧
//! `rusera-vm-store` 已有文件**不允许修改**，故把 store 操作收敛到本 crate 的
//! [`CharaStorePort`]  trait（宿主在 session/runtime 层写适配器，见交付接线点）。
//! 关系投影同步器构造需要 bridge，而 projector 逻辑上是 bridge；为破 bridge→sync→projector
//! 环，生产关系桥拆为 [`CharaStoreRelationBridge`]（持 store 句柄 + 共享图身份映射），
//! projector 在 project/unproject/删行/重置时维护该映射。
//!
//! 锚：`RealCharaSlotProjector.kt:74-429`。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::entity::contracts::{ICharaSlotProjector, IEntityKernel};
use crate::entity::error::EntityError;
use crate::entity::id_codec::EntityIdCodec;
use crate::entity::package_registry::PackageShortIdRegistry;
use crate::entity::relation_sync::{RelationProjectionBridge, RelationProjectionSynchronizer, RosterRow};
use crate::entity::virtual_chara_no::VirtualCharaNoRegistry;

/// 一条注水/脱水域声明：角色行格子 ↔ `__native_chara__` 组件字段。锚：`:16-26`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeCharaField {
    pub variable: String,
    /// 角色位之外的元素下标（0 维传空，1 维传单元素，多维行主序）。
    pub indices: Vec<i64>,
    pub field: String,
    pub is_str: bool,
}

impl NativeCharaField {
    pub fn new(
        variable: impl Into<String>,
        indices: Vec<i64>,
        field: impl Into<String>,
        is_str: bool,
    ) -> Result<Self, EntityError> {
        let variable = variable.into();
        let field = field.into();
        if variable.trim().is_empty() {
            return Err(EntityError::new("域声明的变量名不能为空"));
        }
        if field.trim().is_empty() {
            return Err(EntityError::new("域声明的组件字段名不能为空"));
        }
        Ok(Self {
            variable,
            indices,
            field,
            is_str,
        })
    }
}

/// 宿主 VariableStore/CharacterTable 操作面（Kotlin `VariableStore` 五接点 + RELATION/NO 列）。
///
/// **接线点（lead）**：在 rusera-vm-session/runtime 层为 `rusera_vm_store::VariableStore`
/// 实现本 trait（不改 rusera-vm-store 已有文件）。方法语义逐条对应 Kotlin 源：
/// - `add_pseudo_character` = ADDVOIDCHARA 语义（尾部追加、整行清零），失败 -1；
/// - `delete_character` = `VariableStore.deleteCharacter`（行删除钩子回环由宿主适配器触发
///   [`RealCharaSlotProjector::on_character_row_deleted`]，映射平移自然维护，勿手动双删）；
/// - `no_column_value` = `characters.int0[NO_VAR].get(row,0)`；
/// - `relation_cell`/`set_relation_cell` = `characters.int1[RELATION].get/set(row, physicalCol)`；
/// - `relation_default` = `store.config.relationDef`；
/// - `pointer_var_len` = `store.registry.def(name).dims[0]`，禁用/未注册返回 None；
/// - `projector_bound` = `store.charaSlotProjector === this`（装配序最后回填）；
/// - `bind_projector` = 回填 store 钩子。
pub trait CharaStorePort {
    fn add_pseudo_character(&mut self) -> Result<i32, EntityError>;
    fn delete_character(&mut self, row: i32) -> Result<(), EntityError>;
    fn write_int(&mut self, name: &str, indices: &[i64], value: i64) -> Result<(), EntityError>;
    fn read_int(&self, name: &str, indices: &[i64]) -> Result<i64, EntityError>;
    fn write_str(&mut self, name: &str, indices: &[i64], value: &str) -> Result<(), EntityError>;
    fn read_str(&self, name: &str, indices: &[i64]) -> Result<String, EntityError>;
    fn chara_count(&self) -> usize;
    fn no_column_value(&self, row: i32) -> i64;
    fn relation_cell(&self, row: i32, physical_col: i32) -> i64;
    fn set_relation_cell(&mut self, row: i32, physical_col: i32, value: i64);
    fn relation_default(&self) -> i64;
    fn pointer_var_len(&self, name: &str) -> Option<usize>;
    fn projector_bound(&self) -> bool;
    fn bind_projector(&mut self);
}

/// 原生 RELATION 矩阵桥（Kotlin projector 实现 `RelationProjectionBridge` 的 Rust 拆分版）。
///
/// 列键 = 各行 NO 列值（原生 CSV NO / 投射虚拟 NO）；物理列下标按 NO 列反查当前行号，
/// 列键漂移返回 Err（拒绝静默写错身份）。图身份来自 projector 维护的共享映射。
pub struct CharaStoreRelationBridge {
    store: Rc<RefCell<dyn CharaStorePort>>,
    graph: Rc<RefCell<HashMap<i32, i64>>>,
    /// 列键 → 物理行缓存：每次命中都回读 NO 列验真，行排列/换号后自动失效重扫。
    columns: RefCell<HashMap<i64, i32>>,
}

impl CharaStoreRelationBridge {
    pub fn new(
        store: Rc<RefCell<dyn CharaStorePort>>,
        graph: Rc<RefCell<HashMap<i32, i64>>>,
    ) -> Self {
        Self {
            store,
            graph,
            columns: RefCell::new(HashMap::new()),
        }
    }

    /// 列键 → 物理列下标（NO 列反查当前行号；同 NO 重复取首个，与 keywordToInteger 同形）。
    /// 锚：`RealCharaSlotProjector.kt:338-346`。
    fn physical_column(&self, target_key: i64) -> Result<i32, EntityError> {
        let store = self.store.borrow();
        if let Some(&row) = self.columns.borrow().get(&target_key) {
            if row >= 0
                && (row as usize) < store.chara_count()
                && store.no_column_value(row) == target_key
            {
                return Ok(row);
            }
        }
        for row in 0..store.chara_count() {
            if store.no_column_value(row as i32) == target_key {
                let row = row as i32;
                self.columns.borrow_mut().insert(target_key, row);
                return Ok(row);
            }
        }
        self.columns.borrow_mut().remove(&target_key);
        Err(EntityError::new(format!(
            "关系格列键 {target_key} 不在当前 roster（NO 列无匹配行）——拒绝按漂移键读写"
        )))
    }
}

impl RelationProjectionBridge for CharaStoreRelationBridge {
    fn relation_default(&self) -> i64 {
        self.store.borrow().relation_default()
    }

    fn read_cell(&self, char_index: i32, target_key: i64) -> Result<i64, EntityError> {
        let col = self.physical_column(target_key)?;
        Ok(self.store.borrow().relation_cell(char_index, col))
    }

    fn write_cell(&mut self, char_index: i32, target_key: i64, value: i64) -> Result<(), EntityError> {
        let col = self.physical_column(target_key)?;
        self.store
            .borrow_mut()
            .set_relation_cell(char_index, col, value);
        Ok(())
    }

    fn roster_rows(&self) -> Result<Vec<RosterRow>, EntityError> {
        let store = self.store.borrow();
        Ok((0..store.chara_count())
            .map(|row| RosterRow {
                char_index: row as i32,
                column_key: store.no_column_value(row as i32),
            })
            .collect())
    }

    fn graph_identity_of(&self, char_index: i32) -> i64 {
        self.graph
            .borrow()
            .get(&char_index)
            .copied()
            .unwrap_or(EntityIdCodec::NULL)
    }
}

/// 真实角色槽投射桥（Kotlin `class RealCharaSlotProjector`）。
pub struct RealCharaSlotProjector<'a> {
    store: Rc<RefCell<dyn CharaStorePort>>,
    kernel: &'a dyn IEntityKernel,
    virtual_nos: Option<&'a mut VirtualCharaNoRegistry>,
    pkgs: Option<&'a PackageShortIdRegistry>,
    fields: Vec<NativeCharaField>,
    relations: Option<Rc<RefCell<RelationProjectionSynchronizer<'a>>>>,
    activity_gate: Option<Rc<dyn Fn() -> bool>>,
    /// 行号 → 图身份（与 CharaStoreRelationBridge 共享）。
    graph: Rc<RefCell<HashMap<i32, i64>>>,
    entity_to_chara: HashMap<i64, i32>,
    chara_to_entity: HashMap<i32, i64>,
    roster_generation: i64,
}

impl<'a> RealCharaSlotProjector<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: Rc<RefCell<dyn CharaStorePort>>,
        kernel: &'a dyn IEntityKernel,
        virtual_nos: Option<&'a mut VirtualCharaNoRegistry>,
        pkgs: Option<&'a PackageShortIdRegistry>,
        fields: Vec<NativeCharaField>,
    ) -> Self {
        let graph = Rc::new(RefCell::new(HashMap::new()));
        Self {
            store,
            kernel,
            virtual_nos,
            pkgs,
            fields,
            relations: None,
            activity_gate: None,
            graph,
            entity_to_chara: HashMap::new(),
            chara_to_entity: HashMap::new(),
            roster_generation: 0,
        }
    }

    /// 供宿主构造关系桥（与本投射器共享图身份映射）。
    pub fn relation_bridge(&self) -> CharaStoreRelationBridge {
        CharaStoreRelationBridge::new(self.store.clone(), self.graph.clone())
    }

    /// 绑定关系投影时序面（幂等拒绝重绑）。锚：`:100-103`。
    pub fn attach_relations(
        &mut self,
        sync: Rc<RefCell<RelationProjectionSynchronizer<'a>>>,
    ) -> Result<(), EntityError> {
        if self.relations.is_some() {
            return Err(EntityError::new("关系投影同步器重复绑定"));
        }
        self.relations = Some(sync);
        Ok(())
    }

    /// 当前关系投影同步器（取证/诊断消费面；未接线 = None）。锚：`:97`。
    pub fn relation_synchronizer_or_null(&self) -> Option<&Rc<RefCell<RelationProjectionSynchronizer<'a>>>> {
        self.relations.as_ref()
    }

    /// 晚装活动期变更闸；已装配拒绝重绑。锚：`:133-136`。
    pub fn bind_activity_gate(&mut self, probe: Rc<dyn Fn() -> bool>) -> Result<(), EntityError> {
        if self.activity_gate.is_some() {
            return Err(EntityError::new(
                "活动期投射变更闸重复绑定:先解绑本会话探针再重绑",
            ));
        }
        self.activity_gate = Some(probe);
        Ok(())
    }

    /// 收口解绑：只解 probe 自己那一份；重复/他人实例 no-op。锚：`:142-144`。
    pub fn unbind_activity_gate(&mut self, probe: &Rc<dyn Fn() -> bool>) {
        if let Some(current) = &self.activity_gate {
            if Rc::ptr_eq(current, probe) {
                self.activity_gate = None;
            }
        }
    }

    pub fn activity_gate_bound(&self) -> bool {
        self.activity_gate.is_some()
    }

    /// 当前投射实体数（诊断/配额面）。
    pub fn projected_count(&self) -> usize {
        self.entity_to_chara.len()
    }

    /// 行变更面闸检查：活动调用栈内当场 Err（对齐 Kotlin IllegalStateException）。锚：`:150-159`。
    fn assert_outside_active_call_stack(&self, operation: &str, entity_id: i64) -> Result<(), EntityError> {
        let Some(gate) = &self.activity_gate else {
            return Ok(());
        };
        if !gate() {
            return Ok(());
        }
        Err(EntityError::new(format!(
            "活动调用栈内禁止投射变更:{operation}(EntityId={:#x})被拒——VM 正在执行脚本帧,行增删只允许在 VM 完全让出控制权的页边界提交(era-arch-v61u.md §7 Mutation Boundary;请改经 RuntimeScheduler.submit 到转移边界兑现,脚本自身 SORTCHARA/DELCHARA 即时语义不受影响)",
            entity_id as u64
        )))
    }

    /// 可失败版 project（trait 方法在 Err 时 panic 以对齐 Kotlin 异常语义）。
    pub fn project_checked(&mut self, entity_id: i64) -> Result<i32, EntityError> {
        self.assert_outside_active_call_stack("project", entity_id)?;
        if let Some(&row) = self.entity_to_chara.get(&entity_id) {
            return Ok(row);
        }
        if !self.kernel.exists(entity_id) {
            return Ok(-1);
        }
        if let Some(pkgs) = self.pkgs {
            if pkgs
                .package_id_of(EntityIdCodec::pkg_short_id_of(entity_id))
                .is_none()
            {
                return Ok(-1);
            }
        }
        let row = self.store.borrow_mut().add_pseudo_character()?;
        if row < 0 {
            return Ok(-1);
        }
        if let Err(error) = self.pour(entity_id, row) {
            return Err(self.fail_projection(entity_id, row, false, error));
        }
        let mut allocated_virtual = false;
        let virtual_result: Result<(), EntityError> = (|| {
            if let Some(virtual_nos) = self.virtual_nos.as_deref_mut() {
                let was_allocated = virtual_nos.virtual_no_of(entity_id).is_some();
                let no = virtual_nos.allocate(entity_id)?;
                allocated_virtual = !was_allocated;
                self.store.borrow_mut().write_int("NO", &[row as i64], no as i64)?;
            }
            Ok(())
        })();
        if let Err(error) = virtual_result {
            return Err(self.fail_projection(entity_id, row, allocated_virtual, error));
        }
        self.entity_to_chara.insert(entity_id, row);
        self.chara_to_entity.insert(row, entity_id);
        self.graph.borrow_mut().insert(row, entity_id);
        let relation_result = self
            .relations
            .as_ref()
            .map(|relations| relations.borrow_mut().on_projected(entity_id, row));
        if let Some(Err(error)) = relation_result {
            return Err(self.fail_projection(entity_id, row, allocated_virtual, error));
        }
        Ok(row)
    }

    /// 进场任一步失败：撤映射/虚拟 NO/新角色行，保留首个错误并附回滚诊断。
    fn fail_projection(
        &mut self,
        entity_id: i64,
        row: i32,
        allocated_virtual: bool,
        primary: EntityError,
    ) -> EntityError {
        self.entity_to_chara.remove(&entity_id);
        self.chara_to_entity.remove(&row);
        self.graph.borrow_mut().remove(&row);
        if allocated_virtual {
            if let Some(virtual_nos) = self.virtual_nos.as_deref_mut() {
                virtual_nos.retire(entity_id);
            }
        }
        match self.store.borrow_mut().delete_character(row) {
            Ok(()) => primary,
            Err(rollback) => EntityError::new(format!("{primary}；进场回滚删除角色行 {row} 失败: {rollback}")),
        }
    }

    /// 可失败版 unproject。
    pub fn unproject_checked(&mut self, entity_id: i64) -> Result<bool, EntityError> {
        self.assert_outside_active_call_stack("unproject", entity_id)?;
        let Some(&row) = self.entity_to_chara.get(&entity_id) else {
            return Ok(false);
        };
        if !self.store.borrow().projector_bound() {
            return Err(EntityError::new(
                "RealCharaSlotProjector 未绑定到 store.charaSlotProjector——先按装配序回填再退场",
            ));
        }
        // 时序铁律：先脱水，再关系回写 + 清残留，最后删行。
        self.sync_from_chara_slot(entity_id)?;
        if let Some(relations) = self.relations.as_ref() {
            relations.borrow_mut().on_unprojecting(entity_id, row)?;
        }
        self.store.borrow_mut().delete_character(row)?;
        self.sweep_pointers(row)?;
        Ok(true)
    }

    /// 域注水：组件字段 → 活行格子。锚：`:349-355`。
    fn pour(&mut self, entity_id: i64, row: i32) -> Result<(), EntityError> {
        let mut indices = Vec::with_capacity(4);
        let mut store = self.store.borrow_mut();
        for f in &self.fields {
            fill_row_indices(&mut indices, row, &f.indices);
            if f.is_str {
                let value = self.kernel.get_str(entity_id, &f.field);
                store.write_str(&f.variable, &indices, &value)?;
            } else {
                let value = self.kernel.get_int(entity_id, &f.field);
                store.write_int(&f.variable, &indices, value)?;
            }
        }
        Ok(())
    }

    /// 域脱水：活行格子 → 组件字段；字段未注册 fail-closed。锚：`:358-369`。
    fn capture(&mut self, entity_id: i64, row: i32) -> Result<(), EntityError> {
        let mut indices = Vec::with_capacity(4);
        let store = self.store.borrow();
        for f in &self.fields {
            fill_row_indices(&mut indices, row, &f.indices);
            let ok = if f.is_str {
                let value = store.read_str(&f.variable, &indices)?;
                self.kernel.set_str(entity_id, &f.field, &value)
            } else {
                let value = store.read_int(&f.variable, &indices)?;
                self.kernel.set_int(entity_id, &f.field, value)
            };
            if !ok {
                return Err(EntityError::new(format!(
                    "脱水失败：组件字段 {} 未注册或类型不符（EntityId={:#x}，域 {}{:?}）——声明事务缺字段，拒收而非静默丢",
                    f.field.to_uppercase(),
                    entity_id as u64,
                    f.variable,
                    f.indices
                )));
            }
        }
        Ok(())
    }

    /// 引擎已知指针清扫：TARGET/ASSI/PLAYER 等于 deletedPos 置 -1、大于者减 1。锚：`:385-397`。
    fn sweep_pointers(&mut self, deleted_pos: i32) -> Result<(), EntityError> {
        let mut store = self.store.borrow_mut();
        let mut idx = [0i64; 1];
        for name in ["TARGET", "ASSI", "PLAYER"] {
            let Some(len) = store.pointer_var_len(name) else {
                continue;
            };
            for i in 0..len {
                idx[0] = i as i64;
                let v = store.read_int(name, &idx)?;
                if v == deleted_pos as i64 {
                    store.write_int(name, &idx, POINTER_DEFAULT)?;
                } else if v > deleted_pos as i64 {
                    store.write_int(name, &idx, v - 1)?;
                }
            }
        }
        Ok(())
    }

    /// 大于 deletedIndex 的行号左移 1。锚：`:400-406`。
    fn shift_after(&mut self, deleted_index: i32) {
        self.roster_generation += 1;
        let mut graph = self.graph.borrow_mut();
        graph.clear();
        for (&entity, row) in &mut self.entity_to_chara {
            if *row > deleted_index {
                *row -= 1;
            }
            graph.insert(*row, entity);
        }
        self.chara_to_entity.clear();
        for (&entity, &row) in &self.entity_to_chara {
            self.chara_to_entity.insert(row, entity);
        }
    }

    fn rewrite(&mut self, mapping: HashMap<i64, i32>) {
        self.roster_generation += 1;
        self.entity_to_chara.clear();
        self.chara_to_entity.clear();
        let mut graph = self.graph.borrow_mut();
        graph.clear();
        for (entity, row) in mapping {
            self.entity_to_chara.insert(entity, row);
            self.chara_to_entity.insert(row, entity);
            graph.insert(row, entity);
        }
    }

    /// 排列钩子可失败版（trait 方法在 Err 时 panic）。
    pub fn permute_rows(&mut self, old_to_new_index_map: &[i32]) -> Result<(), EntityError> {
        let mut new_map = HashMap::with_capacity(self.entity_to_chara.len() * 2);
        let mut seen_rows = HashSet::with_capacity(self.entity_to_chara.len() * 2);
        for (&entity, &old_row) in &self.entity_to_chara {
            let new_row = old_to_new_index_map
                .get(old_row as usize)
                .copied()
                .filter(|r| *r >= 0)
                .ok_or_else(|| {
                    EntityError::new(format!(
                        "行排列钩子把已投射实体（EntityId={:#x}，行 {old_row}）映射到 -1——先 unproject 再排列，或修正排列表（fail-closed）",
                        entity as u64
                    ))
                })?;
            if !seen_rows.insert(new_row) {
                return Err(EntityError::new(format!(
                    "行排列钩子把两个已投射实体折到同一行 {new_row}——排列表损坏，拒绝"
                )));
            }
            new_map.insert(entity, new_row);
        }
        self.rewrite(new_map);
        Ok(())
    }
}

/// 角色位 + 元素下标拼成 store 索引（首元素 = 行号），复用调用方缓冲。
fn fill_row_indices(out: &mut Vec<i64>, row: i32, elem: &[i64]) {
    out.clear();
    out.push(row as i64);
    out.extend_from_slice(elem);
}

const POINTER_DEFAULT: i64 = -1;

impl<'a> ICharaSlotProjector for RealCharaSlotProjector<'a> {
    fn project(&mut self, entity_id: i64) -> Result<i32, EntityError> {
        self.project_checked(entity_id)
    }

    fn unproject(&mut self, entity_id: i64) -> Result<bool, EntityError> {
        self.unproject_checked(entity_id)
    }

    fn char_index_of(&self, entity_id: i64) -> i32 {
        self.entity_to_chara.get(&entity_id).copied().unwrap_or(-1)
    }

    fn roster_generation(&self) -> i64 {
        self.roster_generation
    }

    fn char_index_of_checked(&self, entity_id: i64, expected_generation: i64) -> i32 {
        if self.roster_generation != expected_generation {
            -1
        } else {
            self.char_index_of(entity_id)
        }
    }

    fn entity_at(&self, char_index: i32) -> i64 {
        self.chara_to_entity
            .get(&char_index)
            .copied()
            .unwrap_or(EntityIdCodec::NULL)
    }

    fn projected_entities(&self) -> Vec<i64> {
        let mut ids: Vec<i64> = self.entity_to_chara.keys().copied().collect();
        ids.sort();
        ids
    }

    fn sync_from_chara_slot(&mut self, entity_id: i64) -> Result<(), EntityError> {
        if let Some(&row) = self.entity_to_chara.get(&entity_id) {
            self.capture(entity_id, row)?;
        }
        Ok(())
    }

    fn on_character_rows_permuted(&mut self, old_to_new_index_map: &[i32]) -> Result<(), EntityError> {
        self.permute_rows(old_to_new_index_map)
    }

    fn on_character_row_deleted(&mut self, deleted_index: i32) {
        if let Some(entity) = self.chara_to_entity.remove(&deleted_index) {
            self.entity_to_chara.remove(&entity);
            self.graph.borrow_mut().remove(&deleted_index);
            if let Some(virtual_nos) = self.virtual_nos.as_deref_mut() {
                virtual_nos.retire(entity);
            }
            if let Some(relations) = self.relations.as_ref() {
                relations.borrow_mut().forget(entity);
            }
        }
        self.shift_after(deleted_index);
    }

    fn on_world_reset(&mut self) {
        if let Some(relations) = self.relations.as_ref() {
            relations.borrow_mut().forget_all();
        }
        self.rewrite(HashMap::new());
        if let Some(virtual_nos) = self.virtual_nos.as_deref_mut() {
            virtual_nos.reset_identities();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::contracts::{ComponentSchema, EntityArchetype};
    use crate::entity::kernel::EntityKernel;
    use crate::entity::virtual_chara_no::VIRTUAL_NO_BASE;
    use std::collections::HashMap;

    struct FakeStore {
        rows: usize,
        no: HashMap<i32, i64>,
        relation: HashMap<(i32, i32), i64>,
        ints: HashMap<(String, Vec<i64>), i64>,
        strs: HashMap<(String, Vec<i64>), String>,
        pointer_lens: HashMap<String, usize>,
        bound: bool,
        deleted: Vec<i32>,
        fail_write_int: Option<String>,
    }
    impl CharaStorePort for FakeStore {
        fn add_pseudo_character(&mut self) -> Result<i32, EntityError> {
            let row = self.rows as i32;
            self.rows += 1;
            self.no.insert(row, 0);
            Ok(row)
        }
        fn delete_character(&mut self, _row: i32) -> Result<(), EntityError> {
            self.deleted.push(_row);
            if self.rows > 0 {
                self.rows -= 1;
            }
            Ok(())
        }
        fn write_int(&mut self, name: &str, indices: &[i64], value: i64) -> Result<(), EntityError> {
            if self.fail_write_int.as_deref() == Some(name) {
                return Err(EntityError::new(format!("注入的写 {name} 失败")));
            }
            self.ints.insert((name.to_string(), indices.to_vec()), value);
            Ok(())
        }
        fn read_int(&self, name: &str, indices: &[i64]) -> Result<i64, EntityError> {
            Ok(self.ints.get(&(name.to_string(), indices.to_vec())).copied().unwrap_or(0))
        }
        fn write_str(&mut self, name: &str, indices: &[i64], value: &str) -> Result<(), EntityError> {
            self.strs.insert((name.to_string(), indices.to_vec()), value.to_string());
            Ok(())
        }
        fn read_str(&self, name: &str, indices: &[i64]) -> Result<String, EntityError> {
            Ok(self.strs.get(&(name.to_string(), indices.to_vec())).cloned().unwrap_or_default())
        }
        fn chara_count(&self) -> usize {
            self.rows
        }
        fn no_column_value(&self, row: i32) -> i64 {
            self.no.get(&row).copied().unwrap_or(0)
        }
        fn relation_cell(&self, row: i32, col: i32) -> i64 {
            self.relation.get(&(row, col)).copied().unwrap_or(0)
        }
        fn set_relation_cell(&mut self, row: i32, col: i32, value: i64) {
            self.relation.insert((row, col), value);
        }
        fn relation_default(&self) -> i64 {
            0
        }
        fn pointer_var_len(&self, name: &str) -> Option<usize> {
            self.pointer_lens.get(name).copied()
        }
        fn projector_bound(&self) -> bool {
            self.bound
        }
        fn bind_projector(&mut self) {
            self.bound = true;
        }
    }

    fn kernel() -> EntityKernel {
        let schema = ComponentSchema::new(
            "m",
            "A",
            vec![crate::entity::contracts::ComponentFieldSpec::new(
                "LV",
                crate::entity::contracts::ComponentFieldType::Int,
                false,
            )
            .unwrap()],
        )
        .unwrap();
        let arch = EntityArchetype::new("A", vec!["A".to_string()]).unwrap();
        EntityKernel::new(vec![schema], vec![], vec![arch], 16).unwrap()
    }

    #[test]
    fn project_writes_no_and_pours_then_unproject_requires_bound() {
        let k = kernel();
        let id = k.create(2, "A").unwrap();
        k.set_int(id, "LV", 42);
        let store = Rc::new(RefCell::new(FakeStore {
            rows: 0,
            no: HashMap::new(),
            relation: HashMap::new(),
            ints: HashMap::new(),
            strs: HashMap::new(),
            pointer_lens: HashMap::new(),
            bound: false,
            deleted: Vec::new(),
            fail_write_int: None,
        }));
        let fields = vec![NativeCharaField::new("LV", vec![], "LV", false).unwrap()];
        let mut projector = RealCharaSlotProjector::new(store.clone(), &k, None, None, fields);
        let row = projector.project(id).unwrap();
        assert_eq!(row, 0);
        assert_eq!(store.borrow().no[&0], 0); // 无 virtual registry 不写 NO
        assert_eq!(store.borrow().read_int("LV", &[0]).unwrap(), 42);
        // 未绑定 store 钩子，unproject 拒绝
        assert!(projector.unproject_checked(id).is_err());
        store.borrow_mut().bind_projector();
        assert!(projector.unproject_checked(id).unwrap());
        // 生产适配器在 delete_character 内同步回环 on_character_row_deleted（解映射+平移）；
        // fake store 不持 projector 句柄，这里手动模拟该钩子回环。
        projector.on_character_row_deleted(0);
        assert_eq!(projector.projected_count(), 0);
    }

    #[test]
    fn project_with_virtual_no_writes_no_column() {
        let k = kernel();
        let id = k.create(2, "A").unwrap();
        let store = Rc::new(RefCell::new(FakeStore {
            rows: 0,
            no: HashMap::new(),
            relation: HashMap::new(),
            ints: HashMap::new(),
            strs: HashMap::new(),
            pointer_lens: HashMap::new(),
            bound: true,
            deleted: Vec::new(),
            fail_write_int: None,
        }));
        let mut virtual_nos = VirtualCharaNoRegistry::new();
        let mut projector =
            RealCharaSlotProjector::new(store.clone(), &k, Some(&mut virtual_nos), None, vec![]);
        let row = projector.project(id).unwrap();
        assert_eq!(row, 0);
        // 投射写 NO 列走 store.write_int("NO",[row],no)（生产适配器落 characters.int0）。
        assert_eq!(store.borrow().read_int("NO", &[0]).unwrap(), VIRTUAL_NO_BASE as i64);
        assert_eq!(virtual_nos.virtual_no_of(id), Some(VIRTUAL_NO_BASE));
    }

    #[test]
    fn malformed_field_capture_error_keeps_row_and_mapping() {
        let k = kernel();
        let id = k.create(2, "A").unwrap();
        let store = Rc::new(RefCell::new(FakeStore {
            rows: 0,
            no: HashMap::new(),
            relation: HashMap::new(),
            ints: HashMap::new(),
            strs: HashMap::new(),
            pointer_lens: HashMap::new(),
            bound: true,
            deleted: Vec::new(),
            fail_write_int: None,
        }));
        let fields = vec![
            NativeCharaField::new("LV", vec![], "LV", false).unwrap(),
            NativeCharaField::new("GHOST", vec![], "MISSING", false).unwrap(),
        ];
        let mut projector = RealCharaSlotProjector::new(store.clone(), &k, None, None, fields);
        let row = projector.project_checked(id).unwrap();
        assert_eq!(row, 0);
        let error = projector.unproject_checked(id).expect_err("capture must fail on unregistered field");
        assert!(error.to_string().contains("脱水失败"), "{error}");
        assert_eq!(projector.projected_count(), 1, "脱水失败不得解除投射映射");
        assert_eq!(projector.char_index_of(id), 0);
        assert!(store.borrow().deleted.is_empty(), "脱水失败不得删除活行");
    }

    #[test]
    fn failed_pour_rolls_back_new_row_and_mapping() {
        let k = kernel();
        let id = k.create(2, "A").unwrap();
        let store = Rc::new(RefCell::new(FakeStore {
            rows: 0,
            no: HashMap::new(),
            relation: HashMap::new(),
            ints: HashMap::new(),
            strs: HashMap::new(),
            pointer_lens: HashMap::new(),
            bound: true,
            deleted: Vec::new(),
            fail_write_int: Some("LV".to_string()),
        }));
        let fields = vec![NativeCharaField::new("LV", vec![], "LV", false).unwrap()];
        let mut projector = RealCharaSlotProjector::new(store.clone(), &k, None, None, fields);
        let error = projector.project_checked(id).expect_err("pour failure must not leave orphan row");
        assert!(error.to_string().contains("注入的写 LV 失败"), "{error}");
        assert_eq!(projector.projected_count(), 0);
        assert!(store.borrow().deleted.contains(&0), "新分配行必须回滚删除");
        assert_eq!(store.borrow().rows, 0);
    }

    #[test]
    fn relation_bridge_column_cache_detects_no_column_swap() {
        let k = kernel();
        let store = Rc::new(RefCell::new(FakeStore {
            rows: 2,
            no: HashMap::from([(0, 100), (1, 101)]),
            relation: HashMap::from([((0, 0), 55), ((0, 1), 77)]),
            ints: HashMap::new(),
            strs: HashMap::new(),
            pointer_lens: HashMap::new(),
            bound: true,
            deleted: Vec::new(),
            fail_write_int: None,
        }));
        let projector = RealCharaSlotProjector::new(store.clone(), &k, None, None, vec![]);
        let mut bridge = projector.relation_bridge();
        // 首次查询走线性扫描并缓存 101 → row 1。
        assert_eq!(bridge.read_cell(0, 101).unwrap(), 77);
        // 模拟行置换：NO 列换号但物理行不变，缓存命中必须回读 NO 验真后失效。
        store.borrow_mut().no = HashMap::from([(0, 101), (1, 100)]);
        assert_eq!(bridge.read_cell(0, 101).unwrap(), 55);
        // 写格同样定位到新物理列。
        bridge.write_cell(0, 101, 66).unwrap();
        assert_eq!(bridge.read_cell(0, 101).unwrap(), 66);
    }
}
