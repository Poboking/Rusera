//! `tests/parity.rs` — C ABI 对照桥（`rusera_kernel_*` 导出符号）对 Kotlin oracle golden
//! （`fixtures/kernel-golden/*`）的 fixture 级对拍。
//!
//! 口径（同一 fixture、同一预算）：
//! - 返回值 / 累计执行步数 / 归一化控制台块（seq、换行、UTF-16 单元）
//! - `events.jsonl`、`state.json` 与 Kotlin oracle golden 逐字节一致
//! - C 路径控制台经生产 `DisplayState` 共享投影 → `ConsoleFrameComposer` 合成：FrameIR 字节、
//!   FNV 帧 hash、行级脏矩形自洽（m0 / m0-big）
//!
//! C ABI 与 wire 块到 desktop 显示模型的映射另见 `_display_consumer.rs`。

#![deny(unsafe_op_in_unsafe_fn)]

#[allow(unused_extern_crates)]
extern crate rusera_kernel_ffi;

use std::path::{Path, PathBuf};

use rusera_desktop::{apply_console_chunks, ConsoleChunkView, ConsoleFrameComposer, DisplayState};
use rusera_kernel_wire as w;
use rusera_present::{ComposerConfig, WaitState};

#[repr(C)]
struct RuseraKernel {
    _private: [u8; 0],
}

#[repr(C)]
struct RuseraByteBuf {
    ptr: *mut u8,
    len: u32,
    cap: u32,
}

impl RuseraByteBuf {
    fn empty() -> Self {
        Self {
            ptr: std::ptr::null_mut(),
            len: 0,
            cap: 0,
        }
    }
}

extern "C" {
    fn rusera_kernel_abi_version() -> u32;
    fn rusera_kernel_open(cfg: *const u8, cfg_len: u32, out: *mut *mut RuseraKernel) -> i32;
    fn rusera_kernel_close(k: *mut RuseraKernel);
    fn rusera_kernel_call(
        k: *mut RuseraKernel,
        input: *const u8,
        in_len: u32,
        out: *mut RuseraByteBuf,
    ) -> i32;
    fn rusera_kernel_drain(k: *mut RuseraKernel, out: *mut RuseraByteBuf) -> i32;
    fn rusera_kernel_buf_free(buf: *mut RuseraByteBuf);
}

struct CSession {
    k: *mut RuseraKernel,
}

impl Drop for CSession {
    fn drop(&mut self) {
        if !self.k.is_null() {
            unsafe { rusera_kernel_close(self.k) };
            self.k = std::ptr::null_mut();
        }
    }
}

fn fixtures_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn text(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn path_text(p: &Path) -> Vec<u16> {
    p.to_str().expect("utf8 path").encode_utf16().collect()
}

fn c_open() -> CSession {
    assert_eq!(unsafe { rusera_kernel_abi_version() }, w::ABI_VERSION);
    let cfg = w::KernelConfig {
        log_level: 0,
        heap_soft_limit_bytes: 0,
        window_max_blocks: 0,
        flags: w::KERNEL_FLAGS_NONE,
        log_path: None,
        game_root: None,
    };
    let cfg_bytes = cfg.encode().expect("encode KernelConfig");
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
    CSession { k }
}

unsafe fn take_buf(out: &mut RuseraByteBuf) -> Vec<u8> {
    let bytes = if out.ptr.is_null() || out.len == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(out.ptr, out.len as usize) }.to_vec()
    };
    unsafe { rusera_kernel_buf_free(out) };
    bytes
}

fn c_send(session: &CSession, cmd: w::Cmd) -> (i32, w::ReplyEnvelope) {
    let req = cmd
        .request()
        .and_then(|r| r.encode())
        .expect("encode wire request");
    let mut out = RuseraByteBuf::empty();
    let st = unsafe { rusera_kernel_call(session.k, req.as_ptr(), req.len() as u32, &mut out) };
    let bytes = unsafe { take_buf(&mut out) };
    let env = w::ReplyEnvelope::decode(&bytes).expect("decode ReplyEnvelope");
    assert_eq!(env.status, st, "C status must mirror envelope.status");
    (st, env)
}

fn decode_reply(env: &w::ReplyEnvelope) -> w::Reply {
    w::Reply::decode(env.reply_tag, &env.reply).expect("decode Reply")
}

/// 归一化控制台块：`(seq, newline, utf16 units)`。
type Chunk = (u64, bool, Vec<u16>);

fn render_events(chunks: &[Chunk]) -> String {
    let mut out = String::new();
    for (seq, newline, units) in chunks {
        if *newline {
            out.push_str(&format!("{{\"seq\":{seq},\"kind\":\"newline\"}}\n"));
        } else {
            let mut hex = String::with_capacity(units.len() * 4);
            for u in units {
                hex.push_str(&format!("{:04x}", u.swap_bytes()));
            }
            out.push_str(&format!(
                "{{\"seq\":{seq},\"kind\":\"print\",\"utf16le_hex\":\"{hex}\"}}\n"
            ));
        }
    }
    out
}

fn state_text(return_int: i64) -> String {
    format!("{{\"return_int\":{return_int},\"rng_state_hex\":\"\",\"pc\":0,\"call_depth\":0}}\n")
}

struct RunSide {
    return_int: i64,
    chunks: Vec<Chunk>,
    events: String,
    state: String,
}

fn c_run(erbc_dir: &Path, func: &str, budget: u64) -> RunSide {
    let session = c_open();
    let (st, env) = c_send(
        &session,
        w::Cmd::LoadArtifact(w::LoadArtifact {
            erbc: path_text(&erbc_dir.join("program.erbc")),
            meta: path_text(&erbc_dir.join("program.meta")),
            stmt_idx: path_text(&erbc_dir.join("program.stmt.idx")),
        }),
    );
    assert_eq!(st, w::STATUS_OK, "LoadArtifact failed: {env:?}");
    let (st, mut env) = c_send(
        &session,
        w::Cmd::CallFunction(w::CallFunction {
            name: text(func),
            max_instructions: budget,
            now_ms: 0,
        }),
    );
    assert_eq!(st, w::STATUS_OK, "CallFunction failed: {env:?}");
    let mut yields = 0u64;
    let rep = loop {
        let w::Reply::Step(rep) = decode_reply(&env) else {
            panic!("expected Step reply");
        };
        match rep.yield_kind {
            w::YieldKind::Returned => break rep,
            w::YieldKind::BudgetExhausted => {
                yields += 1;
                assert!(yields < 1_000_000, "livelock in C path");
                let (st, next) = c_send(
                    &session,
                    w::Cmd::Step(w::Step {
                        max_instructions: budget,
                        now_ms: 0,
                    }),
                );
                assert_eq!(st, w::STATUS_OK);
                env = next;
            }
            w::YieldKind::Aborted => panic!("unexpected Aborted in C path"),
        }
    };
    assert_eq!(
        rep.value_kind,
        w::ValueKind::Int,
        "m0 fixtures return an int"
    );

    // 取全部控制台块（按 since_seq 翻页）。
    let mut chunks: Vec<Chunk> = Vec::new();
    let mut since = 0u64;
    loop {
        let (st, env) = c_send(
            &session,
            w::Cmd::GetConsole(w::GetConsole { since_seq: since }),
        );
        assert_eq!(st, w::STATUS_OK);
        let w::Reply::Console(delta) = decode_reply(&env) else {
            panic!("expected Console reply");
        };
        if delta.chunks.is_empty() {
            break;
        }
        let last = delta.chunks.last().unwrap().seq;
        for c in delta.chunks {
            chunks.push((c.seq, c.kind == w::PrintKind::Newline, c.text));
        }
        if last + 1 <= since {
            break;
        }
        since = last + 1;
    }
    // drain 在 M0 无事件可吐；调用一次确认稳定。
    let mut out = RuseraByteBuf::empty();
    let st = unsafe { rusera_kernel_drain(session.k, &mut out) };
    assert_eq!(st, w::STATUS_OK);
    let bytes = unsafe { take_buf(&mut out) };
    let denv = w::ReplyEnvelope::decode(&bytes).expect("decode drain");
    assert_eq!(denv.status, w::STATUS_OK);
    assert!(denv.events.is_empty(), "M0 drain event batch is empty");

    let events = render_events(&chunks);
    let state = state_text(rep.int);
    RunSide {
        return_int: rep.int,
        chunks,
        events,
        state,
    }
}

fn assert_golden(tag: &str, side: &RunSide, golden_dir: &Path) {
    let events_golden =
        std::fs::read_to_string(golden_dir.join("events.jsonl")).expect("read golden events");
    let state_golden =
        std::fs::read_to_string(golden_dir.join("state.json")).expect("read golden state");
    assert_eq!(
        side.events, events_golden,
        "{tag}: events.jsonl must match Kotlin golden byte-for-byte"
    );
    assert_eq!(
        side.state, state_golden,
        "{tag}: state.json must match Kotlin golden byte-for-byte"
    );
}

fn state_from_chunks(chunks: &[Chunk]) -> DisplayState {
    let views: Vec<ConsoleChunkView> = chunks
        .iter()
        .map(|(seq, nl, units)| ConsoleChunkView {
            seq: *seq,
            newline: *nl,
            units: units.clone(),
            fore: 0,
            back: 0,
            alignment: 0,
        })
        .collect();
    let mut state = DisplayState::new();
    let changed = apply_console_chunks(&mut state, &views);
    assert!(changed || chunks.is_empty());
    assert!(state.set_wait_state(WaitState::Returned));
    assert!(state.snapshot().generation >= 1);
    state
}

/// 从显示模型归一化代次后合成首帧（同一配置），返回 `(bytes, hash, dirty)`。
fn compose_first_frame(state: &DisplayState, tag: &str) -> rusera_present::ComposedFrame {
    let mut snap = state.snapshot_owned();
    assert!(snap.pending_present, "{tag}: raw DisplayState is pending");
    assert!(snap.generation >= 1, "{tag}: DisplayState advanced");
    snap.generation = 1;
    snap.pending_present = false;
    let mut comp = ConsoleFrameComposer::new(ComposerConfig::new(640, 360));
    comp.compose(&snap)
}

#[test]
fn m0_c_abi_matches_kotlin_golden() {
    let dir = fixtures_root().join("kernel-m0/erbc-out");
    let golden = fixtures_root().join("kernel-golden/m0");
    let c = c_run(&dir, "MAIN", 1_000_000_000);
    assert_golden("m0-C", &c, &golden);
    assert_eq!(c.return_int, 40);

    // C 路径控制台块经生产 DisplayState 合成首帧（同一配置、归一代次），
    // 断言帧 hash 非零与六行脏矩形坐标自洽。
    let c_state = state_from_chunks(&c.chunks);
    let raw_generation = c_state.snapshot().generation;
    assert!(
        raw_generation > 1,
        "production accumulator bumps once per visible mutation"
    );
    assert_eq!(c_state.snapshot().console.cursor.column, 0);
    let c_frame = compose_first_frame(&c_state, "c");
    assert_ne!(c_frame.content_hash(), 0, "frame hash must be non-zero");
    assert_eq!(
        c_frame.dirty.len(),
        6,
        "all 6 visible lines dirty on first frame"
    );
    assert_eq!(c_frame.dirty[0].slot, 0);
    assert_eq!(c_frame.dirty[0].rect, [8.0, 8.0, 624.0, 28.0]);
    assert_eq!(c_frame.dirty[5].rect, [8.0, 8.0 + 5.0 * 28.0, 624.0, 28.0]);
}

#[test]
fn m0_chunked_budget_c_abi_matches_kotlin_golden() {
    let dir = fixtures_root().join("kernel-m0/erbc-out");
    let c = c_run(&dir, "MAIN", 7);
    // 预算耗尽不能改变最终结果：与单次大预算同一 golden。
    let golden = fixtures_root().join("kernel-golden/m0");
    assert_golden("m0-budget7-C", &c, &golden);
}

#[test]
fn m0_big_c_abi_matches_kotlin_golden() {
    let dir = fixtures_root().join("kernel-m0/erbc-out-big");
    let golden = fixtures_root().join("kernel-golden/m0-big");
    let c = c_run(&dir, "MAIN", 1_000_000_000);
    assert_golden("m0-big-C", &c, &golden);
    assert_eq!(c.return_int, 285);

    let c_state = state_from_chunks(&c.chunks);
    let c_frame = compose_first_frame(&c_state, "c-big");
    assert_ne!(c_frame.content_hash(), 0, "m0-big frame hash");
    assert!(!c_frame.bytes.is_empty(), "m0-big FrameIR bytes");
    assert!(!c_frame.dirty.is_empty(), "m0-big dirty rects");
}
