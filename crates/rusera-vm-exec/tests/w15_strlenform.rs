//! W15-K STRLENFORM 定向单测（exec 侧）：长度写 `RESULT[0]`（= GlobalInt(0)）。
//! 锚：C# `FunctionIdentifier.cs:699-729`；Kotlin `StatementExecutor.kt:859-868`。
//! - 非 U 后缀走码页字节数（本内核 CP932：`あ` = 2 字节）；
//! - U 后缀走 UTF-16 码元数（`あ` = 1）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, PrintKind, ProgramBuilder, Site, StepOutcome,
    VarRef, NO_EXPR, OP_PRINTV, OP_RETURN, OP_STRLEN_FORM,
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

fn build_main<F: FnOnce(&mut ProgramBuilder)>(fill: F) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    fill(&mut b);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
}

fn run(img: FlatImage) -> (KernelExec, Result<StepOutcome, CallError>) {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0);
    (exec, out)
}

fn printed(exec: &mut KernelExec) -> String {
    exec.console_delta(0)
        .chunks
        .into_iter()
        .filter(|c| c.kind == PrintKind::Text)
        .map(|c| c.text.to_string())
        .collect()
}

#[test]
fn strlenform_cp932_bytes_written_to_result() {
    let img = build_main(|b| {
        let s = b.str_const("あ");
        b.add_stmt(OP_STRLEN_FORM, Site::StrlenForm { expr: s, unicode: false });
        let r = b.var_expr(VarRef::GlobalInt(0));
        b.add_stmt(OP_PRINTV, Site::PrintValue { expr: r, newline: true, wait: false });
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "{out:?}");
    assert_eq!(printed(&mut exec), "2");
}

#[test]
fn strlenformu_utf16_units_written_to_result() {
    let img = build_main(|b| {
        let s = b.str_const("あ");
        b.add_stmt(OP_STRLEN_FORM, Site::StrlenForm { expr: s, unicode: true });
        let r = b.var_expr(VarRef::GlobalInt(0));
        b.add_stmt(OP_PRINTV, Site::PrintValue { expr: r, newline: true, wait: false });
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "{out:?}");
    assert_eq!(printed(&mut exec), "1");
}

#[test]
fn strlenform_empty_is_zero() {
    let img = build_main(|b| {
        let s = b.str_const("");
        b.add_stmt(OP_STRLEN_FORM, Site::StrlenForm { expr: s, unicode: false });
        let r = b.var_expr(VarRef::GlobalInt(0));
        b.add_stmt(OP_PRINTV, Site::PrintValue { expr: r, newline: true, wait: false });
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "{out:?}");
    assert_eq!(printed(&mut exec), "0");
}
