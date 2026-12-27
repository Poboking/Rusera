//! L35-P1-5 / ADR-FIX-008 回归：STR 数组无损 UTF-16 端口迁移。
//!
//! 覆盖：
//! - local 字符串数组（overlay 读 + DT_ROW_ADD 写表）含孤立高/低代理项的列名与值无损；
//! - global 字符串数组（StoreVariablePort 帧写路径）由 DT_COLUMN_NAMES 写回孤立代理项列名；
//! - SORTCHARA 对含孤立代理项的字符串 CHARADATA 列按 UTF-16 code unit 排序且值不被替换；
//! - param（`args_str`）overlay/帧写路径的码元级回归在 `variable_slots.rs` 单测内覆盖。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    ExecConfig, FuncMeta, KernelExec, NamedVar, NamedVarLookup, NamedVarTable, ProgramBuilder,
    Site, StepOutcome, VarRef, YieldKind, NO_EXPR, OP_RETURN, OP_W19_LONG, VAR_GLOBAL_STR,
    VAR_LOCAL_STR,
};
use rusera_vm_host::HostBundle;
use rusera_vm_store::Storage;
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

fn str_array(kind: u8, base: u32, len: u32) -> NamedVarLookup {
    NamedVarLookup::Found(NamedVar {
        kind,
        base,
        len,
        rank: 1,
        dims: [len, 0, 0],
        is_str: true,
    })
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

fn assert_returned(out: &Result<StepOutcome, rusera_vm_exec::CallError>) {
    match out {
        Ok(StepOutcome { kind: YieldKind::Returned { .. }, .. }) => {}
        Err(rusera_vm_exec::CallError::Erb(e)) => {
            panic!("expected Returned, got Erb: {}", e.display_text())
        }
        other => panic!("expected Returned, got {other:?}"),
    }
}

fn sv(s: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(s)))
}

/// local 数组：NAMES/VALS 经 `push_func_local_str_init` 以原始 UTF-16 码元初始化，
/// DT_ROW_ADD 走 overlay（LocalStr）→ 端口 read_str_var 读列名/值 → 写表；
/// 列名与值各含一个孤立代理项，写表后 DT_CELL_GETS 读回码元逐位相等。
#[test]
fn dt_row_add_local_str_arrays_preserve_lone_surrogates() {
    let lone_high = [0xD800u16];
    let lone_low_mixed = [0xDC00u16, 0x0041, 0xD800];

    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    let sid_name = b.push_string_units(&lone_high);
    let sid_value = b.push_string_units(&lone_low_mixed);
    b.push_func_local_str_init(0, 0, sid_name);
    b.push_func_local_str_init(0, 1, sid_value);
    let table = b.str_const("T");
    let names = b.var_expr(VarRef::LocalStr(0));
    let values = b.var_expr(VarRef::LocalStr(1));
    let count = b.int_const(1);
    let call = b.add_func_call("DT_ROW_ADD", &[table, names, values, count]);
    b.add_stmt(OP_RETURN, Site::Return { expr: call });
    let end = b.stmt_count();
    let mut m = meta("MAIN", 0, end);
    m.local_str = 2;
    b.add_func(m);
    let mut named = NamedVarTable::new(0, 0, 0);
    named.insert_private(0, "NAMES", str_array(VAR_LOCAL_STR, 0, 1));
    named.insert_private(0, "VALS", str_array(VAR_LOCAL_STR, 1, 1));
    b.set_named_vars(named);
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    let mut host = HostBundle::new();
    host.invoke_stateful_named("DT_CREATE", &[sv("T")]).unwrap();
    host.invoke_stateful_named(
        "DT_COLUMN_ADD",
        &[
            sv("T"),
            Some(Value::Str(ErbStr::from_units(&lone_high))),
            sv("string"),
        ],
    )
    .unwrap();
    exec.set_host(host);

    let id = returned_int(exec.call_function("MAIN", 100_000, 0));
    assert!(id > 0, "DT_ROW_ADD 应返回正行 id，got {id}");
    let cell = exec
        .host_mut()
        .expect("host")
        .invoke_stateful_named(
            "DT_CELL_GETS",
            &[
                sv("T"),
                Some(Value::Int(id)),
                Some(Value::Str(ErbStr::from_units(&lone_high))),
                Some(Value::Int(1)),
            ],
        )
        .expect("DT_CELL_GETS");
    match cell {
        Value::Str(s) => assert_eq!(s.units(), &lone_low_mixed, "单元格值须保留孤立代理项"),
        other => panic!("expected Str, got {other:?}"),
    }
}

/// global 数组：DT_COLUMN_NAMES 显式目标 GlobalStr 走 `FrameArena::Global` 帧写；
/// 列名顺序 `id` + 孤立高代理项列 + 孤立低代理项列，调用结束后 global_str 槽码元无损。
#[test]
fn dt_column_names_global_write_preserves_lone_surrogates() {
    let lone_high = [0xD800u16];
    let lone_low = [0xDC00u16];

    let mut b = ProgramBuilder::new();
    b.globals(0, 3);
    let table = b.str_const("T");
    let dest = b.var_expr(VarRef::GlobalStr(0));
    let call = b.add_func_call("DT_COLUMN_NAMES", &[table, dest]);
    b.add_stmt(OP_RETURN, Site::Return { expr: call });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let mut named = NamedVarTable::new(0, 0, 0);
    named.insert_global("DEST", str_array(VAR_GLOBAL_STR, 0, 3));
    b.set_named_vars(named);
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    let mut host = HostBundle::new();
    host.invoke_stateful_named("DT_CREATE", &[sv("T")]).unwrap();
    host.invoke_stateful_named(
        "DT_COLUMN_ADD",
        &[
            sv("T"),
            Some(Value::Str(ErbStr::from_units(&lone_high))),
            sv("string"),
        ],
    )
    .unwrap();
    host.invoke_stateful_named(
        "DT_COLUMN_ADD",
        &[
            sv("T"),
            Some(Value::Str(ErbStr::from_units(&lone_low))),
            sv("string"),
        ],
    )
    .unwrap();
    exec.set_host(host);

    assert_eq!(returned_int(exec.call_function("MAIN", 100_000, 0)), 3);
    assert_eq!(exec.global_str(0).expect("DEST[0]"), ErbStr::from_str("id"));
    assert_eq!(exec.global_str(1).expect("DEST[1]").units(), &lone_high);
    assert_eq!(exec.global_str(2).expect("DEST[2]").units(), &lone_low);
}

/// SORTCHARA 字符串 CHARADATA 列：UTF-16 code unit 升序（'A' 0x0041 < 高代理 0xD800 <
/// 低代理 0xDC00），排序后每个键码元逐位不变，不得出现 U+FFFD。
#[test]
fn sortchara_string_column_preserves_lone_surrogates() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let key = b.str_const("MYSTR");
    let elem = b.int_const(0);
    let order = b.int_const(1);
    b.add_stmt(OP_W19_LONG, Site::W19Long { kind: 31, a: key, b: elem, c: order });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    for _ in 0..3 {
        exec.system_store_mut().add_chara_slot().unwrap();
    }
    let master = exec.system_store_mut().def_id("MASTER").expect("MASTER def");
    exec.system_store_mut().write_int_def(master, &[0], -1).unwrap();
    let id = exec
        .system_store_mut()
        .define_user_chara_var("MYSTR", Storage::CStr1, &[8])
        .expect("define user chara string column");
    let seeds: [[u16; 1]; 3] = [[0xDC00], [0xD800], [0x0041]];
    for (c, u) in seeds.iter().enumerate() {
        exec.system_store_mut()
            .write_str_def(id, &[c as i64, 0], &ErbStr::from_units(u))
            .unwrap();
    }

    let out = exec.call_function("MAIN", 100_000, 0);
    assert_returned(&out);

    let store = exec.system_store();
    let got: Vec<Vec<u16>> = (0..3)
        .map(|c| store.read_str_def(id, &[c, 0]).unwrap().units().to_vec())
        .collect();
    assert_eq!(
        got,
        vec![vec![0x0041], vec![0xD800], vec![0xDC00]],
        "SORTCHARA 字符串键按 UTF-16 码元排序且不得损坏孤立代理项"
    );
}
