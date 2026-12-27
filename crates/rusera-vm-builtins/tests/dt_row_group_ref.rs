//! W28-L2 定向测试：DT_ROW_ADD/SET/REMOVE 数组组形态 exec evalRef 核。
//!
//! 语义锚：Kotlin `core-vm/.../fn/MapDataTableMethods.kt:1121-1133`（ADD 4 参）、
//! `:1210-1223`（SET 5 参）、`:1263-1274`（REMOVE 3 参）。
//! 数组经 `VariableStorePort` 读入；exec 侧由 StoreVariablePort 委托活 store。

use std::collections::HashMap;

use rusera_vm_builtins::stateful::{
    invoke_dt_row_add_ref, invoke_dt_row_remove_ref, invoke_dt_row_set_ref,
    invoke_stateful_named, EnumKind, Hosts, StatefulContext, StatefulState, VariableStorePort,
};
use rusera_vm_ports::host_state::{ClockPort, HostDateTime};
use rusera_vm_types::{ErbError, ErbStr, Value};

struct FakeClock;

impl ClockPort for FakeClock {
    fn now_local(&mut self) -> HostDateTime {
        HostDateTime {
            year: 2026,
            month: 12,
            day: 23,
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
}

impl VariableStorePort for MockStore {
    fn array_len(&self, name: &str) -> Result<i64, ErbError> {
        let len = if let Some(v) = self.ints.get(name) {
            v.len()
        } else if let Some(v) = self.strs.get(name) {
            v.len()
        } else {
            0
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

    fn read_int_var(&self, name: &str, index: i64) -> Result<i64, ErbError> {
        let i = index.max(0) as usize;
        self.ints
            .get(name)
            .and_then(|v| v.get(i).copied())
            .ok_or_else(|| ErbError::Internal {
                at: "MockStore::read_int_var",
                detail: format!("{name}[{index}] 缺失"),
            })
    }

    fn read_str_var(&self, name: &str, index: i64) -> Result<ErbStr, ErbError> {
        let i = index.max(0) as usize;
        self.strs
            .get(name)
            .and_then(|v| v.get(i).cloned())
            .ok_or_else(|| ErbError::Internal {
                at: "MockStore::read_str_var",
                detail: format!("{name}[{index}] 缺失"),
            })
    }

    fn array_is_str(&self, name: &str) -> Result<bool, ErbError> {
        Ok(self.strs.contains_key(name))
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

fn call(name: &str, args: &[Option<Value>], ctx: &mut StatefulContext<'_>) -> Value {
    invoke_stateful_named(name, args, ctx).unwrap_or_else(|e| panic!("{name} failed: {e:?}"))
}

fn as_i64(v: &Value) -> i64 {
    match v {
        Value::Int(i) => *i,
        other => panic!("expected Int, got {other:?}"),
    }
}

fn as_str(v: &Value) -> String {
    match v {
        Value::Str(s) => String::from_utf16_lossy(s.units()),
        other => panic!("expected Str, got {other:?}"),
    }
}

fn setup<'a>(
    state: &'a mut StatefulState,
    clock: &'a mut FakeClock,
    store: &'a mut MockStore,
) -> StatefulContext<'a> {
    let hosts = Hosts::builder().clock(clock).variable_store(store).build();
    StatefulContext::new(hosts, state)
}

fn create_table(ctx: &mut StatefulContext<'_>, name: &str, cols: &[(&str, &str)]) {
    assert_eq!(as_i64(&call("DT_CREATE", &[strv(name)], ctx)), 1);
    for (col, ty) in cols {
        call("DT_COLUMN_ADD", &[strv(name), strv(col), strv(ty)], ctx);
    }
}

#[test]
fn add_str_array_writes_string_columns_and_returns_id() {
    let mut state = StatefulState::new();
    let mut clock = FakeClock;
    let mut store = MockStore::default();
    store.strs.insert("NAMES".to_string(), ss(&["NAME", "CITY"]));
    store.strs.insert("VALS".to_string(), ss(&["Alice", "Tokyo"]));
    let mut ctx = setup(&mut state, &mut clock, &mut store);
    create_table(&mut ctx, "T", &[("NAME", "string"), ("CITY", "string")]);

    let id = invoke_dt_row_add_ref(&mut ctx, "T", "NAMES", "VALS", 2).expect("ADD str");
    assert!(id >= 1);
    assert_eq!(as_i64(&call("DT_ROW_LENGTH", &[strv("T")], &mut ctx)), 1);
    assert_eq!(
        as_str(&call("DT_CELL_GETS", &[strv("T"), intv(id), strv("NAME"), intv(1)], &mut ctx)),
        "Alice"
    );
    assert_eq!(
        as_str(&call("DT_CELL_GETS", &[strv("T"), intv(id), strv("CITY"), intv(1)], &mut ctx)),
        "Tokyo"
    );
}

#[test]
fn add_int_array_writes_int_columns() {
    let mut state = StatefulState::new();
    let mut clock = FakeClock;
    let mut store = MockStore::default();
    store.strs.insert("NAMES".to_string(), ss(&["AGE", "SCORE"]));
    store.ints.insert("VALS".to_string(), vec![30, 99]);
    let mut ctx = setup(&mut state, &mut clock, &mut store);
    create_table(&mut ctx, "T", &[("AGE", "int64"), ("SCORE", "int64")]);

    let id = invoke_dt_row_add_ref(&mut ctx, "T", "NAMES", "VALS", 2).expect("ADD int");
    assert_eq!(as_i64(&call("DT_ROW_LENGTH", &[strv("T")], &mut ctx)), 1);
    assert_eq!(
        as_i64(&call("DT_CELL_GET", &[strv("T"), intv(id), strv("AGE"), intv(1)], &mut ctx)),
        30
    );
    assert_eq!(
        as_i64(&call("DT_CELL_GET", &[strv("T"), intv(id), strv("SCORE"), intv(1)], &mut ctx)),
        99
    );
}

#[test]
fn set_array_updates_existing_row_and_returns_count() {
    let mut state = StatefulState::new();
    let mut clock = FakeClock;
    let mut store = MockStore::default();
    store.strs.insert("NAMES".to_string(), ss(&["AGE", "SCORE"]));
    store.ints.insert("VALS".to_string(), vec![30, 99]);
    let id = {
        let mut ctx = setup(&mut state, &mut clock, &mut store);
        create_table(&mut ctx, "T", &[("AGE", "int64"), ("SCORE", "int64")]);
        invoke_dt_row_add_ref(&mut ctx, "T", "NAMES", "VALS", 2).expect("seed ADD")
    };

    // 覆盖为单列 SET 数组（ctx 已释放，可再改 store）。
    store.strs.insert("NAMES".to_string(), ss(&["AGE"]));
    store.ints.insert("VALS".to_string(), vec![41]);
    let mut ctx = setup(&mut state, &mut clock, &mut store);
    let n = invoke_dt_row_set_ref(&mut ctx, "T", id, "NAMES", "VALS", 1).expect("SET");
    assert_eq!(n, 1);
    assert_eq!(
        as_i64(&call("DT_CELL_GET", &[strv("T"), intv(id), strv("AGE"), intv(1)], &mut ctx)),
        41
    );
}

#[test]
fn remove_array_deletes_matching_ids_and_returns_removed() {
    let mut state = StatefulState::new();
    let mut clock = FakeClock;
    let mut store = MockStore::default();
    store.strs.insert("NAMES".to_string(), ss(&["AGE", "SCORE"]));
    store.ints.insert("VALS".to_string(), vec![1, 10]);
    let (id1, id2, id3) = {
        let mut ctx = setup(&mut state, &mut clock, &mut store);
        create_table(&mut ctx, "T", &[("AGE", "int64"), ("SCORE", "int64")]);
        let id1 = invoke_dt_row_add_ref(&mut ctx, "T", "NAMES", "VALS", 2).expect("add1");
        let id2 = invoke_dt_row_add_ref(&mut ctx, "T", "NAMES", "VALS", 2).expect("add2");
        let id3 = invoke_dt_row_add_ref(&mut ctx, "T", "NAMES", "VALS", 2).expect("add3");
        assert_eq!(as_i64(&call("DT_ROW_LENGTH", &[strv("T")], &mut ctx)), 3);
        (id1, id2, id3)
    };

    store.ints.insert("IDS".to_string(), vec![id1, id3]);
    let mut ctx = setup(&mut state, &mut clock, &mut store);
    let removed = invoke_dt_row_remove_ref(&mut ctx, "T", "IDS", 2).expect("REMOVE");
    assert_eq!(removed, 2);
    assert_eq!(as_i64(&call("DT_ROW_LENGTH", &[strv("T")], &mut ctx)), 1);
    // 剩余 id2 行仍在。
    assert_eq!(
        as_i64(&call("DT_CELL_GET", &[strv("T"), intv(id2), strv("AGE"), intv(1)], &mut ctx)),
        1
    );
}
