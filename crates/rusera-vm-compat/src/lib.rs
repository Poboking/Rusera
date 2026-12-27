//! rusera-vm-compat：引擎兼容档案纯域层（Kotlin `core-vm/.../core/compat/` 移植）。
//!
//! 覆盖：
//! - [`family`]：`EngineFamily` 与三轴方言枚举（CompatFacets.kt）。
//! - [`sets`]：六家族函数/命令名集合（EngineProfileData.kt 机械抽取）。
//! - [`profile_data`]：家族分派、方言、关系关键字、目标档、语料身份表（EngineProfileData.kt）。
//! - [`corpora`]：语料身份最小门面（EngineProfileCorpora.kt）。
//! - [`native_plugins`]：原生插件账本与派生表（NativePluginData.kt）。
//!
//! 纯 JVM 语义层对应物：无 Android API、无静态可变全局（静态数据均为不可变 `&[&str]`/const）。

pub mod corpora;
pub mod family;
pub mod native_plugins;
pub mod profile_data;
pub mod sets;

pub use family::{
    EngineDialect, EngineFamily, NicknameKeywordPolicy, RelationMasternamePolicy,
    StringCompareDialect,
};
pub use native_plugins::{
    NativePluginConfigField, NativePluginDescriptor, PLUGINS, const_overrides_of,
    derived_erb_disable_rules, disable_rules_of, disabled_ids, disabled_ids_of, enabled_ids,
    enabled_ids_of, enabled_const_overrides,
};
pub use profile_data::{
    CORPORA, DEFAULT_TARGET_PROFILE_ID, RELATION_GATED_KEYWORDS, RELATION_ROUTED_KEYWORDS, TARGETS,
    CorpusSpec, TargetSpec, commands_of, corpus_keys, corpus_spec, dialect_of, functions_of,
};
// W28-L5r5：六家族函数/命令名集合原始表公共导出（sets.rs 机械抽取，供注册面/对拍直接引用，
// 不再经 profile_data 包装层间接取）。
pub use sets::{
    EM_EE_COMMANDS, EM_EE_FUNCTIONS, SNAKE_COMMANDS, SNAKE_FUNCTIONS, V24_COMMANDS, V24_FUNCTIONS,
};
