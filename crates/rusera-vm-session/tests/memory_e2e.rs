//! W28-L4 r9/r10：内存 e2e —— link_programs → ir Program 编码 → AdaptedImage → Session。
//!
//! 不依赖语料/文件：用 `rusera-vm-ir` 内存构造最小 MAIN（PRINT + RETURN），经
//! `runtime::program_link::link_programs` 走生产链接入口，`Program::encode` 成容器字节，
//! `AdaptedImage::from_bytes` 解码降级为可执行镜像，再由真实 `Session` 驱动到控制台输出 + Finished。
//!
//! 交互腿（r11）：WAIT 走 `lower_stmt.rs` 结构化 StmtPool 路径（code 流 op 29 语句标记
//! 按 `a` 取池内语句），手构 PRINT→WAIT→PRINT→RETURN 的 ir Program，经 encode→AdaptedImage
//! →Session 真实停在等待输入，submit 后续跑到 Finished。BEGIN 族的完整 begin 回合由
//! `begin_wiring`（exec FlatImage）在 session 层断言。
#![forbid(unsafe_code)]

use std::borrow::Cow;

use rusera_vm_ir::program::{Arg, FuncInfo, Inst, Program, Stmt, StmtBody, StmtPool};
use rusera_vm_ir::symbol_catalog::ResolverPolicy;
use rusera_vm_runtime::program_link::{link_programs, link_programs_to_adapted};
use rusera_vm_runtime::AdaptedImage;
use rusera_vm_session::{InputEvent, Session, SessionOptions, SessionState, WaitKind};

fn memory_main() -> Program<'static> {
    Program {
        version: 1,
        strings: vec![Cow::Owned("memory-ok".to_string())],
        constants: vec![],
        exprs: None,
        stmts: None,
        functions: vec![FuncInfo {
            name: Cow::Owned("MAIN".to_string()),
            entry_pc: 0,
            arity: 0,
            slot_count: 1,
            labels: vec![],
            param_names: vec![],
        }],
        entry_function: 0,
        global_slots: 0,
        code: vec![
            Inst::new(26, 0, 1, 0),  // 26 = PRINT strings[0]，b bit0 = 换行
            Inst::new(23, -1, 0, 0), // 23 = _RET（a=-1 → 返回 0）
        ].into(),
        lines: None,
        call_args: vec![],
    }
}

fn memory_options() -> SessionOptions {
    SessionOptions {
        entry: "MAIN".to_string(),
        max_instructions: 100_000,
        ..SessionOptions::default()
    }
}

/// link → 直连 AdaptedImage（l3r13 `link_programs_to_adapted`，跳过 encode→from_bytes）→ Session。
fn memory_session() -> Session<AdaptedImage> {
    let base = memory_main();
    let image = link_programs_to_adapted(&base, &[], ResolverPolicy::LegacyLastWins, None, None)
        .expect("空模块链接应原样通过 base 并直连降级");
    Session::from_image(image, memory_options()).expect("内存镜像建会话")
}

#[test]
fn linked_memory_program_drives_session_print_and_finish() {
    let mut session = memory_session();
    assert_eq!(session.state(), SessionState::Finished);
    assert_eq!(session.take_console_text(), "memory-ok\n");
}

#[test]
fn relation_fold_tables_read_from_kernel_system_store() {
    let mut session = memory_session();
    // l2 r7：store 提供 relation_keywords 访问器；Session 经 kernel.system_store 直读。
    session
        .kernel_mut()
        .system_store_mut()
        .insert_relation_keyword("RELATION", 7);

    let folded = session.build_relation_fold_tables(true);
    // routed 关键词（NAME/CALLNAME/RELATION）无条件映射整份关系表。
    let name_table = folded
        .get("NAME")
        .expect("NAME 是 routed 关键词，必须出现在折叠表");
    assert_eq!(name_table.get("RELATION"), Some(&7));

    // include_gated=false：门控关键词（NICKNAME/MASTERNAME）映射空表（原版 null 方向）。
    let gated_off = session.build_relation_fold_tables(false);
    let nickname = gated_off
        .get("NICKNAME")
        .expect("NICKNAME 是 gated 关键词，即使关闭也应有空表条目");
    assert!(nickname.is_empty());
}

/// 结构化 StmtPool 程序：PRINT → WAIT（op 29 语句标记）→ PRINT → RET。
/// WAIT 是 NoFields 语句，`st.code` 指向池内串 "WAIT"，参数记录 VOID（`Arg::none`）。
fn memory_wait_main() -> Program<'static> {
    let wait_stmt = Stmt {
        tag: 1,
        line: 0,
        raw: 0,
        code: 0,
        body: StmtBody::NoFields,
        arg: Some(Arg::none()),
    };
    Program {
        version: 1,
        strings: vec![
            Cow::Owned("wait-before".to_string()),
            Cow::Owned("wait-after".to_string()),
        ],
        constants: vec![],
        exprs: None,
        stmts: Some(StmtPool {
            strings: vec!["WAIT".to_string()],
            nodes: vec![],
            stmts: vec![wait_stmt],
        }),
        functions: vec![FuncInfo {
            name: Cow::Owned("MAIN".to_string()),
            entry_pc: 0,
            arity: 0,
            slot_count: 1,
            labels: vec![],
            param_names: vec![],
        }],
        entry_function: 0,
        global_slots: 0,
        code: vec![
            Inst::new(26, 0, 1, 0),  // PRINT strings[0]，b bit0 = 换行
            Inst::new(29, 0, 0, -1), // 语句标记 → lower_stmt(0) = WAIT
            Inst::new(26, 1, 1, 0),  // PRINT strings[1]
            Inst::new(23, -1, 0, 0), // _RET
        ].into(),
        lines: None,
        call_args: vec![],
    }
}

fn memory_wait_session() -> Session<AdaptedImage> {
    let base = memory_wait_main();
    let image = link_programs_to_adapted(&base, &[], ResolverPolicy::LegacyLastWins, None, None)
        .expect("空模块链接应原样通过 base 并直连降级（WAIT 结构化臂）");
    Session::from_image(image, memory_options()).expect("内存镜像建会话")
}

#[test]
fn linked_memory_program_wait_input_then_submit_finishes() {
    let mut session = memory_wait_session();
    // 构造期驱动到 WAIT：停在输入等待，先打印 wait-before。
    assert_eq!(session.state(), SessionState::WaitInput);
    assert_eq!(session.waiting(), Some(WaitKind::Input));
    assert!(
        session.take_console_text().contains("wait-before\n"),
        "WAIT 前应打印 wait-before"
    );

    // 提交一行后续跑：WAIT 恢复 → 打印 wait-after → RET 终态 Finished。
    session.submit_input(InputEvent::Line("go".to_string()));
    let done = session.tick(10).expect("WAIT 后续跑不应报错");
    assert_eq!(done.state, SessionState::Finished);
    assert_eq!(session.state(), SessionState::Finished);
    assert!(
        session.take_console_text().contains("wait-after\n"),
        "WAIT 后应打印 wait-after"
    );
}

/// 直连 `Session::from_program`（无 encode 往返）与旧 encode→from_bytes 路径语义等价。
#[test]
fn from_program_direct_matches_encode_roundtrip() {
    // 直连：link → owned Program → Session::from_program（内部 AdaptedImage::from_program）。
    let direct_program = {
        let base = memory_main();
        let linked =
            link_programs(&base, &[], ResolverPolicy::LegacyLastWins, None, None).expect("link");
        linked.into_program(0).expect("entry_function=0 合法")
    };
    let mut direct = Session::from_program(direct_program, memory_options()).expect("直连建会话");

    // 旧往返：link → encode → AdaptedImage::from_bytes → Session::from_image。
    let roundtrip_program = {
        let base = memory_main();
        let linked =
            link_programs(&base, &[], ResolverPolicy::LegacyLastWins, None, None).expect("link");
        linked.into_program(0).expect("entry_function=0 合法")
    };
    let bytes = roundtrip_program
        .encode()
        .expect("内存 Program 编码成容器字节");
    let image = AdaptedImage::from_bytes(&bytes).expect("容器解码 + runtime 降级");
    let mut roundtrip = Session::from_image(image, memory_options()).expect("往返建会话");

    assert_eq!(direct.state(), SessionState::Finished);
    assert_eq!(roundtrip.state(), SessionState::Finished);
    assert_eq!(direct.take_console_text(), "memory-ok\n");
    assert_eq!(roundtrip.take_console_text(), "memory-ok\n");
}

/// r14：CALLSHARP SCENECHANGED 经 kernel 闸门置位，session tick 边界一次性消费并回调 hook。
#[test]
fn scene_change_request_consumed_at_tick_boundary_via_kernel_gate() {
    let mut session = Session::from_program(memory_main(), memory_options()).expect("session");
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let calls_hook = calls.clone();
    session.set_scene_change_hook(Some(Box::new(move || {
        calls_hook.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    })));

    session.request_scene_change();
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "消费前不应触发 hook"
    );
    let _ = session.tick(0).expect("tick 不应报错");
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "tick 边界应消费并回调"
    );
    let _ = session.tick(0).expect("tick");
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "标志一次性消费，不重复回调"
    );
}
