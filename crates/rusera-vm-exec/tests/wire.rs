//! W2-wire 定向单测：exec ↔ 宿主/输入等待接线（契约 §14）。
//!
//! - 有状态内建经注入的 `HostBundle` 走 `invoke_stateful_named`（RAND/GETTIME 结果来自宿主状态）；
//!   未注入宿主时维持既有 Unsupported 行为；参数个数仍先由 `check_arity` 校验。
//! - `WaitSpec`（AnyKey/Text/Number/WaitKey/Click）经 `ProgramBuilder::set_wait_spec` 登记，
//!   `awaiting()==Input` 时由 `KernelExec::wait_spec()` 暴露；`resume_with`/`resume_timeout`
//!   按规格写 RESULT:0 / RESULTS:0 并续跑。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    truncate_utf16, Awaiting, CallError, ExecConfig, ExtendedYield, FlatImage, FuncMeta, KernelExec,
    PrintKind, ProgramBuilder, Site, StepOutcome, VarRef, WaitSpec, YieldKind, NO_EXPR, OP_ASSIGN,
    OP_PRINTV, OP_RETURN, OP_WAIT_INPUT,
};
use rusera_vm_host::HostBundle;
use rusera_vm_input::keymap::VirtualKey;
use rusera_vm_input::wait::{HitRegion, WaitValue};
use rusera_vm_types::{CodeErrorKind, ErbError, Value};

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
            kind:
                YieldKind::Returned {
                    has_value: true,
                    int,
                    ..
                },
            ..
        }) => int,
        other => panic!("expected Yield(Returned int), got {other:?}"),
    }
}

fn console_text(exec: &mut KernelExec<FlatImage>) -> String {
    let mut out = String::new();
    for chunk in exec.console_delta(0).chunks {
        match chunk.kind {
            PrintKind::Text => out.push_str(&chunk.text.to_string()),
            PrintKind::Newline => out.push('\n'),
        }
    }
    out
}

/// 程序：`WAIT_INPUT`（带 spec）→ `RETURN RESULT:0`（GlobalInt(0)）。
fn build_int_wait(spec: WaitSpec) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    b.add_func(meta("MAIN", 0, 2));
    let pc = b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.set_wait_spec(pc, spec);
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    b.finish().expect("valid image")
}

/// 程序：`WAIT_INPUT`（带 spec）→ `PRINTV RESULTS:0` → `RETURN`。
fn build_str_wait(spec: WaitSpec) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(0, 1);
    b.add_func(meta("MAIN", 0, 3));
    let pc = b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.set_wait_spec(pc, spec);
    let g = b.var_expr(VarRef::GlobalStr(0));
    b.add_stmt(
        OP_PRINTV,
        Site::PrintValue {
            expr: g,
            newline: false,
            wait: false,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.finish().expect("valid image")
}

fn enter_wait(img: FlatImage) -> KernelExec<FlatImage> {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let _ = exec.call_function("MAIN", 100, 0).expect("MAIN to wait");
    assert_eq!(exec.awaiting(), Some(Awaiting::Input));
    exec
}

// ---------- 1. 有状态内建走注入宿主 ----------

fn build_assign_return(call_name: &str, args: &[rusera_vm_exec::ExprIdx]) -> (FlatImage, rusera_vm_exec::ExprIdx) {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let call = b.add_func_call(call_name, args);
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: call,
        },
    );
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    (b.finish().expect("valid image"), call)
}

#[test]
fn rand_result_comes_from_injected_host_rng() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let lo = b.int_const(1);
    let hi = b.int_const(100);
    let call = b.add_func_call("RAND", &[lo, hi]);
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: call,
        },
    );
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    let mut host = HostBundle::new();
    host.seed_rng(123_456_789);
    exec.set_host(host);
    let out = exec.call_function("MAIN", 100, 0).expect("MAIN run");
    let got = match out.kind {
        YieldKind::Returned {
            has_value: true,
            int,
            ..
        } => int,
        other => panic!("expected Returned int, got {other:?}"),
    };
    assert!((1..=100).contains(&got), "RAND(1,100) out of range: {got}");

    // 同一 seed 的独立宿主直接调用应得同值（证明结果来自注入的 HostBundle 状态）。
    let mut probe = HostBundle::new();
    probe.seed_rng(123_456_789);
    let expected = probe
        .invoke_stateful_named("RAND", &[Some(Value::Int(1)), Some(Value::Int(100))])
        .expect("RAND on host");
    assert_eq!(Value::Int(got), expected);
}

#[test]
fn gettime_result_comes_from_injected_host_clock() {
    let (img, _) = build_assign_return("GETTIME", &[]);
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let mut host = HostBundle::new();
    host.set_now(1_700_000_000_000);
    exec.set_host(host);
    let out = exec.call_function("MAIN", 100, 0).expect("MAIN run");
    let got = match out.kind {
        YieldKind::Returned {
            has_value: true,
            int,
            ..
        } => int,
        other => panic!("expected Returned int, got {other:?}"),
    };

    let mut probe = HostBundle::new();
    probe.set_now(1_700_000_000_000);
    let expected = probe
        .invoke_stateful_named("GETTIME", &[])
        .expect("GETTIME on host");
    assert_eq!(Value::Int(got), expected);
    // 注入时钟 1700000000 秒：GETTIME 不应是默认/假数。
    assert!(got >= 1_700_000_000, "GETTIME should reflect injected clock, got {got}");
}

#[test]
fn stateful_builtin_without_host_stays_unsupported() {
    let (img, _) = build_assign_return("GETTIME", &[]);
    let mut exec = KernelExec::new(img, ExecConfig::default());
    assert!(exec.host().is_none());
    let err = exec.call_function("MAIN", 100, 0).expect_err("no host");
    match err.erb() {
        Some(ErbError::Code { kind, .. }) => assert_eq!(*kind, CodeErrorKind::Unsupported),
        other => panic!("expected CodeEE Unsupported, got {other:?}"),
    }
}

#[test]
fn stateful_builtin_arity_checked_before_host_dispatch() {
    // RAND 需要至少 1 个参数：0 个实参即使有宿主也先报个数 CodeEE。
    let (img, _) = build_assign_return("RAND", &[]);
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(HostBundle::new());
    let err = exec.call_function("MAIN", 100, 0).expect_err("arity error");
    match err.erb() {
        Some(ErbError::Code { kind, .. }) => assert_eq!(*kind, CodeErrorKind::Other),
        other => panic!("expected CodeEE Other (arity), got {other:?}"),
    }
}

// ---------- 2. 等待规格 + resume_with 写回 ----------

#[test]
fn anykey_wait_spec_and_ack_resume() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let seven = b.int_const(7);
    b.add_func(meta("MAIN", 0, 3));
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: seven,
        },
    );
    let pc = b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.set_wait_spec(pc, WaitSpec::AnyKey);
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    let img = b.finish().expect("valid image");

    let mut exec = enter_wait(img);
    assert_eq!(exec.wait_spec(), Some(&WaitSpec::AnyKey));
    let ext = exec.resume_with(WaitValue::Ack, 100, 0).expect("resume");
    assert_eq!(return_int(ext), 7);
    assert_eq!(exec.wait_spec(), None);
    assert_eq!(exec.awaiting(), None);
}

#[test]
fn number_wait_writes_result_and_rejects_out_of_range_then_type_mismatch() {
    let spec = WaitSpec::Number {
        min: 1,
        max: 5,
        timeout_ms: 0,
    };
    let mut exec = enter_wait(build_int_wait(spec.clone()));
    assert_eq!(exec.wait_spec(), Some(&spec));

    // 越界：留在等待、不写 RESULT、不推进。
    let ext = exec.resume_with(WaitValue::Number(9), 100, 0).expect("out of range");
    assert_eq!(ext, ExtendedYield::AwaitingInput { executed: 0 });
    assert_eq!(exec.awaiting(), Some(Awaiting::Input));
    assert_eq!(exec.wait_spec(), Some(&spec));

    // 类型不匹配：报 InvalidOperand，等待保持。
    let err = exec
        .resume_with(WaitValue::Text(vec![0x31]), 100, 0)
        .expect_err("type mismatch");
    match err {
        CallError::Erb(ErbError::Exec { .. }) => {}
        other => panic!("expected Exec InvalidOperand, got {other:?}"),
    }
    assert_eq!(exec.awaiting(), Some(Awaiting::Input));

    // 合法值：写 RESULT:0 并续跑到 RETURN。
    let ext = exec.resume_with(WaitValue::Number(3), 100, 0).expect("resume");
    assert_eq!(return_int(ext), 3);
    assert_eq!(exec.wait_spec(), None);
}

#[test]
fn text_wait_truncates_and_timeout_writes_empty() {
    let spec = WaitSpec::Text {
        max_len: 3,
        timeout_ms: 1_000,
    };
    let mut exec = enter_wait(build_str_wait(spec.clone()));
    assert_eq!(exec.wait_spec(), Some(&spec));
    let units: Vec<u16> = "abcdef".encode_utf16().collect();
    let ext = exec.resume_with(WaitValue::Text(units), 100, 0).expect("resume");
    assert!(matches!(
        ext,
        ExtendedYield::Yield(StepOutcome {
            kind: YieldKind::Returned { has_value: false, .. },
            ..
        })
    ));
    // W21 lead：输入交付先落一行回显（截断后的生效文本 "abc"\n），随后 PRINTV RESULTS:0 再打 "abc"。
    assert_eq!(console_text(&mut exec), "abc\nabc");

    // 超时：Text 写空串并续跑。
    let mut exec = enter_wait(build_str_wait(WaitSpec::Text {
        max_len: 8,
        timeout_ms: 500,
    }));
    let ext = exec.resume_timeout(100, 500).expect("timeout");
    assert!(matches!(
        ext,
        ExtendedYield::Yield(StepOutcome {
            kind: YieldKind::Returned { has_value: false, .. },
            ..
        })
    ));
    assert_eq!(console_text(&mut exec), "");
    assert_eq!(exec.wait_spec(), None);
}

#[test]
fn number_timeout_without_default_stays_waiting_then_accepts_input() {
    let spec = WaitSpec::Number {
        min: 0,
        max: 9,
        timeout_ms: 100,
    };
    let mut exec = enter_wait(build_int_wait(spec.clone()));
    let ext = exec.resume_timeout(100, 100).expect("timeout");
    assert_eq!(ext, ExtendedYield::AwaitingInput { executed: 0 });
    assert_eq!(exec.awaiting(), Some(Awaiting::Input));
    assert_eq!(exec.wait_spec(), Some(&spec));
    let ext = exec.resume_with(WaitValue::Number(4), 100, 100).expect("resume");
    assert_eq!(return_int(ext), 4);
    // W21 lead：合法数值交付回显一行（越界不交付故不回显，见上一段）。
    assert_eq!(console_text(&mut exec), "4\n");
}

#[test]
fn wait_echo_matches_csharp_print_after_delivery() {
    // C# EmueraConsole.cs:1281-1283：交付生效值后 Print(str) 回显；越界/类型不符不交付故不回显。
    let spec = WaitSpec::Number {
        min: 1,
        max: 5,
        timeout_ms: 0,
    };
    let mut exec = enter_wait(build_int_wait(spec));
    let _ = exec.resume_with(WaitValue::Number(9), 100, 0).expect("out of range stays waiting");
    assert_eq!(console_text(&mut exec), "");
    let _ = exec.resume_with(WaitValue::Number(3), 100, 0).expect("resume");
    assert_eq!(console_text(&mut exec), "3\n");
}

#[test]
fn waitkey_and_click_write_code_and_region_id() {
    let mut exec = enter_wait(build_int_wait(WaitSpec::WaitKey));
    let ext = exec
        .resume_with(WaitValue::Key(VirtualKey::RETURN), 100, 0)
        .expect("resume");
    assert_eq!(return_int(ext), VirtualKey::RETURN.code_i64());

    let regions = vec![HitRegion::new(7, 0, 0, 10, 10)];
    let mut exec = enter_wait(build_int_wait(WaitSpec::Click {
        regions: regions.clone(),
    }));
    assert_eq!(
        exec.wait_spec(),
        Some(&WaitSpec::Click { regions })
    );
    let ext = exec.resume_with(WaitValue::Click(5), 100, 0).expect("resume");
    assert_eq!(return_int(ext), 5);
}

#[test]
fn resume_with_outside_wait_is_an_error() {
    let mut b = ProgramBuilder::new();
    b.add_func(meta("MAIN", 0, 1));
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let img = b.finish().expect("valid image");
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let err = exec
        .resume_with(WaitValue::Ack, 100, 0)
        .expect_err("no active call");
    assert!(matches!(err, CallError::NotInCall));
}

#[test]
fn truncate_utf16_never_splits_surrogate_pair() {
    let units = [0xD83D, 0xDE00, 0x0041];
    assert!(truncate_utf16(&units, 1).is_empty());
    assert_eq!(truncate_utf16(&units, 2), vec![0xD83D, 0xDE00]);
    assert_eq!(truncate_utf16(&units, 3), units.to_vec());
    assert_eq!(truncate_utf16(&units, 0), units.to_vec());
}
