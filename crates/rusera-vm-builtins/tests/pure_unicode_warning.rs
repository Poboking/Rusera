//! L17-P3-8：UNICODE 控制码返回空串的同时产出结构化系统警告事件；
//! 非控制码不警告，换行/回车仍按原值返回。

use rusera_vm_builtins::{invoke_pure_with_warnings, resolve_id, PureWarning};
use rusera_vm_types::{ErbStr, Value};

fn call(code: i64) -> (Value, Vec<PureWarning>) {
    let id = resolve_id("UNICODE").unwrap();
    let mut seen = Vec::new();
    let value = invoke_pure_with_warnings(id, &[Some(Value::Int(code))], &mut |w| seen.push(w))
        .expect("UNICODE should return a value");
    (value, seen)
}

#[test]
fn c0_c1_controls_warn_once_and_return_empty_string() {
    for code in [0, 9, 11, 12, 14, 30, 127, 135, 159] {
        let (value, warnings) = call(code);
        assert_eq!(value, Value::Str(ErbStr::empty()), "code {code}");
        assert_eq!(
            warnings,
            vec![PureWarning::UnicodeControl { code: code as u16 }],
            "code {code}"
        );
    }
}

#[test]
fn allowed_controls_and_printable_units_do_not_warn() {
    for (code, unit) in [(10, 10u16), (13, 13), (32, 32), (65, 65), (127 + 33, 160)] {
        let (value, warnings) = call(code);
        assert_eq!(value, Value::Str(ErbStr::from_units(&[unit])), "code {code}");
        assert!(warnings.is_empty(), "code {code}: {warnings:?}");
    }
}

#[test]
fn out_of_range_stays_code_error_without_warning_event() {
    let id = resolve_id("UNICODE").unwrap();
    let mut seen = Vec::new();
    let error = invoke_pure_with_warnings(
        id,
        &[Some(Value::Int(65536))],
        &mut |w| seen.push(w),
    )
    .unwrap_err();
    match error {
        rusera_vm_types::ErbError::Code { message, .. } => {
            assert!(message.to_string().contains("65536"), "{message:?}");
        }
        other => panic!("expected CodeEE, got {other:?}"),
    }
    assert!(seen.is_empty());
}
