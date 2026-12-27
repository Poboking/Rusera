//! W17-L5 用户全局帧（`KernelExec.globals_int/str`，VAR_GLOBAL_INT/STR）存档收口。
//!
//! 现状（本 lane 所有权内可落地部分）：
//! - 快照信封 v3 按 `(槽位, 值)` 捕获用户全局帧（长度取 `FlatStmtSource::global_counts`，
//!   值取只读 `KernelExec::global_int/global_str`），随真实存档文件落盘并可解码；
//! - 恢复侧**不做假恢复**：exec 仅暴露只读单槽访问器，无批量写回 API，
//!   `SessionSnapshotRestore::user_globals_restored` 恒 `false`。
//!
//! 跨所有权接线（L4/lead，`rusera-vm-exec/src/vm.rs`）：
//! ```ignore
//! pub fn load_user_globals(&mut self, ints: &[(u32, i64)], strs: &[(u32, String)])
//! ```
//! 接通后在 `save_api.rs::finish_snapshot_restore` 回装并把 `user_globals_restored` 置真，
//! 本测试末尾的「活帧未回滚」断言应翻转为「读档后 G0==10 且续跑一致」的完整 e2e。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use rusera_vm_exec::{
    FlatImage, FuncMeta, ProgramBuilder, Site, VarRef, WaitSpec, OP_ASSIGN, OP_PRINT, OP_RETURN,
    OP_WAIT_INPUT,
};
use rusera_vm_save::bridge::{BridgeOptions, SaveMeta};
use rusera_vm_save::fs_port::FsSavePort;
use rusera_vm_save::GameBaseData;
use rusera_vm_session::{decode_snapshot, InputEvent, Session, SessionOptions, SessionState};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "rusera-w17-globals-{tag}-{}-{n}",
            std::process::id()
        ));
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
        description: "w17-globals".to_string(),
    }
}

/// 标题段：G0=10、G1=20、打印、停 Number 等待；恢复后续跑 G0=99、打印、RETURN G0。
fn build_globals_image() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(2, 0);
    let ten = b.int_const(10);
    let twenty = b.int_const(20);
    let ninety_nine = b.int_const(99);
    let form_before = b.template_form("g-before", &[]);
    let form_after = b.template_form("g-after", &[]);
    let g0 = b.var_expr(VarRef::GlobalInt(0));

    b.add_func(FuncMeta {
        name: "SYSTEM_TITLE".to_string(),
        entry: 0,
        end: 7,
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
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: ten,
        },
    );
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(1),
            expr: twenty,
        },
    );
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form: form_before,
            newline: true,
            wait: false,
        },
    );
    let wait_pc = b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.set_wait_spec(
        wait_pc,
        WaitSpec::Number {
            min: 1,
            max: 10,
            timeout_ms: 0,
        },
    );
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: ninety_nine,
        },
    );
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form: form_after,
            newline: true,
            wait: false,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: g0 });
    b.finish().expect("valid globals image")
}

#[test]
fn w17_user_globals_captured_in_snapshot_but_restore_blocked_on_exec_accessor() {
    let dir = TempDir::new("snap");
    let mut port = FsSavePort::new(dir.path());
    let mut backup = FsSavePort::new(dir.path());
    let mut session =
        Session::from_image(build_globals_image(), SessionOptions::default()).expect("session");
    assert_eq!(session.state(), SessionState::WaitInput);
    assert_eq!(session.kernel().global_int(0), Some(10));
    assert_eq!(session.kernel().global_int(1), Some(20));

    let path = dir.path().join("globals.snap");
    let written = session
        .save_snapshot_with_kernel(
            &path,
            1,
            &mut port,
            Some(&mut backup),
            &game_base(),
            save_meta(),
            &BridgeOptions::default(),
            false,
        )
        .expect("save snapshot");
    assert!(written > 0);

    // 信封 v3 真实落盘并可解码：用户全局帧在档。
    let snap = decode_snapshot(&fs::read(&path).expect("read snap")).expect("decode v3");
    assert!(snap.user_globals_int.contains(&(0, 10)));
    assert!(snap.user_globals_int.contains(&(1, 20)));

    // 漂移：续跑等待点，脚本把 G0 改成 99 并结束。
    session.submit_input(InputEvent::Line("7".to_string()));
    let replay = session.tick(20).expect("replay tick");
    assert_eq!(replay.state, SessionState::Finished);
    assert_eq!(session.kernel().global_int(0), Some(99));

    // 读档：系统面 / RNG / 游标 / 用户全局活帧全部恢复。
    let report = session
        .restore_snapshot_with_kernel(&path, 1, &mut port, &game_base())
        .expect("restore snapshot");
    assert_eq!(report.user_globals_captured, 2);
    assert!(report.user_globals_restored, "load_user_globals 已接通");
    // 漂移值 99 被快照中的 10/20 覆盖（活帧真实回滚）。
    assert_eq!(session.kernel().global_int(0), Some(10));
    assert_eq!(session.kernel().global_int(1), Some(20));
}
