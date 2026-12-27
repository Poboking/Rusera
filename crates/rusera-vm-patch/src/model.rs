//! W28-L4：Kotlin `core/patch/ModuleDescriptor.kt` + `commonMain/.../patch/ExtensionDeclarations.kt`
//! + `EntityRefDeclaration.kt` 的完整 Rust 域模型。
//!
//! 本模块是 patch 声明面的**规范类型**（ManifestCodec / DeclarationRegistry /
//! ModuleLinkOrder 共用）。线格式快照类型（`link_fingerprint::DimSpec` 等）是
//! 指纹专用简化 DTO，与本模块不重复：指纹模块文档已注明「ModuleDescriptor 落地后加
//! From 适配」，后续 lane 可在不破坏既有测试的前提下接适配。
//!
//! 语义信源（注释锚 = Kotlin 源行号）：
//! - `core-vm/src/jvmMain/kotlin/com/rusera/port/core/patch/ModuleDescriptor.kt`
//! - `core-vm/src/commonMain/kotlin/com/rusera/port/core/patch/ExtensionDeclarations.kt`
//! - `core-vm/src/jvmMain/kotlin/com/rusera/port/core/patch/EntityRefDeclaration.kt`
//! - `core-vm/src/jvmMain/kotlin/com/rusera/port/core/entity/EntityContracts.kt`
//! - `core-vm/src/jvmMain/kotlin/com/rusera/port/core/vars/UserVariables.kt:43`（DimSpec）
//!
//! 本模块纯数据模型、不依赖 kotlin/shell/宿主；crate 仅依赖 ir。

use std::collections::{HashMap, HashSet};

// 既有 W25 移植件：settings 家族与 screens 侧车指针已是全保真实现，直接复用，不重复造。
pub use crate::screen_manifest_ref::ScreenManifestRef;
pub use crate::setting_declaration::{SettingDeclaration, SettingType};

/// 域模型构造期不变量失败（Kotlin `IllegalArgumentException` 的 Rust 对应）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelError(pub String);

impl std::fmt::Display for ModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ModelError {}

// ===========================================================================
// NamePolicy（DeclarationRegistry.kt:62-79）
// ===========================================================================

/// 命名作用域（DeclarationRegistry.kt:46）。顺序即遮蔽优先级：内层遮蔽外层。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeclarationScope {
    /// 函数局部。
    FunctionLocal,
    /// 文件私有。
    FilePrivate,
    /// 包全局。
    PackageGlobal,
    /// 引擎内置。
    BuiltIn,
}

/// 声明名规范形与遮蔽规则（DeclarationRegistry.kt:62）。
///
/// 规范化 = trim + 大写（`Locale.ROOT` 语义）；CSV 关键字是例外（原文精确比较，
/// 见 [`crate::declaration_registry`]）。
pub struct NamePolicy;

impl NamePolicy {
    /// 标识符规范形：trim + 大写（DeclarationRegistry.kt:65）。
    pub fn canonical(raw: &str) -> String {
        rusera_vm_ir::java_unicode_upper::uppercase_str(raw.trim())
    }

    /// `shadow` 是否遮蔽 `target`（内层遮蔽外层，DeclarationRegistry.kt:68）。
    pub fn shadows(shadow: DeclarationScope, target: DeclarationScope) -> bool {
        shadow < target
    }

    /// 该遮蔽是否一律拒绝（DeclarationRegistry.kt:77）：同作用域同名永远拒绝；
    /// Package Global 不得占用 Built-in 名字。
    pub fn is_forbidden_shadow(shadow: DeclarationScope, target: DeclarationScope) -> bool {
        shadow == target
            || (shadow == DeclarationScope::PackageGlobal && target == DeclarationScope::BuiltIn)
    }
}

// ===========================================================================
// 覆盖政策 / CSV 补丁（ModuleDescriptor.kt:22-93）
// ===========================================================================

/// 函数覆盖政策（ModuleDescriptor.kt:22）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverridePolicy {
    /// 默认：同名非事件函数已存在则链接期拒绝。
    Forbid,
    /// 显式覆盖：胜出并把前实现压入 super 链。
    Overwrite,
}

/// 声明式 CSV 字典注入项（ModuleDescriptor.kt:42）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvKeywordPatch {
    pub table_name: String,
    /// -1 = 请求自动分配；否则非负下标。
    pub index: i32,
    pub keyword: String,
    /// true = .als 别名语义（只写关键字反查表，不占命名位）。
    pub is_alias: bool,
}

impl CsvKeywordPatch {
    /// 构造并校验（ModuleDescriptor.kt:48-52）。
    pub fn new(
        table_name: impl Into<String>,
        index: i32,
        keyword: impl Into<String>,
        is_alias: bool,
    ) -> Result<Self, ModelError> {
        let table_name = table_name.into();
        let keyword = keyword.into();
        if table_name.trim().is_empty() {
            return Err(ModelError("csv-patches 的表名不能为空".into()));
        }
        if keyword.is_empty() {
            return Err(ModelError(format!(
                "csv-patches 的关键字不能为空（{table_name}）"
            )));
        }
        if index < -1 {
            return Err(ModelError(format!(
                "csv-patches 的 index 只能是 -1（自动分配）或非负下标：{index}"
            )));
        }
        Ok(Self { table_name, index, keyword, is_alias })
    }
}

/// CSV 值补丁操作种类（ModuleDescriptor.kt:65）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CsvPatchOp {
    Add,
    Replace,
    Remove,
}

impl CsvPatchOp {
    /// 线格式枚举名（Kotlin `enumValues` 名精确匹配，不做大小写归一）。
    pub fn wire_name(self) -> &'static str {
        match self {
            CsvPatchOp::Add => "ADD",
            CsvPatchOp::Replace => "REPLACE",
            CsvPatchOp::Remove => "REMOVE",
        }
    }

    pub fn from_wire(name: &str) -> Option<Self> {
        Some(match name {
            "ADD" => CsvPatchOp::Add,
            "REPLACE" => CsvPatchOp::Replace,
            "REMOVE" => CsvPatchOp::Remove,
            _ => return None,
        })
    }
}

/// CSV 值补丁声明（ModuleDescriptor.kt:77）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvValuePatch {
    pub table: String,
    pub row: String,
    pub column: String,
    pub op: CsvPatchOp,
    pub value: Option<String>,
}

impl CsvValuePatch {
    /// 构造并校验 op/value 配对（ModuleDescriptor.kt:84-92）。
    pub fn new(
        table: impl Into<String>,
        row: impl Into<String>,
        column: impl Into<String>,
        op: CsvPatchOp,
        value: Option<String>,
    ) -> Result<Self, ModelError> {
        let table = table.into();
        let row = row.into();
        let column = column.into();
        if table.trim().is_empty() {
            return Err(ModelError("csv 值补丁的表名不能为空".into()));
        }
        if row.trim().is_empty() {
            return Err(ModelError(format!("csv 值补丁的行身份不能为空（{table}）")));
        }
        if column.trim().is_empty() {
            return Err(ModelError(format!(
                "csv 值补丁的列关键字不能为空（{table}/{row}）"
            )));
        }
        let paired = (op == CsvPatchOp::Remove) == value.is_none();
        if !paired {
            return Err(ModelError(format!(
                "csv 值补丁 {table}/{row}/{column} 的 op 与 value 不配对：op={:?} value={value:?}（REMOVE 必须无值，ADD/REPLACE 必须有值）",
                op
            )));
        }
        Ok(Self { table, row, column, op, value })
    }
}

/// 角色变量路由声明（ModuleDescriptor.kt:117）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharaRouteDeclaration {
    pub variable: String,
    /// 空 = 全族全跨度；非空 = 显式格（声明序保真）。
    pub cells: Vec<i32>,
}

impl CharaRouteDeclaration {
    /// 构造并校验（ModuleDescriptor.kt:121-125）。
    pub fn new(variable: impl Into<String>, cells: Vec<i32>) -> Result<Self, ModelError> {
        let variable = variable.into();
        if variable.trim().is_empty() {
            return Err(ModelError("路由变量族名不能为空".into()));
        }
        if cells.iter().any(|c| *c < 0) {
            return Err(ModelError(format!("路由格下标必须非负：{cells:?}（变量 {variable}）")));
        }
        let mut seen = HashSet::new();
        for c in &cells {
            if !seen.insert(*c) {
                return Err(ModelError(format!("路由格下标重复：{cells:?}（变量 {variable}）")));
            }
        }
        Ok(Self { variable, cells })
    }
}

/// 原版全局变量受控写授权声明（ModuleDescriptor.kt:139）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteGrantDeclaration {
    pub name: String,
    /// false = INT，true = STR。
    pub is_str: bool,
}

impl WriteGrantDeclaration {
    pub fn new(name: impl Into<String>, is_str: bool) -> Result<Self, ModelError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(ModelError("write-grants 键不能为空".into()));
        }
        Ok(Self { name, is_str })
    }

    /// 授权键的大写归一（ModuleDescriptor.kt:148）。
    pub fn canonical_name(&self) -> String {
        NamePolicy::canonical(&self.name)
    }
}

// ===========================================================================
// 实体契约（entity/EntityContracts.kt:30-140）
// ===========================================================================

/// 组件字段类型（EntityContracts.kt:30）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComponentFieldType {
    Int,
    Str,
}

impl ComponentFieldType {
    pub fn wire_name(self) -> &'static str {
        match self {
            ComponentFieldType::Int => "INT",
            ComponentFieldType::Str => "STR",
        }
    }
    pub fn from_wire(name: &str) -> Option<Self> {
        Some(match name {
            "INT" => ComponentFieldType::Int,
            "STR" => ComponentFieldType::Str,
            _ => return None,
        })
    }
}

/// 组件字段声明（EntityContracts.kt:46）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentFieldSpec {
    pub name: String,
    pub r#type: ComponentFieldType,
    pub is_entity_ref: bool,
}

impl ComponentFieldSpec {
    pub fn new(
        name: impl Into<String>,
        r#type: ComponentFieldType,
        is_entity_ref: bool,
    ) -> Result<Self, ModelError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(ModelError("组件字段名不能为空".into()));
        }
        if is_entity_ref && r#type != ComponentFieldType::Int {
            return Err(ModelError(format!("entity-ref 字段必须是整型: {name}")));
        }
        Ok(Self { name, r#type, is_entity_ref })
    }
}

/// 组件 Schema 声明（EntityContracts.kt:66）。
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
    ) -> Result<Self, ModelError> {
        let package_id = package_id.into();
        let name = name.into();
        if package_id.trim().is_empty() {
            return Err(ModelError("packageId 不能为空".into()));
        }
        if name.trim().is_empty() {
            return Err(ModelError("组件名不能为空".into()));
        }
        let mut seen = HashSet::new();
        for f in &fields {
            if !seen.insert(NamePolicy::canonical(&f.name)) {
                return Err(ModelError(format!("组件字段重名: {}", f.name)));
            }
        }
        Ok(Self { package_id, name, fields })
    }

    /// entity-ref 字段名归一集合（EntityContracts.kt:81）。
    pub fn normalized_entity_ref_field_keys(&self) -> HashSet<String> {
        self.fields
            .iter()
            .filter(|f| f.is_entity_ref)
            .map(|f| NamePolicy::canonical(&f.name))
            .collect()
    }
}

/// 实体原型声明（EntityContracts.kt:94）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityArchetype {
    pub name: String,
    pub components: Vec<String>,
}

impl EntityArchetype {
    pub fn new(name: impl Into<String>, components: Vec<String>) -> Result<Self, ModelError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(ModelError("原型名不能为空".into()));
        }
        let mut seen = HashSet::new();
        for c in &components {
            if c.trim().is_empty() {
                return Err(ModelError(format!("原型 {name} 的组件名不能为空")));
            }
            if !seen.insert(NamePolicy::canonical(c)) {
                return Err(ModelError(format!("原型 {name} 的组件重复: {c}")));
            }
        }
        Ok(Self { name, components })
    }
}

/// 关系类型声明（EntityContracts.kt:120）。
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
    pub fn new(
        name: impl Into<String>,
        directed: bool,
        dedupe_edges: bool,
        cascade_on_destroy: bool,
        auto_inverse: bool,
        inverse_name: Option<String>,
    ) -> Result<Self, ModelError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(ModelError("关系类型名不能为空".into()));
        }
        if auto_inverse {
            if !directed {
                return Err(ModelError(format!("无向关系 {name} 不需要自动反向边（两个方向本就是同一条边）")));
            }
            let inv = inverse_name.as_deref().unwrap_or("");
            if inv.trim().is_empty() {
                return Err(ModelError(format!("autoInverse 的关系 {name} 必须声明 inverseName")));
            }
            if NamePolicy::canonical(inv) == NamePolicy::canonical(&name) {
                return Err(ModelError(format!("关系 {name} 的 inverseName 不能与自身同名")));
            }
        } else if inverse_name.is_some() {
            return Err(ModelError(format!("未启用 autoInverse 的关系 {name} 不应声明 inverseName")));
        }
        Ok(Self { name, directed, dedupe_edges, cascade_on_destroy, auto_inverse, inverse_name })
    }
}

/// 原生角色槽注水/脱水域声明（RealCharaSlotProjector.kt:16）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeCharaField {
    pub variable: String,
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
    ) -> Result<Self, ModelError> {
        let variable = variable.into();
        let field = field.into();
        if variable.trim().is_empty() {
            return Err(ModelError("域声明的变量名不能为空".into()));
        }
        if field.trim().is_empty() {
            return Err(ModelError("域声明的组件字段名不能为空".into()));
        }
        Ok(Self { variable, indices, field, is_str })
    }
}

// ===========================================================================
// DimSpec（vars/UserVariables.kt:43-109）
// ===========================================================================

/// `#DIM` / `#DIMS` 声明解析结果（ManifestCodec 全局/私有 dims 段载荷）。
#[derive(Debug, Clone)]
pub struct DimSpec {
    pub name: String,
    pub is_str: bool,
    pub dims: Vec<i32>,
    pub is_const: bool,
    pub is_ref: bool,
    pub is_global: bool,
    pub is_savedata: bool,
    pub is_chara_data: bool,
    pub is_static: bool,
    pub is_private: bool,
    pub defaults_int: Option<Vec<i64>>,
    pub defaults_str: Option<Vec<String>>,
    pub defaults_float: Option<f64>,
    pub is_float: bool,
}

impl DimSpec {
    /// 最小构造（其余字段取 Kotlin 缺省）；线格式解码走全字段结构体字面量。
    pub fn new(name: impl Into<String>, is_str: bool, dims: Vec<i32>) -> Self {
        Self {
            name: name.into(),
            is_str,
            dims,
            is_const: false,
            is_ref: false,
            is_global: false,
            is_savedata: false,
            is_chara_data: false,
            is_static: true,
            is_private: false,
            defaults_int: None,
            defaults_str: None,
            defaults_float: None,
            is_float: false,
        }
    }
}

// 线格式是 f64 位模式原样十六进制；解码可产生 NaN/Inf。为避免 f64 `==` 的 NaN 不自反
// 违反 Eq 契约，PartialEq 对浮点采用位相等（NaN 亦自反）；其余字段逐项比较。
impl PartialEq for DimSpec {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.is_str == other.is_str
            && self.dims == other.dims
            && self.is_const == other.is_const
            && self.is_ref == other.is_ref
            && self.is_global == other.is_global
            && self.is_savedata == other.is_savedata
            && self.is_chara_data == other.is_chara_data
            && self.is_static == other.is_static
            && self.is_private == other.is_private
            && self.defaults_int == other.defaults_int
            && self.defaults_str == other.defaults_str
            && self.defaults_float.map(f64::to_bits) == other.defaults_float.map(f64::to_bits)
            && self.is_float == other.is_float
    }
}

impl Eq for DimSpec {}

#[cfg(test)]
mod dim_eq_tests {
    use super::DimSpec;

    #[test]
    fn non_finite_float_equality_is_reflexive_and_bit_exact() {
        let mut a = DimSpec::new("x", false, vec![1]);
        a.defaults_float = Some(f64::NAN);
        let mut b = a.clone();
        assert_eq!(a, b);
        b.defaults_float = Some(f64::INFINITY);
        assert_ne!(a, b);
        assert_eq!(a, a.clone());
    }
}

// ===========================================================================
// 扩展声明（commonMain ExtensionDeclarations.kt）
// ===========================================================================

/// 引擎侧 hook 相位（ExtensionDeclarations.kt:12）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookPhase {
    Prefix,
    Postfix,
}
impl HookPhase {
    pub fn wire_name(self) -> &'static str {
        match self {
            HookPhase::Prefix => "PREFIX",
            HookPhase::Postfix => "POSTFIX",
        }
    }
    pub fn from_wire(name: &str) -> Option<Self> {
        Some(match name {
            "PREFIX" => HookPhase::Prefix,
            "POSTFIX" => HookPhase::Postfix,
            _ => return None,
        })
    }
}

/// 引擎侧交互阶段（ExtensionDeclarations.kt:15）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractionPhase {
    Precondition,
    Pre,
    Main,
    Post,
    Settlement,
}
impl InteractionPhase {
    pub fn wire_name(self) -> &'static str {
        match self {
            InteractionPhase::Precondition => "PRECONDITION",
            InteractionPhase::Pre => "PRE",
            InteractionPhase::Main => "MAIN",
            InteractionPhase::Post => "POST",
            InteractionPhase::Settlement => "SETTLEMENT",
        }
    }
    pub fn from_wire(name: &str) -> Option<Self> {
        Some(match name {
            "PRECONDITION" => InteractionPhase::Precondition,
            "PRE" => InteractionPhase::Pre,
            "MAIN" => InteractionPhase::Main,
            "POST" => InteractionPhase::Post,
            "SETTLEMENT" => InteractionPhase::Settlement,
            _ => return None,
        })
    }
}

/// 引擎固定相位名（ExtensionDeclarations.kt:22-30）。
pub struct BuiltinPhases;
impl BuiltinPhases {
    pub const DAY_START: &'static str = "DAY_START";
    pub const DAY_END: &'static str = "DAY_END";
    pub const ACTION: &'static str = "ACTION";

    pub fn all() -> HashSet<String> {
        [Self::DAY_START, Self::DAY_END, Self::ACTION].iter().map(|s| s.to_string()).collect()
    }

    pub fn canonical(name: &str) -> String {
        NamePolicy::canonical(name)
    }
}

/// 函数 hook 槽声明（ExtensionDeclarations.kt:50）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookDeclaration {
    pub target_key: String,
    pub phase: HookPhase,
    pub priority: i32,
    pub may_mutate_args: bool,
    pub may_mutate_return: bool,
    pub run_on_failure: bool,
    pub continue_on_handler_failure: bool,
    pub min_matches: i32,
    pub allow_empty: bool,
}

impl HookDeclaration {
    /// 构造并校验（ExtensionDeclarations.kt:61-67）。
    /// 注意：`continue_on_handler_failure` 不进 manifest 线格式，缺省 true。
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        target_key: impl Into<String>,
        phase: HookPhase,
        priority: i32,
        may_mutate_args: bool,
        may_mutate_return: bool,
        run_on_failure: bool,
        min_matches: i32,
        allow_empty: bool,
    ) -> Result<Self, ModelError> {
        let target_key = target_key.into();
        if target_key.trim().is_empty() {
            return Err(ModelError("hook 目标函数键不能为空".into()));
        }
        if priority < 0 {
            return Err(ModelError(format!("hook priority 不能为负：{priority}")));
        }
        if min_matches < 0 {
            return Err(ModelError(format!("hook minMatches 不能为负：{min_matches}")));
        }
        if min_matches == 0 && !allow_empty {
            return Err(ModelError("minMatches=0 必须显式 allowEmpty=true".into()));
        }
        if allow_empty && min_matches > 0 {
            return Err(ModelError("allowEmpty=true 与 minMatches>0 互斥".into()));
        }
        Ok(Self {
            target_key,
            phase,
            priority,
            may_mutate_args,
            may_mutate_return,
            run_on_failure,
            continue_on_handler_failure: true,
            min_matches,
            allow_empty,
        })
    }

    /// 目标函数键归一（ExtensionDeclarations.kt:69）。
    pub fn normalized_target_key(&self) -> String {
        NamePolicy::canonical(&self.target_key)
    }
}

/// 交互阶段钩子声明（ExtensionDeclarations.kt:73）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InteractionHookDeclaration {
    pub phase: InteractionPhase,
    pub priority: i32,
}

impl InteractionHookDeclaration {
    pub fn new(phase: InteractionPhase, priority: i32) -> Result<Self, ModelError> {
        if priority < 0 {
            return Err(ModelError(format!("interaction hook priority 不能为负：{priority}")));
        }
        Ok(Self { phase, priority })
    }
}

/// 自定义游戏相位声明（ExtensionDeclarations.kt:83）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseDeclaration {
    pub name: String,
    pub priority: i32,
}

impl PhaseDeclaration {
    pub fn new(name: impl Into<String>, priority: i32) -> Result<Self, ModelError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(ModelError("相位名不能为空".into()));
        }
        if priority < 0 {
            return Err(ModelError(format!("相位 priority 不能为负：{priority}")));
        }
        Ok(Self { name, priority })
    }

    pub fn normalized_name(&self) -> String {
        BuiltinPhases::canonical(&self.name)
    }
}

/// 定时/周期任务槽声明（ExtensionDeclarations.kt:99）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobDeclaration {
    pub job_id: String,
    pub phase: String,
    pub first_day: i64,
    pub every_days: Option<i64>,
    pub priority: i32,
}

impl JobDeclaration {
    pub fn new(
        job_id: impl Into<String>,
        phase: impl Into<String>,
        first_day: i64,
        every_days: Option<i64>,
        priority: i32,
    ) -> Result<Self, ModelError> {
        let job_id = job_id.into();
        let phase = phase.into();
        if job_id.trim().is_empty() {
            return Err(ModelError("jobId 不能为空".into()));
        }
        if phase.trim().is_empty() {
            return Err(ModelError("任务相位不能为空".into()));
        }
        if first_day < 0 {
            return Err(ModelError(format!("firstDay 不能为负：{first_day}")));
        }
        if let Some(d) = every_days {
            if d <= 0 {
                return Err(ModelError(format!("everyDays 必须为正（null = 一次性）：{d}")));
            }
        }
        if priority < 0 {
            return Err(ModelError(format!("任务 priority 不能为负：{priority}")));
        }
        Ok(Self { job_id, phase, first_day, every_days, priority })
    }

    pub fn normalized_phase(&self) -> String {
        BuiltinPhases::canonical(&self.phase)
    }
}

/// 动态任务实例的补算策略（ExtensionDeclarations.kt:118）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobCatchUp {
    MissOnce,
    MissSkip,
    Replay,
}
impl JobCatchUp {
    pub fn wire_name(self) -> &'static str {
        match self {
            JobCatchUp::MissOnce => "MISS_ONCE",
            JobCatchUp::MissSkip => "MISS_SKIP",
            JobCatchUp::Replay => "REPLAY",
        }
    }
    pub fn from_wire(name: &str) -> Option<Self> {
        Some(match name {
            "MISS_ONCE" => JobCatchUp::MissOnce,
            "MISS_SKIP" => JobCatchUp::MissSkip,
            "REPLAY" => JobCatchUp::Replay,
            _ => return None,
        })
    }
}

/// 动态任务模板声明（ExtensionDeclarations.kt:136）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobTemplateDeclaration {
    pub template_key: String,
    pub phase: String,
    pub priority: i32,
    pub catch_up: JobCatchUp,
    pub max_catch_up: Option<i64>,
}

impl JobTemplateDeclaration {
    pub fn new(
        template_key: impl Into<String>,
        phase: impl Into<String>,
        priority: i32,
        catch_up: JobCatchUp,
        max_catch_up: Option<i64>,
    ) -> Result<Self, ModelError> {
        let template_key = template_key.into();
        let phase = phase.into();
        if template_key.trim().is_empty() {
            return Err(ModelError("任务模板键不能为空".into()));
        }
        if phase.trim().is_empty() {
            return Err(ModelError("任务模板相位不能为空".into()));
        }
        if priority < 0 {
            return Err(ModelError(format!("任务模板 priority 不能为负：{priority}")));
        }
        let replay_paired = (catch_up == JobCatchUp::Replay) == max_catch_up.is_some();
        if !replay_paired {
            return Err(ModelError(if catch_up == JobCatchUp::Replay {
                "REPLAY 必须声明 maxCatchUp（正数上限）".to_string()
            } else {
                format!("非 REPLAY 不得声明 maxCatchUp：{max_catch_up:?}")
            }));
        }
        if let Some(m) = max_catch_up {
            if m <= 0 {
                return Err(ModelError(format!("maxCatchUp 必须为正：{m}")));
            }
        }
        Ok(Self { template_key, phase, priority, catch_up, max_catch_up })
    }

    pub fn normalized_phase(&self) -> String {
        BuiltinPhases::canonical(&self.phase)
    }
}

/// 带包身份的动态任务模板（ExtensionDeclarations.kt:167）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredJobTemplate {
    pub package_id: String,
    pub declaration: JobTemplateDeclaration,
}

impl DeclaredJobTemplate {
    pub fn new(package_id: impl Into<String>, declaration: JobTemplateDeclaration) -> Result<Self, ModelError> {
        let package_id = package_id.into();
        if package_id.trim().is_empty() {
            return Err(ModelError("任务模板 packageId 不能为空".into()));
        }
        Ok(Self { package_id, declaration })
    }
}

// ===========================================================================
// EntityRef（EntityRefDeclaration.kt）
// ===========================================================================

/// Manifest entity-ref 变量槽的持久化作用域（EntityRefDeclaration.kt:4）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntityRefScope {
    Normal,
    Global,
    Chara,
}

/// freeze 裁决后的持久实体引用槽（EntityRefDeclaration.kt:7）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredEntityRef {
    pub package_id: String,
    pub key: String,
    pub scope: EntityRefScope,
}

// ===========================================================================
// requires 版本约束（ModuleDescriptor.kt:395-458, 475-482）
// ===========================================================================

/// requires 条目的解析结果（ModuleDescriptor.kt:475）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequiresConstraint {
    /// 依赖目标包 ID（`@` 前段；不归一大小写）。
    pub package_id: String,
    /// 区间下端段值；None = 裸包名无约束。
    pub min_segments: Option<Vec<i64>>,
    /// 区间上端段值；min_segments 非 None 时必非 None。
    pub max_segments: Option<Vec<i64>>,
}

// ===========================================================================
// ModuleDescriptor（ModuleDescriptor.kt:199-460）
// ===========================================================================

/// 位置无关模块描述符（Manifest 核心字段，ModuleDescriptor.kt:199）。
///
/// 所有字段公开；构造后调 [`ModuleDescriptor::validate`] 做跨字段不变量校验
/// （codec 解码与外部装配均走这一道）。嵌套声明类型自带 `new` 构造期校验。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModuleDescriptor {
    pub package_id: String,
    pub version: String,
    pub requires: Vec<String>,
    pub load_after: Vec<String>,
    pub external_calls: Vec<String>,
    pub override_functions: HashSet<String>,
    pub global_dims: Vec<DimSpec>,
    pub private_dims: HashMap<String, Vec<DimSpec>>,
    pub csv_patches: Vec<CsvKeywordPatch>,
    pub csv_value_patches: Vec<CsvValuePatch>,
    pub entity_refs: HashSet<String>,
    pub component_schemas: Vec<ComponentSchema>,
    pub entity_archetypes: Vec<EntityArchetype>,
    pub relationship_schemas: Vec<RelationshipSchema>,
    pub hook_declarations: Vec<HookDeclaration>,
    pub interaction_hook_declarations: Vec<InteractionHookDeclaration>,
    pub phase_declarations: Vec<PhaseDeclaration>,
    pub job_declarations: Vec<JobDeclaration>,
    pub job_template_declarations: Vec<JobTemplateDeclaration>,
    pub exported_macros: HashMap<String, String>,
    pub artifact_sha256: String,
    pub chara_routes: Vec<CharaRouteDeclaration>,
    pub display_name: String,
    pub author: String,
    pub description: String,
    pub settings: Vec<SettingDeclaration>,
    pub min_api: i32,
    pub declaration_positions: HashMap<String, String>,
    pub write_grants: Vec<WriteGrantDeclaration>,
    pub screen_manifest: Option<ScreenManifestRef>,
    pub character_write_grants: Vec<WriteGrantDeclaration>,
    pub array_write_grants: Vec<WriteGrantDeclaration>,
}

impl ModuleDescriptor {
    /// 跨字段构造期不变量（ModuleDescriptor.kt:342-363）。
    pub fn validate(&self) -> Result<(), ModelError> {
        if self.package_id.is_empty() {
            return Err(ModelError("packageId 不能为空".into()));
        }
        if self.min_api < 0 {
            return Err(ModelError(format!("min-api 不能为负：{}（0 = 不设闸）", self.min_api)));
        }
        for entry in &self.requires {
            Self::parse_requires_constraint(entry)?;
        }
        let mut setting_keys = HashSet::new();
        for s in &self.settings {
            if !setting_keys.insert(s.key().to_string()) {
                return Err(ModelError(format!(
                    "settings 段设置项键在本包内必须唯一：{:?}",
                    self.settings.iter().map(|s| s.key()).collect::<Vec<_>>()
                )));
            }
        }
        Self::check_grant_unique("write-grants", &self.write_grants)?;
        Self::check_grant_unique("character-write-grants", &self.character_write_grants)?;
        Self::check_grant_unique("array-write-grants", &self.array_write_grants)?;
        if let Some(sm) = &self.screen_manifest {
            let expected = format!("{}.screens", self.package_id);
            if sm.file_name != expected {
                return Err(ModelError(format!(
                    "screens 侧车文件名必须等于包名加 .screens：{}（packageId={}）",
                    sm.file_name, self.package_id
                )));
            }
        }
        Ok(())
    }

    fn check_grant_unique(section: &str, grants: &[WriteGrantDeclaration]) -> Result<(), ModelError> {
        let mut seen = HashSet::new();
        for g in grants {
            let key = g.canonical_name();
            if !seen.insert(key) {
                return Err(ModelError(format!(
                    "{section} 键在本包内必须唯一（大写归一后判）：{:?}",
                    grants.iter().map(|g| &g.name).collect::<Vec<_>>()
                )));
            }
        }
        Ok(())
    }

    /// 覆盖声明键归一（ModuleDescriptor.kt:366）。
    pub fn normalized_override_keys(&self) -> HashSet<String> {
        self.override_functions.iter().map(|s| NamePolicy::canonical(s)).collect()
    }

    /// entity-ref 声明键归一（ModuleDescriptor.kt:370）。
    pub fn normalized_entity_ref_keys(&self) -> HashSet<String> {
        self.entity_refs.iter().map(|s| NamePolicy::canonical(s)).collect()
    }

    /// 某函数键是否显式声明了覆盖（ModuleDescriptor.kt:374）。
    pub fn policy_for(&self, function_key: &str) -> OverridePolicy {
        let wanted = NamePolicy::canonical(function_key);
        if self
            .override_functions
            .iter()
            .any(|declared| NamePolicy::canonical(declared) == wanted)
        {
            OverridePolicy::Overwrite
        } else {
            OverridePolicy::Forbid
        }
    }

    /// requires 条目解析（ModuleDescriptor.kt:395-421，单一语法权威）。
    pub fn parse_requires_constraint(entry: &str) -> Result<RequiresConstraint, ModelError> {
        let Some(at) = entry.find('@') else {
            return Ok(RequiresConstraint { package_id: entry.to_string(), min_segments: None, max_segments: None });
        };
        let package_id = &entry[..at];
        let body = &entry[at + 1..];
        if package_id.is_empty() {
            return Err(ModelError(format!("requires 约束条目缺包名：「{entry}」")));
        }
        if body.len() < 2 || !body.starts_with('[') || !body.ends_with(']') {
            return Err(ModelError(format!("requires 约束条目的区间必须形如 [min,max]：「{entry}」")));
        }
        let inner = &body[1..body.len() - 1];
        let Some(comma) = inner.find(',') else {
            return Err(ModelError(format!("requires 约束条目的区间缺逗号：「{entry}」")));
        };
        let min_raw = &inner[..comma];
        let max_raw = &inner[comma + 1..];
        let min_segments = Self::parse_version_segments(min_raw).ok_or_else(|| {
            ModelError(format!("requires 约束下端不是合法点分段版本：「{min_raw}」（原条目「{entry}」）"))
        })?;
        let max_segments = Self::parse_version_segments(max_raw).ok_or_else(|| {
            ModelError(format!("requires 约束上端不是合法点分段版本：「{max_raw}」（原条目「{entry}」）"))
        })?;
        if Self::compare_version_segments(&min_segments, &max_segments) > 0 {
            return Err(ModelError(format!(
                "requires 约束区间下端大于上端：「{min_raw}」>「{max_raw}」（原条目「{entry}」）"
            )));
        }
        Ok(RequiresConstraint { package_id: package_id.to_string(), min_segments: Some(min_segments), max_segments: Some(max_segments) })
    }

    /// 点分段版本串解析（ModuleDescriptor.kt:432-437）；空串/非法返回 None。
    pub fn parse_version_segments(version: &str) -> Option<Vec<i64>> {
        if version.is_empty() {
            return None;
        }
        let mut out = Vec::new();
        for segment in version.split('.') {
            if segment.is_empty() {
                return None;
            }
            let value = version_segment_value(segment)?;
            out.push(value);
        }
        if out.is_empty() {
            return None;
        }
        Some(out)
    }

    /// 点分段全数值比较（缺段补 0，ModuleDescriptor.kt:451-458）。
    pub fn compare_version_segments(a: &[i64], b: &[i64]) -> i32 {
        let n = a.len().max(b.len());
        for i in 0..n {
            let left = a.get(i).copied().unwrap_or(0);
            let right = b.get(i).copied().unwrap_or(0);
            if left != right {
                return if left < right { -1 } else { 1 };
            }
        }
        0
    }
}

/// 单段版本数值：全数字、禁前导零（单 0 合法）、i64 域（ModuleDescriptor.kt:440-445）。
fn version_segment_value(segment: &str) -> Option<i64> {
    if !segment.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if segment.len() > 1 && segment.starts_with('0') {
        return None;
    }
    segment.parse::<i64>().ok()
}
