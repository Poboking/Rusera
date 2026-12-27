//! Sql 域无 `SqlPort` 时的未装配语义（Kotlin `SqlMethods.kt` 锚）。
//!
//! 这些测试钉住三件事：
//! 1. 24 个 SQL 名在没有宿主端口时给出 Kotlin `sqlSession` 的「宿主未接线 SQLite 驱动」
//!    CodeEE，而不是假成功、Unsupported 或缺端口文案；
//! 2. 参数求值顺序与 `SqlMethods.kt` 一致（`readerCell` 先 session；scalar float 先 SQL）；
//! 3. `SQL_CONNECTION_OPEN` 的不安全库名校验先于驱动错误，文案按 Kotlin。
use rusera_vm_builtins::stateful::{
    invoke_stateful, invoke_stateful_named, is_implemented, Hosts, StatefulContext, StatefulState,
};
use rusera_vm_types::{CodeErrorKind, ErbError, ErbStr, Value};

fn s(v: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(v)))
}

fn i(v: i64) -> Option<Value> {
    Some(Value::Int(v))
}

fn msg_of(r: Result<Value, ErbError>) -> String {
    match r {
        Err(ErbError::Code {
            kind: CodeErrorKind::Other,
            message,
            ..
        }) => message.to_string(),
        other => panic!("expected CodeEE(Other), got {other:?}"),
    }
}

fn call(name: &str, args: &[Option<Value>]) -> Result<Value, ErbError> {
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
    invoke_stateful_named(name, args, &mut ctx)
}

fn driver_msg(name: &str) -> String {
    format!("函数 {name}：宿主未接线 SQLite 驱动（SQL_CONNECT 不可用）")
}

const ALL_SQL: &[&str] = &[
    "SQL_CONNECTION_OPEN",
    "SQL_CONNECT",
    "SQL_DISCONNECT",
    "SQL_EXECUTE_NONQUERY",
    "SQL_P_EXECUTE_NONQUERY",
    "SQL_EXECUTE_SCALAR_STRING",
    "SQL_P_EXECUTE_SCALAR_STRING",
    "SQL_EXECUTE_SCALAR_LONG",
    "SQL_P_EXECUTE_SCALAR_LONG",
    "SQL_EXECUTE_SCALAR_FLOAT",
    "SQL_P_EXECUTE_SCALAR_FLOAT",
    "SQL_EXECUTE_READER",
    "SQL_P_EXECUTE_READER",
    "SQL_READER_READ",
    "SQL_READER_GET_LONG",
    "SQL_READER_GET_FLOAT",
    "SQL_READER_GET_STRING",
    "SQL_READER_ISNULL",
    "SQL_READER_CLOSE",
    "SQL_IMPORT_MAP_XML",
    "SQL_EXPORT_MAP_XML",
    "SQL_IMPORT_DT_XML",
    "SQL_EXPORT_DT_XML",
    "SQL_IMPORT_XML_CUSTOM",
];

#[test]
fn all_24_sql_names_report_no_driver_not_fake_success() {
    assert_eq!(ALL_SQL.len(), 24);
    for name in ALL_SQL {
        let id = rusera_vm_builtins::resolve_id(name).unwrap_or_else(|| panic!("missing {name}"));
        assert!(is_implemented(id), "{name} should be implemented (no-driver semantics)");
    }
    let cases: Vec<(&str, Vec<Option<Value>>)> = vec![
        ("SQL_CONNECTION_OPEN", vec![s("db")]),
        ("SQL_CONNECT", vec![s("db")]),
        ("SQL_DISCONNECT", vec![s("db")]),
        ("SQL_EXECUTE_NONQUERY", vec![s("db"), s("UPDATE t SET x=1")]),
        ("SQL_P_EXECUTE_NONQUERY", vec![s("db"), s("UPDATE t SET x=?")]),
        ("SQL_EXECUTE_SCALAR_STRING", vec![s("db"), s("SELECT 1")]),
        ("SQL_P_EXECUTE_SCALAR_STRING", vec![s("db"), s("SELECT ?")]),
        ("SQL_EXECUTE_SCALAR_LONG", vec![s("db"), s("SELECT 1")]),
        ("SQL_P_EXECUTE_SCALAR_LONG", vec![s("db"), s("SELECT ?")]),
        ("SQL_EXECUTE_SCALAR_FLOAT", vec![s("db"), s("SELECT 1.0")]),
        ("SQL_P_EXECUTE_SCALAR_FLOAT", vec![s("db"), s("SELECT ?")]),
        ("SQL_EXECUTE_READER", vec![s("db"), s("SELECT 1")]),
        ("SQL_P_EXECUTE_READER", vec![s("db"), s("SELECT ?")]),
        ("SQL_READER_READ", vec![i(7)]),
        ("SQL_READER_GET_LONG", vec![i(7), i(0)]),
        ("SQL_READER_GET_FLOAT", vec![i(7), i(0)]),
        ("SQL_READER_GET_STRING", vec![i(7), i(0)]),
        ("SQL_READER_ISNULL", vec![i(7), i(0)]),
        ("SQL_READER_CLOSE", vec![i(7)]),
        ("SQL_IMPORT_MAP_XML", vec![s("db"), s("t"), s("f.xml")]),
        ("SQL_EXPORT_MAP_XML", vec![s("db"), s("t"), s("f.xml")]),
        (
            "SQL_IMPORT_DT_XML",
            vec![s("db"), s("t"), s("s.xsd"), s("d.xml")],
        ),
        (
            "SQL_EXPORT_DT_XML",
            vec![s("db"), s("t"), s("s.xsd"), s("d.xml")],
        ),
        (
            "SQL_IMPORT_XML_CUSTOM",
            vec![s("db"), s("t"), s("f.xml"), s("row"), s("a=@x")],
        ),
    ];
    assert_eq!(cases.len(), ALL_SQL.len());
    for (name, args) in cases {
        let got = msg_of(call(name, &args));
        assert_eq!(got, driver_msg(name), "{name}");
    }
}

#[test]
fn connection_open_unsafe_name_precedes_no_driver() {
    let prefix = "SQL_CONNECTION_OPEN: 无效或不安全的数据库名称 '";
    let suffix = "'。名称不能包含路径字符或非法字符。";
    for bad in [
        "", "  ", "a..b", "a=b", "a/b", "a\\b", "a:b", "a*b", "a?b", "a\"b", "a<b", "a>b",
        "a|b", "a\u{1}b",
    ] {
        let got = msg_of(call("SQL_CONNECTION_OPEN", &[s(bad)]));
        assert_eq!(got, format!("{prefix}{bad}{suffix}"), "{bad:?}");
    }
    // 安全名字才落到驱动错误。
    for good in ["TR_DB", "-db_1", "名前"] {
        assert_eq!(
            msg_of(call("SQL_CONNECTION_OPEN", &[s(good)])),
            driver_msg("SQL_CONNECTION_OPEN"),
            "{good}"
        );
    }
}

#[test]
fn argument_order_and_type_checks_follow_kotlin() {
    // argText 缺参文案（SqlMethods.kt:545-553）
    assert_eq!(
        msg_of(call("SQL_CONNECT", &[None])),
        "函数 SQL_CONNECT 缺少第 1 个参数"
    );
    assert_eq!(
        msg_of(call("SQL_CONNECT", &[s("db"), None])),
        "函数 SQL_CONNECT 缺少第 2 个参数"
    );
    // 第二个实参也按 argText 接受 Int/Real，不报类型错。
    assert_eq!(
        msg_of(call("SQL_CONNECT", &[s("db"), i(5)])),
        driver_msg("SQL_CONNECT")
    );
    let real = Some(Value::Real(rusera_vm_types::ErbReal(1.5)));
    assert_eq!(
        msg_of(call("SQL_CONNECT", &[s("db"), real.clone()])),
        driver_msg("SQL_CONNECT")
    );

    // SQL_EXECUTE_SCALAR_FLOAT 先取 arg1（SQL），再取 arg0（db）。
    assert_eq!(
        msg_of(call("SQL_EXECUTE_SCALAR_FLOAT", &[None, None])),
        "函数 SQL_EXECUTE_SCALAR_FLOAT 缺少第 2 个参数"
    );
    assert_eq!(
        msg_of(call("SQL_EXECUTE_SCALAR_FLOAT", &[None, s("SELECT 1")])),
        "函数 SQL_EXECUTE_SCALAR_FLOAT 缺少第 1 个参数"
    );
    assert_eq!(
        msg_of(call(
            "SQL_P_EXECUTE_SCALAR_FLOAT",
            &[None, s("SELECT ?")]
        )),
        "函数 SQL_P_EXECUTE_SCALAR_FLOAT 缺少第 1 个参数"
    );

    // argLong：缺参 vs 非数值（SqlMethods.kt:556-562）
    assert_eq!(
        msg_of(call("SQL_READER_READ", &[None])),
        "函数 SQL_READER_READ 缺少第 1 个参数"
    );
    assert_eq!(
        msg_of(call("SQL_READER_READ", &[s("1")])),
        "函数 SQL_READER_READ 的第 1 个参数必须是数值"
    );
    assert_eq!(
        msg_of(call("SQL_READER_READ", &[real])),
        "函数 SQL_READER_READ 的第 1 个参数必须是数值"
    );
    assert_eq!(
        msg_of(call("SQL_READER_CLOSE", &[i(1)])),
        driver_msg("SQL_READER_CLOSE")
    );

    // readerCell：先 sqlSession 后 argLong（SqlMethods.kt:531-539），所以空槽也先报驱动。
    for name in [
        "SQL_READER_GET_LONG",
        "SQL_READER_GET_FLOAT",
        "SQL_READER_GET_STRING",
        "SQL_READER_ISNULL",
    ] {
        assert_eq!(msg_of(call(name, &[None, None])), driver_msg(name), "{name}");
        assert_eq!(msg_of(call(name, &[s("x"), s("y")])), driver_msg(name), "{name}");
    }

    // 3/4/5 参 XML 函数按顺序校验实参。
    assert_eq!(
        msg_of(call("SQL_IMPORT_MAP_XML", &[s("db"), None, s("f.xml")])),
        "函数 SQL_IMPORT_MAP_XML 缺少第 2 个参数"
    );
    assert_eq!(
        msg_of(call(
            "SQL_IMPORT_DT_XML",
            &[s("db"), s("t"), s("s.xsd"), None]
        )),
        "函数 SQL_IMPORT_DT_XML 缺少第 4 个参数"
    );
    assert_eq!(
        msg_of(call(
            "SQL_IMPORT_XML_CUSTOM",
            &[s("db"), s("t"), s("f.xml"), s("row"), None]
        )),
        "函数 SQL_IMPORT_XML_CUSTOM 缺少第 5 个参数"
    );
}

#[test]
fn invoke_stateful_id_path_also_uses_no_driver_for_sql_disconnect() {
    let id = rusera_vm_builtins::resolve_id("SQL_DISCONNECT").unwrap();
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
    let r = invoke_stateful(id, &[s("db")], &mut ctx);
    assert_eq!(msg_of(r), driver_msg("SQL_DISCONNECT"));
}
