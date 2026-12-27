//! [W22-L5] SETVAR ref-aware 动态变量写定向用例。
//!
//! 语义锚（蛇版 4.981，复刻目标）：
//! - C# `Creator.Method.cs:610-658` `SetVarMethod`：第 1 参求值为名字串 → 重新解析为
//!   `VariableTerm`（:624-627）；常量 / 非变量 fail-closed（:631-632、:656）；按目标类型
//!   `SetValue`（:633-653）；成功返回 1（:654）。
//! - Kotlin 移植 `VarWriteMethods.kt:66-87`：恰好 2 参；ADR-005 修正类型键——字符串目标
//!   非 Str 报 IsNotStr、整数目标非 Int 报 IsNotInt（:76-85）。
//! 本仓写活槽（与 GETVAR 读路径 `eval_var` 同一寻址），写后同帧可读。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FuncMeta, KernelExec, NamedVar, NamedVarLookup, NamedVarTable,
    ProgramBuilder, Site, StepOutcome, VarRef, YieldKind, OP_ASSIGN, OP_RETURN, VAR_GLOBAL_INT,
    VAR_GLOBAL_STR,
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

fn named(
    kind: u8,
    base: u32,
    len: u32,
    rank: u8,
    dims: [u32; 3],
    is_str: bool,
) -> NamedVarLookup {
    NamedVarLookup::Found(NamedVar {
        kind,
        base,
        len,
        rank,
        dims,
        is_str,
    })
}

fn return_int(out: &StepOutcome) -> i64 {
    match out.kind {
        YieldKind::Returned {
            has_value: true,
            int,
            ..
        } => int,
        ref k => panic!("expected Returned(int), got {k:?}"),
    }
}

fn err_text(e: &CallError) -> String {
    match e.erb() {
        Some(ErbError::Exec { message, .. }) => message.to_string(),
        Some(other) => other.display_text(),
        None => format!("{e:?}"),
    }
}

fn run_main(b: ProgramBuilder) -> (KernelExec, Result<StepOutcome, CallError>) {
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0);
    (exec, out)
}

/// 整数全局变量：SETVAR "GSET", 42 写槽 0，返回 1。
#[test]
fn setvar_global_int_writes_slot_and_returns_one() {
    let mut b = ProgramBuilder::new();
    b.globals(4, 4);
    let name = b.str_const("GSET");
    let val = b.int_const(42);
    let call = b.add_func_call("SETVAR", &[name, val]);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(3), expr: call });
    let ret = b.var_expr(VarRef::GlobalInt(3));
    b.add_stmt(OP_RETURN, Site::Return { expr: ret });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let mut t = NamedVarTable::new(4, 0, 0);
    t.insert_global("GSET", named(VAR_GLOBAL_INT, 0, 2, 1, [2, 0, 0], false));
    b.set_named_vars(t);

    let (exec, out) = run_main(b);
    assert_eq!(return_int(out.as_ref().unwrap()), 1);
    assert_eq!(exec.global_int(0), Some(42));
}

/// 字符串全局变量 + 整数数组下标槽（动态名串用本解析器支持的 `:` 下标形式）。
#[test]
fn setvar_global_str_and_int_array_index() {
    let mut b = ProgramBuilder::new();
    b.globals(8, 8);
    let n1 = b.str_const("SSET");
    let v1 = b.str_const("hello");
    let c1 = b.add_func_call("SETVAR", &[n1, v1]);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(4), expr: c1 });

    let n2 = b.str_const("GARR:2");
    let v2 = b.int_const(7);
    let c2 = b.add_func_call("SETVAR", &[n2, v2]);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(5), expr: c2 });

    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let mut t = NamedVarTable::new(8, 0, 0);
    t.insert_global("SSET", named(VAR_GLOBAL_STR, 0, 4, 1, [4, 0, 0], true));
    t.insert_global("GARR", named(VAR_GLOBAL_INT, 0, 8, 1, [8, 0, 0], false));
    b.set_named_vars(t);

    let (exec, out) = run_main(b);
    assert!(out.is_ok(), "SETVAR str/array must succeed: {:?}", out.as_ref().err());
    assert_eq!(
        exec.global_str(0).map(|s| String::from_utf16_lossy(s.units())),
        Some("hello".to_string())
    );
    assert_eq!(exec.global_int(2), Some(7));
    assert_eq!(exec.global_int(4), Some(1), "SETVAR returns 1");
    assert_eq!(exec.global_int(5), Some(1));
}

/// 错误路径 fail-closed：类型键按 ADR-005 取目标真确键；未知变量 / 非变量项不吞错。
#[test]
fn setvar_type_mismatch_unknown_and_non_variable_fail_closed() {
    enum Val {
        Int(i64),
        Str(&'static str),
    }
    fn run_one(name_lit: &str, val: Val) -> String {
        let mut b = ProgramBuilder::new();
        b.globals(8, 8);
        let v = match val {
            Val::Int(i) => b.int_const(i),
            Val::Str(s) => b.str_const(s),
        };
        let n = b.str_const(name_lit);
        let call = b.add_func_call("SETVAR", &[n, v]);
        b.add_stmt(OP_RETURN, Site::Return { expr: call });
        let end = b.stmt_count();
        b.add_func(meta("MAIN", 0, end));
        let mut t = NamedVarTable::new(8, 0, 0);
        t.insert_global("GSET", named(VAR_GLOBAL_INT, 0, 4, 1, [4, 0, 0], false));
        t.insert_global("SSET", named(VAR_GLOBAL_STR, 0, 4, 1, [4, 0, 0], true));
        b.set_named_vars(t);
        let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
        let err = exec
            .call_function("MAIN", 100_000, 0)
            .expect_err("SETVAR error path must fault");
        err_text(&err)
    }

    // 整数目标收到字符串 → IsNotInt（ADR-005 修正官方反键）。
    let msg = run_one("GSET", Val::Str("bad"));
    assert!(msg.contains("不是整型"), "expected IsNotInt, got: {msg}");

    // 字符串目标收到整数 → IsNotStr。
    let msg = run_one("SSET", Val::Int(5));
    assert!(msg.contains("不是字符串型"), "expected IsNotStr, got: {msg}");

    // 未知变量名：解析失败 CodeEE，不静默成功。
    let msg = run_one("NO_SUCH_VAR", Val::Int(1));
    assert!(msg.contains("SETVAR"), "unknown name must surface SETVAR error: {msg}");

    // 非变量表达式（C# :656 非 VariableTerm → IsNotVar）。
    let msg = run_one("1+2", Val::Int(1));
    assert!(msg.contains("不是变量"), "non-variable target must fail closed: {msg}");
}
