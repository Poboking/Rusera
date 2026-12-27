//! [W25-L1] REF 实参为调用者特殊局部数组 `LOCALS`/`LOCAL` 时的帧级别名绑定。
//!
//! 现象（两 golden step45 新阻塞）：`Exec/InvalidOperand: 无法引用未定义的变量 LOCALS`，
//! 栈在 `call.rs::bind_ref_param` 第 3 步 `named_user_var("LOCALS", caller.fn_id)` 返回
//! Missing——`LOCALS`/`LOCAL` 是函数特殊局部数组（C# `VariableCode.LOCAL/LOCALS`），
//! 不在派生的用户命名变量表里。
//!
//! 锚：
//! - C# 1.824 `IdentifierDictionary.cs:448-472`（LOCAL/LOCALS 经 `localvarTokenDic` 解析为
//!   当前函数的 `LocalVariableToken`）、`VariableLocal.cs:44-51`（按 `LocalLength`/`LocalsLength` 定长）。
//! - C# 4.981 `Process.CalledFunction.cs:57-99`（REF 数组实参 `Identifier.GetArray()` 整数组取引用）。
//! - Kotlin `ProcessRuntime.kt:4617-4649`（`resolveRefSource`：用户私有变量 → 局部数组
//!   `refBindTarget` → 系统数组；局部按调用方函数取实例）。
//!
//! 修复：`bind_ref_param` 在用户命名表 Missing 后补 `special_local_ref_var`，按调用者帧
//! `str_base/str_len`（LOCALS）或 `int_base/int_len`（LOCAL）合成 NamedVar，复用既有
//! 形状校验与 `resolve_ref_target` 别名穿透；不放宽为吞错/空引用。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallArgSpec, CallError, ExecConfig, FuncMeta, KernelExec, NamedVar, NamedVarLookup,
    NamedVarTable, ParamSlot, ParamTarget, ProgramBuilder, Site, StepOutcome, VarRef, YieldKind,
    EXPR_ADD, EXPR_AND, EXPR_EQ, EXPR_REF_ARG, OP_ASSIGN, OP_CALL_TYPED, OP_RETURN, VAR_LOCAL_INT,
    VAR_LOCAL_STR,
};
use rusera_vm_types::ErbError;

fn err_text(e: &CallError) -> String {
    match e.erb() {
        Some(ErbError::Exec { message, .. }) => message.to_string(),
        Some(other) => other.display_text(),
        None => format!("{e:?}"),
    }
}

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

fn named(kind: u8, base: u32, len: u32, rank: u8, dims: [u32; 3], is_str: bool) -> NamedVar {
    NamedVar { kind, base, len, rank, dims, is_str }
}

fn ref_param(base: u32, is_str: bool) -> ParamSlot {
    ParamSlot {
        target: ParamTarget::Var(if is_str {
            VarRef::LocalStr(base)
        } else {
            VarRef::LocalInt(base)
        }),
        is_str,
        is_ref: true,
        ref_scalar: false,
    }
}

fn return_int(out: &StepOutcome) -> i64 {
    match out.kind {
        YieldKind::Returned { has_value: true, int, .. } => int,
        ref k => panic!("expected Returned(int), got {k:?}"),
    }
}

fn emit_ref_call(b: &mut ProgramBuilder, callee: u32, name: &str, dst: u32) {
    let sid = b.push_string(name);
    let expr = b.add_expr(EXPR_REF_ARG, sid, 0);
    let spec = b.add_call_arg_spec(CallArgSpec { expr, present: true });
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped { callee, spec_start: spec, spec_len: 1, dst, ret_str: false },
    );
}

/// 测试 1：`LOCALS`（调用者局部串数组）作 REF 实参，callee 读穿透 + 写穿透回调用者帧。
#[test]
fn locals_str_ref_reads_and_writes_through_caller_local_array() {
    let mut b = ProgramBuilder::new();

    // MAIN (fn0)：LOCALS[0]="A"、LOCALS[1]="B"；CALL CALLEE(LOCALS)；
    // 返回 LOCALS[0]=="Y" && LOCALS[1]=="X" && LOCALS[2]=="A"。
    let main_entry = b.stmt_count();
    let a = b.str_const("A");
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalStr(0), expr: a });
    let bconst = b.str_const("B");
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalStr(1), expr: bconst });
    emit_ref_call(&mut b, 1, "LOCALS", 4);
    let e0 = b.var_expr(VarRef::LocalStr(0));
    let y_main = b.str_const("Y");
    let chk0 = b.binary(EXPR_EQ, e0, y_main);
    let e1 = b.var_expr(VarRef::LocalStr(1));
    let x_main = b.str_const("X");
    let chk1 = b.binary(EXPR_EQ, e1, x_main);
    let e2 = b.var_expr(VarRef::LocalStr(2));
    let chk2 = b.binary(EXPR_EQ, e2, a);
    let and01 = b.binary(EXPR_AND, chk0, chk1);
    let all = b.binary(EXPR_AND, and01, chk2);
    b.add_stmt(OP_RETURN, Site::Return { expr: all });
    let main_end = b.stmt_count();

    // CALLEE (fn1)：R[2]=R[0]（读穿透）；R[0]="Y"、R[1]="X"（写穿透）；return 0。
    let callee_entry = b.stmt_count();
    let r0 = b.var_expr(VarRef::LocalStr(0));
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalStr(2), expr: r0 });
    let y_callee = b.str_const("Y");
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalStr(0), expr: y_callee });
    let x_callee = b.str_const("X");
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalStr(1), expr: x_callee });
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });
    let callee_end = b.stmt_count();

    let mut m_main = meta("MAIN", main_entry, main_end);
    m_main.local_int = 6; // dst=4 为调用返回值落点（ret_str=false 走 INT 槽）
    m_main.local_str = 4;
    let mut m_callee = meta("CALLEE", callee_entry, callee_end);
    m_callee.local_str = 4;
    b.add_func(m_main);
    b.add_func(m_callee);
    b.set_func_params(1, vec![ref_param(0, true)]);
    b.set_func_param_defaults(1, vec![None]);

    // 只登记 callee 形参 R；故意不登记 fn0 的 "LOCALS"，强制走 special_local_ref_var。
    let mut t = NamedVarTable::new(0, 0, 0);
    t.insert_private(1, "R", NamedVarLookup::Found(named(VAR_LOCAL_STR, 0, 4, 1, [4, 0, 0], true)));
    b.set_named_vars(t);

    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let out = exec
        .call_function("MAIN", 1000, 0)
        .unwrap_or_else(|e| panic!("LOCALS REF bind error: {}", err_text(&e)));
    assert_eq!(return_int(&out), 1, "LOCALS REF 应读穿透并写回调用者局部串数组");
}

/// 测试 2：`LOCAL`（调用者局部 INT 数组）作 REF 实参，callee 读当前值 + 写穿透。
#[test]
fn local_int_ref_reads_and_writes_through_caller_local_array() {
    let mut b = ProgramBuilder::new();

    // MAIN (fn0)：LOCAL[0]=10、LOCAL[1]=20；CALL CALLEE(LOCAL)；
    // 返回 LOCAL[0]==77 && LOCAL[1]==15。
    let main_entry = b.stmt_count();
    let c10 = b.int_const(10);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalInt(0), expr: c10 });
    let c20 = b.int_const(20);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalInt(1), expr: c20 });
    emit_ref_call(&mut b, 1, "LOCAL", 4);
    let e0 = b.var_expr(VarRef::LocalInt(0));
    let k77_main = b.int_const(77);
    let chk0 = b.binary(EXPR_EQ, e0, k77_main);
    let e1 = b.var_expr(VarRef::LocalInt(1));
    let k15 = b.int_const(15);
    let chk1 = b.binary(EXPR_EQ, e1, k15);
    let all = b.binary(EXPR_AND, chk0, chk1);
    b.add_stmt(OP_RETURN, Site::Return { expr: all });
    let main_end = b.stmt_count();

    // CALLEE (fn1)：R[1]=R[0]+5；R[0]=77；return 0。
    let callee_entry = b.stmt_count();
    let r0 = b.var_expr(VarRef::LocalInt(0));
    let five = b.int_const(5);
    let sum = b.binary(EXPR_ADD, r0, five);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalInt(1), expr: sum });
    let k77_callee = b.int_const(77);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalInt(0), expr: k77_callee });
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });
    let callee_end = b.stmt_count();

    let mut m_main = meta("MAIN", main_entry, main_end);
    m_main.local_int = 6; // dst=4 为调用返回值落点；本测用到槽 0/1
    let mut m_callee = meta("CALLEE", callee_entry, callee_end);
    m_callee.local_int = 4;
    b.add_func(m_main);
    b.add_func(m_callee);
    b.set_func_params(1, vec![ref_param(0, false)]);
    b.set_func_param_defaults(1, vec![None]);

    let mut t = NamedVarTable::new(0, 0, 0);
    t.insert_private(1, "R", NamedVarLookup::Found(named(VAR_LOCAL_INT, 0, 4, 1, [4, 0, 0], false)));
    b.set_named_vars(t);

    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let out = exec
        .call_function("MAIN", 1000, 0)
        .unwrap_or_else(|e| panic!("LOCAL REF bind error: {}", err_text(&e)));
    assert_eq!(return_int(&out), 1, "LOCAL REF 应读当前值并写回调用者局部 INT 数组");
}
