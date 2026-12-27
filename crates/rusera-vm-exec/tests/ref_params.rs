//! W9-REF 定向单测：`OP_CALL_TYPED` 的 REF 形参帧级别名绑定。
//!
//! 锚：
//! - C# 4.981 `reference/emuera-skia-4.981/Emuera/Runtime/Script/Process.CalledFunction.cs:7-100`
//!   （`UserDefinedFunctionArgument.SetTransporter`：REFARRAY 以整数组 Transport 绑定）、`:210-290`
//!   （`ConvertArg`：REF 实参必须为变量、不可省略、类型匹配）。
//! - Kotlin oracle `core-vm/src/jvmMain/kotlin/com/rusera/port/core/proc/ProcessRuntime.kt`
//!   `bindCallArgs`/`bindRef`/`resolveRefSource`（实参按调用方函数作用域按名解析；转发穿透；
//!   类型/维度校验文案）。
//!
//! 语义范围：本 lane 落地「REF/REFARRAY 形参 → 实参变量数组的帧级别名」；实参下标被忽略
//! （Kotlin 同口径）。裸 REF（C# Dimension==0）走 allowElementRef 宽松通道（标量/数组实参皆可），
//! 静态数组 REF（Dimension>0）遇标量实参报 RequireArray（task#4，见 ref_alias）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallArgSpec, CallError, ExecConfig, FuncMeta, KernelExec, NamedVar, NamedVarLookup,
    NamedVarTable, ParamSlot, ParamTarget, ProgramBuilder, Site, StepOutcome, VarRef, YieldKind,
    EXPR_ADD, EXPR_AND, EXPR_EQ, EXPR_MUL, EXPR_REF_ARG, NO_EXPR, OP_ASSIGN, OP_CALL_TYPED,
    OP_RETURN, VAR_GLOBAL_INT, VAR_LOCAL_INT, VAR_LOCAL_STR,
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

fn named(kind: u8, base: u32, len: u32, rank: u8, dims: [u32; 3], is_str: bool) -> NamedVarLookup {
    NamedVarLookup::Found(NamedVar {
        kind,
        base,
        len,
        rank,
        dims,
        is_str,
    })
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

/// 纯函数：给定图像构造器，把 MAIN 调 CALLEE(REF 形参) 的模式装配出来。
/// `mode`: 0 = 命名变量实参；1 = 省略（present=false）；2 = 右值实参（int_const 5）。
fn build_ref_call_image(
    actual_name: &str,
    actual_named: NamedVarLookup,
    formal: NamedVar,
    mode: u8,
) -> Result<rusera_vm_exec::FlatImage, String> {
    let mut b = ProgramBuilder::new();
    // MAIN (fn 0): CALL CALLEE(...); RETURN 0
    let call_expr = match mode {
        0 => {
            let sid = b.push_string(actual_name);
            Some((b.add_expr(EXPR_REF_ARG, sid, 0), true))
        }
        1 => Some((NO_EXPR, false)),
        _ => Some((b.int_const(5), true)),
    };
    let (expr, present) = call_expr.unwrap();
    let spec = b.add_call_arg_spec(CallArgSpec { expr, present });
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 1,
            spec_start: spec,
            spec_len: 1,
            dst: 4,
            ret_str: false,
        },
    );
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });
    // CALLEE (fn 1): RETURN 0
    let z2 = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z2 });
    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 6;
    m_main.local_str = 6;
    let mut m_callee = meta("CALLEE", 2, 3);
    m_callee.local_int = 4;
    m_callee.local_str = 4;
    b.add_func(m_main);
    b.add_func(m_callee);
    // 与生产 runtime 口径一致：formal.rank==0（裸/无静态维，C# Dimension==0）走宽松通道
    // （标量/数组实参都接受）；rank>0（静态数组 REF，Dimension>0）走严格数组通道。
    let mut formal_slot = ref_param(0, formal.is_str);
    formal_slot.ref_scalar = formal.rank == 0;
    b.set_func_params(1, vec![formal_slot]);
    b.set_func_param_defaults(1, vec![None]);
    let mut t = NamedVarTable::new(0, 0, 0);
    t.insert_private(0, actual_name, actual_named);
    t.insert_private(1, "R", NamedVarLookup::Found(formal));
    b.set_named_vars(t);
    b.finish().map_err(|e| format!("{e:?}"))
}

fn formal_int() -> NamedVar {
    NamedVar {
        kind: VAR_LOCAL_INT,
        base: 0,
        len: 4,
        rank: 1,
        dims: [4, 0, 0],
        is_str: false,
    }
}

fn run_image(img: rusera_vm_exec::FlatImage) -> Result<StepOutcome, CallError> {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.call_function("MAIN", 1000, 0)
}

#[test]
fn ref_int_array_reads_current_value_and_writes_through() {
    // MAIN: X[0]=10; X[1]=20; CALLEE(X); return (X[0]==77 && X[1]==15)
    // CALLEE(R = REF): R[1] = R[0] + 5; R[0] = 77; return 0
    // R[0] 读实参当前值 10 → 写 R[1] 穿透到 X[1]=15；随后写 R[0] 穿透到 X[0]=77。
    let mut b = ProgramBuilder::new();
    let c10 = b.int_const(10);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::LocalInt(0),
            expr: c10,
        },
    );
    let c20 = b.int_const(20);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::LocalInt(1),
            expr: c20,
        },
    );
    emit_ref_call(&mut b, 1, "X", 4);
    let e0 = b.var_expr(VarRef::LocalInt(0));
    let k77 = b.int_const(77);
    let chk0 = b.binary(EXPR_EQ, e0, k77);
    let e1 = b.var_expr(VarRef::LocalInt(1));
    let k15 = b.int_const(15);
    let chk1 = b.binary(EXPR_EQ, e1, k15);
    let all = b.binary(EXPR_AND, chk0, chk1);
    b.add_stmt(OP_RETURN, Site::Return { expr: all });

    let r0 = b.var_expr(VarRef::LocalInt(0));
    let five = b.int_const(5);
    let sum = b.binary(EXPR_ADD, r0, five);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::LocalInt(1),
            expr: sum,
        },
    );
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

    let mut m_main = meta("MAIN", 0, 4);
    m_main.local_int = 6;
    let mut m_callee = meta("CALLEE", 4, 7);
    m_callee.local_int = 4;
    b.add_func(m_main);
    b.add_func(m_callee);
    b.set_func_params(1, vec![ref_param(0, false)]);
    b.set_func_param_defaults(1, vec![None]);
    let mut t = NamedVarTable::new(0, 0, 0);
    t.insert_private(0, "X", named(VAR_LOCAL_INT, 0, 4, 1, [4, 0, 0], false));
    t.insert_private(1, "R", named(VAR_LOCAL_INT, 0, 4, 1, [4, 0, 0], false));
    b.set_named_vars(t);

    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let out = exec.call_function("MAIN", 1000, 0).expect("ref roundtrip");
    assert_eq!(return_int(&out), 1, "REF 读当前值 + 写穿透应让 X=(77,15)");
    assert_eq!(exec.stats().calls, 2);
    assert_eq!(exec.stats().returns, 2);
}

#[test]
fn ref_forwarding_nested_frames_stay_isolated() {
    // MAIN: X[0]=7; r=OUTER(X); return r==99_100_007 && X[0]==7
    //   OUTER(R = REF X): P[0]=50; INNER(P); return P[0]*1_000_000 + P[1]*1000 + R[0]
    //   INNER(R2 = REF OUTER.P): R2[0]=99; R2[1]=R2[0]+1; return 0
    // 两帧别名互不串：INNER 的写只落在 OUTER 的 P（不是 MAIN 的 X / OUTER 自己的 R）。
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
    let rv = b.var_expr(VarRef::LocalInt(4));
    let expect = b.int_const(99_100_007);
    let chk = b.binary(EXPR_EQ, rv, expect);
    let x0 = b.var_expr(VarRef::LocalInt(0));
    let k7 = b.int_const(7);
    let chk_x = b.binary(EXPR_EQ, x0, k7);
    let all = b.binary(EXPR_AND, chk, chk_x);
    b.add_stmt(OP_RETURN, Site::Return { expr: all });

    let c50 = b.int_const(50);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::LocalInt(4),
            expr: c50,
        },
    );
    emit_ref_call(&mut b, 2, "P", 12);
    let p0 = b.var_expr(VarRef::LocalInt(4));
    let m1 = b.int_const(1_000_000);
    let t0 = b.binary(EXPR_MUL, p0, m1);
    let p1 = b.var_expr(VarRef::LocalInt(5));
    let m2 = b.int_const(1000);
    let t1 = b.binary(EXPR_MUL, p1, m2);
    let s1 = b.binary(EXPR_ADD, t0, t1);
    let r0 = b.var_expr(VarRef::LocalInt(0));
    let total = b.binary(EXPR_ADD, s1, r0);
    b.add_stmt(OP_RETURN, Site::Return { expr: total });

    let k99 = b.int_const(99);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::LocalInt(0),
            expr: k99,
        },
    );
    let ri0 = b.var_expr(VarRef::LocalInt(0));
    let one = b.int_const(1);
    let s = b.binary(EXPR_ADD, ri0, one);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::LocalInt(1),
            expr: s,
        },
    );
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });

    let mut m_main = meta("MAIN", 0, 3);
    m_main.local_int = 6;
    let mut m_outer = meta("OUTER", 3, 6);
    m_outer.local_int = 16;
    let mut m_inner = meta("INNER", 6, 9);
    m_inner.local_int = 8;
    b.add_func(m_main);
    b.add_func(m_outer);
    b.add_func(m_inner);
    b.set_func_params(1, vec![ref_param(0, false)]);
    b.set_func_param_defaults(1, vec![None]);
    b.set_func_params(2, vec![ref_param(0, false)]);
    b.set_func_param_defaults(2, vec![None]);
    let mut t = NamedVarTable::new(0, 0, 0);
    t.insert_private(0, "X", named(VAR_LOCAL_INT, 0, 4, 1, [4, 0, 0], false));
    t.insert_private(1, "R", named(VAR_LOCAL_INT, 0, 4, 1, [4, 0, 0], false));
    t.insert_private(1, "P", named(VAR_LOCAL_INT, 4, 4, 1, [4, 0, 0], false));
    t.insert_private(2, "RI", named(VAR_LOCAL_INT, 0, 4, 1, [4, 0, 0], false));
    b.set_named_vars(t);

    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let out = exec.call_function("MAIN", 1000, 0).expect("nested ref");
    assert_eq!(return_int(&out), 1, "嵌套/转发帧别名应隔离且写穿透到对应帧");
    assert_eq!(exec.stats().calls, 3);
    assert_eq!(exec.stats().returns, 3);
}

#[test]
fn ref_global_array_actual_writes_into_global_arena() {
    // MAIN: G[0]=5; CALLEE(G); return G[0]==33 && G[1]==6
    // CALLEE(R = REF): R[1]=R[0]+1; R[0]=33; return 0 —— 实参是全局数组。
    let mut b = ProgramBuilder::new();
    b.globals(4, 0);
    let c5 = b.int_const(5);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: c5,
        },
    );
    emit_ref_call(&mut b, 1, "G", 1);
    let g0 = b.var_expr(VarRef::GlobalInt(0));
    let k33 = b.int_const(33);
    let chk0 = b.binary(EXPR_EQ, g0, k33);
    let g1 = b.var_expr(VarRef::GlobalInt(1));
    let k6 = b.int_const(6);
    let chk1 = b.binary(EXPR_EQ, g1, k6);
    let all = b.binary(EXPR_AND, chk0, chk1);
    b.add_stmt(OP_RETURN, Site::Return { expr: all });

    let r0 = b.var_expr(VarRef::LocalInt(0));
    let one = b.int_const(1);
    let sum = b.binary(EXPR_ADD, r0, one);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::LocalInt(1),
            expr: sum,
        },
    );
    let k33b = b.int_const(33);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::LocalInt(0),
            expr: k33b,
        },
    );
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });

    let mut m_main = meta("MAIN", 0, 3);
    m_main.local_int = 2;
    let mut m_callee = meta("CALLEE", 3, 6);
    m_callee.local_int = 4;
    b.add_func(m_main);
    b.add_func(m_callee);
    b.set_func_params(1, vec![ref_param(0, false)]);
    b.set_func_param_defaults(1, vec![None]);
    let mut t = NamedVarTable::new(0, 0, 0);
    t.insert_global("G", named(VAR_GLOBAL_INT, 0, 4, 1, [4, 0, 0], false));
    t.insert_private(1, "R", named(VAR_LOCAL_INT, 0, 4, 1, [4, 0, 0], false));
    b.set_named_vars(t);

    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let out = exec.call_function("MAIN", 1000, 0).expect("global ref");
    assert_eq!(return_int(&out), 1, "全局数组实参应穿透写回 globals_int");
}

#[test]
fn non_ref_parameter_stays_by_value() {
    // 对照：is_ref=false 的同签名形参仍按值传，CALLEE 写自己的 LocalInt(0) 不穿透。
    let mut b = ProgramBuilder::new();
    let c10 = b.int_const(10);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::LocalInt(0),
            expr: c10,
        },
    );
    let val = b.var_expr(VarRef::LocalInt(0));
    let spec = b.add_call_arg_spec(CallArgSpec {
        expr: val,
        present: true,
    });
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 1,
            spec_start: spec,
            spec_len: 1,
            dst: 4,
            ret_str: false,
        },
    );
    let x0 = b.var_expr(VarRef::LocalInt(0));
    let k10 = b.int_const(10);
    let chk = b.binary(EXPR_EQ, x0, k10);
    b.add_stmt(OP_RETURN, Site::Return { expr: chk });

    let k55 = b.int_const(55);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::LocalInt(0),
            expr: k55,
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
            is_ref: false,
            ref_scalar: false,
        }],
    );
    b.set_func_param_defaults(1, vec![None]);
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let out = exec.call_function("MAIN", 1000, 0).expect("by-value");
    assert_eq!(return_int(&out), 1, "非 REF 形参按值传，调用方 X[0] 应保持 10");
}

#[test]
fn ref_rejects_omitted_argument() {
    let img = build_ref_call_image(
        "X",
        named(VAR_LOCAL_INT, 0, 4, 1, [4, 0, 0], false),
        formal_int(),
        1,
    )
    .unwrap();
    let e = run_image(img).expect_err("omitted REF arg must fail");
    let msg = err_text(&e);
    assert!(msg.contains("REF 参数不能省略"), "unexpected message: {msg}");
}

#[test]
fn ref_rejects_non_variable_argument() {
    let img = build_ref_call_image(
        "X",
        named(VAR_LOCAL_INT, 0, 4, 1, [4, 0, 0], false),
        formal_int(),
        2,
    )
    .unwrap();
    let e = run_image(img).expect_err("value REF arg must fail");
    let msg = err_text(&e);
    assert!(msg.contains("引用形式的变量"), "unexpected message: {msg}");
}

#[test]
fn ref_rejects_type_mismatch() {
    let img = build_ref_call_image(
        "X",
        named(VAR_LOCAL_STR, 0, 4, 1, [4, 0, 0], true),
        formal_int(),
        0,
    )
    .unwrap();
    let e = run_image(img).expect_err("string array into int REF must fail");
    let msg = err_text(&e);
    assert!(msg.contains("无法引用类型不同的变量"), "unexpected message: {msg}");
}

#[test]
fn ref_rejects_rank_mismatch() {
    let img = build_ref_call_image(
        "X",
        named(VAR_LOCAL_INT, 0, 4, 2, [2, 2, 0], false),
        formal_int(),
        0,
    )
    .unwrap();
    let e = run_image(img).expect_err("rank mismatch REF must fail");
    let msg = err_text(&e);
    assert!(msg.contains("无法引用维度不同的数组变量"), "unexpected message: {msg}");
}

#[test]
fn ref_rejects_scalar_actual() {
    let img = build_ref_call_image(
        "X",
        named(VAR_LOCAL_INT, 0, 1, 0, [1, 0, 0], false),
        formal_int(),
        0,
    )
    .unwrap();
    let e = run_image(img).expect_err("scalar actual REF must fail");
    let msg = err_text(&e);
    // 静态数组 REF 形参（Dimension>0）遇标量实参：C# Process.CalledFunction.cs:259-263
    // 报 RequireArrayBecauseRefArg（铁律①，不得静默放宽成 rank 不匹配）。
    assert!(msg.contains("需要数组实参"), "unexpected message: {msg}");
}

#[test]
fn ref_accepts_unsized_formal_metadata() {
    let mut formal = formal_int();
    formal.rank = 0;
    formal.len = 1;
    formal.dims = [1, 0, 0];
    let img = build_ref_call_image(
        "X",
        named(VAR_LOCAL_INT, 0, 4, 1, [4, 0, 0], false),
        formal,
        0,
    )
    .unwrap();
    let outcome = run_image(img).expect("unsized REF formal binds actual array length");
    assert!(matches!(outcome.kind, YieldKind::Returned { .. }));
}

#[test]
fn ref_rejects_missing_and_unsupported_actual() {
    let img = build_ref_call_image("MISSING", NamedVarLookup::Missing, formal_int(), 0).unwrap();
    let e = run_image(img).expect_err("missing actual must fail");
    assert!(
        err_text(&e).contains("无法引用未定义的变量"),
        "unexpected message: {}",
        err_text(&e)
    );

    let img = build_ref_call_image(
        "BAD",
        NamedVarLookup::Unsupported("duplicate private variable".to_string()),
        formal_int(),
        0,
    )
    .unwrap();
    let e = run_image(img).expect_err("unsupported actual must fail");
    let msg = err_text(&e);
    assert!(msg.contains("无法引用变量 `BAD`：duplicate private variable"), "unexpected message: {msg}");
}

#[test]
fn value_only_call_path_refuses_ref_callee() {
    // push_callee（`call_function` 顶层入口，无实时实参）对含 REF 形参的函数 fail-closed。
    let mut b = ProgramBuilder::new();
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });
    let mut m = meta("CALLEE", 0, 1);
    m.local_int = 4;
    b.add_func(m);
    b.set_func_params(0, vec![ref_param(0, false)]);
    b.set_func_param_defaults(0, vec![None]);
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let e = exec.call_function("CALLEE", 1000, 0).expect_err("value-only path must reject");
    assert!(err_text(&e).contains("REF parameter requires a variable argument"), "unexpected message: {}", err_text(&e));
}
