//! L19-P3-7：同一结构化拒因可独立渲染为三语；旧 FFI/解析文案保持逐字兼容。

use rusera_vm_config::{
    ConfigKey, ConfigValue, ConfigValueType, LangKey, SettingsFixedCause, SettingsLoadDiagnostics,
    SettingsRejectDetail, SettingsSetResult, SettingsTextIssue,
};
use rusera_vm_host::settings_copy::{
    lang_key_text, localize_settings_diagnostics, reject_detail_text, rejected_detail_text,
    SettingsUiLanguage::{En, Ja, ZhCn},
};

fn rejected(detail: SettingsRejectDetail) -> SettingsSetResult {
    SettingsSetResult::rejected("FontSize", detail)
}

#[test]
fn legacy_ffi_japanese_is_byte_for_byte_the_old_session_catalog() {
    let cases = [
        (SettingsRejectDetail::UnknownId, "設定項目が見つかりません"),
        (
            SettingsRejectDetail::ReadOnlyGroup,
            "この設定はemuera.configに保存できません（読み取り専用グループ）",
        ),
        (
            SettingsRejectDetail::Fixed { cause: SettingsFixedCause::ConfigPinned },
            "この項目は固定されているため変更できません",
        ),
        (
            SettingsRejectDetail::Fixed { cause: SettingsFixedCause::AssignmentIgnored },
            "この項目は固定されているため変更できません",
        ),
        (
            SettingsRejectDetail::TypeMismatch {
                expected: Some(ConfigValueType::Bool),
                actual: Some(ConfigValueType::Int),
            },
            "設定項目の型が一致しません",
        ),
        (
            SettingsRejectDetail::InvalidText { issue: SettingsTextIssue::InvalidSpecification },
            "不正な指定です",
        ),
        (
            SettingsRejectDetail::InvalidText { issue: SettingsTextIssue::NonNumeric },
            "数字でない文字が含まれています",
        ),
        (
            SettingsRejectDetail::InvalidText { issue: SettingsTextIssue::InvalidColorSpecifier },
            "値をColor指定子として認識できません",
        ),
        (
            SettingsRejectDetail::InvalidText { issue: SettingsTextIssue::ContainsNewline },
            "配置值不能包含换行符",
        ),
        (SettingsRejectDetail::EmptyText, "空の値は設定できません"),
        (
            SettingsRejectDetail::OutOfRange {
                key: Some(ConfigKey::FontSize),
                requested: 1,
                min: 8,
                max: 72,
            },
            "フォントサイズが小さすぎます(8が下限)",
        ),
        (
            SettingsRejectDetail::OutOfRange {
                key: Some(ConfigKey::SaveDataNos),
                requested: 10,
                min: 20,
                max: 80,
            },
            "表示するセーブデータ数が少なすぎます(20が下限)",
        ),
        (
            SettingsRejectDetail::OutOfRange {
                key: Some(ConfigKey::SaveDataNos),
                requested: 81,
                min: 20,
                max: 80,
            },
            "表示するセーブデータ数が多すぎます(80が上限)",
        ),
        (
            SettingsRejectDetail::OutOfRange {
                key: Some(ConfigKey::MaxLog),
                requested: 100,
                min: 500,
                max: 100000,
            },
            "ログ表示行数が少なすぎます(500が下限)",
        ),
        (
            SettingsRejectDetail::OutOfRange {
                key: Some(ConfigKey::WindowX),
                requested: 100,
                min: 10,
                max: 20,
            },
            "設定値が範囲外です(10..20)",
        ),
    ];
    for (detail, expected) in cases {
        assert_eq!(reject_detail_text(&detail, Ja), expected, "detail={detail:?}");
        let result = rejected(detail);
        assert_eq!(rejected_detail_text(&result, Ja).as_deref(), Some(expected));
    }
    let applied = SettingsSetResult::applied("FontSize", ConfigValue::IntValue(20));
    assert_eq!(rejected_detail_text(&applied, Ja), None);
    assert_eq!(rejected_detail_text(&applied, En), None);
    assert_eq!(rejected_detail_text(&applied, ZhCn), None);
}

#[test]
fn same_structured_error_renders_independently_in_three_languages_and_shells() {
    let details = [
        SettingsRejectDetail::UnknownId,
        SettingsRejectDetail::ReadOnlyGroup,
        SettingsRejectDetail::Fixed { cause: SettingsFixedCause::ConfigPinned },
        SettingsRejectDetail::TypeMismatch {
            expected: Some(ConfigValueType::Int),
            actual: Some(ConfigValueType::Bool),
        },
        SettingsRejectDetail::InvalidText { issue: SettingsTextIssue::InvalidSpecification },
        SettingsRejectDetail::InvalidText { issue: SettingsTextIssue::NonNumeric },
        SettingsRejectDetail::InvalidText { issue: SettingsTextIssue::InvalidColorSpecifier },
        SettingsRejectDetail::InvalidText { issue: SettingsTextIssue::ContainsNewline },
        SettingsRejectDetail::EmptyText,
        SettingsRejectDetail::OutOfRange {
            key: Some(ConfigKey::WindowX),
            requested: 100,
            min: 10,
            max: 20,
        },
    ];
    for detail in &details {
        let zh = reject_detail_text(detail, ZhCn);
        let en = reject_detail_text(detail, En);
        let ja = reject_detail_text(detail, Ja);
        assert_ne!(zh, en, "{detail:?}");
        assert_ne!(en, ja, "{detail:?}");
        if matches!(
            detail,
            SettingsRejectDetail::InvalidText { issue: SettingsTextIssue::ContainsNewline }
        ) {
            // 旧 FFI 对这一分支原样透传中文；简体中文与兼容 Ja 槽同文，英文独立。
            assert_eq!(zh, "配置值不能包含换行符");
            assert_eq!(ja, zh);
        } else {
            assert_ne!(zh, ja, "{detail:?}");
        }
        assert!(!zh.is_empty() && !en.is_empty() && !ja.is_empty());
        assert!(en.is_ascii(), "English must not leak CJK: {en}");
    }
    let generic = SettingsRejectDetail::OutOfRange {
        key: Some(ConfigKey::WindowX),
        requested: 100,
        min: 10,
        max: 20,
    };
    assert!(reject_detail_text(&generic, ZhCn).contains("10..20"));
    assert!(reject_detail_text(&generic, En).contains("10..20"));
    assert!(reject_detail_text(&generic, Ja).contains("10..20"));
    assert_eq!(reject_detail_text(&generic, En), "The setting value is out of range (10..20).");

    // 同一 InvalidSpecification：解析告警旧桌面原文与设置写入旧 Session 原文是两种方言。
    assert_eq!(lang_key_text(LangKey::InvalidSpecification, Ja), "指定子が不正です");
    assert_eq!(
        reject_detail_text(
            &SettingsRejectDetail::InvalidText { issue: SettingsTextIssue::InvalidSpecification },
            Ja
        ),
        "不正な指定です"
    );
    assert_eq!(lang_key_text(LangKey::InvalidSpecification, ZhCn), "指定的值无效");
    assert_eq!(lang_key_text(LangKey::InvalidSpecification, En), "The specified value is invalid.");
}

#[test]
fn diagnostics_localize_the_structured_key_without_changing_the_core_fact() {
    let mut diagnostics = SettingsLoadDiagnostics {
        first_warning: LangKey::ContainsNonNumericCharacters.code().to_string(),
        first_warning_key: Some(LangKey::ContainsNonNumericCharacters),
        ..Default::default()
    };
    localize_settings_diagnostics(&mut diagnostics, En);
    assert_eq!(diagnostics.first_warning, "The value contains non-numeric characters.");
    assert_eq!(diagnostics.first_warning_key, Some(LangKey::ContainsNonNumericCharacters));
    localize_settings_diagnostics(&mut diagnostics, ZhCn);
    assert_eq!(diagnostics.first_warning, "包含非数字字符");
    localize_settings_diagnostics(&mut diagnostics, Ja);
    assert_eq!(diagnostics.first_warning, "数値以外の文字が含まれています");
    assert_eq!(diagnostics.first_warning_key, Some(LangKey::ContainsNonNumericCharacters));
}
