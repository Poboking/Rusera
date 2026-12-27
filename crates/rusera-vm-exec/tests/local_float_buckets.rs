//! W20-L2 B5 定向单测（exec 侧）：函数帧私有 FLOAT 桶（`locals_float` / `VarRef::LocalFloat`）。
//!
//! 4.981 第三型浮点变量：私有 `#DIMF` 与系统 `LOCALF` 都落函数帧 Real 槽。runtime 降载时把
//! 每函数私有 FLOAT 槽数经镜像侧表 `FlatImage::set_func_local_float` 注入（不进 `FuncMeta`
//! 字面量，避免破坏既有合成测试）；`push_callee` 按此 `resize` 帧桶，弹帧随 `float_base` 截断。
//!
//! 断言：
//! 1. CALLEE 写 `LocalFloat(0)=3.5`，经 `EXPR_LOCAL_REAL` 读回 +0.5=4.0，截断赋 INT 返回 4；
//! 2. INT 右值赋 FLOAT 槽隐式转 f64（7 → 7.0），+0.5=7.5 截断回 INT 7（证明转换确实发生）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallArgSpec, ExecConfig, FuncMeta, KernelExec, ParamSlot, ParamTarget, ProgramBuilder, Site,
    StepOutcome, VarRef, YieldKind, EXPR_ADD, EXPR_LOCAL_REAL, OP_ASSIGN, OP_CALL_TYPED, OP_RETURN,
};

fn meta(name: &str, entry: u32, end: u32, local_int: u32, arg_int: u32) -> FuncMeta {
    FuncMeta {
        name: name.to_string(),
        entry,
        end,
        local_int,
        local_str: 0,
        arg_int,
        arg_str: 0,
        int_required: arg_int,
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

fn call_typed(b: &mut ProgramBuilder, callee: u32, spec_start: u32, spec_len: u16, dst: u32) {
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped { callee, spec_start, spec_len, dst, ret_str: false },
    );
}

/// 构造 MAIN→CALLEE 调用骨架；`callee_body` 负责在 CALLEE 体内写/读 FLOAT 并 RETURN 一个 INT。
fn build_and_run(callee_body: impl FnOnce(&mut ProgramBuilder)) -> i64 {
    let mut b = ProgramBuilder::new();

    // MAIN：传一个必选 INT 实参 0，调用 CALLEE(fi=1)，返回其落到 LocalInt(0) 的结果。
    let zero = b.int_const(0);
    let spec = b.add_call_arg_spec(CallArgSpec { expr: zero, present: true });
    call_typed(&mut b, 1, spec, 1, 0);
    let main_ret = b.var_expr(VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: main_ret });
    let main_end = b.stmt_count();
    let mut m_main = meta("MAIN", 0, main_end, 1, 0);
    m_main.int_required = 0;
    b.add_func(m_main);

    // CALLEE（fi=1）：一个必选 INT 形参（占位，本测试不读），体内由闭包填充。
    let callee_entry = b.stmt_count();
    callee_body(&mut b);
    let callee_end = b.stmt_count();
    let m_callee = meta("CALLEE", callee_entry, callee_end, 1, 1);
    b.add_func(m_callee);
    b.set_func_params(
        1,
        vec![ParamSlot {
            target: ParamTarget::ArgInt(0),
            is_str: false,
            is_ref: false, ref_scalar: false,
        }],
    );

    let mut img = b.finish().expect("valid float image");
    // runtime 适配层在降载后注入私有 FLOAT 槽数（此处合成等价物）。
    img.set_func_local_float(1, 1);

    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 10_000, 0).expect("float frame call runs");
    return_int(&out)
}

#[test]
fn private_float_real_write_read_add_truncate() {
    let got = build_and_run(|b| {
        // LocalFloat(0) = 3.5
        let f35 = b.float_const(3.5);
        b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalFloat(0), expr: f35 });
        // read EXPR_LOCAL_REAL 0 → 3.5；+0.5 = 4.0
        let read = b.add_expr(EXPR_LOCAL_REAL, 0, 0);
        let half = b.float_const(0.5);
        let sum = b.binary(EXPR_ADD, read, half);
        // 4.0 截断赋 INT 槽，RETURN。
        b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalInt(0), expr: sum });
        let ret = b.var_expr(VarRef::LocalInt(0));
        b.add_stmt(OP_RETURN, Site::Return { expr: ret });
    });
    assert_eq!(got, 4, "私有 FLOAT 槽应存 3.5，读回 +0.5=4.0 截断为 4");
}

#[test]
fn private_float_int_coerced_to_real() {
    let got = build_and_run(|b| {
        // LocalFloat(0) = 7（INT 右值隐式转 f64）
        let seven = b.int_const(7);
        b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalFloat(0), expr: seven });
        // read → 7.0；+0.5 = 7.5；截断赋 INT 得 7（若未转换会是 0.5→0）。
        let read = b.add_expr(EXPR_LOCAL_REAL, 0, 0);
        let half = b.float_const(0.5);
        let sum = b.binary(EXPR_ADD, read, half);
        b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::LocalInt(0), expr: sum });
        let ret = b.var_expr(VarRef::LocalInt(0));
        b.add_stmt(OP_RETURN, Site::Return { expr: ret });
    });
    assert_eq!(got, 7, "INT 赋 FLOAT 槽应转 7.0，+0.5=7.5 截断为 7");
}
