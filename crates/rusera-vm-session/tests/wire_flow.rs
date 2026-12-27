//! W2-wire 定向单测：Session ↔ HostBundle / WaitMachine / WaitSpec 接线（契约 §14）。
//! 手工 `ProgramBuilder` 构造 WAIT_INPUT 语句 + `set_wait_spec`（runtime lowering 的
//! INPUT/WAIT 族仍是 deferred gap，真实 erbc 暂走不到这些语句）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    FlatImage, FuncMeta, ProgramBuilder, Site, VarRef, WaitSpec, NO_EXPR, OP_ASSIGN, OP_PRINTV,
    OP_RETURN, OP_WAIT_INPUT,
};
use rusera_vm_host::HostBundle;
use rusera_vm_input::event::{ElementState, InputEvent as VmInputEvent, KeyEvent, MouseButton};
use rusera_vm_input::keymap::{Modifiers, VirtualKey};
use rusera_vm_input::wait::HitRegion;
use rusera_vm_session::{InputEvent, Session, SessionEvent, SessionOptions, SessionState, WaitKind};
use rusera_vm_types::Value;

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

/// SYSTEM_TITLE：`WAIT_INPUT`（带 spec）→ `PRINTV RESULT:0`（换行）→ `RETURN`。
fn build_int_wait(spec: WaitSpec) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    b.add_func(meta("SYSTEM_TITLE", 0, 3));
    let pc = b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.set_wait_spec(pc, spec);
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(
        OP_PRINTV,
        Site::PrintValue {
            expr: g,
            newline: true,
            wait: false,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.finish().expect("valid image")
}

/// SYSTEM_TITLE：`WAIT_INPUT`（带 spec）→ `PRINTV RESULTS:0`（换行）→ `RETURN`。
fn build_str_wait(spec: WaitSpec) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(0, 1);
    b.add_func(meta("SYSTEM_TITLE", 0, 3));
    let pc = b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.set_wait_spec(pc, spec);
    let g = b.var_expr(VarRef::GlobalStr(0));
    b.add_stmt(
        OP_PRINTV,
        Site::PrintValue {
            expr: g,
            newline: true,
            wait: false,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.finish().expect("valid image")
}

/// SYSTEM_TITLE：`WAIT_INPUT`（带 spec）→ `RETURN RESULT:0`（GlobalInt(0)）。
fn build_wait_return_int(spec: WaitSpec) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    b.add_func(meta("SYSTEM_TITLE", 0, 2));
    let pc = b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.set_wait_spec(pc, spec);
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    b.finish().expect("valid image")
}

// ---------- 1. 数值等待：规格暴露 + 输入 → RESULT:0 写回 ----------

#[test]
fn number_wait_exposes_spec_and_writes_result() {
    let spec = WaitSpec::Number {
        min: 1,
        max: 10,
        timeout_ms: 0,
    };
    let mut s = Session::from_image(build_int_wait(spec.clone()), opts("SYSTEM_TITLE", 100_000))
        .expect("session opens");
    assert_eq!(s.state(), SessionState::WaitInput);
    assert_eq!(s.waiting(), Some(WaitKind::Input));
    assert_eq!(s.wait_spec(), Some(&spec));
    assert!(s.wait_machine().is_waiting());
    assert_eq!(s.total_executed(), 1);
    assert!(s
        .events()
        .iter()
        .any(|e| matches!(e, SessionEvent::InputWait { spec: s, .. } if s == &spec)));

    s.submit_input(InputEvent::Line("5".to_string()));
    let done = s.tick(10).expect("resume tick");
    assert_eq!(done.state, SessionState::Finished);
    assert_eq!(s.state(), SessionState::Finished);
    assert_eq!(s.wait_spec(), None);
    assert_eq!(s.take_console_text(), "5\n5\n"); // W21 lead：回显 "5\n" + 脚本打印 "5\n"
    assert_eq!(s.total_executed(), 3);
}

#[test]
fn invalid_and_out_of_range_number_keep_waiting() {
    let spec = WaitSpec::Number {
        min: 1,
        max: 10,
        timeout_ms: 0,
    };
    let mut s = Session::from_image(build_int_wait(spec.clone()), opts("SYSTEM_TITLE", 100_000))
        .expect("session opens");

    s.submit_input(InputEvent::Line("abc".to_string()));
    let r1 = s.tick(10).expect("invalid tick");
    assert_eq!(r1.state, SessionState::WaitInput);
    assert_eq!(s.wait_spec(), Some(&spec));

    s.submit_input(InputEvent::Line("99".to_string()));
    let r2 = s.tick(20).expect("out of range tick");
    assert_eq!(r2.state, SessionState::WaitInput);

    s.submit_input(InputEvent::Line("3".to_string()));
    let r3 = s.tick(30).expect("valid tick");
    assert_eq!(r3.state, SessionState::Finished);
    assert_eq!(s.take_console_text(), "3\n3\n"); // 仅合法交付回显（abc/99 均未交付）
}

// ---------- 2. 文本等待：截断与超时 ----------

#[test]
fn text_wait_truncates_legacy_line() {
    let spec = WaitSpec::Text {
        max_len: 4,
        timeout_ms: 2_000,
    };
    let mut s = Session::from_image(build_str_wait(spec.clone()), opts("SYSTEM_TITLE", 100_000))
        .expect("session opens");
    assert_eq!(s.wait_spec(), Some(&spec));
    s.submit_input(InputEvent::Line("hello".to_string()));
    let done = s.tick(10).expect("resume tick");
    assert_eq!(done.state, SessionState::Finished);
    assert_eq!(s.take_console_text(), "hell\nhell\n"); // 回显截断后的生效文本 "hell"
}

#[test]
fn text_wait_timeout_writes_empty_at_deadline() {
    let spec = WaitSpec::Text {
        max_len: 8,
        timeout_ms: 1_000,
    };
    let mut s = Session::from_image(build_str_wait(spec.clone()), opts("SYSTEM_TITLE", 100_000))
        .expect("session opens");
    assert_eq!(s.wait_spec(), Some(&spec));

    let idle = s.tick(999).expect("before deadline");
    assert_eq!(idle.state, SessionState::WaitInput);
    assert_eq!(idle.executed, 0);

    let done = s.tick(1_000).expect("at deadline");
    assert_eq!(done.state, SessionState::Finished);
    assert_eq!(s.take_console_text(), "\n");
    assert_eq!(s.total_executed(), 3);
}

// ---------- 3. AnyKey / WaitKey / Click ----------

#[test]
fn anykey_wait_legacy_compat_cancel_and_line() {
    let mut s = Session::from_image(
        build_wait_return_int(WaitSpec::AnyKey),
        opts("SYSTEM_TITLE", 100_000),
    )
    .expect("session opens");
    assert_eq!(s.state(), SessionState::WaitInput);
    assert_eq!(s.wait_spec(), Some(&WaitSpec::AnyKey));

    s.submit_input(InputEvent::Cancel);
    let c = s.tick(10).expect("cancel tick");
    assert_eq!(c.state, SessionState::WaitInput);
    assert_eq!(s.input_len(), 0);

    s.submit_input(InputEvent::Line("x".to_string()));
    let done = s.tick(20).expect("line tick");
    assert_eq!(done.state, SessionState::Finished);
    assert_eq!(s.waiting(), None);
}

#[test]
fn waitkey_wait_via_vm_key_event() {
    let mut s = Session::from_image(
        build_wait_return_int(WaitSpec::WaitKey),
        opts("SYSTEM_TITLE", 100_000),
    )
    .expect("session opens");
    assert_eq!(s.wait_spec(), Some(&WaitSpec::WaitKey));

    let key = VmInputEvent::Key(KeyEvent {
        key: VirtualKey::LETTER_A,
        modifiers: Modifiers::NONE,
        state: ElementState::Pressed,
        text: Vec::new(),
        repeat: false,
    });
    let done = s.feed_vm_event(&key, 10).expect("feed key");
    assert_eq!(done.state, SessionState::Finished);
    assert_eq!(s.finished_value(), Some(VirtualKey::LETTER_A.code_i64()));
}

#[test]
fn click_wait_accepts_left_press_inside_region_only() {
    let spec = WaitSpec::Click {
        regions: vec![HitRegion::new(42, 10, 20, 100, 50)],
    };
    let mut s = Session::from_image(
        build_wait_return_int(spec.clone()),
        opts("SYSTEM_TITLE", 100_000),
    )
    .expect("session opens");
    assert_eq!(s.wait_spec(), Some(&spec));

    // 指针移到命中区内。
    let moved = VmInputEvent::PointerMoved { x: 50, y: 40 };
    assert_eq!(
        s.feed_vm_event(&moved, 10).expect("move").state,
        SessionState::WaitInput
    );

    // 松开 / 右键按下均不应成立（Click 只认 Left+id）。
    let release = VmInputEvent::MouseInput {
        state: ElementState::Released,
        button: MouseButton::Left,
    };
    assert_eq!(
        s.feed_vm_event(&release, 20).expect("release").state,
        SessionState::WaitInput
    );
    let right = VmInputEvent::MouseInput {
        state: ElementState::Pressed,
        button: MouseButton::Right,
    };
    assert_eq!(
        s.feed_vm_event(&right, 30).expect("right").state,
        SessionState::WaitInput
    );

    let left = VmInputEvent::MouseInput {
        state: ElementState::Pressed,
        button: MouseButton::Left,
    };
    let done = s.feed_vm_event(&left, 40).expect("left press");
    assert_eq!(done.state, SessionState::Finished);
    assert_eq!(s.finished_value(), Some(42));
}

// ---------- 4. 会话宿主注入：有状态内建结果来自 HostBundle ----------

fn build_host_program() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let lo = b.int_const(1);
    let hi = b.int_const(100);
    let rand_call = b.add_func_call("RAND", &[lo, hi]);
    let time_call = b.add_func_call("GETTIME", &[]);
    b.add_func(meta("SYSTEM_TITLE", 0, 1));
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.add_func(meta("MAIN", 1, 3));
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: rand_call,
        },
    );
    let g0 = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g0 });
    b.add_func(meta("TIME", 3, 5));
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: time_call,
        },
    );
    let g1 = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g1 });
    b.finish().expect("valid image")
}

#[test]
fn session_stateful_builtins_use_injected_host() {
    let mut s = Session::from_image(build_host_program(), opts("SYSTEM_TITLE", 100_000))
        .expect("session opens");
    assert_eq!(s.state(), SessionState::Finished);

    s.host_mut().seed_rng(555);
    let r = s.call_function("MAIN", 0).expect("MAIN");
    let got_rand = r.returned.expect("int return");
    let mut probe = HostBundle::new();
    probe.seed_rng(555);
    let expected_rand = probe
        .invoke_stateful_named("RAND", &[Some(Value::Int(1)), Some(Value::Int(100))])
        .expect("RAND on host");
    assert_eq!(Value::Int(got_rand), expected_rand);

    s.host_mut().set_now(1_700_000_000_000);
    let t = s.call_function("TIME", 0).expect("TIME");
    let got_time = t.returned.expect("int return");
    let mut probe = HostBundle::new();
    probe.set_now(1_700_000_000_000);
    let expected_time = probe
        .invoke_stateful_named("GETTIME", &[])
        .expect("GETTIME on host");
    assert_eq!(Value::Int(got_time), expected_time);
    assert!(got_time >= 1_700_000_000);
}

fn typed_key(key: VirtualKey, ch: Option<char>, state: ElementState) -> VmInputEvent {
    VmInputEvent::Key(KeyEvent {
        key,
        modifiers: Modifiers::NONE,
        state,
        text: ch.map(|c| c as u16).into_iter().collect(),
        repeat: false,
    })
}

#[test]
fn text_timeout_cascade_reenters_next_wait_with_fresh_entered_time() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 1);
    b.add_func(meta("SYSTEM_TITLE", 0, 3));
    let first = b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.set_wait_spec(first, WaitSpec::Text { max_len: 8, timeout_ms: 100 });
    let second = b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.set_wait_spec(second, WaitSpec::Text { max_len: 8, timeout_ms: 100 });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let image = b.finish().expect("valid image");
    let mut s = Session::from_image(image, opts("SYSTEM_TITLE", 100_000)).expect("open");
    assert_eq!(s.state(), SessionState::WaitInput);
    assert_eq!(s.wait_spec(), Some(&WaitSpec::Text { max_len: 8, timeout_ms: 100 }));

    let at_first = s.tick(100).expect("first deadline");
    assert_eq!(at_first.state, SessionState::WaitInput);
    assert_eq!(s.wait_spec(), Some(&WaitSpec::Text { max_len: 8, timeout_ms: 100 }));
    let before_second = s.tick(199).expect("before second deadline");
    assert_eq!(before_second.state, SessionState::WaitInput);
    assert_eq!(before_second.executed, 0, "second wait must not inherit first wait deadline");
    let at_second = s.tick(200).expect("second deadline");
    assert_eq!(at_second.state, SessionState::Finished);
}

#[test]
fn pending_vm_key_events_preserve_text_draft_until_return() {
    let mut s = Session::from_image(
        build_str_wait(WaitSpec::Text { max_len: 8, timeout_ms: 0 }),
        opts("SYSTEM_TITLE", 100_000),
    )
    .expect("open");
    s.submit_input(InputEvent::Vm(typed_key(VirtualKey::LETTER_A, Some('a'), ElementState::Pressed)));
    s.submit_input(InputEvent::Vm(typed_key(
        VirtualKey::new(0x42).unwrap(),
        Some('b'),
        ElementState::Pressed,
    )));
    s.submit_input(InputEvent::Vm(typed_key(VirtualKey::RETURN, None, ElementState::Pressed)));
    let done = s.tick(10).expect("submit draft");
    assert_eq!(done.state, SessionState::Finished);
    assert_eq!(s.take_console_text(), "ab\nab\n");
}

#[test]
fn feed_vm_event_honors_text_timeout_before_processing_event() {
    let mut s = Session::from_image(
        build_str_wait(WaitSpec::Text { max_len: 8, timeout_ms: 100 }),
        opts("SYSTEM_TITLE", 100_000),
    )
    .expect("open");
    let late = typed_key(
        VirtualKey::new(0x58).unwrap(),
        Some('x'),
        ElementState::Pressed,
    );
    let report = s.feed_vm_event(&late, 100).expect("deadline event");
    assert_eq!(report.state, SessionState::Finished);
    assert_eq!(s.take_console_text(), "\n", "late event must be dropped; timeout submits empty text");
}
