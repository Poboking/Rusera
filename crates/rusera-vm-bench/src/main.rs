//! Rusera VM 性能基线（WAVE2 清单 C3 落点）。
//!
//! `kernel-bench --erbc-dir <dir>`：分段测装载 / lowering / 首次执行 / 稳态语句 /
//! 合成 / 进程内存，并输出 Markdown 表。
//! `kernel-bench reachability --erbc-dir <dir>`：静态直接调用图可达性统计，
//! 给 C3 lazy lowering 收益估算提供依据。

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use rusera_present::model::{ConsoleView, Cursor, DisplaySnapshot, ScrollState, TextLine, WaitState};
use rusera_present::{ComposerConfig, ConsoleFrameComposer};
use rusera_vm_exec::{
    ExecConfig, FlatStmtSource, KernelExec, OP_ASSIGN, ProgramBuilder, Site, VarRef, EXPR_ADD,
};
use rusera_vm_ir::{LoadOptions, ProgramImage};
use rusera_vm_runtime::AdaptedImage;

/// 原始 erbc `Program.code` 的 `_CALL` opcode（不是 exec 扁平化后的 OP_*）。
const PROGRAM_OP_CALL: i32 = 22;

#[derive(Default)]
struct Args {
    dir: Option<PathBuf>,
    budget: Option<u64>,
    fixture_stmts: Option<usize>,
}

fn parse_args() -> Result<(String, Args), String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut cmd = "bench".to_string();
    let mut args = Args::default();
    let mut i = 0;
    if raw.first().map(|s| s.as_str()) == Some("reachability") {
        cmd = "reachability".to_string();
        i = 1;
    }
    while i < raw.len() {
        match raw[i].as_str() {
            "--erbc-dir" => {
                i += 1;
                args.dir = Some(PathBuf::from(
                    raw.get(i).ok_or_else(|| "缺少 --erbc-dir 的值".to_string())?,
                ));
            }
            "--budget" => {
                i += 1;
                let v = raw.get(i).ok_or_else(|| "缺少 --budget 的值".to_string())?;
                let n = v.parse::<u64>().map_err(|_| format!("--budget 非法: {v}"))?;
                if n == 0 { return Err("--budget 必须 >= 1".into()); }
                args.budget = Some(n);
            }
            "--fixture-stmts" => {
                i += 1;
                let v = raw.get(i).ok_or_else(|| "缺少 --fixture-stmts 的值".to_string())?;
                let n = v.parse::<usize>().map_err(|_| format!("--fixture-stmts 非法: {v}"))?;
                if n == 0 { return Err("--fixture-stmts 必须 >= 1".into()); }
                args.fixture_stmts = Some(n);
            }
            other => return Err(format!("未知参数: {other}")),
        }
        i += 1;
    }
    Ok((cmd, args))
}

fn mb(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// Windows 上用 PowerShell 读当前进程内存（占时不计入各阶段）；其它平台显式 N/A，
/// 避免把平台缺项伪装成 0。`KERNEL_BENCH_DISABLE_PS_MEM=1` 可关闭子进程采样。
#[cfg(windows)]
fn mem_snapshot() -> Option<(u64, u64, u64)> {
    if std::env::var_os("KERNEL_BENCH_DISABLE_PS_MEM").is_some() {
        return None;
    }
    let pid = std::process::id();
    let script = format!(
        "$p=Get-Process -Id {pid}; Write-Output ('{{0}} {{1}} {{2}}' -f $p.WorkingSet64,$p.PrivateMemorySize64,$p.PeakWorkingSet64)"
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-Command", &script])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut it = text.split_whitespace();
    let ws = it.next()?.parse().ok()?;
    let priv_b = it.next()?.parse().ok()?;
    let peak = it.next()?.parse().ok()?;
    Some((ws, priv_b, peak))
}

#[cfg(not(windows))]
fn mem_snapshot() -> Option<(u64, u64, u64)> {
    None
}

fn mem_row(stage: &str, snap: Option<(u64, u64, u64)>) -> String {
    match snap {
        Some((ws, private, peak)) => format!(
            "| {stage} | {:.1} | {:.1} | {:.1} |",
            mb(ws),
            mb(private),
            mb(peak)
        ),
        None => format!("| {stage} | N/A | N/A | N/A |"),
    }
}

fn load_options() -> LoadOptions {
    LoadOptions::default()
}

fn open_image(dir: &Path) -> Result<ProgramImage, String> {
    ProgramImage::open(
        &dir.join("program.erbc"),
        &dir.join("program.meta"),
        &dir.join("program.stmt.idx"),
        &load_options(),
    )
    .map_err(|e| format!("ProgramImage::open: {e:?}"))
}

fn run_reachability(dir: &Path) -> Result<(), String> {
    let t0 = Instant::now();
    let image = open_image(dir)?;
    let t_open = t0.elapsed();
    let decoded = image.decoded().map_err(|e| format!("decode: {e:?}"))?;
    let t_decode = t0.elapsed() - t_open;

    let n = decoded.functions.len();
    let code_len = decoded.code.len();

    // 每个函数在 code 里的 [start, end) 区间；按 entry_pc 排序求后继边界。
    let mut order: Vec<(usize, usize)> = decoded
        .functions
        .iter()
        .enumerate()
        .map(|(i, f)| (f.entry_pc.max(0) as usize, i))
        .collect();
    order.sort_unstable();
    let mut ranges = vec![(0usize, 0usize); n];
    for pos in 0..order.len() {
        let (start, id) = order[pos];
        let end = if pos + 1 < order.len() {
            order[pos + 1].0.min(code_len)
        } else {
            code_len
        };
        ranges[id] = (start.min(code_len), end);
        // 保证区间单调；异常时不 panic，截断到 code_len。
    }

    // 直接 `_CALL`（原始 Program.code 内部 op，a=callee index）；表达式调用不在本静态图内。
    let mut adj: Vec<Vec<u32>> = vec![Vec::new(); n];
    let mut direct_calls = 0u64;
    for (id, &(start, end)) in ranges.iter().enumerate() {
        for pc in start..end {
            let ins = &decoded.code[pc];
            if ins.op == PROGRAM_OP_CALL && ins.a >= 0 && (ins.a as usize) < n {
                adj[id].push(ins.a as u32);
                direct_calls += 1;
            }
        }
    }

    let entry = decoded.entry_function as usize;
    let mut seen = vec![false; n];
    let mut q = VecDeque::new();
    if entry < n {
        seen[entry] = true;
        q.push_back(entry as u32);
    }
    let mut reachable = 0usize;
    let mut reachable_insts = 0u64;
    let mut reachable_insts_by_fn = vec![0u64; n];
    while let Some(fid) = q.pop_front() {
        let fid = fid as usize;
        reachable += 1;
        let (start, end) = ranges[fid];
        reachable_insts += (end - start) as u64;
        reachable_insts_by_fn[fid] = (end - start) as u64;
        for &to in &adj[fid] {
            let to = to as usize;
            if to < n && !seen[to] {
                seen[to] = true;
                q.push_back(to as u32);
            }
        }
    }
    let total_insts: u64 = ranges.iter().map(|(s, e)| (e - s) as u64).sum();
    let pct = |num: u64, den: u64| -> f64 {
        if den == 0 {
            0.0
        } else {
            num as f64 * 100.0 / den as f64
        }
    };
    let fn_pct = if n == 0 { 0.0 } else { reachable as f64 * 100.0 / n as f64 };
    let inst_pct = pct(reachable_insts, total_insts);

    println!("## Reachability (static, direct `_CALL` only)");
    println!();
    println!("| metric | value |");
    println!("|---|---:|");
    println!("| open ms | {:.1} |", ms(t_open));
    println!("| decode ms | {:.1} |", ms(t_decode));
    println!("| code instructions (total) | {} |", code_len);
    println!("| instructions inside function ranges | {} |", total_insts);
    println!("| functions total | {} |", n);
    println!("| entry function id | {} |", entry);
    println!(
        "| entry name | `{}` |",
        decoded
            .functions
            .get(entry)
            .map(|f| f.name.as_ref())
            .unwrap_or("<out-of-range>")
    );
    println!("| direct `_CALL` edges | {} |", direct_calls);
    println!("| reachable functions | {} ({:.2}%) |", reachable, fn_pct);
    println!(
        "| reachable instructions | {} ({:.2}%) |",
        reachable_insts, inst_pct
    );
    println!("| unreachable functions | {} |", n - reachable);
    println!(
        "| unreachable instructions | {} |",
        total_insts.saturating_sub(reachable_insts)
    );
    println!();
    println!(
        "> 口径：只统计 `Program.code` 的直接 `_CALL`；表达式 `FuncCall`、\
         内建名解析、间接/动态调用不计入，故可达占比是下界；函数区间按 `entry_pc` \
         排序的后继边界划分。lazy lowering 收益上界 = 未触达函数区间占比（{:.2}% 指令）。",
        100.0 - inst_pct
    );
    let mut top: Vec<(usize, u64)> = reachable_insts_by_fn
        .iter()
        .enumerate()
        .filter(|(_, v)| **v > 0)
        .map(|(i, v)| (i, *v))
        .collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    println!();
    println!("| reachable function | instructions |");
    println!("|---|---:|");
    for (i, c) in top.into_iter().take(10) {
        let name = decoded
            .functions
            .get(i)
            .map(|f| f.name.as_ref())
            .unwrap_or("?");
        println!("| `{}` (#{}) | {} |", markdown_code(name), i, c);
    }
    Ok(())
}

fn build_fixture(n: usize) -> Result<rusera_vm_exec::FlatImage, String> {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let zero = b.int_const(0);
    let one = b.int_const(1);
    let expr = b.binary(EXPR_ADD, zero, one);
    for _ in 0..n {
        b.add_stmt(
            OP_ASSIGN,
            Site::Assign {
                dst: VarRef::GlobalInt(0),
                expr,
            },
        );
    }
    let ret_pc = b.add_stmt(rusera_vm_exec::OP_RETURN, Site::Return { expr: zero });
    b.add_func(rusera_vm_exec::FuncMeta {
        name: "__bench_fixture".to_string(),
        entry: 0,
        end: ret_pc + 1,
        local_int: 0,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    });
    b.finish()
}

fn run_bench(args: &Args) -> Result<(), String> {
    let dir = args
        .dir
        .as_ref()
        .ok_or_else(|| "missing --erbc-dir <dir>".to_string())?;
    let budget = args.budget.unwrap_or(200_000);
    let fixture_n = args.fixture_stmts.unwrap_or(65_536);

    println!("## kernel-bench baseline");
    println!();
    println!("- dir: `{}`", dir.display());
    println!("- budget: {}", budget);
    println!("- Build: release (caller controls CARGO_TARGET_DIR)");
    println!();

    let mut rows: Vec<String> = Vec::new();

    let t0 = Instant::now();
    let image = open_image(dir)?;
    let t_open = t0.elapsed();
    let mem_open = mem_snapshot();
    let stats = *image.stats();
    rows.push(format!(
        "| 1. ProgramImage::open | {:.1} | {} | mapped={:.1} MiB; strings={:.1} MiB; meta={:.1} MiB; stmt_idx={:.1} MiB; functions={}; stmts={}; code={} |",
        ms(t_open),
        if t_open.as_secs_f64() > 0.0 {
            format!("{:.0} MiB/s", mb(stats.mapped_program_bytes) / t_open.as_secs_f64())
        } else {
            "N/A".to_string()
        },
        mb(stats.mapped_program_bytes),
        mb(stats.program_strings_bytes),
        mb(stats.meta_bytes),
        mb(stats.stmt_idx_bytes),
        stats.functions,
        stats.stmts,
        stats.code_insts
    ));

    // before：W6 全量降级基线（旧 from_image 的含义），保留完整语句表/非法 op 统计口径。
    let t1 = Instant::now();
    let eager = AdaptedImage::from_image_eager(&image)
        .map_err(|e| format!("from_image_eager: {e:?}"))?;
    let t_eager = t1.elapsed();
    let mem_eager = mem_snapshot();
    let eager_stmt_count = eager.stmt_count();
    let eager_gaps = eager.deferred_gaps().len();
    let eager_entry_fn_id = eager.entry_function_id();
    let eager_entry_stmt = FlatStmtSource::func(&eager, eager_entry_fn_id).entry;
    let eager_entry_op = if eager_entry_stmt < eager_stmt_count {
        FlatStmtSource::op(&eager, eager_entry_stmt)
    } else {
        255
    };
    let mut invalid_ops = 0u64;
    let mut first_invalid: Option<(u32, u8)> = None;
    for i in 0..eager_stmt_count {
        let op = FlatStmtSource::op(&eager, i);
        if op as usize >= 250 {
            invalid_ops += 1;
            if first_invalid.is_none() {
                first_invalid = Some((i, op));
            }
        }
    }
    let first_gap = eager.deferred_gaps().first().map(|g| {
        let what: String = g.what.chars().take(140).collect();
        format!("pc={} stmt={} {}", g.pc, g.stmt, what)
    });
    rows.push(format!(
        "| 2. AdaptedImage::from_image_eager (lowering) | {:.1} | {} | flat_stmts={}; deferred_gaps={}; invalid_ops(op>=250)={}; first_invalid={:?}; entry_stmt={}; entry_op={}; mapped={:.1} MiB; strings={:.1} MiB; block_window_bytes={} B; block_blocks={} |",
        ms(t_eager),
        if t_eager.as_secs_f64() > 0.0 {
            format!("{:.1} KiB/s", mb(eager_stmt_count as u64 * 1024) / t_eager.as_secs_f64())
        } else {
            "N/A".to_string()
        },
        eager_stmt_count,
        eager_gaps,
        invalid_ops,
        first_invalid,
        eager_entry_stmt,
        eager_entry_op,
        mb(FlatStmtSource::mapped_bytes(&eager)),
        mb(FlatStmtSource::strings_bytes(&eager)),
        FlatStmtSource::block_window_bytes(&eager),
        FlatStmtSource::block_blocks(&eager),
    ));
    if let Some(g) = &first_gap {
        rows.push(format!("| 2b. first deferred gap | N/A | N/A | {} |", g));
    }
    drop(eager);

    // after：W7 默认入口，boot 只降入口函数；后续 call_function 按需续降。
    let t1l = Instant::now();
    let adapted = AdaptedImage::from_image(&image).map_err(|e| format!("from_image: {e:?}"))?;
    let t_lazy = t1l.elapsed();
    let mem_adapt = mem_snapshot();
    let lazy_stmt_count = adapted.stmt_count();
    let lazy_stats = adapted.lazy_stats().unwrap_or_default();
    let lazy_entry_stmt = FlatStmtSource::func(&adapted, adapted.entry_function_id()).entry;
    let lazy_entry_op = if lazy_entry_stmt < lazy_stmt_count {
        FlatStmtSource::op(&adapted, lazy_entry_stmt)
    } else {
        255
    };
    rows.push(format!(
        "| 2c. AdaptedImage::from_image (lazy boot) | {:.1} | {} | is_lazy={}; flat_stmts={}; lowered_functions={}; failed_functions={}; lowered_statements={}; deferred_gaps={}; entry_stmt={}; entry_op={}; mapped={:.1} MiB; strings={:.1} MiB; block_window_bytes={} B; block_blocks={} |",
        ms(t_lazy),
        if t_lazy.as_secs_f64() > 0.0 {
            format!("{:.1} KiB/s", mb(lazy_stmt_count as u64 * 1024) / t_lazy.as_secs_f64())
        } else {
            "N/A".to_string()
        },
        adapted.is_lazy(),
        lazy_stmt_count,
        lazy_stats.lowered_functions,
        lazy_stats.failed_functions,
        lazy_stats.lowered_statements,
        adapted.deferred_gaps().len(),
        lazy_entry_stmt,
        lazy_entry_op,
        mb(FlatStmtSource::mapped_bytes(&adapted)),
        mb(FlatStmtSource::strings_bytes(&adapted)),
        FlatStmtSource::block_window_bytes(&adapted),
        FlatStmtSource::block_blocks(&adapted),
    ));

    let entry_name = adapted.entry_function_name().to_string();
    let cfg = ExecConfig::default();
    let mut kernel = KernelExec::new(adapted, cfg);
    let t2 = Instant::now();
    let res = kernel.call_function(&entry_name, budget, 0);
    let t_first = t2.elapsed();
    let mem_exec = mem_snapshot();
    let executed = match &res {
        Ok(o) => o.executed,
        Err(_) => 0,
    };
    let first_desc = match &res {
        Ok(o) => format!("{:?}", o.kind),
        Err(e) => format!("{e}"),
    };
    rows.push(format!(
        "| 3. entry + call_function first | {:.1} | {} | entry=`{}`; budget={}; executed={}; outcome=`{}`; ns/stmt={} |",
        ms(t_first),
        if executed > 0 {
            format!("{} stmts", executed)
        } else {
            "0".to_string()
        },
        entry_name,
        budget,
        executed,
        first_desc,
        if executed > 0 {
            format!("{:.0}", t_first.as_nanos() as f64 / executed as f64)
        } else {
            "N/A".to_string()
        }
    ));

    // 3b. 真实映像热态（复用同一 KernelExec；只在首次运行成功时测）。
    if res.is_ok() && !kernel.is_poisoned() {
        let mut times = Vec::new();
        let mut total_exec = 0u64;
        let mut warm_failures = 0usize;
        for _ in 0..3 {
            if let Ok(o) = kernel.call_function(&entry_name, budget, 0) {
                times.push(o.executed);
                total_exec += o.executed;
            } else {
                warm_failures += 1;
            }
        }
        if total_exec > 0 {
            let t = Instant::now();
            let mut n2 = 0u64;
            let mut timed_failures = warm_failures;
            for _ in 0..3 {
                if let Ok(o) = kernel.call_function(&entry_name, budget, 0) {
                    n2 += o.executed;
                } else {
                    timed_failures += 1;
                }
            }
            let d = t.elapsed();
            rows.push(format_warm_call_row(d, &times, timed_failures, n2));
        }
    } else {
        rows.push(format!(
            "| 3b. real entry warm calls | N/A | skipped | first run outcome=`{}` (no repeatable stepper window) |",
            first_desc
        ));
    }

    // 4. 稳态每语句 ns：同构合成 fixture（无 I/O、无字符串、全局 int 自增）。
    let fixture = build_fixture(fixture_n).map_err(|e| format!("fixture: {e}"))?;
    let mut fk = KernelExec::new(fixture, ExecConfig::default());
    let fixture_budget = (fixture_n as u64).saturating_add(10);
    let warm = fk.call_function("__bench_fixture", fixture_budget, 0);
    let fixture_ok = warm.is_ok();
    let t4 = Instant::now();
    let mut f_exec = 0u64;
    if fixture_ok {
        for _ in 0..5 {
            if let Ok(o) = fk.call_function("__bench_fixture", fixture_budget, 0) {
                f_exec += o.executed;
            }
        }
    }
    let t_fix = t4.elapsed();
    let mem_fix = mem_snapshot();
    rows.push(format!(
        "| 4. steady-state ns/stmt (fixture) | {:.1} | {} | runs=5; stmts/run={}; total_executed={}; ns/stmt={} |",
        ms(t_fix),
        if f_exec > 0 {
            format!("{} stmts", f_exec)
        } else {
            "skipped".to_string()
        },
        fixture_n + 1,
        f_exec,
        if f_exec > 0 {
            format!("{:.1}", t_fix.as_nanos() as f64 / f_exec as f64)
        } else {
            "N/A".to_string()
        }
    ));

    // 5. present 合成：真实 DisplaySnapshot 不可从 erbc 单独构造，使用呈现层公开 API
    // 构造 30 行 x 120 UTF-16 的稳定快照；与 Kotlin 的整回合渲染不可直接横比。
    let lines: Vec<TextLine> = (0..30)
        .map(|i| {
            let s = format!(
                "{:02} {}",
                i,
                "忘れられた夢の欠片がまだここにある".repeat(4)
            );
            TextLine::from_str(&s)
        })
        .collect();
    let snap = DisplaySnapshot {
        generation: 1,
        console: ConsoleView {
            lines,
            cursor: Cursor {
                line: 29,
                column: 8,
            },
            wait_state: WaitState::Idle,
            scroll_state: ScrollState::default(),
            ..Default::default()
        },
        gfx: Vec::new(),
        pending_present: true,
        presented_generation: 0,
        now_ms: 0,
        canvas_width: 0,
        canvas_height: 0,
    };
    let mut composer = ConsoleFrameComposer::new(ComposerConfig::new(1280, 720));
    let _ = composer.compose(&snap);
    let t5 = Instant::now();
    let mut bytes = 0usize;
    let mut dirty = 0usize;
    for g in 0..20u64 {
        let mut s = snap.clone();
        s.generation = g + 2;
        s.console.lines[29] = TextLine::from_str(&format!("frame {g}"));
        let f = composer.compose(&s);
        bytes = f.bytes.len();
        dirty = f.dirty.len();
    }
    let t_pres = t5.elapsed();
    rows.push(format!(
        "| 5. present compose (synthetic 30x120) | {:.1} | {} | runs=20; frame_bytes={}; last_dirty_lines={}; ns/frame={:.0} |",
        ms(t_pres),
        format!("{} frames", 20),
        bytes,
        dirty,
        t_pres.as_nanos() as f64 / 20.0
    ));

    println!("| stage | elapsed ms | throughput | details |");
    println!("|---|---:|---:|---|");
    for r in rows {
        println!("{r}");
    }
    println!();
    println!("### Process memory (PowerShell Get-Process, current PID)");
    println!();
    println!("| stage after | working set MiB | private MiB | peak working set MiB |");
    println!("|---|---:|---:|---:|");
    println!("{}", mem_row("1. open", mem_open));
    println!("{}", mem_row("2. from_image_eager", mem_eager));
    println!("{}", mem_row("2c. from_image (lazy boot)", mem_adapt));
    println!("{}", mem_row("3. first execution", mem_exec));
    println!("{}", mem_row("4. fixture steady", mem_fix));
    println!();
    println!(
        "> 内存口径：Process working set/private bytes 为采样值（PowerShell 子进程快照，\
         占时不在各阶段 elapsed 内）；未提供 WorkerSet 与 Rust 分配计数，故不可拆分堆/映射/碎片。\
         `block_window_bytes` 是呈现/窗口账面值，当前 M0 适配器未构建 LRU 块窗。"
    );
    Ok(())
}

fn main() {
    let (cmd, args) = match parse_args() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("kernel-bench error: {e}");
            std::process::exit(2);
        }
    };
    let Some(dir) = args.dir.as_deref() else {
        eprintln!("kernel-bench error: 缺少 --erbc-dir <dir>");
        std::process::exit(2);
    };
    let result = match cmd.as_str() {
        "reachability" => run_reachability(dir),
        _ => run_bench(&args),
    };
    if let Err(e) = result {
        eprintln!("kernel-bench error: {e}");
        std::process::exit(1);
    }
}

fn markdown_code(text: &str) -> String {
    text.replace('|', "\\|").replace('`', "\\`")
}

/// 3b 热调用行的唯一格式化点：失败调用数始终入账；总执行语句为 0 时 ns/stmt 写 N/A，
/// 避免把仅有的成功次数/零分母伪装成吞吐数字。
fn format_warm_call_row(d: Duration, times: &[u64], failed_calls: usize, total_executed: u64) -> String {
    if total_executed == 0 {
        format!(
            "| 3b. real entry warm calls (avg) | {:.1} | N/A (0 stmts) | runs=3; failed_calls={failed_calls}; ns/stmt=N/A; per-run executed={times:?} |",
            ms(d)
        )
    } else {
        format!(
            "| 3b. real entry warm calls (avg) | {:.1} | {} | runs=3; failed_calls={failed_calls}; total_executed={total_executed}; ns/stmt={:.0}; per-run executed={times:?} |",
            ms(d),
            format!("{total_executed} stmts"),
            d.as_nanos() as f64 / total_executed as f64,
        )
    }
}

#[cfg(test)]
mod shell_ui_bench_tests {
    use super::format_warm_call_row;
    use std::time::Duration;

    #[test]
    fn warm_call_row_counts_failures_and_never_divides_by_zero_executed() {
        let none = format_warm_call_row(Duration::from_millis(2), &[4, 0, 0], 2, 0);
        assert!(none.contains("failed_calls=2"), "{none}");
        assert!(none.contains("N/A (0 stmts)"), "{none}");
        assert!(!none.contains("ns/stmt=0"), "{none}");
        let some = format_warm_call_row(Duration::from_millis(1), &[3, 0, 0], 2, 3);
        assert!(some.contains("failed_calls=2"), "{some}");
        assert!(some.contains("total_executed=3"), "{some}");
        assert!(some.contains("ns/stmt="), "{some}");
    }
}
