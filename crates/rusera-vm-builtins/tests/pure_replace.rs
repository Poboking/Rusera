//! REPLACE probes anchored to Kotlin `PureMethods.kt:993-1163`
//! (C# `FunctionMethodCreator.cs:5611-5690`, `ReplaceMethod`).
//!
//! The value path covers mode 0 (default: .NET-style regex replace with the
//! .NET replacement language), mode 2 (literal ordinal replace), and rejects
//! mode 1 with the same `badReplaceArray` message as Kotlin. The array-ref
//! delivery for mode 1 is the `needs_expr_args` path (not served by the
//! eager value entry; see the pure_dispatch lazy-args note).

use rusera_vm_builtins::invoke_named;
use rusera_vm_types::{ErbError, ErbStr, Value};

fn s(v: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(v)))
}

fn err_msg(e: ErbError) -> String {
    match e {
        ErbError::Code { message, .. } => String::from_utf16_lossy(message.units()),
        other => format!("{other:?}"),
    }
}

fn out(args: &[Option<Value>]) -> String {
    match invoke_named("REPLACE", args).unwrap_or_else(|e| panic!("REPLACE: {}", err_msg(e))) {
        Value::Str(x) => x.to_string(),
        other => panic!("REPLACE: expected string, got {other:?}"),
    }
}

#[test]
fn default_mode_is_regex_replace() {
    assert_eq!(out(&[s("a1b2"), s("\\d+"), s("#")]), "a#b#");
    assert_eq!(out(&[s("a1b2"), s("\\d+"), s("#"), Some(Value::Int(0))]), "a#b#");
}

#[test]
fn mode2_is_literal_ordinal_and_non_overlapping() {
    assert_eq!(out(&[s("a.b.a"), s("."), s("-"), Some(Value::Int(2))]), "a-b-a");
    assert_eq!(out(&[s("aaa"), s("aa"), s("b"), Some(Value::Int(2))]), "ba");
    // Kotlin `String.replace("", x)` inserts at every position.
    assert_eq!(out(&[s("ab"), s(""), s("-"), Some(Value::Int(2))]), "-a-b-");
}

#[test]
fn replacement_language_dotnet_substitutions() {
    // $& whole match
    assert_eq!(out(&[s("abc"), s("b"), s("[$&]")]), "a[b]c");
    // $` prefix before the match / $' suffix after the match
    assert_eq!(out(&[s("abcdef"), s("cd"), s("($`)")]), "ab(ab)ef");
    assert_eq!(out(&[s("abcdef"), s("cd"), s("($')")]), "ab(ef)ef");
    // $$ literal dollar
    assert_eq!(out(&[s("abc"), s("b"), s("$$")]), "a$c");
    // $N group reference; $10 stays literal when there are fewer groups
    assert_eq!(out(&[s("ab"), s("(a)(b)"), s("$2$1")]), "ba");
    // ${name} named group
    assert_eq!(out(&[s("abc"), s("(?<x>b)"), s("<${x}>")]), "a<b>c");
    // unknown ${name} stays literal
    assert_eq!(out(&[s("abc"), s("b"), s("[${nope}]")]), "a[${nope}]c");
}

/// L17-P1-3：`$+` 是「最后一个编号捕获槽」，末槽未参与匹配时为空串，不回退前一组。
#[test]
fn last_group_substitution_does_not_fall_back_to_earlier_group() {
    // .NET: Regex.Replace("a", "(a)(z)?", "<$+>") == "<>"
    assert_eq!(out(&[s("a"), s("(a)(z)?"), s("<$+>")]), "<>");
    // .NET: Regex.Replace("abc", "(a)|(z)", "<$+>") == "<>bc"
    assert_eq!(out(&[s("abc"), s("(a)|(z)"), s("<$+>")]), "<>bc");
    // 末槽参与匹配时取其内容（而非更早匹配的组）。
    assert_eq!(out(&[s("ab"), s("(a)(b)"), s("<$+>")]), "<b>");
    // 无捕获组时回退整段匹配。
    assert_eq!(out(&[s("abc"), s("b"), s("[$+]")]), "a[b]c");
}

#[test]
fn bad_pattern_reports_kotlin_style_message() {
    let e = invoke_named("REPLACE", &[s("abc"), s("("), s("")]).unwrap_err();
    let m = err_msg(e);
    assert!(
        m.starts_with("REPLACE函数: 第2参数无法解析为正则表达式"),
        "got: {m}"
    );
}

#[test]
fn mode1_value_path_reports_bad_array_message() {
    let e = invoke_named("REPLACE", &[s("abc"), s("b"), s("x"), Some(Value::Int(1))]).unwrap_err();
    assert_eq!(err_msg(e), "REPLACE函数: 第3个参数不是字符串型1维数组变量");
}

#[test]
fn omitted_required_argument_message() {
    // 形参个数先按活表校验（min_args=3），少传在 arity 阶段报。
    let e = invoke_named("REPLACE", &[s("abc"), s("b")]).unwrap_err();
    assert_eq!(err_msg(e), "REPLACE函数: 需要3个参数，但传入了2个");
    // 第 2 位省略槽（None）走 required 文案。
    let e = invoke_named("REPLACE", &[s("abc"), None, s("x")]).unwrap_err();
    assert_eq!(err_msg(e), "REPLACE函数: 第2个参数不能省略");
}

#[test]
fn regex_mode_rejects_lone_surrogates_but_literal_mode_is_lossless() {
    let lone_hi = ErbStr::from_units(&[0xD800]);
    let lone_lo = ErbStr::from_units(&[0xDC00]);
    let val = |v: ErbStr| Some(Value::Str(v));
    for args in [
        vec![val(ErbStr::from_units(&[b'a' as u16])), val(lone_hi.clone()), s("x")],
        vec![s("a"), s("a"), val(lone_hi.clone())],
        vec![val(lone_hi.clone()), s("a"), s("x")],
    ] {
        let msg = err_msg(invoke_named("REPLACE", &args).unwrap_err());
        assert!(msg.contains("REPLACE函数"), "{msg}");
        assert!(msg.contains("未配对的 UTF-16 代理项"), "{msg}");
    }
    let input = ErbStr::from_units(&[b'a' as u16, 0xD800, b'b' as u16]);
    let out = invoke_named("REPLACE", &[val(input), val(lone_hi), val(lone_lo), Some(Value::Int(2))])
        .unwrap();
    match out {
        Value::Str(v) => assert_eq!(v.units(), &[b'a' as u16, 0xDC00, b'b' as u16]),
        other => panic!("expected string, got {other:?}"),
    }
}

#[test]
fn dotnet_lookaround_replacements_match_pc_oracle() {
    // 期望值来自 PC .NET [regex]::Replace(input, pattern, replacement)。
    assert_eq!(out(&[s("aa"), s("(?=a)"), s("x")]), "xaxa");
    assert_eq!(out(&[s("aa"), s("(?<=a)"), s("x")]), "axax");
    assert_eq!(out(&[s("abc123"), s("(?<=abc)\\d+"), s("X")]), "abcX");
    assert_eq!(out(&[s("foo bar"), s("(?=bar)"), s("X")]), "foo Xbar");
    assert_eq!(out(&[s("ab ac"), s("a(?!b)"), s("X")]), "ab Xc");
    // 捕获组的 .NET 替换展开在 fancy 后端仍保持同一口径。
    assert_eq!(out(&[s("abc"), s("(?=(?<x>b))"), s("[${x}]$")]), "a[b]$bc");
}

#[test]
fn unsupported_dotnet_features_stay_explicit_in_replace() {
    for (pat, feature) in [
        ("(?>a)", "原子组"),
        ("(a)\\1", "反向引用"),
        ("(?<x>a)\\k<x>", "命名反向引用"),
        ("(?n)a", "内联选项"),
    ] {
        let msg = err_msg(invoke_named("REPLACE", &[s("aa"), s(pat), s("x")]).unwrap_err());
        assert!(msg.contains("REPLACE函数"), "{pat}: {msg}");
        assert!(msg.contains("不支持的 .NET 正则特性"), "{pat}: {msg}");
        assert!(msg.contains(feature), "{pat}: {msg}");
    }
    // Linear-time shared subset keeps working.
    assert_eq!(out(&[s("AbC"), s("(?i)abc"), s("x")]), "x");
    assert_eq!(out(&[s("aba"), s("(?<x>a)"), s("${x}${x}")]), "aabaa");
}

/// KOTLIN-KERNEL-AUDIT（f91dd9b6b）同步：.NET 组号先未命名后命名，混用合法。
#[test]
fn mixed_named_unnamed_groups_follow_dotnet_numbering() {
    // .NET: Regex.Replace("xy", "(?<b>x)(y)", "$1-$2-${b}-$+") == "y-x-x-x"
    assert_eq!(out(&[s("xy"), s("(?<b>x)(y)"), s("$1-$2-${b}-$+")]), "y-x-x-x");
    // .NET 编号里组 2 是命名组 x（未参与匹配）；最高编号组为空，不回退到 (b)。
    assert_eq!(out(&[s("b"), s("(?<x>a)?(b)"), s("[$+]")]), "[]");
    assert_eq!(out(&[s("b"), s("(?<x>a)?(b)"), s("[${x}]")]), "[]");
    // ${name} 未参与匹配为空串；未知名字/非纯数字花括号保持原样。
    assert_eq!(out(&[s("xy"), s("(?<b>x)(y)"), s("[${b}][${nope}][${+0}][${}]")]), "[x][${nope}][${+0}][${}]");
}

#[test]
fn group_number_edges_match_dotnet_replacement_language() {
    // 前导零；$1x 后接字母只取数字；越界编号整体原样。
    assert_eq!(out(&[s("ab"), s("(a)(b)"), s("$01/${01}/$3/$1x")]), "a/a/$3/ax");
    // 溢出 Int32 在模板解析阶段即报错，与是否命中无关。
    for (bad, digits) in [("${999999999999}", "999999999999"), ("$999999999999", "999999999999")] {
        let msg = err_msg(invoke_named("REPLACE", &[s("abc"), s("zzz"), s(bad)]).unwrap_err());
        assert_eq!(msg, format!("REPLACE函数: 替换串中的组号超出上限({digits})"));
    }
}
