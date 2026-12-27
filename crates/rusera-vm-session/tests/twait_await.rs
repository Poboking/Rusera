//! W19-L2 定向单测：Session ↔ TWAIT/AWAIT 接线（契约 §3/§4）。
//!
//! 手工 `ProgramBuilder` 构造 `OP_TWAIT`/`OP_AWAIT`（runtime lowering 由
//! `rusera-vm-runtime/tests/*` 覆盖），验证 Session 的 WaitSpec / tick_wait_input /
//! tick_wait_time 路径：
//! - TWAIT 第2参=0（EnterKey）：键提交即走、超时照走，均不写 RESULT；
//! - TWAIT 第2参!=0（Void）：键提交被忽略，仅超时推进；
//! - AWAIT：`WaitKind::Time` 到点续跑。
//!
//! 锚：C# `FunctionIdentifier.cs:808-824`、`EmueraConsole.cs:1417-1420`、
//! `FunctionIdentifier.cs:2581-2606`；Kotlin `StatementExecutor.kt:727-764,1236-1259`。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    FlatImage, FuncMeta, ProgramBuilder, Site, VarRef, WaitSpec, NO_EXPR, OP_AWAIT, OP_RETURN,
    OP_TWAIT,
};
use rusera_vm_input::event::{ElementState, InputEvent as VmInputEvent, KeyEvent};
use rusera_vm_input::keymap::{Modifiers, VirtualKey};
use rusera_vm_session::{Session, SessionOptions, SessionState, WaitKind};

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

fn opts(entry: &str, max_instructions: u64) -> SessionOptions {
    SessionOptions {
        entry: entry.to_string(),
        max_instructions,
        ..SessionOptions::default()
    }
}

/// `TWAIT time,form` → `RETURN GlobalInt(0)`（TWAIT 不写 RESULT，返回恒为 0）。
fn build_twait(time: i64, form: i64) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let t = b.int_const(time);
    let f = b.int_const(form);
    b.add_func(meta("SYSTEM_TITLE", 0, 2));
    b.add_stmt(OP_TWAIT, Site::TWait { time: t, form: f });
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    b.finish().expect("valid image")
}

/// `AWAIT ms` → `RETURN`。
fn build_await(ms: i64) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let e = b.int_const(ms);
    b.add_func(meta("SYSTEM_TITLE", 0, 2));
    b.add_stmt(OP_AWAIT, Site::Await { expr: e });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.finish().expect("valid image")
}

fn return_press() -> VmInputEvent {
    VmInputEvent::Key(KeyEvent {
        key: VirtualKey::RETURN,
        modifiers: Modifiers::NONE,
        state: ElementState::Pressed,
        text: Vec::new(),
        repeat: false,
    })
}

#[test]
fn twait_enter_form_key_submits_and_finishes_without_result() {
    let mut s = Session::from_image(build_twait(1000, 0), opts("SYSTEM_TITLE", 100_000))
        .expect("session opens");
    assert_eq!(s.state(), SessionState::WaitInput);
    assert_eq!(s.waiting(), Some(WaitKind::Input));
    assert_eq!(
        s.wait_spec(),
        Some(&WaitSpec::TimedAnyKey { timeout_ms: 1000 })
    );

    let done = s.feed_vm_event(&return_press(), 10).expect("feed return");
    assert_eq!(done.state, SessionState::Finished);
    // TWAIT 不写 RESULT：GlobalInt(0) 保持 0。
    assert_eq!(s.finished_value(), Some(0));
}

#[test]
fn twait_enter_form_timeout_proceeds_without_result() {
    let mut s = Session::from_image(build_twait(40, 0), opts("SYSTEM_TITLE", 100_000))
        .expect("session opens");
    assert_eq!(
        s.wait_spec(),
        Some(&WaitSpec::TimedAnyKey { timeout_ms: 40 })
    );

    let before = s.tick(39).expect("before deadline");
    assert_eq!(before.state, SessionState::WaitInput);

    let done = s.tick(40).expect("at deadline");
    assert_eq!(done.state, SessionState::Finished);
    assert_eq!(s.finished_value(), Some(0));
}

#[test]
fn twait_void_form_ignores_key_and_only_timeout_advances() {
    let mut s = Session::from_image(build_twait(50, 1), opts("SYSTEM_TITLE", 100_000))
        .expect("session opens");
    assert_eq!(s.wait_spec(), Some(&WaitSpec::Void { timeout_ms: 50 }));

    // Void 形态：Return 提交被忽略，仍在等待。
    let fed = s.feed_vm_event(&return_press(), 10).expect("feed return");
    assert_eq!(fed.state, SessionState::WaitInput);
    assert_eq!(s.waiting(), Some(WaitKind::Input));

    let before = s.tick(49).expect("before deadline");
    assert_eq!(before.state, SessionState::WaitInput);

    let done = s.tick(50).expect("at deadline");
    assert_eq!(done.state, SessionState::Finished);
    assert_eq!(s.finished_value(), Some(0));
}

#[test]
fn await_time_wait_yields_until_deadline_then_resumes() {
    let mut s = Session::from_image(build_await(100), opts("SYSTEM_TITLE", 100_000))
        .expect("session opens");
    assert_eq!(s.state(), SessionState::WaitInput);
    assert_eq!(s.waiting(), Some(WaitKind::Time { until_ms: 100 }));

    let before = s.tick(99).expect("before deadline");
    assert_eq!(before.state, SessionState::WaitInput);

    let done = s.tick(100).expect("at deadline");
    assert_eq!(done.state, SessionState::Finished);
}
