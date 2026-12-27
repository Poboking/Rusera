//! W23-L4 定向单测（exec 侧）：`_CALL_STR`(kind13) 非字面量实参通道的忠实 fail。
//!
//! 权威门槛：官方运行期串支持表达式实参（Kotlin `ProcessRuntime.kt:2984-3053`
//! `ExprParser.reduceArguments` + evalContext；C# `Instraction.Child.cs`
//! `CALLS_Instruction.DoInstruction` 的 `ExpressionParser.ReduceArguments`）。
//! Rust 编译型内核无源码表达式求值器，opcode245 编译器只发名字串槽、不登记实参
//! （`tools/erbcc-rs/src/family.rs:7432-7433`）；语料动态站点经 FORM 赋值后实参均为字面量
//! （`UI_Container_Framework.ERB:386/402/676/744`、`TEST.ERB:13`）。故非字面量按官方
//! Failed 语义 fail-closed：非 TRY 显式报错；TRY 系写命中标志 0 跳过（Vm.kt:2388-2395）。
//!
//! 本测试钉住「不伪装调用成功、不吞错」：
//! 1. 非 TRY + 变量实参 `ADD(X,2)` → 显式错误（InvalidOperand / 非字面量文案）。
//! 2. TRYC + 变量实参 → 命中标志写 0、不进帧、MAIN 返回 0（官方 Failed→CATCH 容错）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome, VarRef,
    YieldKind, NO_EXPR, OP_RETURN, OP_W21_L4,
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

#[test]
fn call_str_non_literal_arg_fail_closed_and_try_swallow() {
    // 1. 非 TRY：`ADD(X,2)` 含变量实参 X → 显式 Err，不得静默当 0 调用。
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let site = call_str_site(&mut b, "ADD(X,2)", 0, VarRef::GlobalInt(0));
    b.add_stmt(OP_W21_L4, site);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.add_func(meta("MAIN", 0, 2));
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let err: CallError = exec.call_function("MAIN", 100, 0).unwrap_err();
    let dbg = format!("{err:?}");
    assert!(
        dbg.contains("不是字面量") || dbg.contains("InvalidOperand") || dbg.contains("_CALL_STR"),
        "非字面量实参必须 fail-closed，got {dbg}"
    );

    // 2. TRYC：同串 + TRY|HIT，命中标志写 0、不进帧、MAIN 返回 LocalInt(0)=0。
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let site = call_str_site(
        &mut b,
        "ADD(X,2)",
        0x8000_0000 | 0x2,
        VarRef::LocalInt(0),
    );
    b.add_stmt(OP_W21_L4, site);
    let hit = b.var_expr(VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: hit });
    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 1;
    b.add_func(m_main);
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("TRY 系 Failed 容错跳过");
    assert_eq!(return_int(&out), 0, "TRY 非字面量 Failed → 命中标志 0、继续");
    assert_eq!(exec.stats().calls, 1, "不得进入被调函数帧");
}
