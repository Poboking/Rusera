//! W28-L4 r19：Session 端到端回合 suite（Q11）。
//!
//! 不依赖 402MB 语料：合成最小镜像（缺 `SYSTEM_TITLE` → 开屏菜单；`EVENTFIRST`
//! 双 WAIT 推进到可存槽等待点），用真实 [`FsSavePort`] 文件槽 + 真实 SaveBridge 编解码，
//! 串联完整生命周期并逐段断言状态与事件流：
//!
//! 1. 开屏菜单（OpeningMenu / DefaultTitle）；
//! 2. Choice(0) New Game → Initialize → EVENTFIRST 到输入等待；
//! 3. 提交输入推进（InputConsumed + 续跑打印）；
//! 4. 游戏态写变量 → 命令流 `SaveToSlot` 落 FS（SlotSaved + 磁盘文件）；
//! 5. 漂移（变量 + 场景闸 + 输入队列）；
//! 6. 命令流 `LoadFromSlot` 读档恢复变量（SlotLoaded），并锁定「命令流读档仅 apply
//!    变量面、不动等待态/场景/输入」的既有边界；
//! 7. `goto_title` 复位（清场景/输入/等待 + 默认 reset_data 清变量）；
//! 8. 下一 tick 经标题泵重入 OpeningMenu（EntryStarted + DefaultTitle），菜单可再次 New Game。
//!
//! 另含 r19 目标 2：`SessionCommand::LoadFromSlotWithTextOptions` 把文本读侧段集透传到
//! `load_from_slot_with_kernel`（旧三字段 `LoadFromSlot` 保持 None 兼容，ffi 零改动）。
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use rusera_vm_exec::{
    FlatImage, FuncMeta, ProgramBuilder, Site, NO_EXPR, OP_PRINT, OP_RETURN, OP_WAIT_INPUT,
};
use rusera_vm_save::bridge::{BridgeOptions, SaveMeta};
use rusera_vm_save::fs_port::FsSavePort;
use rusera_vm_save::text::{TextExtensionSegments, TextReadOptions};
use rusera_vm_save::GameBaseData;
use rusera_vm_session::{
    InputEvent, Session, SessionCommand, SessionCommandOutcome, SessionEvent, SessionOptions,
    SessionState, WaitKind,
};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("rusera-w28-l4-r19-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
    fn path(&self) -> &std::path::Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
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

/// 缺 SYSTEM_TITLE（启动落 OpeningMenu）；EVENTFIRST = WAIT → PRINT → WAIT → RETURN，
/// 第一次提交输入后停在第二个 WAIT_INPUT，供游戏态存槽。
fn lifecycle_image() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    let form = b.template_form("after-first", &[]);
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form,
            newline: true,
            wait: false,
        },
    );
    b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.add_func(meta("EVENTFIRST", 0, 4));
    b.finish().expect("valid lifecycle image")
}

fn lifecycle_options() -> SessionOptions {
    SessionOptions {
        entry: "SYSTEM_TITLE".to_string(),
        max_instructions: 100_000,
        ..SessionOptions::default()
    }
}

fn game_base() -> GameBaseData {
    GameBaseData::new(12345, 261116).with_version_defined(Some(true))
}

fn save_meta() -> SaveMeta {
    SaveMeta {
        unique_code: 12345,
        script_version: 261116,
        description: "w28-l4-r19-lifecycle".to_string(),
    }
}

#[test]
fn full_lifecycle_new_game_save_drift_command_load_goto_title_reentry() {
    let mut session = Session::from_image(lifecycle_image(), lifecycle_options()).expect("open");

    // 1) 缺 SYSTEM_TITLE → 默认开屏菜单。
    assert_eq!(session.state(), SessionState::WaitInput);
    assert_eq!(session.waiting(), Some(WaitKind::OpeningMenu));
    assert!(session
        .take_events()
        .iter()
        .any(|e| matches!(e, SessionEvent::DefaultTitle)));

    // 2) Choice(0) New Game → Initialize。
    session.submit_input(InputEvent::Choice(0));
    let report = session.tick(0).expect("new game tick");
    assert_eq!(report.state, SessionState::Initialize);
    assert_eq!(session.state(), SessionState::Initialize);
    assert!(session
        .take_events()
        .iter()
        .any(|e| matches!(e, SessionEvent::NewGameSelected)));

    // 3) 下一 tick 派 EVENTFIRST，停在第一个输入等待。
    let report = session.tick(0).expect("dispatch EVENTFIRST");
    assert_eq!(report.state, SessionState::WaitInput);
    assert_eq!(session.waiting(), Some(WaitKind::Input));

    // 4) 提交输入推进：消费第一个 WAIT，打印 after-first，停在第二个 WAIT。
    session.submit_input(InputEvent::Line("go".to_string()));
    let report = session.tick(10).expect("resume first wait");
    assert_eq!(report.state, SessionState::WaitInput);
    assert_eq!(session.waiting(), Some(WaitKind::Input));
    assert!(session
        .take_events()
        .iter()
        .any(|e| matches!(e, SessionEvent::InputConsumed(InputEvent::Line(v)) if v == "go")));
    let console = session.take_console_text();
    assert!(console.contains("after-first"), "console: {console}");

    // 5) 游戏态写变量，经命令流落真实 FS 槽位。
    session
        .kernel_mut()
        .system_store_mut()
        .write_int("RESULT", &[0], 4242)
        .expect("write RESULT");
    let dir = TempDir::new("life");
    let mut port = FsSavePort::new(dir.path());
    let saved = session
        .handle_command(SessionCommand::SaveToSlot {
            slot: 7,
            port: &mut port,
            backup: None,
            game_base: game_base(),
            meta: save_meta(),
            options: BridgeOptions::default(),
            compress: false,
        })
        .expect("fs save via command");
    assert!(matches!(saved, SessionCommandOutcome::SlotSaved(_)));
    assert!(session
        .take_events()
        .iter()
        .any(|e| matches!(e, SessionEvent::SlotSaved { slot: 7, .. })));
    let file_count = fs::read_dir(dir.path()).expect("read save dir").count();
    assert!(file_count >= 1, "FsSavePort 应落盘至少一个槽位文件");

    // 6) 漂移：变量 + 场景闸 + 待消费输入队列。
    session
        .kernel_mut()
        .system_store_mut()
        .write_int("RESULT", &[0], 9999)
        .expect("drift RESULT");
    session.request_scene_change();
    session.submit_input(InputEvent::Line("drift".to_string()));
    assert_eq!(
        session
            .kernel()
            .system_store()
            .read_int("RESULT", &[0])
            .expect("drifted RESULT"),
        9999
    );
    assert!(session.kernel().scene_gate_pending());
    assert_eq!(session.input_len(), 1);

    // 7) 命令流读档（FS）：变量恢复；命令流读档仅 apply 变量面，不动等待/场景/输入。
    let loaded = session
        .handle_command(SessionCommand::LoadFromSlot {
            slot: 7,
            port: &mut port,
            game_base: game_base(),
        })
        .expect("command load");
    assert!(matches!(loaded, SessionCommandOutcome::SlotLoaded(_)));
    assert_eq!(
        session
            .kernel()
            .system_store()
            .read_int("RESULT", &[0])
            .expect("read restored RESULT"),
        4242
    );
    assert!(session
        .take_events()
        .iter()
        .any(|e| matches!(e, SessionEvent::SlotLoaded { slot: 7, .. })));
    assert_eq!(session.state(), SessionState::WaitInput);
    assert_eq!(session.waiting(), Some(WaitKind::Input));
    assert!(
        session.kernel().scene_gate_pending(),
        "命令流读档刻意不清场景闸（仅变量面 apply）"
    );
    assert_eq!(session.input_len(), 1, "命令流读档刻意不清输入队列");

    // 8) goto_title 复位：清场景/输入/等待，默认 ComposedStoreReset 清变量面。
    session.goto_title().expect("goto title");
    assert_eq!(session.state(), SessionState::Title);
    assert_eq!(session.waiting(), None);
    assert!(!session.kernel().scene_gate_pending());
    assert_eq!(session.input_len(), 0);
    assert!(!session.wait_machine().is_waiting());
    assert_eq!(
        session
            .kernel()
            .system_store()
            .read_int("RESULT", &[0])
            .unwrap_or(0),
        0
    );

    // 9) 下一 tick 经标题泵重入开屏菜单。
    let report = session.tick(0).expect("title reentry tick");
    assert_eq!(report.state, SessionState::WaitInput);
    assert_eq!(session.state(), SessionState::WaitInput);
    assert_eq!(session.waiting(), Some(WaitKind::OpeningMenu));
    let events = session.take_events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, SessionEvent::EntryStarted { .. })),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, SessionEvent::DefaultTitle)),
        "{events:?}"
    );

    // 10) 重入后菜单可再次 New Game（闭环）。
    session.submit_input(InputEvent::Choice(0));
    let report = session.tick(0).expect("re-new-game tick");
    assert_eq!(report.state, SessionState::Initialize);
    assert!(session
        .take_events()
        .iter()
        .any(|e| matches!(e, SessionEvent::NewGameSelected)));
}

#[test]
fn command_load_with_text_options_passes_float9_through() {
    let mut session = Session::from_image(lifecycle_image(), lifecycle_options()).expect("open");

    // 开屏态直接写变量并存 Float9 文本档（system_save_in_binary=false）。
    session
        .kernel_mut()
        .system_store_mut()
        .write_int("RESULT", &[0], 4242)
        .expect("write RESULT");
    let dir = TempDir::new("cmd-text");
    let mut port = FsSavePort::new(dir.path());
    let float9_text = BridgeOptions {
        system_save_in_binary: false,
        text_segments: TextExtensionSegments::Float9,
        ..BridgeOptions::default()
    };
    session
        .handle_command(SessionCommand::SaveToSlot {
            slot: 3,
            port: &mut port,
            backup: None,
            game_base: game_base(),
            meta: save_meta(),
            options: float9_text,
            compress: false,
        })
        .expect("save float9 text");

    session
        .kernel_mut()
        .system_store_mut()
        .write_int("RESULT", &[0], 9999)
        .expect("drift RESULT");

    // 新命令变体显式携带 Float9 读选项，透传到 load_from_slot_with_kernel。
    let loaded = session
        .handle_command(SessionCommand::LoadFromSlotWithTextOptions {
            slot: 3,
            port: &mut port,
            game_base: game_base(),
            text_read_options: Some(TextReadOptions {
                segments: TextExtensionSegments::Float9,
                ..TextReadOptions::default()
            }),
        })
        .expect("load with text options");
    assert!(matches!(loaded, SessionCommandOutcome::SlotLoaded(_)));
    assert_eq!(
        session
            .kernel()
            .system_store()
            .read_int("RESULT", &[0])
            .expect("read restored RESULT"),
        4242
    );
    assert!(session
        .take_events()
        .iter()
        .any(|e| matches!(e, SessionEvent::SlotLoaded { slot: 3, .. })));
}
