//! W15-B PRINTDATA 家族 exec 侧定向单测：
//! - 单条 DATA 成组，PRINTDATA 随机选组（单组必中）逐行发射；
//! - DATALIST..ENDLIST 多行组：行间换行 + L 后缀尾换行；
//! - 空数据表 PRINTDATA 直接前进、不输出（C# FunctionIdentifier.cs:283-287）；
//! - 可选 dest 把选中组下标写回整型变量（C# FunctionIdentifier.cs:296-299）。
//!
//! 锚：C# `FunctionIdentifier.cs:270-319`；Kotlin `StatementExecutor.kt:1833-1892`。
#![forbid(unsafe_code)]

use rusera_vm_types::{ErbError, ExecErrorKind};
use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FlatStmtSource, FuncMeta, KernelExec, PrintKind, ProgramBuilder, Site, StepOutcome,
    VarRef, NO_EXPR, OP_DATA, OP_DATALIST, OP_PRINTV, OP_PRINT_DATA, OP_RETURN,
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

fn printdata(newline: bool, wait: bool, dest: Option<VarRef>) -> Site {
    Site::PrintData { dest, newline, wait, is_d: false, is_k: false }
}

#[test]
fn printdata_single_data_line_emits_text() {
    let img = build_main(|b| {
        let s = b.str_const("hello");
        b.add_stmt(OP_DATA, Site::Data { expr: s });
        b.add_stmt(OP_PRINT_DATA, printdata(false, false, None));
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert_eq!(printed(&mut exec), "hello");
}

#[test]
fn printdata_datalist_multiline_inter_and_trailing_newline() {
    let img = build_main(|b| {
        b.add_stmt(OP_DATALIST, Site::DataList);
        let a = b.str_const("A");
        b.add_stmt(OP_DATA, Site::Data { expr: a });
        let bb = b.str_const("B");
        b.add_stmt(OP_DATA, Site::Data { expr: bb });
        b.add_stmt(OP_DATALIST, Site::EndList);
        // L 后缀：整组后补尾换行；组内两行之间也插换行。
        b.add_stmt(OP_PRINT_DATA, printdata(true, false, None));
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert_eq!(printed(&mut exec), "A\nB\n");
}

#[test]
fn printdata_empty_table_emits_nothing_and_advances() {
    let img = build_main(|b| {
        b.add_stmt(OP_PRINT_DATA, printdata(false, false, None));
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert_eq!(printed(&mut exec), "");
}

#[test]
fn printdata_writes_selected_index_to_dest() {
    let img = build_main(|b| {
        let s = b.str_const("x");
        b.add_stmt(OP_DATA, Site::Data { expr: s });
        b.add_stmt(OP_PRINT_DATA, printdata(false, false, Some(VarRef::GlobalInt(0))));
        let r = b.var_expr(VarRef::GlobalInt(0));
        b.add_stmt(OP_PRINTV, Site::PrintValue { expr: r, newline: true, wait: false });
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    // 单组选中下标恒为 0；PRINTDATA 先发射 "x"，随后 PRINTV 打印 "0"（PRINTV 换行不产 Text 块）。
    assert_eq!(printed(&mut exec), "x0");
}

#[test]
fn printdata_plain_site_roundtrips_through_encode_decode() {
    let mut b = ProgramBuilder::new();
    b.globals(3, 0);
    let s = b.str_const("rt");
    b.add_stmt(OP_DATA, Site::Data { expr: s });
    b.add_stmt(
        OP_PRINT_DATA,
        Site::PrintData {
            dest: Some(VarRef::GlobalInt(2)),
            newline: true,
            wait: false,
            is_d: false,
            is_k: false,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let bytes = b.encode().expect("encode");
    let decoded = ProgramBuilder::decode(&bytes).expect("decode");
    let (mut exec, out) = run(decoded);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert_eq!(printed(&mut exec), "rt\n");
}

#[test]
fn printdata_dk_suffixes_roundtrip_and_fail_explicitly_until_ports_exist() {
    let mut b = ProgramBuilder::new();
    b.globals(3, 0);
    let s = b.str_const("rt");
    b.add_stmt(OP_DATA, Site::Data { expr: s });
    let site = Site::PrintData {
        dest: Some(VarRef::GlobalInt(2)), newline: true, wait: false, is_d: true, is_k: true,
    };
    b.add_stmt(OP_PRINT_DATA, site.clone());
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let decoded = ProgramBuilder::decode(&b.encode().expect("encode")).expect("decode");
    assert_eq!(decoded.site(1), site, "D/K flags must survive ERIM roundtrip");
    let (mut exec, out) = run(decoded);
    assert!(matches!(out, Err(CallError::Erb(ErbError::Exec { kind: ExecErrorKind::UnsupportedStatement, .. }))), "{out:?}");
    assert!(!printed(&mut exec).contains("rt"));
    assert_eq!(exec.global_int(2), Some(0), "reject before writing dest");
}
