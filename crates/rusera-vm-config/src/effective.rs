//! `EffectiveConfig`：在已读完的 [`ConfigStore`] 之上算出生效配置（原版 `Config.SetConfig`
//! 的读取 + 夹取链，`Config.cs:296-486`）。
//!
//! 两个视图并存：[`EffectiveConfig::source`] 保留**原值**（含越界值与被钉住的条目），
//! 派生字段给出生效值；`emuera.config` 里 `MAXLOG:400` 时 `maxLog.effective == 500`
//! 而条目里仍是 400，下次写盘照旧写 400 —— 与原版一致（不回写条目）。
//!
//! 夹取顺序（与原版弹框顺序一致）：
//! 1. `FontSize < 8` → 8（`TOO_SMALL_FONT_SIZE`）
//! 2. `LineHeight < FontSize`（与**夹过之后**的 FontSize 比）→ FontSize
//! 3. `SaveDataNos < 20` → 20；`> 80` → 80
//! 4. `MaxLog < 500` → 500（无上限）
//! 5. `TextDrawingMode == WINAPI` → `TEXTRENDERER`（`WINAPI_UNSUPPORTED`，无标题）
//! 6. `AllowFunctionOverloading == false` 时 `WarnFunctionOverloading` 强制为 true
//! 7. `useLanguage` → [`LanguageSetting`]；`shapePositionShift = max(2, fontSize / 6)`；
//!    `drawableWidth = WindowX - shapePositionShift`；`ReduceArgumentOnLoad` → `YES|NO|ONCE`

use crate::item::ConfigItem;
use crate::key::ConfigKey;
use crate::store::ConfigStore;
use crate::value::{ConfigValue, ColorValue, ConfigEnumKind, LanguageSetting};

/// 字号下限（`Config.cs:431-435`）。
pub const FONT_SIZE_FLOOR: i32 = 8;
/// 显示存档数下限/上限（`Config.cs:441-450`）。
pub const SAVE_DATA_NOS_FLOOR: i32 = 20;
pub const SAVE_DATA_NOS_CEILING: i32 = 80;
/// `MAXLOG` 下限（`Config.cs:451-455`），无上限。
pub const MAX_LOG_FLOOR: i32 = 500;
/// `MAXLOG` 的「原值 / 生效值 / 是否被抬到下限」三元组。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaxLogSetting {
    pub requested: i32,
    pub effective: i32,
    pub raised_to_floor: bool,
}

impl MaxLogSetting {
    pub const DEFAULT: i32 = 5000;
    pub const FLOOR: i32 = MAX_LOG_FLOOR;
}

/// 夹取/改写提示的种类（`ordinal` 无意义，仅用于分派）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConfigClampKind {
    TooSmallFontSize,
    LineHeightLessThanFontSize,
    TooSmallDisplaySaveData,
    TooLargeDisplaySaveData,
    TooSmallLogSize,
    WinapiUnsupported,
}

/// 一条夹取提示：原版 `Dialog.Show` / `MessageBox.Show` 的数据化。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigClampNotice {
    pub kind: ConfigClampKind,
    pub key: Option<ConfigKey>,
    pub requested: String,
    pub effective: String,
}

/// 键改动的生效方式（`SettingsModel.kt` `ConfigApplyMode`，非 UI）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConfigApplyMode {
    /// 保存后立即可见（同一会话下一个使用点读新值）。
    Hot,
    /// 装配期烘死，必须重开会话。
    Restart,
}

/// 热更键全集（`SettingsModel.kt:128-134`，Kotlin 运行时导出，别手改）。
pub const HOT_KEYS: [ConfigKey; 5] = [
    ConfigKey::SkipFrame,
    ConfigKey::MaxShopItem,
    ConfigKey::CBMaxCB,
    ConfigKey::CBScrollCount,
    ConfigKey::CBMinTimer,
];

impl ConfigApplyMode {
    pub fn of(key: ConfigKey) -> ConfigApplyMode {
        if HOT_KEYS.contains(&key) {
            ConfigApplyMode::Hot
        } else {
            ConfigApplyMode::Restart
        }
    }

    /// 保持输入顺序分桶。
    pub fn split(keys: &[ConfigKey]) -> (Vec<ConfigKey>, Vec<ConfigKey>) {
        let mut hot = Vec::new();
        let mut restart = Vec::new();
        for &k in keys {
            if Self::of(k) == ConfigApplyMode::Hot {
                hot.push(k);
            } else {
                restart.push(k);
            }
        }
        (hot, restart)
    }
}

/// `reloadHot` 的三种去向。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigReloadResult {
    Applied {
        key: ConfigKey,
        previous: ConfigValue,
        value: ConfigValue,
    },
    NeedsRestart(ConfigKey),
    Fixed(ConfigKey),
    /// `assign` 返回类型不符（键可热更但值类型错误），不得并入 Fixed 桶。
    TypeMismatch(ConfigKey),
}

/// 生效配置视图。
#[derive(Clone, Debug)]
pub struct EffectiveConfig {
    /// 原值视图（含越界值与被钉住的条目）；`reload_hot` 写的就是它。
    pub source: ConfigStore,
    pub notices: Vec<ConfigClampNotice>,
    pub font_size: i32,
    pub line_height: i32,
    pub save_data_nos: i32,
    pub max_log: MaxLogSetting,
    pub text_drawing_mode: String,
    pub warn_function_overloading: bool,
    pub language: Option<LanguageSetting>,
    pub shape_position_shift: i32,
    pub drawable_width: i32,
    /// `None` = `ONCE`（保持上一次的值，由宿主合并）。
    pub need_reduce_argument_on_load: Option<bool>,
    /// GETCONFIG 原始大写键值表（文件原文键 → trim 值）。
    ///
    /// 由 [`crate::source::EffectiveConfig::load_emuera_config_bytes`] /
    /// [`crate::source::EffectiveConfig::from_config_map`] 填充；`EffectiveConfig::of`
    /// 直接构造时为空（测试/纯 store 路径）。exec `GETCONFIG` 经
    /// `KernelExec::set_config_map` 注入这张表（`expr.rs:1367`）。
    pub config_map: std::collections::HashMap<String, String>,
}

impl EffectiveConfig {
    /// 跑一遍读取 + 夹取链（要求 GAME 组条目齐全）。
    pub fn of(store: ConfigStore) -> EffectiveConfig {
        let mut eff = EffectiveConfig {
            source: store,
            notices: Vec::new(),
            font_size: FONT_SIZE_FLOOR,
            line_height: FONT_SIZE_FLOOR,
            save_data_nos: SAVE_DATA_NOS_FLOOR,
            max_log: MaxLogSetting {
                requested: MaxLogSetting::DEFAULT,
                effective: MaxLogSetting::DEFAULT,
                raised_to_floor: false,
            },
            text_drawing_mode: "TEXTRENDERER".to_string(),
            warn_function_overloading: true,
            language: None,
            shape_position_shift: 0,
            drawable_width: 0,
            need_reduce_argument_on_load: None,
            config_map: std::collections::HashMap::new(),
        };
        eff.recompute();
        eff
    }

    /// 热更裁决参考实现：命中 `HOT_KEYS` 才写入 `source` 并重算。
    ///
    /// 当前生产装配无调用方（设置写回走 `SettingsSession` 的显式保存/重启路径），
    /// 故此入口只在测试构建保留，用回归钉住 Hot/NeedsRestart/Fixed 三类裁决；
    /// 后续若接入运行时热更，须同时补生产调用方与宿主重算接线后再解除 `cfg(test)`。
    #[cfg(test)]
    pub fn reload_hot(&mut self, key: ConfigKey, value: ConfigValue) -> ConfigReloadResult {
        if ConfigApplyMode::of(key) != ConfigApplyMode::Hot {
            return ConfigReloadResult::NeedsRestart(key);
        }
        let applied = {
            let item = self.source.item_of_mut(key);
            let previous = item.value().clone();
            match item.assign(value.clone()) {
                Ok(true) => {}
                Ok(false) => return ConfigReloadResult::Fixed(key),
                Err(_) => return ConfigReloadResult::TypeMismatch(key),
            }
            (previous, item.value().clone())
        };
        self.recompute();
        ConfigReloadResult::Applied {
            key,
            previous: applied.0,
            value: applied.1,
        }
    }

    fn recompute(&mut self) {
        let mut found: Vec<ConfigClampNotice> = Vec::new();

        // Config.cs:319 —— 先取原样模式，WINAPI 改写放到夹取链最后。
        let mut drawing_mode = self
            .source
            .item_of(ConfigKey::TextDrawingMode)
            .enum_constant()
            .to_string();

        // Config.cs:332 + :431-435
        let mut size = self.source.item_of(ConfigKey::FontSize).int_value();
        if size < FONT_SIZE_FLOOR {
            found.push(clamp_notice(
                ConfigClampKind::TooSmallFontSize,
                ConfigKey::FontSize,
                size.to_string(),
                FONT_SIZE_FLOOR.to_string(),
            ));
            size = FONT_SIZE_FLOOR;
        }

        // Config.cs:334 + :436-440 —— 与夹过的 FontSize 比。
        let mut height = self.source.item_of(ConfigKey::LineHeight).int_value();
        if height < size {
            found.push(clamp_notice(
                ConfigClampKind::LineHeightLessThanFontSize,
                ConfigKey::LineHeight,
                height.to_string(),
                size.to_string(),
            ));
            height = size;
        }

        // Config.cs:338 + :441-450
        let mut save_nos = self.source.item_of(ConfigKey::SaveDataNos).int_value();
        if save_nos < SAVE_DATA_NOS_FLOOR {
            found.push(clamp_notice(
                ConfigClampKind::TooSmallDisplaySaveData,
                ConfigKey::SaveDataNos,
                save_nos.to_string(),
                SAVE_DATA_NOS_FLOOR.to_string(),
            ));
            save_nos = SAVE_DATA_NOS_FLOOR;
        }
        if save_nos > SAVE_DATA_NOS_CEILING {
            found.push(clamp_notice(
                ConfigClampKind::TooLargeDisplaySaveData,
                ConfigKey::SaveDataNos,
                save_nos.to_string(),
                SAVE_DATA_NOS_CEILING.to_string(),
            ));
            save_nos = SAVE_DATA_NOS_CEILING;
        }

        // Config.cs:325 + :451-455
        let requested_max_log = self.source.item_of(ConfigKey::MaxLog).int_value();
        let raised = requested_max_log < MaxLogSetting::FLOOR;
        if raised {
            found.push(clamp_notice(
                ConfigClampKind::TooSmallLogSize,
                ConfigKey::MaxLog,
                requested_max_log.to_string(),
                MaxLogSetting::FLOOR.to_string(),
            ));
        }

        // Config.cs:456-460 —— 夹取链最后一条。
        if drawing_mode == "WINAPI" {
            found.push(ConfigClampNotice {
                kind: ConfigClampKind::WinapiUnsupported,
                key: Some(ConfigKey::TextDrawingMode),
                requested: drawing_mode.clone(),
                effective: "TEXTRENDERER".to_string(),
            });
            drawing_mode = "TEXTRENDERER".to_string();
        }

        // Config.cs:345-352
        let warn = if !self
            .source
            .item_of(ConfigKey::AllowFunctionOverloading)
            .bool_value()
        {
            true
        } else {
            self.source
                .item_of(ConfigKey::WarnFunctionOverloading)
                .bool_value()
        };

        // Config.cs:412-430
        let language_constant = self
            .source
            .item_of(ConfigKey::useLanguage)
            .enum_constant()
            .to_string();
        let lang = ConfigEnumKind::UseLanguage.language_setting(&language_constant);

        // Config.cs:461-466（原版先赋 0、再判 != WINAPI：此时恒真）
        let shift = if drawing_mode != "WINAPI" {
            std::cmp::max(2, size / 6)
        } else {
            0
        };
        // C# `Config.cs:461-466` 的 int 减法未检查：按 Int32 回绕，避免 overflow-checks 下 panic。
        let drawable = self
            .source
            .item_of(ConfigKey::WindowX)
            .int_value()
            .wrapping_sub(shift);

        // Config.cs:594-604
        let need_reduce = match self
            .source
            .item_of(ConfigKey::ReduceArgumentOnLoad)
            .enum_constant()
        {
            "YES" => Some(true),
            "NO" => Some(false),
            _ => None,
        };

        self.notices = found;
        self.font_size = size;
        self.line_height = height;
        self.save_data_nos = save_nos;
        self.max_log = MaxLogSetting {
            requested: requested_max_log,
            effective: if raised {
                MaxLogSetting::FLOOR
            } else {
                requested_max_log
            },
            raised_to_floor: raised,
        };
        self.text_drawing_mode = drawing_mode;
        self.warn_function_overloading = warn;
        self.language = lang;
        self.shape_position_shift = shift;
        self.drawable_width = drawable;
        self.need_reduce_argument_on_load = need_reduce;
    }

    pub fn bool(&self, key: ConfigKey) -> bool {
        self.source.item_of(key).bool_value()
    }

    /// 四个被夹取的整型条目返回生效值，其余返回条目原值。
    pub fn int(&self, key: ConfigKey) -> i32 {
        match key {
            ConfigKey::FontSize => self.font_size,
            ConfigKey::LineHeight => self.line_height,
            ConfigKey::SaveDataNos => self.save_data_nos,
            ConfigKey::MaxLog => self.max_log.effective,
            _ => self.source.item_of(key).int_value(),
        }
    }

    pub fn long(&self, key: ConfigKey) -> i64 {
        self.source.item_of(key).long_value()
    }

    pub fn string(&self, key: ConfigKey) -> &str {
        self.source.item_of(key).string_value()
    }

    pub fn char(&self, key: ConfigKey) -> u16 {
        self.source.item_of(key).char_value()
    }

    pub fn color(&self, key: ConfigKey) -> ColorValue {
        self.source.item_of(key).color_value()
    }

    pub fn string_list(&self, key: ConfigKey) -> &[String] {
        self.source.item_of(key).string_list_value()
    }

    pub fn enum_constant(&self, key: ConfigKey) -> &str {
        match key {
            ConfigKey::TextDrawingMode => &self.text_drawing_mode,
            _ => self.source.item_of(key).enum_constant(),
        }
    }

    pub fn window_x(&self) -> i32 {
        self.int(ConfigKey::WindowX)
    }

    pub fn window_y(&self) -> i32 {
        self.int(ConfigKey::WindowY)
    }

    pub fn ignore_case(&self) -> bool {
        self.bool(ConfigKey::IgnoreCase)
    }

    pub fn use_rename_file(&self) -> bool {
        self.bool(ConfigKey::UseRenameFile)
    }

    pub fn system_allow_full_space(&self) -> bool {
        self.bool(ConfigKey::SystemAllowFullSpace)
    }

    pub fn english_config_output(&self) -> bool {
        self.bool(ConfigKey::EnglishConfigOutput)
    }

    pub fn font_name(&self) -> String {
        self.string(ConfigKey::FontName).to_string()
    }

    /// GETCONFIG 原始大写键值表（注入 `KernelExec::set_config_map` 用）。
    /// 生产装载路径（`load_emuera_config_bytes` / `from_config_map`）保证非空；
    /// 纯 `EffectiveConfig::of(store)` 构造时为空表。
    pub fn config_map(&self) -> &std::collections::HashMap<String, String> {
        &self.config_map
    }
}

fn clamp_notice(
    kind: ConfigClampKind,
    key: ConfigKey,
    requested: String,
    effective: String,
) -> ConfigClampNotice {
    ConfigClampNotice {
        kind,
        key: Some(key),
        requested,
        effective,
    }
}

/// 便捷：把 store 里一个条目按 [`ConfigItem`] 取引用（供测试/宿主）。
pub fn item<'a>(store: &'a ConfigStore, key: ConfigKey) -> &'a ConfigItem {
    store.item_of(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(store: &mut ConfigStore, key: ConfigKey, raw: &str) {
        use crate::item::TryParseOutcome;
        let outcome = store.item_of_mut(key).try_parse(Some(raw), 1);
        assert!(matches!(outcome, TryParseOutcome::Applied), "{key:?}={raw} -> {outcome:?}");
    }

    #[test]
    fn defaults_are_clean() {
        let eff = EffectiveConfig::of(ConfigStore::new());
        assert!(eff.notices.is_empty(), "{:?}", eff.notices);
        assert_eq!(eff.font_size, 18);
        assert_eq!(eff.line_height, 19);
        assert_eq!(eff.save_data_nos, 20);
        assert_eq!(
            eff.max_log,
            MaxLogSetting {
                requested: 5000,
                effective: 5000,
                raised_to_floor: false
            }
        );
        assert_eq!(eff.text_drawing_mode, "TEXTRENDERER");
        assert!(eff.warn_function_overloading);
        assert_eq!(eff.language, Some(LanguageSetting::Japanese));
        assert_eq!(eff.shape_position_shift, 3); // 18 / 6
        assert_eq!(eff.drawable_width, eff.window_x() - 3);
        assert_eq!(eff.need_reduce_argument_on_load, Some(false)); // NO
    }

    #[test]
    fn font_clamped_before_line_height_compare() {
        let mut store = ConfigStore::new();
        set(&mut store, ConfigKey::FontSize, "4");
        set(&mut store, ConfigKey::LineHeight, "5");
        let eff = EffectiveConfig::of(store);
        assert_eq!(eff.font_size, 8);
        assert_eq!(eff.line_height, 8, "LineHeight 与夹过的 FontSize 比");
        let kinds: Vec<_> = eff.notices.iter().map(|n| n.kind).collect();
        assert_eq!(
            kinds,
            vec![
                ConfigClampKind::TooSmallFontSize,
                ConfigClampKind::LineHeightLessThanFontSize
            ]
        );
        assert_eq!(eff.notices[0].requested, "4");
        assert_eq!(eff.notices[0].effective, "8");
        assert_eq!(eff.notices[0].key, Some(ConfigKey::FontSize));
        // 原条目不被夹取回写
        assert_eq!(eff.source.item_of(ConfigKey::FontSize).int_value(), 4);
    }

    #[test]
    fn line_height_alone_raises_to_font_size() {
        let mut store = ConfigStore::new();
        set(&mut store, ConfigKey::FontSize, "30");
        let eff = EffectiveConfig::of(store);
        assert_eq!(eff.font_size, 30);
        assert_eq!(eff.line_height, 30);
        assert_eq!(eff.notices.len(), 1);
        assert_eq!(
            eff.notices[0].kind,
            ConfigClampKind::LineHeightLessThanFontSize
        );
        assert_eq!(eff.notices[0].requested, "19");
        assert_eq!(eff.notices[0].effective, "30");
        assert_eq!(eff.shape_position_shift, 5);
    }

    #[test]
    fn save_data_nos_both_bounds() {
        let mut s = ConfigStore::new();
        set(&mut s, ConfigKey::SaveDataNos, "5");
        let eff = EffectiveConfig::of(s);
        assert_eq!(eff.save_data_nos, 20);
        assert_eq!(eff.notices.len(), 1);
        assert_eq!(eff.notices[0].kind, ConfigClampKind::TooSmallDisplaySaveData);
        assert_eq!(eff.notices[0].key, Some(ConfigKey::SaveDataNos));
        assert_eq!(eff.notices[0].requested, "5");
        assert_eq!(eff.notices[0].effective, "20");

        let mut s = ConfigStore::new();
        set(&mut s, ConfigKey::SaveDataNos, "100");
        let eff = EffectiveConfig::of(s);
        assert_eq!(eff.save_data_nos, 80);
        assert_eq!(eff.notices.len(), 1);
        assert_eq!(eff.notices[0].kind, ConfigClampKind::TooLargeDisplaySaveData);
        assert_eq!(eff.notices[0].requested, "100");
        assert_eq!(eff.notices[0].effective, "80");
    }

    #[test]
    fn maxlog_floor_does_not_write_back() {
        let mut store = ConfigStore::new();
        set(&mut store, ConfigKey::MaxLog, "400");
        let eff = EffectiveConfig::of(store);
        assert_eq!(eff.max_log.requested, 400);
        assert_eq!(eff.max_log.effective, 500);
        assert!(eff.max_log.raised_to_floor);
        assert_eq!(eff.int(ConfigKey::MaxLog), 500);
        assert_eq!(eff.source.item_of(ConfigKey::MaxLog).int_value(), 400);
        assert_eq!(eff.notices.len(), 1);
        assert_eq!(eff.notices[0].kind, ConfigClampKind::TooSmallLogSize);
        assert_eq!(eff.notices[0].key, Some(ConfigKey::MaxLog));
        // 无上限
        let mut store = ConfigStore::new();
        set(&mut store, ConfigKey::MaxLog, "5000000");
        let eff = EffectiveConfig::of(store);
        assert_eq!(eff.max_log.effective, 5_000_000);
        assert!(eff.notices.is_empty());
    }

    #[test]
    fn winapi_rewritten_last_without_title() {
        let mut store = ConfigStore::new();
        set(&mut store, ConfigKey::TextDrawingMode, "WINAPI");
        set(&mut store, ConfigKey::MaxLog, "1");
        let eff = EffectiveConfig::of(store);
        assert_eq!(eff.text_drawing_mode, "TEXTRENDERER");
        assert_eq!(eff.enum_constant(ConfigKey::TextDrawingMode), "TEXTRENDERER");
        assert_eq!(eff.source.item_of(ConfigKey::TextDrawingMode).enum_constant(), "WINAPI");
        // 顺序：MaxLog 提示在前，WINAPI 在最后
        assert_eq!(
            eff.notices.iter().map(|n| n.kind).collect::<Vec<_>>(),
            vec![
                ConfigClampKind::TooSmallLogSize,
                ConfigClampKind::WinapiUnsupported
            ]
        );
        let winapi = &eff.notices[1];
        assert_eq!(winapi.key, Some(ConfigKey::TextDrawingMode));
        assert_eq!(winapi.requested, "WINAPI");
        assert_eq!(winapi.effective, "TEXTRENDERER");
        // 改写后恒 != WINAPI ⇒ 位移仍 max(2, fontSize/6)
        assert_eq!(eff.shape_position_shift, 3);
        assert_eq!(eff.drawable_width, eff.window_x() - 3);
    }

    /// L19-P2-9：WindowX = i32::MIN 时 `WindowX - shift` 按 Int32 回绕，不 panic。
    #[test]
    fn drawable_width_wraps_like_unchecked_int_subtraction() {
        let mut store = ConfigStore::new();
        set(&mut store, ConfigKey::WindowX, &i32::MIN.to_string());
        let eff = EffectiveConfig::of(store);
        assert_eq!(eff.shape_position_shift, 3);
        assert_eq!(eff.drawable_width, i32::MIN.wrapping_sub(3));
        // i32::MAX 方向保持普通减法。
        let mut store = ConfigStore::new();
        set(&mut store, ConfigKey::WindowX, &i32::MAX.to_string());
        let eff = EffectiveConfig::of(store);
        assert_eq!(eff.drawable_width, i32::MAX - 3);
    }

    #[test]
    fn overloading_flags_and_language_and_reduce() {
        let mut store = ConfigStore::new();
        set(&mut store, ConfigKey::AllowFunctionOverloading, "false");
        set(&mut store, ConfigKey::WarnFunctionOverloading, "false");
        let eff = EffectiveConfig::of(store);
        assert!(eff.warn_function_overloading, "不允许覆盖 ⇒ 告警强制开");
        assert_eq!(
            eff.source.item_of(ConfigKey::WarnFunctionOverloading).bool_value(),
            false
        );

        let mut store = ConfigStore::new();
        set(&mut store, ConfigKey::AllowFunctionOverloading, "true");
        set(&mut store, ConfigKey::WarnFunctionOverloading, "false");
        assert!(!EffectiveConfig::of(store).warn_function_overloading);

        let mut store = ConfigStore::new();
        set(&mut store, ConfigKey::useLanguage, "CHINESE_HANS");
        set(&mut store, ConfigKey::ReduceArgumentOnLoad, "YES");
        let eff = EffectiveConfig::of(store);
        assert_eq!(eff.language, Some(LanguageSetting::ChineseHans));
        assert_eq!(eff.need_reduce_argument_on_load, Some(true));

        let mut store = ConfigStore::new();
        set(&mut store, ConfigKey::ReduceArgumentOnLoad, "ONCE");
        assert_eq!(EffectiveConfig::of(store).need_reduce_argument_on_load, None);
    }

    #[test]
    fn apply_mode_and_reload_hot() {
        assert_eq!(ConfigApplyMode::of(ConfigKey::MaxShopItem), ConfigApplyMode::Hot);
        assert_eq!(ConfigApplyMode::of(ConfigKey::SkipFrame), ConfigApplyMode::Hot);
        assert_eq!(ConfigApplyMode::of(ConfigKey::FontSize), ConfigApplyMode::Restart);
        let (hot, restart) = ConfigApplyMode::split(&[
            ConfigKey::FontSize,
            ConfigKey::CBMinTimer,
            ConfigKey::WindowX,
            ConfigKey::CBMaxCB,
        ]);
        assert_eq!(hot, vec![ConfigKey::CBMinTimer, ConfigKey::CBMaxCB]);
        assert_eq!(restart, vec![ConfigKey::FontSize, ConfigKey::WindowX]);

        let mut eff = EffectiveConfig::of(ConfigStore::new());
        match eff.reload_hot(ConfigKey::FontSize, ConfigValue::IntValue(64)) {
            ConfigReloadResult::NeedsRestart(k) => assert_eq!(k, ConfigKey::FontSize),
            other => panic!("{other:?}"),
        }
        assert_eq!(eff.int(ConfigKey::FontSize), 18);
        assert_eq!(eff.source.item_of(ConfigKey::FontSize).int_value(), 18);

        match eff.reload_hot(ConfigKey::MaxShopItem, ConfigValue::IntValue(42)) {
            ConfigReloadResult::Applied { key, previous, value } => {
                assert_eq!(key, ConfigKey::MaxShopItem);
                assert_eq!(previous, ConfigValue::IntValue(100));
                assert_eq!(value, ConfigValue::IntValue(42));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(eff.source.item_of(ConfigKey::MaxShopItem).int_value(), 42);

        // 热更 MaxShopItem 不影响派生字段；类型错必须报 TypeMismatch，不得伪装成 Fixed（钉住）。
        match eff.reload_hot(ConfigKey::MaxShopItem, ConfigValue::Bool(true)) {
            ConfigReloadResult::TypeMismatch(k) => assert_eq!(k, ConfigKey::MaxShopItem),
            other => panic!("{other:?}"),
        }
        assert_eq!(eff.source.item_of(ConfigKey::MaxShopItem).int_value(), 42);
    }

    #[test]
    fn reload_hot_fixed_item_is_refused() {
        // 用 parser 的 fix 路径构造固定条目（fixed.config 层 fix=true）。
        // SkipFrame 属于 GAME 组（英文标签 "Skip frames"）且在 HOT_KEYS 里。
        let file = crate::parser::ConfigFile::new("fixed.config", vec!["Skip frames:7".to_string()]);
        let fixed_store = {
            let mut store = ConfigStore::new();
            let _ = crate::parser::EmueraConfigParser::load_game_file(
                &file,
                &mut store,
                true,
                false,
            );
            store
        };
        let mut eff = EffectiveConfig::of(fixed_store);
        assert_eq!(eff.source.item_of(ConfigKey::SkipFrame).int_value(), 7);
        assert!(eff.source.item_of(ConfigKey::SkipFrame).fixed());
        match eff.reload_hot(ConfigKey::SkipFrame, ConfigValue::IntValue(99)) {
            ConfigReloadResult::Fixed(k) => assert_eq!(k, ConfigKey::SkipFrame),
            other => panic!("{other:?}"),
        }
        assert_eq!(eff.source.item_of(ConfigKey::SkipFrame).int_value(), 7);
    }

    const HOT_KEYS_TSV: &str =
        include_str!("../../../tools/kernel-oracle/gen/config/config_hot_keys.tsv");

    #[test]
    fn hot_keys_match_kotlin_export_and_apply_mode() {
        let rows: Vec<[&str; 3]> = HOT_KEYS_TSV
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| {
                let mut c = l.split('\t');
                [c.next().unwrap(), c.next().unwrap(), c.next().unwrap()]
            })
            .collect();
        assert_eq!(rows.len(), HOT_KEYS.len());
        for (row, key) in rows.iter().zip(HOT_KEYS.iter()) {
            assert_eq!(row[0].parse::<usize>().unwrap(), key.ordinal());
            assert_eq!(row[1].parse::<i32>().unwrap(), key.code());
            assert_eq!(row[2], key.name());
        }
        // 期望值只取自 Kotlin 导出的 TSV 名字列（独立外部事实），不再用被测 HOT_KEYS 自己算期望。
        let exported_hot_names: Vec<&str> = rows.iter().map(|row| row[2]).collect();
        for key in crate::key::ALL_KEYS {
            let want = if exported_hot_names.contains(&key.name()) {
                ConfigApplyMode::Hot
            } else {
                ConfigApplyMode::Restart
            };
            assert_eq!(ConfigApplyMode::of(key), want, "{key:?}");
        }
    }
}
