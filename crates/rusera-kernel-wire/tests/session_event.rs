//! r14/r15：会话状态事件（信封 `ev_tag = 2`）线 DTO 的 roundtrip 与信封集成。
//!
//! 覆盖 15 个可编码变体（含 `WaitSpec` 八形态、`Click` 命中区、可选 Text、嵌套恢复标志，
//! 以及 r15 `InputConsumed` kind=15 的会话输入联合 4 变体 + Vm 富事件 8 变体）。

use rusera_kernel_wire::*;

fn text(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn sample_events() -> Vec<SessionEventWire> {
    vec![
        SessionEventWire::EntryStarted {
            entry: text("EVENTFIRST"),
        },
        SessionEventWire::StateChanged { from: 3, to: 1 },
        SessionEventWire::DefaultTitle,
        SessionEventWire::NewGameSelected,
        SessionEventWire::LoadGameRequested,
        SessionEventWire::BudgetExhausted { executed: 12345 },
        SessionEventWire::Finished {
            has_value: 1,
            value: 42,
        },
        SessionEventWire::Finished {
            has_value: 0,
            value: 0,
        },
        SessionEventWire::Aborted,
        SessionEventWire::Fault {
            message: text("boom"),
        },
        SessionEventWire::InputWait {
            spec: WaitSpecWire::Text {
                max_len: 20,
                timeout_ms: 5000,
            },
            macro_enabled: 1,
            has_prefill: 1,
            prefill: text("hello"),
        },
        SessionEventWire::InputWait {
            spec: WaitSpecWire::Number {
                min: -10,
                max: 99,
                timeout_ms: 0,
            },
            macro_enabled: 0,
            has_prefill: 0,
            prefill: Vec::new(),
        },
        SessionEventWire::InputWait {
            spec: WaitSpecWire::Click {
                regions: vec![
                    HitRegionWire {
                        id: 1,
                        x: 10,
                        y: 20,
                        w: 30,
                        h: 40,
                    },
                    HitRegionWire {
                        id: 2,
                        x: -1,
                        y: 0,
                        w: 5,
                        h: 6,
                    },
                ],
            },
            macro_enabled: 0,
            has_prefill: 0,
            prefill: Vec::new(),
        },
        SessionEventWire::InputWait {
            spec: WaitSpecWire::AnyKey,
            macro_enabled: 0,
            has_prefill: 0,
            prefill: Vec::new(),
        },
        SessionEventWire::InputWait {
            spec: WaitSpecWire::WaitKey,
            macro_enabled: 0,
            has_prefill: 0,
            prefill: Vec::new(),
        },
        SessionEventWire::InputWait {
            spec: WaitSpecWire::TimedAnyKey { timeout_ms: 100 },
            macro_enabled: 0,
            has_prefill: 0,
            prefill: Vec::new(),
        },
        SessionEventWire::InputWait {
            spec: WaitSpecWire::Void { timeout_ms: 200 },
            macro_enabled: 0,
            has_prefill: 0,
            prefill: Vec::new(),
        },
        SessionEventWire::InputWait {
            spec: WaitSpecWire::TimedWaitKey { timeout_ms: 300 },
            macro_enabled: 0,
            has_prefill: 0,
            prefill: Vec::new(),
        },
        SessionEventWire::SlotSaved {
            slot: 3,
            bytes: 4096,
            has_backup: 1,
            backup_path: text("/tmp/bak.sav"),
        },
        SessionEventWire::SlotSaved {
            slot: 4,
            bytes: 0,
            has_backup: 0,
            backup_path: Vec::new(),
        },
        SessionEventWire::SlotLoaded {
            slot: 3,
            unique_code: 12345,
            script_version: 261116,
            applied: 7,
        },
        SessionEventWire::SnapshotSaved {
            slot: 7,
            path: text("/tmp/s.snap"),
            bytes: 8192,
        },
        SessionEventWire::SnapshotRestored {
            slot: 7,
            state: 3,
            has_wait: 1,
            wait_kind: 2,
            wait_until_ms: 999,
            kernel_rng: 1,
            host_rng: 0,
            config_restored: 1,
        },
        SessionEventWire::SnapshotRestored {
            slot: 7,
            state: 4,
            has_wait: 0,
            wait_kind: 0,
            wait_until_ms: 0,
            kernel_rng: 0,
            host_rng: 0,
            config_restored: 0,
        },
        // r15：kind=15 InputConsumed，覆盖 session 输入联合 4 变体（含 8 类 Vm 富事件）。
        SessionEventWire::InputConsumed {
            input: SessionInputWire::Line { text: text("7") },
        },
        SessionEventWire::InputConsumed {
            input: SessionInputWire::Choice { value: 1 },
        },
        SessionEventWire::InputConsumed {
            input: SessionInputWire::Cancel,
        },
        SessionEventWire::InputConsumed {
            input: SessionInputWire::Vm {
                vm: VmInputWire::Key {
                    key: 0x41,
                    modifiers: 0b011,
                    state: 0,
                    repeat: 1,
                    text: text("A"),
                },
            },
        },
        SessionEventWire::InputConsumed {
            input: SessionInputWire::Vm {
                vm: VmInputWire::PointerMoved { x: -12, y: 34 },
            },
        },
        SessionEventWire::InputConsumed {
            input: SessionInputWire::Vm {
                vm: VmInputWire::MouseInput {
                    state: 1,
                    button: 5,
                    button_code: 7,
                },
            },
        },
        SessionEventWire::InputConsumed {
            input: SessionInputWire::Vm {
                vm: VmInputWire::Wheel {
                    delta_x: 1.5,
                    delta_y: -2.25,
                    unit: 1,
                },
            },
        },
        SessionEventWire::InputConsumed {
            input: SessionInputWire::Vm {
                vm: VmInputWire::Touch {
                    phase: 3,
                    id: 42,
                    x: 100,
                    y: -5,
                },
            },
        },
        SessionEventWire::InputConsumed {
            input: SessionInputWire::Vm {
                vm: VmInputWire::Resized {
                    width: 1280,
                    height: 720,
                },
            },
        },
        SessionEventWire::InputConsumed {
            input: SessionInputWire::Vm {
                vm: VmInputWire::ImeCommit {
                    text: text("あ😀")
                },
            },
        },
        SessionEventWire::InputConsumed {
            input: SessionInputWire::Vm {
                vm: VmInputWire::Focused { focused: 1 },
            },
        },
    ]
}

#[test]
fn session_event_wire_roundtrip_all_variants() {
    for ev in sample_events() {
        let bytes = ev.encode().expect("encode");
        let decoded = SessionEventWire::decode(&bytes).expect("decode");
        assert_eq!(decoded, ev, "roundtrip mismatch for kind {}", ev.kind());
    }
}

#[test]
fn session_event_unknown_kind_and_truncation_rejected() {
    let err = SessionEventWire::decode(&[99u8]).expect_err("unknown kind must reject");
    assert!(matches!(
        err,
        WireError::InvalidTag {
            field: "SessionEventWire.kind",
            value: 99
        }
    ));
    // Fault 后 Text 长度声明 1 但缺 2 字节 UTF-16 → 截断错误，不 panic。
    assert!(SessionEventWire::decode(&[SEV_FAULT, 1, 0, 0]).is_err());
}

#[test]
fn wait_spec_unknown_kind_rejected() {
    let mut r = Reader::new(&[88u8]);
    assert!(WaitSpecWire::decode_from(&mut r).is_err());
}

#[test]
fn session_event_envelope_tag2_roundtrip() {
    let ev = SessionEventWire::StateChanged { from: 2, to: 3 };
    let payload = ev.encode().expect("encode");
    let env = ReplyEnvelope::drain(vec![Event::new(EVENT_TAG_SESSION, payload)]);
    let decoded =
        ReplyEnvelope::decode(&env.encode().expect("encode envelope")).expect("decode envelope");
    assert_eq!(decoded.events.len(), 1);
    assert_eq!(decoded.events[0].tag, EVENT_TAG_SESSION);
    let back = SessionEventWire::decode(&decoded.events[0].payload).expect("decode event");
    assert_eq!(back, ev);
}

#[test]
fn console_event_tag1_contract_unchanged() {
    // tag1 仍是不透明 console 载荷：信封可往返，wire 不解释其字节。
    let env = ReplyEnvelope::drain(vec![Event::new(EVENT_TAG_CONSOLE, vec![1, 2, 3])]);
    let decoded =
        ReplyEnvelope::decode(&env.encode().expect("encode envelope")).expect("decode envelope");
    assert_eq!(decoded.events[0].tag, EVENT_TAG_CONSOLE);
    assert_eq!(decoded.events[0].payload, vec![1, 2, 3]);
}

#[test]
fn input_consumed_kind15_constant_and_vm_eight_variants_roundtrip() {
    assert_eq!(SEV_INPUT_CONSUMED, 15);
    let cases = vec![
        VmInputWire::Key {
            key: 13,
            modifiers: 0,
            state: 0,
            repeat: 0,
            text: vec![0x000D],
        },
        VmInputWire::PointerMoved { x: 0, y: 0 },
        VmInputWire::MouseInput {
            state: 0,
            button: 0,
            button_code: 0,
        },
        VmInputWire::Wheel {
            delta_x: 0.0,
            delta_y: 120.0,
            unit: 0,
        },
        VmInputWire::Touch {
            phase: 0,
            id: 1,
            x: 1,
            y: 2,
        },
        VmInputWire::Resized {
            width: 800,
            height: 600,
        },
        VmInputWire::ImeCommit { text: vec![] },
        VmInputWire::Focused { focused: 0 },
    ];
    for vm in cases {
        let mut buf = Vec::new();
        vm.encode_into(&mut buf).expect("encode vm");
        let mut r = Reader::new(&buf);
        let back = VmInputWire::decode_from(&mut r).expect("decode vm");
        assert_eq!(back, vm);
        r.finish().expect("no trailing bytes");
    }
}

#[test]
fn session_input_and_vm_unknown_kind_rejected() {
    let mut r = Reader::new(&[99u8]);
    assert!(SessionInputWire::decode_from(&mut r).is_err());
    let mut r = Reader::new(&[88u8]);
    assert!(VmInputWire::decode_from(&mut r).is_err());
}

#[test]
fn vm_input_discriminants_share_one_source_and_key_width_is_u32() {
    use rusera_kernel_wire::cmd::{
        VM_INPUT_FOCUSED, VM_INPUT_IME_COMMIT, VM_INPUT_KEY, VM_INPUT_MOUSE,
        VM_INPUT_POINTER_MOVED, VM_INPUT_RESIZED, VM_INPUT_TOUCH, VM_INPUT_WHEEL,
    };
    assert_eq!(
        [
            VIE_KEY,
            VIE_POINTER_MOVED,
            VIE_MOUSE_INPUT,
            VIE_WHEEL,
            VIE_TOUCH,
            VIE_RESIZED,
            VIE_IME_COMMIT,
            VIE_FOCUSED
        ],
        [
            VM_INPUT_KEY,
            VM_INPUT_POINTER_MOVED,
            VM_INPUT_MOUSE,
            VM_INPUT_WHEEL,
            VM_INPUT_TOUCH,
            VM_INPUT_RESIZED,
            VM_INPUT_IME_COMMIT,
            VM_INPUT_FOCUSED
        ]
    );
    let ev = VmInputWire::Key {
        key: 0x0102_0304,
        modifiers: 0,
        state: 0,
        repeat: 0,
        text: vec![],
    };
    let mut bytes = Vec::new();
    ev.encode_into(&mut bytes).expect("encode");
    assert_eq!(
        &bytes[1..5],
        &[0x04, 0x03, 0x02, 0x01],
        "key is u32 little-endian"
    );
    let mut reader = Reader::new(&bytes);
    assert_eq!(VmInputWire::decode_from(&mut reader).expect("decode"), ev);
    reader.finish().expect("no trailing bytes");
}
