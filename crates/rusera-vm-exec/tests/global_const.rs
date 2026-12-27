//! 全局 CONST 槽写保护定向单测。
//!
//! 语义锚：
//! - C# `VariableData.cs:602-634`：`ConstantToken` 覆写标量 int/str、数组 int/str、
//!   `PlusValue` 写路径，命中即抛 CodeEE `AssignToConst`；读路径不拦截。
//! - Kotlin `VariableStore.kt:2005`（int `setAll`）/`:2119`（str `setAll`）守卫 `v.spec.isConst`。
//! - 本移植把全局 CONST 区间经 `global_const_slot` 带到 `KernelExec`，写臂（标量 / 批量 /
//!   复合 / VARSET 均收敛到 `write_int_var` / `write_str_var`）fail-closed；读路径不拦截。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome,
    VarRef, NO_EXPR, OP_ASSIGN, OP_RETURN,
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
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    }
}

fn run(img: FlatImage) -> (KernelExec, Result<StepOutcome, CallError>) {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0);
    (exec, out)
}

/// 构造 MAIN 单函数镜像；`stmts` 已在 builder 内追加。
fn finish(mut b: ProgramBuilder) -> FlatImage {
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
}

#[test]
fn const_int_write_rejected() {
    // G0 标记为全局 CONST int；标量赋值 G0 = 5 必须 fail-closed。
    let mut b = ProgramBuilder::new();
    b.globals(2, 1);
    b.set_global_const(vec![(0, 1, false)]);
    let five = b.int_const(5);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: five });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let (_exec, out) = run(finish(b));
    match out {
        Err(CallError::Erb(ErbError::Exec { message, .. })) => {
            let text = String::from_utf16_lossy(message.units());
            assert!(text.contains("read-only"), "文案 = {text}");
        }
        other => panic!("expected ExecEE read-only, got {other:?}"),
    }
}

#[test]
fn const_str_write_rejected() {
    // G0 标记为全局 CONST str；标量赋值 G0 = "x" 必须 fail-closed。
    let mut b = ProgramBuilder::new();
    b.globals(1, 2);
    b.set_global_const(vec![(0, 1, true)]);
    let x = b.str_const("x");
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalStr(0), expr: x });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let (_exec, out) = run(finish(b));
    match out {
        Err(CallError::Erb(ErbError::Exec { message, .. })) => {
            let text = String::from_utf16_lossy(message.units());
            assert!(text.contains("read-only"), "文案 = {text}");
        }
        other => panic!("expected ExecEE read-only, got {other:?}"),
    }
}

#[test]
fn non_const_int_writable() {
    // 未进 CONST 区间的全局 int 标量可写。
    let mut b = ProgramBuilder::new();
    b.globals(2, 1);
    b.set_global_const(vec![(0, 1, false)]);
    let five = b.int_const(5);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(1), expr: five });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let (exec, out) = run(finish(b));
    assert!(out.is_ok(), "non-const 不应报错: {out:?}");
    assert_eq!(exec.global_int(1), Some(5));
}

#[test]
fn const_read_allowed() {
    // 读路径不拦截：CONST G0 初值 42 可读入非 CONST G1。
    let mut b = ProgramBuilder::new();
    b.globals(2, 1);
    b.push_global_int_init(0, 42);
    b.set_global_const(vec![(0, 1, false)]);
    let g0 = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(1), expr: g0 });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let (exec, out) = run(finish(b));
    assert!(out.is_ok(), "CONST 读取不应报错: {out:?}");
    assert_eq!(exec.global_int(1), Some(42));
}
