//! W19-L3 P0-6④ 定向单测（exec 侧）：`_CALL` 命名/系统形参绑定与数组形参 dims。
//!
//! 覆盖真实语料里的系统形参族（m1 top200 清单）：
//! 1. `LOCAL` 形参（PT01 等 14 调用点）→ 被调帧 `LocalInt(n)` 槽按位绑定。
//! 2. `LOCALS` 形参（PFSCALE / SETCOLORTAG 等）→ 被调帧 `LocalStr(n)` 槽绑定。
//! 3. `RESULT` 形参（SETCOLORSCORE）→ 共享 `GlobalInt(0)` 系统结果槽绑定。
//! 4. REF 数组形参 dims `[0,0]`（SYUGOS_GETDATA/COST 等 rank2 动态数组）→
//!    运行期按动态 REF 别名绑定到实参数组，写穿透。
//!
//! 语义锚：
//! - Kotlin `core-vm/.../proc/ProcessRuntime.kt:3861-3904`（writeSystemParam：
//!   LOCAL/LOCALS/RESULT/TARGET/PLAYER 系统形参写对应作用域槽）、`:3701-3859`（bindCallArgs）。
//! - C# `reference/emuera-cs/MinorShift.Emuera.GameProc.Function/Process.CalledFunction.cs`
//!   （系统形参 UserDefinedFunctionArgument 绑定）。
//! - exec 绑定实现：`rusera-vm-exec/src/call.rs` `bind_private_param` / `bind_ref_param`。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallArgSpec, ExecConfig, FuncMeta, KernelExec, NamedVar, NamedVarLookup, NamedVarTable,
    ParamSlot, ParamTarget, ProgramBuilder, Site, StepOutcome, VarRef, YieldKind, EXPR_EQ,
    EXPR_REF_ARG, OP_ASSIGN, OP_CALL_TYPED, OP_RETURN, VAR_LOCAL_INT,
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

fn int_spec(b: &mut ProgramBuilder, value: i64) -> u32 {
    let expr = b.int_const(value);
    b.add_call_arg_spec(CallArgSpec {
        expr,
        present: true,
    })
}

fn str_spec(b: &mut ProgramBuilder, value: &str) -> u32 {
    let expr = b.str_const(value);
    b.add_call_arg_spec(CallArgSpec {
        expr,
        present: true,
    })
}

fn call_typed(b: &mut ProgramBuilder, callee: u32, spec_start: u32, spec_len: u16, dst: u32) {
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee,
            spec_start,
            spec_len,
            dst,
            ret_str: false,
        },
    );
}

/// 1. LOCAL 系统形参：实参 123 绑定到 CALLEE 的 LocalInt(0)，CALLEE 原样返回。
#[test]
fn local_system_param_binds_to_callee_local_int() {
    let mut b = ProgramBuilder::new();
    let spec = int_spec(&mut b, 123);
    call_typed(&mut b, 1, spec, 1, 0);
    let main_ret = b.var_expr(VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: main_ret });
    // CALLEE：return LOCAL:0（形参槽 LocalInt(0)）。
    let local0 = b.var_expr(VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: local0 });

    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 1;
    let mut m_callee = meta("CALLEE", 2, 3);
    m_callee.local_int = 1;
    b.add_func(m_main);
    b.add_func(m_callee);
    b.set_func_params(
        1,
        vec![ParamSlot {
            target: ParamTarget::Var(VarRef::LocalInt(0)),
            is_str: false,
            is_ref: false, ref_scalar: false,
        }],
    );
    b.set_func_param_defaults(1, vec![None]);

    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("LOCAL bind");
    assert_eq!(return_int(&out), 123, "LOCAL 形参应把实参绑定进被调 LocalInt(0)");
    assert_eq!(exec.stats().calls, 2);
}

/// 2. LOCALS 系统形参：字符串实参绑定到 CALLEE LocalStr(0)，CALLEE 比较后返回 1。
#[test]
fn locals_system_param_binds_to_callee_local_str() {
    let mut b = ProgramBuilder::new();
    let spec = str_spec(&mut b, "hello");
    call_typed(&mut b, 1, spec, 1, 0);
    let main_ret = b.var_expr(VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: main_ret });
    // CALLEE：return (LOCALS:0 == "hello")。
    let got = b.var_expr(VarRef::LocalStr(0));
    let want = b.str_const("hello");
    let eq = b.binary(EXPR_EQ, got, want);
    b.add_stmt(OP_RETURN, Site::Return { expr: eq });

    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 1;
    let mut m_callee = meta("CALLEE", 2, 3);
    m_callee.local_str = 1;
    b.add_func(m_main);
    b.add_func(m_callee);
    b.set_func_params(
        1,
        vec![ParamSlot {
            target: ParamTarget::Var(VarRef::LocalStr(0)),
            is_str: true,
            is_ref: false, ref_scalar: false,
        }],
    );
    b.set_func_param_defaults(1, vec![None]);

    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("LOCALS bind");
    assert_eq!(return_int(&out), 1, "LOCALS 形参应把字符串绑定进被调 LocalStr(0)");
}

/// 3. RESULT 系统形参：实参 77 绑定到共享 GlobalInt(0)，CALLEE 读 RESULT 返回。
#[test]
fn result_system_param_binds_to_global_result_slot() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let spec = int_spec(&mut b, 77);
    call_typed(&mut b, 1, spec, 1, 0);
    let main_ret = b.var_expr(VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: main_ret });
    // CALLEE：return RESULT（GlobalInt(0)）。
    let result = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: result });

    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 1;
    let mut m_callee = meta("CALLEE", 2, 3);
    m_callee.local_int = 1;
    b.add_func(m_main);
    b.add_func(m_callee);
    b.set_func_params(
        1,
        vec![ParamSlot {
            target: ParamTarget::Var(VarRef::GlobalInt(0)),
            is_str: false,
            is_ref: false, ref_scalar: false,
        }],
    );
    b.set_func_param_defaults(1, vec![None]);

    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("RESULT bind");
    assert_eq!(return_int(&out), 77, "RESULT 形参应绑定到 GlobalInt(0) 系统结果槽");
}

/// 4. REF 数组形参 dims `[0,0]`（rank2 动态数组，零维占位）：绑定到实参 X 并写穿透。
#[test]
fn ref_array_zero_zero_dims_binds_dynamic_alias() {
    let mut b = ProgramBuilder::new();
    // MAIN：X[0]=10；CALLEE(X)；return X[0]==77。
    let c10 = b.int_const(10);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::LocalInt(0),
            expr: c10,
        },
    );
    let x_expr = b.push_string("X");
    let ref_expr = b.add_expr(EXPR_REF_ARG, x_expr, 0);
    let spec = b.add_call_arg_spec(CallArgSpec {
        expr: ref_expr,
        present: true,
    });
    call_typed(&mut b, 1, spec, 1, 4);
    let x0 = b.var_expr(VarRef::LocalInt(0));
    let k77 = b.int_const(77);
    let chk = b.binary(EXPR_EQ, x0, k77);
    b.add_stmt(OP_RETURN, Site::Return { expr: chk });

    // CALLEE（fn1）：R[0]=77（经 REF 别名写穿到 MAIN 的 X[0]）。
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
    b.set_func_params(
        1,
        vec![ParamSlot {
            target: ParamTarget::Var(VarRef::LocalInt(0)),
            is_str: false,
            is_ref: true, ref_scalar: false,
        }],
    );
    b.set_func_param_defaults(1, vec![None]);

    // 形参 R：rank2、dims [0,0,0]、len=0（降级期 [0,0] 动态占位）。
    let formal = NamedVar {
        kind: VAR_LOCAL_INT,
        base: 0,
        len: 0,
        rank: 2,
        dims: [0, 0, 0],
        is_str: false,
    };
    let actual = NamedVar {
        kind: VAR_LOCAL_INT,
        base: 0,
        len: 4,
        rank: 2,
        dims: [2, 2, 0],
        is_str: false,
    };
    let mut t = NamedVarTable::new(0, 0, 0);
    t.insert_private(0, "X", NamedVarLookup::Found(actual));
    t.insert_private(1, "R", NamedVarLookup::Found(formal));
    b.set_named_vars(t);

    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("REF [0,0] bind");
    assert_eq!(return_int(&out), 1, "rank2 [0,0] 动态 REF 形参应绑定并写穿透");
    assert_eq!(exec.stats().calls, 2);
}
