//! 设置面板的**单一真相**：快照派生 + 写回裁决 + 重置/保存会话。
//!
//! 对应 Kotlin `core-vm` 的 `config/SettingsModel.kt`（模型 + 校验链 + 脏标记 + 保留式写回）。
//! 与 `settings_model` 的分工：那边只放**纯类型**（Kind/Constraint/Reject/Result/Impact），
//! 这里放**依赖 `ConfigStore` 的裁决**（条目视图、约束现算、`set` 的校验梯、重置、写盘）。
//!
//! 契约（RA-1 rall-l5，lead 口径）：UI 层只认本模块导出的展示视图，不认内核类型；
//! 视图**不带文案** —— 页面文案/条目本地化文案仍由 Kotlin 三语表按 key 索引（AGENTS §6）。
//!
//! 锚：
//! - `SettingsModel.kt:488-507`（`set` 校验梯入口）、`:767-863`（逐类型解析）、`:870-884`（区间文案）
//! - `SettingsModel.kt:704-755`（`entryFor` / 生效值 / 约束现算）
//! - `SettingsModel.kt:128-151`（热更键与分桶）、`:648-698`（改过的键 / 热更推送）
//! - `SettingsModel.kt:921-932`（组 → 原版文件名）
//! - `app/.../SettingsActivity.kt:8450-8612`（`GAME` 页划分与未登记键落 OTHER）、`:8622-8632`（`display` 口径）
//! - `platform-common/.../config/SettingsStore.kt:73-121`（读盘/合并写回的口径，本模块与之对齐）

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::config_io::ConfigFsPort;
use crate::effective::{ConfigApplyMode, ConfigClampKind, EffectiveConfig};
use crate::item::{parse_color_triple, LangKey};
use crate::key::{ConfigKey, ALL_KEYS};
use crate::parser::{ConfigFile, EmueraConfigParser};
use crate::spec::{ConfigGroup, ConfigSpec, ConfigSpecTable};
use crate::store::ConfigStore;
use crate::text::trim_kotlin;
use crate::value::{
    parse_bool_literal, parse_enum_constant, parse_int_strictly, parse_long_strictly, ConfigValue,
    ConfigValueType,
};
use crate::settings_model::{
    SettingsConstraint, SettingsFixedCause, SettingsKind, SettingsRejectDetail,
    SettingsSaveImpact, SettingsSetResult, SettingsTextIssue,
};
#[cfg(test)]
use crate::settings_model::SettingsRejectReason;
use crate::writer::EmueraConfigWriter;

/// 读盘诊断：`fileExists` / 解析中止行 / 丢弃行数 / 告警条数与首条正文。
///
/// 载荷形状对齐 `SettingsStore.kt:27-38` 的 `SettingsLoadResult`（原版读配置只发 level-1 告警、
/// 中止该文件剩余行后照常 `SetConfig`，spec: `ConfigData.cs:579-586`）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsLoadDiagnostics {
    /// 读之前 `emuera.config` 是否存在（缺文件按缺省跑，spec: `ConfigData.cs:496-508`）。
    pub file_exists: bool,
    /// 首个抛错行号；`None` = 没中止。
    pub aborted_at_line: Option<i32>,
    /// 因中止被丢弃的行数。
    pub dropped_lines: usize,
    /// 告警条数（原版 `ParserMediator.ConfigWarn` 的形状）。
    pub warning_count: usize,
    /// 首条告警正文的稳定键（ASCII；内核不内嵌玩家文案）。由壳层按语言渲染。
    pub first_warning: String,
    /// 首条解析告警的结构化键，与 `first_warning` 是同一事实。
    pub first_warning_key: Option<LangKey>,
    /// 读盘/解码失败（非法 UTF-8 等）；此时 store 保持缺省值。
    pub error: Option<String>,
}

/// 一个键在「恢复默认」里的归属。
///
/// 判据是 C# 的**数组归属**而不是键名：`configArray`（GAME）可写回、可由出厂 `emuera.config`
/// 复原；`debug.config` / `_Replace.csv` 两组在原版没有写回入口（spec: `ConfigData.cs:430`
/// 只遍历 `configArray`，`:152-174` 与 `Process.cs:240-246` 各自独立读取），故不可重置。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsResetScope {
    /// 出厂组：`GAME`，重置目标 = 出厂 `emuera.config` 里的值，缺键回落 `ConfigSpec.defaultValue`
    /// （`FactoryConfigDefaults.kt:103-118` 的三层回落链；出厂资产由调用方以字节喂入）。
    Factory,
    /// 只读组：`DEBUG` / `REPLACE`，不参与任何写回或重置。
    None,
}

impl SettingsResetScope {
    pub fn code(self) -> u8 {
        match self {
            SettingsResetScope::Factory => 1,
            SettingsResetScope::None => 0,
        }
    }

    pub fn of(group: ConfigGroup) -> SettingsResetScope {
        match group {
            ConfigGroup::Game => SettingsResetScope::Factory,
            ConfigGroup::Debug | ConfigGroup::Replace => SettingsResetScope::None,
        }
    }
}

/// 设置页的页 id（与 app 的 `SettingsPage` 枚举成员名逐一对应；Rust 只给 id，不给页名文案）。
pub const PAGE_ORDER: [&str; 12] = [
    "ENV",
    "DISPLAY",
    "WINDOW",
    "FONT",
    "SYSTEM",
    "SYSTEM2",
    "COMPAT",
    "PARSING",
    "CLIPBOARD",
    "RIKAI",
    "ADVANCED",
    "OTHER",
];

/// `GAME` 组的页划分 —— 逐键照抄 `SettingsActivity.kt:8450-8593` 的 `GAME_PAGE_SPECS`
/// （页名与原版 `ConfigDialog` 分页一一对应，spec: `ConfigDialog.cs:489-627`；页内顺序 = 控件顺序）。
///
/// `WINDOW` 页在本移植里没有控件（窗口宽高是版面输入，不上设置页），故表里不出现；
/// 未登记的键由 [`page_of`] 落 `OTHER`（`SettingsActivity.kt:8596-8612` 同口径）。
const GAME_PAGES: [(&str, &[ConfigKey]); 10] = [
    ("ENV", &[
        ConfigKey::UseMouse,
        ConfigKey::UseMenu,
        ConfigKey::UseDebugCommand,
        ConfigKey::AllowMultipleInstances,
        ConfigKey::UseKeyMacro,
        ConfigKey::AutoSave,
        ConfigKey::UseSaveFolder,
        ConfigKey::EnglishConfigOutput,
        ConfigKey::MaxLog,
        ConfigKey::InfiniteLoopAlertTime,
        ConfigKey::SaveDataNos,
        ConfigKey::TextEditor,
        ConfigKey::EditorType,
        ConfigKey::EditorArgument,
        ConfigKey::Ctrl_Z_Enabled,
    ]),
    ("DISPLAY", &[
        ConfigKey::TextDrawingMode,
        ConfigKey::FPS,
        ConfigKey::PrintCPerLine,
        ConfigKey::PrintCLength,
        ConfigKey::ButtonWrap,
        ConfigKey::EmueraLang,
    ]),
    ("FONT", &[
        ConfigKey::BackColor,
        ConfigKey::ForeColor,
        ConfigKey::FocusColor,
        ConfigKey::LogColor,
        ConfigKey::FontName,
        ConfigKey::FontSize,
        ConfigKey::LineHeight,
    ]),
    ("SYSTEM", &[
        ConfigKey::IgnoreCase,
        ConfigKey::UseRenameFile,
        ConfigKey::UseReplaceFile,
        ConfigKey::SearchSubdirectory,
        ConfigKey::SortWithFilename,
        ConfigKey::AllowFunctionOverloading,
        ConfigKey::WarnFunctionOverloading,
        ConfigKey::WarnNormalFunctionOverloading,
        ConfigKey::SystemAllowFullSpace,
        ConfigKey::useLanguage,
    ]),
    ("SYSTEM2", &[
        ConfigKey::SystemIgnoreTripleSymbol,
        ConfigKey::SystemSaveInBinary,
        ConfigKey::ZipSaveData,
        ConfigKey::SystemNoTarget,
        ConfigKey::ForbidUpdateCheck,
        ConfigKey::UseERD,
        ConfigKey::VarsizeDimConfig,
        ConfigKey::ValidExtension,
        ConfigKey::ReplaceContinuationBR,
    ]),
    ("COMPAT", &[
        ConfigKey::CompatiErrorLine,
        ConfigKey::CompatiCALLNAME,
        ConfigKey::CompatiRAND,
        ConfigKey::TimesNotRigorousCalculation,
        ConfigKey::CompatiFunctionNoignoreCase,
        ConfigKey::CompatiCallEvent,
        ConfigKey::CompatiSPChara,
        ConfigKey::CompatiLinefeedAs1739,
        ConfigKey::CompatiFuncArgOptional,
        ConfigKey::CompatiFuncArgAutoConvert,
    ]),
    ("PARSING", &[
        ConfigKey::WarnBackCompatibility,
        ConfigKey::DisplayReport,
        ConfigKey::CheckDuplicateIdentifier,
        ConfigKey::ReduceArgumentOnLoad,
        ConfigKey::DisplayWarningLevel,
        ConfigKey::IgnoreUncalledFunction,
        ConfigKey::FunctionNotFoundWarning,
        ConfigKey::FunctionNotCalledWarning,
    ]),
    ("CLIPBOARD", &[
        ConfigKey::CBIgnoreTags,
        ConfigKey::CBReplaceTags,
        ConfigKey::CBNewLinesOnly,
        ConfigKey::CBClearBuffer,
        ConfigKey::CBTriggerLeftClick,
        ConfigKey::CBTriggerMiddleClick,
        ConfigKey::CBTriggerDoubleLeftClick,
        ConfigKey::CBTriggerAnyKeyWait,
        ConfigKey::CBTriggerInputWait,
        ConfigKey::CBMaxCB,
        ConfigKey::CBBufferSize,
        ConfigKey::CBScrollCount,
        ConfigKey::CBMinTimer,
    ]),
    ("RIKAI", &[
        ConfigKey::RikaiEnabled,
        ConfigKey::RikaiFilename,
        ConfigKey::RikaiColorBack,
        ConfigKey::RikaiColorText,
        ConfigKey::RikaiUseSeparateBoxes,
    ]),
    ("ADVANCED", &[
        ConfigKey::SkipFrame,
        ConfigKey::ChangeMasterNameIfDebug,
        ConfigKey::CompatiDRAWLINE,
        ConfigKey::AllowLongInputByMouse,
        ConfigKey::SystemIgnoreStringSet,
        ConfigKey::UseLazyLoading,
        ConfigKey::EmueraIcon,
        ConfigKey::CBUseClipboard,
        ConfigKey::LastKey,
    ]),
];

/// 键 → 页 id；`GAME` 组未登记的键落 `"OTHER"`（`SettingsActivity.kt:8596-8612`）。
pub fn page_of(key: ConfigKey) -> &'static str {
    for (page, keys) in GAME_PAGES.iter() {
        if keys.contains(&key) {
            return page;
        }
    }
    "OTHER"
}

/// `GAME` 页表的**单源顺序**：`(页 id, 该页按键表顺序的键)`；未登记键由调用方追加到 `OTHER`。
pub fn game_pages() -> &'static [(&'static str, &'static [ConfigKey])] {
    &GAME_PAGES
}

/// 组 → 原版读取它的文件（`SettingsModel.kt:928-932`，spec: `ConfigData.cs:33`/`:34`、`Process.cs:240-246`）。
pub fn group_file_name(group: ConfigGroup) -> &'static str {
    match group {
        ConfigGroup::Game => "emuera.config",
        ConfigGroup::Debug => "debug.config",
        ConfigGroup::Replace => "_Replace.csv",
    }
}

/// 组是否可编辑（`SettingsGroupView.editable`，`SettingsModel.kt:309`）：只有 `GAME` 组写回 `emuera.config`。
pub fn group_editable(group: ConfigGroup) -> bool {
    group == ConfigGroup::Game
}

/// 设置页一个条目的展示视图（`SettingsEntry` 的对等物，**无文案**）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsEntryView {
    /// 稳定 id = `ConfigKey` 成员名（`AConfigItem.Name`，spec: `AConfigItem.cs:21`）。
    pub key: &'static str,
    pub group: ConfigGroup,
    pub kind: SettingsKind,
    pub value_type: ConfigValueType,
    /// 条目现值写成文本（`display`，口径 `SettingsActivity.kt:8622-8632`）。
    pub value: String,
    /// `bool` 条目的勾选态（非 bool 条目恒 `false`）。
    pub value_is_true: bool,
    /// 缺省值文本（`ConfigSpec.defaultValue`，spec: `ConfigData.cs:45-174`）。
    pub default_value: String,
    /// 生效值文本（含 `Config.SetConfig` 的夹取/改写，spec: `Config.cs:296-486`）。
    pub effective_value: String,
    /// 现值与生效值分岔（UI 才需要提示，判据在 Rust 给）。
    pub effective_differs: bool,
    pub constraint: SettingsConstraint,
    /// 被 `fixed.config` 钉住；写入被忽略（spec: `ConfigItem.cs:20-27`）。
    pub fixed: bool,
    /// 改这个键要不要重开会话才生效（`ConfigApplyMode`，`SettingsModel.kt:137`）。
    pub needs_restart: bool,
    pub reset_scope: SettingsResetScope,
    /// 页 id（见 [`PAGE_ORDER`]；`GAME` 组才有意义，只读组给 `"OTHER"`）。
    pub page: &'static str,
}

/// 一个分组的展示视图（`SettingsGroupView` 的对等物）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsGroupView {
    pub group: ConfigGroup,
    /// 原版读取它的文件名（UI 头部「文件：…」）。
    pub file_name: &'static str,
    pub editable: bool,
    pub entries: Vec<SettingsEntryView>,
}

/// 一次夹取提示（`ConfigClampNotice` 的数据面）：只给种类与两端取值，文案由 Kotlin 三语表渲染。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsNoticeView {
    pub kind: ConfigClampKind,
    pub key: Option<&'static str>,
    pub requested: String,
    pub effective: String,
}

/// 设置面板的整幅快照（wire `SETTINGS_SNAPSHOT` 的业务面）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsSnapshot {
    pub diagnostics: SettingsLoadDiagnostics,
    /// `ConfigStore` 顺序 = `ConfigSpecTable.all` 拼接序（GAME→REPLACE→DEBUG，`SettingsModel.kt:397-413`）。
    pub entries: Vec<SettingsEntryView>,
    /// 组间序 = `setDefault()` 注册序 GAME→DEBUG→REPLACE（`SettingsModel.kt:421-431`）。
    pub groups: Vec<SettingsGroupView>,
    /// 生效面的三个存档开关与槽数（设置页导入/导出存档要用，`SettingsActivity.kt:1145-1151`）。
    pub save_data_nos: i32,
    pub system_save_in_binary: bool,
    pub zip_save_data: bool,
    pub use_save_folder: bool,
    pub english_config_output: bool,
    /// 夹取/改写提示（`EffectiveConfig.notices`）。
    pub notices: Vec<SettingsNoticeView>,
    /// 有未保存改动（相对 `mark_clean` 基线，`SettingsModel.kt:582-583`）。
    pub dirty: bool,
}

/// 重置结论：写入条数 + 被钉住条数（`FactoryConfigDefaults.Outcome`，`ResetPaths.kt:30-31`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SettingsResetOutcome {
    pub written: usize,
    pub pinned: usize,
    /// 赋值失败（缺项或平台/出厂缺省值类型与规格不符）；独立于「被 fixed 钉住」计数。
    pub failed: usize,
}

/// 写盘结论：是否写成功 + 本次改动按作用域分桶（`SettingsSaveImpact`）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsSaveOutcome {
    pub written: bool,
    pub impact: SettingsSaveImpact,
    pub error: Option<String>,
}

/// 设置会话：设置页打开期间的**那份可变配置**（读盘 → 改 → 写回 / 丢弃）。
///
/// 与 `SettingsActivity` 的生命周期对齐：每次打开设置页 `load` 一次，`save`/`discard` 后失效。
/// 状态挂在调用方（内核句柄）上，本类型自身不含全局可变状态（铁律 4）。
#[derive(Clone)]
pub struct SettingsSession {
    store: ConfigStore,
    baseline: BTreeMap<ConfigKey, ConfigValue>,
    /// 出厂 `emuera.config` 的目标值（只有 `GAME` 组键；缺键回落 spec 缺省）。
    factory: BTreeMap<ConfigKey, ConfigValue>,
    diagnostics: SettingsLoadDiagnostics,
    /// `emuera.config` 的绝对路径；`None` = 没有游戏根（写盘会失败）。
    path: Option<PathBuf>,
    file_name: String,
    io: Arc<dyn ConfigFsPort>,
    /// 平台出厂层由组合根注入，不再写死 Android 数值。
    platform_defaults: BTreeMap<ConfigKey, ConfigValue>,
}

impl std::fmt::Debug for SettingsSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SettingsSession")
            .field("path", &self.path)
            .field("file_name", &self.file_name)
            .field("diagnostics", &self.diagnostics)
            .finish_non_exhaustive()
    }
}

/// 配置值 → 文本（写进 `emuera.config` 的形态，`SettingsActivity.kt:8622-8632` 逐分支对齐）。
pub fn display(value: &ConfigValue) -> String {
    value.to_config_text()
}

/// `bool` 条目的勾选态（非 bool 值恒 `false`）。
fn value_is_true(value: &ConfigValue) -> bool {
    matches!(value, ConfigValue::Bool(true))
}

impl SettingsSession {
    /// 从游戏根读 `emuera.config` 并建会话。
    ///
    /// `game_root` 是 `ERB` 的上一级目录（spec: `ConfigData.cs:33` 的 `Program.ExeDir` 口径）。
    /// 缺文件 ⇒ `file_exists = false`、store 全缺省（原版「没有 emuera.config 就按缺省跑」，
    /// spec: `ConfigData.cs:491-508`）；解码失败 ⇒ `diagnostics.error` 非空、store 仍全缺省。
    ///
    /// `factory_config` 是随包出厂 `emuera.config` 的**原始字节**（APK assets 那份）：只解析、
    /// 不落盘；只有 `GAME` 组键进目标表，缺键由 [`Self::reset`] 回落 `ConfigSpec.defaultValue`
    /// （`FactoryConfigDefaults.kt:103-118` 的三层回落链）。
    #[cfg(test)]
    pub fn load(game_root: Option<&Path>, factory_config: Option<&[u8]>) -> SettingsSession {
        Self::load_with_ports(
            game_root,
            factory_config,
            Arc::new(crate::std_fs::StdConfigFs),
            legacy_android_defaults(),
        )
    }

    /// 端口注入版本：文件系统与平台默认均来自组合根。
    pub fn load_with_ports(
        game_root: Option<&Path>,
        factory_config: Option<&[u8]>,
        fs: Arc<dyn ConfigFsPort>,
        platform_defaults: BTreeMap<ConfigKey, ConfigValue>,
    ) -> SettingsSession {
        let mut store = ConfigStore::new();
        let mut diagnostics = SettingsLoadDiagnostics::default();
        let path = game_root.map(|root| root.join(group_file_name(ConfigGroup::Game)));
        if let Some(root) = game_root {
            // 读取顺序与装载链同源：default（CsvDir）→ emuera（ExeDir）→ fixed（CsvDir，钉住条目）。
            // 原版 spec: ConfigData.cs:481-493；Kotlin 侧同一顺序见 platform-common
            // ConfigFileStore.loadChain 与 RuntimeBoot 的 config_overrides 来源。
            let chain = read_chain_with(root, fs.as_ref());
            if let Some(err) = &chain.error {
                diagnostics.error = Some(err.clone());
            }
            if !chain.errors.is_empty() {
                let joined = chain.errors.join("; ");
                diagnostics.error = Some(match diagnostics.error.take() {
                    Some(prev) if !prev.is_empty() => format!("{prev}; {joined}"),
                    _ => joined,
                });
            }
            diagnostics.file_exists = chain.emuera_present;
            let results = EmueraConfigParser::load_game_chain(
                &mut store,
                chain.default_file.as_ref(),
                chain.emuera_file.as_ref(),
                chain.fixed_file.as_ref(),
                false,
            );
            // 诊断段只报「玩家那份」（emuera 层）的读盘结论：原版设置页读的就是它
            // （SettingsStore.load 只读单文件，见 SettingsStore.kt:73-108）。
            // load_game_chain 只为存在的层压结果；下标只有在玩家那份确实存在时才有角色含义，
            // 否则会把 fixed 层的告警错当 emuera 的诊断返回设置页。
            let emuera_result = if chain.emuera_file.is_some() {
                results.get(chain.emuera_result_index)
            } else {
                None
            };
            if let Some(result) = emuera_result {
                diagnostics.aborted_at_line = result.aborted_at_line;
                diagnostics.dropped_lines = result.dropped_lines;
                diagnostics.warning_count = result.warnings.len();
                diagnostics.first_warning_key =
                    result.warnings.first().and_then(|w| w.lang_key);
                diagnostics.first_warning = diagnostics
                    .first_warning_key
                    .map(|key| key.code().to_string())
                    .unwrap_or_default();
            }
        }
        let baseline = store.snapshot();
        let factory = match factory_targets(factory_config) {
            Ok(targets) => targets,
            Err(err) => {
                diagnostics.error = Some(match diagnostics.error.take() {
                    Some(prev) if !prev.is_empty() => format!("{prev}; {err}"),
                    _ => err,
                });
                BTreeMap::new()
            }
        };
        SettingsSession {
            store,
            baseline,
            factory,
            diagnostics,
            path,
            file_name: group_file_name(ConfigGroup::Game).to_string(),
            io: fs,
            platform_defaults,
        }
    }

    /// 只装缺省值（没有游戏根时的退化形态；写盘会失败）。
    pub fn with_defaults() -> SettingsSession {
        Self::with_defaults_using(Arc::new(crate::std_fs::StdConfigFs), BTreeMap::new())
    }

    /// 只装缺省值的端口注入版本（无游戏根；用于测试/纯模型装配）。
    pub fn with_defaults_using(
        fs: Arc<dyn ConfigFsPort>,
        platform_defaults: BTreeMap<ConfigKey, ConfigValue>,
    ) -> SettingsSession {
        let store = ConfigStore::new();
        let baseline = store.snapshot();
        SettingsSession {
            store,
            baseline,
            factory: BTreeMap::new(),
            diagnostics: SettingsLoadDiagnostics::default(),
            path: None,
            file_name: group_file_name(ConfigGroup::Game).to_string(),
            io: fs,
            platform_defaults,
        }
    }

    pub fn store(&self) -> &ConfigStore {
        &self.store
    }

    pub fn diagnostics(&self) -> &SettingsLoadDiagnostics {
        &self.diagnostics
    }

    pub fn file_name(&self) -> &str {
        &self.file_name
    }

    /// 全幅快照（每次现算；`set` 之后值会变，调用方不要长期缓存）。
    pub fn snapshot(&self) -> SettingsSnapshot {
        let effective = EffectiveConfig::of(self.store.clone());
        let entries: Vec<SettingsEntryView> = self
            .store
            .items()
            .iter()
            .map(|item| self.entry_view(item, &effective))
            .collect();
        let groups = GROUP_ORDER
            .iter()
            .map(|&group| SettingsGroupView {
                group,
                file_name: group_file_name(group),
                editable: group_editable(group),
                entries: entries.iter().filter(|e| e.group == group).cloned().collect(),
            })
            .collect();
        let notices = effective
            .notices
            .iter()
            .map(|n| SettingsNoticeView {
                kind: n.kind,
                key: n.key.map(|k| k.name()),
                requested: n.requested.clone(),
                effective: n.effective.clone(),
            })
            .collect();
        SettingsSnapshot {
            diagnostics: self.diagnostics.clone(),
            entries,
            groups,
            save_data_nos: effective.save_data_nos,
            system_save_in_binary: effective.bool(ConfigKey::SystemSaveInBinary),
            zip_save_data: effective.bool(ConfigKey::ZipSaveData),
            use_save_folder: effective.bool(ConfigKey::UseSaveFolder),
            english_config_output: effective.english_config_output(),
            notices,
            dirty: self.dirty(),
        }
    }

    /// 有未保存改动（`SettingsModel.kt:582-583`：比**值**，不比 `fixed` 位）。
    pub fn dirty(&self) -> bool {
        self.store
            .items()
            .iter()
            .any(|item| self.baseline.get(&item.key()) != Some(item.value()))
    }

    /// 把当前状态定为基线（读盘完 / 写盘成功后调，`SettingsModel.kt:586-588`）。
    pub fn mark_clean(&mut self) {
        self.baseline = self.store.snapshot();
    }

    /// 丢弃未保存改动：把每个条目写回基线值（`SettingsModel.kt:596-604` 的「取消」口径）。
    pub fn discard(&mut self) -> usize {
        let mut written = 0;
        for (key, value) in self.baseline.clone() {
            if let Some(item) = self.store.item_mut(key) {
                if item.assign(value).unwrap_or(false) {
                    written += 1;
                }
            }
        }
        written
    }

    /// 相对基线改过的键，保持条目表顺序（`SettingsModel.kt:648-652`）。
    pub fn changed_keys(&self) -> Vec<ConfigKey> {
        self.store
            .items()
            .iter()
            .filter(|item| self.baseline.get(&item.key()) != Some(item.value()))
            .map(|item| item.key())
            .collect()
    }

    /// [`Self::changed_keys`] 按作用域分桶（`SettingsModel.kt:654-655`）。
    pub fn pending_impact(&self) -> SettingsSaveImpact {
        SettingsSaveImpact::from_keys(&self.changed_keys())
    }

    /// 写一条（文本形态）—— 与 `SettingsModel.set(id, raw)`（`SettingsModel.kt:488-507`）同一校验梯。
    pub fn set(&mut self, id: &str, raw: &str) -> SettingsSetResult {
        let Some(spec) = self.resolve_spec(id) else {
            return SettingsSetResult::rejected(id, SettingsRejectDetail::UnknownId);
        };
        if spec.group != ConfigGroup::Game {
            return SettingsSetResult::rejected(spec.key.name(), SettingsRejectDetail::ReadOnlyGroup);
        }
        let name = spec.key.name();
        if self.store.item_of(spec.key).fixed() {
            return SettingsSetResult::rejected(
                name,
                SettingsRejectDetail::Fixed { cause: SettingsFixedCause::ConfigPinned },
            );
        }
        let current = self.store.item_of(spec.key).value().clone();
        match parse_for_set(&spec, &current, raw) {
            ParseOutcome::Ok(value) => {
                let assigned = self
                    .store
                    .item_mut(spec.key)
                    .map(|item| item.assign(value.clone()).unwrap_or(false))
                    .unwrap_or(false);
                if assigned {
                    SettingsSetResult::applied(name, value)
                } else {
                    SettingsSetResult::rejected(
                        name,
                        SettingsRejectDetail::Fixed {
                            cause: SettingsFixedCause::AssignmentIgnored,
                        },
                    )
                }
            }
            ParseOutcome::Fail(detail) => SettingsSetResult::rejected(name, detail),
        }
    }

    /// 勾选框形态：只接受 `bool` 条目（`SettingsModel.kt:510-517`）。
    pub fn set_bool(&mut self, id: &str, value: bool) -> SettingsSetResult {
        let Some(spec) = self.resolve_spec(id) else {
            return SettingsSetResult::rejected(id, SettingsRejectDetail::UnknownId);
        };
        if spec.group != ConfigGroup::Game {
            return SettingsSetResult::rejected(spec.key.name(), SettingsRejectDetail::ReadOnlyGroup);
        }
        if spec.value_type != ConfigValueType::Bool {
            return SettingsSetResult::rejected(
                spec.key.name(),
                SettingsRejectDetail::TypeMismatch {
                    expected: Some(ConfigValueType::Bool),
                    actual: Some(spec.value_type),
                },
            );
        }
        self.set(id, if value { "YES" } else { "NO" })
    }

    /// 数值框形态：只接受 `int` / `long` 条目（`SettingsModel.kt:520-527`）。
    pub fn set_int(&mut self, id: &str, value: i32) -> SettingsSetResult {
        let Some(spec) = self.resolve_spec(id) else {
            return SettingsSetResult::rejected(id, SettingsRejectDetail::UnknownId);
        };
        if spec.group != ConfigGroup::Game {
            return SettingsSetResult::rejected(spec.key.name(), SettingsRejectDetail::ReadOnlyGroup);
        }
        if spec.value_type != ConfigValueType::Int && spec.value_type != ConfigValueType::Long {
            return SettingsSetResult::rejected(
                spec.key.name(),
                SettingsRejectDetail::TypeMismatch {
                    expected: Some(ConfigValueType::Int),
                    actual: Some(spec.value_type),
                },
            );
        }
        self.set(id, &value.to_string())
    }

    /// 数值框的 64 位入口：仅接受 `LONG` 条目，完整保留 i64 可达值域。
    pub fn set_long(&mut self, id: &str, value: i64) -> SettingsSetResult {
        let Some(spec) = self.resolve_spec(id) else {
            return SettingsSetResult::rejected(id, SettingsRejectDetail::UnknownId);
        };
        if spec.group != ConfigGroup::Game {
            return SettingsSetResult::rejected(spec.key.name(), SettingsRejectDetail::ReadOnlyGroup);
        }
        if spec.value_type != ConfigValueType::Long {
            return SettingsSetResult::rejected(
                spec.key.name(),
                SettingsRejectDetail::TypeMismatch {
                    expected: Some(ConfigValueType::Long),
                    actual: Some(spec.value_type),
                },
            );
        }
        self.set(id, &value.to_string())
    }

    /// 文本框的专用入口：仅接受纯 `STRING` 条目并沿用 `set` 的原样写/换行校验。
    pub fn set_string(&mut self, id: &str, value: &str) -> SettingsSetResult {
        let Some(spec) = self.resolve_spec(id) else {
            return SettingsSetResult::rejected(id, SettingsRejectDetail::UnknownId);
        };
        if spec.group != ConfigGroup::Game {
            return SettingsSetResult::rejected(spec.key.name(), SettingsRejectDetail::ReadOnlyGroup);
        }
        if spec.value_type != ConfigValueType::String {
            return SettingsSetResult::rejected(
                spec.key.name(),
                SettingsRejectDetail::TypeMismatch {
                    expected: Some(ConfigValueType::String),
                    actual: Some(spec.value_type),
                },
            );
        }
        self.set(id, value)
    }

    /// 重置到「出厂值 / 引擎缺省」（`FactoryConfigDefaults.apply`，`FactoryConfigDefaults.kt:103-118`）。
    ///
    /// 只动 `GAME` 组（[`SettingsResetScope::Factory`]）；被钉住的条目只计数、不强解钉
    /// （spec: `ConfigItem.cs:20-27`）。
    pub fn reset(&mut self, scope: SettingsResetScope) -> SettingsResetOutcome {
        let mut outcome = SettingsResetOutcome::default();
        if scope != SettingsResetScope::Factory {
            return outcome;
        }
        for spec in ConfigSpecTable::all() {
            if spec.group != ConfigGroup::Game {
                continue;
            }
            // 三层回落（FactoryConfigDefaults.kt:108-114 的同一口径）：
            // 出厂 emuera.config 写过的键 → 平台出厂缺省（PortFactoryConfig.OVERLAY）→ 引擎缺省。
            let target = self
                .factory
                .get(&spec.key)
                .cloned()
                .or_else(|| self.platform_defaults.get(&spec.key).cloned())
                .unwrap_or_else(|| spec.default_value.clone());
            match self.store.item_mut(spec.key).map(|item| item.assign(target)) {
                Some(Ok(true)) => outcome.written += 1,
                Some(Ok(false)) => outcome.pinned += 1,
                Some(Err(_)) | None => outcome.failed += 1,
            }
        }
        outcome
    }

    /// 保留式写回 `<gameRoot>/emuera.config`（`SettingsStore.save`，`SettingsStore.kt:110-121`）。
    ///
    /// 合并口径归 [`EmueraConfigWriter::merge_into`]（已知键原位替换、未知键/注释/行序逐字符保留）；
    /// 编码 = UTF-8 + BOM（原版 `SaveConfig` 用 `UTF8BOMEncoding`，spec: `ConfigData.cs:429`），
    /// 写同目录临时文件再 `rename` 原子替换。写成功即 [`Self::mark_clean`]。
    pub fn save(&mut self) -> SettingsSaveOutcome {
        let impact = self.pending_impact();
        let Some(path) = self.path.clone() else {
            return SettingsSaveOutcome {
                written: false,
                impact,
                error: Some("no game root: emuera.config path unknown".to_string()),
            };
        };
        let original = match self.io.read(&path) {
            Ok(Some(bytes)) => match crate::parser::decode_config_bytes(&bytes) {
                Some(text) => text,
                None => {
                    return SettingsSaveOutcome {
                        written: false,
                        impact,
                        error: Some(format!(
                            "{} 解码失败（既非 UTF-8 也非 CP932）：拒绝覆盖原文件",
                            path.display()
                        )),
                    }
                }
            },
            Ok(None) => String::new(),
            Err(e) => {
                return SettingsSaveOutcome {
                    written: false,
                    impact,
                    error: Some(format!("{e}（拒绝覆盖原文件）")),
                }
            }
        };
        let english = self
            .store
            .item_of(ConfigKey::EnglishConfigOutput)
            .bool_value();
        let merged = match EmueraConfigWriter::merge_into(&original, &self.store, english) {
            Ok(text) => text,
            Err(e) => {
                return SettingsSaveOutcome {
                    written: false,
                    impact,
                    error: Some(e.to_string()),
                }
            }
        };
        if let Err(e) = self.io.write_bom_atomic(&path, &merged) {
            return SettingsSaveOutcome {
                written: false,
                impact,
                error: Some(e),
            };
        }
        self.mark_clean();
        SettingsSaveOutcome {
            written: true,
            impact,
            error: None,
        }
    }

    /// 保留式合并的纯函数形态（不写盘；工具链与单测用）。
    pub fn merge_text(&self, original: &str) -> Result<String, String> {
        let english = self
            .store
            .item_of(ConfigKey::EnglishConfigOutput)
            .bool_value();
        EmueraConfigWriter::merge_into(original, &self.store, english).map_err(|e| e.to_string())
    }

    fn entry_view(
        &self,
        item: &crate::item::ConfigItem,
        effective: &EffectiveConfig,
    ) -> SettingsEntryView {
        let spec = item.spec();
        let current = item.value().clone();
        let effective_value = effective_value_of(spec, &current, effective);
        SettingsEntryView {
            key: spec.key.name(),
            group: spec.group,
            kind: SettingsKind::of(spec.value_type),
            value_type: spec.value_type,
            value: display(&current),
            value_is_true: value_is_true(&current),
            default_value: display(&spec.default_value),
            effective_value: display(&effective_value),
            effective_differs: effective_value != current,
            constraint: constraint_of(spec, &current),
            fixed: item.fixed(),
            needs_restart: ConfigApplyMode::of(spec.key) == ConfigApplyMode::Restart,
            reset_scope: SettingsResetScope::of(spec.group),
            page: if spec.group == ConfigGroup::Game {
                page_of(spec.key)
            } else {
                "OTHER"
            },
        }
    }

    /// id → 规格：先按枚举成员名直查，再走三级三形匹配（`SettingsModel.kt:762-765`，spec: `ConfigData.cs:236-248`）。
    fn resolve_spec(&self, id: &str) -> Option<ConfigSpec> {
        let trimmed = trim_kotlin(id);
        if let Some(&key) = ALL_KEYS.iter().find(|k| k.name() == trimmed) {
            return ConfigSpecTable::of(key).cloned();
        }
        self.store
            .resolve_any_key(&trimmed)
            .map(|item| item.spec().clone())
    }
}

/// 组间序 = `setDefault()` 注册序 GAME→DEBUG→REPLACE（`SettingsModel.kt:905`）。
const GROUP_ORDER: [ConfigGroup; 3] = [ConfigGroup::Game, ConfigGroup::Debug, ConfigGroup::Replace];

/// 仅测试保留的旧 Android 查表；生产组合根经 [`SettingsSession::load_with_ports`] 注入。
#[cfg(test)]
pub const PLATFORM_DEFAULTS: [(ConfigKey, i32); 1] =
    crate::std_fs::LEGACY_ANDROID_DEFAULTS;

#[cfg(test)]
pub fn platform_default_of(key: ConfigKey) -> Option<ConfigValue> {
    crate::std_fs::legacy_android_platform_default(key)
}

#[cfg(test)]
fn legacy_android_defaults() -> BTreeMap<ConfigKey, ConfigValue> {
    PLATFORM_DEFAULTS
        .iter()
        .map(|&(key, value)| (key, ConfigValue::IntValue(value)))
        .collect()
}

/// 出厂目标表：解析随包 `emuera.config` 字节，只收 `GAME` 组键（`FactoryConfigDefaults.kt:84-90`）。
fn factory_targets(bytes: Option<&[u8]>) -> Result<BTreeMap<ConfigKey, ConfigValue>, String> {
    let Some(bytes) = bytes else {
        return Ok(BTreeMap::new());
    };
    let Some(text) = crate::parser::decode_config_bytes(bytes) else {
        return Err(format!(
            "出厂 emuera.config 解码失败（既非 UTF-8 也非 CP932）：{} 字节",
            bytes.len()
        ));
    };
    let lines = crate::parser::split_read_all_lines(&text);
    let mut store = ConfigStore::new();
    let file = ConfigFile::new(group_file_name(ConfigGroup::Game), lines);
    let result = EmueraConfigParser::load_game_file(&file, &mut store, false, false);
    // 只收**出厂文件真的写过**的键（applied_keys），不是整份 snapshot：
    // snapshot 会把没写的键也带上 spec 缺省值，于是「平台层」永远命中不了，
    // 三层回落退化成两层（这正是 Kotlin 侧 FactoryConfigDefaults.parse 的隐含形状，
    // 本层按 FactoryConfigDefaults.kt:26-31 的**stated intent** 修成真三层）。
    Ok(result
        .applied_keys()
        .into_iter()
        .filter(|key| {
            ConfigSpecTable::of(*key)
                .map(|spec| spec.group == ConfigGroup::Game)
                .unwrap_or(false)
        })
        .filter_map(|key| store.item(key).map(|item| (key, item.value().clone())))
        .collect())
}

/// 三层配置链的读盘结果（default → emuera → fixed）。
struct ChainFiles {
    default_file: Option<ConfigFile>,
    emuera_file: Option<ConfigFile>,
    fixed_file: Option<ConfigFile>,
    /// 玩家那份 `emuera.config` 是否存在（缺文件按缺省跑，spec: `ConfigData.cs:491-508`）。
    emuera_present: bool,
    /// `emuera` 层在 `load_game_chain` 结果数组里的下标（诊断只报这一层）。
    emuera_result_index: usize,
    /// 玩家那份解码失败的原因（非法 UTF-8）。
    error: Option<String>,
    /// default/fixed/emuera 各层的读盘/解码失败（不再静默当不存在）。
    errors: Vec<String>,
}

/// `CsvDir` 候选目录名：语料实际是 `CSV`，Windows 开发根也可能叫 `csv` / `CsvDir`
/// （`EmueraConfigParser.resolveCsvDir` 的大小写不敏感口径在此显式列出）。
/// 读一条配置链：`csv/_default.config|default.config` → `emuera.config` → `csv/_fixed.config|fixed.config`。
///
/// 顺序、候选名、`fixed` 钉位与 `EmueraConfigParser::load_game_chain`（`parser.rs:513-532`）逐条同源，
/// 也与 Kotlin 装载链（`ConfigFileStore.loadChain`）和 `RuntimeBoot` 的 overrides 来源同序 ——
/// 设置页与游戏必须读到同一份 `EffectiveConfig`，否则「设置里改的」和「跑起来的」会分家。
fn read_chain_with(root: &Path, fs: &dyn ConfigFsPort) -> ChainFiles {
    // 与启动装载链共用 parser 的目录定位/分层读取。
    let csv_dir = crate::parser::resolve_csv_dir_with(root, fs);
    let mut errors = Vec::new();
    let load_layer = |dir: Option<&Path>,
                      candidates: &[&str],
                      errors: &mut Vec<String>|
     -> Option<ConfigFile> {
        let dir = dir?;
        match crate::parser::read_config_layer_with(dir, candidates, fs) {
            Ok(file) => file,
            Err(e) => {
                errors.push(e);
                None
            }
        }
    };
    let default_file = load_layer(
        csv_dir.as_deref(),
        &crate::parser::DEFAULT_CONFIG_CANDIDATES,
        &mut errors,
    );
    let emuera_name = group_file_name(ConfigGroup::Game);
    let emuera_path = root.join(emuera_name);
    let emuera_present = fs.is_file(&emuera_path);
    let (emuera_file, error) = match crate::parser::read_config_layer_with(
        root,
        &crate::parser::EMUERA_CONFIG_CANDIDATES,
        fs,
    ) {
        Ok(Some(file)) => (
            Some(ConfigFile::new(emuera_name, file.lines)),
            None,
        ),
        Ok(None) => (None, None),
        Err(err) => {
            errors.push(err.clone());
            (None, Some(err))
        }
    };
    let fixed_file = load_layer(
        csv_dir.as_deref(),
        &crate::parser::FIXED_CONFIG_CANDIDATES,
        &mut errors,
    );
    let emuera_result_index = usize::from(default_file.is_some());
    ChainFiles {
        default_file,
        emuera_file,
        fixed_file,
        emuera_present,
        emuera_result_index,
        error,
        errors,
    }
}

/// 兼容旧测试/调用方的 UTF-8+BOM 原子写入口，实际实现在 std 适配器。
#[cfg(test)]
fn write_bom_atomic(path: &Path, text: &str) -> Result<(), String> {
    crate::std_fs::StdConfigFs.write_bom_atomic(path, text)
}

#[cfg(test)]
fn config_file_of(name: &str, text: &str) -> ConfigFile {
    ConfigFile::new(name, crate::parser::split_read_all_lines(text))
}
/// [`SettingsSession::set`] 的内部结果 —— 成功带值、失败带原因与原版文案（`SettingsModel.kt:886-896`）。
#[derive(Debug)]
enum ParseOutcome {
    Ok(ConfigValue),
    Fail(SettingsRejectDetail),
}

fn invalid_text(issue: SettingsTextIssue) -> ParseOutcome {
    ParseOutcome::Fail(SettingsRejectDetail::InvalidText { issue })
}

fn out_of_range(key: ConfigKey, requested: i64, min: i64, max: i64) -> ParseOutcome {
    ParseOutcome::Fail(SettingsRejectDetail::OutOfRange {
        key: Some(key),
        requested,
        min,
        max,
    })
}

/// 逐类型解析（`SettingsModel.kt:767-863` 的 `parseForSet`，逐分支对齐）。
///
/// 与 `ConfigItem::try_parse` 的**语义分歧**（照 Kotlin 侧口径取，不取 README 里的旧行为）：
/// * `char` 长度 ≠ 1 ⇒ Kotlin 给 `INVALID_TEXT`（`try_parse` 是静默 `NotParsedSilently`）；
/// * `string` 一律**原样存**、不 `Trim`（唯一例外 `ReplaceContinuationBR`，`ConfigDialog.cs:1084`）；
/// * 空串按类型分别落 `EMPTY_TEXT`（列表 / 替换串）或 `INVALID_TEXT`（数值 / 布尔 / 颜色 / 枚举），
///   而 `try_parse` 一律 `NotParsedEmptyValue`。
fn parse_for_set(spec: &ConfigSpec, current: &ConfigValue, raw: &str) -> ParseOutcome {
    let text = trim_kotlin(raw);
    match spec.value_type {
        ConfigValueType::Bool => match parse_bool_literal(&text) {
            Some(b) => ParseOutcome::Ok(ConfigValue::Bool(b)),
            None => invalid_text(SettingsTextIssue::InvalidSpecification),
        },
        ConfigValueType::Int => {
            let Some(parsed) = parse_int_strictly(&text) else {
                return invalid_text(SettingsTextIssue::NonNumeric);
            };
            if let SettingsConstraint::IntBounds { min, max } = constraint_of(spec, current) {
                if parsed < min || parsed > max {
                    return out_of_range(
                        spec.key,
                        i64::from(parsed),
                        i64::from(min),
                        i64::from(max),
                    );
                }
            }
            ParseOutcome::Ok(ConfigValue::IntValue(parsed))
        }
        ConfigValueType::Long => match parse_long_strictly(&text) {
            Some(v) => {
                if let SettingsConstraint::LongBounds { min, max } = constraint_of(spec, current) {
                    if !(min..=max).contains(&v) {
                        return out_of_range(spec.key, v, min, max);
                    }
                }
                ParseOutcome::Ok(ConfigValue::LongValue(v))
            }
            None => invalid_text(SettingsTextIssue::NonNumeric),
        },
        ConfigValueType::Char => {
            let units: Vec<u16> = text.encode_utf16().collect();
            if units.len() == 1 {
                ParseOutcome::Ok(ConfigValue::CharValue(units[0]))
            } else {
                invalid_text(SettingsTextIssue::InvalidSpecification)
            }
        }
        ConfigValueType::String => {
            if text.contains(['\r', '\n']) {
                return invalid_text(SettingsTextIssue::ContainsNewline);
            }
            if spec.key == ConfigKey::ReplaceContinuationBR {
                // `ConfigDialog.cs:1084` —— 全部 string 里只有这条走 TryParse：
                // 空串原版不改值（`ConfigItem.cs:92-95`），本层显式拒；非空先 Trim 再整串赋值（`:100`、`:160-164`）。
                if raw.is_empty() {
                    ParseOutcome::Fail(SettingsRejectDetail::EmptyText)
                } else {
                    ParseOutcome::Ok(ConfigValue::StringValue(text))
                }
            } else {
                // 设置对话框的文本框是 `SetValue(textBox.Text)`，原样写、不 Trim（`ConfigDialog.cs:1081`）。
                ParseOutcome::Ok(ConfigValue::StringValue(raw.to_string()))
            }
        }
        ConfigValueType::Color => match parse_color_triple(&text) {
            Some(c) => ParseOutcome::Ok(ConfigValue::ColorValue(c)),
            None => invalid_text(SettingsTextIssue::InvalidColorSpecifier),
        },
        ConfigValueType::StringList => {
            if text.contains(['\r', '\n']) {
                return invalid_text(SettingsTextIssue::ContainsNewline);
            }
            if text.is_empty() {
                ParseOutcome::Fail(SettingsRejectDetail::EmptyText)
            } else {
                let list = text.split(',').map(trim_kotlin).collect::<Vec<String>>();
                ParseOutcome::Ok(ConfigValue::StringList(list))
            }
        }
        ConfigValueType::LongList => {
            if text.is_empty() {
                return ParseOutcome::Fail(SettingsRejectDetail::EmptyText);
            }
            let mut values: Vec<i64> = Vec::new();
            for token in text.split('/') {
                match parse_long_strictly(&trim_kotlin(token)) {
                    Some(v) => values.push(v),
                    None => return invalid_text(SettingsTextIssue::NonNumeric),
                }
            }
            ParseOutcome::Ok(ConfigValue::LongList(values))
        }
        ConfigValueType::TextDrawingModeEnum
        | ConfigValueType::ReduceArgumentEnum
        | ConfigValueType::DisplayWarningEnum
        | ConfigValueType::UseLanguageEnum
        | ConfigValueType::TextEditorTypeEnum => {
            let Some(kind) = spec.value_type.enum_kind() else {
                return invalid_text(SettingsTextIssue::InvalidSpecification);
            };
            match parse_enum_constant(kind, &text) {
                Some(constant) => ParseOutcome::Ok(ConfigValue::EnumValue { kind, constant }),
                None => invalid_text(SettingsTextIssue::InvalidSpecification),
            }
        }
    }
}

/// 输入约束现算（`SettingsModel.kt:742-755`）：整数区间按「控件撑开」口径、枚举给常量表、`char` 给 1..1。
///
/// 原版数值框打开时会把 `Minimum` / `Maximum` 撑开以容纳当前值（`ConfigDialog.cs:696-703`），
/// 所以 `min(min, 当前值)..max(max, 当前值)` —— 当前值永远落在可用区间内。
fn constraint_of(spec: &ConfigSpec, current: &ConfigValue) -> SettingsConstraint {
    if let Some((lo, hi)) = spec.gui_int_range {
        match current {
            ConfigValue::IntValue(cur) => {
                return SettingsConstraint::IntBounds {
                    min: lo.min(*cur),
                    max: hi.max(*cur),
                };
            }
            ConfigValue::LongValue(cur) => {
                return SettingsConstraint::LongBounds {
                    min: i64::from(lo).min(*cur),
                    max: i64::from(hi).max(*cur),
                };
            }
            _ => {}
        }
    }
    if let Some(kind) = spec.value_type.enum_kind() {
        return SettingsConstraint::Choices(kind.constants().to_vec());
    }
    if spec.value_type == ConfigValueType::Char {
        return SettingsConstraint::TextLength {
            min_length: 1,
            max_length: 1,
        };
    }
    SettingsConstraint::None
}

/// 生效值：只有 `Config.SetConfig` 会改写的那几处与条目值分岔（`SettingsModel.kt:723-736`）。
///
/// 四个整型的夹取见 spec: `Config.cs:431-455`；模式改写见 `:456-460`；告警强制开见 `:345-352`。
fn effective_value_of(
    spec: &ConfigSpec,
    current: &ConfigValue,
    effective: &EffectiveConfig,
) -> ConfigValue {
    match spec.key {
        ConfigKey::FontSize | ConfigKey::LineHeight | ConfigKey::SaveDataNos | ConfigKey::MaxLog => {
            ConfigValue::IntValue(effective.int(spec.key))
        }
        ConfigKey::TextDrawingMode => ConfigValue::EnumValue {
            kind: spec
                .value_type
                .enum_kind()
                .expect("TextDrawingMode is not an enum value type"),
            constant: effective.enum_constant(spec.key).to_string(),
        },
        ConfigKey::WarnFunctionOverloading => {
            ConfigValue::Bool(effective.warn_function_overloading)
        }
        _ => current.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_model::SettingsSaveImpact;

    fn session() -> SettingsSession {
        SettingsSession::with_defaults()
    }

    /// 引擎缺省（ConfigSpec.defaultValue）的整数读数。
    fn spec_default_int(key: ConfigKey) -> i32 {
        let spec = ConfigSpecTable::of(key).expect("spec");
        match &spec.default_value {
            ConfigValue::IntValue(v) => *v,
            other => panic!("{} 的缺省不是整数：{other:?}", key.name()),
        }
    }

    #[test]
    fn snapshot_covers_full_store_and_groups_keep_registration_order() {
        let snap = session().snapshot();
        assert_eq!(snap.entries.len(), ConfigStore::new().items().len());
        assert_eq!(snap.groups.len(), 3);
        let order: Vec<ConfigGroup> = snap.groups.iter().map(|g| g.group).collect();
        assert_eq!(
            order,
            vec![ConfigGroup::Game, ConfigGroup::Debug, ConfigGroup::Replace],
            "组间序 = setDefault 注册序（SettingsModel.kt:421-431）"
        );
        let game = &snap.groups[0];
        assert!(game.editable);
        assert_eq!(game.file_name, "emuera.config");
        assert_eq!(snap.groups[1].file_name, "debug.config");
        assert_eq!(snap.groups[2].file_name, "_Replace.csv");
        assert!(!snap.groups[1].editable && !snap.groups[2].editable);
        assert_eq!(snap.groups.iter().map(|g| g.entries.len()).sum::<usize>(), snap.entries.len());
    }

    #[test]
    fn entry_view_matches_kotlin_shape() {
        let snap = session().snapshot();
        let font = snap.entries.iter().find(|e| e.key == "FontSize").expect("FontSize");
        assert_eq!(font.kind, SettingsKind::Int);
        assert_eq!(font.value, "18");
        assert_eq!(font.page, "FONT");
        assert_eq!(font.reset_scope, SettingsResetScope::Factory);
        assert!(font.needs_restart, "FontSize 是重启键（SettingsModel.kt:83-89）");
        match &font.constraint {
            SettingsConstraint::IntBounds { min, max } => {
                assert!(*min <= 18 && *max >= 18);
            }
            other => panic!("FontSize 约束应是 IntBounds，实际 {other:?}"),
        }

        let mode = snap
            .entries
            .iter()
            .find(|e| e.key == "TextDrawingMode")
            .expect("TextDrawingMode");
        assert_eq!(mode.kind, SettingsKind::Enum);
        assert!(matches!(mode.constraint, SettingsConstraint::Choices(_)));

        let mouse = snap.entries.iter().find(|e| e.key == "UseMouse").expect("UseMouse");
        assert_eq!(mouse.kind, SettingsKind::Bool);

        let debug = snap
            .entries
            .iter()
            .find(|e| e.group == ConfigGroup::Debug)
            .expect("debug 组条目");
        assert_eq!(debug.reset_scope, SettingsResetScope::None);
        assert_eq!(debug.page, "OTHER");
    }

    #[test]
    fn set_accepts_labels_and_rejects_bad_input() {
        let mut s = session();
        assert!(s.set("FONT SIZE", "20").is_applied());
        assert_eq!(s.store().item_of(ConfigKey::FontSize).int_value(), 20);

        let before = s.store().item_of(ConfigKey::FontSize).int_value();
        let rejected = s.set("FontSize", "1");
        match rejected {
            SettingsSetResult::Rejected {
                reason, detail, ..
            } => {
                assert_eq!(reason, SettingsRejectReason::OutOfRange);
                assert!(matches!(
                    detail,
                    SettingsRejectDetail::OutOfRange {
                        key: Some(ConfigKey::FontSize),
                        requested: 1,
                        ..
                    }
                ));
            }
            other => panic!("越界应被拒，实际 {other:?}"),
        }
        assert_eq!(s.store().item_of(ConfigKey::FontSize).int_value(), before);

        match s.set("NoSuchSettingKey", "1") {
            SettingsSetResult::Rejected { reason, .. } => {
                assert_eq!(reason, SettingsRejectReason::UnknownId)
            }
            other => panic!("未知键应被拒，实际 {other:?}"),
        }

        match s.set("UseMouse", "maybe") {
            SettingsSetResult::Rejected { reason, .. } => {
                assert_eq!(reason, SettingsRejectReason::InvalidText)
            }
            other => panic!("非法布尔应被拒，实际 {other:?}"),
        }

        match s.set("ValidExtension", "   ") {
            SettingsSetResult::Rejected { reason, .. } => {
                assert_eq!(reason, SettingsRejectReason::EmptyText)
            }
            other => panic!("空列表应被拒，实际 {other:?}"),
        }

        assert!(s.set("FontName", "  MS Gothic  ").is_applied());
        assert_eq!(
            s.store().item_of(ConfigKey::FontName).string_value(),
            "  MS Gothic  "
        );
    }

    #[test]
    fn set_bool_and_set_int_enforce_type() {
        let mut s = session();
        assert!(s.set_bool("UseMouse", true).is_applied());
        match s.set_bool("FontSize", true) {
            SettingsSetResult::Rejected { reason, .. } => {
                assert_eq!(reason, SettingsRejectReason::TypeMismatch)
            }
            other => panic!("bool 对 int 条目应拒，实际 {other:?}"),
        }
        assert!(s.set_int("FontSize", 24).is_applied());
        assert!(s.set_int("FontSize", 24).is_applied());
        match s.set_int("UseMouse", 1) {
            SettingsSetResult::Rejected { reason, .. } => {
                assert_eq!(reason, SettingsRejectReason::TypeMismatch)
            }
            other => panic!("int 对 bool 条目应拒，实际 {other:?}"),
        }
    }

    #[test]
    fn dirty_discard_and_reset() {
        let mut s = session();
        assert!(!s.dirty());
        assert!(s.set("FontSize", "22").is_applied());
        assert!(s.dirty());
        assert_eq!(s.changed_keys(), vec![ConfigKey::FontSize]);
        let impact = s.pending_impact();
        assert!(impact.restart.contains(&ConfigKey::FontSize));
        // Kotlin restore() 返回「写回成功的条数」= 全表条数（SettingsModel.kt:596-604）。
        assert_eq!(s.discard(), s.store().items().len());
        assert!(!s.dirty());
        assert!(s.changed_keys().is_empty());

        let game_count = s.store().items_of(ConfigGroup::Game).len();
        let outcome = s.reset(SettingsResetScope::Factory);
        assert_eq!(outcome.written, game_count);
        assert_eq!(outcome.pinned, 0);
        let readonly = s.reset(SettingsResetScope::None);
        assert_eq!(readonly.written, 0);
    }

    #[test]
    fn page_table_matches_app_grouping() {
        assert_eq!(page_of(ConfigKey::UseMouse), "ENV");
        assert_eq!(page_of(ConfigKey::TextDrawingMode), "DISPLAY");
        assert_eq!(page_of(ConfigKey::BackColor), "FONT");
        assert_eq!(page_of(ConfigKey::RikaiEnabled), "RIKAI");
        assert_eq!(page_of(ConfigKey::SkipFrame), "ADVANCED");
        assert_eq!(page_of(ConfigKey::WindowX), "OTHER");
        let mut seen = std::collections::BTreeSet::new();
        for (_, keys) in game_pages().iter() {
            for key in keys.iter() {
                assert!(seen.insert(*key), "页表里键重复：{}", key.name());
            }
        }
    }

    #[test]
    fn display_matches_write_form() {
        assert_eq!(display(&ConfigValue::Bool(true)), "YES");
        assert_eq!(display(&ConfigValue::Bool(false)), "NO");
        assert_eq!(display(&ConfigValue::IntValue(7)), "7");
        assert_eq!(display(&ConfigValue::LongValue(9)), "9");
        assert_eq!(display(&ConfigValue::StringValue("a b".to_string())), "a b");
        assert_eq!(display(&ConfigValue::CharValue('Z' as u16)), "Z");
        let color = crate::value::ColorValue { r: 1, g: 2, b: 3 };
        assert_eq!(display(&ConfigValue::ColorValue(color)), "1,2,3");
        assert_eq!(
            display(&ConfigValue::StringList(vec!["a".to_string(), "b".to_string()])),
            "a,b"
        );
        assert_eq!(display(&ConfigValue::LongList(vec![1, 2])), "1/2");
        let kind = ConfigValueType::TextDrawingModeEnum.enum_kind().unwrap();
        assert_eq!(
            display(&ConfigValue::EnumValue {
                kind,
                constant: "GDI".to_string()
            }),
            "GDI"
        );
    }

    #[test]
    fn merge_text_is_preserving_and_ignores_unknown_lines() {
        let mut s = session();
        assert!(s.set("FontSize", "19").is_applied());
        let original = "; header kept\nFONT SIZE:18\nUNKNOWN KEY:whatever\n";
        let merged = s.merge_text(original).expect("merge");
        assert!(merged.contains("; header kept"), "注释必须逐字符保留");
        assert!(merged.contains("UNKNOWN KEY:whatever"), "未知键必须原样保留");
        assert!(merged.contains("19"));
        assert!(s.dirty(), "merge 不改模型状态");
    }

    #[test]
    fn save_without_game_root_reports_error_and_keeps_impact() {
        let mut s = session();
        assert!(s.set("FontSize", "21").is_applied());
        let outcome = s.save();
        assert!(!outcome.written);
        assert!(outcome.error.is_some());
        assert!(outcome.impact.restart.contains(&ConfigKey::FontSize));
        assert!(s.dirty(), "写失败不改基线");
    }

    #[test]
    fn load_reads_emuera_config_from_game_root_and_reports_diagnostics() {
        let dir = std::env::temp_dir().join("rusera-settings-load-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let body = "FONT SIZE:22\nLINE HEIGHT:24\n";
        std::fs::write(dir.join("emuera.config"), body.as_bytes()).expect("write");
        let mut s = SettingsSession::load(Some(&dir), Some(body.as_bytes()));
        assert!(s.diagnostics().file_exists);
        assert!(s.diagnostics().error.is_none());
        assert_eq!(s.store().item_of(ConfigKey::FontSize).int_value(), 22);
        assert!(!s.dirty(), "读盘完即基线");
        assert!(s.set("FontSize", "40").is_applied());
        s.reset(SettingsResetScope::Factory);
        assert_eq!(s.store().item_of(ConfigKey::FontSize).int_value(), 22);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_round_trip_writes_bom_and_marks_clean() {
        let dir = std::env::temp_dir().join("rusera-settings-save-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let original = "; keep me\nFONT SIZE:18\n";
        std::fs::write(dir.join("emuera.config"), original.as_bytes()).expect("write");
        let mut s = SettingsSession::load(Some(&dir), None);
        assert!(s.set("FontSize", "23").is_applied());
        let outcome = s.save();
        assert!(outcome.written, "写盘应成功：{:?}", outcome.error);
        assert!(!s.dirty());
        let written = std::fs::read(dir.join("emuera.config")).expect("read");
        assert_eq!(&written[..3], &[0xEF, 0xBB, 0xBF], "UTF-8 BOM 必写");
        let text = String::from_utf8(written[3..].to_vec()).expect("utf8");
        assert!(text.contains("; keep me"));
        assert!(text.contains("23"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repeated_bom_save_keeps_single_bom_and_first_line_config() {
        let dir = std::env::temp_dir().join(format!(
            "rusera-settings-bom-cycle-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(b"FONT SIZE:22\nLINE HEIGHT:24\n");
        std::fs::write(dir.join("emuera.config"), &bytes).expect("write");
        let mut s = SettingsSession::load(Some(&dir), None);
        assert_eq!(s.store().item_of(ConfigKey::FontSize).int_value(), 22);
        for (value, expected) in [(23, 23), (24, 24)] {
            assert!(s.set("FontSize", &value.to_string()).is_applied());
            let outcome = s.save();
            assert!(outcome.written, "save must succeed: {:?}", outcome.error);
            let written = std::fs::read(dir.join("emuera.config")).expect("read");
            assert_eq!(&written[..3], &[0xEF, 0xBB, 0xBF]);
            assert_ne!(
                &written[3..6],
                &[0xEF, 0xBB, 0xBF],
                "saved config must contain exactly one BOM"
            );
            let reloaded = SettingsSession::load(Some(&dir), None);
            assert_eq!(
                reloaded.store().item_of(ConfigKey::FontSize).int_value(),
                expected
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// L19-P2-4：字符串/字符串列表设置值含换行必须拒绝（避免写回破坏 config 行结构）。
    #[test]
    fn string_settings_reject_line_breaks() {
        let spec = ConfigSpecTable::of(ConfigKey::ReplaceContinuationBR).expect("spec");
        let cur = spec.default_value.clone();
        for raw in ["a\nb", "a\rb", "a\r\nb"] {
            match parse_for_set(&spec, &cur, raw) {
                ParseOutcome::Fail(detail) => {
                    assert!(matches!(
                        detail,
                        SettingsRejectDetail::InvalidText {
                            issue: SettingsTextIssue::ContainsNewline
                        }
                    ), "{raw:?}: {detail:?}")
                }
                other => panic!("newline must be rejected: {raw:?} -> {other:?}"),
            }
        }
        assert!(matches!(
            parse_for_set(&spec, &cur, "single line"),
            ParseOutcome::Ok(ConfigValue::StringValue(_))
        ));
    }

    /// L19-P2-7：原子写用唯一临时名、成功后不残留临时文件。
    #[test]
    fn atomic_write_leaves_no_temp_files() {
        let dir = std::env::temp_dir().join(format!(
            "rusera-settings-atomic-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("emuera.config");
        write_bom_atomic(&path, "FONT SIZE:20\n").expect("first write");
        write_bom_atomic(&path, "FONT SIZE:21\n").expect("second write");
        let bytes = std::fs::read(&path).expect("read");
        assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF]);
        assert!(String::from_utf8_lossy(&bytes[3..]).starts_with("FONT SIZE:21"));
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .expect("read_dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_impact_buckets_are_ordered() {
        let mut s = session();
        // 用真正属于 GAME 组的热更键（MaxShopItem 属 REPLACE 组，设置页写回不了 emuera.config，
        // 现在会被 ReadOnlyGroup 拒绝；旧测试钉的是静默丢失的错行为）。
        assert!(s.set("CBMinTimer", "1000").is_applied());
        assert!(s.set("FontSize", "24").is_applied());
        let impact: SettingsSaveImpact = s.pending_impact();
        assert_eq!(impact.hot, vec![ConfigKey::CBMinTimer]);
        assert_eq!(impact.restart, vec![ConfigKey::FontSize]);
    }

    #[test]
    fn platform_default_layer_is_wired() {
        let injected = BTreeMap::from([(
            ConfigKey::InfiniteLoopAlertTime,
            ConfigValue::IntValue(360_000),
        )]);
        let mut s = SettingsSession::with_defaults_using(
            Arc::new(crate::std_fs::StdConfigFs),
            injected,
        );
        s.reset(SettingsResetScope::Factory);
        assert_eq!(
            s.store().item_of(ConfigKey::InfiniteLoopAlertTime).int_value(),
            360_000,
            "reset 必须写组合根注入的平台值而不是引擎缺省 5000"
        );
        let mut plain = SettingsSession::with_defaults();
        plain.reset(SettingsResetScope::Factory);
        assert_eq!(
            plain.store().item_of(ConfigKey::InfiniteLoopAlertTime).int_value(),
            spec_default_int(ConfigKey::InfiniteLoopAlertTime),
            "未注入平台层的纯内核会话保持引擎缺省"
        );
    }

    #[test]
    fn reset_falls_back_through_three_layers() {
        // 第 1 层：出厂 emuera.config 写过的键 ⇒ 用出厂值。
        let dir = std::env::temp_dir().join("rusera-settings-3layer");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let factory = "FONT SIZE:33\n";
        std::fs::write(dir.join("emuera.config"), "FONT SIZE:18".as_bytes()).expect("write");
        let mut s = SettingsSession::load(Some(&dir), Some(factory.as_bytes()));
        let outcome = s.reset(SettingsResetScope::Factory);
        assert_eq!(outcome.pinned, 0, "缺省表下不该有钉住条目");
        assert_eq!(
            s.store().item_of(ConfigKey::FontSize).int_value(),
            33,
            "第 1 层：出厂值优先（FactoryConfigDefaults.kt:112-114）"
        );

        // 第 2 层：出厂资产没写该键 ⇒ 平台出厂缺省（安卓 InfiniteLoopAlertTime = 360000）。
        assert_eq!(
            s.store().item_of(ConfigKey::InfiniteLoopAlertTime).int_value(),
            360_000,
            "第 2 层：PortFactoryConfig.OVERLAY 必须压过引擎缺省 5000"
        );
        assert_ne!(
            s.store().item_of(ConfigKey::InfiniteLoopAlertTime).int_value(),
            spec_default_int(ConfigKey::InfiniteLoopAlertTime),
            "平台层不能等于引擎缺省，否则这一层等于没接"
        );

        // 第 3 层：出厂与平台都没这个键 ⇒ 引擎缺省（ConfigSpec.defaultValue）。
        let mut plain = SettingsSession::with_defaults();
        plain.reset(SettingsResetScope::Factory);
        assert_eq!(
            plain.store().item_of(ConfigKey::LineHeight).int_value(),
            spec_default_int(ConfigKey::LineHeight),
            "第 3 层：引擎缺省"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_reads_default_then_emuera_then_fixed_and_fixed_pins() {
        let dir = std::env::temp_dir().join("rusera-settings-chain");
        let _ = std::fs::remove_dir_all(&dir);
        let csv = dir.join("CSV");
        std::fs::create_dir_all(&csv).expect("mkdir csv");
        let default_body = "Font size:20\nWindow width:800\n";
        let emuera_body = "FONT SIZE:30\n";
        let fixed_body = "Font size:40\n";
        std::fs::write(csv.join("_default.config"), default_body.as_bytes()).expect("w1");
        std::fs::write(dir.join("emuera.config"), emuera_body.as_bytes()).expect("w2");
        std::fs::write(csv.join("_fixed.config"), fixed_body.as_bytes()).expect("w3");

        let mut s = SettingsSession::load(Some(&dir), None);
        assert_eq!(s.store().item_of(ConfigKey::WindowX).int_value(), 800);
        assert_eq!(s.store().item_of(ConfigKey::FontSize).int_value(), 40);
        assert!(
            s.store().item_of(ConfigKey::FontSize).fixed(),
            "fixed.config 必须钉住条目（ConfigData.cs:481-493）"
        );
        match s.set("FontSize", "21") {
            SettingsSetResult::Rejected { reason, detail, .. } => {
                assert_eq!(reason, SettingsRejectReason::Fixed);
                assert_eq!(
                    detail,
                    SettingsRejectDetail::Fixed { cause: SettingsFixedCause::ConfigPinned }
                );
            }
            other => panic!("钉住条目应拒写，实际 {other:?}"),
        }

        // 同一批文件用装载链独立重算一次：设置页与游戏必须读到同一份 EffectiveConfig。
        let mut chain_store = ConfigStore::new();
        let default_file = config_file_of("_default.config", default_body);
        let emuera_file = config_file_of("emuera.config", emuera_body);
        let fixed_file = config_file_of("_fixed.config", fixed_body);
        let _ = EmueraConfigParser::load_game_chain(
            &mut chain_store,
            Some(&default_file),
            Some(&emuera_file),
            Some(&fixed_file),
            false,
        );
        let chain_effective = EffectiveConfig::of(chain_store);
        let snapshot = s.snapshot();
        assert_eq!(
            snapshot.save_data_nos, chain_effective.save_data_nos,
            "SaveDataNos 生效值两处必须一致"
        );
        assert_eq!(snapshot.english_config_output, chain_effective.english_config_output());
        for key in [
            ConfigKey::FontSize,
            ConfigKey::LineHeight,
            ConfigKey::SaveDataNos,
            ConfigKey::MaxLog,
            ConfigKey::TextDrawingMode,
            ConfigKey::WarnFunctionOverloading,
        ] {
            let entry = snapshot
                .entries
                .iter()
                .find(|e| e.key == key.name())
                .unwrap_or_else(|| panic!("缺条目 {}", key.name()));
            let expected = match key {
                ConfigKey::TextDrawingMode => chain_effective.enum_constant(key).to_string(),
                ConfigKey::WarnFunctionOverloading => {
                    if chain_effective.warn_function_overloading {
                        "YES".to_string()
                    } else {
                        "NO".to_string()
                    }
                }
                _ => chain_effective.int(key).to_string(),
            };
            assert_eq!(entry.effective_value, expected, "{} 生效值两处不一致", key.name());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod host_builtins_p2_tests {
    use super::*;

    fn unique_dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "rusera-config-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|x| x.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&d).expect("mkdir");
        d
    }

    #[test]
    fn save_refuses_to_overwrite_undecodable_config() {
        let dir = unique_dir("badsave");
        let path = dir.join("emuera.config");
        let garbage = vec![0xFFu8, 0xFE, 0x00, 0x80];
        std::fs::write(&path, &garbage).unwrap();
        let mut s = SettingsSession::load(Some(&dir), None);
        assert!(s.diagnostics().error.is_some(), "decode failure must be diagnosed");
        let outcome = s.save();
        assert!(!outcome.written, "must not overwrite undecodable file");
        assert!(outcome.error.as_deref().unwrap_or("").contains("拒绝覆盖"), "{:?}", outcome.error);
        assert_eq!(std::fs::read(&path).unwrap(), garbage, "original bytes preserved");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_chain_and_factory_report_io_decode_errors() {
        // 出厂表解码失败必须进入 diagnostics.error，不当作缺省目标表。
        let s = SettingsSession::load(None, Some(&[0xFF, 0xFE, 0x80]));
        assert!(s.diagnostics().error.as_deref().unwrap_or("").contains("出厂"), "{:?}", s.diagnostics().error);

        // fixed 层解码失败（CSV 目录存在）不能被当作不存在。
        let dir = unique_dir("badfixed");
        std::fs::create_dir_all(dir.join("CSV")).unwrap();
        std::fs::write(dir.join("CSV").join("_fixed.config"), [0xFFu8, 0xFE, 0x80]).unwrap();
        let s = SettingsSession::load(Some(&dir), None);
        assert!(s.diagnostics().error.as_deref().unwrap_or("").contains("解码失败"), "{:?}", s.diagnostics().error);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_page_and_boot_chain_share_csv_dir_resolution() {
        // 只有小写 `csv` 目录：设置页与启动链都必须读到同一层 fixed 配置。
        let dir = unique_dir("csvdir");
        std::fs::create_dir_all(dir.join("csv")).unwrap();
        std::fs::write(dir.join("csv").join("_fixed.config"), b"FONT SIZE:33\n").unwrap();
        std::fs::write(dir.join("emuera.config"), b"FONT SIZE:18\n").unwrap();
        let s = SettingsSession::load(Some(&dir), None);
        assert_eq!(s.store().item_of(ConfigKey::FontSize).int_value(), 33);
        let boot = EffectiveConfig::load_game_config_chain(&dir);
        assert!(boot.errors.is_empty(), "{:?}", boot.errors);
        assert_eq!(boot.effective.int(ConfigKey::FontSize), 33);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod host_builtins_p3_diag_tests {
    use super::*;

    fn dir_for(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "rusera-cfg-diag-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|x| x.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(d.join("CSV")).unwrap();
        d
    }

    #[test]
    fn fixed_layer_parse_errors_are_not_reported_as_player_emuera_diagnostics() {
        // 仅 bad fixed；以及 default + 缺 emuera + bad fixed：两者都不该把 fixed 告警当玩家配置告警。
        for with_default in [false, true] {
            let dir = dir_for(if with_default { "default-fixed" } else { "only-fixed" });
            if with_default {
                std::fs::write(dir.join("CSV").join("_default.config"), b"FONT SIZE:18\n").unwrap();
            }
            std::fs::write(dir.join("CSV").join("_fixed.config"), b"FONT SIZE:not-an-int\n").unwrap();
            let s = SettingsSession::load(Some(&dir), None);
            let d = s.diagnostics();
            assert!(!d.file_exists, "emuera.config absent");
            assert_eq!(d.aborted_at_line, None, "fixed abort leaked into emuera diagnostics: {d:?}");
            assert_eq!(d.warning_count, 0, "fixed warnings leaked: {d:?}");
            assert_eq!(d.dropped_lines, 0);
            assert!(d.first_warning.is_empty());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn real_emuera_warning_is_reported_even_when_fixed_also_aborts() {
        let dir = dir_for("emuera-present");
        std::fs::write(dir.join("CSV").join("_default.config"), b"FONT SIZE:18\n").unwrap();
        std::fs::write(dir.join("emuera.config"), b"FONT SIZE:bad-player-value\n").unwrap();
        std::fs::write(dir.join("CSV").join("_fixed.config"), b"FONT SIZE:bad-fixed-value\n").unwrap();
        let s = SettingsSession::load(Some(&dir), None);
        let d = s.diagnostics();
        assert!(d.file_exists);
        assert_eq!(d.aborted_at_line, Some(1), "must be emuera's own aborted line");
        assert_eq!(d.warning_count, 1);
        assert!(!d.first_warning.is_empty(), "emuera warning message must be surfaced");
        assert_eq!(d.first_warning_key, Some(LangKey::ContainsNonNumericCharacters));
        assert_eq!(d.first_warning, "ContainsNonNumericCharacters");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod host_builtins_p3_readonly_group_tests {
    use super::*;

    #[test]
    fn non_game_group_ids_are_rejected_as_read_only_and_store_unchanged() {
        let mut s = SettingsSession::with_defaults();
        let before = s.store().snapshot();
        let r = s.set("販売アイテム数", "50");
        match &r {
            SettingsSetResult::Rejected { reason, .. } => {
                assert_eq!(*reason, SettingsRejectReason::ReadOnlyGroup, "{r:?}")
            }
            other => panic!("expected ReadOnlyGroup rejection, got {other:?}"),
        }
        assert!(!s.dirty(), "rejected write must not dirty session");
        assert_eq!(s.store().snapshot(), before);
        // 数值/布尔入口同样拒绝，不能绕过 set 写进永不落盘的组。
        match s.set_int("販売アイテム数", 50) {
            SettingsSetResult::Rejected { reason, .. } => assert_eq!(reason, SettingsRejectReason::ReadOnlyGroup),
            other => panic!("{other:?}"),
        }
        assert_eq!(s.store().snapshot(), before);
        // GAME 组照常可写。
        assert!(s.set("FontSize", "24").is_applied());
    }

    #[test]
    fn read_only_group_reason_wire_roundtrip() {
        for reason in [
            SettingsRejectReason::UnknownId,
            SettingsRejectReason::TypeMismatch,
            SettingsRejectReason::InvalidText,
            SettingsRejectReason::EmptyText,
            SettingsRejectReason::OutOfRange,
            SettingsRejectReason::Fixed,
            SettingsRejectReason::ReadOnlyGroup,
        ] {
            let code = crate::settings_wire::reject_code(reason);
            assert_eq!(crate::settings_wire::reject_from_code(code), Some(reason));
        }
    }
}

#[cfg(test)]
mod host_p3_reset_failure_tests {
    use super::*;

    #[test]
    fn reset_type_mismatch_is_counted_as_failed_not_pinned() {
        let mut s = SettingsSession::load(None, None);
        // 模拟平台/出厂缺省层给 FontSize 写错类型：assign 必返回 ConfigTypeError。
        s.factory.insert(ConfigKey::FontSize, ConfigValue::Bool(true));
        let out = s.reset(SettingsResetScope::Factory);
        assert_eq!(out.failed, 1, "类型不符必须进 failed 桶: {out:?}");
        assert_eq!(out.pinned, 0, "类型不符不得伪装成被 fixed 钉住");
        assert!(out.written > 0);
        assert_eq!(
            s.store().item_of(ConfigKey::FontSize).value().value_type(),
            ConfigValueType::Int,
            "失败的赋值不得改写原条目类型/值"
        );
    }

    #[test]
    fn reset_reply_wire_preserves_failed_bucket() {
        let o = SettingsResetOutcome { written: 17, pinned: 2, failed: 3 };
        let bytes = crate::settings_wire::encode_reset_reply(o);
        assert_eq!(crate::settings_wire::decode_reset_reply(&bytes), Some(o));
    }
}

#[cfg(test)]
mod config_port_tests {
    use super::*;
    use std::collections::{BTreeMap, HashMap, HashSet};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct MemFs {
        dirs: Mutex<HashSet<PathBuf>>,
        files: Mutex<HashMap<PathBuf, Vec<u8>>>,
    }

    impl MemFs {
        fn add_dir(&self, path: PathBuf) {
            self.dirs.lock().unwrap().insert(path);
        }

        fn add_file(&self, path: PathBuf, bytes: &[u8]) {
            self.files.lock().unwrap().insert(path, bytes.to_vec());
        }

        fn read_file(&self, path: &Path) -> Option<Vec<u8>> {
            self.files.lock().unwrap().get(path).cloned()
        }
    }

    impl ConfigFsPort for MemFs {
        fn is_dir(&self, path: &Path) -> bool {
            self.dirs.lock().unwrap().contains(path)
        }

        fn is_file(&self, path: &Path) -> bool {
            self.files.lock().unwrap().contains_key(path)
        }

        fn read(&self, path: &Path) -> Result<Option<Vec<u8>>, String> {
            Ok(self.read_file(path))
        }

        fn write_bom_atomic(&self, path: &Path, text: &str) -> Result<(), String> {
            let mut bytes = vec![0xEF, 0xBB, 0xBF];
            bytes.extend_from_slice(text.as_bytes());
            self.files.lock().unwrap().insert(path.to_path_buf(), bytes);
            Ok(())
        }
    }

    #[test]
    fn session_loads_and_saves_through_injected_fs_and_platform_defaults() {
        let fs = Arc::new(MemFs::default());
        let root = Path::new("virtual-root");
        let csv = root.join("CSV");
        fs.add_dir(csv.clone());
        fs.add_file(csv.join("_default.config"), b"FONT SIZE:26\n");
        fs.add_file(
            root.join("emuera.config"),
            b"; keep virtual comment\nFONT SIZE:22\n",
        );
        fs.add_file(csv.join("_fixed.config"), b"LINE HEIGHT:30\n");
        let defaults = BTreeMap::from([(
            ConfigKey::InfiniteLoopAlertTime,
            ConfigValue::IntValue(1_234),
        )]);
        let mut s = SettingsSession::load_with_ports(
            Some(root),
            None,
            fs.clone() as Arc<dyn ConfigFsPort>,
            defaults,
        );
        assert!(s.diagnostics().file_exists);
        assert_eq!(s.store().item_of(ConfigKey::FontSize).int_value(), 22);
        assert_eq!(s.store().item_of(ConfigKey::LineHeight).int_value(), 30);
        assert!(s.set("FontSize", "24").is_applied());
        assert!(s.set_bool("EnglishConfigOutput", true).is_applied());
        let outcome = s.save();
        assert!(outcome.written, "{:?}", outcome.error);
        assert!(!s.dirty());
        let written = fs.read_file(&root.join("emuera.config")).expect("virtual save");
        assert_eq!(&written[..3], &[0xEF, 0xBB, 0xBF]);
        let text = String::from_utf8(written[3..].to_vec()).unwrap();
        assert!(text.contains("; keep virtual comment"), "{text}");
        assert!(text.contains("FONT SIZE:24"), "{text}");

        s.reset(SettingsResetScope::Factory);
        assert_eq!(
            s.store()
                .item_of(ConfigKey::InfiniteLoopAlertTime)
                .int_value(),
            1_234,
            "reset must consume only the injected platform defaults"
        );

        let other_fs = Arc::new(MemFs::default());
        let mut other = SettingsSession::with_defaults_using(other_fs, BTreeMap::new());
        other.reset(SettingsResetScope::Factory);
        assert_eq!(
            other.store()
                .item_of(ConfigKey::InfiniteLoopAlertTime)
                .int_value(),
            5_000,
            "legacy Android calibration must not leak into a port-only session"
        );
    }
}

#[cfg(test)]
mod long_string_write_tests {
    use super::*;

    fn session() -> SettingsSession {
        SettingsSession::with_defaults()
    }

    #[test]
    fn set_long_accepts_full_i64_domain_and_rejects_wrong_kind() {
        let mut s = session();
        let value = i64::MAX - 7;
        assert!(s.set_long("LastKey", value).is_applied());
        let item = s.store().item_of(ConfigKey::LastKey);
        assert_eq!(item.value(), &ConfigValue::LongValue(value));
        assert_eq!(item.long_value(), value);
        assert!(s.changed_keys().contains(&ConfigKey::LastKey));
        match s.set_long("FontSize", 24) {
            SettingsSetResult::Rejected { reason, .. } => {
                assert_eq!(reason, SettingsRejectReason::TypeMismatch)
            }
            other => panic!("set_long on int must reject: {other:?}"),
        }
        match s.set_int("LastKey", 12) {
            SettingsSetResult::Applied { value: ConfigValue::LongValue(12), .. } => {}
            other => panic!("legacy set_int must keep accepting Long in i32 range: {other:?}"),
        }
    }

    #[test]
    fn set_string_preserves_raw_text_but_enforces_type_and_line_safety() {
        let mut s = session();
        assert!(s.set_string("FontName", "  ＭＳ ゴシック  ").is_applied());
        assert_eq!(
            s.store().item_of(ConfigKey::FontName).string_value(),
            "  ＭＳ ゴシック  "
        );
        match s.set_string("FontName", "line1\nline2") {
            SettingsSetResult::Rejected { reason, .. } => {
                assert_eq!(reason, SettingsRejectReason::InvalidText)
            }
            other => panic!("newline must reject: {other:?}"),
        }
        match s.set_string("UseMouse", "YES") {
            SettingsSetResult::Rejected { reason, .. } => {
                assert_eq!(reason, SettingsRejectReason::TypeMismatch)
            }
            other => panic!("set_string on bool must reject: {other:?}"),
        }
    }

    #[test]
    fn long_constraint_uses_i64_bounds_without_narrowing_current_value() {
        let mut spec = ConfigSpecTable::of(ConfigKey::LastKey).unwrap().clone();
        spec.gui_int_range = Some((1, i32::MAX));
        let current = ConfigValue::LongValue(i64::MAX);
        assert_eq!(
            constraint_of(&spec, &current),
            SettingsConstraint::LongBounds { min: 1, max: i64::MAX }
        );
        let bound = constraint_of(&spec, &current);
        assert!(bound.contains_long(i64::MAX));
        assert!(!bound.contains_long(0));
        assert!(matches!(
            parse_for_set(&spec, &current, &i64::MAX.to_string()),
            ParseOutcome::Ok(ConfigValue::LongValue(v)) if v == i64::MAX
        ));
        assert!(matches!(
            parse_for_set(&spec, &ConfigValue::LongValue(1), "0"),
            ParseOutcome::Fail(SettingsRejectDetail::OutOfRange {
                key: Some(ConfigKey::LastKey),
                ..
            })
        ));
    }
}
