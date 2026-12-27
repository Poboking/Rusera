//! 第三阶段定向：文本框域方法与数值型映射色 / 原语值（CBG）提交。
//! C# 锚：`FunctionIdentifier.cs:848-851,892-895`（INPUT Mouse 分派）、`:2067-2093`（INPUTMOUSEKEY）；
//! `EmueraConsole.cs:876-895,1336-1351`（文本提交与 InputMouseKey 汇交）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    FlatImage, FuncMeta, ProgramBuilder, Site, VarRef, INPUT_KIND_MOUSEKEY, INPUT_KIND_NUMBER,
    NO_EXPR, OP_RETURN, OP_WAIT_INPUT,
};
use rusera_vm_session::{Session, SessionOptions, SessionState};

fn build_input_then_mousekey() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let m = FuncMeta {
        name: "SYSTEM_TITLE".to_string(),
        entry: 0,
        end: 3,
        local_int: 0,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    };
    b.add_func(m);
    b.add_stmt(OP_WAIT_INPUT, Site::Input { kind: INPUT_KIND_NUMBER, time: NO_EXPR, def: NO_EXPR });
    b.add_stmt(OP_WAIT_INPUT, Site::Input { kind: INPUT_KIND_MOUSEKEY, time: NO_EXPR, def: NO_EXPR });
    let r = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: r });
    b.finish().unwrap()
}

#[test]
fn textbox_mirror_and_value_input_domain_paths() {
    let opts = SessionOptions {
        entry: "SYSTEM_TITLE".to_string(),
        max_instructions: 10_000,
        ..Default::default()
    };
    let mut s = Session::from_image(build_input_then_mousekey(), opts).unwrap();

    // 1. 文本框域方法写后与 GETTEXTBOX 底层同源可读。
    s.set_text_box_text("草稿中文");
    assert_eq!(s.text_box_text(), "草稿中文");

    // 2. 初始态不在输入等待：数值提交一律拒绝。
    if s.state() != SessionState::WaitInput {
        s.tick(100).unwrap();
    }
    assert_eq!(s.state(), SessionState::WaitInput);

    // 3. Number 等待拒收原语值（不推进），映射色转十进制行经输入队列推进到 MOUSEKEY。
    assert!(!s.submit_primitive_value(77).unwrap());
    assert_eq!(s.state(), SessionState::WaitInput);
    assert!(s.submit_mapped_color(0x1A2B).unwrap());
    s.tick(200).unwrap();
    assert_eq!(s.state(), SessionState::WaitInput);

    // 4. MOUSEKEY 等待收下原语值并立即续跑退出等待（非文本队列异步）。
    assert!(s.submit_primitive_value(4242).unwrap());
    assert_ne!(s.state(), SessionState::WaitInput);

    // 5. 非等待态拒绝映射色（不伪造输入推进）。
    assert!(!s.submit_mapped_color(1).unwrap());
}