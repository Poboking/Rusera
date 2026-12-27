//! pod-exec-eval 定向回归：GETVAR/SETVAR UTF-16、FINDELEMENT 末维/类型闸、EXISTVAR 标志位。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    ExecConfig, FuncMeta, KernelExec, NamedVar, NamedVarLookup, NamedVarTable, ProgramBuilder,
    Site, StepOutcome, YieldKind, OP_RETURN, VAR_GLOBAL_INT, VAR_GLOBAL_STR,
};
use rusera_vm_types::ErbError;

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
        int_defaults: vec![],
        str_defaults: vec![],
    }
}

fn returned_int(out: &StepOutcome) -> i64 {
    match out.kind {
        YieldKind::Returned { has_value: true, int, .. } => int,
        ref k => panic!("expected Returned int, got {k:?}"),
    }
}

fn err_text(e: &rusera_vm_exec::CallError) -> String {
    match e.erb() {
        Some(ErbError::Code { message, .. }) | Some(ErbError::Exec { message, .. }) => {
            String::from_utf16_lossy(message.units())
        }
        other => format!("{other:?}"),
    }
}

fn named(kind: u8, base: u32, len: u32, rank: u8, dims: [u32; 3], is_str: bool) -> NamedVarLookup {
    NamedVarLookup::Found(NamedVar { kind, base, len, rank, dims, is_str })
}

#[test]
fn setvar_getvars_roundtrip_preserves_lone_surrogate_utf16() {
    let mut vars = NamedVarTable::new(0, 0, 0);
    vars.insert_global("SRC", named(VAR_GLOBAL_STR, 0, 1, 1, [1, 0, 0], true));
    vars.insert_global("DST", named(VAR_GLOBAL_STR, 1, 1, 1, [1, 0, 0], true));
    let mut b = ProgramBuilder::new();
    b.globals(0, 2);
    b.set_named_vars(vars);
    let get_name = b.str_const("SRC:0");
    let get_value = b.add_func_call("GETVARS", &[get_name]);
    let set_name = b.str_const("DST:0");
    let set = b.add_func_call("SETVAR", &[set_name, get_value]);
    b.add_stmt(OP_RETURN, Site::Return { expr: set });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let units = vec![0xD83D, b'A' as u16, 0xDC00];
    exec.load_user_globals_units(&[], &[(0, units.clone())]);
    let out = exec
        .call_function("MAIN", 100, 0)
        .unwrap_or_else(|e| panic!("FINDELEMENT run failed: {}", err_text(&e)));
    assert_eq!(returned_int(&out), 1);
    assert_eq!(
        exec.global_str(1).unwrap().units(),
        units.as_slice(),
        "SETVAR 不得把 GETVARS 产出的孤立代理项经 UTF-8 有损往返"
    );
}

fn findelement_program(named_vars: NamedVarTable, globals_int: u32, expr_text: &str) -> KernelExec {
    let mut b = ProgramBuilder::new();
    b.globals(globals_int, 0);
    b.set_named_vars(named_vars);
    let text = b.str_const(expr_text);
    let call = b.add_func_call("GETVAR", &[text]);
    b.add_stmt(OP_RETURN, Site::Return { expr: call });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    KernelExec::new(b.finish().unwrap(), ExecConfig::default())
}

#[test]
fn getvar_findelement_scans_last_dimension_of_multidimensional_user_array() {
    let mut vars = NamedVarTable::new(0, 0, 0);
    vars.insert_global("GRID", named(VAR_GLOBAL_INT, 0, 6, 2, [2, 3, 0], false));
    vars.insert_global("HIT", named(VAR_GLOBAL_INT, 6, 8, 1, [8, 0, 0], false));
    let mut ints: Vec<(u32, i64)> = (0..16u32).map(|i| (i, 100 + i as i64)).collect();
    ints[4].1 = 7; // GRID[1,1] = flat 4
    ints[7].1 = 123; // HIT[1] = global 6 + 1（末维扫描返回列下标 1）
    let mut probe = findelement_program(vars.clone(), 16, "GRID:1:1");
    let probe_ints: Vec<(u32, i64)> = (0..16u32).map(|i| (i, 100 + i as i64)).collect();
    probe.load_user_globals_units(&probe_ints, &[]);
    assert_eq!(probe.global_int(4), Some(104));
    let probe_val = returned_int(&probe.call_function("MAIN", 100, 0).unwrap());
    assert_eq!(probe_val, 104, "direct multidim GETVAR indexing sanity");
    let mut exec = findelement_program(vars, 16, "HIT:(FINDELEMENT(GRID:1:0,7))");
    exec.load_user_globals_units(&ints, &[]);
    let out = exec
        .call_function("MAIN", 100, 0)
        .unwrap_or_else(|e| panic!("FINDELEMENT run failed: {}", err_text(&e)));
    assert_eq!(returned_int(&out), 123, "末维待扫描区间为 3，返回列下标 1 而非总长度 6 的越界扫描");
}

#[test]
fn getvar_findelement_rejects_mismatched_target_types() {
    let mut vars = NamedVarTable::new(0, 0, 0);
    vars.insert_global("GRID", named(VAR_GLOBAL_INT, 0, 6, 2, [2, 3, 0], false));
    vars.insert_global("HIT", named(VAR_GLOBAL_INT, 6, 8, 1, [8, 0, 0], false));
    let mut exec = findelement_program(vars, 16, "HIT:(FINDELEMENT(GRID:1:0,\"oops\"))");
    let err = exec.call_function("MAIN", 100, 0).unwrap_err();
    assert!(err_text(&err).contains("第2个参数必须是整数"), "{}", err_text(&err));
}

#[test]
fn existvar_reports_pseudo_type_const_and_user_const_bits() {
    let mut b = ProgramBuilder::new();
    b.globals(2, 0);
    let mut vars = NamedVarTable::new(0, 0, 0);
    vars.insert_global("CREAL", named(VAR_GLOBAL_INT, 0, 1, 0, [0; 3], false));
    vars.insert_global("MUT", named(VAR_GLOBAL_INT, 1, 1, 0, [0; 3], false));
    b.set_named_vars(vars);
    b.set_global_const(vec![(0, 1, false)]);

    let s1 = b.str_const("CREAL");
    let c1 = b.add_func_call("EXISTVAR", &[s1]);
    b.add_stmt(OP_RETURN, Site::Return { expr: c1 });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).unwrap();
    assert_eq!(returned_int(&out), 5, "integer user CONST: type bit 1 + const bit 4");

    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    let line = b.str_const("LINECOUNT");
    let c = b.add_func_call("EXISTVAR", &[line]);
    b.add_stmt(OP_RETURN, Site::Return { expr: c });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).unwrap();
    assert_eq!(returned_int(&out), 5, "int pseudo: type bit 1 + __UNCHANGEABLE__ const bit 4");
}
