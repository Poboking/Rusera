//! Probe tests for SQL_ESCAPE, migrated from host to the pure layer.
//!
//! NOTE: these are C#/Kotlin-anchored probes, not oracle vectors. No
//! `pure_vectors.tsv` row exists for SQL_ESCAPE yet (TODO for the oracle lane).
//! Anchors: specs/builtin-functions.yaml:2428-2434; fork
//! `Creator.Method.cs:2639-2651` SqlEscapeMethod; `SqlManager.cs:605-609`
//! Escape; Kotlin `SqlMethods.kt:359`.

use rusera_vm_builtins::{handler_group, invoke_named, resolve_id, table_coverage, PureGroup};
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

fn expect_str(name: &str, args: &[Option<Value>]) -> ErbStr {
    match invoke_named(name, args).unwrap_or_else(|e| panic!("{name}: {}", err_msg(e))) {
        Value::Str(x) => x,
        other => panic!("{name}: expected string, got {other:?}"),
    }
}

fn expect_units(units: &[u16]) -> ErbStr {
    ErbStr::from_units(units)
}

#[test]
fn sql_escape_is_registered_as_pure_strings_handler() {
    let id = resolve_id("SQL_ESCAPE").expect("live row");
    assert_eq!(handler_group(id), Some(PureGroup::Strings));
    assert_eq!(resolve_id("sql_escape"), Some(id));
    let (covered, total) = table_coverage();
    assert_eq!(total, 332);
    assert!(covered >= 47);
}

#[test]
fn sql_escape_empty_and_quote_free_strings_unchanged() {
    // SqlManager.cs:605-609: `if (string.IsNullOrEmpty(input)) return input;`
    assert_eq!(expect_str("SQL_ESCAPE", &[s("")]), expect_units(&[]));
    assert_eq!(expect_str("SQL_ESCAPE", &[s("abc")]), expect_units(&[97, 98, 99]));
    // Non-quote punctuation and full-width/UTF-16 text pass through untouched;
    // only U+0027 is doubled (spec:2428-2434 "只做引号转义").
    let text = "a,b;c\"d\\e　语";
    assert_eq!(expect_str("SQL_ESCAPE", &[s(text)]), ErbStr::from_str(text));
    // A full-width apostrophe U+FF07 is not ASCII U+0027 and stays single.
    assert_eq!(
        expect_str("SQL_ESCAPE", &[s("a’b")]),
        ErbStr::from_str("a’b")
    );
}

#[test]
fn sql_escape_doubles_every_single_quote() {
    // SqlManager.cs:609: `input.Replace("'", "''")` (ordinal, every occurrence).
    assert_eq!(expect_str("SQL_ESCAPE", &[s("'")]), expect_units(&[39, 39]));
    assert_eq!(
        expect_str("SQL_ESCAPE", &[s("it's")]),
        ErbStr::from_str("it''s")
    );
    assert_eq!(
        expect_str("SQL_ESCAPE", &[s("''")]),
        ErbStr::from_str("''''")
    );
    assert_eq!(
        expect_str("SQL_ESCAPE", &[s("a'b''c'")]),
        ErbStr::from_str("a''b''''c''")
    );
    // Quotes adjacent to non-ASCII and multi-unit text keep the same rule.
    assert_eq!(
        expect_str("SQL_ESCAPE", &[s("語'a'語")]),
        ErbStr::from_str("語''a''語")
    );
}

#[test]
fn sql_escape_argument_count_and_type_errors() {
    // Live row SQL_ESCAPE has arity 1..1; arity failures are E like the table
    // errors, and non-string argument fails the string-arg check.
    assert!(invoke_named("SQL_ESCAPE", &[]).is_err());
    assert!(invoke_named("SQL_ESCAPE", &[s("a"), s("b")]).is_err());
    let err = invoke_named("SQL_ESCAPE", &[Some(Value::Int(1))]).unwrap_err();
    assert!(err_msg(err).contains("需要字符串"));
}
