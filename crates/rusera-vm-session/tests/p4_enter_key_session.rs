//! 第四阶段 session 级：`FORCEWAIT` 在 `Session` 域方法的等待/输入行为。
//! C# 锚：`FunctionIdentifier.cs:775-777`（`FORCEWAIT` 为 `EnterKey` + `stopMesskip`）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{FlatImage, FuncMeta, ProgramBuilder, Site, VarRef, WaitSpec, OP_RETURN, OP_WAIT_INPUT};
use rusera_vm_session::{InputEvent, Session, SessionOptions, SessionState};

fn build_forcewait() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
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
    let pc = b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.set_wait_spec(pc, WaitSpec::EnterKey { stop_mes_skip: true });
    let z = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: z });
    b.finish().unwrap()
}

#[test]
fn forcewait_session_waits_and_only_confirm_advances() {
    let opts = SessionOptions {
        entry: "SYSTEM_TITLE".to_string(),
        max_instructions: 10_000,
        ..Default::default()
    };
    let mut s = Session::from_image(build_forcewait(), opts).unwrap();
    if s.state() != SessionState::WaitInput {
        s.tick(100).unwrap();
    }
    assert_eq!(s.state(), SessionState::WaitInput);
    assert_eq!(s.wait_spec(), Some(&WaitSpec::EnterKey { stop_mes_skip: true }));
    assert!(!s.submit_primitive_value(42).unwrap());
    assert!(!s.submit_mapped_color(0x1234).unwrap());
    assert_eq!(s.state(), SessionState::WaitInput);

    s.submit_input(InputEvent::Line(String::new()));
    s.tick(200).unwrap();
    assert_ne!(s.state(), SessionState::WaitInput, "confirm line must resume FORCEWAIT");
}
