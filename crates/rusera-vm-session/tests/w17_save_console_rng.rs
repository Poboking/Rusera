//! W17-L5 存档遗留口径锁定：
//! 1. 控制台环：快照**只回滚 Session 读取游标 `console_cursor`**，不回滚内核 append-only
//!    控制台块日志内容（`KernelExec.console_delta` 不消费/不清空）；与 C# LOADDATA 只还原
//!    变量面、不回滚控制台历史一致。若需整屏内容回滚，需 exec 控制台截断 API 或
//!    desktop/realturn 显示层环存储配合（见 save_api.rs 模块文档「跨所有权缺口」）。
//! 2. 双 RNG：`KernelExec.rng` 与 `HostBundle.rng` 是两套独立 625 槽 SFMT，**不合并**；
//!    信封 v3 分别承载、恢复分别回装，本测试锁定独立性防回归（不声称合并）。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use rusera_vm_exec::{
    FlatImage, FuncMeta, ProgramBuilder, Site, OP_PRINT, OP_RETURN, OP_WAIT_INPUT,
};
use rusera_vm_rng::RANDDATA_LEN;
use rusera_vm_save::bridge::{BridgeOptions, SaveMeta};
use rusera_vm_save::fs_port::FsSavePort;
use rusera_vm_save::GameBaseData;
use rusera_vm_session::{decode_snapshot, Session, SessionOptions, SessionState};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("rusera-w17-legacy-{tag}-{}-{n}", std::process::id()));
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

fn game_base() -> GameBaseData {
    GameBaseData::new(12345, 261116).with_version_defined(Some(true))
}
fn save_meta() -> SaveMeta {
    SaveMeta {
        unique_code: 12345,
        script_version: 261116,
        description: "w17-legacy".to_string(),
    }
}

/// 打印一行后停在输入等待，供游标/双 RNG 快照往返。
fn wait_image() -> FlatImage {
    let mut b = ProgramBuilder::new();
    let form = b.template_form("before-save", &[]);
    let seven = b.int_const(7);
    b.add_func(FuncMeta {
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
    });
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

fn save_snapshot(
    session: &mut Session<FlatImage>,
    dir: &TempDir,
    slot: i32,
    port: &mut FsSavePort,
    backup: &mut FsSavePort,
    tag: &str,
) -> PathBuf {
    let path = dir.path().join(format!("{tag}.snap"));
    session
        .save_snapshot_with_kernel(
            &path,
            slot,
            port,
            Some(backup),
            &game_base(),
            save_meta(),
            &BridgeOptions::default(),
            false,
        )
        .expect("save snapshot");
    path
}

#[test]
fn w17_console_ring_cursor_only_rollback_content_retained() {
    let dir = TempDir::new("console");
    let mut port = FsSavePort::new(dir.path());
    let mut backup = FsSavePort::new(dir.path());
    let mut session =
        Session::from_image(wait_image(), SessionOptions::default()).expect("session");
    assert_eq!(session.state(), SessionState::WaitInput);
    assert_eq!(session.console_cursor(), 0);

    let path = save_snapshot(&mut session, &dir, 2, &mut port, &mut backup, "c");

    // 排空控制台推进读取游标。
    assert_eq!(session.take_console_text(), "before-save\n");
    assert!(session.console_cursor() > 0);

    session
        .restore_snapshot_with_kernel(&path, 2, &mut port, &game_base())
        .expect("restore");
    assert_eq!(session.console_cursor(), 0, "读取游标回滚到存档值");

    // 内核 append-only 块日志内容不随快照回滚。
    let delta = session.kernel_mut().console_delta(0);
    assert!(
        !delta.chunks.is_empty(),
        "控制台块环内容不回滚（cursor-only 口径）"
    );

    // 游标复位后再次读取，旧块仍可读出：只回滚游标、未清内容。
    assert_eq!(session.take_console_text(), "before-save\n");
}

#[test]
fn w17_shared_rng_engine_restored_and_mirrored_in_envelope() {
    let dir = TempDir::new("rng");
    let mut port = FsSavePort::new(dir.path());
    let mut backup = FsSavePort::new(dir.path());
    let mut session =
        Session::from_image(wait_image(), SessionOptions::default()).expect("session");

    session.kernel_mut().reseed_rng(0x1234_5678);
    let saved: [u64; RANDDATA_LEN] = session.kernel().rng_state_words();
    assert_eq!(
        session.host().rng_state_words(),
        saved,
        "内核与宿主端口共享同一 SFMT 引擎状态字"
    );

    let path = save_snapshot(&mut session, &dir, 3, &mut port, &mut backup, "r");

    // 信封 v3 两栏仍保留，但共享引擎下单快照口径为同一活状态。
    let snap = decode_snapshot(&fs::read(&path).expect("read snap")).expect("decode v3");
    assert_eq!(snap.rng_words, saved);
    assert_eq!(snap.host_rng_words, saved);
    assert_eq!(snap.rng_words, snap.host_rng_words);

    // 从任一侧视图漂移共享引擎，另一侧必须同步可见。
    session.host_mut().seed_rng(0xAAAA_2222);
    let drifted = session.host().rng_state_words();
    assert_ne!(drifted, saved);
    assert_eq!(session.kernel().rng_state_words(), drifted);

    let report = session
        .restore_snapshot_with_kernel(&path, 3, &mut port, &game_base())
        .expect("restore");
    assert!(report.rng_restored);
    assert!(report.host_rng_restored);
    assert_eq!(session.kernel().rng_state_words(), saved);
    assert_eq!(session.host().rng_state_words(), saved);

    // 共享防回归：经任一侧重播种，内核与宿主端口读到的状态必须一致。
    session.host_mut().seed_rng(0x1111_2222);
    let after = session.host().rng_state_words();
    assert_eq!(session.kernel().rng_state_words(), after);
    assert_ne!(after, saved);
    session.kernel_mut().reseed_rng(0x3333_4444);
    assert_eq!(
        session.host().rng_state_words(),
        session.kernel().rng_state_words()
    );
}
