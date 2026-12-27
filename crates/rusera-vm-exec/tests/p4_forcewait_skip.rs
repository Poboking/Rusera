//! 第四阶段定向：`WAIT`/`FORCEWAIT`/`WAITANYKEY` 与 `MesSkip` 语义。
//! C# 锚：`FunctionIdentifier.cs:773-784,794-797`（`WAIT`→`ReadAnyKey(false,false)`、
//! `FORCEWAIT`→`ReadAnyKey(false,true)`、`WAITANYKEY`→`ReadAnyKey(true)`）；
//! `EmueraConsole.cs:1502-1515`（`MesSkip` 循环：`NeedValue` 或 `StopMesskip` 打断并清 `MesSkip`）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    Awaiting, ExecConfig, ExtendedYield, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site,
    StepOutcome, WaitSpec, YieldKind, NO_EXPR, OP_RETURN, OP_WAIT_INPUT,
};
use rusera_vm_input::wait::WaitValue;

fn meta(end: u32) -> FuncMeta {
    FuncMeta {
        name: "MAIN".to_string(),
        entry: 0,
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

fn build_waits(specs: &[WaitSpec]) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let seven = b.int_const(7);
    b.add_func(meta((specs.len() + 1) as u32));
    for spec in specs {
        let pc = b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
        b.set_wait_spec(pc, spec.clone());
    }
    b.add_stmt(OP_RETURN, Site::Return { expr: seven });
    b.finish().expect("valid image")
}

fn returned_step_int(step: StepOutcome) -> i64 {
    match step {
        StepOutcome {
            kind: YieldKind::Returned { has_value: true, int, .. },
            ..
        } => int,
        other => panic!("expected returned int, got {other:?}"),
    }
}

fn returned_int(ext: ExtendedYield) -> i64 {
    match ext {
        ExtendedYield::Yield(step) => returned_step_int(step),
        other => panic!("expected Yield outcome, got {other:?}"),
    }
}

#[test]
fn mes_skip_skips_plain_wait_and_stops_at_forcewait_then_clears() {
    let img = build_waits(&[
        WaitSpec::EnterKey { stop_mes_skip: false },
        WaitSpec::EnterKey { stop_mes_skip: true },
    ]);
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_mes_skip(true);

    let _ = exec.call_function("MAIN", 1_000, 0).expect("MAIN runs to FORCEWAIT");
    assert_eq!(exec.awaiting(), Some(Awaiting::Input), "FORCEWAIT must not be skipped by MesSkip");
    assert_eq!(exec.wait_spec(), Some(&WaitSpec::EnterKey { stop_mes_skip: true }));
    assert!(!exec.mes_skip(), "FORCEWAIT entry breaks MesSkip loop and clears MesSkip");

    let ext = exec.resume_with(WaitValue::Ack, 1_000, 0).expect("FORCEWAIT resumes on Ack");
    assert_eq!(returned_int(ext), 7);
    assert_eq!(exec.awaiting(), None);
    assert!(!exec.mes_skip(), "FORCEWAIT resume clears MesSkip");
}

#[test]
fn mes_skip_skips_consecutive_plain_waits_to_return_and_enter_accepts_ack_text() {
    let img = build_waits(&[
        WaitSpec::EnterKey { stop_mes_skip: false },
        WaitSpec::AnyKey,
    ]);
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_mes_skip(true);
    let ext = exec.call_function("MAIN", 1_000, 0).expect("plain waits skipped");
    assert_eq!(returned_step_int(ext), 7);
    assert_eq!(exec.awaiting(), None);

    let img2 = build_waits(&[WaitSpec::EnterKey { stop_mes_skip: false }]);
    let mut exec2 = KernelExec::new(img2, ExecConfig::default());
    let _ = exec2.call_function("MAIN", 1_000, 0).expect("WAIT blocks when not skipping");
    assert_eq!(exec2.wait_spec(), Some(&WaitSpec::EnterKey { stop_mes_skip: false }));
    let ext2 = exec2
        .resume_with(WaitValue::AckText(vec!['x' as u16]), 1_000, 0)
        .expect("EnterKey accepts AckText");
    assert_eq!(returned_int(ext2), 7);
}

#[test]
fn need_value_input_breaks_mes_skip_and_waits() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    b.add_func(meta(2));
    let pc = b.add_stmt(
        OP_WAIT_INPUT,
        Site::Input { kind: rusera_vm_exec::INPUT_KIND_NUMBER, time: NO_EXPR, def: NO_EXPR },
    );
    b.set_wait_spec(pc, WaitSpec::Number { min: 0, max: 10, timeout_ms: 0 });
    let zero = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    exec.set_mes_skip(true);

    let _ = exec.call_function("MAIN", 1_000, 0).expect("NeedValue input must wait");
    assert_eq!(exec.awaiting(), Some(Awaiting::Input));
    assert!(!exec.mes_skip(), "NeedValue break clears MesSkip");
}
