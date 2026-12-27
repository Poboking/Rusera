//! A5 会话状态机定向单测：正常到第一个 wait / 预算耗尽续跑 / 缺 SYSTEM_TITLE 默认标题 /
//! 不存在函数 / 坏 artifact / TWAIT 到期续跑 / 开屏菜单 / 真实 erbc 夹具。
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;

use rusera_vm_exec::{
    FlatImage, FuncMeta, ProgramBuilder, Site, VarRef, EXPR_ADD, NO_EXPR, OP_ASSIGN, OP_PRINT,
    OP_RETURN, OP_WAIT_INPUT, OP_WAIT_TIME,
};
use rusera_vm_session::{
    InputEvent, Session, SessionError, SessionEvent, SessionOptions, SessionState, WaitKind,
};
use rusera_vm_types::{ErbError, ExecErrorKind};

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

fn build_title_wait() -> FlatImage {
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
    b.finish().expect("valid image")
}

#[test]
fn title_flow_reaches_first_wait_then_finishes() {
    let mut s = Session::from_image(build_title_wait(), opts("SYSTEM_TITLE", 100_000))
        .expect("session opens");
    // 正常到第一个 wait：SYSTEM_TITLE 打一行后遇到 WAIT_INPUT。
    assert_eq!(s.state(), SessionState::WaitInput);
    assert_eq!(s.waiting(), Some(WaitKind::Input));
    assert_eq!(s.total_executed(), 2);
    assert_eq!(s.take_console_text(), "hello-title\n");

    // 无输入时 tick 空转，不推进、不改变状态。
    let idle = s.tick(10).expect("idle tick");
    assert_eq!(idle.state, SessionState::WaitInput);
    assert_eq!(idle.executed, 0);
    assert!(!idle.budget_exhausted);
    assert_eq!(s.state(), SessionState::WaitInput);

    // Cancel 不解除等待。
    s.submit_input(InputEvent::Cancel);
    let after_cancel = s.tick(20).expect("cancel tick");
    assert_eq!(after_cancel.state, SessionState::WaitInput);
    assert_eq!(s.input_len(), 0);

    // 供给输入后从 WAIT_INPUT 之后续跑至 RETURN 7。
    s.submit_input(InputEvent::Line("abc".to_string()));
    let done = s.tick(30).expect("resume tick");
    assert_eq!(done.state, SessionState::Finished);
    assert_eq!(done.returned, Some(7));
    assert_eq!(s.state(), SessionState::Finished);
    assert_eq!(s.finished_value(), Some(7));
    assert_eq!(s.total_executed(), 3);
    // W21 lead：输入交付后先落一行键入回显（ANY_KEY 取交付原文，"abc"→"abc\n"；C# EmueraConsole.cs:1281-1283）。
    assert_eq!(s.take_console_text(), "abc\n");

    let events = s.take_events();
    assert!(events
        .iter()
        .any(|e| matches!(e, SessionEvent::InputConsumed(InputEvent::Line(v)) if v == "abc")));
    assert!(events
        .iter()
        .any(|e| matches!(e, SessionEvent::Finished { value: Some(7) })));
    // Finished 之后 tick 空转。
    let again = s.tick(40).expect("finished tick");
    assert_eq!(again.state, SessionState::Finished);
    assert_eq!(again.executed, 0);
}

fn build_counter() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let zero = b.int_const(0);
    let one = b.int_const(1);
    let five = b.int_const(5);
    let g = b.var_expr(VarRef::GlobalInt(0));
    let inc = b.binary(EXPR_ADD, g, one);
    b.add_func(meta("SYSTEM_TITLE", 0, 6));
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: zero,
        },
    );
    for _ in 0..4 {
        b.add_stmt(
            OP_ASSIGN,
            Site::Assign {
                dst: VarRef::GlobalInt(0),
                expr: inc,
            },
        );
    }
    b.add_stmt(OP_RETURN, Site::Return { expr: five });
    b.finish().expect("valid image")
}

#[test]
fn budget_exhaustion_resumes_without_losing_instructions() {
    let mut s = Session::from_image(build_counter(), opts("SYSTEM_TITLE", 2)).expect("session");
    // 启动调用只跑了 2 条语句，停在 Running（预算耗尽，可续跑）。
    assert_eq!(s.state(), SessionState::Running);
    assert_eq!(s.total_executed(), 2);

    let t1 = s.tick(0).expect("tick 1");
    assert_eq!(t1.state, SessionState::Running);
    assert_eq!(t1.executed, 2);
    assert!(t1.budget_exhausted);
    assert_eq!(s.total_executed(), 4);

    let t2 = s.tick(0).expect("tick 2");
    assert_eq!(t2.state, SessionState::Finished);
    assert_eq!(t2.executed, 2);
    assert!(!t2.budget_exhausted);
    assert_eq!(t2.returned, Some(5));
    assert_eq!(s.total_executed(), 6);

    let events = s.take_events();
    assert!(events
        .iter()
        .any(|e| matches!(e, SessionEvent::BudgetExhausted { executed: 2 })));
}

fn build_only_other() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.add_func(meta("OTHER", 0, 1));
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.finish().expect("valid image")
}

#[test]
fn missing_system_title_defaults_and_opening_menu_flow() {
    let mut s = Session::from_image(build_only_other(), opts("SYSTEM_TITLE", 100_000))
        .expect("missing SYSTEM_TITLE 不是错误");
    // BeginFlow.kt:1059-1079 / Process.cs:2141-2165：SYSTEM_TITLE 缺失 = 默认标题 + 等开屏菜单。
    assert_eq!(s.state(), SessionState::WaitInput);
    assert_eq!(s.waiting(), Some(WaitKind::OpeningMenu));
    assert!(s
        .take_events()
        .iter()
        .any(|e| matches!(e, SessionEvent::DefaultTitle)));

    // 无效 choice 重等（Process.cs:2192-2198）。
    s.submit_input(InputEvent::Choice(9));
    let invalid = s.tick(0).expect("invalid choice");
    assert_eq!(invalid.state, SessionState::WaitInput);
    assert_eq!(s.waiting(), Some(WaitKind::OpeningMenu));

    // choice 1 → 读档请求（M4 接线；记录事件并保持等待，不是错误）。
    s.submit_input(InputEvent::Choice(1));
    let load = s.tick(0).expect("load choice");
    assert_eq!(load.state, SessionState::WaitInput);
    assert_eq!(s.waiting(), Some(WaitKind::OpeningMenu));
    let evs = s.take_events();
    assert!(evs
        .iter()
        .any(|e| matches!(e, SessionEvent::LoadGameRequested)));

    // 非 Choice 事件对开屏菜单无效。
    s.submit_input(InputEvent::Line("x".to_string()));
    assert_eq!(
        s.tick(0).expect("line ignored").state,
        SessionState::WaitInput
    );

    // choice 0 → 新游戏 → First_Begin（Initialize）。
    s.submit_input(InputEvent::Choice(0));
    let new_game = s.tick(0).expect("new game choice");
    assert_eq!(new_game.state, SessionState::Initialize);
    assert_eq!(s.waiting(), None);
    assert!(s
        .take_events()
        .iter()
        .any(|e| matches!(e, SessionEvent::NewGameSelected)));

    // First_Begin 派发 EVENTFIRST：缺失 → force=true 的 CodeEE（Process.cs:2207），锁存 Fault。
    let err = match s.tick(0) {
        Ok(_) => panic!("EVENTFIRST missing must fault"),
        Err(e) => e,
    };
    match &err {
        SessionError::Erb(ErbError::Exec { kind, .. }) => {
            assert_eq!(*kind, ExecErrorKind::UnknownFunction)
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert_eq!(s.state(), SessionState::Fault);
    assert_eq!(s.fault().map(|e| e == &err), Some(true));
    // 错误锁存：后续 tick 返回同一错误，不 panic。
    let err2 = match s.tick(10) {
        Ok(_) => panic!("fault must stay latched"),
        Err(e) => e,
    };
    assert_eq!(err2, err);
}

fn build_event_first_waits() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.add_func(meta("EVENTFIRST", 0, 2));
    b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.finish().expect("valid image")
}

#[test]
fn opening_menu_new_game_then_event_first_reaches_wait_and_finishes() {
    let mut s = Session::from_image(build_event_first_waits(), opts("SYSTEM_TITLE", 100_000))
        .expect("open");
    assert_eq!(s.waiting(), Some(WaitKind::OpeningMenu));
    s.submit_input(InputEvent::Choice(0));
    assert_eq!(s.tick(0).expect("new game").state, SessionState::Initialize);
    let began = s.tick(0).expect("dispatch EVENTFIRST");
    assert_eq!(began.state, SessionState::WaitInput);
    assert_eq!(began.waiting, Some(WaitKind::Input));
    s.submit_input(InputEvent::Line("enter".to_string()));
    let done = s.tick(10).expect("resume");
    assert_eq!(done.state, SessionState::Finished);
    assert_eq!(done.returned, None);
    assert_eq!(s.finished_value(), None);
}

#[test]
fn unknown_entry_function_is_a_call_error() {
    let err = match Session::from_image(build_only_other(), opts("NO_SUCH_FN", 10)) {
        Ok(_) => panic!("missing custom entry must fail"),
        Err(e) => e,
    };
    match err {
        SessionError::Call(rusera_vm_exec::CallError::NoSuchFunction(n)) => {
            assert_eq!(n, "NO_SUCH_FN")
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn corrupt_erbc_dir_is_adapter_error_without_panic() {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "rusera-vm-session-bad-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&dir).expect("mkdir temp");
    fs::write(dir.join("program.erbc"), b"ERBC-but-not-really").expect("write garbage erbc");
    fs::write(dir.join("program.meta"), b"not-json").expect("write garbage meta");
    fs::write(dir.join("program.stmt.idx"), b"").expect("write garbage idx");

    let result = Session::open(&dir, SessionOptions::default());
    match result {
        Ok(_) => panic!("corrupt artifact must not open"),
        Err(SessionError::Adapter(_)) => {}
        Err(other) => panic!("expected Adapter error, got {other:?}"),
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn twait_resumes_only_when_due() {
    let mut b = ProgramBuilder::new();
    let ms = b.int_const(1000);
    b.add_func(meta("SYSTEM_TITLE", 0, 2));
    b.add_stmt(OP_WAIT_TIME, Site::WaitTime { expr: ms });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let img = b.finish().expect("valid image");
    let options = SessionOptions {
        entry: "SYSTEM_TITLE".to_string(),
        max_instructions: 1000,
        start_ms: 100,
        ..SessionOptions::default()
    };
    let mut s = Session::from_image(img, options).expect("open");
    assert_eq!(s.state(), SessionState::WaitInput);
    assert_eq!(s.waiting(), Some(WaitKind::Time { until_ms: 1100 }));

    let early = s.tick(1099).expect("early tick");
    assert_eq!(early.state, SessionState::WaitInput);
    assert_eq!(early.executed, 0);

    let due = s.tick(1100).expect("due tick");
    assert_eq!(due.state, SessionState::Finished);
    assert_eq!(due.executed, 1);
}

#[test]
fn real_m0_fixture_runs_to_finished() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/kernel-m0/erbc-out");
    let options = SessionOptions {
        entry: "MAIN".to_string(),
        max_instructions: 50_000,
        start_ms: 0,
        ..SessionOptions::default()
    };
    let mut s = Session::open(&dir, options).expect("open m0 fixture");
    let mut guard = 0;
    while s.state() == SessionState::Running && guard < 100 {
        s.tick(0).expect("resume m0 fixture");
        guard += 1;
    }
    assert_eq!(s.state(), SessionState::Finished);
    assert_eq!(s.finished_value(), Some(40));
    assert_eq!(
        s.take_console_text(),
        "m0-flow\n6\nsum=18\nhigh\ntail=40:\"done\"\n"
    );
}

/// 真实语料 erbc：设 `RUSERA_REAL_ERBC_DIR=<共享根>/.../erbc.v1` 后 `cargo test -- --ignored`。
/// 只断言能打开并建立会话（整链标题/日循环还依赖 exec 的 BEGIN/系统变量等缺口）。
#[test]
#[ignore]
fn real_erbc_opens_if_env_present() {
    let Ok(dir) = std::env::var("RUSERA_REAL_ERBC_DIR") else {
        eprintln!("RUSERA_REAL_ERBC_DIR 未设置，跳过真实 erbc 冒烟");
        return;
    };
    let options = SessionOptions {
        max_instructions: 1_000_000,
        ..SessionOptions::default()
    };
    match Session::open(std::path::Path::new(&dir), options) {
        Ok(mut s) => {
            eprintln!(
                "real erbc session state={:?} waiting={:?} total_executed={}",
                s.state(),
                s.waiting(),
                s.total_executed()
            );
            assert!(matches!(
                s.state(),
                SessionState::Running | SessionState::WaitInput | SessionState::Finished
            ));
            let _ = s.tick(0);
        }
        Err(e) => {
            eprintln!("real erbc session error: {e}");
            assert!(e.erb().is_some() || matches!(e, SessionError::Adapter(_)));
        }
    }
}
