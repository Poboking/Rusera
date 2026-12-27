//! L19-P3-7：config 设置裁决只返回结构化 reason/detail/参数，不含任何玩家语言文案。

use rusera_vm_config::{
    ConfigKey, ConfigParseException, ConfigValueType, LangKey, SettingsFixedCause,
    SettingsLoadDiagnostics, SettingsRejectDetail, SettingsRejectReason, SettingsSession,
    SettingsSetResult, SettingsTextIssue,
};

fn rejected(result: SettingsSetResult) -> (String, SettingsRejectReason, SettingsRejectDetail) {
    match result {
        SettingsSetResult::Rejected { id, reason, detail } => (id, reason, detail),
        other => panic!("expected structured rejection, got {other:?}"),
    }
}

#[test]
fn arbitrary_language_independent_structured_rejections_preserve_every_parameter() {
    let mut session = SettingsSession::with_defaults();

    let (id, reason, detail) = rejected(session.set("NoSuchSettingKey", "1"));
    assert_eq!(id, "NoSuchSettingKey");
    assert_eq!((reason, detail), (SettingsRejectReason::UnknownId, SettingsRejectDetail::UnknownId));

    let (id, reason, detail) = rejected(session.set("MaxShopItem", "50"));
    assert_eq!(id, "MaxShopItem");
    assert_eq!((reason, detail), (SettingsRejectReason::ReadOnlyGroup, SettingsRejectDetail::ReadOnlyGroup));

    let (_, reason, detail) = rejected(session.set_bool("FontSize", true));
    assert_eq!(reason, SettingsRejectReason::TypeMismatch);
    assert_eq!(
        detail,
        SettingsRejectDetail::TypeMismatch {
            expected: Some(ConfigValueType::Bool),
            actual: Some(ConfigValueType::Int),
        }
    );
    let (_, reason, detail) = rejected(session.set_int("UseMouse", 1));
    assert_eq!(reason, SettingsRejectReason::TypeMismatch);
    assert_eq!(
        detail,
        SettingsRejectDetail::TypeMismatch {
            expected: Some(ConfigValueType::Int),
            actual: Some(ConfigValueType::Bool),
        }
    );
    let (_, _, detail) = rejected(session.set_long("FontSize", 1));
    assert_eq!(
        detail,
        SettingsRejectDetail::TypeMismatch {
            expected: Some(ConfigValueType::Long),
            actual: Some(ConfigValueType::Int),
        }
    );
    let (_, _, detail) = rejected(session.set_string("UseMouse", "YES"));
    assert_eq!(
        detail,
        SettingsRejectDetail::TypeMismatch {
            expected: Some(ConfigValueType::String),
            actual: Some(ConfigValueType::Bool),
        }
    );

    for (raw, issue) in [
        ("maybe", SettingsTextIssue::InvalidSpecification),
        ("abc", SettingsTextIssue::NonNumeric),
    ] {
        let key = if raw == "maybe" { "UseMouse" } else { "FontSize" };
        let (_, reason, detail) = rejected(session.set(key, raw));
        assert_eq!(reason, SettingsRejectReason::InvalidText);
        assert_eq!(detail, SettingsRejectDetail::InvalidText { issue });
        assert_eq!(detail.code(), "invalid_text");
    }
    let (_, _, detail) = rejected(session.set("BackColor", "not-a-color"));
    assert_eq!(
        detail,
        SettingsRejectDetail::InvalidText { issue: SettingsTextIssue::InvalidColorSpecifier }
    );
    let (_, _, detail) = rejected(session.set("FontName", "line1\nline2"));
    assert_eq!(
        detail,
        SettingsRejectDetail::InvalidText { issue: SettingsTextIssue::ContainsNewline }
    );
    let (_, reason, detail) = rejected(session.set("ValidExtension", "   "));
    assert_eq!((reason, detail), (SettingsRejectReason::EmptyText, SettingsRejectDetail::EmptyText));

    let (_, reason, detail) = rejected(session.set("FontSize", "1"));
    assert_eq!(reason, SettingsRejectReason::OutOfRange);
    match detail {
        SettingsRejectDetail::OutOfRange { key, requested, min, max } => {
            assert_eq!(key, Some(ConfigKey::FontSize));
            assert_eq!(requested, 1);
            assert!(min > requested && min <= max, "bounds must be concrete: {min}..={max}");
            assert_eq!(detail.reason(), SettingsRejectReason::OutOfRange);
        }
        other => panic!("expected OutOfRange parameters, got {other:?}"),
    }
}

#[test]
fn lang_keys_and_parse_diagnostics_are_machine_readable_ascii_only() {
    let mut issue = SettingsRejectDetail::Fixed { cause: SettingsFixedCause::ConfigPinned };
    assert_eq!(issue.reason(), SettingsRejectReason::Fixed);
    assert_eq!(issue.code(), "fixed");
    issue = SettingsRejectDetail::Fixed { cause: SettingsFixedCause::AssignmentIgnored };
    assert_eq!(issue.reason(), SettingsRejectReason::Fixed);
    assert_eq!(SettingsTextIssue::from_lang_key(LangKey::NotExistColorSpecifier).code(), "invalid_color_specifier");
    assert_eq!(SettingsTextIssue::from_lang_key(LangKey::ContainsNonNumericCharacters).code(), "non_numeric");
    assert_eq!(SettingsTextIssue::from_lang_key(LangKey::InvalidSpecification).code(), "invalid_specification");
    for key in [LangKey::NotExistColorSpecifier, LangKey::ContainsNonNumericCharacters, LangKey::InvalidSpecification] {
        assert!(key.code().is_ascii());
    }
    let error = ConfigParseException {
        lang_key: LangKey::InvalidSpecification,
        line_no: 3,
        config_key: ConfigKey::UseMouse,
        raw_value: "maybe".to_string(),
    };
    assert_eq!(error.code(), "InvalidSpecification");
    assert_eq!(error.to_string(), "ERB.Configuration (InvalidSpecification)");
    assert!(error.to_string().is_ascii());

    let empty = SettingsLoadDiagnostics::default();
    assert!(empty.first_warning.is_empty());
    assert_eq!(empty.first_warning_key, None);
}
