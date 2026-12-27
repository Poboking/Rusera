//! rusera-vm-config：ERB 可见的配置模型（WAVE2 清单 C2 的 config 落点）。
//!
//! Rust 移植自 Kotlin `core-vm` `com.rusera.port.core.config`（`ConfigKey.kt` →
//! [`key`]、`ConfigValue.kt` → [`value`]、`ConfigSpec.kt` → [`spec`]、`ConfigItem.kt` →
//! [`item`]、`ConfigStore.kt` → [`store`]、`ConfigOverlay.kt` → [`overlay`]、
//! `EmueraConfigParser.kt` → [`parser`]、`EmueraConfigWriter.kt` → [`writer`]、
//! `EffectiveConfig.kt` → [`effective`]）。
//!
//! - 跨语言表（键名/码、规格表、枚举常量、热更键）来自 Kotlin 活注册表导出
//!   `tools/kernel-oracle/gen/config/*.tsv`（生成器 `gen_config_vectors.py`），不手抄。
//! - 核心经 [`config_io::ConfigFsPort`] 注入读写与平台默认；`std_fs` 仅为未迁移调用方的
//!   兼容适配，平台专属缺省亦由调用方提供。设置模型纯裁决在 [`settings`] 与
//!   [`settings_model`]，JSON 开关与作用域变量裁决分别在 [`json_setting`] /
//!   [`scoped_variable`]。
//! - 仍不在本 crate：Kotlin UI 页绘制、`ConfigPageLabels` 文案渲染与平台壳默认装配；宿主读字节后
//!   可调 [`EmueraConfigParser::read_config_lines_from_bytes`] 与各 `load_*`，或直接用设置会话。
//! - `ConfigApplyMode` / `HOT_KEYS` 是热更裁决纯数据（`SettingsModel.kt:56-152`），与实际 UI 控件分离。

pub mod effective;
pub mod config_io;
pub mod item;
pub mod json_setting;
pub mod key;
pub mod overlay;
pub mod parser;
pub mod source;
pub mod spec;
pub mod scoped_variable;
pub mod store;
pub mod settings_model;
pub mod std_fs;
pub mod text;
pub mod value;
pub mod writer;

// RA-1 rall-l5：设置面板的单一真相（快照派生 / 写回裁决 / 重置 / 保留式写回 / wire 编解码）。
pub mod settings;
pub mod settings_wire;

pub use effective::{
    ConfigApplyMode, ConfigClampKind, ConfigClampNotice, ConfigReloadResult, EffectiveConfig,
    MaxLogSetting, HOT_KEYS,
};
pub use item::{
    ConfigItem, ConfigParseException, ConfigTypeError, LangKey, TryParseOutcome,
};
pub use key::{ConfigKey, ALL_KEYS};
pub use overlay::ConfigOverlay;
pub use parser::{
    ConfigChainLayer, ConfigChainLoad, ConfigChainRole, ConfigChainSource, ConfigDebugLoad,
    ConfigFile, ConfigFileLoadResult, ConfigLayerPresence, ConfigLineRecord, ConfigLineStatus,
    ConfigReplaceLoad, ConfigWarning, EmueraConfigParser,
};
pub use source::LoadedEmueraConfig;
pub use spec::{ConfigGroup, ConfigSpec, ConfigSpecTable};
pub use store::ConfigStore;
pub use value::{
    ColorValue, ConfigEnumKind, ConfigValue, ConfigValueType, LanguageSetting,
};
pub use writer::{ConfigWriteError, EmueraConfigWriter, RawLine};
pub use scoped_variable::{
    is_scoped_var_decl, resolve_scoped_variable, ScopedResolution, ScopedUsage,
    SOURCE_CORPUS, SOURCE_DEFAULT, SOURCE_SETTING_JSON,
};
pub use json_setting::{JsonSetting, FILE_NAME as JSON_SETTING_FILE_NAME};
pub use settings_model::{
    SettingsConstraint, SettingsFixedCause, SettingsKind, SettingsRejectDetail,
    SettingsRejectReason, SettingsSaveImpact, SettingsSetResult, SettingsTextIssue,
};
pub use settings::{
    display as settings_display, game_pages, group_editable, group_file_name, page_of,
    SettingsEntryView, SettingsGroupView, SettingsLoadDiagnostics, SettingsNoticeView,
    SettingsResetOutcome, SettingsResetScope, SettingsSaveOutcome, SettingsSession, SettingsSnapshot,
    PAGE_ORDER,
};
