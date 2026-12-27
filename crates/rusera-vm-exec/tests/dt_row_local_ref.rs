//! W28-L2 r11 定向集成测试：DT_ROW_ADD 组形态的**局部数组** VarRef 读通道。
//!
//! r10 遗留：exec ref 通道的 `StoreVariablePort` 只覆盖 store 全局 def，LocalStr/LocalInt
//! 数组实参无法读取。r11 经 per-call overlay（`resolve_scan_array` 物化）闭合：
//! - LocalStr 列名/值数组 → overlay.strs；
//! - LocalInt 值数组 → overlay.ints（按列类型走 Value::Int）。
//! 锚：Kotlin `MapDataTableMethods.kt:1121-1133`（ADD 4 参组形态）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    ExecConfig, FlatImage, FuncMeta, KernelExec, NamedVar, NamedVarLookup, NamedVarTable,
    ProgramBuilder, Site, StepOutcome, VarRef, YieldKind, OP_ASSIGN, OP_RETURN, VAR_LOCAL_INT,
    VAR_LOCAL_STR,
};
use rusera_vm_host::HostBundle;
use rusera_vm_types::{ErbStr, Value};

fn meta(name: &str, entry: u32, end: u32) -> FuncMeta {
    FuncMeta {
        name: name.to_string(),
        entry,
        end,
        local_int: 0,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    }
}

fn str_array(base: u32, len: u32) -> NamedVarLookup {
    NamedVarLookup::Found(NamedVar {
        kind: VAR_LOCAL_STR,
        base,
        len,
        rank: 1,
        dims: [len, 0, 0],
        is_str: true,
    })
}

fn int_array(base: u32, len: u32) -> NamedVarLookup {
    NamedVarLookup::Found(NamedVar {
        kind: VAR_LOCAL_INT,
        base,
        len,
        rank: 1,
        dims: [len, 0, 0],
        is_str: false,
    })
}

fn seed_host_string_table() -> HostBundle {
    let mut host = HostBundle::new();
    let s = |v: &str| Some(Value::Str(ErbStr::from_str(v)));
    host.invoke_stateful_named("DT_CREATE", &[s("T")]).unwrap();
    host.invoke_stateful_named("DT_COLUMN_ADD", &[s("T"), s("NAME"), s("string")])
        .unwrap();
    host.invoke_stateful_named("DT_COLUMN_ADD", &[s("T"), s("CITY"), s("string")])
        .unwrap();
    host
}

fn seed_host_int_table() -> HostBundle {
    let mut host = HostBundle::new();
    let s = |v: &str| Some(Value::Str(ErbStr::from_str(v)));
    host.invoke_stateful_named("DT_CREATE", &[s("T")]).unwrap();
    host.invoke_stateful_named("DT_COLUMN_ADD", &[s("T"), s("A"), s("int64")])
        .unwrap();
    host.invoke_stateful_named("DT_COLUMN_ADD", &[s("T"), s("B"), s("int64")])
        .unwrap();
    host
}

fn returned_int(out: Result<StepOutcome, rusera_vm_exec::CallError>) -> i64 {
    match out {
        Ok(StepOutcome {
            kind: YieldKind::Returned { has_value: true, int, .. },
            ..
        }) => int,
        other => panic!("expected Returned(int), got {other:?}"),
    }
}

#[test]
fn dt_row_add_local_str_arrays_route_through_overlay() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    // 局部 STR 槽 0..4：NAMES=[NAME,CITY]（base0），VALS=[Alice,Tokyo]（base2）。
    for (s, slot) in [("NAME", 0u32), ("CITY", 1), ("Alice", 2), ("Tokyo", 3)] {
        let e = b.str_const(s);
        b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalStr(slot), expr: e });
    }
    let table = b.str_const("T");
    let names = b.var_expr(VarRef::LocalStr(0));
    let values = b.var_expr(VarRef::LocalStr(2));
    let count = b.int_const(2);
    let call = b.add_func_call("DT_ROW_ADD", &[table, names, values, count]);
    b.add_stmt(OP_RETURN, Site::Return { expr: call });
    let end = b.stmt_count();
    let mut m = meta("MAIN", 0, end);
    m.local_str = 4;
    b.add_func(m);
    let mut named = NamedVarTable::new(0, 0, 0);
    named.insert_private(0, "NAMES", str_array(0, 2));
    named.insert_private(0, "VALS", str_array(2, 2));
    b.set_named_vars(named);
    let img: FlatImage = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(seed_host_string_table());
    let id = returned_int(exec.call_function("MAIN", 100_000, 0));
    assert!(id > 0, "DT_ROW_ADD 应返回新行 id（正数），got {id}");
}

#[test]
fn dt_row_add_local_int_array_routes_through_overlay() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    // 局部 STR 槽 0..1：NAMES=[A,B]；局部 INT 槽 0..1：VALS=[10,20]。
    for (slot, s) in [(0u32, "A"), (1, "B")] {
        let e = b.str_const(s);
        b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalStr(slot), expr: e });
    }
    for (slot, v) in [(0u32, 10i64), (1, 20)] {
        let e = b.int_const(v);
        b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalInt(slot), expr: e });
    }
    let table = b.str_const("T");
    let names = b.var_expr(VarRef::LocalStr(0));
    let values = b.var_expr(VarRef::LocalInt(0));
    let count = b.int_const(2);
    let call = b.add_func_call("DT_ROW_ADD", &[table, names, values, count]);
    b.add_stmt(OP_RETURN, Site::Return { expr: call });
    let end = b.stmt_count();
    let mut m = meta("MAIN", 0, end);
    m.local_str = 2;
    m.local_int = 2;
    b.add_func(m);
    let mut named = NamedVarTable::new(0, 0, 0);
    named.insert_private(0, "NAMES", str_array(0, 2));
    named.insert_private(0, "VALS", int_array(0, 2));
    b.set_named_vars(named);
    let img: FlatImage = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(seed_host_int_table());
    let id = returned_int(exec.call_function("MAIN", 100_000, 0));
    assert!(id > 0, "DT_ROW_ADD 应返回新行 id（正数），got {id}");
}
