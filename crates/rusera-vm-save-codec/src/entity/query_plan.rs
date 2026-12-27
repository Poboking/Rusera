//! QueryPlan 执行器（Kotlin `QueryPlan.kt` 1:1 port；M7-1，P1 工程契约非 ABI）。
//!
//! 引擎侧唯一执行入口：把查询计划翻成对 [`IEntityKernel`] 的读数，产出按 EntityId
//! 原始 Long 数值升序的结果。无状态、无缓存。
//!
//! 三条硬语义（`QueryPlan.kt:25-38`）：
//! 1. 候选集先快照：先收齐 `kernel.query` 结果，谓词求值期间不再调 `query`；
//! 2. 结果统一排序：内核 query 是稠密槽序，跨 pkg 段时不等于 id 数值序，必须自排；
//! 3. EntityRef 的 aliveOnly：悬空引用（非 0 且 exists 判否）按 NULL(0) 参与比较。
//!
//! Rust 侧暂无 `com.rusera.port.modapi` 的查询表达式类型，故在本模块内定义同构纯数据模型，
//! 供 runtime/session 接线时从 modapi 适配层转换。锚：`QueryPlan.kt:40-178`。

use std::collections::HashSet;

use crate::entity::contracts::IEntityKernel;
use crate::entity::error::EntityError;
use crate::entity::id_codec::EntityIdCodec;
use crate::entity_ref::cmp_utf16;

/// 实体生命周期查询态（对应 modapi `EntityState`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntityState {
    Active,
    Inactive,
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntCompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrCompareOp {
    Eq,
    Ne,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntityRefCompareOp {
    Eq,
    Ne,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntFieldCmp {
    pub field: String,
    pub op: IntCompareOp,
    pub value: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrFieldCmp {
    pub field: String,
    pub op: StrCompareOp,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityRefFieldCmp {
    pub field: String,
    pub op: EntityRefCompareOp,
    /// 对端 EntityId 原始位域。
    pub other: i64,
    /// true = 悬空引用按 NULL 参与比较；false = 按存储原值审计。
    pub alive_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HasRelation {
    pub kind: String,
    pub outgoing: bool,
    /// None = 任一邻居（queryRelations 非空即真）；Some = 恰有这条边。
    pub other: Option<i64>,
}

/// 查询表达式（对应 modapi `QueryExpr` 密封层级）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryExpr {
    And(Vec<QueryExpr>),
    Or(Vec<QueryExpr>),
    IntField(IntFieldCmp),
    StrField(StrFieldCmp),
    EntityRefField(EntityRefFieldCmp),
    HasRelation(HasRelation),
}

/// 查询计划（对应 modapi `QueryPlan`）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QueryPlan {
    pub archetypes: Vec<String>,
    pub states: Vec<EntityState>,
    pub where_: Option<QueryExpr>,
}

impl QueryPlan {
    pub fn new(archetypes: Vec<String>, states: Vec<EntityState>, where_: Option<QueryExpr>) -> Self {
        Self {
            archetypes,
            states,
            where_,
        }
    }
}

/// QueryPlan 执行器（Kotlin `object QueryPlanExecutor`）。
pub struct QueryPlanExecutor;

impl QueryPlanExecutor {
    /// 执行计划：候选 = 各 archetype × state 并集去重，按 where 过滤，最后 id 数值升序。
    /// 锚：`QueryPlan.kt:49-57`。
    pub fn execute(kernel: &dyn IEntityKernel, plan: &QueryPlan) -> Result<Vec<i64>, EntityError> {
        let candidates = Self::collect_candidates(kernel, plan)?;
        let Some(where_expr) = &plan.where_ else {
            return Ok(sorted_ascending(candidates));
        };
        let mut kept = Vec::with_capacity(candidates.len());
        for id in candidates {
            if Self::evaluate(kernel, id, where_expr) {
                kept.push(id);
            }
        }
        Ok(sorted_ascending(kept))
    }

    /// 候选集快照：archetype 名字升序 × state 枚举序，union 去重；此后不再调 query。
    /// 锚：`:63-75`。
    fn collect_candidates(
        kernel: &dyn IEntityKernel,
        plan: &QueryPlan,
    ) -> Result<Vec<i64>, EntityError> {
        let state_codes = Self::state_codes_of(plan);
        let mut seen: HashSet<i64> = HashSet::new();
        let mut out = Vec::new();
        let mut archetypes = plan.archetypes.clone();
        archetypes.sort_unstable();
        for archetype in &archetypes {
            for state_code in &state_codes {
                for id in kernel.query(archetype, *state_code)? {
                    if seen.insert(id) {
                        out.push(id);
                    }
                }
            }
        }
        Ok(out)
    }

    /// states 空 = 不限（单次 query(arch,0)）；否则按 EntityState 枚举序。锚：`:81-84`。
    fn state_codes_of(plan: &QueryPlan) -> Vec<i32> {
        if plan.states.is_empty() {
            return vec![0];
        }
        [EntityState::Active, EntityState::Inactive, EntityState::Retired]
            .into_iter()
            .filter(|s| plan.states.contains(s))
            .map(lifecycle_code)
            .collect()
    }

    fn evaluate(kernel: &dyn IEntityKernel, id: i64, expr: &QueryExpr) -> bool {
        match expr {
            QueryExpr::And(terms) => terms.iter().all(|t| Self::evaluate(kernel, id, t)),
            QueryExpr::Or(terms) => terms.iter().any(|t| Self::evaluate(kernel, id, t)),
            QueryExpr::IntField(cmp) => {
                int_matches(kernel.get_int(id, &cmp.field), cmp.op, cmp.value)
            }
            QueryExpr::StrField(cmp) => {
                str_matches(&kernel.get_str(id, &cmp.field), cmp.op, &cmp.value)
            }
            QueryExpr::EntityRefField(cmp) => entity_ref_matches(kernel, id, cmp),
            QueryExpr::HasRelation(cmp) => relation_matches(kernel, id, cmp),
        }
    }
}

fn lifecycle_code(state: EntityState) -> i32 {
    match state {
        EntityState::Active => crate::entity::contracts::EntityLifecycle::ACTIVE,
        EntityState::Inactive => crate::entity::contracts::EntityLifecycle::INACTIVE,
        EntityState::Retired => crate::entity::contracts::EntityLifecycle::RETIRED,
    }
}

fn sorted_ascending(mut ids: Vec<i64>) -> Vec<i64> {
    ids.sort_unstable();
    ids
}

fn int_matches(actual: i64, op: IntCompareOp, expected: i64) -> bool {
    match op {
        IntCompareOp::Eq => actual == expected,
        IntCompareOp::Ne => actual != expected,
        IntCompareOp::Lt => actual < expected,
        IntCompareOp::Le => actual <= expected,
        IntCompareOp::Gt => actual > expected,
        IntCompareOp::Ge => actual >= expected,
    }
}

/// 按 UTF-16 code unit 序比较（与 Kotlin String.compareTo 同口径）。锚：`:125-131`。
fn str_matches(actual: &str, op: StrCompareOp, expected: &str) -> bool {
    let cmp = cmp_utf16(actual, expected);
    match op {
        StrCompareOp::Eq => cmp == std::cmp::Ordering::Equal,
        StrCompareOp::Ne => cmp != std::cmp::Ordering::Equal,
    }
}

fn entity_ref_matches(kernel: &dyn IEntityKernel, id: i64, expr: &EntityRefFieldCmp) -> bool {
    let mut raw = kernel.get_int(id, &expr.field);
    if expr.alive_only && raw != EntityIdCodec::NULL && !kernel.exists(raw) {
        raw = EntityIdCodec::NULL;
    }
    match expr.op {
        EntityRefCompareOp::Eq => raw == expr.other,
        EntityRefCompareOp::Ne => raw != expr.other,
    }
}

fn relation_matches(kernel: &dyn IEntityKernel, id: i64, expr: &HasRelation) -> bool {
    let Some(other) = expr.other else {
        return !kernel.query_relations(id, &expr.kind, expr.outgoing).is_empty();
    };
    if expr.outgoing {
        kernel.has_relation(id, &expr.kind, other)
    } else {
        kernel.has_relation(other, &expr.kind, id)
    }
}

/// [`IEntityKernel`] 的 QueryApi 适配器（Kotlin `KernelQueryApi`，`:174-178`）。
/// Rust 侧直接返回 i64 EntityId 位域（无 modapi 包装类型）。
pub struct KernelQueryApi<'a> {
    kernel: &'a dyn IEntityKernel,
}

impl<'a> KernelQueryApi<'a> {
    pub fn new(kernel: &'a dyn IEntityKernel) -> Self {
        Self { kernel }
    }

    pub fn query(&self, plan: &QueryPlan) -> Result<Vec<i64>, EntityError> {
        QueryPlanExecutor::execute(self.kernel, plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::contracts::{ComponentFieldSpec, ComponentSchema, EntityArchetype, RelationshipSchema};
    use crate::entity::kernel::EntityKernel;

    fn kernel() -> EntityKernel {
        let schema = ComponentSchema::new(
            "m",
            "Hero",
            vec![
                ComponentFieldSpec::new("LV", crate::entity::contracts::ComponentFieldType::Int, false).unwrap(),
                ComponentFieldSpec::new("PARTNER", crate::entity::contracts::ComponentFieldType::Int, true).unwrap(),
            ],
        )
        .unwrap();
        let rel = RelationshipSchema::new("KIN", true, true, false, false, None).unwrap();
        let arch = EntityArchetype::new("Hero", vec!["Hero".to_string()]).unwrap();
        EntityKernel::new(vec![schema], vec![rel], vec![arch], 16).unwrap()
    }

    #[test]
    fn candidates_sorted_and_filtered() {
        let k = kernel();
        let a = k.create(2, "Hero").unwrap();
        let b = k.create(2, "Hero").unwrap();
        k.set_int(a, "LV", 5);
        k.set_int(b, "LV", 10);
        let plan = QueryPlan::new(
            vec!["Hero".to_string()],
            vec![],
            Some(QueryExpr::IntField(IntFieldCmp {
                field: "LV".to_string(),
                op: IntCompareOp::Ge,
                value: 6,
            })),
        );
        let out = QueryPlanExecutor::execute(&k, &plan).unwrap();
        assert_eq!(out, vec![b]);
        // 无 where：全部按数值升序
        let all = QueryPlanExecutor::execute(&k, &QueryPlan::new(vec!["Hero".into()], vec![], None)).unwrap();
        let mut expected = vec![a, b];
        expected.sort();
        assert_eq!(all, expected);
    }

    #[test]
    fn alive_only_dangling_ref_treated_null() {
        let k = kernel();
        let a = k.create(2, "Hero").unwrap();
        let dead = k.create(2, "Hero").unwrap();
        k.set_int(a, "PARTNER", dead);
        k.destroy(dead);
        let plan = QueryPlan::new(
            vec!["Hero".to_string()],
            vec![],
            Some(QueryExpr::EntityRefField(EntityRefFieldCmp {
                field: "PARTNER".to_string(),
                op: EntityRefCompareOp::Eq,
                other: 0,
                alive_only: true,
            })),
        );
        let out = QueryPlanExecutor::execute(&k, &plan).unwrap();
        assert_eq!(out, vec![a]);
    }

    #[test]
    fn has_relation_any_and_exact() {
        let k = kernel();
        let a = k.create(2, "Hero").unwrap();
        let b = k.create(2, "Hero").unwrap();
        k.add_relation(a, "KIN", b);
        let plan = QueryPlan::new(
            vec!["Hero".to_string()],
            vec![],
            Some(QueryExpr::HasRelation(HasRelation {
                kind: "KIN".to_string(),
                outgoing: true,
                other: None,
            })),
        );
        let out = QueryPlanExecutor::execute(&k, &plan).unwrap();
        assert_eq!(out, vec![a]);
        let exact = QueryPlan::new(
            vec!["Hero".to_string()],
            vec![],
            Some(QueryExpr::HasRelation(HasRelation {
                kind: "KIN".to_string(),
                outgoing: true,
                other: Some(b),
            })),
        );
        assert_eq!(QueryPlanExecutor::execute(&k, &exact).unwrap(), vec![a]);
    }
}
