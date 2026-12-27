//! W22-L4 定向单测（exec 侧）：opcode 245 `_CALL_STR` 运行期实参通道（kind13）。
//!
//! 覆盖：
//! 1. TRYCALLSTR 命中：串内字面量实参解析后经 Action::CallTyped 压帧绑定，命中标志写 1，
//!    被调函数收到 2/3 并把和写回全局 RESULT（Kotlin Vm.kt:2350-2355；call.rs push_callee_typed）。
//! 2. TRYCALLSTR 未命中（函数不存在）：命中标志写 0、不进帧、调用方继续（Vm.kt:2371-2386）。
//! 3. 非 TRY 未命中：显式 UnknownFunction 错误（Vm.kt:2372-2379，不伪装成功）。
//!
//! 语义锚：Kotlin `core-vm/.../code/Vm.kt:2286-2397`、`proc/ProcessRuntime.kt:2984-3053`；
//! 编译器 `tools/erbcc-rs/src/family.rs:7434-7464`（a=整串槽、b=TRY/JUMP、TRYC 时 c=命中槽）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FuncMeta, KernelExec, ParamSlot, ParamTarget, ProgramBuilder, Site,
    StepOutcome, VarRef, YieldKind, EXPR_ADD, NO_EXPR, OP_ASSIGN, OP_RETURN, OP_W21_L4,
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

/// 构造一条 kind13 `_CALL_STR` 站点。`d` 带 TRY/JUMP/HIT 位；`dst` 为 TRYC 命中标志槽。
fn call_str_site(b: &mut ProgramBuilder, raw: &str, d: u32, dst: VarRef) -> Site {
    let name = b.str_const(raw);
    Site::W21L4(Box::new(rusera_vm_exec::W21L4Site {
        kind: 13,
        a: name,
        b: NO_EXPR,
        c: NO_EXPR,
        d,
        dst,
        num_dst: u32::MAX, // [rall-l4] dst2 改侧表；本用例不使用命中标志目标
        args_start: 0, // [rall-l4] 实参改侧表；本用例 arg_count=0，不需要真侧表项
        arg_count: 0,
    }))
}

/// 1. TRYC 命中：`ADD(2,3)` → 被调收到 2/3，和写 GlobalInt(0)；MAIN 返回 命中标志(1)+和(5)=6。
#[test]
fn call_str_tryc_found_binds_literal_args_and_sets_hit() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    // MAIN（fn0，pc0..2）：TRYCALLSTR ADD(2,3) → RETURN LocalInt(0) + GlobalInt(0)
    let site = call_str_site(&mut b, "ADD(2,3)", 0x8000_0000 | 0x2, VarRef::LocalInt(0));
    b.add_stmt(OP_W21_L4, site);
    let hit = b.var_expr(VarRef::LocalInt(0));
    let sum = b.var_expr(VarRef::GlobalInt(0));
    let main_ret = b.binary(EXPR_ADD, hit, sum);
    b.add_stmt(OP_RETURN, Site::Return { expr: main_ret });
    // ADD（fn1，pc2..4）：GlobalInt(0) = ArgInt(0) + ArgInt(1)；RETURN
    let a0 = b.var_expr(VarRef::ArgInt(0));
    let a1 = b.var_expr(VarRef::ArgInt(1));
    let add_expr = b.binary(EXPR_ADD, a0, a1);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: add_expr });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });

    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 1;
    let mut m_add = meta("ADD", 2, 4);
    m_add.arg_int = 2;
    m_add.int_defaults = vec![0, 0];
    b.add_func(m_main);
    b.add_func(m_add);
    b.set_func_params(
        1,
        vec![
            ParamSlot { target: ParamTarget::ArgInt(0), is_str: false, is_ref: false, ref_scalar: false },
            ParamSlot { target: ParamTarget::ArgInt(1), is_str: false, is_ref: false, ref_scalar: false },
        ],
    );
    b.set_func_param_defaults(1, vec![None, None]);

    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 200, 0).expect("tryc found call");
    assert_eq!(return_int(&out), 6, "命中标志 1 + 实参和 5 = 6");
    assert_eq!(exec.stats().calls, 2, "MAIN + ADD 各进一帧");
}

/// 2. TRYC 未命中：`NO_SUCH_FN(1)` 不进帧，命中标志写 0，MAIN 返回 0。
#[test]
fn call_str_tryc_miss_writes_zero_and_continues() {
    let mut b = ProgramBuilder::new();
    let site = call_str_site(&mut b, "NO_SUCH_FN(1)", 0x8000_0000 | 0x2, VarRef::LocalInt(0));
    b.add_stmt(OP_W21_L4, site);
    let main_ret = b.var_expr(VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: main_ret });
    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 1;
    b.add_func(m_main);

    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("tryc miss swallow");
    assert_eq!(return_int(&out), 0, "未命中 TRYC 命中标志写 0");
    assert_eq!(exec.stats().calls, 1, "仅 MAIN 自身，未定义被调不得进帧");
}

/// 3. 非 TRY 未命中：显式 UnknownFunction 错误（不伪装成功、不吞错）。
#[test]
fn call_str_non_try_unknown_raises() {
    let mut b = ProgramBuilder::new();
    let site = call_str_site(&mut b, "MISSING()", 0, VarRef::GlobalInt(0));
    b.add_stmt(OP_W21_L4, site);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.add_func(meta("MAIN", 0, 2));

    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let err: CallError = exec.call_function("MAIN", 100, 0).unwrap_err();
    let dbg = format!("{err:?}");
    assert!(
        dbg.contains("MISSING") || dbg.contains("UnknownFunction") || dbg.contains("没有找到指定的函数"),
        "expected unknown-function error, got {dbg}"
    );
}
