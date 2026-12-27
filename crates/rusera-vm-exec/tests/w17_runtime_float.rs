//! W17-L4 用户 FLOAT 表达式通道（exec 运行期合成端到端）：
//! 独立 Real 全局桶（不新增 `VarRef` 变体，避免 L1 `call.rs` 穷尽匹配）：
//! - `source.rs`：`EXPR_GLOBAL_REAL` 读槽 + `FlatImage/ProgramBuilder` Real 槽与初值；
//! - `vm.rs`：`KernelExec.globals_real` 存储、`read/write_global_real` 分派；
//! - `expr.rs`：`EXPR_GLOBAL_REAL` → `Value::Real`，浮点 `EXPR_ADD`，Real→INT 赋值向零截断。
//!
//! 程序：`#DIMF` 语义的 Real 全局槽初值 2.5 → 读槽 + 0.5 = 3.0 → 截断赋给 INT 全局并 RETURN 3。
//! 锚：契约 §3.3；C# `Expr.cs` 浮点运算 / `(long)fValue` 截断；Kotlin `VariableStore` Real 槽。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    ExecConfig, FuncMeta, KernelExec, OP_ASSIGN, OP_RETURN, ProgramBuilder, Site, VarRef, YieldKind,
    EXPR_ADD, EXPR_GLOBAL_REAL,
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

fn returned_int(out: &rusera_vm_exec::StepOutcome) -> i64 {
    match out.kind {
        YieldKind::Returned { has_value: true, int, .. } => int,
        ref k => panic!("expected Returned, got {k:?}"),
    }
}

#[test]
fn w17_float_global_read_add_truncate_to_int_return() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0); // 一个 INT 全局（截断落点 G0）
    b.globals_real(1); // 一个 REAL 全局槽
    b.push_global_real_init(0, 2.5); // 等价 `#DIMF F = 2.5`

    let entry = b.stmt_count();
    let read_real = b.add_expr(EXPR_GLOBAL_REAL, 0, 0); // rec.a = Real 槽 0
    let half = b.float_const(0.5);
    let sum = b.binary(EXPR_ADD, read_real, half); // 2.5 + 0.5 = 3.0

    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: sum });
    let g0 = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g0 });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", entry, end));

    let img = b.finish().expect("valid float image");
    let mut exec = KernelExec::new(img, ExecConfig::default());

    // 初值装载到 Real 桶。
    assert_eq!(exec.global_real(0), Some(2.5));

    let out = exec.call_function("MAIN", 10_000, 0).expect("float channel runs");
    assert_eq!(returned_int(&out), 3, "3.0 截断为 INT 3 并返回");

    // 只读表达式不写 Real 槽，初值保持。
    assert_eq!(exec.global_real(0), Some(2.5));
}

#[test]
fn w17_real_to_int_assignment_uses_double_to_long_for_nan_and_out_of_range() {
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 1.0e30, -1.0e30] {
        let mut b = ProgramBuilder::new();
        b.globals(1, 0);
        let real = b.float_const(value);
        b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: real });
        let g0 = b.var_expr(VarRef::GlobalInt(0));
        b.add_stmt(OP_RETURN, Site::Return { expr: g0 });
        let end = b.stmt_count();
        b.add_func(meta("MAIN", 0, end));
        let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
        let out = exec.call_function("MAIN", 100, 0).expect("assignment runs");
        assert_eq!(returned_int(&out), i64::MIN, "value={value:?}");
        assert_eq!(exec.global_int(0), Some(i64::MIN), "value={value:?}");
    }
}

#[test]
fn w17_float_global_write_and_bounds() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    b.globals_real(1);
    let entry = b.stmt_count();
    let zero = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", entry, end));
    let img = b.finish().expect("valid image");
    let mut exec = KernelExec::new(img, ExecConfig::default());

    exec.write_global_real(0, 7.25).expect("in-range write");
    assert_eq!(exec.global_real(0), Some(7.25));

    let err = exec.write_global_real(99, 1.0);
    assert!(err.is_err(), "越界 Real 槽写必须报错（fail-closed）");
    assert_eq!(exec.global_real(99), None);
}
