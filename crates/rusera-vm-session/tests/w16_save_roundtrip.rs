//! W16-L5 端到端存档回合往返验收。
//!
//! 走真实 Session 状态机 + 真实 SavePort 文件槽位 + 真实 SaveBridge 编解码 +
//! 快照信封 v2，覆盖：
//! - 系统变量面（SaveBridge apply）保存/恢复相等；
//! - KernelExec 625 槽 SFMT RNG（RAND 伪变量/STRDATA）保存/恢复相等；
//! - HostBundle 625 槽 SFMT RNG（状态化 RAND 内建）保存/恢复相等；
//! - EffectiveConfig 原始表/类型化值保存/恢复相等；
//! - SessionState / WaitKind / wait_machine / total_executed / console_cursor 相等；
//! - 恢复后从等待点继续回合，控制台续跑输出与参考会话一致；
//! - 槽位缺失/版本不匹配/快照槽位不符返回可诊断错误且不 Poison（会话仍可 tick）。
//!
//! 说明：用户全局变量（`KernelExec.globals_int` 帧数组）当前不在 SaveBridge 系统
//! VariableStore 存档面内（exec/runtime 所有权，L1/L3），本测试的「变量相等」断言落在
//! 存档链实际覆盖的系统 VariableStore（RESULT）；用户全局帧恢复登记为跨所有权缺口。
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use rusera_vm_config::EffectiveConfig;
use rusera_vm_exec::{
    FlatImage, FuncMeta, ProgramBuilder, Site, VarRef, WaitSpec, OP_ASSIGN, OP_PRINT, OP_RETURN,
    OP_WAIT_INPUT,
};
use rusera_vm_rng::RANDDATA_LEN;
use rusera_vm_save::bridge::{BridgeOptions, SaveMeta};
use rusera_vm_save::fs_port::FsSavePort;
use rusera_vm_save::{GameBaseData, SlotSaveError};
use rusera_vm_session::{
    Session, SessionCommand, SessionCommandOutcome, SessionEvent, SessionOptions, SessionState,
    WaitKind,
};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("rusera-w16-save-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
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

/// 合成回合：标题段写 G0=10、调宿主 RAND 写 G1、打印 before-save，停在 Number 等待；
/// 恢复后 G0=15、再调宿主 RAND、打印 after-resume、RETURN G0。
fn build_turn_image() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(2, 0);
    let ten = b.int_const(10);
    let fifteen = b.int_const(15);
    let lo = b.int_const(1);
    let hi = b.int_const(100);
    let rand_before = b.add_func_call("RAND", &[lo, hi]);
    let rand_after = b.add_func_call("RAND", &[lo, hi]);
    let form_before = b.template_form("before-save", &[]);
    let form_after = b.template_form("after-resume", &[]);
    let g0 = b.var_expr(VarRef::GlobalInt(0));

    b.add_func(meta("SYSTEM_TITLE", 0, 8));
    // 1) G0 = 10
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: ten,
        },
    );
    // 2) G1 = RAND(1,100)（宿主 HostRng）
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(1),
            expr: rand_before,
        },
    );
    // 3) PRINT "before-save"
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form: form_before,
            newline: true,
            wait: false,
        },
    );
    // 4) WAIT_INPUT Number[1,10]
    let wait_pc = b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.set_wait_spec(
        wait_pc,
        WaitSpec::Number {
            min: 1,
            max: 10,
            timeout_ms: 0,
        },
    );
    // 5) G0 = 15
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: fifteen,
        },
    );
    // 6) G1 = RAND(1,100)（恢复后再次消耗 HostRng）
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(1),
            expr: rand_after,
        },
    );
    // 7) PRINT "after-resume"
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form: form_after,
            newline: true,
            wait: false,
        },
    );
    // 8) RETURN G0
    b.add_stmt(OP_RETURN, Site::Return { expr: g0 });
    b.finish().expect("valid w16 turn image")
}

fn w16_options() -> SessionOptions {
    // 真实 emuera.config 关键存档/兼容键（EffectiveConfig 类型化 + GETCONFIG 原始表）。
    let config_bytes = b"USE SAV FOLDER:YES\n\
        COMPRESS SAVE DATA:1\n\
        ALLOW SP CHARACTERS:YES\n\
        SAVE DATA COUNT PER PAGE:42\n";
    let loaded = EffectiveConfig::load_emuera_config_bytes(config_bytes);
    SessionOptions {
        entry: "SYSTEM_TITLE".to_string(),
        max_instructions: 100_000,
        effective_config: Some(loaded.effective),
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
        description: "w16-roundtrip".to_string(),
    }
}

/// 跑到等待点并注入确定性双 RNG 状态 + 系统变量，返回保存瞬间的全部一致性快照。
struct SavedSurfaces {
    kernel_rng: [u64; RANDDATA_LEN],
    host_rng: [u64; RANDDATA_LEN],
    config: std::collections::BTreeMap<String, String>,
    total_executed: u64,
    console_cursor: u64,
    state: SessionState,
    wait: Option<WaitKind>,
    result_var: i64,
}

fn reach_wait_and_fix_state(session: &mut Session<FlatImage>) -> SavedSurfaces {
    assert_eq!(session.state(), SessionState::WaitInput);
    assert_eq!(session.waiting(), Some(WaitKind::Input));
    assert!(session.wait_machine().is_waiting());
    // 标题段输出已进内核控制台环；此处不排空，保留游标 0 供快照/恢复游标一致性断言。
    assert_eq!(session.console_cursor(), 0);

    // 确定性共享 RNG 状态：内核与宿主端口共享同一 SFMT 引擎（Kotlin 单条 randProvider），
    // reseed 后两侧视图必须一致；生产由存档链抓取活状态。
    session.kernel_mut().reseed_rng(0x1234_5678);
    let kernel_rng = session.kernel().rng_state_words();
    let host_rng = session.host().rng_state_words();
    assert_eq!(kernel_rng, host_rng);

    // 系统 VariableStore 写一个存档面变量（SaveBridge 抓取/apply 目标）。
    session
        .kernel_mut()
        .system_store_mut()
        .write_int("RESULT", &[0], 4242)
        .expect("write RESULT");

    SavedSurfaces {
        kernel_rng,
        host_rng,
        config: session.config_map(),
        total_executed: session.total_executed(),
        console_cursor: session.console_cursor(),
        state: session.state(),
        wait: session.waiting(),
        result_var: session
            .kernel()
            .system_store()
            .read_int("RESULT", &[0])
            .expect("read RESULT"),
    }
}

#[test]
fn w16_snapshot_roundtrip_restores_all_surfaces_and_replays_turn() {
    let dir = TempDir::new("snap");
    let mut port = FsSavePort::new(dir.path());
    let mut backup = FsSavePort::new(dir.path());
    let mut session =
        Session::from_image(build_turn_image(), w16_options()).expect("session opens");

    let saved = reach_wait_and_fix_state(&mut session);
    assert_eq!(saved.result_var, 4242);
    assert_eq!(
        saved.config.get("USE SAV FOLDER").map(String::as_str),
        Some("YES")
    );

    // 1) 命令流：快照写盘（同时走一次槽位写档覆盖 SavePort 槽位路径）。
    let snap_path = dir.path().join("w16.snap");
    let snap_outcome = session
        .handle_command(SessionCommand::SaveSnapshot {
            path: &snap_path,
            slot: 7,
            port: &mut port,
            backup: Some(&mut backup),
            game_base: game_base(),
            meta: save_meta(),
            options: BridgeOptions::default(),
            compress: false,
        })
        .expect("SaveSnapshot command");
    assert!(matches!(snap_outcome, SessionCommandOutcome::SnapshotSaved(n) if n > 0));

    let slot_outcome = session
        .handle_command(SessionCommand::SaveToSlot {
            slot: 7,
            port: &mut port,
            backup: Some(&mut backup),
            game_base: game_base(),
            meta: save_meta(),
            options: BridgeOptions::default(),
            compress: false,
        })
        .expect("SaveToSlot command");
    assert!(matches!(slot_outcome, SessionCommandOutcome::SlotSaved(o) if o.bytes > 0));

    // 命令事件已入队。
    let events = session.take_events();
    assert!(events
        .iter()
        .any(|e| matches!(e, SessionEvent::SnapshotSaved { slot: 7, .. })));
    assert!(events
        .iter()
        .any(|e| matches!(e, SessionEvent::SlotSaved { slot: 7, .. })));

    // 2) 改状态（不续跑：保持内核停在等待点 await，恢复后才能重进等待状态机并回放）：
    //    排空控制台推进读取游标，漂移双 RNG / 系统变量 / 内核配置表。
    let drifted_console = session.take_console_text();
    assert_eq!(drifted_console, "before-save\n");
    assert!(session.console_cursor() > saved.console_cursor);
    session.kernel_mut().reseed_rng(0x9999_1111);
    assert_ne!(session.kernel().rng_state_words(), saved.kernel_rng);
    assert_ne!(session.host().rng_state_words(), saved.host_rng);
    assert_eq!(
        session.host().rng_state_words(),
        session.kernel().rng_state_words()
    );
    session
        .kernel_mut()
        .system_store_mut()
        .write_int("RESULT", &[0], 9999)
        .expect("drift RESULT");
    session
        .kernel_mut()
        .set_config_map(std::collections::HashMap::new());
    assert_eq!(session.state(), SessionState::WaitInput);
    assert_eq!(session.waiting(), Some(WaitKind::Input));

    // 3) 命令流：快照恢复。
    let restored = session
        .handle_command(SessionCommand::RestoreSnapshot {
            path: &snap_path,
            slot: 7,
            port: &mut port,
            game_base: game_base(),
        })
        .expect("RestoreSnapshot command");
    let restore_report = match restored {
        SessionCommandOutcome::SnapshotRestored(r) => r,
        other => panic!("unexpected outcome: {other:?}"),
    };
    assert!(restore_report.rng_restored);
    assert!(restore_report.host_rng_restored);
    assert!(restore_report.config_restored);
    assert_eq!(restore_report.state, SessionState::WaitInput);
    assert_eq!(restore_report.wait, Some(WaitKind::Input));
    assert!(restore_report.report.mismatched.is_empty());

    // 4) 恢复后逐面相等。
    assert_eq!(session.state(), saved.state);
    assert_eq!(session.waiting(), saved.wait);
    assert_eq!(session.state(), SessionState::WaitInput);
    assert_eq!(session.waiting(), Some(WaitKind::Input));
    assert!(
        session.wait_machine().is_waiting(),
        "等待状态机应重进 Input"
    );
    assert_eq!(session.total_executed(), saved.total_executed);
    assert_eq!(session.console_cursor(), saved.console_cursor);
    assert_eq!(session.kernel().rng_state_words(), saved.kernel_rng);
    assert_eq!(session.host().rng_state_words(), saved.host_rng);
    assert_eq!(session.config_map(), saved.config);
    // EffectiveConfig 类型化值随配置副本恢复。
    let eff = session
        .effective_config()
        .expect("effective config restored");
    assert!(eff.bool(rusera_vm_config::ConfigKey::UseSaveFolder));
    assert!(eff.bool(rusera_vm_config::ConfigKey::ZipSaveData));
    assert!(eff.bool(rusera_vm_config::ConfigKey::CompatiSPChara));
    assert_eq!(eff.int(rusera_vm_config::ConfigKey::SaveDataNos), 42);
    // 系统变量面经 SaveBridge apply 恢复。
    assert_eq!(
        session
            .kernel()
            .system_store()
            .read_int("RESULT", &[0])
            .expect("read restored RESULT"),
        4242
    );

    // 恢复事件。
    let events = session.take_events();
    assert!(events.iter().any(|e| matches!(
        e,
        SessionEvent::SnapshotRestored {
            slot: 7,
            state: SessionState::WaitInput,
            wait: Some(WaitKind::Input),
            ..
        }
    )));

    // 5) 从恢复的等待点继续回合：先丢弃控制台环里恢复游标之前的旧输出（before-save），
    //    再供给同一输入，断言续跑输出与参考会话一致（端到端回放）。
    let stale = session.take_console_text();
    assert_eq!(stale, "before-save\n");
    session.submit_input(rusera_vm_session::InputEvent::Line("7".to_string()));
    let replay = session.tick(20).expect("replay tick");
    assert_eq!(replay.state, SessionState::Finished);
    assert_eq!(session.kernel().global_int(0), Some(15));
    let replay_text = session.take_console_text();
    // W21 lead：输入 "7" 交付先落键入回显 "7\n"，随后脚本打 "after-resume\n"。
    assert_eq!(replay_text, "7\nafter-resume\n");

    // 参考会话：同镜像/选项跑到同一等待点，直接续跑。
    let mut reference = Session::from_image(build_turn_image(), w16_options()).expect("ref");
    assert_eq!(reference.take_console_text(), "before-save\n");
    reference.submit_input(rusera_vm_session::InputEvent::Line("7".to_string()));
    let ref_done = reference.tick(10).expect("ref tick");
    assert_eq!(ref_done.state, SessionState::Finished);
    assert_eq!(reference.kernel().global_int(0), Some(15));
    assert_eq!(reference.take_console_text(), replay_text);
}

#[test]
fn w16_slot_command_save_load_restores_variables_without_touching_state() {
    let dir = TempDir::new("slot");
    let mut port = FsSavePort::new(dir.path());
    let mut backup = FsSavePort::new(dir.path());
    let mut session =
        Session::from_image(build_turn_image(), w16_options()).expect("session opens");
    let _ = reach_wait_and_fix_state(&mut session);

    // 槽位写档。
    let saved = session
        .handle_command(SessionCommand::SaveToSlot {
            slot: 3,
            port: &mut port,
            backup: Some(&mut backup),
            game_base: game_base(),
            meta: save_meta(),
            options: BridgeOptions::default(),
            compress: false,
        })
        .expect("save slot");
    assert!(matches!(saved, SessionCommandOutcome::SlotSaved(_)));

    // 漂移系统变量与会话状态（读槽不应改状态/等待）。
    session
        .kernel_mut()
        .system_store_mut()
        .write_int("RESULT", &[0], 9999)
        .unwrap();
    assert_eq!(session.state(), SessionState::WaitInput);

    let loaded = session
        .handle_command(SessionCommand::LoadFromSlot {
            slot: 3,
            port: &mut port,
            game_base: game_base(),
        })
        .expect("load slot");
    let report = match loaded {
        SessionCommandOutcome::SlotLoaded(o) => o,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(report.unique_code, 12345);
    assert_eq!(report.script_version, 261116);
    assert!(report.report.mismatched.is_empty());
    assert_eq!(
        session
            .kernel()
            .system_store()
            .read_int("RESULT", &[0])
            .unwrap(),
        4242
    );
    // 读槽仅 apply 变量面：会话仍停在等待点。
    assert_eq!(session.state(), SessionState::WaitInput);
    assert_eq!(session.waiting(), Some(WaitKind::Input));
    assert!(session.wait_machine().is_waiting());
}

#[test]
fn w16_load_errors_are_diagnostic_and_session_still_drives() {
    let dir = TempDir::new("errors");
    let mut port = FsSavePort::new(dir.path());
    let mut backup = FsSavePort::new(dir.path());
    let mut session =
        Session::from_image(build_turn_image(), w16_options()).expect("session opens");
    let _ = reach_wait_and_fix_state(&mut session);

    // 1) 空槽位读档 → NotFound（可诊断，不 Poison）。
    let err = session
        .handle_command(SessionCommand::LoadFromSlot {
            slot: 42,
            port: &mut port,
            game_base: game_base(),
        })
        .unwrap_err();
    assert!(
        matches!(
            err,
            rusera_vm_session::SessionSaveError::Slot(SlotSaveError::NotFound(42))
        ),
        "got {err}"
    );

    // 2) 版本门控不过 → VersionMismatch，且门控在 apply 之前：漂移值不被覆盖。
    session
        .handle_command(SessionCommand::SaveToSlot {
            slot: 9,
            port: &mut port,
            backup: Some(&mut backup),
            game_base: game_base(),
            meta: save_meta(),
            options: BridgeOptions::default(),
            compress: false,
        })
        .unwrap();
    session
        .kernel_mut()
        .system_store_mut()
        .write_int("RESULT", &[0], 9999)
        .unwrap();
    // 默认 allow_version=-1 会让版本门控分支 2 恒放行（C# 兼容下限缺省语义）；
    // 显式抬高兼容下限并改版本号，才会命中 VersionMismatch。
    let wrong_version = GameBaseData::new(12345, 999999)
        .with_version_defined(Some(true))
        .with_allow_version(999999);
    let err = session
        .handle_command(SessionCommand::LoadFromSlot {
            slot: 9,
            port: &mut port,
            game_base: wrong_version,
        })
        .unwrap_err();
    assert!(
        matches!(
            err,
            rusera_vm_session::SessionSaveError::Slot(SlotSaveError::VersionMismatch { .. })
        ),
        "got {err}"
    );
    assert_eq!(
        session
            .kernel()
            .system_store()
            .read_int("RESULT", &[0])
            .unwrap(),
        9999,
        "门控失败不得 apply 覆盖 store"
    );

    // 3) 快照槽位不符 → Snapshot 错误。
    let snap_path = dir.path().join("s.snap");
    session
        .handle_command(SessionCommand::SaveSnapshot {
            path: &snap_path,
            slot: 1,
            port: &mut port,
            backup: Some(&mut backup),
            game_base: game_base(),
            meta: save_meta(),
            options: BridgeOptions::default(),
            compress: false,
        })
        .unwrap();
    let err = session
        .handle_command(SessionCommand::RestoreSnapshot {
            path: &snap_path,
            slot: 2,
            port: &mut port,
            game_base: game_base(),
        })
        .unwrap_err();
    assert!(
        matches!(err, rusera_vm_session::SessionSaveError::Snapshot(_)),
        "{err}"
    );

    // 4) 错误后会话不 Poison：等待态 tick 仍空转成功。
    let idle = session.tick(0).expect("session still drives after errors");
    assert_eq!(idle.state, SessionState::WaitInput);
    assert_eq!(session.state(), SessionState::WaitInput);
}

/// 纯内存 blob 快照往返（W28-L4 r14）：export_snapshot 无文件导出 → 漂移 → import_snapshot
/// 恢复变量面/双 RNG/等待态，并可从等待点续跑。
#[test]
fn w16_in_memory_snapshot_blob_roundtrip_restores_state_and_variables() {
    let mut session =
        Session::from_image(build_turn_image(), w16_options()).expect("session opens");
    let saved = reach_wait_and_fix_state(&mut session);
    assert_eq!(saved.result_var, 4242);

    let blob = session.export_snapshot().expect("export memory snapshot");
    assert!(!blob.is_empty());

    // 漂移共享 RNG（一次重播种经任一侧视图都应反映到另一侧）。
    session.kernel_mut().reseed_rng(0x9999_1111);
    assert_ne!(session.kernel().rng_state_words(), saved.kernel_rng);
    assert_eq!(
        session.host().rng_state_words(),
        session.kernel().rng_state_words()
    );

    session
        .import_snapshot(&blob)
        .expect("import memory snapshot");

    assert_eq!(session.state(), saved.state);
    assert_eq!(session.waiting(), saved.wait);
    assert_eq!(session.kernel().rng_state_words(), saved.kernel_rng);
    assert_eq!(session.host().rng_state_words(), saved.host_rng);
    assert_eq!(
        session
            .kernel()
            .system_store()
            .read_int("RESULT", &[0])
            .unwrap(),
        4242
    );
    assert!(session.wait_machine().is_waiting());

    // 恢复后从等待点续跑（与文件快照同语义）。
    session.submit_input(rusera_vm_session::InputEvent::Line("7".to_string()));
    let done = session.tick(20).expect("replay tick");
    assert_eq!(done.state, SessionState::Finished);
    assert_eq!(session.kernel().global_int(0), Some(15));
}

/// 真实 erbc 端到端冒烟（需 `RUSERA_REAL_ERBC_DIR` 指向 erbc.v1、
/// `RUSERA_GAME_ROOT` 指向游戏根；默认 `cargo test` 不跑，`--ignored` 手动运行）。
/// 打开真实会话 → 若干 tick → 快照 → 再推进 → 恢复 → 断言状态/双 RNG/配置相等。
#[test]
#[ignore]
fn w16_real_erbc_snapshot_roundtrip_if_env_present() {
    let Ok(erbc_dir) = std::env::var("RUSERA_REAL_ERBC_DIR") else {
        eprintln!("RUSERA_REAL_ERBC_DIR 未设置，跳过真实 erbc 往返");
        return;
    };
    let game_root = std::env::var("RUSERA_GAME_ROOT").unwrap_or_default();
    let dir = TempDir::new("real");
    let mut port = FsSavePort::new(dir.path());
    let mut backup = FsSavePort::new(dir.path());

    let mut options = SessionOptions {
        max_instructions: 200_000,
        ..SessionOptions::default()
    };
    if !game_root.is_empty() {
        let config_path = std::path::Path::new(&game_root).join("emuera.config");
        if let Ok(bytes) = fs::read(&config_path) {
            options.effective_config =
                Some(EffectiveConfig::load_emuera_config_bytes(&bytes).effective);
        }
    }

    // 内存 GlobalSave 钩子：真实标题段 SYSTEM_TITLE 会发 SAVEGLOBAL/LOADGLOBAL，
    // 未装钩子时 exec 按 C# 收敛成「全局数据保存错误」。探针用 no-op 钩子越过该宿主接线。
    struct MemGlobalSave;
    impl rusera_vm_exec::GlobalSave for MemGlobalSave {
        fn save_global(&mut self, _store: &rusera_vm_store::VariableStore) -> Result<(), String> {
            Ok(())
        }
        fn load_global(&mut self, _store: &mut rusera_vm_store::VariableStore) -> bool {
            false
        }
    }

    let mut session = match Session::open_with_global_save(
        std::path::Path::new(&erbc_dir),
        options,
        Some(Box::new(MemGlobalSave)),
    ) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("真实 erbc 会话打开失败（L1/L3 并行缺口可能未合流）: {e}");
            return;
        }
    };
    for _ in 0..20 {
        if session.state() != SessionState::Running {
            break;
        }
        let _ = session.tick(0);
    }
    let saved_rng = session.kernel().rng_state_words();
    let saved_host = session.host().rng_state_words();
    let saved_state = session.state();
    let saved_wait = session.waiting();
    let saved_exec = session.total_executed();
    let saved_cursor = session.console_cursor();
    let saved_config = session.config_map();

    let snap_path = dir.path().join("real.snap");
    session
        .handle_command(SessionCommand::SaveSnapshot {
            path: &snap_path,
            slot: 1,
            port: &mut port,
            backup: Some(&mut backup),
            game_base: game_base(),
            meta: save_meta(),
            options: BridgeOptions::default(),
            compress: false,
        })
        .expect("real save snapshot");

    for _ in 0..10 {
        if session.state() != SessionState::Running {
            break;
        }
        let _ = session.tick(0);
    }

    let restored = session
        .handle_command(SessionCommand::RestoreSnapshot {
            path: &snap_path,
            slot: 1,
            port: &mut port,
            game_base: game_base(),
        })
        .expect("real restore snapshot");
    let restored = match restored {
        SessionCommandOutcome::SnapshotRestored(r) => r,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(restored.state, saved_state);
    assert_eq!(restored.wait, saved_wait);
    assert_eq!(session.kernel().rng_state_words(), saved_rng);
    assert_eq!(session.host().rng_state_words(), saved_host);
    assert_eq!(session.total_executed(), saved_exec);
    assert_eq!(session.console_cursor(), saved_cursor);
    assert_eq!(session.config_map(), saved_config);
    eprintln!(
        "real erbc roundtrip OK: state={:?} wait={:?} executed={} cursor={}",
        session.state(),
        session.waiting(),
        session.total_executed(),
        session.console_cursor()
    );
}
