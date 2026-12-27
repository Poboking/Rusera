//! W28-L4：Kotlin `core/patch/DeclarationRegistry.kt`（1324 行）完整 Rust 移植。
//!
//! 声明事务：收集 → NamePolicy 规范化 → 命名空间检查 → 双边冲突检测 → 分阶段裁决
//! （CSV 动态 ID 两阶段）→ 原子提交 → 冻结快照 [`DeclarationSnapshot`]。
//!
//! 语义锚：`core-vm/src/jvmMain/kotlin/com/rusera/port/core/patch/DeclarationRegistry.kt:472`
//! （`class DeclarationRegistry`）、`:516`（freeze）、`:261`（DeclarationSnapshot）。
//!
//! 本模块仅依赖 crate 模型与标准库、`#![forbid(unsafe_code)]`；CSV 关键字区分大小写（NamePolicy 例外段），
//! 其余标识符大写归一。chara 路由出厂尺寸派生见 [`crate::chara_layout`]。

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::chara_layout::{rejected_chara_route_reason, system_chara_family};
use crate::model::{
    BuiltinPhases, CharaRouteDeclaration, ComponentFieldSpec, ComponentFieldType, ComponentSchema,
    CsvPatchOp, CsvKeywordPatch, DeclaredEntityRef, DeclaredJobTemplate, EntityRefScope,
    HookDeclaration, InteractionHookDeclaration, JobDeclaration, ModuleDescriptor, NamePolicy, NativeCharaField, PhaseDeclaration, RelationshipSchema, EntityArchetype,
};

// ===========================================================================
// 域 / 定位 / 冲突（DeclarationRegistry.kt:26-161）
// ===========================================================================

/// 声明事务的域（DeclarationRegistry.kt:26）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclarationDomain {
    GlobalDim,
    CsvPatch,
    ComponentSchema,
    EntityArchetype,
    RelationshipSchema,
    Hook,
    Interaction,
    PhaseJob,
    CharaRoute,
    EntityRef,
}

impl DeclarationDomain {
    pub fn label(self) -> &'static str {
        match self {
            DeclarationDomain::GlobalDim => "global-dims",
            DeclarationDomain::CsvPatch => "csv-patches",
            DeclarationDomain::ComponentSchema => "component-schemas",
            DeclarationDomain::EntityArchetype => "entity-archetypes",
            DeclarationDomain::RelationshipSchema => "relationship-schemas",
            DeclarationDomain::Hook => "hooks",
            DeclarationDomain::Interaction => "interaction-hooks",
            DeclarationDomain::PhaseJob => "phase-jobs",
            DeclarationDomain::CharaRoute => "chara-field-routes",
            DeclarationDomain::EntityRef => "entity-refs",
        }
    }
}

/// 冲突一侧的定位（DeclarationRegistry.kt:82）。
/// 单域收集结果：条目、按发生顺序的冲突，以及域内是否保持干净。
struct DomainResult<T> {
    entries: T,
    conflicts: Vec<DeclarationConflict>,
    clean: bool,
}
impl<T> DomainResult<T> {
    fn new(entries: T) -> Self { Self { entries, conflicts: Vec::new(), clean: true } }
    fn conflict(&mut self, domain: DeclarationDomain, key: String, first: DeclarationSite, second: DeclarationSite, reason: String) {
        self.clean = false;
        self.conflicts.push(DeclarationConflict { domain, key, first, second, reason });
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclarationSite {
    pub package_id: String,
    pub source: String,
    pub declaration: String,
    pub position: Option<String>,
}

impl DeclarationSite {
    pub fn new(
        package_id: impl Into<String>,
        source: impl Into<String>,
        declaration: impl Into<String>,
        position: Option<String>,
    ) -> Self {
        Self {
            package_id: package_id.into(),
            source: source.into(),
            declaration: declaration.into(),
            position,
        }
    }
}

impl std::fmt::Display for DeclarationSite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.position {
            None => write!(f, "{}（{} @ {}）", self.declaration, self.package_id, self.source),
            Some(pos) => write!(
                f,
                "{}（{} @ {}，位置 {}）",
                self.declaration, self.package_id, self.source, pos
            ),
        }
    }
}

/// 一项声明冲突（恒带双边定位，DeclarationRegistry.kt:116）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclarationConflict {
    pub domain: DeclarationDomain,
    pub key: String,
    pub first: DeclarationSite,
    pub second: DeclarationSite,
    pub reason: String,
}

/// 声明事务冲突（整包拒绝，一次报全部，DeclarationRegistry.kt:130）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclarationConflictException {
    pub conflicts: Vec<DeclarationConflict>,
    /// 本次冲突全部涉及方包名（去重保序，只读）。
    pub package_ids: Vec<String>,
}

impl DeclarationConflictException {
    pub fn new(conflicts: Vec<DeclarationConflict>) -> Self {
        assert!(!conflicts.is_empty(), "DeclarationConflictException 至少要有一项冲突");
        let mut package_ids = Vec::new();
        let mut seen = HashSet::new();
        for c in &conflicts {
            for pid in [&c.first.package_id, &c.second.package_id] {
                if seen.insert(pid.as_str()) {
                    package_ids.push(pid.clone());
                }
            }
        }
        Self { conflicts, package_ids }
    }

    fn build_message(&self) -> String {
        let mut out = String::from("声明事务冲突（整包拒绝，无部分注册）：");
        for c in &self.conflicts {
            out.push_str(&format!(
                "\n  - [{}] {}：{} vs {} —— {}",
                c.domain.label(),
                c.key,
                c.first,
                c.second,
                c.reason
            ));
        }
        out
    }
}

impl std::fmt::Display for DeclarationConflictException {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.build_message())
    }
}
impl std::error::Error for DeclarationConflictException {}

/// 注册表状态错误（已冻结再追加 / 重复 packageId）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclarationRegistryError(pub String);
impl std::fmt::Display for DeclarationRegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for DeclarationRegistryError {}

// ===========================================================================
// 冻结快照声明类型（DeclarationRegistry.kt:163-253）
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredGlobalDim {
    pub package_id: String,
    pub spec: crate::model::DimSpec,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredComponentSchema {
    pub package_id: String,
    pub schema: ComponentSchema,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredArchetype {
    pub package_id: String,
    pub archetype: EntityArchetype,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredRelationship {
    pub package_id: String,
    pub schema: RelationshipSchema,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredHook {
    pub package_id: String,
    pub declaration: HookDeclaration,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredInteractionHook {
    pub package_id: String,
    pub declaration: InteractionHookDeclaration,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredPhase {
    pub package_id: String,
    pub declaration: PhaseDeclaration,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredJob {
    pub package_id: String,
    pub declaration: JobDeclaration,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredCharaFieldRoute {
    pub package_id: String,
    pub field: NativeCharaField,
}

/// 快照路由域（DeclarationRegistry.kt:197）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharaFieldRouteDomain {
    pub mirror_schema: Option<DeclaredComponentSchema>,
    pub routes: Vec<DeclaredCharaFieldRoute>,
}

impl CharaFieldRouteDomain {
    pub fn empty() -> Self {
        Self { mirror_schema: None, routes: Vec::new() }
    }
    pub fn is_empty(&self) -> bool {
        self.mirror_schema.is_none() && self.routes.is_empty()
    }
}
impl Default for CharaFieldRouteDomain {
    fn default() -> Self {
        Self::empty()
    }
}

/// 一条已裁决的 CSV 关键字绑定（DeclarationRegistry.kt:231）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvKeywordBinding {
    pub keyword: String,
    pub index: i32,
    pub package_id: String,
    pub alias: bool,
}

/// 值补丁目标格（DeclarationRegistry.kt:239）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CsvCellKey {
    pub table: String,
    pub row: String,
    pub column: String,
}

/// 值补丁链上的一位写者（DeclarationRegistry.kt:242）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvValueWriter {
    pub package_id: String,
    pub op: CsvPatchOp,
    pub value: Option<String>,
}

/// 同格值补丁终局（DeclarationRegistry.kt:248）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvCellPlan {
    pub key: CsvCellKey,
    pub effective_op: CsvPatchOp,
    pub effective_value: Option<String>,
    pub writers: Vec<CsvValueWriter>,
}

// ===========================================================================
// DeclarationSnapshot（DeclarationRegistry.kt:261-404）
// ===========================================================================

/// 声明事务提交后的冻结快照（VM 启动前唯一可读声明面）。
#[derive(Debug, Clone, Default)]
pub struct DeclarationSnapshot {
    pub package_ids: Vec<String>,
    pub global_dims: HashMap<String, DeclaredGlobalDim>,
    pub private_dims: HashMap<String, HashMap<String, Vec<crate::model::DimSpec>>>,
    pub declared_csv_keywords: HashMap<String, HashMap<String, CsvKeywordBinding>>,
    pub effective_csv_keywords: HashMap<String, HashMap<String, i32>>,
    pub csv_value_cells: HashMap<CsvCellKey, CsvCellPlan>,
    pub component_schemas: HashMap<String, DeclaredComponentSchema>,
    pub entity_archetypes: HashMap<String, DeclaredArchetype>,
    pub relationship_schemas: HashMap<String, DeclaredRelationship>,
    pub hook_declarations: Vec<DeclaredHook>,
    pub interaction_hook_declarations: Vec<DeclaredInteractionHook>,
    pub phase_declarations: Vec<DeclaredPhase>,
    pub job_declarations: Vec<DeclaredJob>,
    pub job_template_declarations: Vec<DeclaredJobTemplate>,
    pub chara_field_routes: CharaFieldRouteDomain,
    pub entity_ref_declarations: HashMap<String, HashMap<String, EntityRefScope>>,
}

impl DeclarationSnapshot {
    /// packageId → canonical entityRef key 集合（DeclarationRegistry.kt:280）。
    pub fn entity_ref_keys(&self) -> HashMap<String, HashSet<String>> {
        self.entity_ref_declarations
            .iter()
            .map(|(pkg, scopes)| (pkg.clone(), scopes.keys().cloned().collect()))
            .collect()
    }

    /// 稳定排序后的持久槽声明清单（sidecar v3 编码用，DeclarationRegistry.kt:289）。
    pub fn declared_entity_refs(&self) -> Vec<DeclaredEntityRef> {
        let mut out = Vec::new();
        let mut pkgs: Vec<&String> = self.entity_ref_declarations.keys().collect();
        pkgs.sort();
        for pkg in pkgs {
            let mut keys: Vec<&String> = self.entity_ref_declarations[pkg].keys().collect();
            keys.sort();
            for key in keys {
                out.push(DeclaredEntityRef {
                    package_id: pkg.clone(),
                    key: key.clone(),
                    scope: self.entity_ref_declarations[pkg][key],
                });
            }
        }
        out
    }

    pub fn global_dim(&self, name: &str) -> Option<&crate::model::DimSpec> {
        self.global_dims.get(&NamePolicy::canonical(name)).map(|d| &d.spec)
    }

    pub fn private_dims_of(&self, package_id: &str, function_key: &str) -> Vec<crate::model::DimSpec> {
        self.private_dims
            .get(package_id)
            .and_then(|m| m.get(&NamePolicy::canonical(function_key)))
            .cloned()
            .unwrap_or_default()
    }

    pub fn csv_keywords_for(&self, table: &str) -> HashMap<String, i32> {
        self.effective_csv_keywords.get(&NamePolicy::canonical(table)).cloned().unwrap_or_default()
    }

    pub fn csv_keyword_index(&self, table: &str, keyword: &str) -> Option<i32> {
        self.effective_csv_keywords.get(&NamePolicy::canonical(table))?.get(keyword).copied()
    }

    pub fn component_schema(&self, name: &str) -> Option<&ComponentSchema> {
        self.component_schemas.get(&NamePolicy::canonical(name)).map(|d| &d.schema)
    }
    pub fn archetype(&self, name: &str) -> Option<&EntityArchetype> {
        self.entity_archetypes.get(&NamePolicy::canonical(name)).map(|d| &d.archetype)
    }
    pub fn relationship(&self, name: &str) -> Option<&RelationshipSchema> {
        self.relationship_schemas.get(&NamePolicy::canonical(name)).map(|d| &d.schema)
    }

    pub fn csv_cell_plan(&self, table: &str, row: &str, column: &str) -> Option<&CsvCellPlan> {
        let key = CsvCellKey { table: NamePolicy::canonical(table), row: row.to_string(), column: column.to_string() };
        self.csv_value_cells.get(&key)
    }

    pub fn hooks_for(&self, target_key: &str) -> Vec<&DeclaredHook> {
        let key = NamePolicy::canonical(target_key);
        self.hook_declarations
            .iter()
            .filter(|h| h.declaration.normalized_target_key() == key)
            .collect()
    }

    pub fn interaction_hooks_for(&self, phase: crate::model::InteractionPhase) -> Vec<&DeclaredInteractionHook> {
        self.interaction_hook_declarations.iter().filter(|h| h.declaration.phase == phase).collect()
    }

    pub fn has_phase(&self, name: &str) -> bool {
        let key = NamePolicy::canonical(name);
        BuiltinPhases::all().contains(&key)
            || self.phase_declarations.iter().any(|p| p.declaration.normalized_name() == key)
    }

    pub fn jobs_of(&self, package_id: &str) -> Vec<&DeclaredJob> {
        self.job_declarations.iter().filter(|j| j.package_id == package_id).collect()
    }

    pub fn job_templates_for(&self, package_id: &str) -> Vec<&DeclaredJobTemplate> {
        self.job_template_declarations.iter().filter(|j| j.package_id == package_id).collect()
    }
}

// ===========================================================================
// DeclarationRegistry（DeclarationRegistry.kt:472-1276）
// ===========================================================================

struct Staged {
    descriptor: ModuleDescriptor,
    source: String,
}

/// 声明事务注册表。
pub struct DeclarationRegistry {
    builtin_names: HashSet<String>,
    capacities: HashMap<String, i32>,
    base_keywords: HashMap<String, HashMap<String, i32>>,
    staged: Vec<Staged>,
    frozen: Option<DeclarationSnapshot>,
    on_commit: Option<Box<dyn Fn(&DeclarationSnapshot)>>,
}

impl DeclarationRegistry {
    /// 构造（DeclarationRegistry.kt:472）。负容量 fail-fast（Kotlin `require`）。
    pub fn new(
        builtin_variable_names: impl IntoIterator<Item = String>,
        csv_table_capacities: HashMap<String, i32>,
        base_csv_keywords: HashMap<String, HashMap<String, i32>>,
        on_commit: Option<Box<dyn Fn(&DeclarationSnapshot)>>,
    ) -> Self {
        let builtin_names = builtin_variable_names.into_iter().map(|s| NamePolicy::canonical(&s)).collect();
        let capacities = csv_table_capacities
            .into_iter()
            .map(|(k, v)| {
                assert!(v >= 0, "CSV 表容量不能为负：{k} = {v}");
                (NamePolicy::canonical(&k), v)
            })
            .collect();
        Self {
            builtin_names,
            capacities,
            base_keywords: base_csv_keywords,
            staged: Vec::new(),
            frozen: None,
            on_commit,
        }
    }

    /// 追加一个 Package 的声明（调用序 = 链接序；DeclarationRegistry.kt:501）。
    pub fn add_package(
        &mut self,
        descriptor: ModuleDescriptor,
        source: impl Into<String>,
    ) -> Result<&mut Self, DeclarationRegistryError> {
        if self.frozen.is_some() {
            return Err(DeclarationRegistryError(format!(
                "声明事务已冻结：不得再追加 Package 声明（{}）",
                descriptor.package_id
            )));
        }
        if self.staged.iter().any(|s| s.descriptor.package_id == descriptor.package_id) {
            return Err(DeclarationRegistryError(format!(
                "Package 声明重复：{}（第二个来源 {}）",
                descriptor.package_id,
                source.into()
            )));
        }
        let source = source.into();
        let source = if source.trim().is_empty() { descriptor.package_id.clone() } else { source };
        self.staged.push(Staged { descriptor, source });
        Ok(self)
    }

    /// 原子提交并冻结；已冻结时幂等返回同一快照（DeclarationRegistry.kt:516）。
    pub fn freeze(&mut self) -> Result<&DeclarationSnapshot, DeclarationConflictException> {
        if self.frozen.is_some() {
            return Ok(self.frozen.as_ref().unwrap());
        }
        let snapshot = self.build_snapshot()?;
        self.frozen = Some(snapshot);
        if let Some(cb) = &self.on_commit {
            cb(self.frozen.as_ref().unwrap());
        }
        Ok(self.frozen.as_ref().unwrap())
    }

    /// 域 1 global-dims：收集空格名/跨包同名/遮蔽内置变量三类冲突，仅干净项进入索引。
    /// 返回 `(entries, sites)`；冲突原位追加到 `conflicts`，不改其它域状态。
    fn collect_global_dims_into(
        &self,
        sources: &HashMap<String, String>,
        positions: &HashMap<String, HashMap<String, String>>,
        conflicts: &mut Vec<DeclarationConflict>,
    ) -> (HashMap<String, DeclaredGlobalDim>, HashMap<String, DeclarationSite>) {
        let mut global_dims: HashMap<String, DeclaredGlobalDim> = HashMap::new();
        let mut global_site: HashMap<String, DeclarationSite> = HashMap::new();
        for st in &self.staged {
            let pkg = &st.descriptor.package_id;
            for spec in &st.descriptor.global_dims {
                let key = NamePolicy::canonical(&spec.name);
                let here = make_site(sources, positions, pkg, &format!("global-dim {}", spec.name));
                if key.is_empty() {
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::GlobalDim,
                        key,
                        first: here.clone(),
                        second: here,
                        reason: "全局变量名为空".into(),
                    });
                    continue;
                }
                if global_dims.contains_key(&key) {
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::GlobalDim,
                        key: key.clone(),
                        first: global_site[&key].clone(),
                        second: here,
                        reason: "同名全局变量已声明（Global×Global 重复；全局命名空间不允许多包同名）".into(),
                    });
                } else if self.builtin_names.contains(&key) {
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::GlobalDim,
                        key: key.clone(),
                        first: DeclarationSite::new("__engine__", "built-in", format!("内置变量 {key}"), None),
                        second: here,
                        reason: "与内置变量命名空间冲突（Global 不得遮蔽 Built-in）".into(),
                    });
                } else {
                    global_dims.insert(key.clone(), DeclaredGlobalDim { package_id: pkg.clone(), spec: spec.clone() });
                    global_site.insert(key, here);
                }
            }
        }
        (global_dims, global_site)
    }

    /// 域 3 component-schemas：名称/归属校验后登记干净 schema，并维护跨 schema 唯一字段拥有者。
    fn collect_component_schemas_into(
        &self,
        sources: &HashMap<String, String>,
        positions: &HashMap<String, HashMap<String, String>>,
        conflicts: &mut Vec<DeclarationConflict>,
    ) -> (HashMap<String, DeclaredComponentSchema>, HashMap<String, DeclarationSite>, HashMap<String, DeclarationSite>) {
        // ---- 域 3：component-schemas ----
            let mut schemas: HashMap<String, DeclaredComponentSchema> = HashMap::new();
            let mut schema_site: HashMap<String, DeclarationSite> = HashMap::new();
            let mut field_owner: HashMap<String, DeclarationSite> = HashMap::new();
            for st in &self.staged {
            let pkg = &st.descriptor.package_id;
            for schema in &st.descriptor.component_schemas {
                let key = NamePolicy::canonical(&schema.name);
                let here = make_site(sources, positions, pkg,  &format!("component-schema {}", schema.name));
                if key.is_empty() {
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::ComponentSchema,
                        key,
                        first: here.clone(),
                        second: here,
                        reason: "组件 schema 名为空".into(),
                    });
                    continue;
                }
                if schema.package_id != *pkg {
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::ComponentSchema,
                        key: key.clone(),
                        first: here,
                        second: DeclarationSite::new(&schema.package_id, "?", "schema 自带 packageId", None),
                        reason: "schema.packageId 与声明它的 Package 不符".into(),
                    });
                    continue;
                }
                if let Some(prev_site) = schema_site.get(&key) {
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::ComponentSchema,
                        key: key.clone(),
                        first: prev_site.clone(),
                        second: here,
                        reason: "同名组件 schema 已声明（getInt/create 按名字寻址，跨包同名会歧义）".into(),
                    });
                    continue;
                }
                for f in &schema.fields {
                    let field_key = NamePolicy::canonical(&f.name);
                    if let Some(owner) = field_owner.get(&field_key) {
                        conflicts.push(DeclarationConflict {
                            domain: DeclarationDomain::ComponentSchema,
                            key: field_key,
                            first: owner.clone(),
                            second: make_site(sources, positions, pkg,  &format!("component-schema {} 的字段 {}", schema.name, f.name)),
                            reason: "字段名已被占（引擎按字段名寻址，跨 schema 必须唯一）".into(),
                        });
                    } else {
                        field_owner.insert(field_key, make_site(sources, positions, pkg,  &format!("component-schema {} 的字段 {}", schema.name, f.name)));
                    }
                }
                schemas.insert(key.clone(), DeclaredComponentSchema { package_id: pkg.clone(), schema: schema.clone() });
                schema_site.insert(key, here);
            }
        }


        (schemas, schema_site, field_owner)
    }
    /// 域 5 relationship-schemas：两阶段（登记/重名冲突→按排序键复验 auto-inverse 目标存在）。
    fn collect_relationship_schemas_into(
        &self,
        sources: &HashMap<String, String>,
        positions: &HashMap<String, HashMap<String, String>>,
        conflicts: &mut Vec<DeclarationConflict>,
    ) -> (HashMap<String, DeclaredRelationship>, HashMap<String, DeclarationSite>) {
        // ---- 域 5：relationship-schemas ----
        let mut relationships: HashMap<String, DeclaredRelationship> = HashMap::new();
        let mut relationship_site: HashMap<String, DeclarationSite> = HashMap::new();
        for st in &self.staged {
            let pkg = &st.descriptor.package_id;
            for rel in &st.descriptor.relationship_schemas {
                let key = NamePolicy::canonical(&rel.name);
                let here = make_site(sources, positions, pkg,  &format!("relationship-schema {}", rel.name));
                if key.is_empty() {
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::RelationshipSchema,
                        key,
                        first: here.clone(),
                        second: here,
                        reason: "关系类型名为空".into(),
                    });
                    continue;
                }
                if let Some(prev_site) = relationship_site.get(&key) {
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::RelationshipSchema,
                        key: key.clone(),
                        first: prev_site.clone(),
                        second: here,
                        reason: "同名关系类型已声明（addRelation 按名字寻址，跨包同名会歧义）".into(),
                    });
                    continue;
                }
                relationships.insert(key.clone(), DeclaredRelationship { package_id: pkg.clone(), schema: rel.clone() });
                relationship_site.insert(key, here);
            }
        }
        let mut relationship_keys: Vec<&String> = relationships.keys().collect();
        relationship_keys.sort();
        for key in relationship_keys {
            let declared = &relationships[key];
            let rel = &declared.schema;
            if !rel.auto_inverse {
                continue;
            }
            let inverse = NamePolicy::canonical(rel.inverse_name.as_deref().unwrap_or(""));
            if !relationships.contains_key(&inverse) {
                let inv_raw = rel.inverse_name.clone().unwrap_or_default();
                conflicts.push(DeclarationConflict {
                    domain: DeclarationDomain::RelationshipSchema,
                    key: key.clone(),
                    first: relationship_site[key].clone(),
                    second: DeclarationSite::new(
                        declared.package_id.clone(),
                        sources[&declared.package_id].clone(),
                        format!("inverseName {inv_raw}"),
                        positions[&declared.package_id].get(&format!("inverseName {inv_raw}")).cloned(),
                    ),
                    reason: "自动反向边指向未声明的关系类型（反向边类型必须也在五域里声明）".into(),
                });
            }
        }


        (relationships, relationship_site)
    }
    /// 域 4 entity-archetypes：校验空名/重名/引用的组件 schema 存在；冲突不回滚该原型登记。
    fn collect_entity_archetypes_into(
        &self,
        schemas: &HashMap<String, DeclaredComponentSchema>,
        sources: &HashMap<String, String>,
        positions: &HashMap<String, HashMap<String, String>>,
        conflicts: &mut Vec<DeclarationConflict>,
    ) -> (HashMap<String, DeclaredArchetype>, HashMap<String, DeclarationSite>) {
        // ---- 域 4：entity-archetypes ----
        let mut archetypes: HashMap<String, DeclaredArchetype> = HashMap::new();
        let mut archetype_site: HashMap<String, DeclarationSite> = HashMap::new();
        for st in &self.staged {
            let pkg = &st.descriptor.package_id;
            for arch in &st.descriptor.entity_archetypes {
                let key = NamePolicy::canonical(&arch.name);
                let here = make_site(sources, positions, pkg,  &format!("entity-archetype {}", arch.name));
                if key.is_empty() {
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::EntityArchetype,
                        key,
                        first: here.clone(),
                        second: here,
                        reason: "原型名为空".into(),
                    });
                    continue;
                }
                if let Some(prev_site) = archetype_site.get(&key) {
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::EntityArchetype,
                        key: key.clone(),
                        first: prev_site.clone(),
                        second: here,
                        reason: "同名原型已声明（create 按名字寻址，跨包同名会歧义）".into(),
                    });
                    continue;
                }
                for component in &arch.components {
                    let schema_key = NamePolicy::canonical(component);
                    if !schemas.contains_key(&schema_key) {
                        conflicts.push(DeclarationConflict {
                            domain: DeclarationDomain::EntityArchetype,
                            key: key.clone(),
                            first: here.clone(),
                            second: here.clone(),
                            reason: format!("原型引用了未声明的组件 schema：{component}"),
                        });
                    }
                }
                archetypes.insert(key.clone(), DeclaredArchetype { package_id: pkg.clone(), archetype: arch.clone() });
                archetype_site.insert(key, here);
            }
        }


        (archetypes, archetype_site)
    }
    /// 私有 #DIM：按包→规范函数键分组；规范函数键/变量名为空及同函数内重名均报 GlobalDim 冲突。
    fn collect_private_dims_into(
        &self,
        sources: &HashMap<String, String>,
        positions: &HashMap<String, HashMap<String, String>>,
        conflicts: &mut Vec<DeclarationConflict>,
    ) -> HashMap<String, HashMap<String, Vec<crate::model::DimSpec>>> {
        // ---- 私有 #DIM ----
        let mut private_dims: HashMap<String, HashMap<String, Vec<crate::model::DimSpec>>> = HashMap::new();
        for st in &self.staged {
            let pkg = &st.descriptor.package_id;
            let mut by_func: HashMap<String, Vec<crate::model::DimSpec>> = HashMap::new();
            let mut seen_per_func: HashMap<String, HashSet<String>> = HashMap::new();
            for (func_key, dims) in &st.descriptor.private_dims {
                let func_canonical = NamePolicy::canonical(func_key);
                if func_canonical.is_empty() {
                    let here = make_site(sources, positions, pkg,  &format!("private-dim {func_key}"));
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::GlobalDim,
                        key: func_canonical,
                        first: here.clone(),
                        second: here,
                        reason: "私有声明的函数键为空".into(),
                    });
                    continue;
                }
                let seen = seen_per_func.entry(func_canonical.clone()).or_default();
                for spec in dims {
                    let key = NamePolicy::canonical(&spec.name);
                    let here = make_site(sources, positions, pkg,  &format!("private-dim {func_key}/{}", spec.name));
                    if key.is_empty() {
                        conflicts.push(DeclarationConflict {
                            domain: DeclarationDomain::GlobalDim,
                            key,
                            first: here.clone(),
                            second: here,
                            reason: "私有变量名为空".into(),
                        });
                        continue;
                    }
                    if !seen.insert(key.clone()) {
                        let first = make_site(sources, positions, pkg,  &format!("private-dim {func_key}/{key}"));
                        conflicts.push(DeclarationConflict {
                            domain: DeclarationDomain::GlobalDim,
                            key,
                            first,
                            second: here,
                            reason: "同一函数内私有 #DIM 重名".into(),
                        });
                        continue;
                    }
                    by_func.entry(func_canonical.clone()).or_default().push(spec.clone());
                }
            }
            private_dims.insert(pkg.clone(), by_func);
        }


        private_dims
    }
    /// 域 6 phases：规范名非空、不得占用内置相位、全局唯一；仅干净项进入有序表。
    fn collect_phases_into(
        &self,
        sources: &HashMap<String, String>,
        positions: &HashMap<String, HashMap<String, String>>,
        conflicts: &mut Vec<DeclarationConflict>,
    ) -> (BTreeMap<String, DeclaredPhase>, HashMap<String, DeclarationSite>) {
        // ---- 域 6：phases ----
        let mut phases: BTreeMap<String, DeclaredPhase> = BTreeMap::new();
        let mut phase_site: HashMap<String, DeclarationSite> = HashMap::new();
        for st in &self.staged {
            let pkg = &st.descriptor.package_id;
            for p in &st.descriptor.phase_declarations {
                let key = p.normalized_name();
                let here = make_site(sources, positions, pkg,  &format!("phase {}", p.name));
                if key.is_empty() {
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::PhaseJob,
                        key,
                        first: here.clone(),
                        second: here,
                        reason: "相位名为空".into(),
                    });
                    continue;
                }
                if BuiltinPhases::all().contains(&key) {
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::PhaseJob,
                        key,
                        first: here.clone(),
                        second: here,
                        reason: "相位名与引擎固定相位冲突（Mod 不得占用固定相位名）".into(),
                    });
                    continue;
                }
                if let Some(prev_site) = phase_site.get(&key) {
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::PhaseJob,
                        key: key.clone(),
                        first: prev_site.clone(),
                        second: here,
                        reason: "同名相位已声明（相位名是全局命名空间）".into(),
                    });
                    continue;
                }
                phases.insert(key.clone(), DeclaredPhase { package_id: pkg.clone(), declaration: p.clone() });
                phase_site.insert(key, here);
            }
        }


        (phases, phase_site)
    }
    /// 域 7/7b jobs 与 job templates：同包 id/key 去重，相位须内置或本事务已收集的 phases。
    fn collect_jobs_and_templates_into(
        &self,
        phases: &BTreeMap<String, DeclaredPhase>,
        sources: &HashMap<String, String>,
        positions: &HashMap<String, HashMap<String, String>>,
        conflicts: &mut Vec<DeclarationConflict>,
    ) -> (Vec<DeclaredJob>, Vec<DeclaredJobTemplate>) {
        // ---- 域 7：jobs ----
        let mut jobs: Vec<DeclaredJob> = Vec::new();
        let mut job_seen: HashSet<String> = HashSet::new();
        for st in &self.staged {
            let pkg = &st.descriptor.package_id;
            for j in &st.descriptor.job_declarations {
                let job_key = format!("{pkg}|{}", j.job_id);
                let here = make_site(sources, positions, pkg,  &format!("job {}", j.job_id));
                if !job_seen.insert(job_key.clone()) {
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::PhaseJob,
                        key: job_key,
                        first: here.clone(),
                        second: here,
                        reason: "同包 jobId 重复声明".into(),
                    });
                    continue;
                }
                let phase_key = j.normalized_phase();
                if !BuiltinPhases::all().contains(&phase_key) && !phases.contains_key(&phase_key) {
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::PhaseJob,
                        key: job_key,
                        first: here.clone(),
                        second: here,
                        reason: format!("任务引用了未声明的相位：{}（须为固定相位或本事务声明的相位）", j.phase),
                    });
                    continue;
                }
                jobs.push(DeclaredJob { package_id: pkg.clone(), declaration: j.clone() });
            }
        }

        // ---- 域 7b：job templates ----
        let mut job_templates: Vec<DeclaredJobTemplate> = Vec::new();
        let mut template_seen: HashSet<String> = HashSet::new();
        for st in &self.staged {
            let pkg = &st.descriptor.package_id;
            for t in &st.descriptor.job_template_declarations {
                let template_key = format!("{pkg}|{}", t.template_key);
                let here = make_site(sources, positions, pkg,  &format!("job-template {}", t.template_key));
                if !template_seen.insert(template_key.clone()) {
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::PhaseJob,
                        key: template_key,
                        first: here.clone(),
                        second: here,
                        reason: "同包 templateKey 重复声明".into(),
                    });
                    continue;
                }
                let phase_key = t.normalized_phase();
                if !BuiltinPhases::all().contains(&phase_key) && !phases.contains_key(&phase_key) {
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::PhaseJob,
                        key: template_key,
                        first: here.clone(),
                        second: here,
                        reason: format!("任务模板引用了未声明的相位：{}（须为固定相位或本事务声明的相位）", t.phase),
                    });
                    continue;
                }
                job_templates.push(DeclaredJobTemplate { package_id: pkg.clone(), declaration: t.clone() });
            }
        }


        (jobs, job_templates)
    }
    /// 域 8/9 hooks 与 interaction-hooks：仅校验目标键/阶段与本包唯一性，保输入装载序。
    fn collect_hooks_into(
        &self,
        sources: &HashMap<String, String>,
        positions: &HashMap<String, HashMap<String, String>>,
        conflicts: &mut Vec<DeclarationConflict>,
    ) -> (Vec<DeclaredHook>, Vec<DeclaredInteractionHook>) {
        // ---- 域 8：hooks ----
        let mut hooks: Vec<DeclaredHook> = Vec::new();
        let mut hook_seen: HashSet<String> = HashSet::new();
        for st in &self.staged {
            let pkg = &st.descriptor.package_id;
            for h in &st.descriptor.hook_declarations {
                let target = h.normalized_target_key();
                let key = format!("{pkg}|{target}|{}", h.phase.wire_name());
                let here = make_site(sources, positions, pkg,  &format!("hook {}/{}", h.target_key, h.phase.wire_name()));
                if target.is_empty() {
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::Hook,
                        key,
                        first: here.clone(),
                        second: here,
                        reason: "hook 目标函数键为空".into(),
                    });
                    continue;
                }
                if !hook_seen.insert(key.clone()) {
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::Hook,
                        key,
                        first: here.clone(),
                        second: here,
                        reason: "同一包对同一函数同一相位重复声明 hook".into(),
                    });
                    continue;
                }
                hooks.push(DeclaredHook { package_id: pkg.clone(), declaration: h.clone() });
            }
        }

        // ---- 域 9：interaction-hooks ----
        let mut interaction_hooks: Vec<DeclaredInteractionHook> = Vec::new();
        let mut interaction_seen: HashSet<String> = HashSet::new();
        for st in &self.staged {
            let pkg = &st.descriptor.package_id;
            for ih in &st.descriptor.interaction_hook_declarations {
                let key = format!("{pkg}|{}", ih.phase.wire_name());
                let here = make_site(sources, positions, pkg,  &format!("interaction-hook {}", ih.phase.wire_name()));
                if !interaction_seen.insert(key.clone()) {
                    conflicts.push(DeclarationConflict {
                        domain: DeclarationDomain::Interaction,
                        key,
                        first: here.clone(),
                        second: here,
                        reason: "同一包对同一交互阶段重复声明钩子".into(),
                    });
                    continue;
                }
                interaction_hooks.push(DeclaredInteractionHook { package_id: pkg.clone(), declaration: ih.clone() });
            }
        }


        (hooks, interaction_hooks)
    }
    /// 域 10 chara-field-routes：拒绝非法角色族、构建逐格路由与镜像字段/schema；
    /// 所有冲突与 clean 标记由 DomainResult 统一携带，镜像 schema 同步登记到共享 schemas。
    fn collect_chara_field_routes(
        &self,
        schemas: &mut HashMap<String, DeclaredComponentSchema>,
        schema_site: &HashMap<String, DeclarationSite>,
        field_owner: &HashMap<String, DeclarationSite>,
        sources: &HashMap<String, String>,
        positions: &HashMap<String, HashMap<String, String>>,
    ) -> DomainResult<(Vec<DeclaredCharaFieldRoute>, Option<DeclaredComponentSchema>)> {
        // ---- 域 10：chara-field-routes ----
        let mut route_rows: Vec<DeclaredCharaFieldRoute> = Vec::new();
        let mut route_mirror: Option<DeclaredComponentSchema> = None;
        let mut domain: DomainResult<(Vec<DeclaredCharaFieldRoute>, Option<DeclaredComponentSchema>)> = DomainResult::new((Vec::new(), None));

        let mut route_site: HashMap<String, DeclarationSite> = HashMap::new();
        struct RouteRequest {
            package_id: String,
            route: CharaRouteDeclaration,
            canonical: String,
            site: DeclarationSite,
        }
        let mut accepted_routes: Vec<RouteRequest> = Vec::new();
        for st in &self.staged {
            let pkg = &st.descriptor.package_id;
            for r in &st.descriptor.chara_routes {
                let key = NamePolicy::canonical(&r.variable);
                let cells_desc = if r.cells.is_empty() { "全跨度".to_string() } else { format!("{:?}", r.cells) };
                let here = make_site(sources, positions, pkg,  &format!("chara-route {}（格 {cells_desc}）", r.variable));
                if let Some(reason) = rejected_chara_route_reason(&key) {
                    domain.conflict(DeclarationDomain::CharaRoute, key, here.clone(), here, reason.to_string());
                    continue;
                }
                if let Some(prev) = route_site.get(&key) {
                    domain.conflict(DeclarationDomain::CharaRoute,
                        key,
                        prev.clone(),
                        here,
                        "同变量族已路由（逐格行与镜像字段会双写；大写归一后同族跨包与包内都只允许一次）".into(),
                    );
                    continue;
                }
                route_site.insert(key.clone(), here.clone());
                accepted_routes.push(RouteRequest { package_id: pkg.clone(), route: r.clone(), canonical: key, site: here });
            }
        }

        if domain.clean && !accepted_routes.is_empty() {
            let mut mirror_fields: Vec<ComponentFieldSpec> = Vec::new();
            let mut mirror_field_seen: HashSet<String> = HashSet::new();
            let mut sorted_requests = accepted_routes;
            sorted_requests.sort_by(|a, b| a.canonical.cmp(&b.canonical));
            for request in &sorted_requests {
                let family = system_chara_family(&request.canonical);
                if family.is_none() && request.route.cells.is_empty() {
                    domain.conflict(DeclarationDomain::CharaRoute,
                        request.canonical.clone(),
                        request.site.clone(),
                        request.site.clone(),
                        format!(
                            "全跨度路由需要出厂尺寸；「{}」不是 SystemLayout 注册的系统角色族（用户角色变量的尺寸只在运行期存在，freeze 不猜 —— 显式格可放行，attach 期终审）",
                            request.canonical
                        ),
                    );
                    continue;
                }
                let is_str = family.map(|f| f.0).unwrap_or(false);
                let cells: Vec<i32> = if request.route.cells.is_empty() {
                    let upper = family.expect("全跨度必有出厂族").1;
                    (0..upper as i32).collect()
                } else {
                    if let Some((_, upper)) = family {
                        let over: Vec<i32> = request.route.cells.iter().copied().filter(|c| *c >= upper as i32).collect();
                        if !over.is_empty() {
                            domain.conflict(DeclarationDomain::CharaRoute,
                                request.canonical.clone(),
                                request.site.clone(),
                                request.site.clone(),
                                format!("显式格下标越出出厂尺寸 {upper}：{over:?}（族 {}）", request.canonical),
                            );
                            continue;
                        }
                    }
                    let mut cells = request.route.cells.clone();
                    cells.sort();
                    cells
                };
                for cell in cells {
                    let field_name = format!("{}:{cell}", request.canonical);
                    if !mirror_field_seen.insert(field_name.clone()) {
                        domain.conflict(DeclarationDomain::CharaRoute, field_name.clone(), request.site.clone(), request.site.clone(), format!("镜像字段名重复：{field_name}"));
                        continue;
                    }
                    if let Some(owner) = field_owner.get(&field_name) {
                        domain.conflict(DeclarationDomain::CharaRoute,
                            field_name,
                            owner.clone(),
                            request.site.clone(),
                            "镜像字段名与已声明组件字段撞名（引擎按字段名寻址，跨 schema 必须唯一）".into(),
                        );
                        continue;
                    }
                    mirror_fields.push(ComponentFieldSpec {
                        name: field_name.clone(),
                        r#type: if is_str { ComponentFieldType::Str } else { ComponentFieldType::Int },
                        is_entity_ref: false,
                    });
                    route_rows.push(DeclaredCharaFieldRoute {
                        package_id: request.package_id.clone(),
                        field: NativeCharaField {
                            variable: request.canonical.clone(),
                            indices: vec![cell as i64],
                            field: field_name.clone(),
                            is_str,
                        },
                    });
                }
            }
            if !route_rows.is_empty() {
                let mirror_key = NamePolicy::canonical(MIRROR_SCHEMA_NAME);
                if let Some(user_mirror) = schemas.get(&mirror_key) {
                    domain.conflict(DeclarationDomain::CharaRoute,
                        mirror_key.clone(),
                        schema_site[&mirror_key].clone(),
                        DeclarationSite::new(
                            user_mirror.package_id.clone(),
                            sources[&user_mirror.package_id].clone(),
                            format!("component-schema {}", user_mirror.schema.name),
                            positions[&user_mirror.package_id].get(&format!("component-schema {}", user_mirror.schema.name)).cloned(),
                        ),
                        format!("保留名 {MIRROR_SCHEMA_NAME} 与派生镜像 schema 撞名（v1 口径 = 拒载 fail-closed）"),
                    );
                } else {
                    let mirror_schema = ComponentSchema {
                        package_id: MIRROR_SCHEMA_NAME.to_string(),
                        name: MIRROR_SCHEMA_NAME.to_string(),
                        fields: mirror_fields,
                    };
                    let declared_mirror = DeclaredComponentSchema { package_id: MIRROR_SCHEMA_NAME.to_string(), schema: mirror_schema };
                    schemas.insert(mirror_key, declared_mirror.clone());
                    route_mirror = Some(declared_mirror);
                }
            }
        }


        domain.entries = (route_rows, route_mirror);
        domain
    }
    /// entity-refs 冻结域：引用必须指向同包已声明、可持久化的 INT 值槽；按 dim 属性给作用域。
    fn collect_entity_refs(
        &self,
        sources: &HashMap<String, String>,
        positions: &HashMap<String, HashMap<String, String>>,
    ) -> DomainResult<HashMap<String, HashMap<String, EntityRefScope>>> {
        // ---- 域 9（entity-refs，freeze 末冻结） ----
        let mut domain: DomainResult<HashMap<String, HashMap<String, EntityRefScope>>> = DomainResult::new(HashMap::new());
        let entity_ref_declarations = &mut domain.entries;
        for st in &self.staged {
            let pkg = &st.descriptor.package_id;
            let candidates: HashMap<String, &crate::model::DimSpec> =
                st.descriptor.global_dims.iter().map(|d| (NamePolicy::canonical(&d.name), d)).collect();
            let mut refs: HashMap<String, EntityRefScope> = HashMap::new();
            for key in st.descriptor.normalized_entity_ref_keys() {
                let here = make_site(sources, positions, pkg,  &format!("entity-ref {key}"));
                let Some(spec) = candidates.get(&key).copied() else {
                    domain.conflict(DeclarationDomain::EntityRef, key, here.clone(), here, "entityRef 不属于本包已声明的 INT dim".into());
                    continue;
                };
                let reason = if spec.is_str || spec.is_float {
                    Some("entityRef 指向非 INT dim")
                } else if spec.is_ref {
                    Some("entityRef 指向 REF 形参槽，不是可持久化的 INT 值槽")
                } else if spec.is_private {
                    Some("entityRef 指向私有 dim，无法证明跨设备持久化作用域")
                } else {
                    None
                };
                if let Some(reason) = reason {
                    domain.conflict(DeclarationDomain::EntityRef, key, here.clone(), here, reason.to_string());
                    continue;
                }
                let scope = if spec.is_chara_data {
                    EntityRefScope::Chara
                } else if spec.is_global {
                    EntityRefScope::Global
                } else {
                    EntityRefScope::Normal
                };
                refs.insert(key, scope);
            }
            domain.entries.insert(pkg.clone(), refs);
        }


        domain
    }
    /// 域 2 csv-patches：基础绑定→显式预留/别名→-1自动分配（仅域干净时）→值补丁按链接序叠加。
    /// 所有诊断统一经 DomainResult；返回已声明关键字、生效关键字索引、每格计划三项。
    #[allow(clippy::type_complexity)]
    fn collect_csv_patches(
        &self,
        sources: &HashMap<String, String>,
        positions: &HashMap<String, HashMap<String, String>>,
    ) -> DomainResult<(HashMap<String, HashMap<String, CsvKeywordBinding>>, HashMap<String, HashMap<String, i32>>, HashMap<CsvCellKey, CsvCellPlan>)> {
        // ---- 域 2：csv-patches（两阶段 + 值补丁叠加） ----
        let mut declared_keywords: HashMap<String, HashMap<String, CsvKeywordBinding>> = HashMap::new();
        let mut effective_keywords: HashMap<String, HashMap<String, i32>> = HashMap::new();
        let mut occupied_indices: HashMap<String, HashSet<i32>> = HashMap::new();
        for (table, keywords) in &self.base_keywords {
            let t = NamePolicy::canonical(table);
            effective_keywords.entry(t.clone()).or_default().extend(keywords.iter().map(|(k, v)| (k.clone(), *v)));
            occupied_indices.entry(t).or_default().extend(keywords.values().copied());
        }

        let mut domain: DomainResult<()> = DomainResult::new(());


        // 关键字占用查询是纯函数（base + 已声明 + 定位表），见文件尾 `keyword_taken`。

        let mut explicit_reservations: HashMap<String, HashMap<i32, CsvKeywordBinding>> = HashMap::new();
        struct AutoRequest {
            package_id: String,
            patch: CsvKeywordPatch,
            site: DeclarationSite,
        }
        let mut auto_requests: Vec<AutoRequest> = Vec::new();

        // 阶段 ①：显式预留 + 别名校验
        for st in &self.staged {
            let pkg = &st.descriptor.package_id;
            for patch in &st.descriptor.csv_patches {
                let table = NamePolicy::canonical(&patch.table_name);
                let here = make_site(sources, positions, pkg,  &format!("csv-patch {}:{}#{}", patch.table_name, patch.keyword, patch.index));
                let Some(capacity) = self.capacities.get(&table) else {
                    domain.conflict(DeclarationDomain::CsvPatch,
                        table,
                        here.clone(),
                        here,
                        "未知 CSV 表（须在 csvTableCapacities 中声明容量；容量未知不猜上界）".into(),
                    );
                    continue;
                };
                let key = format!("{table}:{}", patch.keyword);
                if patch.is_alias {
                    if patch.index < 0 {
                        domain.conflict(DeclarationDomain::CsvPatch, key, here.clone(), here, "别名补丁必须显式指定下标（-1 只用于新增命名关键字）".into());
                        continue;
                    }
                    if patch.index >= *capacity {
                        domain.conflict(DeclarationDomain::CsvPatch, key, here.clone(), here, format!("下标 {} 越出表容量 {capacity}", patch.index));
                        continue;
                    }
                    if occupied_indices
                        .get(&table)
                        .is_some_and(|occupied| occupied.contains(&patch.index))
                    {
                        domain.conflict(DeclarationDomain::CsvPatch,
                            key,
                            here.clone(),
                            here,
                            "别名不能占用 base 已绑定或显式补丁保留的下标".into(),
                        );
                        continue;
                    }
                    if let Some(taken) = keyword_taken(&table, &patch.keyword, &self.base_keywords, &declared_keywords, &sources, &positions) {
                        domain.conflict(DeclarationDomain::CsvPatch, key, taken, here, "关键字已绑他位（别名不能覆盖已有绑定）".into());
                        continue;
                    }
                    let binding = CsvKeywordBinding { keyword: patch.keyword.clone(), index: patch.index, package_id: pkg.clone(), alias: true };
                    declared_keywords.entry(table.clone()).or_default().insert(patch.keyword.clone(), binding.clone());
                    effective_keywords.entry(table.clone()).or_default().insert(patch.keyword.clone(), patch.index);
                    occupied_indices.entry(table.clone()).or_default().insert(patch.index);
                    continue;
                }
                if patch.index < 0 {
                    auto_requests.push(AutoRequest { package_id: pkg.clone(), patch: patch.clone(), site: here });
                    continue;
                }
                if patch.index >= *capacity {
                    domain.conflict(DeclarationDomain::CsvPatch, key, here.clone(), here, format!("下标 {} 越出表容量 {capacity}", patch.index));
                    continue;
                }
                if let Some(same_slot) = explicit_reservations.entry(table.clone()).or_default().get(&patch.index).cloned() {
                    domain.conflict(DeclarationDomain::CsvPatch,
                        key,
                        DeclarationSite::new(
                            same_slot.package_id.clone(),
                            sources[&same_slot.package_id].clone(),
                            format!("关键字 {}", same_slot.keyword),
                            positions[&same_slot.package_id].get(&format!("关键字 {}", same_slot.keyword)).cloned(),
                        ),
                        here,
                        "同表同一下标已被另一个声明占用（显式下标不允许两包争抢）".into(),
                    );
                    continue;
                }
                if occupied_indices.entry(table.clone()).or_default().contains(&patch.index) {
                    domain.conflict(DeclarationDomain::CsvPatch, key, here.clone(), here, "下标在 base 表中已有命名（拒绝覆盖原版关键字）".into());
                    continue;
                }
                if let Some(taken) = keyword_taken(&table, &patch.keyword, &self.base_keywords, &declared_keywords, &sources, &positions) {
                    domain.conflict(DeclarationDomain::CsvPatch, key, taken, here, "关键字已绑他位（同表关键字必须唯一）".into());
                    continue;
                }
                let binding = CsvKeywordBinding { keyword: patch.keyword.clone(), index: patch.index, package_id: pkg.clone(), alias: false };
                explicit_reservations.entry(table.clone()).or_default().insert(patch.index, binding.clone());
                declared_keywords.entry(table.clone()).or_default().insert(patch.keyword.clone(), binding.clone());
                effective_keywords.entry(table.clone()).or_default().insert(patch.keyword.clone(), patch.index);
                occupied_indices.entry(table.clone()).or_default().insert(patch.index);
            }
        }

        // 阶段 ③：-1 自动分配（包序 = 链接序）
        if domain.clean {
            for request in &auto_requests {
                let patch = &request.patch;
                let table = NamePolicy::canonical(&patch.table_name);
                let capacity = self.capacities[&table];
                if let Some(taken) = keyword_taken(&table, &patch.keyword, &self.base_keywords, &declared_keywords, &sources, &positions) {
                    domain.conflict(DeclarationDomain::CsvPatch,
                        format!("{table}:{}", patch.keyword),
                        taken,
                        request.site.clone(),
                        "关键字已绑他位（自动分配同样受关键字唯一约束）".into(),
                    );
                    continue;
                }
                let occupied = occupied_indices.entry(table.clone()).or_default();
                let mut index = 0i32;
                while index < capacity && occupied.contains(&index) {
                    index += 1;
                }
                if index >= capacity {
                    domain.conflict(DeclarationDomain::CsvPatch,
                        format!("{table}:{}", patch.keyword),
                        request.site.clone(),
                        request.site.clone(),
                        format!("表容量 {capacity} 已无空闲位可分配（-1 自动分配失败）"),
                    );
                    continue;
                }
                let binding = CsvKeywordBinding { keyword: patch.keyword.clone(), index, package_id: request.package_id.clone(), alias: false };
                declared_keywords.entry(table.clone()).or_default().insert(patch.keyword.clone(), binding.clone());
                effective_keywords.entry(table.clone()).or_default().insert(patch.keyword.clone(), index);
                occupied.insert(index);
            }
        }

        // 值补丁：同格按链接序叠加，末位生效
        let mut cell_writers: HashMap<CsvCellKey, Vec<CsvValueWriter>> = HashMap::new();
        for st in &self.staged {
            let pkg = &st.descriptor.package_id;
            for patch in &st.descriptor.csv_value_patches {
                let table = NamePolicy::canonical(&patch.table);
                if !self.capacities.contains_key(&table) {
                    let here = make_site(sources, positions, pkg,  &format!("csv-value {}/{}/{}", patch.table, patch.row, patch.column));
                    domain.conflict(DeclarationDomain::CsvPatch,
                        format!("{table}:{}/{}", patch.row, patch.column),
                        here.clone(),
                        here,
                        "未知 CSV 表（值补丁同样要求显式声明容量）".into(),
                    );
                    continue;
                }
                let cell = CsvCellKey { table, row: patch.row.clone(), column: patch.column.clone() };
                cell_writers.entry(cell).or_default().push(CsvValueWriter {
                    package_id: pkg.clone(),
                    op: patch.op,
                    value: patch.value.clone(),
                });
            }
        }
        let mut csv_value_cells: HashMap<CsvCellKey, CsvCellPlan> = HashMap::new();
        for (cell, writers) in cell_writers {
            let last = writers.last().unwrap().clone();
            csv_value_cells.insert(cell.clone(), CsvCellPlan { key: cell, effective_op: last.op, effective_value: last.value, writers });
        }


        DomainResult { entries: (declared_keywords, effective_keywords, csv_value_cells), conflicts: domain.conflicts, clean: domain.clean }
    }
    fn collect_global_dims(&self, sources: &HashMap<String,String>, positions: &HashMap<String,HashMap<String,String>>) -> DomainResult<(HashMap<String,DeclaredGlobalDim>, HashMap<String,DeclarationSite>)> {
        let mut c=Vec::new(); let entries=self.collect_global_dims_into(sources,positions,&mut c); let clean=c.is_empty(); DomainResult{entries,conflicts:c,clean}
    }
    fn collect_private_dims(&self, sources: &HashMap<String,String>, positions: &HashMap<String,HashMap<String,String>>) -> DomainResult<HashMap<String,HashMap<String,Vec<crate::model::DimSpec>>>> {
        let mut c=Vec::new(); let entries=self.collect_private_dims_into(sources,positions,&mut c); let clean=c.is_empty(); DomainResult{entries,conflicts:c,clean}
    }
    fn collect_component_schemas(&self, sources: &HashMap<String,String>, positions: &HashMap<String,HashMap<String,String>>) -> DomainResult<(HashMap<String,DeclaredComponentSchema>,HashMap<String,DeclarationSite>,HashMap<String,DeclarationSite>)> {
        let mut c=Vec::new(); let entries=self.collect_component_schemas_into(sources,positions,&mut c); let clean=c.is_empty(); DomainResult{entries,conflicts:c,clean}
    }
    fn collect_relationship_schemas(&self, sources: &HashMap<String,String>, positions: &HashMap<String,HashMap<String,String>>) -> DomainResult<(HashMap<String,DeclaredRelationship>,HashMap<String,DeclarationSite>)> {
        let mut c=Vec::new(); let entries=self.collect_relationship_schemas_into(sources,positions,&mut c); let clean=c.is_empty(); DomainResult{entries,conflicts:c,clean}
    }
    fn collect_entity_archetypes(&self, schemas:&HashMap<String,DeclaredComponentSchema>, sources:&HashMap<String,String>, positions:&HashMap<String,HashMap<String,String>>) -> DomainResult<(HashMap<String,DeclaredArchetype>,HashMap<String,DeclarationSite>)> {
        let mut c=Vec::new(); let entries=self.collect_entity_archetypes_into(schemas,sources,positions,&mut c); let clean=c.is_empty(); DomainResult{entries,conflicts:c,clean}
    }
    fn collect_phases(&self, sources:&HashMap<String,String>, positions:&HashMap<String,HashMap<String,String>>) -> DomainResult<(BTreeMap<String,DeclaredPhase>,HashMap<String,DeclarationSite>)> {
        let mut c=Vec::new(); let entries=self.collect_phases_into(sources,positions,&mut c); let clean=c.is_empty(); DomainResult{entries,conflicts:c,clean}
    }
    fn collect_jobs_and_templates(&self, phases:&BTreeMap<String,DeclaredPhase>, sources:&HashMap<String,String>, positions:&HashMap<String,HashMap<String,String>>) -> DomainResult<(Vec<DeclaredJob>,Vec<DeclaredJobTemplate>)> {
        let mut c=Vec::new(); let entries=self.collect_jobs_and_templates_into(phases,sources,positions,&mut c); let clean=c.is_empty(); DomainResult{entries,conflicts:c,clean}
    }
    fn collect_hooks(&self, sources:&HashMap<String,String>, positions:&HashMap<String,HashMap<String,String>>) -> DomainResult<(Vec<DeclaredHook>,Vec<DeclaredInteractionHook>)> {
        let mut c=Vec::new(); let entries=self.collect_hooks_into(sources,positions,&mut c); let clean=c.is_empty(); DomainResult{entries,conflicts:c,clean}
    }
    fn build_snapshot(&self) -> Result<DeclarationSnapshot, DeclarationConflictException> {
        let mut conflicts: Vec<DeclarationConflict> = Vec::new();

        let sources: HashMap<String, String> =
            self.staged.iter().map(|s| (s.descriptor.package_id.clone(), s.source.clone())).collect();
        let positions: HashMap<String, HashMap<String, String>> = self
            .staged
            .iter()
            .map(|s| (s.descriptor.package_id.clone(), s.descriptor.declaration_positions.clone()))
            .collect();

        let site = |pkg: &str, declaration: &str| make_site(&sources, &positions, pkg, declaration);

        // ---- 域 1：global-dims（独立拥有者，见 collect_global_dims） ----
        let d = self.collect_global_dims(&sources, &positions);
        let (global_dims, global_site) = d.entries; conflicts.extend(d.conflicts);

        // ---- 私有 #DIM（独立拥有者，见 collect_private_dims） ----
        let d = self.collect_private_dims(&sources, &positions);
        let private_dims = d.entries; conflicts.extend(d.conflicts);
        // ---- 域 3：component-schemas（独立拥有者，见 collect_component_schemas） ----
        let d = self.collect_component_schemas(&sources, &positions);
        let (mut schemas, schema_site, field_owner) = d.entries; conflicts.extend(d.conflicts);
        // ---- 域 5：relationship-schemas（独立拥有者，见 collect_relationship_schemas） ----
        let d = self.collect_relationship_schemas(&sources, &positions);
        let (relationships, relationship_site) = d.entries; conflicts.extend(d.conflicts);
        // ---- 域 4：entity-archetypes（独立拥有者，显式依赖已收集 schemas） ----
        let d = self.collect_entity_archetypes(&schemas, &sources, &positions);
        let (archetypes, archetype_site) = d.entries; conflicts.extend(d.conflicts);
        // ---- 域 2：csv-patches（独立拥有者，DomainResult 返回） ----
        let csv = self.collect_csv_patches(&sources, &positions);
        let (declared_keywords, effective_keywords, csv_value_cells) = csv.entries;
        conflicts.extend(csv.conflicts);
        // ---- 域 6：phases（独立拥有者，见 collect_phases） ----
        let d = self.collect_phases(&sources, &positions);
        let (phases, phase_site) = d.entries; conflicts.extend(d.conflicts);
        // ---- 域 7/7b：jobs 与 templates（独立拥有者，显式依赖 phases） ----
        let d = self.collect_jobs_and_templates(&phases, &sources, &positions);
        let (jobs, job_templates) = d.entries; conflicts.extend(d.conflicts);
        // ---- 域 8/9：hooks/interaction-hooks（独立拥有者，见 collect_hooks） ----
        let d = self.collect_hooks(&sources, &positions);
        let (hooks, interaction_hooks) = d.entries; conflicts.extend(d.conflicts);
        // ---- 域 10：chara-field-routes（独立拥有者，DomainResult 返回） ----
        let routed = self.collect_chara_field_routes(&mut schemas, &schema_site, &field_owner, &sources, &positions);
        let (route_rows, route_mirror) = routed.entries;
        conflicts.extend(routed.conflicts);
        // ---- entity-refs（独立拥有者，DomainResult 返回） ----
        let entity_refs = self.collect_entity_refs(&sources, &positions);
        let entity_ref_declarations = entity_refs.entries;
        conflicts.extend(entity_refs.conflicts);
        if !conflicts.is_empty() {
            return Err(DeclarationConflictException::new(conflicts));
        }

        let snapshot = DeclarationSnapshot {
            package_ids: self.staged.iter().map(|s| s.descriptor.package_id.clone()).collect(),
            global_dims,
            private_dims,
            declared_csv_keywords: declared_keywords,
            effective_csv_keywords: effective_keywords,
            csv_value_cells,
            component_schemas: schemas,
            entity_archetypes: archetypes,
            relationship_schemas: relationships,
            hook_declarations: hooks,
            interaction_hook_declarations: interaction_hooks,
            phase_declarations: phases.into_values().collect(),
            job_declarations: jobs,
            job_template_declarations: job_templates,
            chara_field_routes: if route_rows.is_empty() {
                CharaFieldRouteDomain::empty()
            } else {
                CharaFieldRouteDomain { mirror_schema: route_mirror, routes: route_rows }
            },
            entity_ref_declarations,
        };
        Ok(snapshot)
    }
}

/// freeze 派生镜像组件 schema 的保留名（DeclarationRegistry.kt:1283）。
pub const MIRROR_SCHEMA_NAME: &str = "__native_chara__";

/// 构造双边定位（DeclarationRegistry.kt:522）。
fn make_site(
    sources: &HashMap<String, String>,
    positions: &HashMap<String, HashMap<String, String>>,
    pkg: &str,
    declaration: &str,
) -> DeclarationSite {
    DeclarationSite::new(
        pkg,
        sources.get(pkg).cloned().unwrap_or_default(),
        declaration,
        positions.get(pkg).and_then(|m| m.get(declaration)).cloned(),
    )
}

/// CSV 关键字占用查询（DeclarationRegistry.kt:700-713）：base 原表优先，其次已声明绑定。
fn keyword_taken(
    table: &str,
    keyword: &str,
    base_keywords: &HashMap<String, HashMap<String, i32>>,
    declared_keywords: &HashMap<String, HashMap<String, CsvKeywordBinding>>,
    sources: &HashMap<String, String>,
    positions: &HashMap<String, HashMap<String, String>>,
) -> Option<DeclarationSite> {
    let t = NamePolicy::canonical(table);
    if base_keywords.get(&t).map_or(false, |m| m.contains_key(keyword)) {
        return Some(DeclarationSite::new("__base__", "csv", format!("关键字 {keyword}"), None));
    }
    declared_keywords.get(&t).and_then(|m| m.get(keyword)).map(|b| {
        DeclarationSite::new(
            b.package_id.clone(),
            sources[&b.package_id].clone(),
            format!("关键字 {}", b.keyword),
            positions[&b.package_id].get(&format!("关键字 {}", b.keyword)).cloned(),
        )
    })
}
