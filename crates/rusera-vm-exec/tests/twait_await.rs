//! W19-L2 定向单测：TWAIT(198) / AWAIT(11) exec handler。
//!
//! 语义锚：
//! - TWAIT：C# `FunctionIdentifier.cs:808-824`（第1参限时毫秒先求值、第2参形态后求值；
//!   0=EnterKey 提交即走/超时照走，非0=Void 仅超时；`WaitInput` 返回值丢弃 ⇒ 不写 RESULT）；
//!   Void 输入忽略见 `EmueraConsole.cs:1417-1420`；Kotlin `StatementExecutor.kt:727-764`。
//! - AWAIT：C# `FunctionIdentifier.cs:2581-2606`（可选毫秒，缺省 -1 不睡只让出，0..=10000 合法）；
//!   Kotlin `StatementExecutor.kt:1236-1259`。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    Awaiting, CallError, ExecConfig, ExtendedYield, FlatImage, FuncMeta, KernelExec, ProgramBuilder,
    Site, StepOutcome, VarRef, WaitSpec, YieldKind, NO_EXPR, OP_AWAIT, OP_RETURN, OP_TWAIT,
};
use rusera_vm_input::wait::WaitValue;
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

fn return_int(ext: ExtendedYield) -> i64 {
    match ext {
        ExtendedYield::Yield(StepOutcome {
            kind: YieldKind::Returned {
                has_value: true,
                int,
                ..
            },
            ..
        }) => int,
        other => panic!("expected Yield(Returned int), got {other:?}"),
    }
}

/// 程序：`TWAIT time,form` → `RETURN GlobalInt(0)`（TWAIT 不写 RESULT，故返回 0）。
fn build_twait(time: i64, form: i64) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let t = b.int_const(time);
    let f = b.int_const(form);
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(OP_TWAIT, Site::TWait { time: t, form: f });
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    b.finish().expect("valid image")
}

/// 程序：`AWAIT expr`（`expr=NO_EXPR` 表示缺省）→ `RETURN`。
fn build_await(expr: rusera_vm_exec::ExprIdx) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(OP_AWAIT, Site::Await { expr });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.finish().expect("valid image")
}

/// 程序：`AWAIT <const ms>` → `RETURN`。
fn build_await_const(ms: i64) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let e = b.int_const(ms);
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(OP_AWAIT, Site::Await { expr: e });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.finish().expect("valid image")
}

fn run_to_wait(img: rusera_vm_exec::FlatImage) -> KernelExec<rusera_vm_exec::FlatImage> {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let _ = exec.call_function("MAIN", 100, 0).expect("MAIN to wait");
    exec
}

#[test]
fn twait_enter_form_sets_timed_anykey_and_ack_resumes_without_result() {
    let mut exec = run_to_wait(build_twait(1500, 0));
    assert_eq!(exec.awaiting(), Some(Awaiting::Input));
    assert_eq!(
        exec.wait_spec(),
        Some(&WaitSpec::TimedAnyKey { timeout_ms: 1500 })
    );
    // 提交即走：Ack 续跑到 RETURN，GlobalInt(0) 从未被写（TWAIT 不写 RESULT）。
    let ext = exec.resume_with(WaitValue::Ack, 100, 10).expect("resume");
    assert_eq!(return_int(ext), 0);
    assert_eq!(exec.wait_spec(), None);
    assert_eq!(exec.awaiting(), None);
}

#[test]
fn twait_enter_form_timeout_proceeds_without_result() {
    let mut exec = run_to_wait(build_twait(40, 0));
    assert_eq!(
        exec.wait_spec(),
        Some(&WaitSpec::TimedAnyKey { timeout_ms: 40 })
    );
    // 超时照走：resume_timeout 不写 RESULT，直接续跑 RETURN。
    let ext = exec.resume_timeout(100, 40).expect("timeout");
    assert_eq!(return_int(ext), 0);
}

#[test]
fn twait_void_form_sets_void_spec_and_timeout_proceeds() {
    let mut exec = run_to_wait(build_twait(40, 1));
    assert_eq!(exec.awaiting(), Some(Awaiting::Input));
    assert_eq!(exec.wait_spec(), Some(&WaitSpec::Void { timeout_ms: 40 }));
    // Void 形态仅超时推进（键盘提交在 WaitMachine 层被忽略；exec 层超时续跑不写 RESULT）。
    let ext = exec.resume_timeout(100, 40).expect("void timeout");
    assert_eq!(return_int(ext), 0);
}

#[test]
fn twait_both_params_evaluated_before_wait_and_negative_time_clamped() {
    // 第1参负值按 0 兜底（C# Timelimit 为毫秒计时，负值无意义）；第2参非0 → Void。
    let exec = run_to_wait(build_twait(-5, 7));
    assert_eq!(
        exec.wait_spec(),
        Some(&WaitSpec::Void { timeout_ms: 0 })
    );
}

#[test]
fn await_absent_yields_immediate_time_wait() {
    let exec = run_to_wait(build_await(NO_EXPR));
    // 缺省：不睡，until=now(0)，下次 tick 即续跑（帧让出）。
    assert_eq!(exec.awaiting(), Some(Awaiting::Time { until_ms: 0 }));
}

#[test]
fn await_present_schedules_deadline_and_zero_is_immediate() {
    let exec = run_to_wait(build_await_const(100));
    assert_eq!(exec.awaiting(), Some(Awaiting::Time { until_ms: 100 }));

    let exec = run_to_wait(build_await_const(0));
    assert_eq!(exec.awaiting(), Some(Awaiting::Time { until_ms: 0 }));
}

#[test]
fn await_invalid_values_raise_code_error() {
    for ms in [-1_i64, 10_001] {
        let mut exec = KernelExec::new(build_await_const(ms), ExecConfig::default());
        let err = exec.call_function("MAIN", 100, 0).expect_err("invalid await");
        assert!(
            matches!(err, CallError::Erb(ErbError::Code { .. })),
            "ms={ms} got {err:?}"
        );
    }
}
