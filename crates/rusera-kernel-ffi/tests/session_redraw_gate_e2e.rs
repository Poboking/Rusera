#![cfg(feature = "c-abi")]
//! REDRAW 0 冻结段 FFI `OP_SESSION_DISPLAY` 回归：模拟动态地图 `$MAP_LOOP`
//! （REDRAW 0 → CLEARLINE 删旧页 → 画上半页地图 → 时间片切片停在底部介绍/按钮未画之前），
//! 断言 FFI 送出的画面仍是上一完整定格帧，只有 REDRAW 1 / 输入等待后才一次性换成完整新页。
//!
//! 锚：C# `EmueraConsole.cs:1805-1806`（`redraw == None` 非 force 不重绘）、`:847`（Await 强制整帧）；
//! Kotlin `LineBufferConsoleSink.setRedraw`（`core-vm` `LineBufferConsoleSink.kt`）。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use rusera_kernel_ffi::exports::{
    rusera_kernel_buf_free, rusera_kernel_call, rusera_kernel_close, rusera_kernel_drain,
    rusera_kernel_last_error, rusera_kernel_open, RuseraByteBuf,
};
use rusera_kernel_ffi::handle::RuseraKernel;
use rusera_kernel_wire as w;
use rusera_kernel_wire::{
    Cmd, GetConsole, KernelConfig, Reply, ReplyEnvelope, SessionInput, SessionLoad, Step,
};
use rusera_vm_exec::{
    FuncMeta, ProgramBuilder, Site, NO_EXPR, OP_CLEARLINE, OP_PRINT, OP_REDRAW, OP_RETURN,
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

fn cfg() -> KernelConfig {
    KernelConfig {
        log_level: 0,
        heap_soft_limit_bytes: 0,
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
        "rusera-redraw-gate-e2e-{}-{}-{}.erbc",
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

fn open_raw() -> *mut RuseraKernel {
    let cfg_bytes = cfg().encode().expect("encode cfg");
    let mut k: *mut RuseraKernel = std::ptr::null_mut();
    let st = unsafe {
        rusera_kernel_open(
            cfg_bytes.as_ptr(),
            cfg_bytes.len() as u32,
            &mut k as *mut *mut RuseraKernel,
        )
    };
    assert_eq!(st, w::STATUS_OK);
    assert!(!k.is_null());
    k
}

fn last_error(k: *mut RuseraKernel) -> String {
    let mut buf = [0u8; 512];
    let mut len: u32 = 0;
    let st = unsafe {
        rusera_kernel_last_error(
            k,
            buf.as_mut_ptr() as *mut std::ffi::c_char,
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

fn drain_console_cursor(k: *mut RuseraKernel) {
    // 与 RustKernelSession.drainFault -> transport.drain 同序：推进 take_console_delta 游标。
    let mut out = RuseraByteBuf::empty();
    let st = unsafe { rusera_kernel_drain(k, &mut out) };
    assert_eq!(st, w::STATUS_OK);
    unsafe { rusera_kernel_buf_free(&mut out) };
}

/// `EVENTFIRST` 9 条语句：
/// s0-s1 画完整旧页（OLD_FULL/OLD_BOT）→ s2 REDRAW 0 → s3 CLEARLINE 2 →
/// s4 画半页 MAP_ONLY → s5-s6 画底部 NEW_BOT/BTN → s7 REDRAW 1 → s8 RETURN。
fn build_map_redraw_program() -> ProgramBuilder {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    b.add_func(meta("EVENTFIRST", 0, 9));
    let old_full = b.literal_form("OLD_FULL");
    let old_bot = b.literal_form("OLD_BOT");
    let map_only = b.literal_form("MAP_ONLY");
    let new_bot = b.literal_form("NEW_BOT");
    let btn = b.literal_form("BTN");
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form: old_full,
            newline: true,
            wait: false,
        },
    );
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form: old_bot,
            newline: true,
            wait: false,
        },
    );
    let zero = b.int_const(0);
    b.add_stmt(OP_REDRAW, Site::Redraw { expr: zero });
    let two = b.int_const(2);
    b.add_stmt(OP_CLEARLINE, Site::ClearLine { lines: two });
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form: map_only,
            newline: true,
            wait: false,
        },
    );
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form: new_bot,
            newline: true,
            wait: false,
        },
    );
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form: btn,
            newline: true,
            wait: false,
        },
    );
    let one = b.int_const(1);
    b.add_stmt(OP_REDRAW, Site::Redraw { expr: one });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b
}

fn session_console_text(k: *mut RuseraKernel) -> String {
    let (st, env) = unsafe { send(k, Cmd::SessionConsole(GetConsole { since_seq: 0 })) };
    assert_eq!(st, w::STATUS_OK);
    let chunks = match reply(&env) {
        Reply::Console(d) => d.chunks,
        other => panic!("expected Console reply, got {other:?}"),
    };
    let mut out = String::new();
    for c in &chunks {
        if c.kind == w::PrintKind::Text {
            out.push_str(&String::from_utf16_lossy(&c.text));
        } else {
            out.push('\n');
        }
    }
    out
}

fn display_lines_and_text(k: *mut RuseraKernel) -> (usize, String) {
    let (st, env) = unsafe { send(k, Cmd::SessionDisplay) };
    assert_eq!(st, w::STATUS_OK, "SessionDisplay failed: {}", last_error(k));
    let disp = match reply(&env) {
        Reply::Display(d) => d,
        other => panic!("expected Display reply, got {other:?}"),
    };
    let joined = disp
        .lines
        .iter()
        .map(|l| {
            l.segments
                .iter()
                .map(|s| String::from_utf16_lossy(&s.text))
                .collect::<Vec<_>>()
                .join("")
        })
        .collect::<Vec<_>>()
        .join("\n");
    (disp.lines.len(), joined)
}

#[test]
fn redraw0_slice_never_publishes_clearline_half_page_over_session_display() {
    // 预算 5：call_function 首切片执行 s0-s4 五条语句后停在 MAP_ONLY 已印、NEW_BOT 未印处。
    let path = write_temp_erbc(&build_map_redraw_program(), "map-redraw");
    let k = open_raw();
    let load = SessionLoad {
        erbc: text(path.to_str().expect("utf8 path")),
        meta: Vec::new(),
        stmt_idx: Vec::new(),
        entry: text("SYSTEM_TITLE"),
        max_instructions: 5,
        flags: 0,
        ..Default::default()
    };
    let (st, env) = unsafe { send(k, Cmd::SessionLoad(load)) };
    assert_eq!(st, w::STATUS_OK, "load failed: {}", last_error(k));
    assert_eq!(session_state(&env).state, 3, "load 后应在开屏菜单等待");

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
    let (st, env) = unsafe {
        send(
            k,
            Cmd::SessionTick(Step {
                max_instructions: 5,
                now_ms: 0,
            }),
        )
    };
    assert_eq!(st, w::STATUS_OK);
    assert_eq!(session_state(&env).state, 1, "Choice(0) 后应进 Initialize");

    // 切片 1：REDRAW 0 + CLEARLINE + 上半页已执行，底部未执行。
    let (st, env) = unsafe {
        send(
            k,
            Cmd::SessionTick(Step {
                max_instructions: 5,
                now_ms: 10,
            }),
        )
    };
    assert_eq!(st, w::STATUS_OK, "slice1 tick failed: {}", last_error(k));
    let s1 = session_state(&env);
    assert_eq!(s1.state, 2, "切片 1 后应仍 Running，实际 {}", s1.state);
    assert_ne!(s1.budget_exhausted, 0, "切片 1 应因指令预算耗尽停在页中");
    let live = session_console_text(k);
    assert!(
        live.contains("MAP_ONLY"),
        "切片 1 应已印 MAP_ONLY，实际 {live:?}"
    );
    assert!(
        !live.contains("NEW_BOT"),
        "切片 1 不应已印 NEW_BOT，实际 {live:?}"
    );

    drain_console_cursor(k);
    let (n1, disp1) = display_lines_and_text(k);
    assert!(
        disp1.contains("OLD_FULL") && disp1.contains("OLD_BOT"),
        "REDRAW 0 冻结段应显示定格的完整旧页，实际 {disp1:?}"
    );
    assert!(
        !disp1.contains("MAP_ONLY") && !disp1.contains("NEW_BOT"),
        "REDRAW 0 冻结段绝不可外发半页 MAP_ONLY，实际 {disp1:?}"
    );
    assert_eq!(n1, 2, "定格旧页应为 2 行，实际 {n1}");

    // 切片 2：补完底部 + REDRAW 1 + RETURN，一次性换完整新页。
    let (st, env) = unsafe {
        send(
            k,
            Cmd::SessionTick(Step {
                max_instructions: 5,
                now_ms: 20,
            }),
        )
    };
    assert_eq!(st, w::STATUS_OK, "slice2 tick failed: {}", last_error(k));
    assert_eq!(session_state(&env).state, 4, "切片 2 后应 Finished");
    drain_console_cursor(k);
    let (n2, disp2) = display_lines_and_text(k);
    assert!(
        disp2.contains("MAP_ONLY") && disp2.contains("NEW_BOT") && disp2.contains("BTN"),
        "REDRAW 1 后应一次换到完整新页，实际 {disp2:?}"
    );
    assert!(
        !disp2.contains("OLD_FULL") && !disp2.contains("OLD_BOT"),
        "新页不应残留旧页行，实际 {disp2:?}"
    );
    assert_eq!(n2, 3, "完整新页应为 3 行，实际 {n2}");

    unsafe { rusera_kernel_close(k) };
    let _ = std::fs::remove_file(path);
}
