//! `EmueraConfigParser`：`emuera.config` / `debug.config` / `_Replace.csv` 逐行文本语义。
//!
//! 对应 Kotlin `EmueraConfigParser.kt`（core-vm `config` 包）。本移植覆盖：
//! - `load_game_file` / `load_game_chain`（default → emuera → fixed 可缺省三层）
//! - `load_debug_file` / `load_replace_file`
//! - `load_override_map` / `to_override_map`
//! - `replay_chain_on` / `replay_debug_on` / `replay_replace_on`
//! - `split_read_all_lines`、`read_config_lines_from_bytes`（UTF-8 严格解码，失败回落
//!   CP932 严格解码）、`ConfigFile::strip_bom`
//! - 数据结构：`ConfigFile`、`ConfigLineStatus`、`ConfigLineRecord`、
//!   `ConfigFileLoadResult`、`ConfigWarning`、`ConfigChainRole`、`ConfigLayerPresence`、
//!   `ConfigChainLayer`、`ConfigChainLoad`、`ConfigDebugLoad`、`ConfigReplaceLoad`、
//!   `ConfigChainSource`
//!
//! 磁盘定位/读盘走 [`crate::config_io::ConfigFsPort`]；旧 `resolve_csv_dir` /
//! `read_config_layer` 只是 std 适配器的兼容入口。

use std::collections::{BTreeSet, HashMap};

use crate::item::{ConfigParseException, LangKey, TryParseOutcome};
use crate::key::ConfigKey;
use crate::spec::ConfigGroup;
use crate::store::ConfigStore;
use crate::text::{trim_kotlin, upper_kotlin};
use crate::value::ConfigValue;

/// 分析模式（原版 `-a`）下 `MaxLog` 的强制值。
pub const MAX_LOG_ANALYSIS_MODE: i32 = 10000;

/// 目录/文件名字面量（原版 `Program.CsvDir` / `ConfigData.cs` / `Process.cs`）。
pub const CSV_DIR_NAME: &str = "csv";
pub const EMUERA_CONFIG_FILE_NAME: &str = "emuera.config";
pub const EMUERA_CONFIG_CANDIDATES: [&str; 1] = [EMUERA_CONFIG_FILE_NAME];
pub const DEFAULT_CONFIG_CANDIDATES: [&str; 2] = ["_default.config", "default.config"];
pub const FIXED_CONFIG_CANDIDATES: [&str; 2] = ["_fixed.config", "fixed.config"];
/// CSV 目录候选名（大小写不敏感口径；语料实际是 `CSV`，Windows 开发根也可能是 `csv`/`CsvDir`）。
pub const CSV_DIR_CANDIDATES: [&str; 3] = ["CSV", "csv", "CsvDir"];
pub const DEBUG_DIR_NAME: &str = "debug";
pub const DEBUG_CONFIG_FILE_NAME: &str = "debug.config";
pub const REPLACE_FILE_NAME: &str = "_Replace.csv";

/// 三层配置链的 CSV 目录定位（经宿主文件端口；启动装载与设置页同源）。
pub fn resolve_csv_dir_with(
    root: &std::path::Path,
    fs: &dyn crate::config_io::ConfigFsPort,
) -> Option<std::path::PathBuf> {
    CSV_DIR_CANDIDATES
        .iter()
        .map(|name| root.join(name))
        .find(|dir| fs.is_dir(dir))
}

/// 读取目录内第一个存在的候选配置并解码。
/// 返回 `Ok(None)` = 全部候选都不存在（NotFound）；`Err` = 权限/IO 失败或解码失败
/// （调用方必须上报，不能当作「文件不存在」）。
pub fn read_config_layer_with(
    dir: &std::path::Path,
    candidates: &[&str],
    fs: &dyn crate::config_io::ConfigFsPort,
) -> Result<Option<ConfigFile>, String> {
    for name in candidates {
        let path = dir.join(name);
        match fs.read(&path) {
            Ok(Some(bytes)) => {
                let Some(text) = decode_config_bytes(&bytes) else {
                    return Err(format!(
                        "{} 解码失败（既非 UTF-8 也非 CP932）",
                        path.display()
                    ));
                };
                return Ok(Some(ConfigFile::new(
                    *name,
                    split_read_all_lines(&text),
                )));
            }
            Ok(None) => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

/// 一个待读取的配置文件：文件名（进告警定位）+ 已解码好的行（不含换行符）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigFile {
    pub name: String,
    pub lines: Vec<String>,
}

impl ConfigFile {
    pub fn new(name: impl Into<String>, lines: Vec<String>) -> ConfigFile {
        ConfigFile {
            name: name.into(),
            lines,
        }
    }

    /// 去掉行首 UTF-8 BOM（U+FEFF）；只对第 0 行调用。
    pub fn strip_bom(line: &str) -> &str {
        line.strip_prefix('\u{FEFF}').unwrap_or(line)
    }
}

/// 一行配置的处理结论（golden 判据要求逐行可判定「改了什么 / 为什么没改」）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConfigLineStatus {
    Blank,
    Comment,
    NoSeparator,
    UnmatchedKey,
    Applied,
    /// `EditorArgument` 专属：绕过 `TryParse` 的直写分支。
    DirectAssigned,
    EmptyValue,
    AlreadyFixed,
    /// 解析失败但原版静默保留旧值 —— 只有 `char` 型。
    SilentKeepDefault,
    /// 抛 `CodeEE`：转成 level-1 告警，并中止本文件剩余行。
    ParseError,
}

/// 逐行记录；`line_no` 是 1 基行号，`raw_line` 是原始行（含 BOM/空白）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigLineRecord {
    pub line_no: i32,
    pub raw_line: String,
    pub status: ConfigLineStatus,
    pub matched_key: Option<ConfigKey>,
    pub raw_value: Option<String>,
    pub error: Option<ConfigParseException>,
}

impl ConfigLineRecord {
    /// 值是否真的被这一行改变（`DIRECT_ASSIGNED` 也算）。
    pub fn changed_value(&self) -> bool {
        matches!(
            self.status,
            ConfigLineStatus::Applied | ConfigLineStatus::DirectAssigned
        )
    }
}

/// 解析告警（level 1 = 行级错误）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigWarning {
    pub file_name: String,
    pub line_no: i32,
    pub level: i32,
    /// 结构化解析错误键；玩家/日志文案由壳层渲染。
    pub lang_key: Option<LangKey>,
    pub config_key: Option<ConfigKey>,
}

/// 一个文件的读取结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigFileLoadResult {
    pub file_name: String,
    pub records: Vec<ConfigLineRecord>,
    pub warnings: Vec<ConfigWarning>,
    /// 首个抛错的行号；该行之后的所有行都不再读取。
    pub aborted_at_line: Option<i32>,
    /// 因 `aborted_at_line` 而被丢弃的行数，报告用。
    pub dropped_lines: usize,
}

impl ConfigFileLoadResult {
    pub fn applied_count(&self) -> usize {
        self.records.iter().filter(|r| r.changed_value()).count()
    }

    pub fn unmatched_keys(&self) -> Vec<&ConfigLineRecord> {
        self.records
            .iter()
            .filter(|r| r.status == ConfigLineStatus::UnmatchedKey)
            .collect()
    }

    /// 本层真正写进条目表的键（去重；来源是经过 redirect 改写后的目标键）。
    pub fn applied_keys(&self) -> BTreeSet<ConfigKey> {
        self.records
            .iter()
            .filter(|r| r.changed_value())
            .filter_map(|r| r.matched_key)
            .collect()
    }
}

/// 装载链里一层的身份 —— 决定定位目录、候选文件名与 `fix` 开关。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ConfigChainRole {
    /// `CsvDir` 下的 `default.config` 一族，最低优先级。
    Default,
    /// `ExeDir` 下的 `emuera.config`，玩家那份。
    Emuera,
    /// `CsvDir` 下的 `fixed.config` 一族，最高优先级且成功解析后钉住条目。
    Fixed,
}

impl ConfigChainRole {
    pub fn fix(self) -> bool {
        matches!(self, ConfigChainRole::Fixed)
    }

    pub fn name(self) -> &'static str {
        match self {
            ConfigChainRole::Default => "DEFAULT",
            ConfigChainRole::Emuera => "EMUERA",
            ConfigChainRole::Fixed => "FIXED",
        }
    }
}

/// 一层文件在不在 / 读不读得动。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConfigLayerPresence {
    Present,
    Absent,
    Unreadable,
}

/// 装载链里一层的读数。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigChainLayer {
    pub role: ConfigChainRole,
    pub directory: String,
    pub candidates: Vec<String>,
    pub presence: ConfigLayerPresence,
    /// 解析输入；`presence != Present` 时为 None。
    pub file: Option<ConfigFile>,
    /// 命中的磁盘路径；未命中为 None。
    pub resolved_path: Option<String>,
}

impl ConfigChainLayer {
    pub fn line_count(&self) -> usize {
        self.file.as_ref().map_or(0, |f| f.lines.len())
    }

    pub fn name(&self) -> String {
        match &self.file {
            Some(f) => f.name.clone(),
            None => self
                .candidates
                .first()
                .cloned()
                .unwrap_or_else(|| self.role.name().to_string()),
        }
    }
}

/// 一次装载链的结果：条目表 + 三层定位 + 三层逐行记录。
#[derive(Clone, Debug)]
pub struct ConfigChainLoad {
    pub store: ConfigStore,
    pub layers: Vec<ConfigChainLayer>,
    /// 只含 `Present` 的层，顺序同 `layers`。
    pub results: Vec<ConfigFileLoadResult>,
    pub csv_dir: String,
    pub analysis_mode: bool,
}

impl ConfigChainLoad {
    pub fn layer(&self, role: ConfigChainRole) -> Option<&ConfigChainLayer> {
        self.layers.iter().find(|l| l.role == role)
    }

    pub fn result(&self, role: ConfigChainRole) -> Option<&ConfigFileLoadResult> {
        let index = self.layers.iter().position(|l| l.role == role)?;
        if self.layers[index].presence != ConfigLayerPresence::Present {
            return None;
        }
        let offset = self.layers[..index]
            .iter()
            .filter(|l| l.presence == ConfigLayerPresence::Present)
            .count();
        self.results.get(offset)
    }

    pub fn default_line_count(&self) -> usize {
        self.layer(ConfigChainRole::Default).map_or(0, |l| l.line_count())
    }

    pub fn emuera_line_count(&self) -> usize {
        self.layer(ConfigChainRole::Emuera).map_or(0, |l| l.line_count())
    }

    pub fn fixed_line_count(&self) -> usize {
        self.layer(ConfigChainRole::Fixed).map_or(0, |l| l.line_count())
    }

    /// 三层各自真正写进条目表的键集（下标即 `ConfigChainRole` 顺序）。
    pub fn per_layer_keys(&self) -> Vec<BTreeSet<ConfigKey>> {
        self.layers
            .iter()
            .map(|l| {
                self.result(l.role)
                    .map(|r| r.applied_keys())
                    .unwrap_or_default()
            })
            .collect()
    }

    /// 合并后可见键集：三层写过的键的并集。
    pub fn touched_keys(&self) -> BTreeSet<ConfigKey> {
        let mut out = BTreeSet::new();
        for keys in self.per_layer_keys() {
            out.extend(keys);
        }
        out
    }

    /// 被 `fixed.config` 钉住的键。
    pub fn fixed_keys(&self) -> BTreeSet<ConfigKey> {
        self.store
            .items()
            .iter()
            .filter(|i| i.fixed())
            .map(|i| i.key())
            .collect()
    }

    /// 全部告警，按层顺序串起来。
    pub fn warnings(&self) -> Vec<&ConfigWarning> {
        self.results
            .iter()
            .flat_map(|r| r.warnings.iter())
            .collect()
    }

    /// 因解析错误而中止的层。
    pub fn aborted_layers(&self) -> Vec<&ConfigChainLayer> {
        self.layers
            .iter()
            .filter(|l| self.result(l.role).and_then(|r| r.aborted_at_line).is_some())
            .collect()
    }
}

/// 一次 `debug.config` 装载的读数。
#[derive(Clone, Debug)]
pub struct ConfigDebugLoad {
    pub store: ConfigStore,
    pub debug_dir: String,
    pub presence: ConfigLayerPresence,
    pub file: Option<ConfigFile>,
    pub resolved_path: Option<String>,
    pub result: Option<ConfigFileLoadResult>,
}

impl ConfigDebugLoad {
    pub fn applied_keys(&self) -> BTreeSet<ConfigKey> {
        self.result
            .as_ref()
            .map(|r| r.applied_keys())
            .unwrap_or_default()
    }

    pub fn aborted_at_line(&self) -> Option<i32> {
        self.result.as_ref().and_then(|r| r.aborted_at_line)
    }
}

/// 一次 `_Replace.csv` 装载的读数。
#[derive(Clone, Debug)]
pub struct ConfigReplaceLoad {
    pub store: ConfigStore,
    pub csv_dir: String,
    pub presence: ConfigLayerPresence,
    pub file: Option<ConfigFile>,
    pub resolved_path: Option<String>,
    pub result: Option<ConfigFileLoadResult>,
}

impl ConfigReplaceLoad {
    pub fn applied_keys(&self) -> BTreeSet<ConfigKey> {
        self.result
            .as_ref()
            .map(|r| r.applied_keys())
            .unwrap_or_default()
    }

    pub fn aborted_at_line(&self) -> Option<i32> {
        self.result.as_ref().and_then(|r| r.aborted_at_line)
    }
}

/// 「开局就把三层链读到手」的宿主能力（Kotlin `ConfigChainSource`）。
pub trait ConfigChainSource {
    fn config_chain(&self) -> &ConfigChainLoad;

    fn config_debug(&self) -> Option<&ConfigDebugLoad> {
        None
    }

    /// 把本宿主读到的链重放进 `store`（default → emuera → fixed，调试层再叠，
    /// `_Replace.csv` 最后叠），返回重放进 `store` 的那条链。
    fn apply_chain_to(&self, store: ConfigStore) -> ConfigChainLoad;
}

/// `emuera.config` 一族文件的读取器（Kotlin `object EmueraConfigParser`）。
pub struct EmueraConfigParser;

impl EmueraConfigParser {
    /// 读主文件（`emuera.config` 及 `default.config` / `fixed.config` 同族）。
    pub fn load_game_file(
        file: &ConfigFile,
        store: &mut ConfigStore,
        fix: bool,
        analysis_mode: bool,
    ) -> ConfigFileLoadResult {
        Self::load_config_file(file, store, fix, analysis_mode, false, resolve_game)
    }

    fn load_config_file(
        file: &ConfigFile,
        store: &mut ConfigStore,
        fix: bool,
        analysis_mode: bool,
        split_value_on_first_colon: bool,
        resolve: fn(&ConfigStore, &str) -> Option<ConfigKey>,
    ) -> ConfigFileLoadResult {
        let mut records: Vec<ConfigLineRecord> = Vec::with_capacity(file.lines.len());
        let mut warnings: Vec<ConfigWarning> = Vec::new();
        for (index, raw_line) in file.lines.iter().enumerate() {
            let line_no = (index + 1) as i32;
            let text: &str = if index == 0 {
                ConfigFile::strip_bom(raw_line)
            } else {
                raw_line.as_str()
            };
            if text.is_empty() {
                records.push(record(line_no, raw_line, ConfigLineStatus::Blank));
                continue;
            }
            if text.starts_with(';') {
                records.push(record(line_no, raw_line, ConfigLineStatus::Comment));
                continue;
            }
            let parts: Vec<&str> = if split_value_on_first_colon {
                match text.find(':') {
                    Some(cut) => vec![&text[..cut], &text[cut + 1..]],
                    None => Vec::new(),
                }
            } else {
                text.split(':').collect()
            };
            if parts.len() < 2 {
                records.push(record(line_no, raw_line, ConfigLineStatus::NoSeparator));
                continue;
            }
            let upper_key = upper_kotlin(&trim_kotlin(parts[0]));
            let Some(item_key) = resolve(store, &upper_key) else {
                records.push(record(line_no, raw_line, ConfigLineStatus::UnmatchedKey));
                continue;
            };
            let redirect_key = store
                .item(item_key)
                .and_then(|i| i.spec().redirect_on_read_to);
            if let Some(rk) = redirect_key {
                if store.item(rk).is_none() {
                    records.push(with_key_value(
                        line_no,
                        raw_line,
                        ConfigLineStatus::UnmatchedKey,
                        item_key,
                        Some(parts[1]),
                    ));
                    continue;
                }
            }
            let target_key = redirect_key.unwrap_or(item_key);
            let mut value: String = parts[1].to_string();
            if target_key == ConfigKey::TextEditor && parts.len() > 2 {
                value = rejoin_text_editor_value(&parts);
            }
            if target_key == ConfigKey::EditorArgument {
                let applied = store
                    .item_of_mut(target_key)
                    .assign(ConfigValue::StringValue(parts[1].to_string()))
                    .unwrap_or(false);
                records.push(with_key_value(
                    line_no,
                    raw_line,
                    if applied {
                        ConfigLineStatus::DirectAssigned
                    } else {
                        ConfigLineStatus::AlreadyFixed
                    },
                    target_key,
                    Some(parts[1]),
                ));
                continue;
            }
            if target_key == ConfigKey::MaxLog && analysis_mode {
                value = MAX_LOG_ANALYSIS_MODE.to_string();
            }
            let outcome = store
                .item_of_mut(target_key)
                .try_parse(Some(&value), line_no);
            let status = match outcome {
                TryParseOutcome::Applied => {
                    if fix {
                        let item = store.item_of_mut(target_key);
                        if item.spec().value_type.try_parse_returns_true() {
                            item.set_fixed(true);
                        }
                    }
                    ConfigLineStatus::Applied
                }
                TryParseOutcome::NotParsedEmptyValue => ConfigLineStatus::EmptyValue,
                TryParseOutcome::NotParsedFixed => ConfigLineStatus::AlreadyFixed,
                TryParseOutcome::NotParsedSilently => ConfigLineStatus::SilentKeepDefault,
                TryParseOutcome::Failed { error, .. } => {
                    warnings.push(ConfigWarning {
                        file_name: file.name.clone(),
                        line_no,
                        level: 1,
                        lang_key: Some(error.lang_key),
                        config_key: Some(target_key),
                    });
                    records.push(ConfigLineRecord {
                        line_no,
                        raw_line: raw_line.clone(),
                        status: ConfigLineStatus::ParseError,
                        matched_key: Some(target_key),
                        raw_value: Some(value),
                        error: Some(error),
                    });
                    return ConfigFileLoadResult {
                        file_name: file.name.clone(),
                        records,
                        warnings,
                        aborted_at_line: Some(line_no),
                        dropped_lines: file.lines.len().saturating_sub(line_no as usize),
                    };
                }
            };
            records.push(with_key_value(
                line_no,
                raw_line,
                status,
                target_key,
                Some(&value),
            ));
        }
        ConfigFileLoadResult {
            file_name: file.name.clone(),
            records,
            warnings,
            aborted_at_line: None,
            dropped_lines: 0,
        }
    }

    /// 原版主文件链：`default` → `emuera` → `fixed`（缺哪个传 None）。
    pub fn load_game_chain(
        store: &mut ConfigStore,
        default_file: Option<&ConfigFile>,
        emuera_file: Option<&ConfigFile>,
        fixed_file: Option<&ConfigFile>,
        analysis_mode: bool,
    ) -> Vec<ConfigFileLoadResult> {
        let mut results = Vec::with_capacity(3);
        if let Some(f) = default_file {
            results.push(Self::load_game_file(f, store, false, analysis_mode));
        }
        if let Some(f) = emuera_file {
            results.push(Self::load_game_file(f, store, false, analysis_mode));
        }
        if let Some(f) = fixed_file {
            results.push(Self::load_game_file(f, store, true, analysis_mode));
        }
        results
    }

    /// 把一次装载链已读到的三层内容重放到另一份条目表上。
    pub fn replay_chain_on(
        load: &ConfigChainLoad,
        store: &mut ConfigStore,
        analysis_mode: Option<bool>,
    ) -> Vec<ConfigFileLoadResult> {
        let analysis_mode = analysis_mode.unwrap_or(load.analysis_mode);
        let mut results = Vec::with_capacity(load.results.len());
        for layer in &load.layers {
            let Some(file) = &layer.file else {
                continue;
            };
            results.push(Self::load_game_file(
                file,
                store,
                layer.role.fix(),
                analysis_mode,
            ));
        }
        results
    }

    /// 把「键 → 原文值」的内存覆盖表当成一层读进 `store`（主文件链的降级通道）。
    ///
    /// `overrides` 按给定顺序迭代（等价 Kotlin `Map` 的迭代序），摊平成
    /// `key:value` 行；只在首个冒号处切分。GAME 组落空后在 REPLACE 组按英文标签补一次。
    pub fn load_override_map(
        store: &mut ConfigStore,
        name: &str,
        overrides: &[(String, String)],
        fix: bool,
        analysis_mode: bool,
    ) -> ConfigFileLoadResult {
        let lines: Vec<String> = overrides
            .iter()
            .map(|(k, v)| format!("{}:{}", k, v))
            .collect();
        let file = ConfigFile::new(name, lines);
        Self::load_config_file(
            &file,
            store,
            fix,
            analysis_mode,
            true,
            resolve_override,
        )
    }

    /// 装载链 → 「键 → 原文值」覆盖表（`loadOverrideMap` 的逆向）。
    ///
    /// 层序即优先级：后写层覆盖前写层；replace 在位时最后摊 REPLACE 层。键取
    /// `spec.upperEnLabel`，值取原文 `trim` 后；只收 `changedValue` 的行。
    /// 返回保持插入序的有序映射（重复键更新原位置，等价 `LinkedHashMap.put`）。
    pub fn to_override_map(
        load: &ConfigChainLoad,
        replace: Option<&ConfigReplaceLoad>,
    ) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        let mut positions: HashMap<String, usize> = HashMap::new();
        let mut put = |key: String, value: String| {
            if let Some(&index) = positions.get(&key) {
                out[index].1 = value;
            } else {
                positions.insert(key.clone(), out.len());
                out.push((key, value));
            }
        };
        for result in &load.results {
            for record in &result.records {
                if !record.changed_value() {
                    continue;
                }
                let (Some(key), Some(raw)) = (record.matched_key, record.raw_value.as_ref())
                else {
                    continue;
                };
                let Some(item) = load.store.item(key) else {
                    continue;
                };
                put(item.spec().upper_en_label().to_string(), trim_kotlin(raw));
            }
        }
        if let Some(replace) = replace {
            if let Some(result) = &replace.result {
                for record in &result.records {
                    if !record.changed_value() {
                        continue;
                    }
                    let (Some(key), Some(raw)) =
                        (record.matched_key, record.raw_value.as_ref())
                    else {
                        continue;
                    };
                    let Some(item) = replace.store.item(key) else {
                        continue;
                    };
                    put(item.spec().upper_en_label().to_string(), trim_kotlin(raw));
                }
            }
        }
        out
    }

    /// 读出一个配置文件的全部行（字节入口）：严格 UTF-8，失败回落严格 CP932。
    /// 两者都失败返回 None（对应原版读不动时的静默跳过）。
    pub fn read_config_lines_from_bytes(bytes: &[u8]) -> Option<Vec<String>> {
        let text = decode_config_bytes(bytes)?;
        Some(split_read_all_lines(&text))
    }

    /// `debug.config`（只查 DEBUG 组；不认英文标签；永不钉位；出错仍返回已读记录）。
    pub fn load_debug_file(file: &ConfigFile, store: &mut ConfigStore) -> ConfigFileLoadResult {
        let mut records: Vec<ConfigLineRecord> = Vec::with_capacity(file.lines.len());
        let mut warnings: Vec<ConfigWarning> = Vec::new();
        for (index, raw_line) in file.lines.iter().enumerate() {
            let line_no = (index + 1) as i32;
            let text: &str = if index == 0 {
                ConfigFile::strip_bom(raw_line)
            } else {
                raw_line.as_str()
            };
            if text.is_empty() || text.starts_with(';') {
                let status = if text.is_empty() {
                    ConfigLineStatus::Blank
                } else {
                    ConfigLineStatus::Comment
                };
                records.push(record(line_no, raw_line, status));
                continue;
            }
            let parts: Vec<&str> = text.split(':').collect();
            if parts.len() < 2 {
                records.push(record(line_no, raw_line, ConfigLineStatus::NoSeparator));
                continue;
            }
            let upper = upper_kotlin(&trim_kotlin(parts[0]));
            let Some(key) = store.resolve_debug_key(&upper).map(|i| i.key()) else {
                records.push(record(line_no, raw_line, ConfigLineStatus::UnmatchedKey));
                continue;
            };
            let outcome = store.item_of_mut(key).try_parse(Some(parts[1]), line_no);
            if let TryParseOutcome::Failed { error, .. } = outcome {
                warnings.push(ConfigWarning {
                    file_name: file.name.clone(),
                    line_no,
                    level: 1,
                    lang_key: Some(error.lang_key),
                    config_key: Some(key),
                });
                records.push(ConfigLineRecord {
                    line_no,
                    raw_line: raw_line.clone(),
                    status: ConfigLineStatus::ParseError,
                    matched_key: Some(key),
                    raw_value: Some(parts[1].to_string()),
                    error: Some(error),
                });
                return ConfigFileLoadResult {
                    file_name: file.name.clone(),
                    records,
                    warnings,
                    aborted_at_line: Some(line_no),
                    dropped_lines: file.lines.len().saturating_sub(line_no as usize),
                };
            }
            let status = match outcome {
                TryParseOutcome::Applied => ConfigLineStatus::Applied,
                TryParseOutcome::NotParsedEmptyValue => ConfigLineStatus::EmptyValue,
                TryParseOutcome::NotParsedFixed => ConfigLineStatus::AlreadyFixed,
                _ => ConfigLineStatus::SilentKeepDefault,
            };
            records.push(with_key_value(
                line_no,
                raw_line,
                status,
                key,
                Some(parts[1]),
            ));
        }
        ConfigFileLoadResult {
            file_name: file.name.clone(),
            records,
            warnings,
            aborted_at_line: None,
            dropped_lines: 0,
        }
    }

    /// `_Replace.csv`（REPLACE 组 16 条的唯一写入口）。
    ///
    /// 与主文件链的四处不同：整行 trim；分隔符为 `,` 或 `:` 任一；值取首个分隔符之后
    /// 到行尾的原文（冒号/逗号保留）；值为空白时整行跳过。永不钉位。
    pub fn load_replace_file(file: &ConfigFile, store: &mut ConfigStore) -> ConfigFileLoadResult {
        Self::load_replace_file_with_raw_map(file, store).0
    }

    /// 同 [`Self::load_replace_file`]，并返回解析器同源产出的原始键值覆盖表
    /// （大写键 → trim 后值）；宿主投影 GETCONFIG 直接用此表，不再手写第二套 CSV 拆分。
    pub fn load_replace_file_with_raw_map(
        file: &ConfigFile,
        store: &mut ConfigStore,
    ) -> (ConfigFileLoadResult, std::collections::HashMap<String, String>) {
        let mut records: Vec<ConfigLineRecord> = Vec::with_capacity(file.lines.len());
        let mut warnings: Vec<ConfigWarning> = Vec::new();
        let mut raw_map = std::collections::HashMap::new();
        for (index, raw_line) in file.lines.iter().enumerate() {
            let line_no = (index + 1) as i32;
            let base: &str = if index == 0 {
                ConfigFile::strip_bom(raw_line)
            } else {
                raw_line.as_str()
            };
            let trimmed = trim_kotlin(base);
            if trimmed.is_empty() {
                records.push(record(line_no, raw_line, ConfigLineStatus::Blank));
                continue;
            }
            if trimmed.starts_with(';') {
                records.push(record(line_no, raw_line, ConfigLineStatus::Comment));
                continue;
            }
            let Some(delim) = trimmed.find([',', ':']) else {
                records.push(record(line_no, raw_line, ConfigLineStatus::NoSeparator));
                continue;
            };
            let key_part = &trimmed[..delim];
            // 值从首个分隔符之后到行尾（原版用 parts[0].length + 1，分隔符为单字节 ASCII）。
            let value = &trimmed[delim + 1..];
            if trim_kotlin(value).is_empty() {
                records.push(ConfigLineRecord {
                    line_no,
                    raw_line: raw_line.clone(),
                    status: ConfigLineStatus::EmptyValue,
                    matched_key: None,
                    raw_value: Some(value.to_string()),
                    error: None,
                });
                continue;
            }
            let upper = upper_kotlin(&trim_kotlin(key_part));
            raw_map.insert(upper.clone(), trim_kotlin(value).to_string());
            let Some(key) = store.resolve_replace_key(&upper).map(|i| i.key()) else {
                records.push(ConfigLineRecord {
                    line_no,
                    raw_line: raw_line.clone(),
                    status: ConfigLineStatus::UnmatchedKey,
                    matched_key: None,
                    raw_value: Some(value.to_string()),
                    error: None,
                });
                continue;
            };
            let outcome = store.item_of_mut(key).try_parse(Some(value), line_no);
            if let TryParseOutcome::Failed { error, .. } = outcome {
                warnings.push(ConfigWarning {
                    file_name: file.name.clone(),
                    line_no,
                    level: 1,
                    lang_key: Some(error.lang_key),
                    config_key: Some(key),
                });
                records.push(ConfigLineRecord {
                    line_no,
                    raw_line: raw_line.clone(),
                    status: ConfigLineStatus::ParseError,
                    matched_key: Some(key),
                    raw_value: Some(value.to_string()),
                    error: Some(error),
                });
                return (
                    ConfigFileLoadResult {
                        file_name: file.name.clone(),
                        records,
                        warnings,
                        aborted_at_line: Some(line_no),
                        dropped_lines: file.lines.len().saturating_sub(line_no as usize),
                    },
                    raw_map,
                );
            }
            let status = match outcome {
                TryParseOutcome::Applied => ConfigLineStatus::Applied,
                TryParseOutcome::NotParsedEmptyValue => ConfigLineStatus::EmptyValue,
                TryParseOutcome::NotParsedFixed => ConfigLineStatus::AlreadyFixed,
                _ => ConfigLineStatus::SilentKeepDefault,
            };
            records.push(with_key_value(line_no, raw_line, status, key, Some(value)));
        }
        (
            ConfigFileLoadResult {
                file_name: file.name.clone(),
                records,
                warnings,
                aborted_at_line: None,
                dropped_lines: 0,
            },
            raw_map,
        )
    }

    /// 把一次 debug 层重放到另一份条目表（缺文件/读不动时无事发生）。
    pub fn replay_debug_on(
        load: &ConfigDebugLoad,
        store: &mut ConfigStore,
    ) -> Option<ConfigFileLoadResult> {
        let file = load.file.as_ref()?;
        Some(Self::load_debug_file(file, store))
    }

    /// 把一次 Replace 层重放到另一份条目表（幂等；缺文件/读不动时无事发生）。
    pub fn replay_replace_on(
        load: &ConfigReplaceLoad,
        store: &mut ConfigStore,
    ) -> Option<ConfigFileLoadResult> {
        let file = load.file.as_ref()?;
        Some(Self::load_replace_file(file, store))
    }
}

fn record(line_no: i32, raw_line: &str, status: ConfigLineStatus) -> ConfigLineRecord {
    ConfigLineRecord {
        line_no,
        raw_line: raw_line.to_string(),
        status,
        matched_key: None,
        raw_value: None,
        error: None,
    }
}

fn with_key_value(
    line_no: i32,
    raw_line: &str,
    status: ConfigLineStatus,
    key: ConfigKey,
    raw_value: Option<&str>,
) -> ConfigLineRecord {
    ConfigLineRecord {
        line_no,
        raw_line: raw_line.to_string(),
        status,
        matched_key: Some(key),
        raw_value: raw_value.map(str::to_string),
        error: None,
    }
}

fn resolve_game(store: &ConfigStore, upper: &str) -> Option<ConfigKey> {
    store.resolve_game_key(upper).map(|i| i.key())
}

/// 覆盖表通道的解析器：GAME 组标签，落空后再在 REPLACE 组按 `upperEnLabel` 匹配。
fn resolve_override(store: &ConfigStore, upper: &str) -> Option<ConfigKey> {
    if let Some(item) = store.resolve_game_key(upper) {
        return Some(item.key());
    }
    store
        .items()
        .iter()
        .find(|i| i.spec().group == ConfigGroup::Replace && upper == i.spec().upper_en_label())
        .map(|i| i.key())
}

/// `TextEditor` 的含冒号值重拼（`ConfigData.cs:548-563` 口径）：
/// 第 3 段以 `\` 开头才拼回；段数 > 3 时第 4 段起无条件拼回。
fn rejoin_text_editor_value(parts: &[&str]) -> String {
    let mut value = parts[1].to_string();
    if parts[2].starts_with('\\') {
        value.push(':');
        value.push_str(parts[2]);
    }
    if parts.len() > 3 {
        for part in &parts[3..] {
            value.push(':');
            value.push_str(part);
        }
    }
    value
}

/// `File.ReadAllLines` 行切分：`\r\n` / `\r` / `\n` 都是行尾；末尾换行不产生尾随空行；
/// 空文本给 0 行。
pub fn split_read_all_lines(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let bytes = text.as_bytes();
    let mut out: Vec<String> = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\r' || b == b'\n' {
            out.push(text[start..i].to_string());
            if b == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 1; // CRLF 算一个行尾
            }
            start = i + 1;
        }
        i += 1;
    }
    if start < bytes.len() {
        out.push(text[start..].to_string());
    }
    out
}

/// 配置文件字节解码：严格 UTF-8 成功即用；失败回落严格 CP932（Shift-JIS）；
/// 两者都失败 → None。BOM 保留在文本首个字符上，由 `ConfigFile::strip_bom` 在解析时剥。
pub fn decode_config_bytes(bytes: &[u8]) -> Option<String> {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return Some(s.to_string());
    }
    let units = rusera_vm_text::cp932::decode_strict(bytes).ok()?;
    String::from_utf16(&units).ok()
}

/// 从 `ConfigStore` 的 `ConfigSpec` 便捷构造一层（测试/宿主装配用）。
pub fn make_layer(
    role: ConfigChainRole,
    directory: &str,
    candidates: &[&str],
    file: Option<ConfigFile>,
    resolved_path: Option<String>,
) -> ConfigChainLayer {
    let presence = if file.is_some() {
        ConfigLayerPresence::Present
    } else {
        ConfigLayerPresence::Absent
    };
    ConfigChainLayer {
        role,
        directory: directory.to_string(),
        candidates: candidates.iter().map(|s| s.to_string()).collect(),
        presence,
        file,
        resolved_path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::ConfigValue;

    fn file(name: &str, lines: &[&str]) -> ConfigFile {
        ConfigFile::new(name, lines.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn blank_comment_no_separator_unknown_are_recorded() {
        let mut store = ConfigStore::new();
        let f = file(
            "emuera.config",
            &[
                "",
                "; comment",
                "  ; not a comment",
                "NoSuch:1",
                "Font size:30",
            ],
        );
        let res = EmueraConfigParser::load_game_file(&f, &mut store, false, false);
        let statuses: Vec<ConfigLineStatus> =
            res.records.iter().map(|r| r.status).collect();
        assert_eq!(
            statuses,
            vec![
                ConfigLineStatus::Blank,
                ConfigLineStatus::Comment,
                ConfigLineStatus::NoSeparator,
                ConfigLineStatus::UnmatchedKey,
                ConfigLineStatus::Applied,
            ]
        );
        assert_eq!(res.applied_count(), 1);
        assert_eq!(res.unmatched_keys().len(), 1);
        assert_eq!(res.unmatched_keys()[0].line_no, 4);
        assert!(res.warnings.is_empty());
        assert!(res.aborted_at_line.is_none());
        assert_eq!(store.item_of(ConfigKey::FontSize).int_value(), 30);
        assert_eq!(res.applied_keys().into_iter().collect::<Vec<_>>(), vec![ConfigKey::FontSize]);
    }

    #[test]
    fn bom_stripped_only_on_first_line() {
        let mut store = ConfigStore::new();
        let f = file(
            "emuera.config",
            &["\u{FEFF}Font size:20", "\u{FEFF}Font size:25"],
        );
        let res = EmueraConfigParser::load_game_file(&f, &mut store, false, false);
        assert_eq!(res.records[0].status, ConfigLineStatus::Applied);
        assert_eq!(res.records[0].matched_key, Some(ConfigKey::FontSize));
        // 第二行的 BOM 留在键里 → 不匹配；raw_line 始终保留 BOM。
        assert_eq!(res.records[1].status, ConfigLineStatus::UnmatchedKey);
        assert_eq!(res.records[1].raw_line, "\u{FEFF}Font size:25");
        assert_eq!(store.item_of(ConfigKey::FontSize).int_value(), 20);
    }

    #[test]
    fn fixed_parse_pins_int_but_not_enum_quirk() {
        let mut store = ConfigStore::new();
        let f = file(
            "fixed.config",
            &["Font size:20", "Font size:25", "Reduce argument on load:YES"],
        );
        let res = EmueraConfigParser::load_game_file(&f, &mut store, true, false);
        assert_eq!(res.records[0].status, ConfigLineStatus::Applied);
        assert!(res.records[0].changed_value());
        assert!(store.item_of(ConfigKey::FontSize).fixed());
        assert_eq!(store.item_of(ConfigKey::FontSize).int_value(), 20);
        // 第二行被钉位挡住：已固定值保持 20，且不视为改值。
        assert_eq!(res.records[1].status, ConfigLineStatus::AlreadyFixed);
        assert!(!res.records[1].changed_value());
        // 枚举行解析成功但 TryParse 返回 false（ConfigItem.cs:172-212 的 flag 不含枚举分支）
        // → 值写入 YES，但不钉位。
        assert_eq!(res.records[2].status, ConfigLineStatus::Applied);
        assert_eq!(
            store.item_of(ConfigKey::ReduceArgumentOnLoad).value(),
            &ConfigValue::EnumValue {
                kind: crate::value::ConfigEnumKind::ReduceArgumentOnLoad,
                constant: "YES".to_string(),
            }
        );
        assert!(!store.item_of(ConfigKey::ReduceArgumentOnLoad).fixed());
    }

    #[test]
    fn parse_error_aborts_and_drops_tail() {
        let mut store = ConfigStore::new();
        store
            .item_of_mut(ConfigKey::FontSize)
            .try_parse(Some("20"), 1);
        let f = file(
            "emuera.config",
            &["Font size:30", "Font size:abc", "Window width:900"],
        );
        let res = EmueraConfigParser::load_game_file(&f, &mut store, false, false);
        // 第一行 30 生效，第二行解析失败 → 中止，第三行不读。
        assert_eq!(res.records.len(), 2);
        assert_eq!(res.records[1].status, ConfigLineStatus::ParseError);
        assert!(res.records[1].error.is_some());
        assert_eq!(res.aborted_at_line, Some(2));
        assert_eq!(res.dropped_lines, 1);
        assert_eq!(res.warnings.len(), 1);
        let w = &res.warnings[0];
        assert_eq!((w.line_no, w.level, w.config_key), (2, 1, Some(ConfigKey::FontSize)));
        assert_eq!(w.lang_key, Some(LangKey::ContainsNonNumericCharacters));
        // 失败行保留旧值 30；第三行未读。
        assert_eq!(store.item_of(ConfigKey::FontSize).int_value(), 30);
        assert_eq!(store.item_of(ConfigKey::WindowX).int_value(), 760);
    }

    #[test]
    fn redirect_compati_drawline_targets_linefeed_as_1739() {
        let mut store = ConfigStore::new();
        let f = file(
            "emuera.config",
            &["DRAWLINEを常に新しい行で行う:YES"],
        );
        let res = EmueraConfigParser::load_game_file(&f, &mut store, true, false);
        assert_eq!(res.records[0].status, ConfigLineStatus::Applied);
        assert_eq!(
            res.records[0].matched_key,
            Some(ConfigKey::CompatiLinefeedAs1739)
        );
        assert_eq!(res.applied_keys().into_iter().collect::<Vec<_>>(), vec![ConfigKey::CompatiLinefeedAs1739]);
        assert!(store.item_of(ConfigKey::CompatiLinefeedAs1739).bool_value());
        // 钉位落在目标条目上，不是重定向源。
        assert!(store.item_of(ConfigKey::CompatiLinefeedAs1739).fixed());
        assert!(!store.item_of(ConfigKey::CompatiDRAWLINE).fixed());
        assert!(!store.item_of(ConfigKey::CompatiDRAWLINE).bool_value());
    }

    #[test]
    fn text_editor_value_rejoin_keeps_kotlin_colon_quirks() {
        let mut store = ConfigStore::new();
        let f = file(
            "emuera.config",
            &[
                "Text editor:C:\\tools\\ed.exe --arg:x",
                "Text editor:C:/a:b",
                "Text editor:notepad",
            ],
        );
        let res = EmueraConfigParser::load_game_file(&f, &mut store, false, false);
        let te = store.item_of(ConfigKey::TextEditor);
        // 第三行最后生效。
        assert_eq!(te.value(), &ConfigValue::StringValue("notepad".to_string()));
        assert_eq!(res.records[0].raw_value.as_deref(), Some("C:\\tools\\ed.exe --arg:x"));
        // C:/a:b：第 3 段不以反斜杠开头，但段数 >3 时从第 4 段起无条件拼回 → "C:b"。
        assert_eq!(res.records[1].raw_value.as_deref(), Some("C:b"));
        assert_eq!(res.records[2].status, ConfigLineStatus::Applied);
        // 单独验证第一行的生效值。
        let mut s2 = ConfigStore::new();
        let f1 = file("emuera.config", &["Text editor:C:\\tools\\ed.exe --arg:x"]);
        EmueraConfigParser::load_game_file(&f1, &mut s2, false, false);
        assert_eq!(
            s2.item_of(ConfigKey::TextEditor).string_value(),
            "C:\\tools\\ed.exe --arg:x"
        );
    }

    #[test]
    fn editor_argument_direct_assign_is_untrimmed_and_never_fixed() {
        let mut store = ConfigStore::new();
        let f = file(
            "fixed.config",
            &["Text editor command line arguments:  +foo "],
        );
        let res = EmueraConfigParser::load_game_file(&f, &mut store, true, false);
        assert_eq!(res.records[0].status, ConfigLineStatus::DirectAssigned);
        assert!(res.records[0].changed_value());
        assert_eq!(
            store.item_of(ConfigKey::EditorArgument).string_value(),
            "  +foo "
        );
        assert!(!store.item_of(ConfigKey::EditorArgument).fixed());
        // 值段含冒号时直写只取 parts[1]（全冒号切分），不重拼。
        let mut s2 = ConfigStore::new();
        let f2 = file("emuera.config", &["Text editor command line arguments:--in:out"]);
        EmueraConfigParser::load_game_file(&f2, &mut s2, false, false);
        assert_eq!(s2.item_of(ConfigKey::EditorArgument).string_value(), "--in");
    }

    #[test]
    fn analysis_mode_overrides_max_log() {
        let mut s_normal = ConfigStore::new();
        let f = file("emuera.config", &["Max history log lines:500"]);
        let r1 = EmueraConfigParser::load_game_file(&f, &mut s_normal, false, false);
        assert_eq!(s_normal.item_of(ConfigKey::MaxLog).int_value(), 500);
        assert_eq!(r1.records[0].raw_value.as_deref(), Some("500"));
        let mut s_analysis = ConfigStore::new();
        let r2 = EmueraConfigParser::load_game_file(&f, &mut s_analysis, false, true);
        assert_eq!(s_analysis.item_of(ConfigKey::MaxLog).int_value(), MAX_LOG_ANALYSIS_MODE);
        assert_eq!(r2.records[0].raw_value.as_deref(), Some("10000"));
    }

    #[test]
    fn game_chain_precedence_and_pinning() {
        let mut store = ConfigStore::new();
        let default = file("default.config", &["Font size:20", "Window width:800"]);
        let emuera = file("emuera.config", &["FONT SIZE:30"]);
        let fixed = file("fixed.config", &["Font size:40", "Skip frames:7"]);
        let results = EmueraConfigParser::load_game_chain(
            &mut store,
            Some(&default),
            Some(&emuera),
            Some(&fixed),
            false,
        );
        assert_eq!(results.len(), 3);
        assert_eq!(store.item_of(ConfigKey::FontSize).int_value(), 40);
        assert!(store.item_of(ConfigKey::FontSize).fixed());
        assert_eq!(store.item_of(ConfigKey::WindowX).int_value(), 800);
        assert!(!store.item_of(ConfigKey::WindowX).fixed());
        assert_eq!(store.item_of(ConfigKey::SkipFrame).int_value(), 7);
        assert!(store.item_of(ConfigKey::SkipFrame).fixed());

        let layers = vec![
            make_layer(
                ConfigChainRole::Default,
                "csv",
                &DEFAULT_CONFIG_CANDIDATES,
                Some(default),
                Some("csv/default.config".to_string()),
            ),
            make_layer(
                ConfigChainRole::Emuera,
                "",
                &EMUERA_CONFIG_CANDIDATES,
                Some(emuera),
                Some("emuera.config".to_string()),
            ),
            make_layer(
                ConfigChainRole::Fixed,
                "csv",
                &FIXED_CONFIG_CANDIDATES,
                Some(fixed),
                Some("csv/fixed.config".to_string()),
            ),
        ];
        let load = ConfigChainLoad {
            store: store.clone(),
            layers,
            results: results.clone(),
            csv_dir: "csv".to_string(),
            analysis_mode: false,
        };
        assert_eq!(load.default_line_count(), 2);
        assert_eq!(load.emuera_line_count(), 1);
        assert_eq!(load.fixed_line_count(), 2);
        assert_eq!(load.result(ConfigChainRole::Default).unwrap().applied_count(), 2);
        assert_eq!(load.result(ConfigChainRole::Emuera).unwrap().applied_count(), 1);
        assert_eq!(load.result(ConfigChainRole::Fixed).unwrap().applied_count(), 2);
        assert_eq!(
            load.fixed_keys().into_iter().collect::<Vec<_>>(),
            vec![ConfigKey::FontSize, ConfigKey::SkipFrame]
        );
        let touched = load.touched_keys();
        assert!(touched.contains(&ConfigKey::WindowX));
        assert!(touched.contains(&ConfigKey::FontSize));
        assert!(touched.contains(&ConfigKey::SkipFrame));
        assert!(load.aborted_layers().is_empty());

        // replay 到全新 store：同层序、同 fix 开关。
        let mut replayed = ConfigStore::new();
        let out = EmueraConfigParser::replay_chain_on(&load, &mut replayed, None);
        assert_eq!(out.len(), 3);
        assert_eq!(replayed.item_of(ConfigKey::FontSize).int_value(), 40);
        assert!(replayed.item_of(ConfigKey::FontSize).fixed());
        assert_eq!(replayed.item_of(ConfigKey::WindowX).int_value(), 800);
        assert_eq!(replayed.item_of(ConfigKey::SkipFrame).int_value(), 7);
        assert!(replayed.item_of(ConfigKey::SkipFrame).fixed());
    }

    #[test]
    fn chain_absent_layer_result_is_none() {
        let store = ConfigStore::new();
        let load = ConfigChainLoad {
            store,
            layers: vec![make_layer(
                ConfigChainRole::Emuera,
                "csv",
                &EMUERA_CONFIG_CANDIDATES,
                None,
                None,
            )],
            results: Vec::new(),
            csv_dir: "csv".to_string(),
            analysis_mode: false,
        };
        assert_eq!(
            load.layer(ConfigChainRole::Emuera).unwrap().presence,
            ConfigLayerPresence::Absent
        );
        assert!(load.result(ConfigChainRole::Emuera).is_none());
        assert_eq!(load.default_line_count(), 0);
        let mut target = ConfigStore::new();
        assert!(EmueraConfigParser::replay_chain_on(&load, &mut target, None).is_empty());
    }

    #[test]
    fn replace_file_semantics() {
        let mut store = ConfigStore::new();
        let f = file(
            "_Replace.csv",
            &[
                "\u{FEFF}  ; indented comment",
                "",
                "お金の単位 , ￥",
                "販売アイテム数: 50",
                "DRAWLINE文字:abc,def",
                "Currency symbol:€",
                "Max shop item storage:9",
            ],
        );
        let res = EmueraConfigParser::load_replace_file(&f, &mut store);
        let statuses: Vec<ConfigLineStatus> =
            res.records.iter().map(|r| r.status).collect();
        assert_eq!(
            statuses,
            vec![
                ConfigLineStatus::Comment,
                ConfigLineStatus::Blank,
                ConfigLineStatus::Applied,
                ConfigLineStatus::Applied,
                ConfigLineStatus::Applied,
                ConfigLineStatus::UnmatchedKey,
                ConfigLineStatus::UnmatchedKey,
            ]
        );
        assert_eq!(
            store.item_of(ConfigKey::MoneyLabel).string_value(),
            "￥"
        );
        assert_eq!(store.item_of(ConfigKey::MaxShopItem).int_value(), 50);
        assert_eq!(
            store.item_of(ConfigKey::DrawLineString).string_value(),
            "abc,def"
        );
        // 空值未列入 applied；replace 永不钉位。
        assert!(!store.item_of(ConfigKey::MaxShopItem).fixed());
        assert!(res.warnings.is_empty());
    }

    #[test]
    fn replace_file_error_aborts_and_empty_value_skipped() {
        let mut store = ConfigStore::new();
        let f = file(
            "_Replace.csv",
            &["販売アイテム数:   ", "販売アイテム数:abc", "販売アイテム数:50"],
        );
        let res = EmueraConfigParser::load_replace_file(&f, &mut store);
        assert_eq!(res.records.len(), 2);
        assert_eq!(res.records[0].status, ConfigLineStatus::EmptyValue);
        assert_eq!(res.records[1].status, ConfigLineStatus::ParseError);
        assert_eq!(res.aborted_at_line, Some(2));
        assert_eq!(res.dropped_lines, 1);
        assert_eq!(res.warnings.len(), 1);
        assert_eq!(res.warnings[0].config_key, Some(ConfigKey::MaxShopItem));
        assert_eq!(store.item_of(ConfigKey::MaxShopItem).int_value(), 100);
    }

    #[test]
    fn debug_file_semantics() {
        let mut store = ConfigStore::new();
        let f = file(
            "debug.config",
            &[
                "Show debug window on startup:NO",
                "起動時にデバッグウインドウを表示する:NO",
                "Font size:20",
            ],
        );
        let res = EmueraConfigParser::load_debug_file(&f, &mut store);
        assert_eq!(res.records[0].status, ConfigLineStatus::UnmatchedKey);
        assert_eq!(res.records[1].status, ConfigLineStatus::Applied);
        assert!(!store.item_of(ConfigKey::DebugShowWindow).bool_value());
        assert!(!store.item_of(ConfigKey::DebugShowWindow).fixed());
        assert_eq!(res.records[2].status, ConfigLineStatus::UnmatchedKey);
        assert_eq!(store.item_of(ConfigKey::FontSize).int_value(), 18);
        assert!(res.warnings.is_empty());

        // 解析错误：返回已读记录 + 告警并中止（不是 None）。
        let mut s2 = ConfigStore::new();
        let bad = file(
            "debug.config",
            &["デバッグウィンドウ幅:abc", "起動時にデバッグウインドウを表示する:NO"],
        );
        let r2 = EmueraConfigParser::load_debug_file(&bad, &mut s2);
        assert_eq!(r2.records.len(), 1);
        assert_eq!(r2.records[0].status, ConfigLineStatus::ParseError);
        assert_eq!(r2.aborted_at_line, Some(1));
        assert_eq!(r2.dropped_lines, 1);
        assert_eq!(r2.warnings.len(), 1);
    }

    #[test]
    fn debug_and_replace_replay_on() {
        let mut store = ConfigStore::new();
        let dbg_file = file("debug.config", &["起動時にデバッグウインドウを表示する:NO"]);
        let dbg_res = EmueraConfigParser::load_debug_file(&dbg_file, &mut store);
        let dbg = ConfigDebugLoad {
            store: store.clone(),
            debug_dir: "debug".to_string(),
            presence: ConfigLayerPresence::Present,
            file: Some(dbg_file),
            resolved_path: Some("debug/debug.config".to_string()),
            result: Some(dbg_res),
        };
        let mut s1 = ConfigStore::new();
        let r1 = EmueraConfigParser::replay_debug_on(&dbg, &mut s1).unwrap();
        assert_eq!(r1.applied_count(), 1);
        assert!(!s1.item_of(ConfigKey::DebugShowWindow).bool_value());
        assert!(dbg.applied_keys().contains(&ConfigKey::DebugShowWindow));

        let mut replace_store = ConfigStore::new();
        let rep_file = file("_Replace.csv", &["お金の単位 , ￥"]);
        let rep_res = EmueraConfigParser::load_replace_file(&rep_file, &mut replace_store);
        let rep = ConfigReplaceLoad {
            store: replace_store,
            csv_dir: "csv".to_string(),
            presence: ConfigLayerPresence::Present,
            file: Some(rep_file),
            resolved_path: Some("csv/_Replace.csv".to_string()),
            result: Some(rep_res),
        };
        let mut s2 = ConfigStore::new();
        let r2 = EmueraConfigParser::replay_replace_on(&rep, &mut s2).unwrap();
        assert_eq!(r2.applied_count(), 1);
        assert_eq!(s2.item_of(ConfigKey::MoneyLabel).string_value(), "￥");
        assert!(rep.applied_keys().contains(&ConfigKey::MoneyLabel));

        // 缺文件的重放无事发生。
        let empty_dbg = ConfigDebugLoad {
            file: None,
            ..dbg
        };
        assert!(EmueraConfigParser::replay_debug_on(&empty_dbg, &mut s1).is_none());
    }

    #[test]
    fn split_read_all_lines_edges() {
        assert!(split_read_all_lines("").is_empty());
        assert_eq!(split_read_all_lines("\n"), vec![""]);
        assert_eq!(
            split_read_all_lines("a\r\nb\rc\nd\n"),
            vec!["a", "b", "c", "d"]
        );
        assert_eq!(split_read_all_lines("a\n\n"), vec!["a", ""]);
        assert_eq!(split_read_all_lines("a\r\rb"), vec!["a", "", "b"]);
    }

    #[test]
    fn decode_bytes_utf8_bom_cp932_and_invalid() {
        // UTF-8 + BOM + LF：行首保留 BOM，解析器第 0 行剥掉。
        let mut bytes: Vec<u8> = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(b"Font size:20\r\nWindow width:900\n");
        let lines = EmueraConfigParser::read_config_lines_from_bytes(&bytes).unwrap();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with('\u{FEFF}'));
        let mut store = ConfigStore::new();
        let f = ConfigFile::new("emuera.config", lines);
        EmueraConfigParser::load_game_file(&f, &mut store, false, false);
        assert_eq!(store.item_of(ConfigKey::FontSize).int_value(), 20);
        assert_eq!(store.item_of(ConfigKey::WindowX).int_value(), 900);

        // CP932「フォントサイズ:20」（非 UTF-8）：回落严格 CP932 成功。
        let cp932: &[u8] = &[
            0x83, 0x74, 0x83, 0x48, 0x83, 0x93, 0x83, 0x67, 0x83, 0x54, 0x83, 0x43, 0x83, 0x59,
            0x3A, 0x32, 0x30,
        ];
        let lines = EmueraConfigParser::read_config_lines_from_bytes(cp932).unwrap();
        assert_eq!(lines, vec!["フォントサイズ:20"]);
        let mut s2 = ConfigStore::new();
        let f2 = ConfigFile::new("emuera.config", lines);
        EmueraConfigParser::load_game_file(&f2, &mut s2, false, false);
        assert_eq!(s2.item_of(ConfigKey::FontSize).int_value(), 20);

        // 两条解码都失败的字节序列 → None（对应原版静默跳过 UNREADABLE）。
        assert!(EmueraConfigParser::read_config_lines_from_bytes(&[0xFF, 0xFF, 0xFF]).is_none());
    }

    #[test]
    fn override_map_roundtrip_preserves_colons_and_replace_english() {
        let mut store = ConfigStore::new();
        let f = file(
            "emuera.config",
            &[
                "Text editor:C:\\tools\\ed.exe --arg:x",
                "Text editor command line arguments:--in:out",
            ],
        );
        let res = EmueraConfigParser::load_game_file(&f, &mut store, false, false);
        assert_eq!(res.applied_count(), 2);
        assert_eq!(store.item_of(ConfigKey::EditorArgument).string_value(), "--in");
        let layers = vec![make_layer(
            ConfigChainRole::Emuera,
            "csv",
            &EMUERA_CONFIG_CANDIDATES,
            Some(f),
            Some("emuera.config".to_string()),
        )];
        let load = ConfigChainLoad {
            store: store.clone(),
            layers,
            results: vec![res],
            csv_dir: "csv".to_string(),
            analysis_mode: false,
        };

        let mut replace_store = ConfigStore::new();
        let rep_file = file("_Replace.csv", &["お金の単位 , ￥:x", "販売アイテム数:30"]);
        let rep_res = EmueraConfigParser::load_replace_file(&rep_file, &mut replace_store);
        let rep = ConfigReplaceLoad {
            store: replace_store,
            csv_dir: "csv".to_string(),
            presence: ConfigLayerPresence::Present,
            file: Some(rep_file),
            resolved_path: Some("csv/_Replace.csv".to_string()),
            result: Some(rep_res),
        };
        let map = EmueraConfigParser::to_override_map(&load, Some(&rep));
        let keys: Vec<&str> = map.iter().map(|(k, _)| k.as_str()).collect();
        assert!(keys.contains(&"TEXT EDITOR"));
        let money_key = store
            .item(ConfigKey::MoneyLabel)
            .unwrap()
            .spec()
            .upper_en_label()
            .to_string();
        assert!(keys.contains(&money_key.as_str()));
        assert_eq!(
            map.iter().find(|(k, _)| k == &money_key).map(|(_, v)| v.as_str()),
            Some("￥:x")
        );

        // 覆盖表通道：首冒号切分，值里的冒号保留；REPLACE 组按英文标签补匹配。
        let mut s2 = ConfigStore::new();
        let r2 = EmueraConfigParser::load_override_map(&mut s2, "overrides", &map, false, false);
        assert_eq!(
            s2.item_of(ConfigKey::TextEditor).string_value(),
            "C:\\tools\\ed.exe --arg:x"
        );
        assert_eq!(s2.item_of(ConfigKey::EditorArgument).string_value(), "--in");
        assert_eq!(s2.item_of(ConfigKey::MoneyLabel).string_value(), "￥:x");
        assert_eq!(s2.item_of(ConfigKey::MaxShopItem).int_value(), 30);
        assert_eq!(r2.unmatched_keys().len(), 0);
        // 覆盖表通道不钉位（fix=false）。
        assert!(!s2.item_of(ConfigKey::FontSize).fixed());
    }

    #[test]
    fn override_map_last_layer_wins() {
        let mut store = ConfigStore::new();
        let default = file("default.config", &["Font size:20"]);
        let emuera = file("emuera.config", &["Font size:30"]);
        let results = EmueraConfigParser::load_game_chain(
            &mut store,
            Some(&default),
            Some(&emuera),
            None,
            false,
        );
        let layers = vec![
            make_layer(
                ConfigChainRole::Default,
                "csv",
                &DEFAULT_CONFIG_CANDIDATES,
                Some(default),
                None,
            ),
            make_layer(
                ConfigChainRole::Emuera,
                "csv",
                &EMUERA_CONFIG_CANDIDATES,
                Some(emuera),
                None,
            ),
        ];
        let load = ConfigChainLoad {
            store,
            layers,
            results,
            csv_dir: "csv".to_string(),
            analysis_mode: false,
        };
        let map = EmueraConfigParser::to_override_map(&load, None);
        assert_eq!(
            map.iter().find(|(k, _)| k == "FONT SIZE").map(|(_, v)| v.as_str()),
            Some("30")
        );
        assert_eq!(map.len(), 1, "同键后层覆盖前层，只保留一个条目");
    }

    #[test]
    fn replace_raw_map_uses_same_parser_rules_as_config_load() {
        let f = file(
            "_Replace.csv",
            &[
                "\u{FEFF}; comment",
                "",
                " お金の単位 :  ￥  ",
                "DRAWLINE文字:abc,def",
                "UNKNOWN KEY, keep me",
            ],
        );
        let mut store = ConfigStore::new();
        let (outcome, raw) = EmueraConfigParser::load_replace_file_with_raw_map(&f, &mut store);
        assert_eq!(raw.get("お金の単位").map(String::as_str), Some("￥"));
        assert_eq!(raw.get("DRAWLINE文字").map(String::as_str), Some("abc,def"));
        assert_eq!(
            raw.get("UNKNOWN KEY").map(String::as_str),
            Some("keep me"),
            "未知键也保留在 GETCONFIG 原始覆盖表，与旧 boot 投影行为一致"
        );
        assert_eq!(raw.len(), 3, "注释/空行不进入覆盖表");
        assert_eq!(
            outcome.records.iter().filter(|r| r.status == ConfigLineStatus::Applied).count(),
            2
        );
        assert_eq!(store.item_of(ConfigKey::MoneyLabel).string_value(), "￥");
    }
}
