//! L25-P3-11：Session CBG 指针提交的等待闸、末次现场保存与 exec `RESULT:0..5` 整组闭环。
//!
//! 权威锚：Kotlin `QueueInputSink.kt:1216-1221,1754-1768`；C# `Process.cs:306-315`、
//! `EmueraConsole.cs:1341-1342,1368-1378`。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    FlatImage, FuncMeta, ProgramBuilder, Site, VarRef, WaitSpec, INPUT_KIND_MOUSEKEY, NO_EXPR,
    OP_RETURN, OP_WAIT_INPUT,
};
use rusera_vm_session::{
    PointerInputState, Session, SessionOptions, SessionState, CBG_MOUSE_BUTTON_LEFT_BITS,
};

const RIGHT: i64 = 0x20_0000;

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

fn build_mousekey(time_ms: Option<i64>) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(8, 0);
    let t = match time_ms {
        Some(ms) => b.int_const(ms),
        None => NO_EXPR,
    };
    b.add_func(meta("SYSTEM_TITLE", 0, 2));
    b.add_stmt(
        OP_WAIT_INPUT,
        Site::Input {
            kind: INPUT_KIND_MOUSEKEY,
            time: t,
            def: NO_EXPR,
        },
    );
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    b.finish().expect("valid mousekey session image")
}

fn build_forcewait() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(8, 0);
    b.add_func(meta("SYSTEM_TITLE", 0, 2));
    let pc = b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.set_wait_spec(
        pc,
        WaitSpec::EnterKey {
            stop_mes_skip: true,
        },
    );
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    b.finish().expect("valid forcewait session image")
}

fn enter(img: FlatImage) -> Session<FlatImage> {
    let opts = SessionOptions {
        entry: "SYSTEM_TITLE".to_string(),
        max_instructions: 10_000,
        ..Default::default()
    };
    let mut s = Session::from_image(img, opts).expect("session starts");
    if s.state() != SessionState::WaitInput {
        s.tick(100).expect("enter wait");
    }
    assert_eq!(s.state(), SessionState::WaitInput);
    assert!(s.last_pointer_state().is_none());
    s
}

fn slots(s: &Session<FlatImage>) -> [i64; 6] {
    std::array::from_fn(|i| {
        s.kernel()
            .global_int(i as u32)
            .expect("legacy RESULT mirror")
    })
}

#[test]
fn session_cbg_left_default_saves_pointer_and_writes_all_six_result_slots() {
    let color = 0x0012_3456;
    let mut s = enter(build_mousekey(None));
    assert!(matches!(s.wait_spec(), Some(WaitSpec::WaitKey)));
    assert!(s
        .submit_cbg_button(color, 120, 300, 900, CBG_MOUSE_BUTTON_LEFT_BITS)
        .expect("CBG submit"));
    assert_eq!(
        s.last_pointer_state(),
        Some(PointerInputState {
            client_x: 120,
            client_y_from_top: 300,
            client_height_px: 900,
            mouse_button_bits: CBG_MOUSE_BUTTON_LEFT_BITS,
            color_value: color,
        })
    );
    assert_eq!(slots(&s), [1, 0x10_0000, 120, -600, color, 0]);
    assert_eq!(s.state(), SessionState::Finished);
    assert_eq!(s.finished_value(), Some(1));
}

#[test]
fn session_cbg_right_click_keeps_bits_and_negative_coordinates() {
    let color = 0x00FF_00A5;
    let mut s = enter(build_mousekey(None));
    assert!(s
        .submit_cbg_button(color, -12, 40, 1080, RIGHT)
        .expect("right CBG submit"));
    assert_eq!(
        s.last_pointer_state(),
        Some(PointerInputState {
            client_x: -12,
            client_y_from_top: 40,
            client_height_px: 1080,
            mouse_button_bits: RIGHT,
            color_value: color,
        })
    );
    assert_eq!(slots(&s), [1, RIGHT, -12, -1040, color, 0]);
    assert_eq!(s.finished_value(), Some(1));
}

#[test]
fn session_timed_mousekey_accepts_pointer_before_deadline() {
    let color = 0x00AB_CDEF;
    let mut s = enter(build_mousekey(Some(500)));
    assert!(matches!(
        s.wait_spec(),
        Some(WaitSpec::TimedWaitKey { timeout_ms: 500 })
    ));
    assert!(s
        .submit_cbg_button_at(color, 7, 500, 800, CBG_MOUSE_BUTTON_LEFT_BITS, 499)
        .expect("pointer before deadline"));
    assert_eq!(slots(&s), [1, 0x10_0000, 7, -300, color, 0]);
    assert_eq!(s.state(), SessionState::Finished);
    assert_eq!(s.last_pointer_state().unwrap().color_value, color);
}

#[test]
fn session_timed_mousekey_timeout_keeps_zero_group_and_late_pointer_is_not_consumed() {
    let mut s = enter(build_mousekey(Some(500)));
    for i in 1..6 {
        s.kernel_mut().write_global_int(i, 77).unwrap();
    }
    s.tick(600).expect("deadline tick");
    assert_eq!(slots(&s), [4, 0, 0, 0, 0, 0]);
    assert_eq!(s.state(), SessionState::Finished);
    assert!(!s
        .submit_cbg_button(0x123456, 1, 2, 3, CBG_MOUSE_BUTTON_LEFT_BITS)
        .expect("late pointer"));
    assert_eq!(slots(&s), [4, 0, 0, 0, 0, 0]);
    assert!(s.last_pointer_state().is_none());
}

#[test]
fn session_legacy_primitive_without_pointer_only_writes_slot_zero() {
    let mut s = enter(build_mousekey(None));
    for i in 1..6 {
        s.kernel_mut().write_global_int(i, 77).unwrap();
    }
    assert!(s.submit_primitive_value(4242).expect("legacy value"));
    assert_eq!(slots(&s), [4242, 77, 77, 77, 77, 77]);
    assert!(s.last_pointer_state().is_none());
    assert_eq!(s.finished_value(), Some(4242));
}

#[test]
fn session_non_primitive_wait_rejects_cbg_pointer_without_state_or_result_writes() {
    let mut s = enter(build_forcewait());
    for i in 0..6 {
        s.kernel_mut().write_global_int(i, 77).unwrap();
    }
    assert!(!s
        .submit_cbg_button(0x123456, 1, 2, 3, CBG_MOUSE_BUTTON_LEFT_BITS)
        .expect("non-primitive wait is a no-op"));
    assert_eq!(s.state(), SessionState::WaitInput);
    assert_eq!(slots(&s), [77; 6]);
    assert!(s.last_pointer_state().is_none());
}

#[test]
fn session_mapped_color_with_pointer_records_state_but_keeps_legacy_color_delivery() {
    let color = 0x1A2B;
    let mut s = enter(build_mousekey(None));
    for i in 1..6 {
        s.kernel_mut().write_global_int(i, 77).unwrap();
    }
    assert!(s
        .submit_mapped_color_with_pointer(color, 11, 22, 33, RIGHT)
        .expect("mapped color pointer"));
    assert_eq!(slots(&s), [color, 77, 77, 77, 77, 77]);
    assert_eq!(
        s.last_pointer_state(),
        Some(PointerInputState {
            client_x: 11,
            client_y_from_top: 22,
            client_height_px: 33,
            mouse_button_bits: RIGHT,
            color_value: color,
        })
    );
    assert_eq!(s.finished_value(), Some(color));
}
