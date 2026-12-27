//! `ConfigOverlay`：把覆盖表（hot reload / 补丁）按值写入 `ConfigStore`。
//!
//! 对应 Kotlin `ConfigOverlay.kt`。返回实际写入生效的键，按枚举 ordinal 排序
//! （Kotlin 用 `sortedBy { it.ordinal }`）；fixed 的 item 计入“未写入”。

use crate::key::ConfigKey;
use crate::store::ConfigStore;
use crate::value::ConfigValue;

/// 覆盖应用助手。
pub struct ConfigOverlay;

impl ConfigOverlay {
    /// 把 `overlay` 中的值写入 `store`，返回成功改动的键（ordinal 升序）。
    ///
    /// - fixed 的 item：跳过，不计入返回值；
    /// - 同键出现多次：按给定顺序依次尝试（后一次再覆盖前一次）；
    /// - 类型不匹配：视为未写入（不改值、不 panic）。
    pub fn apply_to(
        store: &mut ConfigStore,
        overlay: &[(ConfigKey, ConfigValue)],
    ) -> Vec<ConfigKey> {
        let mut changed: Vec<ConfigKey> = Vec::new();
        for (key, value) in overlay {
            let applied = match store.item_mut(*key) {
                Some(item) => item.assign(value.clone()).unwrap_or(false),
                None => false,
            };
            if applied {
                changed.push(*key);
            }
        }
        changed.sort_by_key(|k| k.ordinal());
        changed.dedup();
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_and_sorts_by_ordinal() {
        let mut s = ConfigStore::new();
        let changed = ConfigOverlay::apply_to(
            &mut s,
            &[
                (ConfigKey::WindowX, ConfigValue::IntValue(800)),
                (ConfigKey::FontSize, ConfigValue::IntValue(20)),
            ],
        );
        // 返回按 ordinal 升序：WindowX=11 < FontSize=21。
        assert_eq!(changed, vec![ConfigKey::WindowX, ConfigKey::FontSize]);
        assert_eq!(s.item_of(ConfigKey::WindowX).int_value(), 800);
    }

    #[test]
    fn fixed_item_not_reported() {
        let mut s = ConfigStore::new();
        s.item_of_mut(ConfigKey::FontSize).set_fixed(true);
        let changed = ConfigOverlay::apply_to(
            &mut s,
            &[
                (ConfigKey::FontSize, ConfigValue::IntValue(20)),
                (ConfigKey::WindowX, ConfigValue::IntValue(800)),
            ],
        );
        assert_eq!(changed, vec![ConfigKey::WindowX]);
        assert_eq!(s.item_of(ConfigKey::FontSize).int_value(), 18);
    }

    #[test]
    fn type_mismatch_is_ignored() {
        let mut s = ConfigStore::new();
        let changed = ConfigOverlay::apply_to(
            &mut s,
            &[(ConfigKey::FontSize, ConfigValue::Bool(true))],
        );
        assert!(changed.is_empty());
        assert_eq!(s.item_of(ConfigKey::FontSize).int_value(), 18);
    }
}
