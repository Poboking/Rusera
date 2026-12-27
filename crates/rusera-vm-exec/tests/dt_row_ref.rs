//! W28-L2 r10 定向集成测试：DT_ROW_ADD 数组组形态 exec evalRef 通道端到端路由。
//!
//! 锚：Kotlin `MapDataTableMethods.kt:1121-1133`（ADD 4 参组形态）。
//! 验证：数组实参以 VarRef 身份进入 `eval_ref_stateful`（不按值求值）→ exec
//! `StoreVariablePort` 委托活 store 读字符串数组 → 复用 host.stateful_state 的 DT 表与
//! host.clock（next_row_id）→ builtins 核提交并返回新行 id。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    ExecConfig, FlatImage, FuncMeta, KernelExec, NamedVar, NamedVarLookup, NamedVarTable,
    ProgramBuilder, Site, StepOutcome, VarRef, YieldKind, OP_RETURN, VAR_GLOBAL_STR,
};
use rusera_vm_host::HostBundle;
use rusera_vm_store::{make_def, Storage, VariableStore};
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
        kind: VAR_GLOBAL_STR,
        base,
        len,
        rank: 1,
        dims: [len, 0, 0],
        is_str: true,
    })
}

fn seed_store() -> VariableStore {
    let defs = vec![
        make_def("NAMES", Storage::GStr1, 0, &[2], true),
        make_def("VALS", Storage::GStr1, 1, &[2], true),
    ];
    let mut store = VariableStore::from_defs(defs, 0);
    store.write_str("NAMES", &[0], &ErbStr::from_str("NAME")).unwrap();
    store.write_str("NAMES", &[1], &ErbStr::from_str("CITY")).unwrap();
    store.write_str("VALS", &[0], &ErbStr::from_str("Alice")).unwrap();
    store.write_str("VALS", &[1], &ErbStr::from_str("Tokyo")).unwrap();
    store
}

fn seed_host_table() -> HostBundle {
    let mut host = HostBundle::new();
    let s = |v: &str| Some(Value::Str(ErbStr::from_str(v)));
    host.invoke_stateful_named("DT_CREATE", &[s("T")]).unwrap();
    host.invoke_stateful_named("DT_COLUMN_ADD", &[s("T"), s("NAME"), s("string")])
        .unwrap();
    host.invoke_stateful_named("DT_COLUMN_ADD", &[s("T"), s("CITY"), s("string")])
        .unwrap();
    host
}

#[test]
fn dt_row_add_group_routes_through_ref_channel_and_commits() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 4);
    // 生产 lowering 会把 VariableStore 中 GStr1 全局初值经 push_global_str_init
    // 复制进 globals_str arena（lower_driver.rs:1364-1372 / lazy.rs:860-868）。
    // 手工 ProgramBuilder 镜像须保持同一状态：NAMES/VALS 的 arena 初值与 seed_store 一致；
    // 否则 GlobalStr 的 overlay 读到的只是 arena 空槽（并非 ref 通道路由故障）。
    b.push_global_str_init(0, "NAME".to_string());
    b.push_global_str_init(1, "CITY".to_string());
    b.push_global_str_init(2, "Alice".to_string());
    b.push_global_str_init(3, "Tokyo".to_string());
    let table = b.str_const("T");
    let names = b.var_expr(VarRef::GlobalStr(0));
    let values = b.var_expr(VarRef::GlobalStr(2));
    let count = b.int_const(2);
    let call = b.add_func_call("DT_ROW_ADD", &[table, names, values, count]);
    b.add_stmt(OP_RETURN, Site::Return { expr: call });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let mut named = NamedVarTable::new(0, 0, 0);
    named.insert_global("NAMES", str_array(0, 2));
    named.insert_global("VALS", str_array(2, 2));
    b.set_named_vars(named);
    let img: FlatImage = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_system_store(seed_store());
    exec.set_host(seed_host_table());

    let out = exec.call_function("MAIN", 100_000, 0);
    let int = match out {
        Ok(StepOutcome {
            kind: YieldKind::Returned { has_value: true, int, .. },
            ..
        }) => int,
        other => panic!("expected Returned(int), got {other:?}"),
    };
    assert!(int > 0, "DT_ROW_ADD 应返回新行 id（正数），got {int}");
}
