//! STRCOUNT probes anchored to Kotlin `PureMethods.kt:1607-1622`
//! (C# `FunctionMethodCreator.cs:5433-5459` `StrCountMethod`).
//!
//! Semantics: count non-overlapping regex matches of pattern (arg 1) in
//! string (arg 0); returns `.NET Regex.Matches(s).Count`. An unparseable
//! regex raises the same `InvalidRegexArg`-style CodeEE as REPLACE.

use rusera_vm_builtins::invoke_named;
use rusera_vm_types::{ErbError, ErbStr, Value};

fn str_arg(v: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(v)))
}

fn err_msg(e: ErbError) -> String {
    match e {
        ErbError::Code { message, .. } => String::from_utf16_lossy(message.units()),
        other => format!("{other:?}"),
    }
}

fn count(input: &str, pattern: &str) -> i64 {
    match invoke_named("STRCOUNT", &[str_arg(input), str_arg(pattern)]) {
        Ok(Value::Int(x)) => x,
        Ok(other) => panic!("STRCOUNT: expected int, got {other:?}"),
        Err(e) => panic!("STRCOUNT: {}", err_msg(e)),
    }
}

#[test]
fn literal_occurrences_are_counted_non_overlapping() {
    assert_eq!(count("a1b2c3", "\\d"), 3);
    assert_eq!(count("ababa", "aba"), 1);
    assert_eq!(count("aaa", "aa"), 1);
    assert_eq!(count("abc", "b"), 1);
}

#[test]
fn unicode_code_points_and_surrogate_pairs_count_as_one() {
    assert_eq!(count("你好你好", "你好"), 2);
    // 🌍 is a surrogate pair; each occurrence matches one code point.
    assert_eq!(count("🌍ab🌍", "🌍"), 2);
}

#[test]
fn empty_input_and_no_match_return_zero() {
    assert_eq!(count("", "x"), 0);
    assert_eq!(count("abc", "z"), 0);
}

#[test]
fn bad_pattern_reports_kotlin_style_message() {
    let e = invoke_named("STRCOUNT", &[str_arg("abc"), str_arg("(")]).unwrap_err();
    let m = err_msg(e);
    assert!(
        m.starts_with("STRCOUNT函数: 第2参数无法解析为正则表达式"),
        "got: {m}"
    );
}

#[test]
fn omitted_required_argument_message() {
    // 形参个数先按活表校验（min_args=2），少传在 arity 阶段报。
    let e = invoke_named("STRCOUNT", &[str_arg("abc")]).unwrap_err();
    assert_eq!(err_msg(e), "STRCOUNT函数: 需要2个参数，但传入了1个");
    // 第 2 位省略槽（None）走 required 文案。
    let e = invoke_named("STRCOUNT", &[str_arg("abc"), None]).unwrap_err();
    assert_eq!(err_msg(e), "STRCOUNT函数: 第2个参数不能省略");
}

#[test]
fn unfinished_surrogates_are_rejected_instead_of_collapsed_to_replacement_char() {
    let lone = Some(Value::Str(ErbStr::from_units(&[0xD800])));
    let valid = str_arg("abc");
    for args in [
        [lone.clone(), str_arg("a")],
        [valid.clone(), lone],
    ] {
        let msg = err_msg(invoke_named("STRCOUNT", &args).unwrap_err());
        assert!(msg.contains("STRCOUNT函数"), "{msg}");
        assert!(msg.contains("未配对的 UTF-16 代理项"), "{msg}");
    }
}
