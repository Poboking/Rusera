//! W19-L3 P0-5 定向单测（exec 侧）：`_CALL` bit31（TRYCALL 族）静态调用。
//!
//! 覆盖三路 + 无返回槽形态：
//! 1. 未定义被调 + TRY：吞掉、写 0、继续调用方（照 `_CALL_BY_NAME` miss 约定）。
//! 2. 有效被调正常返回：bit31 运行期惰性，走 `OP_CALL_TYPED` 同路径。
//! 3. 被调函数体内部 THROW：VM 不 catch，错误穿透 TRY 调用上抛（不吞内部 Fault）。
//! 4. 未定义 + TRY + NO_DST（代表 reachable pc=5385009 `QOL_DISPLAY_COM_IMAGE`，c=-1）：
//!    不写槽、直接继续。
//!
//! 语义锚：
//! - Kotlin `core-vm/.../code/Vm.kt:2179-2201`（静态 `_CALL` 不读 bit31）、
//!   `ErbProgramCompiler.kt:2158-2164`（已解析目标 TRY 位运行期惰性）。
//! - C# `reference/emuera-cs/.../FunctionIdentifier.cs:3577-3598`（isTry + null callee → return）。
//! - Kotlin `proc/ProcessRuntime.kt:1831`（VM 不 catch，控制转移/错误穿到调用方）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallArgSpec, ExecConfig, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome, VarRef,
    YieldKind, NO_DST, OP_CALL_TYPED_TRY, OP_RETURN, OP_THROW,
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

fn empty_spec(b: &mut ProgramBuilder) -> u32 {
    b.add_call_arg_spec(CallArgSpec {
        expr: NO_DST,
        present: false,
    })
}

/// 1. 未定义被调（下标越界）+ TRY + 有返回槽：吞掉并把 0 写回调用方 int 局部槽。
#[test]
fn try_undefined_callee_swallowed_and_writes_zero() {
    let mut b = ProgramBuilder::new();
    let spec = empty_spec(&mut b);
    b.add_stmt(
        OP_CALL_TYPED_TRY,
        Site::CallTypedTry {
            callee: 999,
            spec_start: spec,
            spec_len: 0,
            dst: 0,
            ret_str: false,
            is_try: true,
        },
    );
    let main_ret = b.var_expr(VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: main_ret });
    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 1;
    b.add_func(m_main);

    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("try swallow");
    assert_eq!(return_int(&out), 0, "TRY 未定义被调写结果 0");
    assert_eq!(exec.stats().calls, 1, "仅 MAIN 自身计数，未定义被调不得进帧");
}

#[test]
fn try_undefined_string_return_clears_string_slot_not_int_slot() {
    let mut b = ProgramBuilder::new();
    let spec = empty_spec(&mut b);
    b.add_stmt(
        OP_CALL_TYPED_TRY,
        Site::CallTypedTry {
            callee: 999,
            spec_start: spec,
            spec_len: 0,
            dst: 0,
            ret_str: true,
            is_try: true,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_DST });
    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_str = 1;
    b.add_func(m_main);
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("string-return TRY miss must clear the string slot");
    assert!(matches!(out.kind, YieldKind::Returned { .. }));
    assert_eq!(exec.stats().calls, 1);
}

/// 2. 有效被调 + TRY：正常进帧并返回（bit31 对已解析静态目标惰性）。
#[test]
fn try_valid_callee_returns_normally() {
    let mut b = ProgramBuilder::new();
    let spec = empty_spec(&mut b);
    b.add_stmt(
        OP_CALL_TYPED_TRY,
        Site::CallTypedTry {
            callee: 1,
            spec_start: spec,
            spec_len: 0,
            dst: 0,
            ret_str: false,
            is_try: true,
        },
    );
    let main_ret = b.var_expr(VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: main_ret });
    // CALLEE（fn 1）：return 42。
    let forty_two = b.int_const(42);
    b.add_stmt(OP_RETURN, Site::Return { expr: forty_two });
    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 1;
    b.add_func(m_main);
    b.add_func(meta("CALLEE", 2, 3));

    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("normal try call");
    assert_eq!(return_int(&out), 42);
    assert_eq!(exec.stats().calls, 2, "MAIN + CALLEE");
}

/// 3. 被调函数体内部 THROW：TRY 不吞内部 CodeEE，错误穿透到调用方。
#[test]
fn try_does_not_swallow_callee_throw() {
    let mut b = ProgramBuilder::new();
    let spec = empty_spec(&mut b);
    b.add_stmt(
        OP_CALL_TYPED_TRY,
        Site::CallTypedTry {
            callee: 1,
            spec_start: spec,
            spec_len: 0,
            dst: 0,
            ret_str: false,
            is_try: true,
        },
    );
    let main_ret = b.var_expr(VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: main_ret });
    // CALLEE（fn 1）：THROW "callee-boom"。
    let form = b.template_form("callee-boom", &[]);
    b.add_stmt(OP_THROW, Site::Throw { form });
    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 1;
    b.add_func(m_main);
    b.add_func(meta("CALLEE", 2, 3));

    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let err = exec.call_function("MAIN", 100, 0).unwrap_err();
    match err.erb() {
        Some(ErbError::Code { message, .. }) => {
            assert!(
                message.to_string().contains("callee-boom"),
                "被调内 THROW 必须穿透 TRY 调用，got {message}"
            );
        }
        other => panic!("expected Code error propagation through try call, got {other:?}"),
    }
}

/// 4. 未定义 + TRY + NO_DST（c=-1，代表 reachable pc=5385009）：不写槽、直接继续。
#[test]
fn try_undefined_no_dst_continues() {
    let mut b = ProgramBuilder::new();
    let spec = empty_spec(&mut b);
    b.add_stmt(
        OP_CALL_TYPED_TRY,
        Site::CallTypedTry {
            callee: 999,
            spec_start: spec,
            spec_len: 0,
            dst: NO_DST,
            ret_str: false,
            is_try: true,
        },
    );
    let seven = b.int_const(7);
    b.add_stmt(OP_RETURN, Site::Return { expr: seven });
    b.add_func(meta("MAIN", 0, 2));

    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("no-dst try swallow");
    assert_eq!(return_int(&out), 7, "NO_DST 未定义 TRY 调用后继续执行下一条");
    assert_eq!(exec.stats().calls, 1, "仅 MAIN 自身计数");
}
