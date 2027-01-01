//! 真实 erbc.v1 会话 tick 耗时探针：标题页 → 提交「开始游戏」→ 观察慢 tick 的执行条数与分阶段耗时。
//!
//! 用法：cargo run -p rusera-kernel-ffi --example session_perf_probe --release -- <erbc.v1 目录> <游戏根目录> [输入种类 0|1] [值]

use std::env;
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::Instant;

use rusera_kernel_ffi::exports::{
    rusera_kernel_buf_free, rusera_kernel_call, rusera_kernel_close, rusera_kernel_open,
    RuseraByteBuf,
};
use rusera_kernel_ffi::handle::RuseraKernel;
use rusera_kernel_wire as w;
use rusera_kernel_wire::{
    Cmd, KernelConfig, Reply, ReplyEnvelope, SessionInput, SessionInputValue, SessionLoad, Step,
};

fn text(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

struct Kernel(*mut RuseraKernel);
impl Drop for Kernel {
    fn drop(&mut self) {
        unsafe { rusera_kernel_close(self.0) };
    }
}

fn call(k: *mut RuseraKernel, cmd: Cmd) -> (i32, Vec<u8>) {
    let req = cmd.request().unwrap().encode().unwrap();
    let mut out = RuseraByteBuf::empty();
    let st = unsafe { rusera_kernel_call(k, req.as_ptr(), req.len() as u32, &mut out) };
    let bytes = if out.len > 0 {
        unsafe { std::slice::from_raw_parts(out.ptr, out.len as usize) }.to_vec()
    } else {
        Vec::new()
    };
    unsafe { rusera_kernel_buf_free(&mut out) };
    (st, bytes)
}

fn state_of(raw: &[u8]) -> w::SessionStateReply {
    let env = ReplyEnvelope::decode(raw).unwrap();
    match Reply::decode(env.reply_tag, &env.reply).unwrap() {
        Reply::SessionState(s) => s,
        other => panic!("expected SessionState, got {other:?}"),
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let erbc_dir = PathBuf::from(&args[0]);
    let game_root = PathBuf::from(&args[1]);
    let input_kind: u8 = args.get(2).map(|s| s.parse().unwrap()).unwrap_or(0);
    let input_value: i64 = args.get(3).map(|s| s.parse().unwrap()).unwrap_or(0);
    let write_root = env::temp_dir().join("rusera-session-perf-probe-write");
    let _ = std::fs::remove_dir_all(&write_root);
    std::fs::create_dir_all(&write_root).unwrap();

    let cfg = KernelConfig {
        log_level: 0,
        heap_soft_limit_bytes: 0,
        window_max_blocks: 0,
        flags: w::KERNEL_FLAGS_NONE,
        log_path: None,
        game_root: Some(text(game_root.to_str().unwrap())),
    };
    let cfg = cfg.encode().unwrap();
    let mut k: *mut RuseraKernel = ptr::null_mut();
    assert_eq!(
        unsafe { rusera_kernel_open(cfg.as_ptr(), cfg.len() as u32, &mut k) },
        w::STATUS_OK
    );
    let k = Kernel(k);

    let t = Instant::now();
    let (st, raw) = call(
        k.0,
        Cmd::SessionLoad(SessionLoad {
            erbc: text(erbc_dir.join("program.erbc").to_str().unwrap()),
            meta: text(erbc_dir.join("program.meta").to_str().unwrap()),
            stmt_idx: text(erbc_dir.join("program.stmt.idx").to_str().unwrap()),
            entry: text("SYSTEM_TITLE"),
            max_instructions: 2_000_000,
            flags: 0,
            write_root: text(write_root.to_str().unwrap()),
            client_columns: 100,
            config_overrides: Vec::new(),
        }),
    );
    println!("LOAD st={st} took={:.1}ms", t.elapsed().as_secs_f64() * 1000.0);
    assert_eq!(st, w::STATUS_OK);
    let mut prev_exec = state_of(&raw).executed;

    let mut now = 0u64;
    let mut tick_until_wait = |k: &Kernel, now: &mut u64, label: &str, prev_exec: &mut u64| {
        loop {
            *now += 1;
            let t = Instant::now();
            let (st, raw) = call(
                k.0,
                Cmd::SessionTick(Step {
                    max_instructions: 2_000_000,
                    now_ms: *now,
                }),
            );
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            if st != 0 {
                println!("{label} TICK st={st} ms={ms:.1}");
                break;
            }
            let s = state_of(&raw);
            let d = s.executed.saturating_sub(*prev_exec);
            *prev_exec = s.executed;
            if ms > 5.0 || d > 1000 {
                println!(
                    "{label} TICK ms={ms:.1} state={} wait={} seq={} executed_delta={d} budget={} now={}",
                    s.state, s.wait_kind, s.console_seq, s.budget_exhausted, *now
                );
            }
            if ms > 5.0 || d > 1000 {
                // continue
            }
            if s.state == 3 || s.state == 0 {
                println!(
                    "{label} WAIT state={} wait={} seq={} total_executed={}",
                    s.state, s.wait_kind, s.console_seq, s.executed
                );
                break;
            }
            if s.state == 4 || s.state == 5 {
                println!("{label} STOP state={}", s.state);
                break;
            }
        }
    };

    tick_until_wait(&k, &mut now, "title", &mut prev_exec);

    // 显示一下标题页形态
    let (st, raw) = call(k.0, Cmd::SessionDisplay);
    if st == 0 {
        let env = ReplyEnvelope::decode(&raw).unwrap();
        if let Reply::Display(d) = Reply::decode(env.reply_tag, &env.reply).unwrap() {
            println!(
                "DISPLAY st={st} lines={} options={} state={} wait={} wait_until={} executed={}",
                d.lines.len(),
                d.options.len(),
                d.state,
                d.wait_kind,
                d.wait_until_ms,
                d.executed
            );
        }
    }

    // 提交输入
    let t = Instant::now();
    let (st, raw) = call(
        k.0,
        Cmd::SessionInputValue(SessionInputValue {
            kind: input_kind,
            value: input_value,
            pointer: None,
        }),
    );
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    println!("INPUT_VALUE kind={input_kind} value={input_value} st={st} ms={ms:.1}");
    if st == 0 {
        let s = state_of(&raw);
        println!(
            " after input: state={} wait={} seq={} executed={}",
            s.state, s.wait_kind, s.console_seq, s.executed
        );
        prev_exec = s.executed;
    }

    // 最多再 tick 20 次，打印耗时
    for i in 0..20 {
        now += 1;
        let t = Instant::now();
        let (st, raw) = call(
            k.0,
            Cmd::SessionTick(Step {
                max_instructions: 2_000_000,
                now_ms: now,
            }),
        );
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        if st != 0 {
            println!("post TICK#{i} st={st} ms={ms:.1}");
            break;
        }
        let s = state_of(&raw);
        let d = s.executed.saturating_sub(prev_exec);
        prev_exec = s.executed;
        println!(
            "post TICK#{i} ms={ms:.1} state={} wait={} seq={} executed_delta={d} budget={} total={}",
            s.state, s.wait_kind, s.console_seq, s.budget_exhausted, s.executed
        );
        if s.state == 3 || s.state == 4 || s.state == 5 {
            break;
        }
    }

    // 也尝试 SessionInput Choice 0（如果 input_kind 不是 1）
    if input_kind != 1 {
        let t = Instant::now();
        let (st, raw) = call(
            k.0,
            Cmd::SessionInput(SessionInput {
                kind: 1,
                text: Vec::new(),
                int_value: 0,
                now_ms: now,
            }),
        );
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        println!("INPUT_CHOICE st={st} ms={ms:.1}");
        if st == 0 {
            let s = state_of(&raw);
            prev_exec = s.executed;
            for i in 0..10 {
                now += 1;
                let t = Instant::now();
                let (st, raw) = call(
                    k.0,
                    Cmd::SessionTick(Step {
                        max_instructions: 2_000_000,
                        now_ms: now,
                    }),
                );
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                if st != 0 {
                    println!("choice TICK#{i} st={st} ms={ms:.1}");
                    break;
                }
                let s = state_of(&raw);
                let d = s.executed.saturating_sub(prev_exec);
                prev_exec = s.executed;
                println!(
                    "choice TICK#{i} ms={ms:.1} state={} wait={} seq={} executed_delta={d} budget={} total={}",
                    s.state, s.wait_kind, s.console_seq, s.budget_exhausted, s.executed
                );
                if s.state == 3 || s.state == 4 || s.state == 5 {
                    break;
                }
            }
        }
    }
    let _ = Path::new("");
}
