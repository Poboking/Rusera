//! W28-L3 定向测试：DT_COLUMN_NAMES / DT_SELECT / DT_TOXML 值参形态 +
//! ISDEFINED / ENUMVAR* / ENUMMACRO* 分派（mock VariableStorePort）。
//!
//! 语义锚：`core-vm/src/jvmMain/kotlin/com/rusera/port/core/fn/MapDataTableMethods.kt:1009-1661`
//! 与 `SymbolQueryMethods.kt:54-60,282-324`。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use rusera_vm_builtins::stateful::{
    invoke_dt_column_options, invoke_stateful_named, EnumKind, Hosts, StatefulContext,
    StatefulState, VariableStorePort,
};
use rusera_vm_ports::host_state::{ClockPort, HostDateTime};
use rusera_vm_types::{ErbError, ErbStr, Value};

struct FakeClock;

impl ClockPort for FakeClock {
    fn now_local(&mut self) -> HostDateTime {
        HostDateTime {
            year: 2026,
            month: 12,
            day: 22,
            hour: 0,
            minute: 0,
            second: 0,
            millisecond: 0,
            ticks: 1_000_000,
        }
    }
}

#[derive(Default)]
struct MockStore {
    ints: HashMap<String, Vec<i64>>,
    strs: HashMap<String, Vec<ErbStr>>,
    defined: HashSet<String>,
    enum_names: HashMap<EnumKind, Vec<String>>,
}

/// 共享句柄：ctx 持有 `&mut dyn VariableStorePort`，测试主体经 Rc<RefCell> 随时读写。
#[derive(Clone, Default)]
struct SharedStore(pub Rc<RefCell<MockStore>>);

impl VariableStorePort for SharedStore {
    fn array_len(&self, name: &str) -> Result<i64, ErbError> {
        let s = self.0.borrow();
        let len = if name == "RESULT" {
            s.ints.get(name).map(|v| v.len()).unwrap_or(0)
        } else {
            s.strs.get(name).map(|v| v.len()).unwrap_or(0)
        };
        Ok(len as i64)
    }

    fn write_int_var(&mut self, name: &str, index: i64, value: i64) -> Result<(), ErbError> {
        let mut s = self.0.borrow_mut();
        let v = s.ints.entry(name.to_string()).or_default();
        let i = index.max(0) as usize;
        if v.len() <= i {
            v.resize(i + 1, 0);
        }
        v[i] = value;
        Ok(())
    }

    fn write_str_var(&mut self, name: &str, index: i64, value: &ErbStr) -> Result<(), ErbError> {
        let mut s = self.0.borrow_mut();
        let v = s.strs.entry(name.to_string()).or_default();
        let i = index.max(0) as usize;
        if v.len() <= i {
            v.resize(i + 1, ErbStr::empty());
        }
        v[i] = value.clone();
        Ok(())
    }

    fn is_defined(&self, name: &str) -> Result<bool, ErbError> {
        Ok(self.0.borrow().defined.contains(name))
    }

    fn enum_names(&self, kind: EnumKind) -> Result<Vec<String>, ErbError> {
        Ok(self.0.borrow().enum_names.get(&kind).cloned().unwrap_or_default())
    }
}

fn strv(s: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(s)))
}

fn intv(v: i64) -> Option<Value> {
    Some(Value::Int(v))
}

fn as_i64(v: &Value) -> i64 {
    match v {
        Value::Int(i) => *i,
        other => panic!("expected Int, got {other:?}"),
    }
}

fn s2(s: &ErbStr) -> String {
    String::from_utf16_lossy(s.units())
}

fn s2v(v: &[ErbStr]) -> Vec<String> {
    v.iter().map(s2).collect()
}

fn call(name: &str, args: &[Option<Value>], ctx: &mut StatefulContext<'_>) -> Value {
    invoke_stateful_named(name, args, ctx).unwrap_or_else(|e| panic!("{name} failed: {e:?}"))
}

fn call_err(name: &str, args: &[Option<Value>], ctx: &mut StatefulContext<'_>) -> ErbError {
    invoke_stateful_named(name, args, ctx).expect_err("expected error")
}

fn err_msg(e: &ErbError) -> String {
    match e {
        ErbError::Code { message, .. } => message.to_string(),
        other => format!("{other:?}"),
    }
}

fn setup<'a>(
    state: &'a mut StatefulState,
    clock: &'a mut FakeClock,
    store: &'a mut SharedStore,
) -> StatefulContext<'a> {
    let hosts = Hosts::builder().clock(clock).variable_store(store).build();
    StatefulContext::new(hosts, state)
}

#[test]
fn dt_column_names_writes_results_in_column_order() {
    let mut state = StatefulState::new();
    let mut clock = FakeClock;
    let store = SharedStore::default();
    store.0.borrow_mut().strs.insert("RESULTS".into(), vec![ErbStr::empty(); 3]);
    let mut port = store.clone();
    let mut ctx = setup(&mut state, &mut clock, &mut port);

    assert_eq!(call("DT_CREATE", &[strv("T")], &mut ctx), Value::Int(1));
    call("DT_COLUMN_ADD", &[strv("T"), strv("NAME"), strv("string")], &mut ctx);
    call("DT_COLUMN_ADD", &[strv("T"), strv("AGE"), strv("int64")], &mut ctx);

    let r = call("DT_COLUMN_NAMES", &[strv("T")], &mut ctx);
    assert_eq!(r, Value::Int(3));
    assert_eq!(s2v(&store.0.borrow().strs["RESULTS"]), vec!["id", "NAME", "AGE"]);
}

#[test]
fn dt_select_filter_sort_writes_count_header_and_ids() {
    let mut state = StatefulState::new();
    let mut clock = FakeClock;
    let store = SharedStore::default();
    let mut port = store.clone();
    let mut ctx = setup(&mut state, &mut clock, &mut port);

    call("DT_CREATE", &[strv("T")], &mut ctx);
    call("DT_COLUMN_ADD", &[strv("T"), strv("AGE"), strv("int64")], &mut ctx);
    call("DT_COLUMN_ADD", &[strv("T"), strv("NAME"), strv("string")], &mut ctx);
    let id1 = call(
        "DT_ROW_ADD",
        &[strv("T"), strv("AGE"), intv(10), strv("NAME"), strv("a")],
        &mut ctx,
    );
    let id2 = call(
        "DT_ROW_ADD",
        &[strv("T"), strv("AGE"), intv(30), strv("NAME"), strv("b")],
        &mut ctx,
    );
    let id3 = call(
        "DT_ROW_ADD",
        &[strv("T"), strv("AGE"), intv(20), strv("NAME"), strv("c")],
        &mut ctx,
    );
    store.0.borrow_mut().ints.insert("RESULT".into(), vec![0i64; 8]);

    let r = call("DT_SELECT", &[strv("T"), strv("AGE > 15"), strv("AGE DESC")], &mut ctx);
    assert_eq!(r, Value::Int(2));
    let res = &store.0.borrow().ints["RESULT"];
    assert_eq!(res[0], 2, "RESULT:0 = 命中总数");
    assert_eq!(res[1], as_i64(&id2), "DESC 首行 = AGE 30");
    assert_eq!(res[2], as_i64(&id3), "DESC 次行 = AGE 20");
    assert_ne!(res[1], as_i64(&id1));
}

#[test]
fn dt_select_string_compare_follows_case_sensitive_flag() {
    let mut state = StatefulState::new();
    let mut clock = FakeClock;
    let store = SharedStore::default();
    let mut port = store.clone();
    let mut ctx = setup(&mut state, &mut clock, &mut port);

    call("DT_CREATE", &[strv("T")], &mut ctx);
    call("DT_COLUMN_ADD", &[strv("T"), strv("NAME"), strv("string")], &mut ctx);
    for name in ["Apple", "banana", "Apple"] {
        call("DT_ROW_ADD", &[strv("T"), strv("NAME"), strv(name)], &mut ctx);
    }

    // DT_CREATE 默认大小写敏感：'Apple' 精确命中 2 行。
    let r = call("DT_SELECT", &[strv("T"), strv("NAME = 'Apple'")], &mut ctx);
    assert_eq!(r, Value::Int(2));

    // DT_NOCASE T 1 → 不敏感：小写 'apple' 命中两个 Apple（banana 不相等）。
    assert_eq!(call("DT_NOCASE", &[strv("T"), intv(1)], &mut ctx), Value::Int(1));
    let r = call("DT_SELECT", &[strv("T"), strv("NAME = 'apple'")], &mut ctx);
    assert_eq!(r, Value::Int(2));
}

/// DT_SELECT 表达式列名解析：.NET `DataTable.Select` 走 `Columns[name]` 大小写不敏感
/// 索引器（`CaseSensitive=true` 只作用于字符串值比较），列名 `age` 必须命中 `AGE`。
#[test]
fn dt_select_column_names_resolve_case_insensitively() {
    let mut state = StatefulState::new();
    let mut clock = FakeClock;
    let store = SharedStore::default();
    let mut port = store.clone();
    let mut ctx = setup(&mut state, &mut clock, &mut port);

    call("DT_CREATE", &[strv("T")], &mut ctx);
    call("DT_COLUMN_ADD", &[strv("T"), strv("AGE"), strv("int64")], &mut ctx);
    call("DT_COLUMN_ADD", &[strv("T"), strv("NAME"), strv("string")], &mut ctx);
    call(
        "DT_ROW_ADD",
        &[strv("T"), strv("AGE"), intv(10), strv("NAME"), strv("a")],
        &mut ctx,
    );
    call(
        "DT_ROW_ADD",
        &[strv("T"), strv("AGE"), intv(30), strv("NAME"), strv("b")],
        &mut ctx,
    );

    // 小写列名的 filter 照样命中（默认 CaseSensitive=true 不影响列名解析）。
    let r = call("DT_SELECT", &[strv("T"), strv("age > 15")], &mut ctx);
    assert_eq!(r, Value::Int(1));
    // 大小写混写的 sort 列名照样定序。
    let r = call(
        "DT_SELECT",
        &[strv("T"), strv("Name <> 'zzz'"), strv("Age DESC")],
        &mut ctx,
    );
    assert_eq!(r, Value::Int(2));
}

#[test]
fn dt_toxml_returns_data_and_writes_schema_to_results_one() {
    let mut state = StatefulState::new();
    let mut clock = FakeClock;
    let store = SharedStore::default();
    store.0.borrow_mut().strs.insert("RESULTS".into(), vec![ErbStr::empty(); 2]);
    let mut port = store.clone();
    let mut ctx = setup(&mut state, &mut clock, &mut port);

    call("DT_CREATE", &[strv("T")], &mut ctx);
    call("DT_COLUMN_ADD", &[strv("T"), strv("NAME"), strv("string")], &mut ctx);
    let opts = invoke_dt_column_options(
        &[strv("T"), strv("NAME"), strv("def")],
        &mut ctx,
    )
    .expect("DT_COLUMN_OPTIONS");
    assert_eq!(opts, None, "成功路径不写 RESULT");
    call("DT_ROW_ADD", &[strv("T"), strv("NAME"), strv("alice")], &mut ctx);

    let data = match call("DT_TOXML", &[strv("T")], &mut ctx) {
        Value::Str(s) => s2(&s),
        other => panic!("expected Str, got {other:?}"),
    };
    assert!(data.starts_with("<DocumentElement>"), "data 无 XML 声明: {data}");
    assert!(data.contains("<NAME>alice</NAME>"));
    assert!(!data.contains("<?xml"), "数据段不含 XML 声明");

    let schema = s2(&store.0.borrow().strs["RESULTS"][1]);
    assert!(schema.contains("msdata:IsDataSet=\"true\""));
    assert!(schema.contains("xs:element name=\"NAME\""));
    assert!(schema.contains("default=\"def\""));
    assert!(schema.contains("minOccurs=\"0\""));
    assert!(schema.contains("msdata:CaseSensitive=\"True\""), "DT_CREATE userSet: {schema}");

    // 自环 round-trip：schema + data 经 DT_FROMXML 读回，行数一致。
    assert_eq!(
        call("DT_FROMXML", &[strv("T"), strv(&schema), strv(&data)], &mut ctx),
        Value::Int(1)
    );
    assert_eq!(call("DT_ROW_LENGTH", &[strv("T")], &mut ctx), Value::Int(1));
}

#[test]
fn dt_select_unsupported_subset_and_unknown_column_error_not_silent() {
    let mut state = StatefulState::new();
    let mut clock = FakeClock;
    let store = SharedStore::default();
    let mut port = store.clone();
    let mut ctx = setup(&mut state, &mut clock, &mut port);

    call("DT_CREATE", &[strv("T")], &mut ctx);
    call("DT_COLUMN_ADD", &[strv("T"), strv("AGE"), strv("int64")], &mut ctx);

    let err = call_err("DT_SELECT", &[strv("T"), strv("AGE OR 1")], &mut ctx);
    let msg = err_msg(&err);
    assert!(msg.contains("超出支持子集"), "OR 必须报错而非回全表: {msg}");

    let err = call_err("DT_SELECT", &[strv("T"), strv("NOCOL > 1")], &mut ctx);
    let msg = err_msg(&err);
    assert!(msg.contains("找不到列"), "未知列必须报错: {msg}");
}

#[test]
fn enum_var_and_isdefined_dispatch_through_port() {
    let mut state = StatefulState::new();
    let mut clock = FakeClock;
    let store = SharedStore::default();
    store.0.borrow_mut().enum_names.insert(
        EnumKind::Variable,
        vec!["ABL".into(), "ABL2".into(), "NAME".into(), "CALLNAME".into()],
    );
    store.0.borrow_mut().enum_names.insert(EnumKind::Macro, vec!["MACRO_A".into(), "MACRO_B".into()]);
    store.0.borrow_mut().defined.insert("NAME".into());
    store.0.borrow_mut().strs.insert("RESULTS".into(), vec![ErbStr::empty(); 3]);
    let mut port = store.clone();
    let mut ctx = setup(&mut state, &mut clock, &mut port);

    let r = call("ENUMVARBEGINSWITH", &[strv("ABL")], &mut ctx);
    assert_eq!(r, Value::Int(2));
    assert_eq!(s2(&store.0.borrow().strs["RESULTS"][0]), "ABL");
    assert_eq!(s2(&store.0.borrow().strs["RESULTS"][1]), "ABL2");

    assert_eq!(call("ISDEFINED", &[strv("NAME")], &mut ctx), Value::Int(1));
    assert_eq!(call("ISDEFINED", &[strv("NOPE")], &mut ctx), Value::Int(0));

    let r = call("ENUMMACROWITH", &[strv("MAC")], &mut ctx);
    assert_eq!(r, Value::Int(2));
    assert_eq!(s2(&store.0.borrow().strs["RESULTS"][0]), "MACRO_A");
    assert_eq!(s2(&store.0.borrow().strs["RESULTS"][1]), "MACRO_B");
}

#[test]
fn enum_empty_prefix_returns_zero_without_writes() {
    let mut state = StatefulState::new();
    let mut clock = FakeClock;
    let store = SharedStore::default();
    store.0.borrow_mut().enum_names.insert(EnumKind::Variable, vec!["ABL".into()]);
    store.0.borrow_mut().strs.insert("RESULTS".into(), vec![ErbStr::from_str("X"); 2]);
    let mut port = store.clone();
    let mut ctx = setup(&mut state, &mut clock, &mut port);

    let r = call("ENUMVARENDSWITH", &[strv("")], &mut ctx);
    assert_eq!(r, Value::Int(0));
    assert_eq!(s2(&store.0.borrow().strs["RESULTS"][0]), "X", "空查询不写 RESULTS");
}
