//! [W21-L5] REF 真语义定向用例。
//!
//! 裁决锚（蛇版 4.981，与 1.824 同形）：
//! - 函数体无实参、无 `REF X = Y` 绑定的 `#DIM REF`/`#DIMS REF` 是未绑定 ReferenceToken：
//!   读/写均抛 EmptyRefVar（`VariableToken.cs:3635-3656` STR、`:3501-3502` INT、`:3580-3581` FLOAT；
//!   `ReferenceToken.cs:91-114` ScopeIn 置 array=null）。
//! - formal REF 形参仍走 W19 `ref_aliases` 帧级别名：经 REF 写回实参数组元素对调用方可见；
//!   跨嵌套调用别名不串帧。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallArgSpec, CallError, ExecConfig, FuncMeta, KernelExec, NamedVar, NamedVarLookup,
    NamedVarTable, ParamSlot, ParamTarget, ProgramBuilder, Site, StepOutcome, VarRef, YieldKind,
    EXPR_EQ, EXPR_REF_ARG, OP_ASSIGN, OP_CALL_TYPED, OP_RETURN, VAR_LOCAL_INT,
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

fn named(kind: u8, base: u32, len: u32, rank: u8, dims: [u32; 3]) -> NamedVarLookup {
    NamedVarLookup::Found(NamedVar {
        kind,
        base,
        len,
        rank,
        dims,
        is_str: false,
    })
}

fn ref_param(base: u32) -> ParamSlot {
    ParamSlot {
        target: ParamTarget::Var(VarRef::LocalInt(base)),
        is_str: false,
        is_ref: true, ref_scalar: false,
    }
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

fn emit_ref_call(b: &mut ProgramBuilder, callee: u32, name: &str, dst: u32) {
    let sid = b.push_string(name);
    let expr = b.add_expr(EXPR_REF_ARG, sid, 0);
    let spec = b.add_call_arg_spec(CallArgSpec {
        expr,
        present: true,
    });
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee,
            spec_start: spec,
            spec_len: 1,
            dst,
            ret_str: false,
        },
    );
}

/// 未绑定函数体 REF 的**读**：EXPR_UNBOUND_REF 求值即 EmptyRefVar 故障。
#[test]
fn unbound_body_ref_read_raises_empty_ref() {
    let mut b = ProgramBuilder::new();
    let e = b.var_expr(VarRef::UnboundRef);
    b.add_stmt(OP_RETURN, Site::Return { expr: e });
    b.add_func(meta("MAIN", 0, 1));
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let err = exec
        .call_function("MAIN", 1000, 0)
        .expect_err("unbound REF read must fault");
    let msg = err_text(&err);
    assert!(msg.contains("EmptyRefVar"), "unexpected message: {msg}");
}

/// 未绑定函数体 REF 的**写**：OP_ASSIGN 目标为 UnboundRef 即 EmptyRefVar 故障（不分配槽）。
#[test]
fn unbound_body_ref_write_raises_empty_ref() {
    let mut b = ProgramBuilder::new();
    let c = b.int_const(1);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::UnboundRef,
            expr: c,
        },
    );
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });
    b.add_func(meta("MAIN", 0, 2));
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let err = exec
        .call_function("MAIN", 1000, 0)
        .expect_err("unbound REF write must fault");
    let msg = err_text(&err);
    assert!(msg.contains("EmptyRefVar"), "unexpected message: {msg}");
}

/// formal REF 形参经别名写回实参数组元素：CALLEE(R=REF X) 写 R[0]=77，调用方 X[0] 可见。
#[test]
fn formal_ref_array_element_writeback_visible() {
    let mut b = ProgramBuilder::new();
    let c10 = b.int_const(10);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::LocalInt(0),
            expr: c10,
        },
    );
    emit_ref_call(&mut b, 1, "X", 4);
    let x0 = b.var_expr(VarRef::LocalInt(0));
    let k77 = b.int_const(77);
    let chk = b.binary(EXPR_EQ, x0, k77);
    b.add_stmt(OP_RETURN, Site::Return { expr: chk });

    let k77b = b.int_const(77);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::LocalInt(0),
            expr: k77b,
        },
    );
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });

    let mut m_main = meta("MAIN", 0, 3);
    m_main.local_int = 6;
    let mut m_callee = meta("CALLEE", 3, 5);
    m_callee.local_int = 4;
    b.add_func(m_main);
    b.add_func(m_callee);
    b.set_func_params(1, vec![ref_param(0)]);
    b.set_func_param_defaults(1, vec![None]);
    let mut t = NamedVarTable::new(0, 0, 0);
    t.insert_private(0, "X", named(VAR_LOCAL_INT, 0, 2, 1, [2, 0, 0]));
    t.insert_private(1, "R", named(VAR_LOCAL_INT, 0, 2, 1, [2, 0, 0]));
    b.set_named_vars(t);

    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let out = exec.call_function("MAIN", 1000, 0).expect("formal ref writeback");
    assert_eq!(return_int(&out), 1, "经 REF 写回实参数组元素应对调用方可见");
}

/// 跨嵌套调用别名链正确：MAIN.X → OUTER.R(REF X) → INNER.R2(REF 转发 OUTER.R)，
/// INNER 写 R2[0]=99 必须沿别名链穿透回 MAIN.X[0]（`resolve_ref_target` 对 REF 实参
/// 再走 `ref_alias_for`，call.rs:532-535）。
#[test]
fn formal_ref_nested_alias_chain_stays_correct() {
    let mut b = ProgramBuilder::new();
    let c7 = b.int_const(7);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::LocalInt(0),
            expr: c7,
        },
    );
    emit_ref_call(&mut b, 1, "X", 4);
    let x0 = b.var_expr(VarRef::LocalInt(0));
    let k99 = b.int_const(99);
    let chk = b.binary(EXPR_EQ, x0, k99);
    b.add_stmt(OP_RETURN, Site::Return { expr: chk });

    // OUTER: 把自己的 REF 形参 R 原样转发给 INNER（别名穿透，不复制值）。
    emit_ref_call(&mut b, 2, "R", 12);
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });

    // INNER: R2[0]=99; return 0。
    let k99b = b.int_const(99);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::LocalInt(0),
            expr: k99b,
        },
    );
    let z2 = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z2 });

    let mut m_main = meta("MAIN", 0, 3);
    m_main.local_int = 6;
    let mut m_outer = meta("OUTER", 3, 5);
    m_outer.local_int = 16;
    let mut m_inner = meta("INNER", 5, 7);
    m_inner.local_int = 8;
    b.add_func(m_main);
    b.add_func(m_outer);
    b.add_func(m_inner);
    b.set_func_params(1, vec![ref_param(0)]);
    b.set_func_param_defaults(1, vec![None]);
    b.set_func_params(2, vec![ref_param(0)]);
    b.set_func_param_defaults(2, vec![None]);
    let mut t = NamedVarTable::new(0, 0, 0);
    t.insert_private(0, "X", named(VAR_LOCAL_INT, 0, 2, 1, [2, 0, 0]));
    t.insert_private(1, "R", named(VAR_LOCAL_INT, 0, 2, 1, [2, 0, 0]));
    t.insert_private(2, "RI", named(VAR_LOCAL_INT, 0, 2, 1, [2, 0, 0]));
    b.set_named_vars(t);

    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let out = exec.call_function("MAIN", 1000, 0).expect("nested ref chain");
    assert_eq!(return_int(&out), 1, "跨嵌套 REF 别名写回应穿透到最外层实参 X[0]");
}
