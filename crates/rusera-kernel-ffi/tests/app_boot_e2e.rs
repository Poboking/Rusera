#![cfg(feature = "c-abi")]
//! K11 第四片 app 主链启动 host e2e（默认 `c-abi`；JNI 包装独立在 `rusera-kernel-jni`）。
//!
//! 与 `session_e2e.rs` 的区别：本用例钉住 **app 侧启动序列**——真实 `KernelConfig::encode`
//! （app 装配参数映射的进程级配置）→ `rusera_kernel_abi_version` 与 wire `ABI_VERSION` 对齐 →
//! open → 新游戏首屏 `SessionLoad`（内存最小 ERIM，无 SYSTEM_TITLE 落开屏菜单）→ 至少一次 call
//! （SessionLoad/SessionTick）→ `drain` 信封可解码 → `SessionConsole` → close。
//!
//! 不依赖游戏语料：用 `ProgramBuilder` 内存构造含 EVENTFIRST 的最小 ERIM 镜像写临时文件，默认必跑
//! （无 skip）。`RUSERA_GAMEDIR` 若设置则透传进 `KernelConfig.game_root`（验证 app 真实路径的
//! UTF-16 编码与内核透传不硬失败；未设置 = None 哨兵空根，RuntimeBoot 回默认 bundle）。
//! 真实 erbc.v1 的 SessionLoad 端到端（需 `RUSERA_ERBC_DIR` 编译产物 + program.meta/stmt.idx 装配）
//! 留 r31 会话驱动适配片，本轮不臆造产物布局。

use std::ffi::c_char;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use rusera_kernel_ffi::exports::{
    rusera_kernel_abi_version, rusera_kernel_buf_free, rusera_kernel_call, rusera_kernel_close,
    rusera_kernel_drain, rusera_kernel_last_error, rusera_kernel_open, RuseraByteBuf,
};
use rusera_kernel_ffi::handle::RuseraKernel;
use rusera_kernel_wire as w;
use rusera_kernel_wire::{
    Cmd, GetConsole, KernelConfig, Reply, ReplyEnvelope, SessionLoad, SessionStateReply, Step,
};
use rusera_vm_exec::{
    FuncMeta, ProgramBuilder, Site, VarRef, INPUT_KIND_MOUSEKEY, NO_EXPR, OP_PRINTV, OP_RETURN,
    OP_WAIT_INPUT,
};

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

fn text(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn write_temp_erbc(b: &ProgramBuilder, tag: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "rusera-app-boot-e2e-{}-{}-{}.erbc",
        std::process::id(),
        tag,
        seq
    ));
    let bytes = b.encode().expect("encode image");
    std::fs::write(&path, bytes).expect("write temp erbc");
    path
}

/// app 风格进程级配置：game_root 透传 `RUSERA_GAMEDIR`（若设置），其余走最小默认集。
fn app_config() -> KernelConfig {
    let game_root = std::env::var("RUSERA_GAMEDIR")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(|s| text(&s));
    KernelConfig {
        log_level: 0,
        heap_soft_limit_bytes: 0,
        window_max_blocks: 0,
        flags: w::KERNEL_FLAGS_NONE,
        log_path: None,
        game_root,
    }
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

fn send(k: *mut RuseraKernel, cmd: Cmd) -> (i32, ReplyEnvelope) {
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

fn session_state(env: &ReplyEnvelope) -> SessionStateReply {
    match reply(env) {
        Reply::SessionState(s) => s,
        other => panic!("expected SessionState reply, got {other:?}"),
    }
}

/// 最小镜像：`EVENTFIRST` 打印整数 42 后返回（本用例不注入 Choice，仅验证首屏装载/状态/drain）。
fn build_event_first() -> ProgramBuilder {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    let v42 = b.int_const(42);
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

/// 最小 CBG 等待程序：`INPUTMOUSEKEY` 后返回 `RESULT:0`，用于经真实 C ABI 验证坐标载荷。
fn build_mousekey_probe() -> ProgramBuilder {
    let mut b = ProgramBuilder::new();
    b.globals(8, 0);
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(
        OP_WAIT_INPUT,
        Site::Input {
            kind: INPUT_KIND_MOUSEKEY,
            time: NO_EXPR,
            def: NO_EXPR,
        },
    );
    let r = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: r });
    b
}

#[test]
fn c_abi_cbg_pointer_default_left_and_right_reach_rust_kernel_without_invalid_arg() {
    let path = write_temp_erbc(&build_mousekey_probe(), "cbg-pointer");
    for pointer in [
        w::InputPointerWire {
            client_x: 120,
            client_y_from_top: 300,
            client_height_px: 900,
            ..Default::default()
        },
        w::InputPointerWire {
            client_x: -12,
            client_y_from_top: 40,
            client_height_px: 1080,
            mouse_button_bits: w::INPUT_MOUSE_BUTTON_RIGHT_BITS,
        },
    ] {
        let cfg = KernelConfig::default();
        let k = open_raw(&cfg);
        let (st, _) = send(
            k,
            Cmd::SessionLoad(SessionLoad {
                erbc: text(path.to_str().expect("utf8 temp path")),
                meta: Vec::new(),
                stmt_idx: Vec::new(),
                entry: text("MAIN"),
                max_instructions: 100_000,
                flags: 3,
                ..Default::default()
            }),
        );
        assert_eq!(st, w::STATUS_OK, "mousekey load failed: {}", last_error(k));
        let (st, env) = send(
            k,
            Cmd::SessionInputValue(w::SessionInputValue {
                kind: w::INPUT_VALUE_PRIMITIVE,
                value: 0x0012_3456,
                pointer: Some(pointer),
            }),
        );
        assert_eq!(
            st,
            w::STATUS_OK,
            "pointer request must not be rejected: {}",
            last_error(k)
        );
        assert_eq!(env.reply_tag, w::REPLY_SESSION_STATE);
        let state = session_state(&env);
        assert_eq!(
            state.state, 4,
            "CBG pointer resumes INPUTMOUSEKEY to Finished"
        );
        assert_eq!(
            state.finished_value, 1,
            "script reads RESULT:0 == mouse-down type 1"
        );
        assert_eq!(state.has_value, 1);
        unsafe { rusera_kernel_close(k) };
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn app_boot_open_new_game_call_drain_aligns_abi() {
    // 1. ABI 对齐：JNI 侧 abiVersion 与 wire ABI_VERSION 必须一致（app 启动自检的 host 锚点）。
    let abi = rusera_kernel_abi_version();
    assert_eq!(abi, w::ABI_VERSION, "kernel ABI version must match wire");

    // 2. 真实 wireConfig（app 风格）编码 → open。
    let cfg = app_config();
    let cfg_bytes = cfg.encode().expect("encode app KernelConfig");
    assert!(!cfg_bytes.is_empty(), "config wire bytes must be non-empty");
    let k = open_raw(&cfg);

    // 3. 新游戏首屏：装载内存最小 ERIM（无 SYSTEM_TITLE → 构造期落开屏菜单 WaitInput）。
    let path = write_temp_erbc(&build_event_first(), "app-boot");
    let load = SessionLoad {
        erbc: text(path.to_str().expect("utf8 temp path")),
        meta: Vec::new(),
        stmt_idx: Vec::new(),
        entry: text("SYSTEM_TITLE"),
        max_instructions: 100_000,
        flags: 0,
        ..Default::default()
    };
    let (st, env) = send(k, Cmd::SessionLoad(load));
    assert_eq!(st, w::STATUS_OK, "session load failed: {}", last_error(k));
    assert_eq!(env.reply_tag, w::REPLY_SESSION_STATE);
    assert!(
        !env.reply.is_empty(),
        "SessionState reply payload must be non-empty"
    );
    let s0 = session_state(&env);
    assert_eq!(
        s0.state, 3,
        "无 SYSTEM_TITLE 应落开屏菜单 WaitInput，实际 {}",
        s0.state
    );
    assert_eq!(s0.wait_kind, 3, "应为 OpeningMenu，实际 {}", s0.wait_kind);

    // 4. 首屏 tick：至少一次 call 推进，回复仍是可解码 SessionState。
    let (st, env) = send(
        k,
        Cmd::SessionTick(Step {
            max_instructions: 100_000,
            now_ms: 0,
        }),
    );
    assert_eq!(st, w::STATUS_OK);
    assert_eq!(env.reply_tag, w::REPLY_SESSION_STATE);
    let s1 = session_state(&env);
    assert!(
        s1.state <= 4,
        "SessionState.state 应在 0..=4，实际 {}",
        s1.state
    );

    // 5. drain：事件批信封可解码、status OK、drain 信封 reply_tag=0。
    let mut out = RuseraByteBuf::empty();
    let dst = unsafe { rusera_kernel_drain(k, &mut out) };
    assert_eq!(dst, w::STATUS_OK);
    let drain_bytes: Vec<u8> = if out.len == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(out.ptr, out.len as usize) }.to_vec()
    };
    assert!(!drain_bytes.is_empty(), "drain must return an envelope");
    let drained = ReplyEnvelope::decode(&drain_bytes).expect("drain envelope must decode");
    assert_eq!(drained.status, w::STATUS_OK);
    assert_eq!(drained.reply_tag, 0, "drain envelope reply_tag must be 0");
    unsafe { rusera_kernel_buf_free(&mut out) };

    // 6. 控制台帧查询（首屏菜单可能无文本，但回复信封必须可解码）。
    let (st, env) = send(k, Cmd::SessionConsole(GetConsole { since_seq: 0 }));
    assert_eq!(st, w::STATUS_OK);
    match reply(&env) {
        Reply::Console(_) => {}
        other => panic!("expected Console reply, got {other:?}"),
    }

    // 6b. 第三阶段：文本框经 op=23 写入后 op=21 显示帧读回同一真源；op=24 输入值在非鼠标等待安全拒收但回 SessionState。
    let (st, env) = send(
        k,
        Cmd::SessionTextBox(w::SessionTextBox {
            text: text("镜像草稿xyz"),
        }),
    );
    assert_eq!(st, w::STATUS_OK, "text box write failed: {}", last_error(k));
    assert_eq!(env.reply_tag, w::REPLY_EMPTY);
    let (st, env) = send(k, Cmd::SessionDisplay);
    assert_eq!(
        st,
        w::STATUS_OK,
        "display after textbox failed: {}",
        last_error(k)
    );
    match reply(&env) {
        Reply::Display(d) => assert_eq!(String::from_utf16_lossy(&d.text_box), "镜像草稿xyz"),
        other => panic!("expected Display reply, got {other:?}"),
    }
    let (st, env) = send(
        k,
        Cmd::SessionInputValue(w::SessionInputValue {
            kind: w::INPUT_VALUE_PRIMITIVE,
            value: 7,
            ..Default::default()
        }),
    );
    assert_eq!(st, w::STATUS_OK, "input value failed: {}", last_error(k));
    assert_eq!(env.reply_tag, w::REPLY_SESSION_STATE);
    // 7. close 释放（open 所在线程）并清理临时镜像。
    unsafe { rusera_kernel_close(k) };
    let _ = std::fs::remove_file(&path);
}

/// 真实 erbc.v1 经 C ABI `SessionLoad` 的端到端验证（Android `tryStartRustKernel` 同款参数形态）：
/// `erbc` 传 `<erbc_dir>/program.erbc` 完整**文件**路径、`game_root` 非空、`write_root` 用临时目录
/// 隔离（绝不写真实语料目录的 `sav/`）。严格铁律 12：只装载 + 首屏 tick + `SessionDisplay` 快照，
/// 绝不向游戏发送任何菜单 Choice 选项。设置 `RUSERA_ERBC_DIR` + `RUSERA_GAMEDIR` 时启用。
#[test]
fn real_erbc_session_load_display_via_c_abi() {
    let Ok(erbc_dir) = std::env::var("RUSERA_ERBC_DIR") else {
        eprintln!("skip: RUSERA_ERBC_DIR not set");
        return;
    };
    let Ok(game_root) = std::env::var("RUSERA_GAMEDIR") else {
        eprintln!("skip: RUSERA_GAMEDIR not set");
        return;
    };
    let erbc_file = PathBuf::from(&erbc_dir).join("program.erbc");
    assert!(
        erbc_file.is_file(),
        "program.erbc must exist: {}",
        erbc_file.display()
    );

    let mut cfg = app_config();
    cfg.game_root = Some(text(&game_root));
    let k = open_raw(&cfg);

    let write_root =
        std::env::temp_dir().join(format!("rusera-real-erbc-wr-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&write_root);

    let t_load = std::time::Instant::now();
    let (st, env) = send(
        k,
        Cmd::SessionLoad(SessionLoad {
            erbc: text(erbc_file.to_str().unwrap()),
            meta: Vec::new(),
            stmt_idx: Vec::new(),
            entry: Vec::new(),
            max_instructions: 0,
            flags: 0,
            write_root: text(write_root.to_str().unwrap()),
            client_columns: 199,
            config_overrides: Vec::new(),
        }),
    );
    let load_ms = t_load.elapsed().as_millis();
    assert_eq!(
        st,
        w::STATUS_OK,
        "real erbc SessionLoad failed: {}",
        last_error(k)
    );
    let s0 = session_state(&env);
    eprintln!(
        "REAL_ERBC_LOAD state={} wait_kind={} load_ms={} exec_seq={}",
        s0.state, s0.wait_kind, load_ms, s0.console_seq
    );

    let mut now_ms = 1_000u64;
    let mut reached_wait = false;
    for i in 0..60u32 {
        let t_tick = std::time::Instant::now();
        let (st, env) = send(
            k,
            Cmd::SessionTick(Step {
                max_instructions: 0,
                now_ms,
            }),
        );
        let tick_ms = t_tick.elapsed().as_millis();
        assert_eq!(
            st,
            w::STATUS_OK,
            "real erbc tick {i} failed: {}",
            last_error(k)
        );
        let s = session_state(&env);
        let t_disp = std::time::Instant::now();
        let (st, denv) = send(k, Cmd::SessionDisplay);
        let disp_ms = t_disp.elapsed().as_millis();
        assert_eq!(
            st,
            w::STATUS_OK,
            "real erbc display {i} failed: {}",
            last_error(k)
        );
        let d = match reply(&denv) {
            Reply::Display(d) => d,
            other => panic!("expected Display reply, got {other:?}"),
        };
        let btn_count: usize = d.lines.iter().map(|l| l.buttons.len()).sum();
        let visible_chars: usize = d
            .lines
            .iter()
            .map(|l| l.segments.iter().map(|s| s.text.len()).sum::<usize>())
            .sum();
        eprintln!(
            "TICK {i}: state={} wait_kind={} wait_gen={} input_kind={} yield_kind={} exec={} budget_exh={} tick_ms={} disp_ms={} lines={} btns={} opts={} vis={} now_ms={}",
            s.state, s.wait_kind, s.wait_gen, d.input_kind, s.yield_kind, s.executed, s.budget_exhausted, tick_ms, disp_ms,
            d.lines.len(), btn_count, d.options.len(), visible_chars, now_ms
        );
        if s.state == 3 {
            assert!(
                s.wait_gen > 0,
                "wait_gen must advance once a wait is entered"
            );
        }
        if s.state == 3 && s.wait_kind == 1 {
            assert_ne!(
                d.input_kind, 0,
                "interactive wait must expose non-NONE input_kind"
            );
        }
        if s.state == 3 || s.state == 4 {
            reached_wait = true;
            break;
        }
        now_ms += 100;
    }
    assert!(
        reached_wait,
        "真实 erbc 应在 60 拍内到达 WaitInput 或 Finished（不注入任何输入）"
    );

    unsafe { rusera_kernel_close(k) };
    let _ = std::fs::remove_dir_all(&write_root);
}
