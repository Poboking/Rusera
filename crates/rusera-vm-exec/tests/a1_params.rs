//! lane w2-core A1 定向单测：`OP_CALL_TYPED` 带形参表调用（按位绑定 / 具名私有形参 /
//! 稀疏 ARG:n 形参 / 缺省值 / STR_RET 字符串返回槽）。
//!
//! 锚：
//! - Kotlin `ProcessRuntime.kt:3474-3484`（bindBuckets 形参实参按位绑定）
//! - `ProcessRuntime.kt:3783`（`ARG:n` 下标缺省 0）
//! - `ProcessRuntime.kt:4168` / `Vm.kt:3137-3153`（STR_RET 写调用方字符串局部槽，非 str 位写 0）
//! - C# `reference/emuera-cs/.../VariableToken.cs:1702-1723`（REF 形参别名透传）
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallArgSpec, ExecConfig, FuncMeta, KernelExec, ParamDefault, ParamSlot, ParamTarget,
    ProgramBuilder, Site, StepOutcome, VarRef, YieldKind, EXPR_AND, EXPR_EQ, OP_CALL_TYPED,
    OP_RETURN,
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

fn int_eq(b: &mut ProgramBuilder, var: VarRef, value: i64) -> u32 {
    let l = b.var_expr(var);
    let r = b.int_const(value);
    b.binary(EXPR_EQ, l, r)
}

fn str_eq(b: &mut ProgramBuilder, var: VarRef, value: &str) -> u32 {
    let l = b.var_expr(var);
    let r = b.str_const(value);
    b.binary(EXPR_EQ, l, r)
}

#[test]
fn a1_typed_call_binds_positional_values_to_named_private_and_sparse_arg_params() {
    let mut b = ProgramBuilder::new();
    // MAIN（fn 0）两条语句：CallTyped → RETURN locals_int[0]
    let e_call = [
        b.int_const(111),
        b.int_const(222),
        b.str_const("priv-s"),
        b.str_const("arg-s"),
    ];
    let spec_start = b.add_call_arg_spec(CallArgSpec {
        expr: e_call[0],
        present: true,
    });
    let s1 = b.add_call_arg_spec(CallArgSpec {
        expr: e_call[1],
        present: true,
    });
    let s2 = b.add_call_arg_spec(CallArgSpec {
        expr: e_call[2],
        present: true,
    });
    let s3 = b.add_call_arg_spec(CallArgSpec {
        expr: e_call[3],
        present: true,
    });
    assert_eq!((spec_start, s1, s2, s3), (0, 1, 2, 3));
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 1,
            spec_start,
            spec_len: 4,
            dst: 0,
            ret_str: false,
        },
    );
    let main_ret = b.var_expr(VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: main_ret });
    let chk = {
        let a = int_eq(&mut b, VarRef::LocalInt(0), 111);
        let b1 = int_eq(&mut b, VarRef::ArgInt(1), 222);
        let c = str_eq(&mut b, VarRef::LocalStr(0), "priv-s");
        let d = str_eq(&mut b, VarRef::ArgStr(1), "arg-s");
        let x = b.binary(EXPR_AND, a, b1);
        let y = b.binary(EXPR_AND, c, d);
        b.binary(EXPR_AND, x, y)
    };
    b.add_stmt(OP_RETURN, Site::Return { expr: chk });

    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 1;
    let mut m_callee = meta("CALLEE", 2, 3);
    m_callee.local_int = 1;
    m_callee.local_str = 1;
    m_callee.arg_int = 2;
    m_callee.arg_str = 2;
    m_callee.int_defaults = vec![0, 0];
    m_callee.str_defaults = vec![0, 0];
    // 稀疏位：ARG:1 / ARGS:1 的名义下标落在 1，而参数个数只有 2（1 int + 1 str）。
    b.add_func(m_main);
    b.add_func(m_callee);
    b.set_func_params(
        1,
        vec![
            ParamSlot {
                target: ParamTarget::Var(VarRef::LocalInt(0)),
                is_str: false,
                is_ref: false, ref_scalar: false,
            },
            ParamSlot {
                target: ParamTarget::ArgInt(1),
                is_str: false,
                is_ref: false, ref_scalar: false,
            },
            ParamSlot {
                target: ParamTarget::Var(VarRef::LocalStr(0)),
                is_str: true,
                is_ref: false, ref_scalar: false,
            },
            ParamSlot {
                target: ParamTarget::ArgStr(1),
                is_str: true,
                is_ref: false, ref_scalar: false,
            },
        ],
    );
    b.set_func_param_defaults(1, vec![None, None, None, None]);

    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("typed call");
    assert_eq!(return_int(&out), 1);
    assert_eq!(exec.stats().calls, 2, "MAIN + CALLEE");
    assert_eq!(exec.stats().returns, 2);
}

#[test]
fn a1_omitted_typed_args_use_per_param_defaults_and_implicit_zero_or_empty() {
    let mut b = ProgramBuilder::new();
    let dflt_sid = b.push_string("dflt-s");
    let spec = b.add_call_arg_spec(CallArgSpec {
        expr: rusera_vm_exec::NO_EXPR,
        present: false,
    });
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 1,
            spec_start: spec,
            spec_len: 1,
            dst: 0,
            ret_str: false,
        },
    );
    let main_ret = b.var_expr(VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: main_ret });
    let chk = {
        let a = int_eq(&mut b, VarRef::ArgInt(0), 77);
        let c = int_eq(&mut b, VarRef::LocalInt(0), 0);
        let d = str_eq(&mut b, VarRef::LocalStr(0), "dflt-s");
        let f = str_eq(&mut b, VarRef::ArgStr(0), "");
        let x = b.binary(EXPR_AND, a, c);
        let y = b.binary(EXPR_AND, d, f);
        b.binary(EXPR_AND, x, y)
    };
    b.add_stmt(OP_RETURN, Site::Return { expr: chk });

    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 1;
    let mut m_callee = meta("CALLEE", 2, 3);
    m_callee.local_int = 1;
    m_callee.local_str = 1;
    m_callee.arg_int = 1;
    m_callee.arg_str = 1;
    m_callee.int_defaults = vec![0];
    m_callee.str_defaults = vec![0];
    b.add_func(m_main);
    b.add_func(m_callee);
    b.set_func_params(
        1,
        vec![
            ParamSlot {
                target: ParamTarget::ArgInt(0),
                is_str: false,
                is_ref: false, ref_scalar: false,
            },
            ParamSlot {
                target: ParamTarget::Var(VarRef::LocalInt(0)),
                is_str: false,
                is_ref: false, ref_scalar: false,
            },
            ParamSlot {
                target: ParamTarget::Var(VarRef::LocalStr(0)),
                is_str: true,
                is_ref: false, ref_scalar: false,
            },
            ParamSlot {
                target: ParamTarget::ArgStr(0),
                is_str: true,
                is_ref: false, ref_scalar: false,
            },
        ],
    );
    b.set_func_param_defaults(
        1,
        vec![
            Some(ParamDefault::Int(77)),
            None,
            Some(ParamDefault::Str(dflt_sid)),
            None,
        ],
    );

    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("omitted defaults");
    assert_eq!(return_int(&out), 1);
}

#[test]
fn expr_call_binds_value_to_named_private_local_param_slot() {
    // 回归：表达式内保留的用户函数调用经 `call_user_in_expr` 进入，形参表为
    // `Var(LocalInt(0))` 私有局部槽。此前该入口只按位写 `args_int`，私有局部槽保持 0，
    // 被调方读到 0；改为经 `push_callee_typed` 按 ParamSlot 绑定后实参落入私有局部槽。
    let mut b = ProgramBuilder::new();
    let arg = b.int_const(401);
    let call_expr = b.add_func_call("CALLEE", &[arg]);
    b.add_stmt(OP_RETURN, Site::Return { expr: call_expr });
    let callee_local = b.var_expr(VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: callee_local });

    let mut m_main = meta("MAIN", 0, 1);
    m_main.local_int = 1;
    let mut m_callee = meta("CALLEE", 1, 2);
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
    let out = exec.call_function("MAIN", 100, 0).expect("expr call private param");
    assert_eq!(return_int(&out), 401);
}

#[test]
fn a1_str_ret_flag_writes_caller_string_slot_and_int_site_receives_zero() {
    let mut b = ProgramBuilder::new();
    // MAIN：local_str[0] ← GREET()（STR_RET）；local_int[1] ← GREET()（非 STR_RET → 写 0）。
    let spec = b.add_call_arg_spec(CallArgSpec {
        expr: rusera_vm_exec::NO_EXPR,
        present: false,
    });
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 1,
            spec_start: spec,
            spec_len: 0,
            dst: 0,
            ret_str: true,
        },
    );
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 1,
            spec_start: spec,
            spec_len: 0,
            dst: 1,
            ret_str: false,
        },
    );
    let str_ok = str_eq(&mut b, VarRef::LocalStr(0), "hello");
    let int_ok = int_eq(&mut b, VarRef::LocalInt(1), 0);
    let both = b.binary(EXPR_AND, str_ok, int_ok);
    b.add_stmt(OP_RETURN, Site::Return { expr: both });

    let mut m_main = meta("MAIN", 0, 3);
    m_main.local_int = 2;
    m_main.local_str = 1;
    b.add_func(m_main);
    b.add_func(meta("GREET", 3, 4));

    let greet_ret = b.str_const("hello");
    b.add_stmt(OP_RETURN, Site::Return { expr: greet_ret });

    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("str ret");
    assert_eq!(return_int(&out), 1);
}

#[test]
fn private_frame_init_seeds_int_local_and_const_interval_does_not_block_read() {
    // 回归 W13：私有局部量帧初值在 `push_callee` 落槽；CONST 写保护区间只拦赋值，
    // 不影响本帧读取。CALLEE 的 LocalInt(0) 由初值表种 5，返回给 MAIN。
    let mut b = ProgramBuilder::new();
    let spec = b.add_call_arg_spec(CallArgSpec {
        expr: rusera_vm_exec::NO_EXPR,
        present: false,
    });
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 1,
            spec_start: spec,
            spec_len: 0,
            dst: 0,
            ret_str: false,
        },
    );
    let main_ret = b.var_expr(VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: main_ret });
    let callee_ret = b.var_expr(VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: callee_ret });

    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 1;
    let mut m_callee = meta("CALLEE", 2, 3);
    m_callee.local_int = 1;
    b.add_func(m_main);
    b.add_func(m_callee);
    b.set_private_init(
        1,
        vec![(0, 5)],
        vec![],
        vec![(0, 1, false)],
    );

    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("private frame init");
    assert_eq!(return_int(&out), 5, "callee LocalInt(0) seeded from private init");
}
