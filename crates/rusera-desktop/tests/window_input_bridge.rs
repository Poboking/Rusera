//! `tests/window_input_bridge.rs` — 桌面窗口输入桥（winit → `rusera-vm-input` → 会话输入队列）
//! 与 `--live` 门控的 headless 定向用例。
//!
//! 覆盖：
//! - 开屏菜单：`rawn winit 键` 经 `InputBridge` 入队 → `flush` 翻译 `Choice(1)` / `Choice(0)`，
//!   窗口泵（`pump_begin` / `pump_step`）在 `--live` 下能跨 `AwaitingInput` 继续推进；
//!   `Choice(0) → Initialize → EVENTFIRST 缺失` 的 Fault 照实断言（fixture 边界，不掩盖）。
//! - `WAIT_INPUT` 行缓冲：IME 提交、可打印键、方向键（不进缓冲）、Backspace 删字符、Enter 提交
//!   `Line`、`pump_step` 续跑至 `RETURN 7`；`ScriptFinished` 事件与 `Returned{int:Some(7)}` 终态。

use std::path::PathBuf;

use rusera_desktop::input_bridge::InputBridge;
use rusera_desktop::{NativeSession, PumpSession, SessionError, SessionEvent, Terminal};
use rusera_present::WaitState;
use rusera_vm_exec::{FuncMeta, ProgramBuilder, Site, OP_PRINT, OP_RETURN, OP_WAIT_INPUT};
use rusera_vm_input::{ElementState, InputEvent, VirtualKey};
use rusera_vm_session::{SessionState, WaitKind};
use winit::event::{ElementState as WinitElementState, Ime, WindowEvent};
use winit::keyboard::{KeyCode as WinitKeyCode, ModifiersState, PhysicalKey as WinitPhysicalKey};

fn fixture(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(rel)
}

fn key_raw(
    code: WinitKeyCode,
    state: WinitElementState,
    text: Option<&str>,
    repeat: bool,
    modifiers: ModifiersState,
) -> rusera_vm_input::RawInputEvent {
    rusera_desktop::input_bridge::raw_key(
        WinitPhysicalKey::Code(code),
        state,
        text,
        repeat,
        modifiers,
    )
}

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

/// `SYSTEM_TITLE: PRINT "hello-title" + WAIT_INPUT + RETURN 7`（与
/// `rusera-vm-session/tests/session_flow.rs::build_title_wait` 同形）。
fn build_title_wait_bytes() -> Vec<u8> {
    let mut b = ProgramBuilder::new();
    let form = b.template_form("hello-title", &[]);
    let seven = b.int_const(7);
    b.add_func(meta("SYSTEM_TITLE", 0, 3));
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form,
            newline: true,
            wait: false,
        },
    );
    b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.add_stmt(OP_RETURN, Site::Return { expr: seven });
    b.encode().expect("encode erim")
}

#[test]
fn bridge_digit_keys_drive_opening_menu_choice_through_pump_loop() {
    let mut session = NativeSession::new();
    session.set_budget(1_000_000);
    let info = session
        .load_dir(&fixture("kernel-m0/erbc-out"))
        .expect("load fixture");
    assert_eq!(info.entry_name, "SYSTEM_TITLE");
    assert_eq!(session.waiting(), Some(WaitKind::OpeningMenu));
    assert_eq!(session.wait_state(), WaitState::AwaitingInput);

    let first = session
        .pump_begin("SYSTEM_TITLE", 1_000_000, 0)
        .expect("pump_begin");
    assert_eq!(first.terminal, Some(Terminal::AwaitingInput));
    assert!(session
        .take_events()
        .iter()
        .any(|e| matches!(e, SessionEvent::InputRequested { .. })));

    let bridge = InputBridge::new();

    // 真正未建模的键（Convert）不入队、不产生事件。
    assert!(bridge
        .push_raw(
            &mut session,
            key_raw(
                WinitKeyCode::Convert,
                WinitElementState::Pressed,
                None,
                false,
                ModifiersState::empty()
            )
        )
        .is_none());
    assert_eq!(session.queue_len(), 0);

    // 数字键 1（winit 键码）→ 归一 Key → 入队；flush 翻译 Choice(1) 提交 1 条。
    let ev = bridge
        .push_raw(
            &mut session,
            key_raw(
                WinitKeyCode::Digit1,
                WinitElementState::Pressed,
                Some("1"),
                false,
                ModifiersState::empty(),
            ),
        )
        .expect("Digit1 → VK_1");
    let InputEvent::Key(k) = ev else {
        panic!("expected Key input event");
    };
    assert_eq!(k.key, VirtualKey::from_u8(b'1'));
    assert_eq!(k.text, vec![b'1' as u16]);
    assert_eq!(session.queue_len(), 1);
    assert_eq!(bridge.flush(&mut session), 1, "开屏菜单数字键翻译 Choice");
    assert_eq!(session.queue_len(), 0);

    // 窗口泵在 live 下跨 AwaitingInput：tick 消费 Choice(1)，仍停在开屏菜单。
    let step = session
        .pump_step(1_000_000, 1)
        .expect("tick after Choice(1)");
    assert_eq!(step.terminal, Some(Terminal::AwaitingInput));
    assert_eq!(session.waiting(), Some(WaitKind::OpeningMenu));
    assert_eq!(session.state(), Some(SessionState::WaitInput));
    assert!(session
        .take_events()
        .iter()
        .any(|e| matches!(e, SessionEvent::InputRequested { .. })));

    // 数字键 0 → Choice(0) → 新游戏 → Initialize（非终态，窗口继续跑）。
    let ev = bridge
        .push_raw(
            &mut session,
            key_raw(
                WinitKeyCode::Digit0,
                WinitElementState::Pressed,
                Some("0"),
                false,
                ModifiersState::empty(),
            ),
        )
        .expect("Digit0 → VK_0");
    assert!(matches!(ev, InputEvent::Key(_)));
    assert_eq!(bridge.flush(&mut session), 1);
    let step = session
        .pump_step(1_000_000, 2)
        .expect("tick after Choice(0)");
    assert_eq!(step.terminal, None);
    assert_eq!(session.state(), Some(SessionState::Initialize));
    assert_eq!(session.waiting(), None);
    assert_eq!(session.wait_state(), WaitState::Running);

    // fixture 无 EVENTFIRST：下一拍派发即 Script Fault（真实 erbc 边界，照实断言）。
    let err = session
        .pump_step(1_000_000, 3)
        .expect_err("EVENTFIRST 缺失 → Script fault");
    assert!(
        matches!(err, SessionError::Script(_)),
        "unexpected: {err:?}"
    );
    assert_eq!(session.state(), Some(SessionState::Fault));
    assert_eq!(session.wait_state(), WaitState::Idle);
    assert!(session.fault().is_some());
    assert!(session
        .take_events()
        .iter()
        .any(|e| matches!(e, SessionEvent::Log { message } if message.starts_with("fault:"))));
}

#[test]
fn bridge_ime_keys_backspace_enter_drive_wait_input_line_through_pump_step() {
    let bytes = build_title_wait_bytes();
    let mut session = NativeSession::new();
    session.set_budget(1_000_000);
    let info = session.load_flat_bytes(&bytes).expect("load erim");
    assert_eq!(info.kind, "erim");
    assert_eq!(info.entry_name, "SYSTEM_TITLE");
    assert_eq!(session.state(), Some(SessionState::WaitInput));
    assert_eq!(session.waiting(), Some(WaitKind::Input));
    assert_eq!(session.wait_state(), WaitState::AwaitingInput);
    assert_eq!(session.lines()[0].text(), "hello-title");

    let first = session
        .pump_begin("SYSTEM_TITLE", 1_000_000, 0)
        .expect("pump_begin");
    assert_eq!(first.terminal, Some(Terminal::AwaitingInput));
    assert!(session
        .take_events()
        .iter()
        .any(|e| matches!(e, SessionEvent::InputRequested { .. })));

    let mut bridge = InputBridge::new();
    bridge.set_modifiers(ModifiersState::empty());

    // 1) IME 提交 "命"（走 winit WindowEvent，非 raw 直注）
    let ev = bridge
        .push_window_event(&mut session, &WindowEvent::Ime(Ime::Commit("命".into())))
        .expect("Ime::Commit");
    assert_eq!(
        ev,
        InputEvent::ImeCommit {
            text: "命".encode_utf16().collect()
        }
    );

    // 2) 可打印键 a（winit 文本 "a"）
    let ev = bridge
        .push_raw(
            &mut session,
            key_raw(
                WinitKeyCode::KeyA,
                WinitElementState::Pressed,
                Some("a"),
                false,
                ModifiersState::SHIFT,
            ),
        )
        .expect("KeyA → VK_A");
    let InputEvent::Key(k) = &ev else {
        panic!("expected Key");
    };
    assert_eq!(k.key, VirtualKey::from_u8(b'A'));
    assert_eq!(k.text, vec![b'a' as u16]);
    assert!(k.modifiers.shift);

    // 3) 方向键（不产生文本，不进行缓冲）
    let ev = bridge
        .push_raw(
            &mut session,
            key_raw(
                WinitKeyCode::ArrowLeft,
                WinitElementState::Pressed,
                None,
                false,
                ModifiersState::SHIFT,
            ),
        )
        .expect("ArrowLeft → VK_LEFT");
    let InputEvent::Key(k) = &ev else {
        panic!("expected Key");
    };
    assert_eq!(k.key, VirtualKey::from_u8(0x25));
    assert!(k.text.is_empty());

    // 4) Enter 抬起：入队但不提交（行缓冲翻译只看 Pressed）
    let ev = bridge
        .push_raw(
            &mut session,
            key_raw(
                WinitKeyCode::Enter,
                WinitElementState::Released,
                Some("\r"),
                false,
                ModifiersState::empty(),
            ),
        )
        .expect("Enter release");
    assert!(matches!(ev, InputEvent::Key(ref k) if k.state == ElementState::Released));

    // 5) Backspace：删掉 "a"，留 "命"
    let ev = bridge
        .push_raw(
            &mut session,
            key_raw(
                WinitKeyCode::Backspace,
                WinitElementState::Pressed,
                None,
                false,
                ModifiersState::empty(),
            ),
        )
        .expect("Backspace");
    assert!(matches!(ev, InputEvent::Key(ref k) if k.key == VirtualKey::BACK));

    // 6) Enter 按下：提交 Line("命") 给会话
    let ev = bridge
        .push_raw(
            &mut session,
            key_raw(
                WinitKeyCode::Enter,
                WinitElementState::Pressed,
                Some("\r"),
                false,
                ModifiersState::empty(),
            ),
        )
        .expect("Enter press");
    assert!(matches!(ev, InputEvent::Key(ref k) if k.key == VirtualKey::RETURN));

    assert_eq!(session.queue_len(), 6, "6 条可归一事件都已入队");
    // flush：只有 Enter 按下翻译成 Line；其余（IME/字符/方向键/抬起/退格）只改桌面行缓冲。
    assert_eq!(bridge.flush(&mut session), 1, "Enter 提交 1 条 Line");
    assert_eq!(session.queue_len(), 0);

    // 下一拍 pump_step：消费 Line → 续跑至 RETURN 7。
    let step = session
        .pump_step(1_000_000, 1)
        .expect("pump_step after Line");
    assert_eq!(step.terminal, Some(Terminal::Returned { int: Some(7) }));
    assert_eq!(session.state(), Some(SessionState::Finished));
    assert_eq!(session.wait_state(), WaitState::Returned);
    let events = session.take_events();
    assert!(
        events.iter().any(|e| matches!(
            e,
            SessionEvent::ScriptFinished {
                has_value: true,
                int: 7
            }
        )),
        "events: {events:?}"
    );

    // 终态幂等：再 pump_step 不再 tick，原样回报。
    let again = session
        .pump_step(1_000_000, 2)
        .expect("idempotent terminal");
    assert_eq!(again.terminal, Some(Terminal::Returned { int: Some(7) }));
    assert_eq!(again.executed_total, step.executed_total);
}
