//! `EmueraConfigWriter`：把 `ConfigStore` 写回 `emuera.config` 行文本。
//!
//! 对应 Kotlin `EmueraConfigWriter.kt`。要点：
//! - GAME 组逐项写成 `label:value`，跳过不写项（`CompatiDRAWLINE`、
//!   `ChangeMasterNameIfDebug == true`、`LastKey == 0`）；LONG_LIST 无写回格式。
//! - `ValidExtension` 特殊：列表以逗号相连（空列表退化成只有标签）。
//! - `merge_into` 只重写原文件中已认识的 GAME 键行（原地替换为规范写回行），
//!   追加缺失的 GAME 项；注释/未知键/空行原样保留并保持各自换行符。

use std::collections::BTreeSet;

use crate::item::ConfigItem;
use crate::key::ConfigKey;
use crate::spec::{ConfigGroup, ConfigSpec};
use crate::store::ConfigStore;
use crate::text::{trim_kotlin, upper_kotlin};
use crate::value::ConfigValue;

/// 写回失败（当前仅 LONG_LIST）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigWriteError {
    LongListHasNoWriteForm(ConfigKey),
}

impl std::fmt::Display for ConfigWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigWriteError::LongListHasNoWriteForm(k) => {
                write!(f, "config {} has no write form (LONG_LIST)", k.name())
            }
        }
    }
}

impl std::error::Error for ConfigWriteError {}

/// 保留行尾的一段原始文本。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawLine {
    pub text: String,
    /// `"\r\n"` / `"\n"` / `"\r"` / `""`（最后一段无换行）。
    pub eol: &'static str,
}

/// `emuera.config` 写出器（Kotlin `object EmueraConfigWriter`）。
pub struct EmueraConfigWriter;

impl EmueraConfigWriter {
    /// 单项写回行是否跳过（不写入 `emuera.config`）。
    pub fn skips_write(item: &ConfigItem) -> bool {
        let key = item.key();
        if key == ConfigKey::CompatiDRAWLINE {
            return true;
        }
        if key == ConfigKey::ChangeMasterNameIfDebug {
            if let ConfigValue::Bool(b) = item.value() {
                return *b;
            }
        }
        if key == ConfigKey::LastKey {
            if let ConfigValue::LongValue(n) = item.value() {
                return *n == 0;
            }
        }
        false
    }

    /// 单个值 → 写回文本（Kotlin `valueToString`）。LONG_LIST 无写回格式 → Err。
    pub fn value_to_string(item: &ConfigItem) -> Result<String, ConfigWriteError> {
        match item.value() {
            ConfigValue::LongList(_) => Err(ConfigWriteError::LongListHasNoWriteForm(item.key())),
            // 其余类型统一委托 ConfigValue::to_config_text（与 settings::display/GETCONFIG 同源）。
            other => Ok(other.to_config_text()),
        }
    }

    /// 单项写回行（Kotlin `writeLine`）。
    pub fn write_line(item: &ConfigItem, english: bool) -> Result<String, ConfigWriteError> {
        let spec = item.spec();
        let label = spec.label_for_write(english);
        if item.key() == ConfigKey::ValidExtension {
            let mut b = String::with_capacity(label.len() + 1);
            b.push_str(label);
            b.push(':');
            if let ConfigValue::StringList(list) = item.value() {
                for ext in list {
                    b.push_str(ext);
                    b.push(',');
                }
            }
            // Kotlin setLength(length - 1)：总是删掉最后一个字符（末尾逗号；空列表时是冒号）。
            b.pop();
            return Ok(b);
        }
        let mut line = String::with_capacity(label.len() + 1);
        line.push_str(label);
        line.push(':');
        line.push_str(&Self::value_to_string(item)?);
        Ok(line)
    }

    /// GAME 组全量写回行（默认 `emuera.config` 内容）。
    pub fn game_lines(store: &ConfigStore, english: bool) -> Result<Vec<String>, ConfigWriteError> {
        let mut out = Vec::new();
        for item in store.items_of(ConfigGroup::Game) {
            if Self::skips_write(item) {
                continue;
            }
            out.push(Self::write_line(item, english)?);
        }
        Ok(out)
    }

    /// DEBUG 组全量写回行（`debugconfig.txt`）。
    pub fn debug_lines(store: &ConfigStore, english: bool) -> Result<Vec<String>, ConfigWriteError> {
        let mut out = Vec::new();
        for item in store.items_of(ConfigGroup::Debug) {
            if Self::skips_write(item) {
                continue;
            }
            out.push(Self::write_line(item, english)?);
        }
        Ok(out)
    }

    /// 把原 `emuera.config` 文本与当前 store 合并（Kotlin `mergeInto`）。
    pub fn merge_into(
        original: &str,
        store: &ConfigStore,
        english: bool,
    ) -> Result<String, ConfigWriteError> {
        let mut lines = split_lines(original);
        // 解码层保留 BOM 供解析器逐行识别；合并结果本身不得再带 BOM，写出层独占 BOM。
        if let Some(first) = lines.first_mut() {
            if let Some(text) = first.text.strip_prefix('\u{feff}') {
                first.text = text.to_string();
            }
        }
        let mut out = String::new();
        let mut seen: BTreeSet<ConfigKey> = BTreeSet::new();

        for line in &lines {
            let matched = match_known_game_item(store, &line.text);
            let Some(item) = matched else {
                out.push_str(&line.text);
                out.push_str(line.eol);
                continue;
            };
            seen.insert(item.key());
            if Self::skips_write(item) {
                out.push_str(&line.text);
            } else {
                out.push_str(&Self::write_line(item, english)?);
            }
            out.push_str(line.eol);
        }

        let missing: Vec<&ConfigItem> = store
            .items_of(ConfigGroup::Game)
            .into_iter()
            .filter(|it| !seen.contains(&it.key()) && !Self::skips_write(it))
            .collect();
        if missing.is_empty() {
            return Ok(out);
        }

        let eol = dominant_eol(&lines);
        if lines.is_empty() {
            for (i, item) in missing.iter().enumerate() {
                if i > 0 {
                    out.push_str(eol);
                }
                out.push_str(&Self::write_line(item, english)?);
            }
            out.push_str(eol);
            return Ok(out);
        }

        let terminated = lines.last().map(|l| !l.eol.is_empty()).unwrap_or(false);
        for item in missing {
            let last = out.as_bytes().last().copied();
            if !out.is_empty() && last != Some(b'\n') && last != Some(b'\r') {
                out.push_str(eol);
            }
            out.push_str(&Self::write_line(item, english)?);
            if terminated {
                out.push_str(eol);
            }
        }
        Ok(out)
    }
}

/// 按原换行符切分，保留每行结尾（Kotlin `splitLinesPreservingEol`）。
///
/// `\r\n` 只算一个换行；末尾换行不产生额外空行。
pub fn split_lines(s: &str) -> Vec<RawLine> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                let crlf = i > start && bytes[i - 1] == b'\r';
                let text_end = if crlf { i - 1 } else { i };
                out.push(RawLine {
                    text: s[start..text_end].to_string(),
                    eol: if crlf { "\r\n" } else { "\n" },
                });
                i += 1;
                start = i;
            }
            b'\r' => {
                let crlf = i + 1 < bytes.len() && bytes[i + 1] == b'\n';
                out.push(RawLine {
                    text: s[start..i].to_string(),
                    eol: if crlf { "\r\n" } else { "\r" },
                });
                i += if crlf { 2 } else { 1 };
                start = i;
            }
            _ => i += 1,
        }
    }
    if start < bytes.len() {
        out.push(RawLine {
            text: s[start..].to_string(),
            eol: "",
        });
    }
    out
}

/// 多数派换行符；平局取第一个非空 EOL；无则 `"\n"`（Kotlin `dominantEol`）。
fn dominant_eol(lines: &[RawLine]) -> &'static str {
    let (mut crlf, mut lf, mut cr) = (0usize, 0usize, 0usize);
    let mut first = "";
    for l in lines {
        match l.eol {
            "\r\n" => crlf += 1,
            "\n" => lf += 1,
            "\r" => cr += 1,
            _ => continue,
        }
        if first.is_empty() {
            first = l.eol;
        }
    }
    if crlf > lf && crlf > cr {
        "\r\n"
    } else if lf > crlf && lf > cr {
        "\n"
    } else if cr > crlf && cr > lf {
        "\r"
    } else if first.is_empty() {
        "\n"
    } else {
        first
    }
}

/// 行里是否命中一个 GAME 配置项（Kotlin `matchKnownItem`）。
fn match_known_game_item<'a>(store: &'a ConfigStore, line: &str) -> Option<&'a ConfigItem> {
    if line.is_empty() || line.starts_with(';') {
        return None;
    }
    let colon = line.find(':');
    let Some(colon) = colon else {
        let bare = trim_kotlin(line);
        if bare.is_empty() {
            return None;
        }
        return store.resolve_game_key(&upper_kotlin(&bare));
    };
    let raw_key = &line[..colon];
    let trimmed = trim_kotlin(raw_key);
    if trimmed.is_empty() {
        return None;
    }
    if let Some(item) = store.resolve_game_key(&upper_kotlin(&trimmed)) {
        return Some(item);
    }
    // 兼容旧写法：整段原始键（未 trim）直接形态匹配 spec.name / upperEnLabel。
    let upper_raw = upper_kotlin(raw_key);
    store
        .items_of(ConfigGroup::Game)
        .into_iter()
        .find(|it| {
            let s: &ConfigSpec = it.spec();
            upper_raw == s.upper_jp_label() || upper_raw == s.upper_en_label()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_with_font_size(v: i32) -> ConfigStore {
        let mut s = ConfigStore::new();
        s.item_of_mut(ConfigKey::FontSize)
            .try_parse(Some(&v.to_string()), 1);
        s
    }

    #[test]
    fn value_string_forms() {
        let s = ConfigStore::new();
        for key in [ConfigKey::FontSize, ConfigKey::UseMouse, ConfigKey::ForeColor] {
            let item = s.item_of(key);
            assert!(!EmueraConfigWriter::value_to_string(item).unwrap().is_empty());
        }
        assert_eq!(
            EmueraConfigWriter::value_to_string(s.item_of(ConfigKey::UseMouse)).unwrap(),
            "YES"
        );
        assert_eq!(
            EmueraConfigWriter::value_to_string(s.item_of(ConfigKey::ForeColor)).unwrap(),
            "192,192,192"
        );
    }

    #[test]
    fn valid_extension_special_form() {
        let mut s = ConfigStore::new();
        assert_eq!(
            EmueraConfigWriter::write_line(s.item_of(ConfigKey::ValidExtension), false).unwrap(),
            "LOADTEXTとSAVETEXTで使える拡張子:txt"
        );
        s.item_of_mut(ConfigKey::ValidExtension)
            .try_parse(Some("erb,ERH,ert"), 1);
        assert_eq!(
            EmueraConfigWriter::write_line(s.item_of(ConfigKey::ValidExtension), false).unwrap(),
            "LOADTEXTとSAVETEXTで使える拡張子:erb,ERH,ert"
        );
        s.item_of_mut(ConfigKey::ValidExtension)
            .try_parse(Some(" "), 1);
        assert_eq!(
            EmueraConfigWriter::write_line(s.item_of(ConfigKey::ValidExtension), false).unwrap(),
            "LOADTEXTとSAVETEXTで使える拡張子:"
        );
    }

    #[test]
    fn skip_rules() {
        let mut s = ConfigStore::new();
        s.item_of_mut(ConfigKey::ChangeMasterNameIfDebug)
            .try_parse(Some("1"), 1);
        assert!(EmueraConfigWriter::skips_write(
            s.item_of(ConfigKey::ChangeMasterNameIfDebug)
        ));
        assert!(EmueraConfigWriter::skips_write(
            s.item_of(ConfigKey::CompatiDRAWLINE)
        ));
        assert!(EmueraConfigWriter::skips_write(s.item_of(ConfigKey::LastKey)));
        s.item_of_mut(ConfigKey::LastKey)
            .try_parse(Some("77"), 1);
        assert!(!EmueraConfigWriter::skips_write(s.item_of(ConfigKey::LastKey)));
    }

    #[test]
    fn game_lines_skip_long_list_and_have_expected_size() {
        let s = ConfigStore::new();
        let lines = EmueraConfigWriter::game_lines(&s, false).unwrap();
        // GAME 101 项 - 默认跳过 CompatiDRAWLINE / LastKey(0) / ChangeMasterNameIfDebug(true) = 98
        assert_eq!(lines.len(), 98);
        assert!(lines.iter().all(|l| !l.is_empty()));
        let debug = EmueraConfigWriter::debug_lines(&s, false).unwrap();
        assert_eq!(debug.len(), 7);
    }

    #[test]
    fn split_lines_preserves_eols() {
        let ls = split_lines("a\r\nb\nc\rd");
        assert_eq!(ls.len(), 4);
        assert_eq!((ls[0].text.as_str(), ls[0].eol), ("a", "\r\n"));
        assert_eq!((ls[1].text.as_str(), ls[1].eol), ("b", "\n"));
        assert_eq!((ls[2].text.as_str(), ls[2].eol), ("c", "\r"));
        assert_eq!((ls[3].text.as_str(), ls[3].eol), ("d", ""));
        assert!(split_lines("").is_empty());
        let ls = split_lines("a\n");
        assert_eq!(ls.len(), 1);
        assert_eq!(ls[0].eol, "\n");
    }

    #[test]
    fn merge_replaces_known_appends_missing_keeps_unknown() {
        let original = "; comment\nNoSuchKey: 1\nFont size: 30\n\n";
        let s = store_with_font_size(20);
        let merged = EmueraConfigWriter::merge_into(original, &s, false).unwrap();
        let out_lines: Vec<&str> = merged.lines().collect();
        assert_eq!(out_lines[0], "; comment");
        assert_eq!(out_lines[1], "NoSuchKey: 1");
        // 已知键被规范写回行替换（不是原行）
        assert!(out_lines[2].ends_with(":20"));
        assert!(out_lines[3].is_empty());
        // 原文件已以换行结尾 → 追加项逐行带 eol
        assert!(merged.ends_with('\n'));
        // 原来没有 WindowX，追加后出现
        assert!(merged.contains("Window width") || merged.contains("ウィンドウ幅"));
    }

    #[test]
    fn merge_on_empty_file_ends_with_newline() {
        let s = ConfigStore::new();
        let merged = EmueraConfigWriter::merge_into("", &s, true).unwrap();
        // english=true 用 upperEnLabel 写出（大写）。
        assert!(merged.starts_with("IGNORE CASE:YES\n"));
        assert!(merged.ends_with('\n'));
        assert_eq!(merged.lines().count(), 98);
        // CRLF 原文件 → 追加用 CRLF
        let merged_crlf = EmueraConfigWriter::merge_into("IGNORE CASE:YES\r\n", &s, true).unwrap();
        assert!(merged_crlf.starts_with("IGNORE CASE:YES\r\n"));
        assert!(merged_crlf.ends_with("\r\n"));
        assert!(merged_crlf.contains("\r\nFONT SIZE:"));
    }

    #[test]
    fn merge_unterminated_last_line_gets_separator() {
        let s = ConfigStore::new();
        let merged = EmueraConfigWriter::merge_into("; only comment", &s, false).unwrap();
        // 原文件无尾换行 → 先补 eol 再逐项写，且不补尾换行
        assert!(merged.starts_with("; only comment\n"));
        assert!(!merged.ends_with('\n'));
        // IgnoreCase 等缺失项被追加，原注释行保留
        assert_eq!(merged.lines().count(), 99);
    }

    #[test]
    fn merge_strips_bom_from_first_line_before_matching() {
        let s = store_with_font_size(20);
        let original = "\u{feff}FONT SIZE:18\n; keep me\n";
        let merged = EmueraConfigWriter::merge_into(original, &s, true).unwrap();
        assert!(!merged.starts_with('\u{feff}'));
        assert_eq!(merged.lines().next(), Some("FONT SIZE:20"));
        assert!(merged.contains("; keep me"));
    }

    #[test]
    fn parse_write_roundtrip() {
        use crate::parser::{ConfigFile, EmueraConfigParser};
        let mut s = store_with_font_size(20);
        s.item_of_mut(ConfigKey::WindowX)
            .try_parse(Some("900"), 1);
        s.item_of_mut(ConfigKey::ValidExtension)
            .try_parse(Some("erb,ERH"), 1);
        let lines = EmueraConfigWriter::game_lines(&s, false).unwrap();
        let file = ConfigFile {
            name: "emuera.config".to_string(),
            lines,
        };
        let mut s2 = ConfigStore::new();
        let res = EmueraConfigParser::load_game_file(&file, &mut s2, false, false);
        // 98 行写回里有 2 行是空串默认值（EmueraLang / EmueraIcon）写出为 `LABEL:`，
        // 读回时 raw 为空 → NotParsedEmptyValue（ConfigItem.kt:98-101 先于 fixed 判断），
        // 不计 applied；EditorArgument 空串走 DIRECT_ASSIGNED 仍计入。
        assert_eq!(res.applied_count(), 96);
        let empty_keys: Vec<ConfigKey> = res
            .records
            .iter()
            .filter(|r| r.status == crate::parser::ConfigLineStatus::EmptyValue)
            .filter_map(|r| r.matched_key)
            .collect();
        assert!(empty_keys.contains(&ConfigKey::EmueraLang));
        assert!(empty_keys.contains(&ConfigKey::EmueraIcon));
        assert!(res.warnings.is_empty());
        assert_eq!(s2.item_of(ConfigKey::FontSize).int_value(), 20);
        assert_eq!(s2.item_of(ConfigKey::WindowX).int_value(), 900);
        assert_eq!(
            s2.item_of(ConfigKey::ValidExtension).string_list_value(),
            ["erb", "ERH"]
        );
    }

    #[test]
    fn write_lines_use_uppercase_labels() {
        let s = ConfigStore::new();
        let lines = EmueraConfigWriter::game_lines(&s, true).unwrap();
        assert!(lines.iter().any(|l| l == "IGNORE CASE:YES"));
        assert!(lines.iter().any(|l| l.starts_with("FONT SIZE:18")));
        let lines_jp = EmueraConfigWriter::game_lines(&s, false).unwrap();
        assert!(lines_jp.iter().any(|l| l.starts_with("フォントサイズ:18")));
    }
}
