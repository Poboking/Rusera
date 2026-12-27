//! `tests/script_flow.rs` — 桌面壳 `WindowPump` 的「窗口事件 → 输入队列 → 会话 → 呈现」
//! 整链定向用例 + CPU 脚本驱动复现。
//!
//! 覆盖：
//! 1. `fixtures/title_wait.erim`（`SYSTEM_TITLE: PRINT "hello-title" + WAIT_INPUT + RETURN 7`）
//!    经 `WindowPump::beat` 进入 `AwaitingInput`；winit `Ime::Preedit` 不入队、`Ime::Commit`
//!    进归一队列；等输入期间 `Return` 不推进；Enter 提交后 `Returned{int:Some(7)}`、终态幂等。
//! 2. `run_script`（CLI `--script` 同一条路径）在 CPU presenter 下跑通同一夹具：
//!    日志可见 `AwaitingInput → text:7 → enter → returned`。
//! 3. `WAIT_TIME` 程序：`beat` 返回 `Wake::At(until)`，未到点 tick 不推进，到点续跑 `Returned`。
//! 4. `Resized` / `Focused` 窗口事件经输入桥被接受但按 shell 语义入队（不破坏等待态）；
//!    `resize_canvas` 同步合成器画布尺寸。

#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;

use rusera_desktop::{
    parse_script, run_script, ConsoleFrameComposer, CountingPresenter, NativeSession, PumpOptions,
    Terminal, Wake, WindowConfig, WindowPump,
};
use rusera_present::{ComposerConfig, WaitState};
use rusera_vm_exec::{FuncMeta, ProgramBuilder, Site, NO_EXPR, OP_RETURN, OP_WAIT_TIME};
use rusera_vm_input::{ElementState, InputEvent, KeyEvent, Modifiers, VirtualKey};
use rusera_vm_session::WaitKind;
use winit::dpi::PhysicalSize;
use winit::event::{Ime, WindowEvent};

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/title_wait.erim")
}

fn opts() -> PumpOptions {
    PumpOptions {
        entry: None,
        budget_per_step: 1_000_000,
        max_frames: 0,
        max_steps: 100,
        capture_final: false,
        now_start_ms: 0,
    }
}

fn cfg() -> WindowConfig {
    WindowConfig {
        title: "script-flow-test".to_string(),
        width: 320,
        height: 240,
        shot: None,
        live: true,
    }
}

fn composer() -> ConsoleFrameComposer {
    ConsoleFrameComposer::new(ComposerConfig::new(320, 240))
}

fn title_wait_pump() -> (WindowPump<NativeSession>, CountingPresenter) {
    let bytes = fs::read(fixture_path()).expect("read fixtures/title_wait.erim");
    let mut session = NativeSession::new();
    session.set_budget(1_000_000);
    let info = session
        .load_flat_bytes(&bytes)
        .expect("load title_wait erim");
    assert_eq!(info.kind, "erim");
    assert_eq!(info.entry_name, "SYSTEM_TITLE");
    (
        WindowPump::new(session, composer(), opts(), cfg()),
        CountingPresenter::default(),
    )
}

fn return_key() -> InputEvent {
    InputEvent::Key(KeyEvent {
        key: VirtualKey::RETURN,
        modifiers: Modifiers::NONE,
        state: ElementState::Pressed,
        text: Vec::new(),
        repeat: false,
    })
}

#[test]
fn window_pump_waits_for_input_ignores_ime_preedit_and_resumes_after_enter() {
    let (mut wp, mut presenter) = title_wait_pump();

    // 初拍：PRINT 产出标题行 → WAIT_INPUT → AwaitingInput。
    let b0 = wp.beat(0, &mut presenter).expect("beat 0");
    assert_eq!(b0.terminal, Some(Terminal::AwaitingInput));
    assert_eq!(b0.wake, Wake::Input);
    assert!(b0.presented, "首帧应被呈现");
    assert!(b0.finished.is_none());
    assert_eq!(wp.wait_state(), WaitState::AwaitingInput);
    assert_eq!(wp.schedule(), Wake::Input, "等输入期间不空转");
    let lines: Vec<String> = wp.session().lines().iter().map(|l| l.text()).collect();
    assert!(lines.iter().any(|t| t == "hello-title"), "lines={lines:?}");
    let frames0 = wp.frames();
    assert_eq!(frames0, 1);
    assert_eq!(presenter.frames, 1);

    // IME 预编辑不送内核、不入队。
    assert!(!wp.push_window_event(&WindowEvent::Ime(Ime::Preedit(
        "7".to_string(),
        Some((0, 1))
    ))));
    assert_eq!(wp.session().queue_len(), 0);

    // IME 提交 "7"：进入归一事件队列；拍一次仍停在等待（行缓冲未提交）。
    assert!(wp.push_window_event(&WindowEvent::Ime(Ime::Commit("7".to_string()))));
    let b1 = wp.beat(100, &mut presenter).expect("beat 100");
    assert_eq!(b1.terminal, Some(Terminal::AwaitingInput));
    assert!(b1.finished.is_none());
    assert_eq!(wp.frames(), frames0, "等输入不改变画面 → 不重复呈现");
    assert_eq!(wp.session().queue_len(), 0, "flush 后队列已排空");

    // 等输入期间空转多拍不推进执行。
    let exec_before = wp.session().total_executed();
    let b2 = wp.beat(500, &mut presenter).expect("beat 500");
    assert_eq!(b2.terminal, Some(Terminal::AwaitingInput));
    assert_eq!(
        wp.session().total_executed(),
        exec_before,
        "WaitInput 期间无输入不执行指令"
    );

    // Enter 提交行缓冲 → 续跑 RETURN 7。
    wp.push_input(return_key());
    let b3 = wp.beat(600, &mut presenter).expect("beat 600");
    assert!(
        matches!(b3.terminal, Some(Terminal::Returned { int: Some(7) })),
        "terminal={:?}",
        b3.terminal
    );
    let fin = b3.finished.expect("finished report");
    assert_eq!(fin.terminal, "returned");
    assert_eq!(fin.return_int, Some(7));
    assert_eq!(wp.schedule(), Wake::Input, "终态后不再调度");

    // 终态幂等：再拍原样回报，不再呈现、不再执行。
    let calls = wp.pump_calls();
    let b4 = wp.beat(700, &mut presenter).expect("beat after finish");
    assert_eq!(b4.terminal, b3.terminal);
    assert!(b4.finished.is_some());
    assert!(!b4.presented);
    assert_eq!(wp.pump_calls(), calls);

    let report = wp.report(0, "test-presenter").expect("report");
    assert_eq!(report.terminal, "returned");
    assert_eq!(report.return_int, Some(7));
    assert_eq!(report.entry, "SYSTEM_TITLE");
    assert!(report
        .line()
        .starts_with("RESULT=OK entry=SYSTEM_TITLE terminal=returned return_int=7"));
}

#[test]
fn script_driver_runs_title_wait_fixture_with_cpu_presenter() {
    let (mut wp, mut presenter) = title_wait_pump();
    let ops = parse_script("wait:1000,text:7,enter,wait:100").expect("parse script");
    let (report, log) = run_script(&mut wp, &mut presenter, &ops, 0).expect("run script");
    assert_eq!(report.terminal, "returned");
    assert_eq!(report.return_int, Some(7));
    assert_eq!(report.presenter, "cpu-count");
    assert!(report.frames_presented >= 1);
    assert_eq!(presenter.frames, report.frames_presented);

    let joined = log.join("\n");
    assert!(
        joined.contains("op=init terminal=awaiting_input wake=input"),
        "{joined}"
    );
    assert!(
        joined.contains("op=text:7 terminal=awaiting_input"),
        "{joined}"
    );
    assert!(
        joined.contains("op=enter terminal=returned") && joined.contains("finished=true"),
        "{joined}"
    );
    let lines: Vec<String> = wp.session().lines().iter().map(|l| l.text()).collect();
    assert!(lines.iter().any(|t| t == "hello-title"), "lines={lines:?}");
}

#[test]
fn wait_time_wakes_only_when_due() {
    // SYSTEM_TITLE: WAIT_TIME 1000 + RETURN
    let mut b = ProgramBuilder::new();
    let ms = b.int_const(1000);
    b.add_func(FuncMeta {
        name: "SYSTEM_TITLE".to_string(),
        entry: 0,
        end: 2,
        local_int: 0,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    });
    b.add_stmt(OP_WAIT_TIME, Site::WaitTime { expr: ms });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let bytes = b.encode().expect("encode");

    let mut session = NativeSession::new();
    session.set_budget(1_000_000);
    session
        .load_flat_bytes(&bytes)
        .expect("load wait_time erim");
    let mut wp = WindowPump::new(session, composer(), opts(), cfg());
    let mut presenter = CountingPresenter::default();

    let b0 = wp.beat(0, &mut presenter).expect("beat 0");
    assert_eq!(b0.terminal, Some(Terminal::AwaitingTime));
    assert_eq!(
        wp.session().waiting(),
        Some(WaitKind::Time { until_ms: 1000 })
    );
    assert_eq!(b0.wake, Wake::At(1000));
    assert_eq!(wp.schedule(), Wake::At(1000));
    assert_eq!(wp.wait_state(), WaitState::AwaitingTime { until_ms: 1000 });

    // 未到点：不推进执行。
    let before = wp.session().total_executed();
    let b1 = wp.beat(999, &mut presenter).expect("beat 999");
    assert_eq!(b1.terminal, Some(Terminal::AwaitingTime));
    assert_eq!(wp.session().total_executed(), before);
    assert_eq!(wp.schedule(), Wake::At(1000));

    // 到点：续跑至 RETURN。
    let b2 = wp.beat(1000, &mut presenter).expect("beat 1000");
    assert!(matches!(b2.terminal, Some(Terminal::Returned { .. })));
    assert_eq!(b2.wake, Wake::Input);
    let report = wp.report(0, "test-presenter").expect("report");
    assert_eq!(report.terminal, "returned");
}

#[test]
fn resize_and_focus_are_enqueued_as_shell_events_without_disturbing_wait() {
    let (mut wp, mut presenter) = title_wait_pump();
    let b0 = wp.beat(0, &mut presenter).expect("beat 0");
    assert_eq!(b0.terminal, Some(Terminal::AwaitingInput));

    assert!(wp.push_window_event(&WindowEvent::Resized(PhysicalSize::new(640, 480))));
    wp.resize_canvas(640, 480);
    assert_eq!(wp.composer().config().canvas_width, 640);
    assert_eq!(wp.composer().config().canvas_height, 480);
    assert!(wp.push_window_event(&WindowEvent::Focused(true)));

    let b1 = wp.beat(100, &mut presenter).expect("beat 100");
    assert_eq!(
        b1.terminal,
        Some(Terminal::AwaitingInput),
        "Resized/Focused 不应打断等待态"
    );
    assert_eq!(wp.session().queue_len(), 0, "泵一拍会排空队列");
    assert_eq!(wp.wait_state(), WaitState::AwaitingInput);
}

#[test]
fn goto_title_reaches_window_pump_and_runs_synchronous_clear_chain() {
    // 初拍进入 AwaitingInput（title_wait fixture：PRINT hello-title + WAIT_INPUT）。
    let (mut wp, mut presenter) = title_wait_pump();
    let b0 = wp.beat(0, &mut presenter).expect("beat 0");
    assert_eq!(b0.terminal, Some(Terminal::AwaitingInput));

    // WindowPump 主链：PumpSession::pump_goto_title → NativeSession::goto_title。
    // 首次调用当拍执行同步清场闭环（Session::goto_title hooks + host 清场 + 壳层投影清空）。
    let done = wp.goto_title().expect("WindowPump::goto_title");
    assert!(done, "NativeSession 应执行回标题");
    assert!(
        wp.session().lines().is_empty(),
        "回标题后壳层显示投影应清空"
    );

    // CLI `--script` 的 goto_title op 解析（执行臂经 run_script 与 Input 臂同构；
    // 端到端补拍重入受 runtime/exec 调用栈复位缺口阻塞。
    let ops = parse_script("goto_title").expect("parse goto_title");
    assert_eq!(ops.len(), 1);
}
