//! 关系投影同步器（Kotlin `RelationProjectionSynchronizer.kt` 1:1 port；ERA Runtime 2.0 §7）。
//!
//! ```text
//! 原生 RELATION 矩阵  ←→  本同步器  ←→  实体关系图（IEntityKernel）
//! ```
//!
//! - 进场 [`RelationProjectionSynchronizer::on_projected`]：把 roster 中有图身份的端点与本实体
//!   的关系边值写进原生格（双向各一格），随后逐格实读存基线；
//! - 退场 [`RelationProjectionSynchronizer::on_unprojecting`]（必须在删行前）：按基线差分回写图，
//!   再只清退场者自己的行与列；
//! - 图是唯一持久真相：无锚/非 roster 扩展实体的关系从不进原生矩阵。
//!
//! 基线按**列键**存（不存行号），行平移无需重映射；列键漂移当场拒绝。
//! 读得到但写不进图的改动进 [`RelationWriteBackReport::unwritten`]；基线列键消失进 `gone_keys`。
//!
//! Rust 侧桥以 `Rc<RefCell<dyn RelationProjectionBridge>>` 注入：生产实现
//! （`RealCharaSlotProjector` 的 store 适配器）与同步器构成 bridge→sync 环，用共享句柄破环。
//! 锚：`RelationProjectionSynchronizer.kt:105-386`。

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use crate::entity::contracts::IEntityKernel;
use crate::entity::error::EntityError;
use crate::entity::id_codec::EntityIdCodec;

/// roster 的一行：物理行号 + 稳定列键（同步器的 addressing 单位）。锚：`:4`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RosterRow {
    pub char_index: i32,
    pub column_key: i64,
}

/// 宿主桥：原生 RELATION 矩阵格子读写 + roster 行表 + 行的图身份。锚：`:15-36`。
pub trait RelationProjectionBridge {
    /// 原生格默认值（Config.RelationDef；新行全填此值）。
    fn relation_default(&self) -> i64;
    /// 读一格；target_key 是列键（宿主翻译成物理列下标）。列键漂移返回 Err。
    fn read_cell(&self, char_index: i32, target_key: i64) -> Result<i64, EntityError>;
    /// 写一格。
    fn write_cell(&mut self, char_index: i32, target_key: i64, value: i64) -> Result<(), EntityError>;
    /// 当前 roster 全部行（原生 + 已投射），行号升序、列键互异。
    fn roster_rows(&self) -> Result<Vec<RosterRow>, EntityError>;
    /// 该行在实体图里的身份；无锚返回 [`EntityIdCodec::NULL`]。
    fn graph_identity_of(&self, char_index: i32) -> i64;
}

/// 回写失败原因。锚：`:137`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnwrittenReason {
    /// 对端是原生行但宿主没给锚实体（M5-2 接线缺口，必须上诊断面）。
    NoAnchor,
    /// 对端实体在投射期间被 destroy。
    EntityGone,
}

/// 一条读得到但写不进图的改动。锚：`:139-145`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnwrittenChange {
    pub from_key: i64,
    pub to_key: i64,
    pub old_value: i64,
    pub new_value: i64,
    pub reason: UnwrittenReason,
}

/// 一次退场回写结果。`is_clean` 为假即有改动没进图，宿主必须上诊断面。锚：`:129-148`。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RelationWriteBackReport {
    /// 成功写回图的改动数（建边/改值/按默认值摘边都算一次）。
    pub applied: i32,
    pub unwritten: Vec<UnwrittenChange>,
    /// 基线里已不在 roster 的列键（格子随行消失，无从读取）。
    pub gone_keys: Vec<i64>,
}

impl RelationWriteBackReport {
    pub fn is_clean(&self) -> bool {
        self.unwritten.is_empty() && self.gone_keys.is_empty()
    }
}

/// 一个投射实体的基线：本实体行上指向各列键的值 + 各列键行上指向本实体列键的值。锚：`:150-156`。
#[derive(Debug, Clone)]
struct Baseline {
    column_key: i64,
    outgoing: HashMap<i64, i64>,
    incoming: HashMap<i64, i64>,
}

/// 关系投影同步器（Kotlin `class RelationProjectionSynchronizer`）。
pub struct RelationProjectionSynchronizer<'a> {
    kernel: &'a dyn IEntityKernel,
    bridge: Rc<RefCell<dyn RelationProjectionBridge>>,
    projection_kind: String,
    baselines: HashMap<i64, Baseline>,
    unwritten_log: Vec<UnwrittenChange>,
    gone_key_log: Vec<i64>,
    last_report: Option<RelationWriteBackReport>,
    lost_write_backs: i32,
}

impl<'a> RelationProjectionSynchronizer<'a> {
    /// 构造并 fail-closed 校验投影 kind（有向、无 autoInverse、已注册）。锚：`:111-126`。
    pub fn new(
        kernel: &'a dyn IEntityKernel,
        bridge: Rc<RefCell<dyn RelationProjectionBridge>>,
        projection_kind: impl Into<String>,
    ) -> Result<Self, EntityError> {
        let projection_kind = projection_kind.into();
        if projection_kind.trim().is_empty() {
            return Err(EntityError::new("投影关系类型名为空"));
        }
        let schema = kernel.relation_schema_of(&projection_kind).ok_or_else(|| {
            EntityError::new(format!(
                "投影关系类型未注册: {projection_kind}（声明事务先行，运行期不隐式建关系类型）"
            ))
        })?;
        if !schema.directed {
            return Err(EntityError::new(format!(
                "投影关系类型 {projection_kind} 声明为无向——原生 RELATION 的 A:B 与 B:A 是两个独立格，无向边只存一份值，退场回写会把两格折成一份（有损）。投影 kind 必须是有向边"
            )));
        }
        if schema.auto_inverse {
            return Err(EntityError::new(format!(
                "投影关系类型 {projection_kind} 启用 autoInverse——反向格对应的是 {:?} 那条边而不是本 kind，进场会按本 kind 查反向格从而读空（有损）。投影 kind 必须是普通有向边",
                schema.inverse_name
            )));
        }
        Ok(Self {
            kernel,
            bridge,
            projection_kind,
            baselines: HashMap::new(),
            unwritten_log: Vec::new(),
            gone_key_log: Vec::new(),
            last_report: None,
            lost_write_backs: 0,
        })
    }

    pub fn active_projections(&self) -> usize {
        self.baselines.len()
    }

    pub fn unwritten_changes(&self) -> Vec<UnwrittenChange> {
        self.unwritten_log.clone()
    }

    pub fn gone_key_count(&self) -> usize {
        self.gone_key_log.len()
    }

    pub fn last_report(&self) -> Option<&RelationWriteBackReport> {
        self.last_report.as_ref()
    }

    pub fn lost_write_backs(&self) -> i32 {
        self.lost_write_backs
    }

    /// 进场：恢复关系子矩阵并登记基线。锚：`:184-220`。
    pub fn on_projected(&mut self, entity_id: i64, char_index: i32) -> Result<(), EntityError> {
        if !EntityIdCodec::is_well_formed(entity_id) {
            return Err(EntityError::new(format!(
                "进场实体非良构: {:#x}",
                entity_id as u64
            )));
        }
        if char_index < 0 {
            return Err(EntityError::new(format!("进场行号为负: {char_index}")));
        }
        if self.baselines.contains_key(&entity_id) {
            return Err(EntityError::new(format!(
                "重复进场登记（EntityId={:#x}）——基线会被覆盖，投射期间的变化就查不出来了",
                entity_id as u64
            )));
        }
        let rows = self.validated_rows()?;
        let me = rows
            .iter()
            .find(|r| r.char_index == char_index)
            .copied()
            .ok_or_else(|| {
                EntityError::new(format!(
                    "进场行 {char_index} 不在 roster 里（宿主桥与角色表不同步）"
                ))
            })?;
        // 预校验先于任何写格。
        let mut identities: HashMap<i32, i64> = HashMap::with_capacity(rows.len() * 2);
        {
            let bridge = self.bridge.borrow();
            for row in &rows {
                let identity = bridge.graph_identity_of(row.char_index);
                if identity != EntityIdCodec::NULL && !EntityIdCodec::is_well_formed(identity) {
                    return Err(EntityError::new(format!(
                        "roster 行 {} 的图身份非良构: {identity:#x}",
                        row.char_index as u64
                    )));
                }
                identities.insert(row.char_index, identity);
            }
        }
        let default = self.bridge.borrow().relation_default();
        // 1. 投影：只对有图身份的其它端点写格（双向）。
        let mut bridge = self.bridge.borrow_mut();
        for other in &rows {
            if other.char_index == char_index || other.column_key == me.column_key {
                continue;
            }
            let identity = identities[&other.char_index];
            if identity == EntityIdCodec::NULL {
                continue;
            }
            let v1 = self.graph_value_or(entity_id, identity, default);
            bridge.write_cell(char_index, other.column_key, v1)?;
            let v2 = self.graph_value_or(identity, entity_id, default);
            bridge.write_cell(other.char_index, me.column_key, v2)?;
        }
        drop(bridge);
        // 2. 基线：逐格实读（含无锚列）。
        let mut outgoing = HashMap::with_capacity(rows.len() * 2);
        let mut incoming = HashMap::with_capacity(rows.len() * 2);
        {
            let bridge = self.bridge.borrow();
            for other in &rows {
                if other.char_index == char_index || other.column_key == me.column_key {
                    continue;
                }
                outgoing.insert(
                    other.column_key,
                    bridge.read_cell(char_index, other.column_key)?,
                );
                incoming.insert(
                    other.column_key,
                    bridge.read_cell(other.char_index, me.column_key)?,
                );
            }
        }
        self.baselines.insert(
            entity_id,
            Baseline {
                column_key: me.column_key,
                outgoing,
                incoming,
            },
        );
        Ok(())
    }

    /// 退场：差分回写 + 清自己的行与列。必须在删行之前调用。锚：`:231-288`。
    pub fn on_unprojecting(
        &mut self,
        entity_id: i64,
        char_index: i32,
    ) -> Result<RelationWriteBackReport, EntityError> {
        // 失败路径（行/列键校验、桥读取、矩阵清理）保留基线以便修复后重试，提交点才移除。
        let baseline = self.baselines.get(&entity_id).cloned().ok_or_else(|| {
            EntityError::new(format!(
                "退场回写无基线（EntityId={:#x}）——进场登记缺失或已回写过",
                entity_id as u64
            ))
        })?;
        let rows = self.validated_rows()?;
        let me = rows
            .iter()
            .find(|r| r.char_index == char_index)
            .copied()
            .ok_or_else(|| {
                EntityError::new(format!(
                    "退场行 {char_index} 不在 roster 里（删行早于回写，时序违约）"
                ))
            })?;
        if me.column_key != baseline.column_key {
            return Err(EntityError::new(format!(
                "退场时列键漂移（进场 {} → 现在 {}）——拒绝按漂移键回写",
                baseline.column_key, me.column_key
            )));
        }
        let default = self.bridge.borrow().relation_default();
        let mut by_key: HashMap<i64, RosterRow> = HashMap::with_capacity(rows.len() * 2);
        for row in &rows {
            if row.char_index == char_index || row.column_key == baseline.column_key {
                continue;
            }
            by_key.insert(row.column_key, *row);
        }
        // 基线键 ∪ 当前键按数值升序处理，诊断清单和部分失败时的已写回集合均确定。
        let mut keys: BTreeSet<i64> = BTreeSet::new();
        keys.extend(baseline.outgoing.keys().copied());
        keys.extend(baseline.incoming.keys().copied());
        keys.extend(by_key.keys().copied());

        let mut applied = 0i32;
        let mut unwritten = Vec::new();
        let mut gone = Vec::new();
        for key in keys {
            let Some(other) = by_key.get(&key).copied() else {
                gone.push(key);
                continue;
            };
            let base_out = baseline.outgoing.get(&key).copied().unwrap_or(default);
            let base_in = baseline.incoming.get(&key).copied().unwrap_or(default);
            let (now_out, now_in, identity) = {
                let bridge = self.bridge.borrow();
                (
                    bridge.read_cell(char_index, key)?,
                    bridge.read_cell(other.char_index, baseline.column_key)?,
                    bridge.graph_identity_of(other.char_index),
                )
            };
            if now_out != base_out {
                applied += self.write_back(
                    entity_id,
                    identity,
                    baseline.column_key,
                    key,
                    base_out,
                    now_out,
                    default,
                    &mut unwritten,
                )?;
            }
            if now_in != base_in {
                applied += self.write_back(
                    identity,
                    entity_id,
                    key,
                    baseline.column_key,
                    base_in,
                    now_in,
                    default,
                    &mut unwritten,
                )?;
            }
        }
        // 清残留：只清退场者自己的行与列（自反格不碰）。
        let mut bridge = self.bridge.borrow_mut();
        for other in &rows {
            if other.char_index == char_index || other.column_key == baseline.column_key {
                continue;
            }
            bridge.write_cell(other.char_index, baseline.column_key, default)?;
            bridge.write_cell(char_index, other.column_key, default)?;
        }
        drop(bridge);
        self.baselines.remove(&entity_id);
        self.drop_key_from_other_baselines(baseline.column_key);
        self.unwritten_log.extend(unwritten.clone());
        self.gone_key_log.extend(gone.clone());
        let report = RelationWriteBackReport {
            applied,
            unwritten,
            gone_keys: gone,
        };
        self.last_report = Some(report.clone());
        Ok(report)
    }

    /// 行被引擎直接删掉时丢弃基线；损失计入 lost_write_backs。锚：`:294-299`。
    pub fn forget(&mut self, entity_id: i64) -> bool {
        let Some(baseline) = self.baselines.remove(&entity_id) else {
            return false;
        };
        self.drop_key_from_other_baselines(baseline.column_key);
        self.lost_write_backs += 1;
        true
    }

    /// 世界重置：丢弃全部基线，不计 lost_write_backs，累计诊断不清。锚：`:312-314`。
    pub fn forget_all(&mut self) {
        self.baselines.clear();
    }

    /// 把 columnKey 从其它在册基线摘掉（调用前本实体基线已摘）。锚：`:325-330`。
    fn drop_key_from_other_baselines(&mut self, column_key: i64) {
        for baseline in self.baselines.values_mut() {
            baseline.outgoing.remove(&column_key);
            baseline.incoming.remove(&column_key);
        }
    }

    /// 写回一条改动；写不进图记诊断并返回 0，不抛（退场流程不能因诊断卡住删行）。锚：`:333-367`。
    #[allow(clippy::too_many_arguments)]
    fn write_back(
        &mut self,
        from: i64,
        to: i64,
        from_key: i64,
        to_key: i64,
        old_value: i64,
        new_value: i64,
        default: i64,
        unwritten: &mut Vec<UnwrittenChange>,
    ) -> Result<i32, EntityError> {
        if from == EntityIdCodec::NULL || to == EntityIdCodec::NULL {
            unwritten.push(UnwrittenChange {
                from_key,
                to_key,
                old_value,
                new_value,
                reason: UnwrittenReason::NoAnchor,
            });
            return Ok(0);
        }
        if !self.kernel.exists(from) || !self.kernel.exists(to) {
            unwritten.push(UnwrittenChange {
                from_key,
                to_key,
                old_value,
                new_value,
                reason: UnwrittenReason::EntityGone,
            });
            return Ok(0);
        }
        if new_value == default {
            return Ok(if self
                .kernel
                .remove_relation(from, &self.projection_kind, to)
            {
                1
            } else {
                0
            });
        }
        if !self
            .kernel
            .has_relation(from, &self.projection_kind, to)
        {
            if !self.kernel.add_relation(from, &self.projection_kind, to) {
                return Err(EntityError::new(format!(
                    "回写建边失败（类型 {} 未注册或端点不存在）",
                    self.projection_kind
                )));
            }
        }
        if !self
            .kernel
            .set_relation_value(from, &self.projection_kind, to, new_value)
        {
            return Err(EntityError::new(format!(
                "回写边值失败（类型 {}，边刚建却不在）",
                self.projection_kind
            )));
        }
        Ok(1)
    }

    fn graph_value_or(&self, from: i64, to: i64, default: i64) -> i64 {
        if self
            .kernel
            .has_relation(from, &self.projection_kind, to)
        {
            self.kernel
                .get_relation_value(from, &self.projection_kind, to)
        } else {
            default
        }
    }

    /// roster 行表校验：行号非负互异、列键互异。锚：`:373-385`。
    fn validated_rows(&self) -> Result<Vec<RosterRow>, EntityError> {
        let rows = self.bridge.borrow().roster_rows()?;
        let mut seen_rows: HashSet<i32> = HashSet::with_capacity(rows.len() * 2);
        let mut seen_keys: HashSet<i64> = HashSet::with_capacity(rows.len() * 2);
        for row in &rows {
            if row.char_index < 0 {
                return Err(EntityError::new(format!(
                    "roster 行号为负: {}",
                    row.char_index
                )));
            }
            if !seen_rows.insert(row.char_index) {
                return Err(EntityError::new(format!(
                    "roster 行号重复: {}",
                    row.char_index
                )));
            }
            if !seen_keys.insert(row.column_key) {
                return Err(EntityError::new(format!(
                    "roster 列键重复: {}（行 {}）——列键必须是稳定唯一身份，不得用会撞号的口径",
                    row.column_key, row.char_index
                )));
            }
        }
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::contracts::{ComponentSchema, EntityArchetype, RelationshipSchema};
    use crate::entity::kernel::EntityKernel;
    use std::collections::HashMap;

    struct FakeBridge {
        default: i64,
        cells: HashMap<(i32, i64), i64>,
        rows: Vec<RosterRow>,
        identities: HashMap<i32, i64>,
        fail_read: Rc<std::cell::Cell<bool>>,
    }
    impl RelationProjectionBridge for FakeBridge {
        fn relation_default(&self) -> i64 {
            self.default
        }
        fn read_cell(&self, ci: i32, key: i64) -> Result<i64, EntityError> {
            if self.fail_read.get() {
                return Err(EntityError::new("注入的关系格读取失败"));
            }
            Ok(self.cells.get(&(ci, key)).copied().unwrap_or(self.default))
        }
        fn write_cell(&mut self, ci: i32, key: i64, v: i64) -> Result<(), EntityError> {
            self.cells.insert((ci, key), v);
            Ok(())
        }
        fn roster_rows(&self) -> Result<Vec<RosterRow>, EntityError> {
            Ok(self.rows.clone())
        }
        fn graph_identity_of(&self, ci: i32) -> i64 {
            self.identities
                .get(&ci)
                .copied()
                .unwrap_or(EntityIdCodec::NULL)
        }
    }

    fn kernel() -> EntityKernel {
        let schema = ComponentSchema::new("m", "A", vec![]).unwrap();
        let rel = RelationshipSchema::new("KIN", true, true, false, false, None).unwrap();
        let arch = EntityArchetype::new("A", vec!["A".to_string()]).unwrap();
        EntityKernel::new(vec![schema], vec![rel], vec![arch], 16).unwrap()
    }

    fn bridge(identities: HashMap<i32, i64>) -> Rc<RefCell<dyn RelationProjectionBridge>> {
        Rc::new(RefCell::new(FakeBridge {
            default: 0,
            cells: HashMap::new(),
            rows: vec![
                RosterRow { char_index: 0, column_key: 10000 },
                RosterRow { char_index: 1, column_key: 10001 },
            ],
            identities,
            fail_read: Rc::new(std::cell::Cell::new(false)),
        }))
    }

    #[test]
    fn project_writes_matrix_and_unproject_writes_back() {
        let k = kernel();
        let a = k.create(2, "A").unwrap();
        let b = k.create(2, "A").unwrap();
        k.add_relation(a, "KIN", b);
        // 桥的行→图身份必须是良构 EntityId（与内核创建出的 a/b 同源）。
        let bridge = bridge(HashMap::from([(0, a), (1, b)]));
        let mut sync = RelationProjectionSynchronizer::new(&k, bridge.clone(), "KIN").unwrap();
        sync.on_projected(a, 0).unwrap();
        k.set_relation_value(a, "KIN", b, 50);
        bridge
            .borrow_mut()
            .write_cell(0, 10001, 77)
            .unwrap();
        let report = sync.on_unprojecting(a, 0).unwrap();
        assert_eq!(report.applied, 1);
        assert!(report.is_clean());
        assert!(k.has_relation(a, "KIN", b));
        assert_eq!(k.get_relation_value(a, "KIN", b), 77);
        assert_eq!(bridge.borrow().read_cell(0, 10001).unwrap(), 0);
        assert_eq!(bridge.borrow().read_cell(1, 10000).unwrap(), 0);
    }

    #[test]
    fn rejects_undirected_kind() {
        let schema = ComponentSchema::new("m", "A", vec![]).unwrap();
        let rel = RelationshipSchema::new("KIN", false, true, false, false, None).unwrap();
        let arch = EntityArchetype::new("A", vec!["A".to_string()]).unwrap();
        let k = EntityKernel::new(vec![schema], vec![rel], vec![arch], 16).unwrap();
        let bridge = Rc::new(RefCell::new(FakeBridge {
            default: 0,
            cells: HashMap::new(),
            rows: vec![],
            identities: HashMap::new(),
            fail_read: Rc::new(std::cell::Cell::new(false)),
        }));
        assert!(RelationProjectionSynchronizer::new(&k, bridge, "KIN").is_err());
    }

    #[test]
    fn failed_unproject_keeps_baseline_for_retry_and_bootstrap_values() {
        let k = kernel();
        let a = k.create(2, "A").unwrap();
        let b = k.create(2, "A").unwrap();
        let toggle = Rc::new(std::cell::Cell::new(false));
        let failing: Rc<RefCell<dyn RelationProjectionBridge>> = Rc::new(RefCell::new(FakeBridge {
            default: 0,
            cells: HashMap::new(),
            rows: vec![
                RosterRow { char_index: 0, column_key: 10000 },
                RosterRow { char_index: 1, column_key: 10001 },
            ],
            identities: HashMap::from([(0, a), (1, b)]),
            fail_read: toggle.clone(),
        }));
        let mut sync = RelationProjectionSynchronizer::new(&k, failing.clone(), "KIN").unwrap();
        sync.on_projected(a, 0).unwrap();
        failing.borrow_mut().write_cell(0, 10001, 77).unwrap();
        toggle.set(true);
        let error = sync.on_unprojecting(a, 0).expect_err("injected read failure must surface");
        assert!(error.to_string().contains("注入的关系格读取失败"), "{error}");
        assert_eq!(sync.active_projections(), 1, "失败前摘基线会永久丢改动，必须在提交点才移除");
        // 原基线仍可重试；修复底层故障后同一改动成功写回图。
        toggle.set(false);
        let report = sync.on_unprojecting(a, 0).unwrap();
        assert_eq!(report.applied, 1);
        assert_eq!(k.get_relation_value(a, "KIN", b), 77);
        assert_eq!(sync.active_projections(), 0);
    }
}
