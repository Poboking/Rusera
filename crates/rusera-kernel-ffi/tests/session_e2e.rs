#![cfg(feature = "c-abi")]
//! 会话轨内存 e2e（W28-R2-L1 r10 任务 3）：不依赖游戏语料，用 `ProgramBuilder` 内存构造
//! 一个含 `EVENTFIRST` 的最小 ERIM 镜像，经 C ABI handle 驱动完整一回合：
//!
//! open → OP_SESSION_LOAD（无 SYSTEM_TITLE → 开屏菜单等待）→ tick（仍等待）→
//! OP_SESSION_INPUT(Choice 0) → tick（Initialize）→ tick（EVENTFIRST 执行 → Finished）→
//! OP_SESSION_CONSOLE 取到输出帧 → rusera_kernel_drain 信封可解码 → abort 透传 → close。
//!
//! 钉住「app 主链切到 Rust 内核后会话轨可用」的最小契约；脚本内 WAITINPUT 的 Line 路径由
//! ffi `session_input(kind=0)` + `Session::tick_wait_input` 生产代码承接，本用例用开屏菜单
//! Choice 路径避免依赖未核实的 WAITINPUT 指令编码。

use std::ffi::c_char;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use rusera_kernel_ffi::exports::{
    rusera_kernel_abort, rusera_kernel_buf_free, rusera_kernel_call, rusera_kernel_close,
    rusera_kernel_drain, rusera_kernel_last_error, rusera_kernel_open, RuseraByteBuf,
};
use rusera_kernel_ffi::handle::RuseraKernel;
use rusera_kernel_wire as w;
use rusera_kernel_wire::{
    CallFunction, Cmd, GetConsole, KernelConfig, Reply, ReplyEnvelope, SessionConfig,
    SessionExportSnapshot, SessionImportSnapshot, SessionInput, SessionLoad, SessionLoadSlot,
    SessionRestoreSnapshot, SessionSaveSlot, SessionSaveSnapshot, SessionVmInput, Step,
    VM_INPUT_FOCUSED, VM_INPUT_IME_COMMIT, VM_INPUT_KEY, VM_INPUT_RESIZED,
};
use rusera_vm_exec::{FuncMeta, ProgramBuilder, Site, NO_EXPR, OP_PRINTV, OP_RETURN};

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

fn cfg(heap_soft_limit_bytes: u64) -> KernelConfig {
    KernelConfig {
        log_level: 0,
        heap_soft_limit_bytes,
        window_max_blocks: 0,
        flags: w::KERNEL_FLAGS_NONE,
        log_path: None,
        game_root: None,
    }
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn write_temp_erbc(b: &ProgramBuilder, tag: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "rusera-session-e2e-{}-{}-{}.erbc",
        std::process::id(),
        tag,
        seq
    ));
    let bytes = b.encode().expect("encode image");
    std::fs::write(&path, bytes).expect("write temp erbc");
    path
}

fn text(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn open_raw(cfg: &KernelConfig) -> *mut RuseraKernel {
    let cfg_bytes = cfg.encode().expect("encode cfg");
    let mut k: *mut RuseraKernel = std::ptr::null_mut();
    let st = unsafe {
        rusera_kernel_open(
            cfg_bytes.as_ptr(),
            cfg_bytes.len() as u32,
            &mut k as *mut *mut RuseraKernel,
        )
    };
    assert_eq!(st, w::STATUS_OK, "open must succeed");
    assert!(!k.is_null());
    k
}

fn last_error(k: *mut RuseraKernel) -> String {
    let mut buf = [0u8; 512];
    let mut len: u32 = 0;
    let st = unsafe {
        rusera_kernel_last_error(
            k,
            buf.as_mut_ptr() as *mut c_char,
            buf.len() as u32,
            &mut len,
        )
    };
    assert_eq!(st, w::STATUS_OK);
    let n = (len as usize).min(buf.len());
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

unsafe fn send(k: *mut RuseraKernel, cmd: Cmd) -> (i32, ReplyEnvelope) {
    let req = cmd
        .request()
        .expect("build request")
        .encode()
        .expect("encode req");
    let mut out = RuseraByteBuf::empty();
    let status = unsafe { rusera_kernel_call(k, req.as_ptr(), req.len() as u32, &mut out) };
    let bytes: &[u8] = if out.len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(out.ptr, out.len as usize) }
    };
    let env = ReplyEnvelope::decode(bytes).expect("reply envelope must decode");
    unsafe { rusera_kernel_buf_free(&mut out) };
    (status, env)
}

fn reply(env: &ReplyEnvelope) -> Reply {
    Reply::decode(env.reply_tag, &env.reply).expect("decode typed reply")
}

fn session_state(env: &ReplyEnvelope) -> w::SessionStateReply {
    match reply(env) {
        Reply::SessionState(s) => s,
        other => panic!("expected SessionState reply, got {other:?}"),
    }
}

/// 最小镜像：`EVENTFIRST` 打印整数 42 后返回（开屏菜单 Choice(0) → Initialize → 派发它）。
fn build_event_first() -> ProgramBuilder {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    let v42 = b.int_const(42);
    // 2 条语句（PRINT + RETURN），函数范围 [0,2)。
    b.add_func(meta("EVENTFIRST", 0, 2));
    b.add_stmt(
        OP_PRINTV,
        Site::PrintValue {
            expr: v42,
            newline: true,
            wait: false,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b
}

#[test]
fn session_drives_start_wait_input_returned_console_frame() {
    let path = write_temp_erbc(&build_event_first(), "event-first");
    let k = open_raw(&cfg(0));

    // 1. 会话装载：程序无 SYSTEM_TITLE → 构造期落开屏菜单等待（WaitInput/OpeningMenu）。
    let load = SessionLoad {
        erbc: text(path.to_str().expect("utf8 temp path")),
        meta: Vec::new(),
        stmt_idx: Vec::new(),
        entry: text("SYSTEM_TITLE"),
        max_instructions: 100_000,
        flags: 0,
        ..Default::default()
    };
    let (st, env) = unsafe { send(k, Cmd::SessionLoad(load)) };
    if st != w::STATUS_OK {
        panic!(
            "session load failed status={st} env={env:?} last_error={}",
            last_error(k)
        );
    }
    let s0 = session_state(&env);
    assert_eq!(s0.state, 3, "load 后应在 WaitInput，实际 {}", s0.state);
    assert_eq!(s0.wait_kind, 3, "应为 OpeningMenu，实际 {}", s0.wait_kind);

    // 2. 无输入 tick：开屏菜单仍等待。
    let (st, env) = unsafe {
        send(
            k,
            Cmd::SessionTick(Step {
                max_instructions: 100_000,
                now_ms: 0,
            }),
        )
    };
    assert_eq!(st, w::STATUS_OK);
    assert_eq!(session_state(&env).state, 3);

    // 3. 注入文本输入 "0"（kind=0）：开屏菜单应转译成 Choice(0)（新游戏）；输入只入队，本拍状态不变。
    let (st, _) = unsafe {
        send(
            k,
            Cmd::SessionInput(SessionInput {
                kind: 0,
                text: text("0"),
                int_value: 0,
                now_ms: 0,
            }),
        )
    };
    assert_eq!(st, w::STATUS_OK);

    // 4. tick：消费 Choice(0) → Initialize（下一拍才派发 EVENTFIRST）。
    let (st, env) = unsafe {
        send(
            k,
            Cmd::SessionTick(Step {
                max_instructions: 100_000,
                now_ms: 0,
            }),
        )
    };
    assert_eq!(st, w::STATUS_OK);
    assert_eq!(session_state(&env).state, 1, "Choice(0) 后应进 Initialize");

    // 5. tick：Initialize → EVENTFIRST 执行 PRINT 42 + RETURN → Finished。
    let (st, env) = unsafe {
        send(
            k,
            Cmd::SessionTick(Step {
                max_instructions: 100_000,
                now_ms: 0,
            }),
        )
    };
    assert_eq!(st, w::STATUS_OK);
    let fin = session_state(&env);
    assert_eq!(
        fin.state, 4,
        "EVENTFIRST 返回后应 Finished，实际 {}",
        fin.state
    );

    // 6. 控制台帧含 EVENTFIRST 输出 42。
    let (st, env) = unsafe { send(k, Cmd::SessionConsole(GetConsole { since_seq: 0 })) };
    assert_eq!(st, w::STATUS_OK);
    let chunks = match reply(&env) {
        Reply::Console(d) => d.chunks,
        other => panic!("expected Console reply, got {other:?}"),
    };
    let mut text_out = String::new();
    for c in &chunks {
        if c.kind == w::PrintKind::Text {
            text_out.push_str(&String::from_utf16_lossy(&c.text));
        } else {
            text_out.push('\n');
        }
    }
    assert!(
        text_out.contains("42"),
        "console 应含 EVENTFIRST 输出 42，实际 {text_out:?}"
    );

    // 6a. OP_SESSION_DISPLAY：富显示行模型同样应含可见文本 42。
    let (st, env) = unsafe { send(k, Cmd::SessionDisplay) };
    assert_eq!(st, w::STATUS_OK);
    let disp = match reply(&env) {
        Reply::Display(d) => d,
        other => panic!("expected Display reply, got {other:?}"),
    };
    let disp_text: String = disp
        .lines
        .iter()
        .flat_map(|l| l.segments.iter())
        .map(|s| String::from_utf16_lossy(&s.text))
        .collect::<Vec<_>>()
        .join("");
    assert!(
        disp_text.contains("42"),
        "SessionDisplay 应含 42，实际 {disp_text:?}"
    );

    // 6b. OP_SESSION_CALL（op13）：Finished 态经会话轨顶层调用重入 EVENTFIRST，回 SessionState。
    let (st, env) = unsafe {
        send(
            k,
            Cmd::SessionCall(CallFunction {
                name: text("EVENTFIRST"),
                max_instructions: 100_000,
                now_ms: 0,
            }),
        )
    };
    assert_eq!(st, w::STATUS_OK, "session call failed: {}", last_error(k));
    let called = session_state(&env);
    assert_eq!(
        called.state, 4,
        "重入 EVENTFIRST 返回后应 Finished，实际 {}",
        called.state
    );

    // 6c. OP_SESSION_SAVE/RESTORE_SNAPSHOT（op14/15）：经 C ABI 走公开会话命令流写/读快照
    // 文件（内部 encode/decode_snapshot），不依赖游戏语料；session 层往返语义由其自身 w17 测试覆盖。
    let snap_seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let snap_path = std::env::temp_dir().join(format!(
        "rusera-session-e2e-{}-snap-{}.snap",
        std::process::id(),
        snap_seq
    ));
    let snap_units = text(snap_path.to_str().expect("utf8 temp path"));
    let (st, _) = unsafe {
        send(
            k,
            Cmd::SessionSaveSnapshot(SessionSaveSnapshot {
                path: snap_units.clone(),
                slot: 7,
                unique_code: 12345,
                script_version: 261116,
                description: text("e2e"),
                compress: 0,
            }),
        )
    };
    assert_eq!(st, w::STATUS_OK, "save snapshot failed: {}", last_error(k));
    assert!(
        snap_path.exists() && snap_path.metadata().unwrap().len() > 0,
        "snap file must be written"
    );
    let (st, _) = unsafe {
        send(
            k,
            Cmd::SessionRestoreSnapshot(SessionRestoreSnapshot {
                path: snap_units,
                slot: 7,
                unique_code: 12345,
                script_version: 261116,
            }),
        )
    };
    assert_eq!(
        st,
        w::STATUS_OK,
        "restore snapshot failed: {}",
        last_error(k)
    );
    let _ = std::fs::remove_file(&snap_path);

    // 6f. OP_SESSION_EXPORT/IMPORT_SNAPSHOT（op19/20）：纯内存 blob 往返（无文件 IO）。
    let (st, env) = unsafe { send(k, Cmd::SessionExportSnapshot(SessionExportSnapshot)) };
    assert_eq!(
        st,
        w::STATUS_OK,
        "export snapshot failed: {}",
        last_error(k)
    );
    assert_eq!(env.reply_tag, w::REPLY_SNAPSHOT_BLOB);
    let exported = match reply(&env) {
        Reply::SnapshotBlob(b) => b.bytes,
        other => panic!("expected SnapshotBlob reply, got {other:?}"),
    };
    assert!(
        !exported.is_empty(),
        "exported snapshot blob must be non-empty"
    );
    let (st, _) = unsafe {
        send(
            k,
            Cmd::SessionImportSnapshot(SessionImportSnapshot {
                bytes: exported.clone(),
            }),
        )
    };
    assert_eq!(
        st,
        w::STATUS_OK,
        "import snapshot failed: {}",
        last_error(k)
    );
    // 导入后仍可再次导出（状态机未坏）。
    let (st, env) = unsafe { send(k, Cmd::SessionExportSnapshot(SessionExportSnapshot)) };
    assert_eq!(st, w::STATUS_OK);
    assert_eq!(env.reply_tag, w::REPLY_SNAPSHOT_BLOB);
    // 非法 blob 是快照解码失败 → LOAD_ERROR；decode 失败在恢复前返回，不污染会话（后续 6e/6d 仍跑）。
    let (st, _) = unsafe {
        send(
            k,
            Cmd::SessionImportSnapshot(SessionImportSnapshot {
                bytes: vec![0xDE, 0xAD, 0xBE, 0xEF],
            }),
        )
    };
    assert_eq!(
        st,
        w::STATUS_LOAD_ERROR,
        "corrupt blob must map to load error"
    );

    // 6e. OP_SESSION_FEED_VM（op18）：归一键盘事件经 C ABI 装配进 feed_vm_event。
    // 当前 Finished 态非 WaitInput，feed 回 idle 报告（不声称消费）；WaitInput 消费语义归 session/input 单测。
    let (st, env) = unsafe {
        send(
            k,
            Cmd::SessionFeedVm(SessionVmInput {
                kind: VM_INPUT_KEY,
                now_ms: 1000,
                key: 0x0D,
                modifiers: 0,
                state: 0,
                repeat: 0,
                text: vec![0x000D],
                ..SessionVmInput::default()
            }),
        )
    };
    assert_eq!(st, w::STATUS_OK, "feed vm failed: {}", last_error(k));
    assert_eq!(env.reply_tag, w::REPLY_SESSION_STATE);
    // 越界 VK（>255）在 ffi 装配层拒绝（STATUS_INVALID_ARG），不进 session。
    let (st, _) = unsafe {
        send(
            k,
            Cmd::SessionFeedVm(SessionVmInput {
                kind: VM_INPUT_KEY,
                now_ms: 1000,
                key: 999,
                ..SessionVmInput::default()
            }),
        )
    };
    assert_eq!(
        st,
        w::STATUS_INVALID_ARG,
        "out-of-range VK must be rejected"
    );

    // r16：op18 请求方向补齐 Resized/ImeCommit/Focused（与事件方向 8/8 对称）；Finished 态 feed 回 idle 报告。
    for input in [
        SessionVmInput {
            kind: VM_INPUT_RESIZED,
            now_ms: 1001,
            width: 1280,
            height: 720,
            ..SessionVmInput::default()
        },
        SessionVmInput {
            kind: VM_INPUT_IME_COMMIT,
            now_ms: 1002,
            text: vec![0x3042, 0x3044],
            ..SessionVmInput::default()
        },
        SessionVmInput {
            kind: VM_INPUT_FOCUSED,
            now_ms: 1003,
            state: 1,
            ..SessionVmInput::default()
        },
    ] {
        let (st, env) = unsafe { send(k, Cmd::SessionFeedVm(input)) };
        assert_eq!(
            st,
            w::STATUS_OK,
            "feed vm r16 input failed: {}",
            last_error(k)
        );
        assert_eq!(env.reply_tag, w::REPLY_SESSION_STATE);
    }

    // 6d. OP_SESSION_SAVE/LOAD_SLOT（op16/17）：Normal 槽位经 FsSavePort 写/读往返（内存 ERIM + TempDir）。
    let slot_seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let slot_root = std::env::temp_dir().join(format!(
        "rusera-session-e2e-{}-slot-{}",
        std::process::id(),
        slot_seq
    ));
    std::fs::create_dir_all(&slot_root).expect("create slot root");
    let slot_root_units = text(slot_root.to_str().expect("utf8 slot root"));
    let (st, _) = unsafe {
        send(
            k,
            Cmd::SessionSaveSlot(SessionSaveSlot {
                root: slot_root_units.clone(),
                slot: 8,
                unique_code: 12345,
                script_version: 261116,
                description: text("e2e-slot"),
                compress: 0,
            }),
        )
    };
    assert_eq!(st, w::STATUS_OK, "save slot failed: {}", last_error(k));
    let (st, _) = unsafe {
        send(
            k,
            Cmd::SessionLoadSlot(SessionLoadSlot {
                root: slot_root_units.clone(),
                slot: 8,
                unique_code: 12345,
                script_version: 261116,
                text_mode: 0,
            }),
        )
    };
    assert_eq!(
        st,
        w::STATUS_OK,
        "load slot classic failed: {}",
        last_error(k)
    );
    // r16：text_mode=1 路由到 LoadFromSlotWithTextOptions(Float9)；二进制 Normal 档走 Binary 分支忽略文本段集，仍读成功。
    let (st, _) = unsafe {
        send(
            k,
            Cmd::SessionLoadSlot(SessionLoadSlot {
                root: slot_root_units.clone(),
                slot: 8,
                unique_code: 12345,
                script_version: 261116,
                text_mode: 1,
            }),
        )
    };
    assert_eq!(
        st,
        w::STATUS_OK,
        "load slot float9 route failed: {}",
        last_error(k)
    );
    // 非法 text_mode 在 ffi 装配层拒绝（STATUS_INVALID_ARG），不进 session。
    let (st, _) = unsafe {
        send(
            k,
            Cmd::SessionLoadSlot(SessionLoadSlot {
                root: slot_root_units,
                slot: 8,
                unique_code: 12345,
                script_version: 261116,
                text_mode: 2,
            }),
        )
    };
    assert_eq!(st, w::STATUS_INVALID_ARG, "bad text_mode must be rejected");
    let _ = std::fs::remove_dir_all(&slot_root);

    // 7. drain 信封可解码（会话轨可能携带控制台 Event；不硬断言事件数）。
    let mut out = RuseraByteBuf::empty();
    let dst = unsafe { rusera_kernel_drain(k, &mut out) };
    assert_eq!(dst, w::STATUS_OK);
    let bytes: &[u8] = if out.len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(out.ptr, out.len as usize) }
    };
    let drained = ReplyEnvelope::decode(bytes).expect("drain envelope must decode");
    assert!(drained.is_ok());
    // r14：drain 事件批合并 tag1 控制台帧与 tag2 会话状态事件；tag2 载荷必须可解码。
    let mut saw_session_event = false;
    let mut saw_input_consumed = false;
    for ev in &drained.events {
        match ev.tag {
            w::EVENT_TAG_CONSOLE => {}
            w::EVENT_TAG_SESSION => {
                saw_session_event = true;
                let decoded = w::SessionEventWire::decode(&ev.payload)
                    .expect("tag2 session event payload must decode");
                // r15：第 3-4 步注入并消费 Choice(0)，应回流 kind=15 InputConsumed。
                if matches!(decoded, w::SessionEventWire::InputConsumed { .. }) {
                    saw_input_consumed = true;
                }
            }
            other => panic!("unexpected drain event tag {other}"),
        }
    }
    assert!(
        saw_session_event,
        "会话完整回合应经 drain 产出至少一个 tag2 状态事件"
    );
    assert!(
        saw_input_consumed,
        "Choice(0) 被消费后应经 drain 回流 InputConsumed(kind=15)"
    );
    unsafe { rusera_kernel_buf_free(&mut out) };

    // 7b. 配置合并（OP_SESSION_CONFIG）与 wire abort（OP_SESSION_ABORT）服务端均走通。
    let (st, _) = unsafe {
        send(
            k,
            Cmd::SessionConfig(SessionConfig {
                key: text("TEST_KEY"),
                value: text("v"),
            }),
        )
    };
    assert_eq!(st, w::STATUS_OK);
    let (st, _) = unsafe { send(k, Cmd::SessionAbort) };
    assert_eq!(st, w::STATUS_OK);

    // 8. abort 跨线程入口在 Finished 态写标志不崩；close 释放句柄。
    unsafe { rusera_kernel_abort(k) };
    unsafe { rusera_kernel_close(k) };
    let _ = std::fs::remove_file(&path);
}
