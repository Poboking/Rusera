//! 端口契约回归：具名方法 ↔ `invoke` 双向可达、统一缺端口错误、打印片段线值、OOM 单源前缀。

use rusera_vm_ports::budget::{format_oom_prefix, BudgetClass, BudgetError, OomReport};
use rusera_vm_ports::host_state::{
    CharacterPort, ConsoleChunkKind, ConsolePrintKind, EntityPort, SaveFilePort, StyleStatePort,
};
use rusera_vm_types::{CodeErrorKind, ErbError, Value};

struct NamedOnlyEntity {
    calls: usize,
}

impl EntityPort for NamedOnlyEntity {
    fn entity_create(&mut self, _args: &[Option<Value>]) -> Result<Value, ErbError> {
        self.calls += 1;
        Ok(Value::Int(7))
    }
}

struct InvokeOnlyEntity {
    calls: usize,
}

impl EntityPort for InvokeOnlyEntity {
    fn invoke(&mut self, name: &str, _args: &[Option<Value>]) -> Result<Value, ErbError> {
        if name == "ENTITY_CREATE" {
            self.calls += 1;
            Ok(Value::Int(9))
        } else {
            Err(ErbError::Code {
                kind: CodeErrorKind::Unsupported,
                message: rusera_vm_types::ErbStr::from_str("invoke-only mock"),
                line: 0,
            })
        }
    }
}

#[test]
fn named_entity_override_is_reachable_from_named_and_invoke() {
    let mut port = NamedOnlyEntity { calls: 0 };
    assert!(matches!(port.entity_create(&[]), Ok(Value::Int(7))));
    assert!(matches!(
        EntityPort::invoke(&mut port, "ENTITY_CREATE", &[]),
        Ok(Value::Int(7))
    ));
    assert_eq!(port.calls, 2);
    let err = EntityPort::invoke(&mut port, "ENTITY_DESTROY", &[]).unwrap_err();
    match err {
        ErbError::Code {
            kind: CodeErrorKind::Unsupported,
            message,
            ..
        } => assert_eq!(message.to_string(), "有状态内建 ENTITY_DESTROY：宿主端口 EntityPort 未注入"),
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

#[test]
fn invoke_only_override_still_serves_named_calls_without_recursing() {
    let mut port = InvokeOnlyEntity { calls: 0 };
    assert!(matches!(port.entity_create(&[]), Ok(Value::Int(9))));
    assert!(matches!(
        EntityPort::invoke(&mut port, "ENTITY_CREATE", &[]),
        Ok(Value::Int(9))
    ));
    assert_eq!(port.calls, 2);

    // 两侧均默认：无论从哪边进入都是 Unsupported，不得无限递归。
    let mut bare = Defaults;
    assert!(matches!(
        EntityPort::invoke(&mut bare, "ENTITY_CREATE", &[]),
        Err(ErbError::Code { kind: CodeErrorKind::Unsupported, .. })
    ));
    assert!(matches!(
        bare.entity_create(&[]),
        Err(ErbError::Code { kind: CodeErrorKind::Unsupported, .. })
    ));
}

struct Defaults;

impl StyleStatePort for Defaults {}
impl SaveFilePort for Defaults {}
impl CharacterPort for Defaults {}
impl EntityPort for Defaults {}

#[test]
fn missing_port_errors_share_one_constructor_format() {
    let mut d = Defaults;
    let style = StyleStatePort::invoke(&mut d, "STYLE", &[]);
    let save = SaveFilePort::invoke(&mut d, "SAVETEXT", &[]);
    let character = CharacterPort::invoke(&mut d, "CSVNAME", &[]);
    let mut entity = Defaults;
    let entity = EntityPort::invoke(&mut entity, "ENTITY_CREATE", &[]);
    for (name, port, result) in [
        ("STYLE", "StyleStatePort", style),
        ("SAVETEXT", "SaveFilePort", save),
        ("CSVNAME", "CharacterPort", character),
        ("ENTITY_CREATE", "EntityPort", entity),
    ] {
        match result.unwrap_err() {
            ErbError::Code {
                kind: CodeErrorKind::Unsupported,
                message,
                line,
            } => {
                assert_eq!(line, 0);
                let expected = format!("有状态内建 {name}：宿主端口 {port} 未注入");
                assert_eq!(message.to_string(), expected);
            }
            other => panic!("expected Unsupported, got {other:?}"),
        }
    }
}

#[test]
fn console_print_kind_wire_values_are_stable() {
    let all = [
        (ConsolePrintKind::Text, 0u8),
        (ConsolePrintKind::Newline, 1),
        (ConsolePrintKind::Button, 2),
        (ConsolePrintKind::Error, 3),
    ];
    for (kind, value) in all {
        assert_eq!(kind.as_u8(), value);
        assert_eq!(ConsolePrintKind::from_u8(value), Some(kind));
    }
    assert_eq!(ConsolePrintKind::from_u8(4), None);
    assert_eq!(ConsoleChunkKind::Text.as_u8(), 0);
    assert_eq!(ConsoleChunkKind::Newline.as_u8(), 1);
    assert_eq!(ConsoleChunkKind::from_u8_value(0), Some(ConsoleChunkKind::Text));
    assert_eq!(ConsoleChunkKind::from_u8_value(1), Some(ConsoleChunkKind::Newline));
    assert_eq!(ConsoleChunkKind::from_u8_value(2), None);
    assert_eq!(ConsoleChunkKind::from_u8_value(3), None);
    assert_eq!(
        ConsolePrintKind::from(ConsoleChunkKind::Text),
        ConsolePrintKind::Text
    );
    assert_eq!(
        ConsolePrintKind::from(ConsoleChunkKind::Newline),
        ConsolePrintKind::Newline
    );
    assert_eq!(
        ConsolePrintKind::for_chunk(ConsoleChunkKind::Text, true),
        ConsolePrintKind::Button
    );
    assert_eq!(
        ConsolePrintKind::for_chunk(ConsoleChunkKind::Newline, false),
        ConsolePrintKind::Newline
    );
}

#[test]
fn oom_prefix_has_a_single_formatter_and_line_aware_error() {
    let err = BudgetError {
        class: BudgetClass::Console,
        requested: 50,
        class_live: 0,
        live: 60,
        limit: 100,
    };
    let report = err.oom_report();
    assert_eq!(
        report.last_error_prefix(),
        format_oom_prefix(4, 50, 60, 100)
    );
    assert_eq!(format_oom_prefix(9, 1, 2, 3), "class=9 requested=1 committed=2 limit=3");
    let at_line = report.to_erb_error_at(37);
    match at_line {
        ErbError::Exec { message, line, .. } => {
            assert_eq!(message.to_string(), "class=4 requested=50 committed=60 limit=100");
            assert_eq!(line, 37);
        }
        other => panic!("expected Exec OOM, got {other:?}"),
    }
    let legacy = OomReport::from_error(&err).to_erb_error();
    assert!(matches!(legacy, ErbError::Exec { line: -1, .. }));
}
