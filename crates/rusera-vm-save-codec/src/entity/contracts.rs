//! 领域无关实体内核与角色桥契约（Kotlin `commonMain/.../entity/EntityContracts.kt` 1:1 port）。
//!
//! **业务零耦合铁律**：本文件与实现严禁出现任何特定 Mod 词汇。内核只认识 EntityId、
//! 任意命名的 Component 字段、任意命名的有向边 Relation、以及「EntityId ↔ CharacterTable
//! 物理行号」的通用投射。语义锚：`EntityContracts.kt:21-334`。

use crate::entity::error::EntityError;
use crate::entity::snapshot::EntitySnapshot;

/// 实体生命周期三态（ERB 侧以 Int 暴露）。RETIRED 与销毁不同：留数据与关系、退出常规轮询。
/// 锚：`EntityContracts.kt:21-27`。
pub struct EntityLifecycle;

impl EntityLifecycle {
    pub const ACTIVE: i32 = 1;
    pub const INACTIVE: i32 = 2;
    pub const RETIRED: i32 = 3;

    pub fn is_valid(state: i32) -> bool {
        matches!(state, Self::ACTIVE | Self::INACTIVE | Self::RETIRED)
    }
}

/// 组件字段类型（`EntityContracts.kt:30`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComponentFieldType {
    Int,
    Str,
}

/// 组件字段声明（`EntityContracts.kt:46-57`）。`is_entity_ref` 只对整型合法。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentFieldSpec {
    pub name: String,
    pub type_: ComponentFieldType,
    pub is_entity_ref: bool,
}

impl ComponentFieldSpec {
    pub fn new(
        name: impl Into<String>,
        type_: ComponentFieldType,
        is_entity_ref: bool,
    ) -> Result<Self, EntityError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(EntityError::new("组件字段名不能为空"));
        }
        if is_entity_ref && type_ != ComponentFieldType::Int {
            return Err(EntityError::new(format!(
                "entity-ref 字段必须是整型: {name}"
            )));
        }
        Ok(Self {
            name,
            type_,
            is_entity_ref,
        })
    }
}

/// 组件 Schema 声明（`EntityContracts.kt:66-83`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentSchema {
    pub package_id: String,
    pub name: String,
    pub fields: Vec<ComponentFieldSpec>,
}

impl ComponentSchema {
    pub fn new(
        package_id: impl Into<String>,
        name: impl Into<String>,
        fields: Vec<ComponentFieldSpec>,
    ) -> Result<Self, EntityError> {
        let package_id = package_id.into();
        let name = name.into();
        if package_id.trim().is_empty() {
            return Err(EntityError::new("packageId 不能为空"));
        }
        if name.trim().is_empty() {
            return Err(EntityError::new("组件名不能为空"));
        }
        let mut seen = std::collections::HashSet::new();
        for f in &fields {
            let key = crate::entity::upper_key(&f.name);
            if !seen.insert(key) {
                return Err(EntityError::new(format!("组件字段重名: {}", f.name)));
            }
        }
        Ok(Self {
            package_id,
            name,
            fields,
        })
    }

    /// entity-ref 字段名归一集合（跨设备重映射遍历面）。锚：`:81-82`。
    pub fn normalized_entity_ref_field_keys(&self) -> std::collections::HashSet<String> {
        self.fields
            .iter()
            .filter(|f| f.is_entity_ref)
            .map(|f| crate::entity::upper_key(&f.name))
            .collect()
    }
}

/// 实体原型声明（`EntityContracts.kt:94-105`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityArchetype {
    pub name: String,
    pub components: Vec<String>,
}

impl EntityArchetype {
    pub fn new(name: impl Into<String>, components: Vec<String>) -> Result<Self, EntityError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(EntityError::new("原型名不能为空"));
        }
        let mut seen = std::collections::HashSet::new();
        for c in &components {
            if c.trim().is_empty() {
                return Err(EntityError::new(format!("原型 {name} 的组件名不能为空")));
            }
            if !seen.insert(crate::entity::upper_key(c)) {
                return Err(EntityError::new(format!("原型 {name} 的组件重复: {c}")));
            }
        }
        Ok(Self { name, components })
    }
}

/// 关系类型声明（`EntityContracts.kt:120-140`）。缺省 = 有向、去重、destroy 级联、不自动反边。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelationshipSchema {
    pub name: String,
    pub directed: bool,
    pub dedupe_edges: bool,
    pub cascade_on_destroy: bool,
    pub auto_inverse: bool,
    pub inverse_name: Option<String>,
}

impl RelationshipSchema {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        name: impl Into<String>,
        directed: bool,
        dedupe_edges: bool,
        cascade_on_destroy: bool,
        auto_inverse: bool,
        inverse_name: Option<String>,
    ) -> Result<Self, EntityError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(EntityError::new("关系类型名不能为空"));
        }
        if auto_inverse {
            if !directed {
                return Err(EntityError::new(format!(
                    "无向关系 {name} 不需要自动反向边（两个方向本就是同一条边）"
                )));
            }
            let inv = inverse_name
                .as_ref()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    EntityError::new(format!("autoInverse 的关系 {name} 必须声明 inverseName"))
                })?;
            if inv.eq_ignore_ascii_case(&name) {
                return Err(EntityError::new(format!(
                    "关系 {name} 的 inverseName 不能与自身同名"
                )));
            }
        } else if inverse_name.is_some() {
            return Err(EntityError::new(format!(
                "未启用 autoInverse 的关系 {name} 不应声明 inverseName"
            )));
        }
        Ok(Self {
            name,
            directed,
            dedupe_edges,
            cascade_on_destroy,
            auto_inverse,
            inverse_name,
        })
    }
}

/// 通用实体内核接口（Kotlin `IEntityKernel`，`EntityContracts.kt:151-227`）。
///
/// 所有 id 须经 [`crate::entity::id_codec::EntityIdCodec::is_well_formed`]；
/// resolveAlive 走全位域比对（pkg + generation + slot）。Rust 侧方法统一 `&self`：
/// 具体实现 [`crate::entity::kernel::EntityKernel`] 用内部可变性承载 SoA 状态，
/// 便于内核被 SaveService / 投射器 / 同步器共享引用（宿主单线程串行化）。
pub trait IEntityKernel {
    /// 建实体（初始 ACTIVE）。archetype 须已注册；返回新 EntityId。
    fn create(&self, pkg_short_id: i32, archetype: &str) -> Result<i64, EntityError>;
    /// 真删：级联清关系边、槽位 generation 递增。不存在返回 false。
    fn destroy(&self, id: i64) -> bool;
    /// 存活判定（全位域比对 + 未销毁；RETIRED 也算存在）。
    fn exists(&self, id: i64) -> bool;
    /// 不存在返回 0（三态恒 ≥ 1，0 即失败哨兵）。
    fn state_of(&self, id: i64) -> i32;
    fn set_state(&self, id: i64, state: i32) -> bool;
    /// 未注册字段 / 不存在返回 0。字段类型不符按失败处理。
    fn get_int(&self, id: i64, field: &str) -> i64;
    fn set_int(&self, id: i64, field: &str, value: i64) -> bool;
    fn get_str(&self, id: i64, field: &str) -> String;
    fn set_str(&self, id: i64, field: &str, value: &str) -> bool;
    /// 有向边 from --kind--> to。任一端不存在返回 false。
    fn add_relation(&self, from: i64, kind: &str, to: i64) -> bool;
    fn has_relation_kind(&self, kind: &str) -> bool;
    /// 读已冻结的关系类型声明；未注册返回 None。
    fn relation_schema_of(&self, kind: &str) -> Option<RelationshipSchema>;
    fn remove_relation(&self, from: i64, kind: &str, to: i64) -> bool;
    fn has_relation(&self, from: i64, kind: &str, to: i64) -> bool;
    /// 边值（关系度）；无边返回 0。无向边按同一条边读。
    fn get_relation_value(&self, from: i64, kind: &str, to: i64) -> i64;
    /// 改既有边的值；边不存在/类型未注册返回 false（不隐式建边）。
    fn set_relation_value(&self, from: i64, kind: &str, to: i64, value: i64) -> bool;
    /// 按 archetype + 生命周期筛实体（state=0 表示不限）。
    fn query(&self, archetype: &str, state: i32) -> Result<Vec<i64>, EntityError>;
    /// 邻接查询：outgoing=true 出边 / false 入边。
    fn query_relations(&self, id: i64, kind: &str, outgoing: bool) -> Vec<i64>;

    // ---- 快照出入口（SaveService 面；三层职责见 EntitySnapshot KDoc） ----

    /// 抓取当前全部实体状态（含空槽 generation + 列非默认值 + 边全量）。
    fn export_snapshot(&self) -> Result<EntitySnapshot, EntityError>;
    /// 完整校验快照但不写任何内核字段（SaveService prepare 专用）。
    fn validate_restore(&self, snapshot: &EntitySnapshot) -> Result<(), EntityError>;
    /// 已验证快照替换当前槽；预检失败时旧实体、列与边保持原样。
    fn replace_restore(&self, snapshot: EntitySnapshot) -> Result<(), EntityError>;
}

/// Active Roster Pinning 角色桥（Kotlin `ICharaSlotProjector`，`EntityContracts.kt:238-333`）。
pub trait ICharaSlotProjector {
    /// 登场投射：独占一个原生角色行并注水。返回 charIndex；失败 -1。已投射幂等返回当前行号。
    fn project(&mut self, entity_id: i64) -> Result<i32, EntityError>;
    /// 退场：先脱水，再回写关系 + 清残留，最后删行。未投射返回 false。
    fn unproject(&mut self, entity_id: i64) -> Result<bool, EntityError>;
    /// 当前映射行号；未投射 -1。调用方不得持久化此值。
    fn char_index_of(&self, entity_id: i64) -> i32;
    /// 行排列世代；尾部追加不递增，排列/删除/退场删行递增。
    fn roster_generation(&self) -> i64;
    /// 世代校验通道：世代一致且已投射返回行号，否则 -1。
    fn char_index_of_checked(&self, entity_id: i64, expected_generation: i64) -> i32;
    /// 行号反查；无投射实体返回 [`crate::entity::id_codec::NULL`]。
    fn entity_at(&self, char_index: i32) -> i64;
    /// 当前全部已投射实体 EntityId（数值升序，快照拷贝）。
    fn projected_entities(&self) -> Vec<i64>;
    /// 存档前同步：把活行数据脱水入 `__native_chara__` 组件。
    fn sync_from_chara_slot(&mut self, entity_id: i64) -> Result<(), EntityError>;
    /// 行排列钩子：map[oldIndex] = newIndex（-1 = 该行已删）。
    fn on_character_rows_permuted(&mut self, old_to_new_index_map: &[i32]) -> Result<(), EntityError>;
    /// 行删除钩子：本实体已投射则同步解映射并回收虚拟 NO。
    fn on_character_row_deleted(&mut self, deleted_index: i32);
    /// 世界重置钩子：投射身份面整体作废（世代递增）。不得用于读档前整表替换。
    fn on_world_reset(&mut self);
}
