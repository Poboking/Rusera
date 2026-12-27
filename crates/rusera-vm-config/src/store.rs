//! `ConfigStore`：一组 `ConfigItem` 的有序容器与按标签解析。
//!
//! 对应 Kotlin `ConfigStore.kt`。默认构造装载 `ConfigSpecTable.all()` 全部规格；
//! GAME / REPLACE / DEBUG 三组各自按“大写键 == spec.name 或 spec.upperEnLabel”解析，
//! 解析顺序 game → replace → debug（`resolveAny`）。

use std::collections::BTreeMap;

use crate::item::ConfigItem;
use crate::key::{ConfigKey, ALL_KEYS};
use crate::spec::{ConfigGroup, ConfigSpec, ConfigSpecTable};
use crate::text::upper_kotlin;
use crate::value::ConfigValue;

/// 配置存储（全部配置项）。
#[derive(Clone, Debug)]
pub struct ConfigStore {
    items: Vec<ConfigItem>,
    /// `ConfigKey` ordinal → `items` index; key lookup is O(1) rather than scanning.
    by_key: Vec<Option<usize>>,
}

impl Default for ConfigStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ConfigStore {
    /// 全量规格的默认存储。
    pub fn new() -> ConfigStore {
        Self::with_specs(ConfigSpecTable::all().to_vec())
    }

    /// 用给定规格列表建存储（顺序即 items 顺序；值 = 各默认值）。
    pub fn with_specs(specs: Vec<ConfigSpec>) -> ConfigStore {
        let items: Vec<ConfigItem> = specs.into_iter().map(ConfigItem::new).collect();
        let mut by_key = vec![None; ALL_KEYS.len()];
        for (pos, item) in items.iter().enumerate() {
            let slot = item.key() as usize;
            if slot < by_key.len() {
                by_key[slot] = Some(pos);
            }
        }
        ConfigStore { items, by_key }
    }

    /// 全部配置项（规格顺序）。
    pub fn items(&self) -> &[ConfigItem] {
        &self.items
    }

    pub fn item(&self, key: ConfigKey) -> Option<&ConfigItem> {
        let pos = (*self.by_key.get(key as usize)?)?;
        self.items.get(pos)
    }

    pub fn item_mut(&mut self, key: ConfigKey) -> Option<&mut ConfigItem> {
        let pos = (*self.by_key.get(key as usize)?)?;
        self.items.get_mut(pos)
    }

    /// 按键取 item（缺键视为调用方违例，与 Kotlin `checkNotNull` 同义 panic）。
    pub fn item_of(&self, key: ConfigKey) -> &ConfigItem {
        self.item(key)
            .unwrap_or_else(|| panic!("config store has no spec for {}", key.name()))
    }

    pub fn item_of_mut(&mut self, key: ConfigKey) -> &mut ConfigItem {
        self.item_mut(key)
            .unwrap_or_else(|| panic!("config store has no spec for {}", key.name()))
    }

    /// 指定分组的配置项。
    pub fn items_of(&self, group: ConfigGroup) -> Vec<&ConfigItem> {
        self.items
            .iter()
            .filter(|i| i.spec().group == group)
            .collect()
    }

    /// `upper_key` 已是大写，在 GAME 组内匹配（认英文标签，`ConfigStore.kt:38-43`）。
    pub fn resolve_game_key(&self, upper_key: &str) -> Option<&ConfigItem> {
        self.resolve_in(ConfigGroup::Game, upper_key)
    }

    pub fn resolve_replace_key(&self, upper_key: &str) -> Option<&ConfigItem> {
        self.resolve_in(ConfigGroup::Replace, upper_key)
    }

    pub fn resolve_debug_key(&self, upper_key: &str) -> Option<&ConfigItem> {
        self.resolve_in(ConfigGroup::Debug, upper_key)
    }

    fn resolve_in(&self, group: ConfigGroup, upper_key: &str) -> Option<&ConfigItem> {
        let with_english_label = group == ConfigGroup::Game;
        self.items
            .iter()
            .find(|i| {
                i.spec().group == group
                    && i.spec().matches_upper_key(upper_key, with_english_label)
            })
    }

    /// 任意组：先大写 `raw_key`，按 GAME → REPLACE → DEBUG 查。
    pub fn resolve_any_key(&self, raw_key: &str) -> Option<&ConfigItem> {
        let upper = upper_kotlin(raw_key);
        self.resolve_game_key(&upper)
            .or_else(|| self.resolve_replace_key(&upper))
            .or_else(|| self.resolve_debug_key(&upper))
    }

    /// 清除 GAME 组所有 fixed 标记。
    pub fn unfix_game_items(&mut self) {
        for item in self.items.iter_mut() {
            if item.spec().group == ConfigGroup::Game {
                item.set_fixed(false);
            }
        }
    }

    /// 深拷贝存储（覆盖已有值 + fixed 标记）。
    pub fn copy(&self) -> ConfigStore {
        ConfigStore {
            items: self.items.clone(),
            by_key: self.by_key.clone(),
        }
    }

    /// `key -> 当前值` 快照（键序 = 枚举序）。
    pub fn snapshot(&self) -> BTreeMap<ConfigKey, ConfigValue> {
        self.items
            .iter()
            .map(|i| (i.key(), i.value().clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_resolution() {
        let s = ConfigStore::new();
        assert_eq!(s.items().len(), 124);
        assert_eq!(s.item_of(ConfigKey::FontSize).int_value(), 18);
        // 枚举名大小写参与匹配（`ConfigSpec.name` = "FontSize"），大写 "FONTSIZE" 不中；
        // 英文标签 "Font size" 大写后命中 GAME 组（withEnglishLabel=true）。
        assert!(s.resolve_game_key("FONTSIZE").is_none());
        assert_eq!(
            s.resolve_game_key("FONT SIZE").map(|i| i.key()),
            Some(ConfigKey::FontSize)
        );
        // 传入未大写的枚举名时仍通过 Name 分支命中（ConfigSpec.kt:76-78）。
        assert_eq!(
            s.resolve_game_key("FontSize").map(|i| i.key()),
            Some(ConfigKey::FontSize)
        );
        assert_eq!(
            s.resolve_game_key("FPS").map(|i| i.key()),
            Some(ConfigKey::FPS),
            "全大写枚举名走 Name 分支"
        );
        // REPLACE / DEBUG 组不认英文标签
        assert!(s.resolve_replace_key("MAX SHOP ITEM").is_none());
        // REPLACE 组走日文标签大写（汚れの初期値），英文标签与枚举名都不认。
        assert_eq!(
            s.resolve_replace_key("汚れの初期値").map(|i| i.key()),
            Some(ConfigKey::StainDefault)
        );
        assert!(s.resolve_replace_key("DEFAULT STAIN").is_none());
        assert!(s.resolve_any_key("staindefault").is_none());
        assert!(s.resolve_any_key("Max shop item").is_none());
        assert_eq!(
            s.resolve_any_key("販売アイテム数").map(|i| i.key()),
            Some(ConfigKey::MaxShopItem)
        );
        assert!(s.resolve_any_key("no_such_key").is_none());
    }

    #[test]
    fn copy_is_deep_and_fixed_flag_follows() {
        let mut s = ConfigStore::new();
        {
            let item = s.item_of_mut(ConfigKey::FontSize);
            item.set_fixed(true);
            assert_eq!(item.assign(ConfigValue::IntValue(30)), Ok(false));
        }
        s.item_of_mut(ConfigKey::WindowX)
            .try_parse(Some("900"), 1);
        let c = s.copy();
        assert!(c.item_of(ConfigKey::FontSize).fixed());
        assert_eq!(c.item_of(ConfigKey::WindowX).int_value(), 900);
        s.unfix_game_items();
        assert!(!s.item_of(ConfigKey::FontSize).fixed());
        assert!(c.item_of(ConfigKey::FontSize).fixed());
    }

    #[test]
    fn ordinal_index_handles_subset_order_and_copy_without_spec_cache() {
        let specs = vec![
            ConfigSpecTable::of(ConfigKey::LastKey).unwrap().clone(),
            ConfigSpecTable::of(ConfigKey::FontSize).unwrap().clone(),
        ];
        let mut s = ConfigStore::with_specs(specs);
        assert_eq!(s.items().len(), 2);
        assert_eq!(s.items()[0].key(), ConfigKey::LastKey);
        assert_eq!(s.item_of(ConfigKey::FontSize).int_value(), 18);
        assert!(s.item(ConfigKey::FPS).is_none());
        s.item_of_mut(ConfigKey::LastKey)
            .try_parse(Some("9223372036854775807"), 1);
        let copied = s.copy();
        assert_eq!(
            copied.item_of(ConfigKey::LastKey).long_value(),
            i64::MAX,
            "copy rebuilds the ordinal index from item specs"
        );
        assert_eq!(copied.items().iter().map(|i| i.key()).collect::<Vec<_>>(), s.items().iter().map(|i| i.key()).collect::<Vec<_>>());
    }
}
