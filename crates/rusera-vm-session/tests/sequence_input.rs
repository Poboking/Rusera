//! W23-L4 定向单测（session 侧）：SEQUENCEINPUT 序列在 wait 进入时拆段入队 + 单消费。
//!
//! 权威锚：C# `EmueraConsole.cs:715-723`（WaitInput 先查 hasSequenceInput 并 SimulatePressEnter）、
//! `:1452-1453`（macro=false 整串一段）、`:1470`（macro=true 按 spliter 拆段）、`:1475-1479`
//! （macro=false 字面 RunEmueraProgram 提交）；Kotlin `StatementExecutor.kt:1588-1625`
//! （sequenceOutcome 逐段 poll）、`:4284-4298`（waitInput 带 macroEnabled）、`:5692-5700`
//! （SequenceInputState.submit 按 `\n` 入队）。
//!
//! 单消费归属：全 crate 自动 `take_sequence_input` 仅 `session.rs` finish_extended 一处
//! （exec 内核/dispatch 不消费）；本测试钉住「wait2 进入时取走 → 拆段入队首 → tick 逐段消费」，
//! 且 InputWait 事件仍携带 prefill 供 UI 展示（clone 非二次消费）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    split_sequence_segments, FlatImage, FuncMeta, ProgramBuilder, Site, VarRef, OP_RETURN, OP_TWAIT,
};
use rusera_vm_input::event::{ElementState, InputEvent as VmInputEvent, KeyEvent};
use rusera_vm_input::keymap::{Modifiers, VirtualKey};
use rusera_vm_session::{Session, SessionEvent, SessionOptions, SessionState, WaitKind};
use rusera_vm_types::ErbStr;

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

/// 两次 TimedAnyKey 等待后 RETURN（用于在 wait1 满足后、wait2 进入时注入序列）。
fn build_two_twait() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let t = b.int_const(1000);
    let f = b.int_const(0);
    b.add_func(meta("SYSTEM_TITLE", 0, 3));
    b.add_stmt(OP_TWAIT, Site::TWait { time: t, form: f });
    b.add_stmt(OP_TWAIT, Site::TWait { time: t, form: f });
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    b.finish().unwrap()
}

fn opts(entry: &str, max_instructions: u64) -> SessionOptions {
    SessionOptions {
        entry: entry.to_string(),
        max_instructions,
        ..Default::default()
    }
}

fn return_press() -> VmInputEvent {
    VmInputEvent::Key(KeyEvent {
        key: VirtualKey::RETURN,
        state: ElementState::Pressed,
        modifiers: Modifiers::NONE,
        text: Vec::new(),
        repeat: false,
    })
}

#[test]
fn sequence_splitter_and_session_single_consume() {
    // 纯函数：macro=false 整串一段（不拆 \n、不展开）；macro=true 按 CRLF/LF/字面\n/CR 拆，保留尾空段。
    assert_eq!(split_sequence_segments("a\nb", false), vec!["a\nb"]);
    assert_eq!(split_sequence_segments("a\\nb", true), vec!["a", "b"]);
    assert_eq!(
        split_sequence_segments("a\r\nb\nc\rd", true),
        vec!["a", "b", "c", "d"]
    );
    assert_eq!(split_sequence_segments("", true), vec![""]);

    let mut s = Session::from_image(build_two_twait(), opts("SYSTEM_TITLE", 100_000)).unwrap();
    assert_eq!(s.state(), SessionState::WaitInput);
    assert_eq!(s.waiting(), Some(WaitKind::Input));

    // wait1 进入后注入 SEQUENCEINPUT（模拟 SEQUENCEINPUT 语句在两次等待之间写宿主）。
    s.host_mut().set_input_macro_enabled(true);
    s.host_mut().set_sequence_input(ErbStr::from_str("1\n2"));

    // 满足 wait1 → 内核跑到 wait2；wait2 进入时取走序列、拆段入队首。
    let fed = s.feed_vm_event(&return_press(), 10).unwrap();
    assert_eq!(fed.state, SessionState::WaitInput);
    assert_eq!(s.input_len(), 2, "macro=true 序列拆成 2 段入输入队列");

    let last_wait = s
        .events()
        .iter()
        .rev()
        .find_map(|e| match e {
            SessionEvent::InputWait {
                macro_enabled,
                prefill,
                ..
            } => Some((*macro_enabled, prefill.clone())),
            _ => None,
        })
        .expect("wait2 必须发 InputWait 事件");
    assert!(last_wait.0, "macro_enabled 透传到事件");
    assert_eq!(
        last_wait.1.as_ref().map(ErbStr::to_string),
        Some("1\n2".to_string()),
        "事件仍携带原始 prefill 供 UI 展示（非二次消费）"
    );

    // tick 消费首段 → wait2 满足 → MAIN 返回 GlobalInt(0)。
    let done = s.tick(11).unwrap();
    assert_eq!(done.state, SessionState::Finished);
    assert_eq!(s.finished_value(), Some(0));
}
