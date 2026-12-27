//! W28-L2 定向测试：MAP_GETKEYS 2/3 参写回核（exec evalRef Map 通道与值参 2 参臂共用）。
//!
//! 语义锚：Kotlin `core-vm/.../fn/MapDataTableMethods.kt:397-426`
//! （C# `FunctionMethodCreator.cs:2962-3027`）。

use std::collections::HashMap;

use rusera_vm_builtins::stateful::{
    invoke_map_getkeys_ref, invoke_stateful_named, EnumKind, Hosts, StatefulContext,
    StatefulState, VariableStorePort,
};
use rusera_vm_types::{ErbError, ErbStr, Value};

#[derive(Default)]
struct MockStore {
    ints: HashMap<String, Vec<i64>>,
    strs: HashMap<String, Vec<ErbStr>>,
}

impl VariableStorePort for MockStore {
    fn array_len(&self, name: &str) -> Result<i64, ErbError> {
        let len = if name == "RESULT" {
            self.ints.get(name).map(|v| v.len()).unwrap_or(0)
        } else {
            self.strs.get(name).map(|v| v.len()).unwrap_or(0)
        };
        Ok(len as i64)
    }

    fn write_int_var(&mut self, name: &str, index: i64, value: i64) -> Result<(), ErbError> {
        let v = self.ints.entry(name.to_string()).or_default();
        let i = index.max(0) as usize;
        if v.len() <= i {
            v.resize(i + 1, 0);
        }
        v[i] = value;
        Ok(())
    }

    fn write_str_var(&mut self, name: &str, index: i64, value: &ErbStr) -> Result<(), ErbError> {
        let v = self.strs.entry(name.to_string()).or_default();
        let i = index.max(0) as usize;
        if v.len() <= i {
            v.resize(i + 1, ErbStr::empty());
        }
        v[i] = value.clone();
        Ok(())
    }

    fn is_defined(&self, _name: &str) -> Result<bool, ErbError> {
        Ok(false)
    }

    fn enum_names(&self, _kind: EnumKind) -> Result<Vec<String>, ErbError> {
        Ok(Vec::new())
    }
}

fn strv(s: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(s)))
}

fn ss(v: &[&str]) -> Vec<ErbStr> {
    v.iter().map(|s| ErbStr::from_str(s)).collect()
}

fn intv(v: i64) -> Option<Value> {
    Some(Value::Int(v))
}

fn as_string(v: &Value) -> String {
    match v {
        Value::Str(s) => String::from_utf16_lossy(s.units()),
        other => panic!("expected Str, got {other:?}"),
    }
}

fn setup<'a>(state: &'a mut StatefulState, store: &'a mut MockStore) -> StatefulContext<'a> {
    let hosts = Hosts::builder().variable_store(store).build();
    StatefulContext::new(hosts, state)
}

fn seed_map(ctx: &mut StatefulContext<'_>, name: &str, pairs: &[(&str, &str)]) {
    invoke_stateful_named("MAP_CREATE", &[strv(name)], ctx).expect("MAP_CREATE");
    for (k, v) in pairs {
        invoke_stateful_named("MAP_SET", &[strv(name), strv(k), strv(v)], ctx).expect("MAP_SET");
    }
}

#[test]
fn two_arg_writes_results_and_returns_first_key() {
    let mut state = StatefulState::new();
    let mut store = MockStore::default();
    store.strs.insert("RESULTS".to_string(), vec![ErbStr::empty(); 3]);
    let mut ctx = setup(&mut state, &mut store);
    seed_map(&mut ctx, "m", &[("a", "1"), ("b", "2"), ("c", "3")]);

    let out = invoke_stateful_named("MAP_GETKEYS", &[strv("m"), intv(1)], &mut ctx)
        .expect("MAP_GETKEYS 2 参");
    assert_eq!(as_string(&out), "a");
    drop(ctx);

    assert_eq!(store.ints["RESULT"], vec![3]);
    assert_eq!(store.strs["RESULTS"], ss(&["a", "b", "c"]));
}

#[test]
fn two_arg_flag_zero_writes_nothing() {
    let mut state = StatefulState::new();
    let mut store = MockStore::default();
    store
        .strs
        .insert("RESULTS".to_string(), vec![ErbStr::from_str("pre")]);
    let mut ctx = setup(&mut state, &mut store);
    seed_map(&mut ctx, "m", &[("a", "1")]);

    let out = invoke_stateful_named("MAP_GETKEYS", &[strv("m"), intv(0)], &mut ctx)
        .expect("MAP_GETKEYS flag=0");
    assert_eq!(as_string(&out), "");
    drop(ctx);

    assert!(store.ints.get("RESULT").is_none());
    assert_eq!(store.strs["RESULTS"], vec![ErbStr::from_str("pre")]);
}

#[test]
fn three_arg_writes_dest_array_and_returns_empty() {
    let mut state = StatefulState::new();
    let mut store = MockStore::default();
    store.strs.insert("DEST".to_string(), vec![ErbStr::empty(); 3]);
    let mut ctx = setup(&mut state, &mut store);
    seed_map(&mut ctx, "m", &[("a", "1"), ("b", "2"), ("c", "3")]);

    let out = invoke_map_getkeys_ref(&mut ctx, "m", Some("DEST"), 1).expect("3 参核");
    assert_eq!(as_string(&out), "");
    drop(ctx);

    assert_eq!(store.strs["DEST"], ss(&["a", "b", "c"]));
    assert_eq!(store.ints["RESULT"], vec![3]);
}

#[test]
fn missing_map_returns_empty_without_port_write() {
    let mut state = StatefulState::new();
    let mut store = MockStore::default();
    let mut ctx = setup(&mut state, &mut store);

    let out = invoke_map_getkeys_ref(&mut ctx, "nope", None, 1).expect("缺表");
    assert_eq!(as_string(&out), "");
    drop(ctx);

    assert!(store.ints.is_empty());
    assert!(store.strs.is_empty());
}

#[test]
fn results_truncated_by_length_but_result_holds_total() {
    let mut state = StatefulState::new();
    let mut store = MockStore::default();
    store.strs.insert("RESULTS".to_string(), vec![ErbStr::empty(); 1]);
    let mut ctx = setup(&mut state, &mut store);
    seed_map(&mut ctx, "m", &[("a", "1"), ("b", "2"), ("c", "3")]);

    let out = invoke_stateful_named("MAP_GETKEYS", &[strv("m"), intv(1)], &mut ctx)
        .expect("MAP_GETKEYS 截断");
    assert_eq!(as_string(&out), "a");
    drop(ctx);

    assert_eq!(store.strs["RESULTS"], ss(&["a"]));
    // Kotlin writeResult0(map.size)：RESULT 记总键数，不随 RESULTS 截断（:424）。
    assert_eq!(store.ints["RESULT"], vec![3]);
}
