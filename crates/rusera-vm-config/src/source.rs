//! `emuera.config` 字节 → [`EffectiveConfig`] + GETCONFIG 原始键值表（W15-SaveCfg P3-③）。
//!
//! 唯一配置源口径：realturn / Session 读 `<game_root>/emuera.config` 字节后只经本模块，
//! 不再在驱动或存档端口里手工 `split_once(':')` 解析。
//!
//! - `effective`：走 [`ConfigStore`] + 原版夹取链（`EffectiveConfig::of`），供存档开关、
//!   显示槽数、兼容位等**类型化消费点**读取（`EffectiveConfig::bool/int`）。
//! - `config_map`：保留文件原始大写键 → trim 值，供 exec `GETCONFIG` 查表
//!   （`rusera-vm-exec/src/expr.rs:1367` 以 `key.to_ascii_uppercase()` 命中），
//!   与旧 `rusera-vm-runtime::load_config_map` 的裸解析口径一致，但解析入口收敛到本 crate。
//!
//! 锚点：C# `Config.cs:296-486`（SetConfig 读取 + 夹取）、`ConfigData.cs:97/107/128`
//! （UseSaveFolder / SystemSaveInBinary / ZipSaveData 默认 false）；
//! Kotlin `EmueraConfigParser.kt`、`EffectiveConfig.kt`、`ConfigMethods.kt`（GETCONFIG 数据源）。

use std::collections::HashMap;
use std::path::Path;

use crate::effective::EffectiveConfig;
use crate::parser::{ConfigFile, ConfigWarning, EmueraConfigParser};
use crate::store::ConfigStore;

/// 一次 `emuera.config` 装载的产物：生效配置 + GETCONFIG 原始表 + 解析警告。
#[derive(Clone, Debug)]
pub struct LoadedEmueraConfig {
    pub effective: EffectiveConfig,
    pub config_map: HashMap<String, String>,
    pub warnings: Vec<ConfigWarning>,
    /// 解码/读盘失败（与「文件不存在」区分；调用方按需提示或进入只读态）。
    pub errors: Vec<String>,
}

impl EffectiveConfig {
    /// 从 `emuera.config` 原始字节装载：解码（BOM/CP932/UTF-8 由 parser 处理）→
    /// GAME 组解析进 [`ConfigStore`] → 夹取成 [`EffectiveConfig`]，同时保留原始大写键值表。
    ///
    /// 字节无法解码时按空配置处理（与旧裸解析 `String::from_utf8_lossy` 不 panic 的口径一致），
    /// 但 `warnings` 不吞解析层告警；调用方需要严格性时可自行先判编码。
    pub fn load_emuera_config_bytes(bytes: &[u8]) -> LoadedEmueraConfig {
        let mut errors = Vec::new();
        let lines = match EmueraConfigParser::read_config_lines_from_bytes(bytes) {
            Some(lines) => lines,
            None => {
                errors.push(format!(
                    "emuera.config 解码失败（既非 UTF-8 也非 CP932）：{} 字节",
                    bytes.len()
                ));
                Vec::new()
            }
        };
        let config_map = raw_config_map(&lines);

        let file = ConfigFile::new("emuera.config", lines.clone());
        let mut store = ConfigStore::new();
        let result = EmueraConfigParser::load_game_file(&file, &mut store, false, false);
        let warnings = result.warnings;

        let mut effective = EffectiveConfig::of(store);
        effective.config_map = config_map.clone();
        LoadedEmueraConfig {
            effective,
            config_map,
            warnings,
            errors,
        }
    }

    /// 经宿主文件端口读原版三层主配置链：`CSV/_default.config`（缺失则 `default.config`）→
    /// `<game_root>/emuera.config` → `CSV/_fixed.config`（缺失则 `fixed.config`）。
    /// 语法锚点 `ConfigData.cs:479-510`；每层原始键都并入 GETCONFIG 表，后层覆盖前层。
    pub fn load_game_config_chain_with(
        game_root: &Path,
        fs: &dyn crate::config_io::ConfigFsPort,
    ) -> LoadedEmueraConfig {
        // 与设置页共用同一套目录定位 + 分层读取（parser::resolve_csv_dir/read_config_layer）。
        let csv = crate::parser::resolve_csv_dir_with(game_root, fs);
        let mut errors = Vec::new();
        let load_layer = |dir: Option<&Path>,
                          candidates: &[&str],
                          errors: &mut Vec<String>|
         -> Option<ConfigFile> {
            let Some(dir) = dir else { return None };
            match crate::parser::read_config_layer_with(dir, candidates, fs) {
                Ok(file) => file,
                Err(e) => {
                    errors.push(e);
                    None
                }
            }
        };
        let default_file = load_layer(
            csv.as_deref(),
            &crate::parser::DEFAULT_CONFIG_CANDIDATES,
            &mut errors,
        );
        let emuera_file = load_layer(
            Some(game_root),
            &crate::parser::EMUERA_CONFIG_CANDIDATES,
            &mut errors,
        );
        let fixed_file = load_layer(
            csv.as_deref(),
            &crate::parser::FIXED_CONFIG_CANDIDATES,
            &mut errors,
        );

        let mut config_map = HashMap::new();
        for file in [&default_file, &emuera_file, &fixed_file]
            .into_iter()
            .flatten()
        {
            config_map.extend(raw_config_map(&file.lines));
        }

        let mut store = ConfigStore::new();
        let results = EmueraConfigParser::load_game_chain(
            &mut store,
            default_file.as_ref(),
            emuera_file.as_ref(),
            fixed_file.as_ref(),
            false,
        );
        let mut warnings = Vec::new();
        for result in results {
            warnings.extend(result.warnings);
        }
        let mut effective = EffectiveConfig::of(store);
        effective.config_map = config_map.clone();
        LoadedEmueraConfig {
            effective,
            config_map,
            warnings,
            errors,
        }
    }

    /// 仅测试保留的旧磁盘入口；生产组合根一律调 [`Self::load_game_config_chain_with`]。
    #[cfg(test)]
    pub fn load_game_config_chain(game_root: &Path) -> LoadedEmueraConfig {
        Self::load_game_config_chain_with(game_root, &crate::std_fs::StdConfigFs)
    }

    /// 从已有的大写键值表（如旧 `SessionOptions.config_map` / 测试装配）反构生效配置。
    /// 表内键值按 `KEY:VALUE` 行喂给 override 解析器，再跑夹取链；原始表原样保留在
    /// `effective.config_map` 供 GETCONFIG。
    pub fn from_config_map(map: &HashMap<String, String>) -> EffectiveConfig {
        let mut pairs: Vec<(String, String)> = map
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        // 输入是无序快照表；别名冲突时按稳定键序重放，避免结果依赖 HashMap 种子。
        pairs.sort_unstable_by(|(ak, av), (bk, bv)| ak.cmp(bk).then_with(|| av.cmp(bv)));
        let mut store = ConfigStore::new();
        let _ = EmueraConfigParser::load_override_map(
            &mut store,
            "session-config-map",
            &pairs,
            false,
            false,
        );
        let mut effective = EffectiveConfig::of(store);
        effective.config_map = map.clone();
        effective
    }
}

/// GETCONFIG / GETCONFIGS 的配置名解析（C# `ConfigData.GetItem(string)` → `ConfigData.cs:262-284`，
/// 取值 `GetConfigValueInERB` → `:350-420`）。
///
/// C# 先 `key.ToUpper()`，再在配置表里依次比 `Name`（**日文标签**）/`Text`（本地化标签）/
/// `EngText`（英文标签）三形态；命中项返回**已装载值**，未装载则返回登记的默认值 ——
/// 所以「合法配置名」永不报 `配置名"…"非法`，报错只发生在名字根本不认识时（`:353-357`）。
///
/// Rust 侧原始表只收文件里出现过的键（`emuera.config` 写的是英文标签），所以这里补两件事：
/// 三形态互认（ERB 常写 `GETCONFIG("フォントサイズ")`），以及缺键时回落到规格默认值。
///
/// 已知偏差 `TODO(verify)`：缺键回落取的是规格默认值，未过 `EffectiveConfig` 的夹取链
/// （`FontSize≥8`、`LineHeight≥FontSize`、`MaxLog≥500` 等）；文件里写全时不触发。
pub fn resolve_getconfig_value(
    upper_name: &str,
    map: &HashMap<String, String>,
) -> Option<String> {
    let spec = crate::spec::ConfigSpecTable::all()
        .iter()
        .find(|s| s.matches_upper_key(upper_name, true))?;
    for key in [spec.upper_en_label(), spec.upper_jp_label(), spec.name()] {
        if let Some(v) = map.get(key) {
            return Some(v.clone());
        }
    }
    Some(spec.default_value.to_config_text())
}

/// 从解析后的文本行抽 GETCONFIG 原始表：去 BOM、跳空行与 `;` 注释（与 parser/writer
/// 的独占注释口径对齐；`#` 不是 Emuera 配置注释），首个 `:` 切键值，键 trim + ASCII 大写，
/// 值 trim（与 `load_config_map` 同形）。
fn raw_config_map(lines: &[String]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in lines {
        let line = line.trim_start_matches('\u{feff}');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') {
            continue;
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key.trim().to_ascii_uppercase();
        if !key.is_empty() {
            out.insert(key, value.trim().to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key::ConfigKey;

    #[test]
    fn parses_save_and_compati_keys_into_effective_and_raw_map() {
        // 键名取 4.981 真实语料 emuera.config（SAVE DATA COUNT PER PAGE 是导出 spec 的
        // 英文标签；C# 1.824 旧键 SAVE DATA NOS 不在 Kotlin 导出标签集，见交付 TODO）。
        let bytes = b"; comment\nUSE SAV FOLDER:YES\nUSE THE BINARY FORMAT FOR SAVING DATA:TRUE\nCOMPRESS SAVE DATA:1\nALLOW SP CHARACTERS:YES\nSAVE DATA COUNT PER PAGE:42\n";
        let loaded = EffectiveConfig::load_emuera_config_bytes(bytes);
        let eff = &loaded.effective;
        assert!(eff.bool(ConfigKey::UseSaveFolder));
        assert!(eff.bool(ConfigKey::SystemSaveInBinary));
        assert!(eff.bool(ConfigKey::ZipSaveData));
        assert!(eff.bool(ConfigKey::CompatiSPChara));
        // SaveDataNos 夹取链：42 在 [20,80] 内，生效值=42。
        assert_eq!(eff.int(ConfigKey::SaveDataNos), 42);
        // GETCONFIG 原始表保留文件键的大写形态。
        assert_eq!(
            loaded.config_map.get("USE SAV FOLDER").map(String::as_str),
            Some("YES")
        );
        assert_eq!(
            loaded.config_map.get("ALLOW SP CHARACTERS").map(String::as_str),
            Some("YES")
        );
        assert_eq!(
            loaded.config_map
                .get("SAVE DATA COUNT PER PAGE")
                .map(String::as_str),
            Some("42")
        );
        // EffectiveConfig 自带同一张表，Session 注入只需取它。
        assert_eq!(
            eff.config_map().get("COMPRESS SAVE DATA").map(String::as_str),
            Some("1")
        );
    }

    #[test]
    fn save_data_nos_clamped_through_effective_chain() {
        let bytes = b"SAVE DATA COUNT PER PAGE:5\n";
        let loaded = EffectiveConfig::load_emuera_config_bytes(bytes);
        assert_eq!(loaded.effective.int(ConfigKey::SaveDataNos), 20);
        // 原始表不被夹取回写（与 EffectiveConfig 原值视图一致）。
        assert_eq!(
            loaded.config_map
                .get("SAVE DATA COUNT PER PAGE")
                .map(String::as_str),
            Some("5")
        );
    }

    #[test]
    fn from_config_map_roundtrips_typed_values() {
        let mut map = HashMap::new();
        map.insert("USE SAV FOLDER".to_string(), "NO".to_string());
        map.insert("COMPRESS SAVE DATA".to_string(), "YES".to_string());
        let eff = EffectiveConfig::from_config_map(&map);
        assert!(!eff.bool(ConfigKey::UseSaveFolder));
        assert!(eff.bool(ConfigKey::ZipSaveData));
        assert_eq!(eff.config_map().get("USE SAV FOLDER").map(String::as_str), Some("NO"));
    }

    #[test]
    fn from_config_map_replays_aliases_in_stable_order() {
        let mut map = HashMap::new();
        map.insert("FONT SIZE".to_string(), "18".to_string());
        map.insert("フォントサイズ".to_string(), "20".to_string());
        for _ in 0..16 {
            let eff = EffectiveConfig::from_config_map(&map);
            assert_eq!(eff.int(ConfigKey::FontSize), 20);
        }
    }

    #[test]
    fn getconfig_name_resolves_japanese_english_and_defaults() {
        let bytes = b"FONT SIZE:18\nLINE HEIGHT:18\n";
        let loaded = EffectiveConfig::load_emuera_config_bytes(bytes);
        // ERB 实际写日文标签（`GETCONFIG("フォントサイズ")`），C# 侧按 `Name` 命中。
        assert_eq!(
            resolve_getconfig_value("フォントサイズ", &loaded.config_map).as_deref(),
            Some("18")
        );
        // 文件里的英文标签同样可查。
        assert_eq!(
            resolve_getconfig_value("FONT SIZE", &loaded.config_map).as_deref(),
            Some("18")
        );
        // 文件里没有的合法配置名 → 规格默认值（C# `ConfigItem.GetValue` 未装载时返默认），不是错误。
        assert_eq!(
            resolve_getconfig_value("履歴ログの行数", &loaded.config_map).as_deref(),
            Some("5000")
        );
        // 不认识的名字 → None，由调用方按 C# `:353-357` 报非法配置名。
        assert!(resolve_getconfig_value("没有这个配置", &loaded.config_map).is_none());
    }

    #[test]
    fn missing_file_bytes_yield_defaults_and_empty_map() {
        let loaded = EffectiveConfig::load_emuera_config_bytes(b"");
        assert!(loaded.config_map.is_empty());
        // 默认存档开关全 false（C# ConfigData.cs:97/107/128）。
        assert!(!loaded.effective.bool(ConfigKey::UseSaveFolder));
        assert!(!loaded.effective.bool(ConfigKey::SystemSaveInBinary));
        assert!(!loaded.effective.bool(ConfigKey::ZipSaveData));
    }
}

#[cfg(test)]
mod host_builtins_p2_tests {
    use super::*;
    use crate::key::ConfigKey;

    #[test]
    fn undecodable_bytes_and_bad_layers_are_reported_not_silently_defaulted() {
        let loaded = EffectiveConfig::load_emuera_config_bytes(&[0xFF, 0xFE, 0x80, 0x00]);
        assert_eq!(loaded.errors.len(), 1, "{:?}", loaded.errors);
        assert!(loaded.errors[0].contains("解码失败"));
        assert!(!loaded.effective.bool(ConfigKey::UseSaveFolder));

        let dir = std::env::temp_dir().join(format!(
            "rusera-source-badlayer-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|x| x.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(dir.join("CSV")).unwrap();
        std::fs::write(dir.join("CSV").join("_default.config"), [0xFFu8, 0xFE, 0x80]).unwrap();
        std::fs::write(dir.join("emuera.config"), b"FONT SIZE:20\n").unwrap();
        let loaded = EffectiveConfig::load_game_config_chain(&dir);
        assert!(loaded.errors.iter().any(|e| e.contains("解码失败")), "{:?}", loaded.errors);
        // 好的层仍照常生效。
        assert_eq!(loaded.effective.int(ConfigKey::FontSize), 20);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod host_p4_comment_scope_tests {
    use super::*;

    #[test]
    fn raw_config_map_comment_syntax_matches_parser_and_writer_semicolon_only() {
        let lines = vec![
            "#HASH:value".to_string(),
            "; full-line comment:x".to_string(),
            "   ; indented comment:y".to_string(),
            "  #SPACED:z".to_string(),
            "KNOWN:42".to_string(),
            "".to_string(),
        ];
        let map = raw_config_map(&lines);
        assert_eq!(map.get("KNOWN").map(String::as_str), Some("42"));
        assert_eq!(map.get("#HASH").map(String::as_str), Some("value"), "# is data, not a comment");
        assert_eq!(map.get("#SPACED").map(String::as_str), Some("z"));
        assert!(!map.keys().any(|k| k.contains("COMMENT")), "only ';' comments are skipped");
    }
}
