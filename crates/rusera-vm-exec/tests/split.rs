//! SPLIT 字符串拆分定向单测。
//!
//! 锚：C# `Process.cs:1561-1574`、`SpSplitArgument.cs:7-23`；Kotlin
//! `StatementExecutor.kt:2471-2491`（`execSplitFlat`）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site, SplitRec,
    VarRef, NO_EXPR, OP_RETURN, OP_SPLIT,
};
use rusera_vm_types::ErbStr;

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

/// 构造一条 SPLIT 语句：`target` 串按 `sep` 拆分，写入全局 STR 槽（cap 条），计数写全局 INT(1)。
fn build_split(target: &str, sep: &str, cap: u32) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(2, cap);
    let t = b.str_const(target);
    let s = b.str_const(sep);
    let dst = VarRef::GlobalStr(0);
    let num = VarRef::GlobalInt(1);
    let rec = SplitRec {
        target: t,
        split: s,
        num_kind: num.kind(),
        num_index: num.index(),
        dst_kind: dst.kind(),
        dst_index: dst.index(),
        cap,
    };
    let rec_id = b.add_split_rec(rec);
    b.add_stmt(OP_SPLIT, Site::Split { rec: rec_id });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
}

fn run(img: FlatImage) -> (KernelExec, Result<(), CallError>) {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0);
    (exec, out.map(|_| ()))
}

#[test]
fn basic_comma_split_keeps_three_parts() {
    let (exec, out) = run(build_split("a,b,c", ",", 3));
    assert!(out.is_ok(), "SPLIT 不应报错: {out:?}");
    assert_eq!(exec.global_int(1), Some(3));
    assert_eq!(exec.global_str(0), Some(ErbStr::from_str("a")));
    assert_eq!(exec.global_str(1), Some(ErbStr::from_str("b")));
    assert_eq!(exec.global_str(2), Some(ErbStr::from_str("c")));
}

#[test]
fn consecutive_separator_keeps_empty_part() {
    let (exec, out) = run(build_split("a,,b", ",", 3));
    assert!(out.is_ok(), "SPLIT 不应报错: {out:?}");
    assert_eq!(exec.global_int(1), Some(3));
    assert_eq!(exec.global_str(0), Some(ErbStr::from_str("a")));
    assert_eq!(exec.global_str(1), Some(ErbStr::from_str("")));
    assert_eq!(exec.global_str(2), Some(ErbStr::from_str("b")));
}

#[test]
fn trailing_separator_keeps_trailing_empty() {
    let (exec, out) = run(build_split("a,b,", ",", 3));
    assert!(out.is_ok(), "SPLIT 不应报错: {out:?}");
    assert_eq!(exec.global_int(1), Some(3));
    assert_eq!(exec.global_str(0), Some(ErbStr::from_str("a")));
    assert_eq!(exec.global_str(1), Some(ErbStr::from_str("b")));
    assert_eq!(exec.global_str(2), Some(ErbStr::from_str("")));
}

#[test]
fn empty_separator_yields_single_target() {
    let (exec, out) = run(build_split("abc", "", 3));
    assert!(out.is_ok(), "SPLIT 不应报错: {out:?}");
    // Kotlin `:2479` 特例：分隔符为空 → 单元素 [target]，不抛 .NET 空分隔符异常。
    assert_eq!(exec.global_int(1), Some(1));
    assert_eq!(exec.global_str(0), Some(ErbStr::from_str("abc")));
}

#[test]
fn parts_over_cap_are_truncated_but_num_full() {
    let (exec, out) = run(build_split("a,b,c", ",", 2));
    assert!(out.is_ok(), "SPLIT 不应报错: {out:?}");
    // Num 记完整拆分条数（截断前）；超 cap 的部分不写。
    assert_eq!(exec.global_int(1), Some(3));
    assert_eq!(exec.global_str(0), Some(ErbStr::from_str("a")));
    assert_eq!(exec.global_str(1), Some(ErbStr::from_str("b")));
}

#[test]
fn empty_target_yields_single_empty_part() {
    let (exec, out) = run(build_split("", ",", 3));
    assert!(out.is_ok(), "SPLIT 不应报错: {out:?}");
    assert_eq!(exec.global_int(1), Some(1));
    assert_eq!(exec.global_str(0), Some(ErbStr::from_str("")));
}

#[test]
fn split_missing_system_string_array_reports_error_instead_of_silent_success() {
    let mut b = ProgramBuilder::new();
    let t = b.str_const("a,b");
    let s = b.str_const(",");
    let zero = b.int_const(0);
    let sys_rec = b.add_sys_ref("MISSING_RESULTS", &[zero]);
    let dst = VarRef::SysStr(sys_rec);
    let rec = SplitRec {
        target: t,
        split: s,
        num_kind: 0xFF,
        num_index: 0,
        dst_kind: dst.kind(),
        dst_index: dst.index(),
        cap: u32::MAX,
    };
    let rec_id = b.add_split_rec(rec);
    b.add_stmt(OP_SPLIT, Site::Split { rec: rec_id });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let err = exec.call_function("MAIN", 100, 0).expect_err("missing target must fail");
    let text = err.erb().map(|e| e.display_text().to_string()).unwrap_or_default();
    assert!(text.contains("unknown system variable"), "got: {text}");
}
