//! `StyleState` 域（11 名）定向探针。
//!
//! 断言口径来自 Kotlin `ConsoleQueryMethods.kt` 与
//! `FunctionMethodCreator.cs:3648-3806,3922-3950`。这些是为了逐分支覆盖
//! 而按基准语义推的探针；oracle 向量（若由 lead 补入）登记在交付 TODO(verify)。

use rusera_vm_builtins::resolve_id;
use rusera_vm_builtins::stateful::{
    handler_group, invoke_stateful_named, is_implemented, Hosts, StatefulContext,
    StatefulGroup, StatefulState,
};
use rusera_vm_ports::host_state::{
    ConsoleStyleSnapshot, StyleStatePort, DEFAULT_BACK_COLOR, DEFAULT_FOCUS_COLOR,
    DEFAULT_FONT_NAME, DEFAULT_FORE_COLOR, DEFAULT_PRINT_C_LENGTH, DEFAULT_PRINT_C_PER_LINE,
};
use rusera_vm_types::{CodeErrorKind, ErbError, ErbStr, Value};

struct MockStyle {
    snapshot: Option<ConsoleStyleSnapshot>,
    c_per_line: i64,
    c_length: i64,
}

impl MockStyle {
    fn new(snapshot: Option<ConsoleStyleSnapshot>) -> Self {
        Self {
            snapshot,
            c_per_line: DEFAULT_PRINT_C_PER_LINE,
            c_length: DEFAULT_PRINT_C_LENGTH,
        }
    }
}

impl StyleStatePort for MockStyle {
    fn console_style(&mut self) -> Option<ConsoleStyleSnapshot> {
        self.snapshot.clone()
    }

    fn print_c_per_line(&mut self) -> i64 {
        self.c_per_line
    }

    fn print_c_length(&mut self) -> i64 {
        self.c_length
    }
}

fn call(name: &str, host: Option<&mut MockStyle>) -> Result<Value, ErbError> {
    let mut state = StatefulState::new();
    let style: Option<&mut dyn StyleStatePort> =
        host.map(|h| h as &mut dyn StyleStatePort);
    let hosts = Hosts::builder().style_opt(style).build();
    let mut ctx = StatefulContext::new(hosts, &mut state);
    invoke_stateful_named(name, &[], &mut ctx)
}

fn int_of(r: Result<Value, ErbError>) -> i64 {
    match r {
        Ok(Value::Int(v)) => v,
        other => panic!("expected Int, got {other:?}"),
    }
}

fn str_of(r: Result<Value, ErbError>) -> String {
    match r {
        Ok(Value::Str(s)) => s.to_string(),
        other => panic!("expected Str, got {other:?}"),
    }
}

fn rgb([r, g, b]: [u8; 3]) -> i64 {
    ((r as i64) << 16) | ((g as i64) << 8) | (b as i64)
}

#[test]
fn all_eleven_names_are_implemented_in_style_state_group() {
    for name in [
        "GETCOLOR",
        "GETDEFCOLOR",
        "GETBGCOLOR",
        "GETDEFBGCOLOR",
        "GETFOCUSCOLOR",
        "GETSTYLE",
        "GETFONT",
        "CURRENTALIGN",
        "CURRENTREDRAW",
        "PRINTCPERLINE",
        "PRINTCLENGTH",
    ] {
        let id = resolve_id(name).unwrap_or_else(|| panic!("resolve {name}"));
        assert_eq!(handler_group(id), Some(StatefulGroup::StyleState), "{name}");
        assert!(is_implemented(id), "{name}");
    }
}

#[test]
fn default_snapshot_matches_kotlin_sink_and_config_defaults() {
    let mut host = MockStyle::new(Some(ConsoleStyleSnapshot::default()));
    let s = host.snapshot.clone().unwrap();
    assert_eq!(s.def_fore, DEFAULT_FORE_COLOR);
    assert_eq!(s.def_back, DEFAULT_BACK_COLOR);
    assert_eq!(s.focus, DEFAULT_FOCUS_COLOR);
    assert_eq!(s.font_name.to_string(), DEFAULT_FONT_NAME);
    assert_eq!(s.fore, None);
    assert_eq!(s.back, None);
    assert_eq!(s.alignment, 0);
    assert_eq!(s.redraw, 1);

    assert_eq!(int_of(call("GETCOLOR", Some(&mut host))), 0xC0C0C0);
    assert_eq!(int_of(call("GETDEFCOLOR", Some(&mut host))), 0xC0C0C0);
    assert_eq!(int_of(call("GETBGCOLOR", Some(&mut host))), 0x000000);
    assert_eq!(int_of(call("GETDEFBGCOLOR", Some(&mut host))), 0x000000);
    assert_eq!(int_of(call("GETFOCUSCOLOR", Some(&mut host))), 0xFFFF00);
    assert_eq!(int_of(call("GETSTYLE", Some(&mut host))), 0);
    assert_eq!(str_of(call("GETFONT", Some(&mut host))), "ＭＳ ゴシック");
    assert_eq!(str_of(call("CURRENTALIGN", Some(&mut host))), "LEFT");
    assert_eq!(int_of(call("CURRENTREDRAW", Some(&mut host))), 1);
    assert_eq!(int_of(call("PRINTCPERLINE", Some(&mut host))), 3);
    assert_eq!(int_of(call("PRINTCLENGTH", Some(&mut host))), 25);
}

#[test]
fn explicit_fore_back_fallbacks_and_alignment_mapping() {
    let mut host = MockStyle::new(Some(ConsoleStyleSnapshot {
        fore: Some([1, 2, 3]),
        back: Some([0xAA, 0xBB, 0xCC]),
        def_fore: [0x10, 0x20, 0x30],
        def_back: [0x40, 0x50, 0x60],
        focus: [0x01, 0x02, 0x03],
        font_style_mask: 1 | 2 | 4 | 8,
        font_name: ErbStr::from_str("Custom Font"),
        alignment: 1,
        redraw: 0,
    }));
    assert_eq!(int_of(call("GETCOLOR", Some(&mut host))), rgb([1, 2, 3]));
    assert_eq!(int_of(call("GETBGCOLOR", Some(&mut host))), rgb([0xAA, 0xBB, 0xCC]));
    assert_eq!(int_of(call("GETDEFCOLOR", Some(&mut host))), rgb([0x10, 0x20, 0x30]));
    assert_eq!(int_of(call("GETDEFBGCOLOR", Some(&mut host))), rgb([0x40, 0x50, 0x60]));
    assert_eq!(int_of(call("GETFOCUSCOLOR", Some(&mut host))), rgb([0x01, 0x02, 0x03]));
    assert_eq!(int_of(call("GETSTYLE", Some(&mut host))), 15);
    assert_eq!(str_of(call("GETFONT", Some(&mut host))), "Custom Font");
    assert_eq!(str_of(call("CURRENTALIGN", Some(&mut host))), "CENTER");
    assert_eq!(int_of(call("CURRENTREDRAW", Some(&mut host))), 0);

    host.c_per_line = 7;
    host.c_length = 40;
    assert_eq!(int_of(call("PRINTCPERLINE", Some(&mut host))), 7);
    assert_eq!(int_of(call("PRINTCLENGTH", Some(&mut host))), 40);

    host.snapshot.as_mut().unwrap().alignment = 2;
    assert_eq!(str_of(call("CURRENTALIGN", Some(&mut host))), "RIGHT");
    host.snapshot.as_mut().unwrap().alignment = 99;
    assert_eq!(str_of(call("CURRENTALIGN", Some(&mut host))), "RIGHT");

    // fore/back reset 后必须独立回落默认色。
    host.snapshot.as_mut().unwrap().fore = None;
    host.snapshot.as_mut().unwrap().back = None;
    assert_eq!(int_of(call("GETCOLOR", Some(&mut host))), rgb([0x10, 0x20, 0x30]));
    assert_eq!(int_of(call("GETBGCOLOR", Some(&mut host))), rgb([0x40, 0x50, 0x60]));
}

#[test]
fn unconnected_console_style_raises_codeee_but_printc_uses_defaults() {
    let mut host = MockStyle::new(None);
    for name in [
        "GETCOLOR",
        "GETDEFCOLOR",
        "GETBGCOLOR",
        "GETDEFBGCOLOR",
        "GETFOCUSCOLOR",
        "GETSTYLE",
        "GETFONT",
        "CURRENTALIGN",
        "CURRENTREDRAW",
    ] {
        match call(name, Some(&mut host)) {
            Err(ErbError::Code { kind, message, line }) => {
                assert!(matches!(kind, CodeErrorKind::Other), "{name}: {kind:?}");
                assert_eq!(line, 0, "{name}");
                assert_eq!(
                    message.to_string(),
                    format!("函数 {name} 需要宿主接线控制台样式（consoleStyle == null）")
                );
            }
            other => panic!("{name}: expected CodeEE, got {other:?}"),
        }
    }
    assert_eq!(int_of(call("PRINTCPERLINE", Some(&mut host))), 3);
    assert_eq!(int_of(call("PRINTCLENGTH", Some(&mut host))), 25);
}

#[test]
fn missing_style_port_is_unsupported_not_faked() {
    for name in ["GETCOLOR", "PRINTCPERLINE", "PRINTCLENGTH"] {
        match call(name, None) {
            Err(ErbError::Code { kind, message, .. }) => {
                assert!(matches!(kind, CodeErrorKind::Unsupported), "{name}: {kind:?}");
                assert!(message.to_string().contains("StyleStatePort"), "{name}: {message}");
            }
            other => panic!("{name}: expected Unsupported, got {other:?}"),
        }
    }
}

#[test]
fn style_names_reject_arguments_via_arity_gate() {
    let mut state = StatefulState::new();
    let mut host = MockStyle::new(Some(ConsoleStyleSnapshot::default()));
    let style: &mut dyn StyleStatePort = &mut host;
    let hosts = Hosts::builder().style(style).build();
    let mut ctx = StatefulContext::new(hosts, &mut state);
    match invoke_stateful_named("GETCOLOR", &[Some(Value::Int(0))], &mut ctx) {
        Err(ErbError::Code { kind, .. }) => assert!(matches!(kind, CodeErrorKind::Other)),
        other => panic!("expected arity error, got {other:?}"),
    }
}
