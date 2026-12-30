//! STRCOUNT .NET look-around compatibility.
//!
//! Ordinary patterns stay on the linear-time regex engine. Positive/negative
//! look-ahead and look-behind use the fancy-regex backtracking backend and are
//! verified against PC .NET Regex.Matches counts. Malformed patterns still fail
//! with the Kotlin-style CodeEE text.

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

/// 照 GRAMMAR.ERB CONTAINS_NAME 的 ERB 字符串拼接构造运行期正则。
fn contains_name_pattern(words: &[&str]) -> String {
    let mut p = String::from("(?i)");
    for (i, w) in words.iter().enumerate() {
        if i > 0 {
            p.push('|');
        }
        p.push_str(&format!("(?=.*\\b{w}\\b).*$"));
    }
    p
}

fn assert_unsupported(input: &str, pattern: &str, feature: &str) {
    let e = invoke_named("STRCOUNT", &[str_arg(input), str_arg(pattern)])
        .expect_err("unsupported .NET feature must fail explicitly");
    let m = err_msg(e);
    assert!(m.starts_with("STRCOUNT函数: "), "{m}");
    assert!(m.contains("不支持"), "{m}");
    assert!(m.contains(feature), "{pattern}: {m}");
}

#[test]
fn grammar_lookahead_matches_dotnet_for_every_input_shape() {
    let pat = contains_name_pattern(&["W1", "W2"]);
    // 期望值来自 PC .NET [regex]::Matches(input, pattern).Count。
    for (input, expected) in [
        ("please W1 now", 1),
        ("hello w2 world", 1),
        ("x W2 y W1 z", 1),
        ("nothing relevant here", 0),
        ("", 0),
        ("W1 on first line\nnothing on second", 0),
        ("first line\nW1 on last", 1),
    ] {
        assert_eq!(count(input, &pat), expected, "{input:?} / {pat}");
    }
}

#[test]
fn grammar_single_and_nine_slot_shapes_match_dotnet() {
    let single = contains_name_pattern(&["W1"]);
    let nine = contains_name_pattern(&[
        "W1", "W2", "W3", "NULL", "NULL", "NULL", "NULL", "NULL", "NULL",
    ]);
    assert_eq!(count("W1", &single), 1);
    assert_eq!(count("SW1", &single), 0);
    assert_eq!(count("third keyword W3 here", &nine), 1);
    assert_eq!(count("(no match) also still a rejected pattern", &nine), 0);
    assert_eq!(count("W1", "(?=.*\\bW1\\b).*$"), 1);
}

#[test]
fn positive_negative_lookarounds_match_dotnet_counts() {
    assert_eq!(count("W1W2", "(?<=W1)W2"), 1);
    assert_eq!(count("W1 W2", "(?<=W1)W2"), 0);
    assert_eq!(count("W1 W2", "(?<=W1 )W2"), 1);
    assert_eq!(count("ab ac", "a(?!b)"), 1);
    assert_eq!(count("ab ab", "(?<=a)b"), 2);
    assert_eq!(count("abc", "(?!z)"), 4); // .NET counts the zero-width assertion at end too
    assert_eq!(count("foo bar baz", "\\b\\w+(?= bar)"), 1);
}

#[test]
fn mixed_named_unnamed_groups_are_accepted() {
    // KOTLIN-KERNEL-AUDIT 同步：.NET 允许命名/未命名混用，按 .NET 组号映射计数。
    assert_eq!(count("W1W2 W1W2", "(?<word>W1)(W2)"), 2);
    assert_eq!(count("W2 W1", "(?<word>W1)(W2)"), 0);
}

#[test]
fn other_dotnet_only_features_are_still_explicitly_rejected() {
    for (pat, feature) in [
        ("(W1)\\1", "反向引用"),
        ("(?<word>W1)\\k<word>", "命名反向引用"),
        ("(?>W1|W2)", "原子组"),
        ("(?(1)W1|W2)", "条件组"),
        ("(?n)(W1)", "内联选项"),
    ] {
        assert_unsupported("W1 W2", pat, feature);
    }
}

#[test]
fn ordinary_regex_counting_does_not_regress() {
    assert_eq!(count("a1b2c3", "\\d"), 3);
    assert_eq!(count("a12b3", "\\d+"), 2);
    assert_eq!(count("ababa", "aba"), 1);
    assert_eq!(count("aaa", "a"), 3);
    assert_eq!(count("Hello 世界", "Hello"), 1);
    assert_eq!(count("abc", "z"), 0);
    assert_eq!(count("AbC abc", "(?i)abc"), 2);
}

#[test]
fn malformed_regex_still_reports_kotlin_style_message() {
    for bad in ["(", "[unclosed"] {
        let e = invoke_named("STRCOUNT", &[str_arg("abc"), str_arg(bad)]).unwrap_err();
        let m = err_msg(e);
        assert!(
            m.starts_with("STRCOUNT函数: 第2参数无法解析为正则表达式"),
            "bad pattern {bad:?}: got {m}"
        );
    }
}

#[test]
fn invalid_lookahead_tail_is_reported_as_syntax_error_by_fancy_backend() {
    let pat = "(?=.*\\bW1\\b).*$|(?=.*[).*$";
    let e = invoke_named("STRCOUNT", &[str_arg("abc"), str_arg(pat)]).unwrap_err();
    let m = err_msg(e);
    assert!(
        m.starts_with("STRCOUNT函数: 第2参数无法解析为正则表达式"),
        "{m}"
    );
}
