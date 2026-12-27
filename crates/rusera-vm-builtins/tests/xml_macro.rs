//! W28-L2 XML 域（生命周期/只读查询）+ MacroTable 符号查询定向单测。
//!
//! 写族（XML_SET/ADDNODE/...）与 GETMETH/GETMETHS 因 sql 变更 API / 用户函数
//! 调用通道未接线，断言诚实 Unsupported，不伪装成功。

use std::collections::HashMap;

use rusera_vm_builtins::stateful::{
    invoke_stateful_named, EnumKind, Hosts, StatefulContext, StatefulState, UserFuncKind,
    VariableStorePort,
};
use rusera_vm_types::{CodeErrorKind, ErbError, ErbStr, Value};

fn int(v: i64) -> Option<Value> {
    Some(Value::Int(v))
}

fn strv(s: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(s)))
}

struct MockStore {
    results: Vec<ErbStr>,
    funcs: HashMap<String, UserFuncKind>,
    enum_funcs: Vec<String>,
}

impl MockStore {
    fn new() -> Self {
        Self {
            results: vec![ErbStr::empty(); 8],
            funcs: HashMap::new(),
            enum_funcs: Vec::new(),
        }
    }
}

impl VariableStorePort for MockStore {
    fn array_len(&self, name: &str) -> Result<i64, ErbError> {
        assert_eq!(name, "RESULTS");
        Ok(self.results.len() as i64)
    }

    fn write_int_var(&mut self, _name: &str, _index: i64, _value: i64) -> Result<(), ErbError> {
        Ok(())
    }

    fn write_str_var(&mut self, name: &str, index: i64, value: &ErbStr) -> Result<(), ErbError> {
        assert_eq!(name, "RESULTS");
        self.results[index as usize] = value.clone();
        Ok(())
    }

    fn is_defined(&self, _name: &str) -> Result<bool, ErbError> {
        Ok(false)
    }

    fn enum_names(&self, kind: EnumKind) -> Result<Vec<String>, ErbError> {
        match kind {
            EnumKind::Function => Ok(self.enum_funcs.clone()),
            _ => Ok(Vec::new()),
        }
    }

    fn user_function_kind(&self, name: &str) -> Result<Option<UserFuncKind>, ErbError> {
        Ok(self.funcs.get(name).copied())
    }
}

fn call(
    name: &str,
    args: &[Option<Value>],
    store: &mut MockStore,
    state: &mut StatefulState,
) -> Result<Value, ErbError> {
    let mut ctx = StatefulContext::new(
        Hosts::builder().variable_store(store).build(),
        state,
    );
    invoke_stateful_named(name, args, &mut ctx)
}

fn str_of(v: Value) -> String {
    match v {
        Value::Str(s) => s.to_string(),
        other => panic!("expected Str, got {other:?}"),
    }
}

#[test]
fn xml_pool_lifecycle_and_tostr() {
    let mut store = MockStore::new();
    let mut state = StatefulState::new();
    let doc = "<r><a>1</a><a>2</a></r>";
    assert_eq!(
        call("XML_DOCUMENT", &[strv("k"), strv(doc)], &mut store, &mut state).unwrap(),
        Value::Int(1)
    );
    // 重复 create 不覆盖，返 0（XmlMethods.kt:116-117）。
    assert_eq!(
        call("XML_DOCUMENT", &[strv("k"), strv(doc)], &mut store, &mut state).unwrap(),
        Value::Int(0)
    );
    assert_eq!(
        call("XML_EXIST", &[strv("k")], &mut store, &mut state).unwrap(),
        Value::Int(1)
    );
    let out = str_of(call("XML_TOSTR", &[strv("k")], &mut store, &mut state).unwrap());
    assert!(out.contains("<r>") && out.contains("<a>1</a>"), "{out}");
    assert_eq!(
        call("XML_RELEASE", &[strv("k")], &mut store, &mut state).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        call("XML_EXIST", &[strv("k")], &mut store, &mut state).unwrap(),
        Value::Int(0)
    );
    // 缺失文档 TOSTR 返空串（XmlMethods.kt:130）。
    assert_eq!(
        call("XML_TOSTR", &[strv("k")], &mut store, &mut state).unwrap(),
        Value::Str(ErbStr::from_str(""))
    );
}

#[test]
fn xml_get_by_name_pool_and_inline_select_write_results() {
    let mut store = MockStore::new();
    let mut state = StatefulState::new();
    call(
        "XML_DOCUMENT",
        &[strv("d"), strv("<r><a>x</a><a>y</a></r>")],
        &mut store,
        &mut state,
    )
    .unwrap();
    // XML_GET_BYNAME：字符串首参按池键查（style=1 InnerText），命中写 RESULTS。
    let n = call(
        "XML_GET_BYNAME",
        &[strv("d"), strv("/r/a"), int(1), int(1)],
        &mut store,
        &mut state,
    )
    .unwrap();
    assert_eq!(n, Value::Int(2));
    assert_eq!(store.results[0], ErbStr::from_str("x"));
    assert_eq!(store.results[1], ErbStr::from_str("y"));

    // XML_GET（非 BYNAME）：字符串首参现场内联解析，不进池。
    let n = call(
        "XML_GET",
        &[strv("<r><a>z</a></r>"), strv("//a"), int(1), int(1)],
        &mut store,
        &mut state,
    )
    .unwrap();
    assert_eq!(n, Value::Int(1));
    assert_eq!(store.results[0], ErbStr::from_str("z"));
}

#[test]
fn xml_write_family_delegates_to_core() {
    let mut store = MockStore::new();
    let mut state = StatefulState::new();
    call(
        "XML_DOCUMENT",
        &[strv("d"), strv("<r><a>1</a></r>")],
        &mut store,
        &mut state,
    )
    .unwrap();
    // XML_SET_BYNAME：池键 + XPath + 新文本，返命中节点数 1（core 写族）。
    // style=1 = InnerText（元素节点 style=0 Value 不可赋值，core set_node 语义）。
    let n = call(
        "XML_SET_BYNAME",
        &[
            strv("d"),
            strv("/r/a"),
            strv("9"),
            int(0),
            int(1),
        ],
        &mut store,
        &mut state,
    )
    .unwrap();
    assert_eq!(n, Value::Int(1));
    let out = str_of(call("XML_TOSTR", &[strv("d")], &mut store, &mut state).unwrap());
    assert!(out.contains("<a>9</a>"), "{out}");

    // XML_ADDNODE_BYNAME：method 缺省 0=追加子节点。
    let n = call(
        "XML_ADDNODE_BYNAME",
        &[strv("d"), strv("/r"), strv("<b>2</b>")],
        &mut store,
        &mut state,
    )
    .unwrap();
    assert_eq!(n, Value::Int(1));
    let out = str_of(call("XML_TOSTR", &[strv("d")], &mut store, &mut state).unwrap());
    assert!(out.contains("<b>2</b>"), "{out}");
}

#[test]
fn macro_table_enumfunc_and_exist_bits() {
    let mut store = MockStore::new();
    store.enum_funcs = vec!["FUNC_A".into(), "FUNC_B".into(), "OTHER".into()];
    store.funcs.insert("FUNC_A".into(), UserFuncKind::IntMethod);
    store.funcs.insert("FUNC_B".into(), UserFuncKind::StringMethod);
    let mut state = StatefulState::new();

    let n = call("ENUMFUNCBEGINSWITH", &[strv("FUNC")], &mut store, &mut state).unwrap();
    assert_eq!(n, Value::Int(2));
    assert_eq!(store.results[0], ErbStr::from_str("FUNC_A"));
    assert_eq!(store.results[1], ErbStr::from_str("FUNC_B"));

    // EXISTFUNCTION 位码：IntMethod=2 / StringMethod=3 / 缺失=0。
    assert_eq!(
        call("EXISTFUNCTION", &[strv("FUNC_A")], &mut store, &mut state).unwrap(),
        Value::Int(2)
    );
    assert_eq!(
        call("EXISTFUNCTION", &[strv("FUNC_B")], &mut store, &mut state).unwrap(),
        Value::Int(3)
    );
    assert_eq!(
        call("EXISTFUNCTION", &[strv("NOPE")], &mut store, &mut state).unwrap(),
        Value::Int(0)
    );
    // EXISTMETH：IntMethod=1 / StringMethod=2 / 其余=0。
    assert_eq!(
        call("EXISTMETH", &[strv("FUNC_A")], &mut store, &mut state).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        call("EXISTMETH", &[strv("FUNC_B")], &mut store, &mut state).unwrap(),
        Value::Int(2)
    );
    assert_eq!(
        call("EXISTMETH", &[strv("NOPE")], &mut store, &mut state).unwrap(),
        Value::Int(0)
    );

    // GETMETH 缺用户函数调用通道 → Unsupported（不伪造函数体求值）。
    let r = call("GETMETH", &[strv("FUNC_A")], &mut store, &mut state);
    assert!(matches!(
        r,
        Err(ErbError::Code {
            kind: CodeErrorKind::Unsupported,
            ..
        })
    ));
}
