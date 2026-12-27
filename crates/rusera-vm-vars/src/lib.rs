//! 变量域残余服务：持久化域派生、Mod CSV 稳定身份键、`#DIM` 尺寸快照、Mod CSV 注入计划与装载上下文。
//!
//! 移植自 Kotlin `core/vars/`。纯域 crate，只复用 `rusera-vm-text` 的 UTF-16 列宽实现，
//! 无静态可变全局。
//!
//! 模块：
//! - [`persistence_domains`]：`PersistenceDomains.kt` 持久化域/载体路由 + `CsvIdentityKeys`
//!   稳定身份键（轮2）。
//! - [`dim_parser`]：`UserVariables.kt` 的 `#DIM` 声明头/关键字规则/字面量维度/下标展平（r11），
//!   可经 [`dim_fold`] 注入宏/常量/函数折叠配置与字面量初值。
//! - [`dim_fold`]：`DimParseConfig`/`DimFunctionFolder`/`eval_dim_expr` 装载期折叠接缝（r12）。
//! - [`dim_eval`]：维度/初值/插值唯一权威求值引擎（完整运算符、字面量缩放与字符串通道）。
//! - [`dim_var_sizes`]：`DimVarSizes.kt` 的 `ofRegistry` 纯投影与 `withUserDecls` 合并
//!   （`systemSnapshot` 的 CSV/registry 装载留 boot 接线）。
//! - [`mod_csv_plan`]：`ModCsvValues.kt` 变量域的 `ModCsvInjectionPlan`/`InjectedCell`/容量守卫/
//!   `shrink_dims`（值袋 `CsvValueSlot`/`ModCsvValueBag` 已在 `rusera-vm-save::mod_save`，不重复；
//!   采集器/恢复器深耦合 store，留接线）。
//! - [`mod_csv_load_context`]：`ModCsvLoadContext.kt` 的泛型上下文容器 + 容量按需推导纯核
//!   （`ManifestLoader`/`SystemLayout`/`VariableStore.aux` 装配留 patch+store+mod 装载波次）。

pub mod dim_fold;
pub mod dim_eval;
pub mod dim_parser;
pub mod dim_var_sizes;
pub mod mod_csv_load_context;
pub mod mod_csv_plan;
pub mod persistence_domains;

pub use persistence_domains::{
    CharIdentity, CsvIdentityKeys, CsvNo, CsvNoError, CsvNoErrorKind, EntityIdentity,
    EntityIdentityError, EntityIdentityErrorKind, ModCsvValueKey, ModCsvValueKeyError,
    ModCsvValueKeyErrorKind, PersistenceDomain, PersistenceDomains, PersistenceRoute, SaveCarrier,
    SaveOperation,
};
pub use dim_fold::{
    DefaultDimCellWidth, DimCellWidth, DimFoldArg, DimFunctionFolder, DimFunctionFolders,
    DimEvalError, DimParseConfig, DimValue, PureStaticDimFolder, eval_dim_expr, eval_dim_value,
    try_eval_dim_expr, try_eval_dim_string, try_eval_dim_value,
};
pub use dim_parser::{
    flatten_indices, parse_dim_declaration, parse_dim_declaration_with_config, parse_dim_line,
    parse_dim_line_with_config, DimErrorKind, DimParseError, DimSpec,
};
pub use dim_var_sizes::{DimSizeSnapshot, DimVarSizes, UserDimDecl};
pub use mod_csv_plan::{
    norm_name, shrink_dims, CsvVarStorage, DeclaredCsvKeyword, InjectedCell,
    ModCsvCapacityLimitException, ModCsvInjectionPlan, MAX_INJECTION_INCREMENT, MAX_TABLE_CAPACITY,
};
pub use mod_csv_load_context::{
    derive_capacities, max_explicit_indices, norm_table, sibling_table, supported_capacity_of,
    violation_of, ExplicitCsvPatch, ModCsvLoadContext, AUX_SLOT,
};
