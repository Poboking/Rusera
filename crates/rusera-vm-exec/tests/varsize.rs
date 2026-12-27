//! `VARSIZE` 定向单测（exec 层）：系统变量尺寸经 `SysVars` 仓储查得；未知名/越维
//! 给出 Kotlin 同款 CodeEE 文案。
//! 锚：Kotlin `VarMethods.kt:224-231`、`VariableStore.kt:1610-1710`（getLength）、
//! `VarDef.kt:204-210`（越维 `GetSizeNonExistDim`）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    ExecConfig, FlatImage, FuncMeta, KernelExec, NamedVar, NamedVarLookup, NamedVarTable,
    ProgramBuilder, Site, SysVars, VarRef, YieldKind, NO_EXPR, OP_ASSIGN, OP_RETURN, OP_W21_L4,
    VAR_GLOBAL_INT, VAR_GLOBAL_STR,
};
use rusera_vm_types::{CodeErrorKind, ErbError};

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

fn run_err(img: FlatImage) -> (CodeErrorKind, String) {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let err = exec.call_function("MAIN", 100, 0).expect_err("must fail");
    match err.erb() {
        Some(ErbError::Code { kind, message, .. }) => (*kind, message.to_string()),
        other => panic!("expected ErbError::Code, got {other:?}"),
    }
}

#[test]
fn varsize_system_var_matches_store_dims() {
    let sys = SysVars::new(128);
    let id = sys.resolve("ITEM").expect("ITEM registered");
    let def = sys.def(id).expect("ITEM def");
    let want = def.dims[0] as i64;
    assert!(def.rank >= 1, "ITEM must be an array");

    let mut b = ProgramBuilder::new();
    let n = b.str_const("ITEM");
    let call = b.add_func_call("VARSIZE", &[n]);
    b.globals(1, 0);
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: call });
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("MAIN run");
    match out.kind {
        YieldKind::Returned { has_value: true, int, .. } => assert_eq!(int, want),
        ref k => panic!("expected Returned int, got {k:?}"),
    }
}

#[test]
fn varsize_unknown_name_errors() {
    let mut b = ProgramBuilder::new();
    let n = b.str_const("NO_SUCH_VAR_X");
    let call = b.add_func_call("VARSIZE", &[n]);
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: call });
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    let img = b.finish().expect("valid image");
    let (kind, msg) = run_err(img);
    assert_eq!(kind, CodeErrorKind::Other);
    assert_eq!(msg, "未定义的变量 NO_SUCH_VAR_X");
}

#[test]
fn varsize_dim_out_of_rank_errors() {
    let mut b = ProgramBuilder::new();
    let n = b.str_const("ITEM");
    let d = b.int_const(7);
    let call = b.add_func_call("VARSIZE", &[n, d]);
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: call });
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    let img = b.finish().expect("valid image");
    let (kind, msg) = run_err(img);
    assert_eq!(kind, CodeErrorKind::Other);
    assert_eq!(msg, "变量 ITEM 不存在第 8 维");
}

#[test]
fn varsize_real_second_arg_uses_double_to_long_not_saturating_cast() {
    let mut b = ProgramBuilder::new();
    let n = b.str_const("ITEM");
    let huge = b.float_const(1.0e30);
    let call = b.add_func_call("VARSIZE", &[n, huge]);
    b.globals(1, 0);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: call });
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let (kind, msg) = run_err(b.finish().expect("valid image"));
    assert_eq!(kind, CodeErrorKind::Other);
    assert_eq!(msg, "变量 ITEM 不存在第 -9223372036854775807 维");
}

fn run_varsize_statement(name: &str, named: Option<NamedVarTable>) -> i64 {
    let mut b = ProgramBuilder::new();
    b.globals(13, 4);
    let a = b.str_const(name);
    b.add_stmt(OP_W21_L4, Site::W21L4(Box::new(rusera_vm_exec::W21L4Site {
        kind: 6,
        a,
        b: NO_EXPR,
        c: NO_EXPR,
        d: 0,
        dst: VarRef::GlobalInt(0),
        num_dst: u32::MAX,
        args_start: 0,
        arg_count: 0,
    })));
    let g0 = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g0 });
    b.add_func(meta("MAIN", 0, 2));
    if let Some(t) = named { b.set_named_vars(t); }
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("VARSIZE statement runs");
    match out.kind {
        YieldKind::Returned { has_value: true, int, .. } => int,
        ref k => panic!("expected int, got {k:?}"),
    }
}

#[test]
fn varsize_statement_accepts_lowercase_system_and_named_user_array() {
    let want = SysVars::new(128).def(SysVars::new(128).resolve("ITEM").unwrap()).unwrap().dims[0] as i64;
    assert_eq!(run_varsize_statement("item", None), want);
    let mut named = NamedVarTable::new(0, 0, 0);
    named.insert_global("MyArray", NamedVarLookup::Found(NamedVar {
        kind: VAR_GLOBAL_INT,
        base: 1,
        len: 12,
        rank: 2,
        dims: [3, 4, 0],
        is_str: false,
    }));
    assert_eq!(run_varsize_statement("myarray", Some(named)), 3);
}

#[test]
fn html_tagsplit_statement_writes_named_user_string_array_case_insensitively() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 4);
    let target = b.str_const("<b>x</b>");
    let dest = b.str_const("mytagresults");
    let num_dst = b.push_w21l4_num_dst(Some(VarRef::GlobalInt(0)));
    b.add_stmt(OP_W21_L4, Site::W21L4(Box::new(rusera_vm_exec::W21L4Site {
        kind: 8,
        a: target,
        b: dest,
        c: NO_EXPR,
        d: 0,
        dst: VarRef::GlobalInt(0),
        num_dst,
        args_start: 0,
        arg_count: 0,
    })));
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.add_func(meta("MAIN", 0, 2));
    let mut named = NamedVarTable::new(0, 0, 0);
    named.insert_global("MyTagResults", NamedVarLookup::Found(NamedVar {
        kind: VAR_GLOBAL_STR,
        base: 0,
        len: 4,
        rank: 1,
        dims: [4, 0, 0],
        is_str: true,
    }));
    b.set_named_vars(named);
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = match exec.call_function("MAIN", 100, 0) {
        Ok(out) => out,
        Err(err) => match err.erb() {
            Some(ErbError::Code { message, .. }) | Some(ErbError::Exec { message, .. }) => {
                panic!("HTML_TAGSPLIT failed: {message}")
            }
            other => panic!("HTML_TAGSPLIT failed: {other:?}"),
        },
    };
    assert!(matches!(out.kind, YieldKind::Returned { .. }));
    assert_eq!(exec.global_str(0).unwrap().to_string(), "<b>");
    assert_eq!(exec.global_str(1).unwrap().to_string(), "x");
    assert_eq!(exec.global_str(2).unwrap().to_string(), "</b>");
}
