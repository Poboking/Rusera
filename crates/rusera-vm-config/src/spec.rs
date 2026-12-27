//! `ConfigSpec` / `ConfigSpecTable` / `ConfigGroup`：默认值、可见标签、取值域与重定向。
//!
//! 对应 Kotlin `ConfigSpec.kt`。规格表不手抄：由探针从 Kotlin 活对象
//! `ConfigSpecTable.all` 导出为 `config_specs.tsv`，Rust 启动时解析并校验一致性。

use std::sync::OnceLock;

use crate::key::ConfigKey;
use crate::text::upper_kotlin;
use crate::value::{unescape, ConfigEnumKind, ConfigValue, ConfigValueType};

const SPECS_TSV: &str = include_str!("../../../tools/kernel-oracle/gen/config/config_specs.tsv");

/// 配置分组（决定写回哪个文件：GAME = `emuera.config`，REPLACE = `_Replace.csv`，
/// DEBUG = `debugconfig.txt`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ConfigGroup {
    Game,
    Debug,
    Replace,
}

impl ConfigGroup {
    pub const ALL: [ConfigGroup; 3] = [ConfigGroup::Game, ConfigGroup::Debug, ConfigGroup::Replace];

    pub fn name(self) -> &'static str {
        match self {
            ConfigGroup::Game => "GAME",
            ConfigGroup::Debug => "DEBUG",
            ConfigGroup::Replace => "REPLACE",
        }
    }

    fn from_tsv(s: &str) -> Option<ConfigGroup> {
        match s {
            "GAME" => Some(ConfigGroup::Game),
            "DEBUG" => Some(ConfigGroup::Debug),
            "REPLACE" => Some(ConfigGroup::Replace),
            _ => None,
        }
    }
}

/// 单条配置规格。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigSpec {
    pub key: ConfigKey,
    pub group: ConfigGroup,
    pub jp_label: String,
    pub en_label: String,
    pub value_type: ConfigValueType,
    pub default_value: ConfigValue,
    /// 读到该键重定向到另一个键（如兼容键映射）。
    pub redirect_on_read_to: Option<ConfigKey>,
    /// GUI 整数上下限（闭区间，`(first, last)`）。
    pub gui_int_range: Option<(i32, i32)>,
    upper_jp_label: String,
    upper_en_label: String,
}

impl ConfigSpec {
    /// 构造规格（大小写折叠标签在这里算好）。
    pub fn new(
        key: ConfigKey,
        group: ConfigGroup,
        jp_label: impl Into<String>,
        en_label: impl Into<String>,
        value_type: ConfigValueType,
        default_value: ConfigValue,
        redirect_on_read_to: Option<ConfigKey>,
        gui_int_range: Option<(i32, i32)>,
    ) -> ConfigSpec {
        let jp_label = jp_label.into();
        let en_label = en_label.into();
        let upper_jp_label = upper_kotlin(&jp_label);
        let upper_en_label = upper_kotlin(&en_label);
        ConfigSpec {
            key,
            group,
            jp_label,
            en_label,
            value_type,
            default_value,
            redirect_on_read_to,
            gui_int_range,
            upper_jp_label,
            upper_en_label,
        }
    }

    /// 配置名（`ConfigSpec.name` = 枚举成员名，`ConfigSpec.kt:57-58`）。
    pub fn name(&self) -> &'static str {
        self.key.name()
    }

    /// 大写日文标签。
    pub fn upper_jp_label(&self) -> &str {
        &self.upper_jp_label
    }

    /// 大写英文标签。
    pub fn upper_en_label(&self) -> &str {
        &self.upper_en_label
    }

    /// 写 `emuera.config` 时用的标签：Kotlin `labelForWrite` 返回
    /// `upperEnLabel` / `upperJpLabel`（`ConfigSpec.kt:86`）。
    pub fn label_for_write(&self, english: bool) -> &str {
        if english {
            &self.upper_en_label
        } else {
            &self.upper_jp_label
        }
    }

    /// 大写键是否命中该规格（`ConfigSpec.kt:75-83`）：
    /// 枚举名（仅对全大写名成立，如 FPS）→ 大写日文标签 → 可选的大写英文标签。
    pub fn matches_upper_key(&self, upper: &str, with_english_label: bool) -> bool {
        upper == self.name()
            || upper == self.upper_jp_label
            || (with_english_label && upper == self.upper_en_label)
    }
}

struct SpecData {
    all: Vec<ConfigSpec>,
}

fn spec_data() -> &'static SpecData {
    static DATA: OnceLock<SpecData> = OnceLock::new();
    DATA.get_or_init(|| SpecData {
        all: parse_specs_tsv_checked(SPECS_TSV)
            .unwrap_or_else(|e| panic!("内置配置规格表损坏（构建期资产）：{e}")),
    })
}

fn parse_specs_tsv_checked(text: &str) -> Result<Vec<ConfigSpec>, String> {
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let line_no = idx + 1;
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() != 11 {
            return Err(format!("第 {line_no} 行：列数 {} != 11", cols.len()));
        }
        let key_name = cols[2];
        let key = ConfigKey::from_name(key_name)
            .ok_or_else(|| format!("第 {line_no} 行：未知配置键名 {key_name:?}"))?;
        let group = ConfigGroup::from_tsv(cols[3])
            .ok_or_else(|| format!("第 {line_no} 行：未知分组 {:?}", cols[3]))?;
        let value_type = ConfigValueType::from_tsv(cols[4])
            .ok_or_else(|| format!("第 {line_no} 行：未知值类型 {:?}", cols[4]))?;
        let default_value = parse_encoded_default(cols[7])
            .ok_or_else(|| format!("第 {line_no} 行：默认值编码非法 {:?}", cols[7]))?;
        let redirect_on_read_to = if cols[8].is_empty() {
            None
        } else {
            let code = cols[8]
                .parse::<i32>()
                .map_err(|_| format!("第 {line_no} 行：重定向码非法 {:?}", cols[8]))?;
            Some(
                ConfigKey::from_code(code)
                    .ok_or_else(|| format!("第 {line_no} 行：重定向目标码 {code} 不存在"))?,
            )
        };
        let gui_int_range = match (cols[9].is_empty(), cols[10].is_empty()) {
            (false, false) => {
                let lo = cols[9]
                    .parse::<i32>()
                    .map_err(|_| format!("第 {line_no} 行：GUI 下界非法 {:?}", cols[9]))?;
                let hi = cols[10]
                    .parse::<i32>()
                    .map_err(|_| format!("第 {line_no} 行：GUI 上界非法 {:?}", cols[10]))?;
                Some((lo, hi))
            }
            _ => None,
        };
        out.push(ConfigSpec::new(
            key,
            group,
            unescape(cols[5]),
            unescape(cols[6]),
            value_type,
            default_value,
            redirect_on_read_to,
            gui_int_range,
        ));
    }
    Ok(out)
}

/// 解析探针编码的默认值单元格（`TYPE:payload`，见 gen_config_vectors.py）。
fn parse_encoded_default(cell: &str) -> Option<ConfigValue> {
    let (tag, body) = cell.split_once(':')?;
    match tag {
        "BOOL" => match body {
            "true" => Some(ConfigValue::Bool(true)),
            "false" => Some(ConfigValue::Bool(false)),
            _ => None,
        },
        "INT" => body.parse::<i32>().ok().map(ConfigValue::IntValue),
        "LONG" => body.parse::<i64>().ok().map(ConfigValue::LongValue),
        "STRING" => Some(ConfigValue::StringValue(unescape(body))),
        "CHAR" => body.parse::<u16>().ok().map(ConfigValue::CharValue),
        "COLOR" => {
            let mut it = body.split(',');
            let r = it.next()?.parse::<i32>().ok()?;
            let g = it.next()?.parse::<i32>().ok()?;
            let b = it.next()?.parse::<i32>().ok()?;
            if it.next().is_some() {
                return None;
            }
            Some(ConfigValue::ColorValue(crate::value::ColorValue { r, g, b }))
        }
        "STRING_LIST" => {
            let items = if body.is_empty() {
                Vec::new()
            } else {
                body.split('\u{1f}').map(unescape).collect()
            };
            Some(ConfigValue::StringList(items))
        }
        "LONG_LIST" => {
            let mut items = Vec::new();
            if !body.is_empty() {
                for part in body.split('\u{1f}') {
                    items.push(part.parse::<i64>().ok()?);
                }
            }
            Some(ConfigValue::LongList(items))
        }
        "ENUM" => {
            let (kind_name, constant) = body.split_once(':')?;
            let kind = ConfigEnumKind::from_name(kind_name)?;
            Some(ConfigValue::EnumValue {
                kind,
                constant: unescape(constant),
            })
        }
        _ => None,
    }
}

/// 配置规格表（对应 Kotlin `object ConfigSpecTable`）。
pub struct ConfigSpecTable;

impl ConfigSpecTable {
    /// Kotlin `ConfigSpecTable.all`（查找序 = game + replace + debug）。
    pub fn all() -> &'static [ConfigSpec] {
        &spec_data().all
    }

    /// 指定分组的规格（保持 `all` 内相对顺序）。
    pub fn specs_of(group: ConfigGroup) -> Vec<&'static ConfigSpec> {
        spec_data().all.iter().filter(|s| s.group == group).collect()
    }

    pub fn game_specs() -> Vec<&'static ConfigSpec> {
        Self::specs_of(ConfigGroup::Game)
    }

    pub fn debug_specs() -> Vec<&'static ConfigSpec> {
        Self::specs_of(ConfigGroup::Debug)
    }

    pub fn replace_specs() -> Vec<&'static ConfigSpec> {
        Self::specs_of(ConfigGroup::Replace)
    }

    /// 按配置键取规格。
    pub fn of(key: ConfigKey) -> Option<&'static ConfigSpec> {
        spec_data().all.iter().find(|s| s.key == key)
    }

    pub fn game_count() -> usize {
        Self::game_specs().len()
    }

    pub fn debug_count() -> usize {
        Self::debug_specs().len()
    }

    pub fn replace_count() -> usize {
        Self::replace_specs().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_covers_every_config_key_once() {
        let all = ConfigSpecTable::all();
        // Kotlin `ConfigSpecTable.all` 共 124 条（GAME 101 + DEBUG 7 + REPLACE 16）；
        // ConfigKey 有 125 个：`UseImageBuffer` 只是枚举成员，没有注册行。
        assert_eq!(all.len(), 124);
        for key in ConfigKey::ALL {
            let hits = all.iter().filter(|s| s.key == key).count();
            if key == ConfigKey::UseImageBuffer {
                assert_eq!(hits, 0, "UseImageBuffer must not be registered");
            } else {
                assert_eq!(hits, 1, "key {:?} appears {} times", key, hits);
            }
        }
    }

    #[test]
    fn default_values_match_value_types() {
        for s in ConfigSpecTable::all() {
            assert!(
                s.value_type.accepts(&s.default_value),
                "default of {} is {:?}, expected {}",
                s.key.name(),
                s.default_value,
                s.value_type.name()
            );
        }
    }

    #[test]
    fn upper_labels_follow_kotlin_case() {
        for s in ConfigSpecTable::all() {
            assert_eq!(s.upper_jp_label(), upper_kotlin(&s.jp_label));
            assert_eq!(s.upper_en_label(), upper_kotlin(&s.en_label));
            assert!(s.matches_upper_key(s.upper_jp_label(), false));
            assert!(s.matches_upper_key(s.upper_en_label(), true));
            // 英文标签只对 GAME 组认（withEnglishLabel=true）。
            let english_only = s.upper_en_label() != s.upper_jp_label()
                && s.upper_en_label() != s.name();
            if english_only {
                assert!(!s.matches_upper_key(s.upper_en_label(), false));
            }
            // Name 分支：传入的键已大写时，只有枚举名本身全大写（FPS）才命中；
            // 其余成员靠大写日文标签命中（若 jpLabel 恰与枚举名同文，如 UseLazyLoading）。
            let upper_name = upper_kotlin(s.name());
            assert_eq!(
                s.matches_upper_key(&upper_name, false),
                s.name() == upper_name || s.upper_jp_label() == upper_name,
                "spec {}",
                s.key.name()
            );
            assert_eq!(
                s.label_for_write(true),
                s.upper_en_label(),
                "labelForWrite(true)"
            );
            assert_eq!(
                s.label_for_write(false),
                s.upper_jp_label(),
                "labelForWrite(false)"
            );
        }
    }
}

#[cfg(test)]
mod host_builtins_p2_tests {
    use super::*;

    #[test]
    fn malformed_spec_rows_are_reported_with_line_number_not_dropped() {
        assert!(parse_specs_tsv_checked("bad\trow\n").unwrap_err().contains("第 1 行"));
        assert!(parse_specs_tsv_checked("a\tb\tNOT_A_KEY\tGAME\tINT\t\t\tTYPE:INT:0\t\t\t\t\n").is_err());
        let parsed = parse_specs_tsv_checked(SPECS_TSV).expect("builtin spec TSV must parse");
        // 规格表 124 条（与既有的 table_covers_every_config_key_once 口径一致）。
        assert_eq!(parsed.len(), 124);
    }
}
