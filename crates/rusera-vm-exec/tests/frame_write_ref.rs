//! W28-L2 r12 定向集成测试：exec ref 通道**写回帧槽**（Local*/Arg* 数组目标）。
//!
//! r11 闭合了局部数组读 overlay；r12 闭合写路径：DT_SELECT / DT_COLUMN_NAMES /
//! MAP_GETKEYS / ENUM* / XML_GET 等显式目标为局部/参数数组时，`StoreVariablePort` 经
//! `register_frame_write` 路由到当前帧 locals/args 切片，不再只落 store 而 resolve_id 失败。
//! 锚：Kotlin `MapDataTableMethods.kt:1430-1433`（DT_SELECT 显式目标从下标 0 写、无计数头）、
//! `datatable.rs:1460`（DT_COLUMN_NAMES 逐列写名）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    ExecConfig, FlatImage, FuncMeta, KernelExec, NamedVar, NamedVarLookup, NamedVarTable,
    ProgramBuilder, Site, StepOutcome, VarRef, YieldKind, EXPR_EQ, NO_EXPR, OP_ASSIGN, OP_RETURN,
    VAR_LOCAL_INT, VAR_LOCAL_STR,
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

fn returned_int(out: Result<StepOutcome, rusera_vm_exec::CallError>) -> i64 {
    match out {
        Ok(StepOutcome {
            kind: YieldKind::Returned { has_value: true, int, .. },
            ..
        }) => int,
        Ok(other) => panic!("expected Returned(int), got {other:?}"),
        Err(e) => panic!("exec error: {e}"),
    }
}

#[test]
fn dt_select_writes_local_int_array_frame_slot() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    // 局部 STR 槽 0..3：NAMES=[NAME,CITY]（base0），VALS=[Alice,Tokyo]（base2），供 DT_ROW_ADD 播种。
    for (s, slot) in [("NAME", 0u32), ("CITY", 1), ("Alice", 2), ("Tokyo", 3)] {
        let e = b.str_const(s);
        b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalStr(slot), expr: e });
    }
    // 局部 INT 槽 0..1：DEST=[0,0]（DT_SELECT 写目标）；槽 2=新增行 id，槽 3=select 计数。
    let table = b.str_const("T");
    let names = b.var_expr(VarRef::LocalStr(0));
    let values = b.var_expr(VarRef::LocalStr(2));
    let count = b.int_const(2);
    let add_call = b.add_func_call("DT_ROW_ADD", &[table, names, values, count]);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalInt(2), expr: add_call });

    let dest = b.var_expr(VarRef::LocalInt(0));
    let select_call = b.add_func_call("DT_SELECT", &[table, NO_EXPR, NO_EXPR, dest]);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalInt(3), expr: select_call });

    // 回读 DEST[0] 必须等于 DT_ROW_ADD 返回的行 id（证明写进了同一帧槽，而非 store）。
    let readback = b.var_expr(VarRef::LocalInt(0));
    let added_id = b.var_expr(VarRef::LocalInt(2));
    let eq = b.add_expr(EXPR_EQ, readback, added_id);
    b.add_stmt(OP_RETURN, Site::Return { expr: eq });

    let end = b.stmt_count();
    let mut m = meta("MAIN", 0, end);
    m.local_str = 4;
    m.local_int = 4;
    b.add_func(m);
    let mut named = NamedVarTable::new(0, 0, 0);
    named.insert_private(0, "NAMES", str_array(0, 2));
    named.insert_private(0, "VALS", str_array(2, 2));
    named.insert_private(0, "DEST", int_array(0, 2));
    b.set_named_vars(named);
    let img: FlatImage = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(seed_host_string_table());
    let eq = returned_int(exec.call_function("MAIN", 100_000, 0));
    assert_eq!(eq, 1, "DT_SELECT 应把命中行 id 写入局部 INT 数组 DEST[0]，got {eq}");
}

#[test]
fn dt_column_names_writes_local_str_array_frame_slot() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    // 局部 STR 槽 0..2：DEST（DT_COLUMN_NAMES 写目标）；DT_CREATE 自动建首列 id，
    // 故列序为 [id, NAME, CITY] 共 3 列；INT 槽 0 承接返回列数。
    let table = b.str_const("T");
    let dest = b.var_expr(VarRef::LocalStr(0));
    let call = b.add_func_call("DT_COLUMN_NAMES", &[table, dest]);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalInt(0), expr: call });

    // 回读 DEST[1] 必须等于 "NAME"（证明字符串写进了同一帧槽）。
    let slot = b.var_expr(VarRef::LocalStr(1));
    let want = b.str_const("NAME");
    let eq = b.add_expr(EXPR_EQ, slot, want);
    b.add_stmt(OP_RETURN, Site::Return { expr: eq });

    let end = b.stmt_count();
    let mut m = meta("MAIN", 0, end);
    m.local_str = 3;
    m.local_int = 1;
    b.add_func(m);
    let mut named = NamedVarTable::new(0, 0, 0);
    named.insert_private(0, "DEST", str_array(0, 3));
    b.set_named_vars(named);
    let img: FlatImage = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(seed_host_string_table());
    let eq = returned_int(exec.call_function("MAIN", 100_000, 0));
    assert_eq!(eq, 1, "DT_COLUMN_NAMES 应把首列名 NAME 写入局部 STR 数组 DEST[0]，got {eq}");
}
