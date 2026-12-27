//! W26-L5 `config/SettingsModel.kt` 纯裁决子集定向单测。
use rusera_vm_config::{
    ConfigKey, ConfigValue, ConfigValueType, SettingsConstraint, SettingsFixedCause, SettingsKind,
    SettingsRejectDetail, SettingsRejectReason, SettingsSaveImpact, SettingsSetResult,
};

#[test]
fn settings_kind_maps_all_thirteen_value_types() {
    assert_eq!(SettingsKind::of(ConfigValueType::Bool), SettingsKind::Bool);
    assert_eq!(SettingsKind::of(ConfigValueType::Int), SettingsKind::Int);
    assert_eq!(SettingsKind::of(ConfigValueType::Long), SettingsKind::Int);
    assert_eq!(SettingsKind::of(ConfigValueType::String), SettingsKind::String);
    assert_eq!(SettingsKind::of(ConfigValueType::Char), SettingsKind::String);
    assert_eq!(SettingsKind::of(ConfigValueType::Color), SettingsKind::String);
    assert_eq!(SettingsKind::of(ConfigValueType::StringList), SettingsKind::String);
    assert_eq!(SettingsKind::of(ConfigValueType::LongList), SettingsKind::String);
    assert_eq!(SettingsKind::of(ConfigValueType::TextDrawingModeEnum), SettingsKind::Enum);
    assert_eq!(SettingsKind::of(ConfigValueType::ReduceArgumentEnum), SettingsKind::Enum);
    assert_eq!(SettingsKind::of(ConfigValueType::DisplayWarningEnum), SettingsKind::Enum);
    assert_eq!(SettingsKind::of(ConfigValueType::UseLanguageEnum), SettingsKind::Enum);
    assert_eq!(SettingsKind::of(ConfigValueType::TextEditorTypeEnum), SettingsKind::Enum);
}

#[test]
fn constraints_predicates() {
    let bounds = SettingsConstraint::IntBounds { min: 1, max: 10 };
    assert!(bounds.contains_int(5));
    assert!(!bounds.contains_int(0));
    assert!(!bounds.contains_int(11));

    let text = SettingsConstraint::TextLength { min_length: 1, max_length: 4 };
    assert!(text.contains_text_len(3));
    assert!(!text.contains_text_len(5));

    let choices = SettingsConstraint::Choices(vec!["A".to_string(), "B".to_string()]);
    assert!(choices.contains_choice("B"));
    assert!(!choices.contains_choice("C"));

    assert!(!SettingsConstraint::None.contains_int(1));
}

#[test]
fn set_result_applied_and_rejected() {
    let applied = SettingsSetResult::applied("FONT_SIZE", ConfigValue::IntValue(12));
    assert!(applied.is_applied());
    match applied {
        SettingsSetResult::Applied { id, value } => {
            assert_eq!(id, "FONT_SIZE");
            assert_eq!(value, ConfigValue::IntValue(12));
        }
        _ => panic!("应为 Applied"),
    }

    let detail = SettingsRejectDetail::Fixed {
        cause: SettingsFixedCause::ConfigPinned,
    };
    let rejected = SettingsSetResult::rejected("X", detail.clone());
    assert!(!rejected.is_applied());
    match rejected {
        SettingsSetResult::Rejected {
            reason, detail: got, ..
        } => {
            assert_eq!(reason, SettingsRejectReason::Fixed);
            assert_eq!(got, detail);
            assert_eq!(got.code(), "fixed");
        }
        _ => panic!("应为 Rejected"),
    }
}

#[test]
fn save_impact_buckets_preserve_order_and_predicates() {
    let empty = SettingsSaveImpact::from_keys(&[]);
    assert!(empty.is_empty());
    assert!(!empty.requires_restart());
    assert!(!empty.hot_only());

    let hot = SettingsSaveImpact::from_keys(&[ConfigKey::SkipFrame]);
    assert!(hot.hot_only());
    assert!(!hot.requires_restart());
    assert_eq!(hot.hot, vec![ConfigKey::SkipFrame]);

    let restart = SettingsSaveImpact::from_keys(&[ConfigKey::FontSize]);
    assert!(restart.requires_restart());
    assert!(!restart.hot_only());
    assert_eq!(restart.restart, vec![ConfigKey::FontSize]);

    // 混合输入：两桶各自保持输入序。
    let mixed = SettingsSaveImpact::from_keys(&[ConfigKey::FontSize, ConfigKey::MaxShopItem]);
    assert_eq!(mixed.hot, vec![ConfigKey::MaxShopItem]);
    assert_eq!(mixed.restart, vec![ConfigKey::FontSize]);
    assert!(mixed.requires_restart());
    assert!(!mixed.hot_only());
}
