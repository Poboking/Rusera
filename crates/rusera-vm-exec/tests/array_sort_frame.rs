//! W28-L2 r12 goal② 定向集成测试：ARRAYMSORT 对**局部多维帧数组**的行重排。
//!
//! r12 前 `decode_array_view` 帧臂硬编码 rank=1，多维 LOCAL 数组被当一维扁平通道，
//! 沿第 0 维逐行重排不可达。修复后直接帧引用经 `frame_array_dims` 取完整 dims，
//! `view_reorder` 多维快照 + flat 回写生效。锚：Kotlin `VarWriteMethods.kt:506-598`
//! （整块视图沿第 0 维逐行重排，先快照再回写）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    ExecConfig, FlatImage, FuncMeta, KernelExec, NamedVar, NamedVarLookup, NamedVarTable,
    ProgramBuilder, Site, StepOutcome, VarRef, YieldKind, OP_ASSIGN, OP_RETURN, VAR_LOCAL_INT,
    VAR_LOCAL_STR,
};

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

fn int_array_1d(base: u32, len: u32) -> NamedVarLookup {
    NamedVarLookup::Found(NamedVar {
        kind: VAR_LOCAL_INT,
        base,
        len,
        rank: 1,
        dims: [len, 0, 0],
        is_str: false,
    })
}

fn int_array_2d(base: u32, d0: u32, d1: u32) -> NamedVarLookup {
    NamedVarLookup::Found(NamedVar {
        kind: VAR_LOCAL_INT,
        base,
        len: d0 * d1,
        rank: 2,
        dims: [d0, d1, 0],
        is_str: false,
    })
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
fn arraymsort_reorders_multidim_local_frame_array() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    // KEY 一维 base0 len3 = [30, 10, 20]（排序键，自身也按同一序重排）。
    for (slot, v) in [(0u32, 30i64), (1, 10), (2, 20)] {
        let e = b.int_const(v);
        b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalInt(slot), expr: e });
    }
    // VIEW 二维 base3 dims[3,2]，行主序：
    // row0 [30,100]，row1 [10,200]，row2 [20,300]。
    for (slot, v) in [(3u32, 30i64), (4, 100), (5, 10), (6, 200), (7, 20), (8, 300)] {
        let e = b.int_const(v);
        b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalInt(slot), expr: e });
    }
    let key = b.var_expr(VarRef::LocalInt(0));
    let view = b.var_expr(VarRef::LocalInt(3));
    let call = b.add_func_call("ARRAYMSORT", &[key, view]);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalInt(9), expr: call });

    // 升序序 [1,2,0]：VIEW 新 row0 = 旧 row1 = [10,200]，故 VIEW[0][1]（槽4）= 200。
    // 若多维帧重排未生效，槽4 仍是旧 row0 col1 = 100。
    let readback = b.var_expr(VarRef::LocalInt(4));
    b.add_stmt(OP_RETURN, Site::Return { expr: readback });

    let end = b.stmt_count();
    let mut m = meta("MAIN", 0, end);
    m.local_int = 10;
    b.add_func(m);
    let mut named = NamedVarTable::new(0, 0, 0);
    named.insert_private(0, "KEY", int_array_1d(0, 3));
    named.insert_private(0, "VIEW", int_array_2d(3, 3, 2));
    b.set_named_vars(named);
    let img: FlatImage = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    let v = returned_int(exec.call_function("MAIN", 100_000, 0));
    assert_eq!(v, 200, "多维帧数组应按 KEY 升序重排，VIEW[0][1]=200，got {v}");
}

#[test]
fn array_msortex_resolves_named_user_key_and_name_table_arrays() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    // KEY (local int base0 len3) = [30,10,20]; VIEW target (local int base3 len3) = [300,100,200].
    for (slot, v) in [(0u32, 30i64), (1, 10), (2, 20), (3, 300), (4, 100), (5, 200)] {
        let e = b.int_const(v);
        b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalInt(slot), expr: e });
    }
    // NAMES (local str base0 len1) = ["VIEW"]. First parameter uses runtime name "KEY".
    let view_name = b.str_const("VIEW");
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalStr(0), expr: view_name });
    let key_name = b.str_const("KEY");
    let names = b.var_expr(VarRef::LocalStr(0));
    let asc = b.int_const(1);
    let count = b.int_const(3);
    let call = b.add_func_call("ARRAYMSORTEX", &[key_name, names, asc, count]);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalInt(6), expr: call });
    let readback = b.var_expr(VarRef::LocalInt(3));
    b.add_stmt(OP_RETURN, Site::Return { expr: readback });
    let end = b.stmt_count();
    let mut m = meta("MAIN", 0, end);
    m.local_int = 7;
    m.local_str = 1;
    b.add_func(m);
    let mut named = NamedVarTable::new(0, 0, 0);
    named.insert_private(0, "KEY", int_array_1d(0, 3));
    named.insert_private(0, "VIEW", int_array_1d(3, 3));
    named.insert_private(0, "NAMES", NamedVarLookup::Found(NamedVar {
        kind: VAR_LOCAL_STR,
        base: 0,
        len: 1,
        rank: 1,
        dims: [1, 0, 0],
        is_str: true,
    }));
    b.set_named_vars(named);
    let img = b.finish().expect("valid image");
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let v = returned_int(exec.call_function("MAIN", 100_000, 0));
    assert_eq!(v, 100, "named user VIEW must reorder by named user KEY; got {v}");
}
