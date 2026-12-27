#![cfg(feature = "c-abi")]
//! L33-P2-7 kernel-ffi 真实 C ABI 集成回归：默认 65536 块保留窗口下，真实 VM
//! FOR 循环产生 >2×窗口的 Text/Newline 块；GetConsole(0) 降级为新全屏窗口，
//! 旧客户端游标降级后恢复连续增量，重复请求幂等、seq 全程单调。
#![deny(unsafe_op_in_unsafe_fn)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use rusera_kernel_ffi::exports::{
    rusera_kernel_buf_free, rusera_kernel_call, rusera_kernel_close, rusera_kernel_open, RuseraByteBuf,
};
use rusera_kernel_ffi::handle::RuseraKernel;
use rusera_kernel_wire as w;
use rusera_kernel_wire::{CallFunction, Cmd, GetConsole, KernelConfig, Reply, ReplyEnvelope};
use rusera_vm_exec::{
    FuncMeta, ProgramBuilder, Site, VarRef, DEFAULT_CONSOLE_RETENTION_CHUNKS, NO_EXPR, OP_FOR,
    OP_NEXT, OP_PRINT, OP_RETURN,
};

const LINES: i64 = 32_769; // 2 chunks/line => 65_538 chunks, just over default 65_536 window
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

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

fn build_program() -> ProgramBuilder {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let zero = b.int_const(0);
    let limit = b.int_const(LINES);
    let rec = b.add_for_rec(Some(VarRef::GlobalInt(0)), zero, limit, NO_EXPR);
    let form = b.literal_form("row");
    b.add_func(meta("MAIN", 0, 4));
    b.add_stmt(OP_FOR, Site::ForInit { rec });
    b.add_stmt(OP_PRINT, Site::Print { form, newline: true, wait: false });
    b.add_stmt(OP_NEXT, Site::Next { rec });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.set_for_bounds(rec, 1, 2).unwrap();

    let small = b.literal_form("small");
    b.add_func(meta("SMALL", 4, 6));
    b.add_stmt(OP_PRINT, Site::Print { form: small, newline: true, wait: false });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b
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

fn text(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn write_temp_erbc(b: &ProgramBuilder) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "rusera-console-retention-ffi-{}-{}.erbc",
        std::process::id(),
        seq
    ));
    let bytes = b.encode().expect("encode image");
    std::fs::write(&path, bytes).expect("write temp erbc");
    path
}

fn open_raw(cfg: &KernelConfig) -> *mut RuseraKernel {
    let cfg_bytes = cfg.encode().expect("encode cfg");
    let mut k: *mut RuseraKernel = std::ptr::null_mut();
    let st = unsafe {
        rusera_kernel_open(cfg_bytes.as_ptr(), cfg_bytes.len() as u32, &mut k)
    };
    assert_eq!(st, w::STATUS_OK, "open must succeed");
    assert!(!k.is_null());
    k
}

unsafe fn send(k: *mut RuseraKernel, cmd: Cmd) -> (i32, ReplyEnvelope) {
    let req = cmd.request().expect("build request").encode().expect("encode req");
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

fn call_and_expect_returned(k: *mut RuseraKernel, name: &str) {
    let (st, env) = unsafe {
        send(
            k,
            Cmd::CallFunction(CallFunction {
                name: text(name),
                max_instructions: 1_000_000,
                now_ms: 0,
            }),
        )
    };
    assert_eq!(st, w::STATUS_OK, "{name} call failed: {env:?}");
    match reply(&env) {
        Reply::Step(step) => assert!(
            matches!(step.yield_kind, w::YieldKind::Returned),
            "{name} expected Returned, got {:?}",
            step.yield_kind
        ),
        other => panic!("expected Step, got {other:?}"),
    }
}

fn get_console(k: *mut RuseraKernel, since_seq: u64) -> w::ConsoleDelta {
    let (st, env) = unsafe { send(k, Cmd::GetConsole(GetConsole { since_seq })) };
    assert_eq!(st, w::STATUS_OK, "GetConsole failed: {env:?}");
    match reply(&env) {
        Reply::Console(delta) => delta,
        other => panic!("expected Console, got {other:?}"),
    }
}

fn assert_window(delta: &w::ConsoleDelta, expected_len: usize, expected_base: u64) {
    assert_eq!(delta.seq_base, expected_base);
    assert_eq!(delta.chunks.len(), expected_len);
    assert_eq!(delta.chunks.first().unwrap().seq, expected_base);
    assert_eq!(delta.chunks.last().unwrap().seq, expected_base + expected_len as u64 - 1);
    assert!(delta.chunks.windows(2).all(|pair| pair[0].seq + 1 == pair[1].seq));
    assert!(delta.chunks.chunks_exact(2).all(|pair| pair[0].kind == w::PrintKind::Text
        && pair[1].kind == w::PrintKind::Newline));
}

#[test]
fn default_window_over_ffi_degrades_resyncs_and_then_serves_incremental_deltas() {
    let cap = DEFAULT_CONSOLE_RETENTION_CHUNKS;
    assert_eq!(cap, 65_536);
    let path = write_temp_erbc(&build_program());
    let k = open_raw(&cfg());
    unsafe {
        let (st, env) = send(
            k,
            Cmd::LoadArtifact(w::LoadArtifact {
                erbc: text(path.to_str().expect("utf8 temp path")),
                meta: Vec::new(),
                stmt_idx: Vec::new(),
            }),
        );
        assert_eq!(st, w::STATUS_OK, "load failed: {env:?}");
    }
    call_and_expect_returned(k, "MAIN");

    // 第一次循环 65_538 块：最旧一行（2 块）被淘汰，base_seq=2，窗口=cap 块。
    let first = get_console(k, 0);
    assert_window(&first, cap, 2);
    assert_eq!(first.chunks[0].text, text("row"));
    let repeat = get_console(k, 0);
    assert_eq!(repeat.seq_base, first.seq_base, "repeat full snapshot is idempotent");
    assert_eq!(repeat.chunks.len(), first.chunks.len());
    assert_eq!(repeat.chunks.first().unwrap().seq, first.chunks.first().unwrap().seq);
    assert_eq!(repeat.chunks.last().unwrap().seq, first.chunks.last().unwrap().seq);
    let caught_up = get_console(k, 65_538);
    assert!(caught_up.chunks.is_empty(), "since == next_seq returns no chunks");
    assert_eq!(caught_up.seq_base, 65_538, "in-window empty delta echoes requested cursor");

    // 第二次循环再产出 65_538 块：seq 保持单调，旧游标 65_538 已被淘汰 → 新全屏窗口。
    call_and_expect_returned(k, "MAIN");
    let stale_cursor = 65_538u64;
    let resync = get_console(k, stale_cursor);
    assert!(resync.seq_base > stale_cursor, "stale cursor degrades to full snapshot");
    assert_window(&resync, cap, 65_540);
    assert!(resync.chunks.first().unwrap().seq > first.chunks.last().unwrap().seq);
    let resync_repeat = get_console(k, stale_cursor);
    assert_eq!(resync_repeat.seq_base, resync.seq_base);
    assert_eq!(resync_repeat.chunks.len(), resync.chunks.len());
    assert_eq!(resync_repeat.chunks.first().unwrap().seq, resync.chunks.first().unwrap().seq);
    assert_eq!(resync_repeat.chunks.last().unwrap().seq, resync.chunks.last().unwrap().seq);

    // 重同步后调用小函数只增 2 块：从新游标读是普通增量（seq_base == since），不是整屏。
    let fresh_cursor = resync.chunks.last().unwrap().seq + 1;
    assert_eq!(fresh_cursor, 131_076);
    call_and_expect_returned(k, "SMALL");
    let incremental = get_console(k, fresh_cursor);
    assert_eq!(incremental.seq_base, fresh_cursor, "post-resync request is continuous incremental");
    assert_window(&incremental, 2, fresh_cursor);
    assert_eq!(incremental.chunks[0].text, text("small"));
    assert!(incremental.chunks[0].seq > resync.chunks.last().unwrap().seq);
    let incremental_repeat = get_console(k, fresh_cursor);
    assert_eq!(incremental_repeat.seq_base, incremental.seq_base);
    assert_eq!(incremental_repeat.chunks.len(), 2);
    assert_eq!(incremental_repeat.chunks[0].seq, incremental.chunks[0].seq);
    assert_eq!(incremental_repeat.chunks[1].seq, incremental.chunks[1].seq);
    let empty = get_console(k, 131_078);
    assert!(empty.chunks.is_empty());
    assert_eq!(empty.seq_base, 131_078);

    unsafe { rusera_kernel_close(k) };
    let _ = std::fs::remove_file(path);
}
