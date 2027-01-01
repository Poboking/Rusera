//! `rusera-dbg` 命令行（最小可运行路径）：call / trace / sweep / ledger / compare / step。
//!
//! 与 Kotlin `vmdbg` 的关系：`tools/vmdbg` 的 `trace` / `sweep` / `compare` 通过
//! `RustEngine.kt` 调本 CLI（子命令 trace / sweep / compare）；`call`、`ledger`、`step`
//! 直接可用。输出面尽量对齐 Kotlin 的 key=value / JSONL / summary.md 文本，差异见交付。

use std::path::PathBuf;
use std::time::Instant;

use rusera_vm_types::Value;

use crate::cli_args::{reject_option_value, split_option, take_option_value};
use crate::ledger::{diff, load_terminal, render_diff};
use crate::program::Program;
use crate::session::{DebugSession, StopReason};
use crate::sweep::{parse_shard_arg, SweepOptions};
use crate::trace_support::render_trace_lines;

const DEFAULT_CALL_STEPS: u64 = 20_000_000;
const DEFAULT_TRACE_CAPACITY: usize = 100_000;
const DEFAULT_CONSOLE_TAIL_LINES: usize = 10;
const DEFAULT_STEP_STEPS: u64 = 20;
const STEP_TRACE_CAPACITY: usize = 4096;
const MAX_STEP_EVENTS_PRINTED: u64 = 1000;
const VALUE_OPTIONS: &[&str] = &[
    "--erbc",
    "--game",
    "--work",
    "--args",
    "--steps",
    "--capacity",
    "--out",
    "--only",
    "--shard",
    "--wall-ms",
    "--base",
    "--head",
    "--file",
    "--break",
    "--break-fn",
];
const BOOL_OPTIONS: &[&str] = &["--skip-methods", "--resume"];

struct Cli {
    args: Vec<String>,
}

impl Cli {
    fn value(&self, name: &str) -> Option<String> {
        for (i, arg) in self.args.iter().enumerate() {
            let parsed = split_option(arg);
            if parsed.name == name {
                let mut index = i;
                return take_option_value(&self.args, &mut index, name, parsed.inline).ok();
            }
        }
        None
    }
    fn flag(&self, name: &str) -> bool {
        self.args.iter().any(|a| {
            let parsed = split_option(a);
            parsed.name == name && parsed.inline.is_none()
        })
    }
    fn long(&self, name: &str, default: u64) -> Result<u64, String> {
        match self.value(name) {
            None => Ok(default),
            Some(v) => v
                .parse::<u64>()
                .map_err(|_| format!("{name} 需要一个非负整数，收到 {v:?}")),
        }
    }
    fn positionals(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.args.len() {
            let t = &self.args[i];
            let parsed = split_option(t);
            if t.starts_with("--")
                && VALUE_OPTIONS.contains(&parsed.name)
                && parsed.inline.is_none()
            {
                i += 2;
                continue;
            }
            if t.starts_with("--") {
                i += 1;
                continue;
            }
            out.push(t.clone());
            i += 1;
        }
        out
    }
    fn erbc_dir(&self) -> PathBuf {
        if let Some(v) = self.value("--erbc") {
            PathBuf::from(v)
        } else {
            rusera_vm_runtime::default_fixtures_root()
                .join("kernel-m0")
                .join("erbc-out")
        }
    }

    /// 统一校验选项名、缺值、布尔旗标内联值；未知选项不再静默跳过。
    fn validate(&self) -> Result<(), String> {
        let mut i = 0;
        while i < self.args.len() {
            let arg = &self.args[i];
            if !arg.starts_with("--") {
                i += 1;
                continue;
            }
            let parsed = split_option(arg);
            if parsed.name == "--help" {
                reject_option_value(parsed.name, parsed.inline)?;
                i += 1;
            } else if VALUE_OPTIONS.contains(&parsed.name) {
                if parsed.inline.is_none() {
                    take_option_value(&self.args, &mut i, parsed.name, None)?;
                }
                i += 1;
            } else if BOOL_OPTIONS.contains(&parsed.name) {
                reject_option_value(parsed.name, parsed.inline)?;
                i += 1;
            } else {
                return Err(format!("未知参数：{}", parsed.name));
            }
        }
        Ok(())
    }
}

/// `--args a,b,c`：整数进 int 实参、其余进字符串实参（口径同 Kotlin `CmdCall.parseArgs`）。
pub fn parse_call_args(raw: Option<&str>) -> Vec<Value> {
    let mut out = Vec::new();
    let Some(raw) = raw else {
        return out;
    };
    if raw.is_empty() {
        return out;
    }
    for tok in raw.split(',') {
        let t = tok.trim();
        if t.is_empty() {
            continue;
        }
        if let Ok(v) = t.parse::<i64>() {
            out.push(Value::Int(v));
        } else {
            out.push(Value::Str(rusera_vm_types::ErbStr::from_str(t)));
        }
    }
    out
}

struct StopStatus {
    status: &'static str,
    message: String,
}

fn status_from_stop(stop: &StopReason) -> StopStatus {
    match stop {
        StopReason::Returned { .. } => StopStatus {
            status: "PASS",
            message: String::new(),
        },
        StopReason::StepLimit => StopStatus {
            status: "STEP_LIMIT",
            message: "step limit reached".to_string(),
        },
        StopReason::Breakpoint => StopStatus {
            status: "BREAKPOINT",
            message: String::new(),
        },
        StopReason::AwaitingInput => StopStatus {
            status: "ERROR",
            message: "awaiting input".to_string(),
        },
        StopReason::AwaitingTime { .. } => StopStatus {
            status: "ERROR",
            message: "awaiting time".to_string(),
        },
        StopReason::Aborted => StopStatus {
            status: "ERROR",
            message: "aborted".to_string(),
        },
        StopReason::Error(m) => {
            // 从 Debug 串粗分（内核错误已被 String 化）。
            let status = if m.contains("StackOverflow") {
                "STACK_OVERFLOW"
            } else if m.contains("Code") {
                "CODEEE"
            } else {
                "ERROR"
            };
            StopStatus {
                status,
                message: m.clone(),
            }
        }
        StopReason::Done => StopStatus {
            status: "PASS",
            message: String::new(),
        },
    }
}

/// 驱动一次调用直到终态或达到步数上限（逐条 `single_step`，不吃内存尖峰）。
fn drive_to_end(sess: &mut DebugSession, max_steps: u64) -> StopReason {
    let start = Instant::now();
    let mut steps: u64 = 0;
    // 分片仅用于刷新 now_ms（等待/看门狗语义保持与逐 op 步进一致）；
    // 每片内部走无事件收集的批量步进，call/trace 不再为 2000 万 op 构造双份 TraceEvent。
    const DRIVE_SLICE: u64 = 65_536;
    loop {
        if steps >= max_steps {
            return StopReason::StepLimit;
        }
        let now_ms = start.elapsed().as_millis() as u64;
        let slice = (max_steps - steps).min(DRIVE_SLICE);
        let rep = sess.run_no_break_silent(slice, now_ms);
        steps = steps.saturating_add(rep.executed);
        match rep.stop {
            StopReason::StepLimit => {
                if rep.executed == 0 && slice > 0 {
                    return StopReason::StepLimit;
                }
                continue;
            }
            StopReason::Breakpoint => return StopReason::Breakpoint,
            other => return other,
        }
    }
}

fn console_tail(sess: &mut DebugSession, n: usize) -> Vec<String> {
    let delta = sess.kernel_mut().console_delta(0);
    let joined: String = delta.chunks.iter().map(|c| c.text.to_string()).collect();
    let mut lines: Vec<String> = joined.lines().map(|s| s.to_string()).collect();
    if joined.ends_with('\n') && lines.is_empty() {
        lines.push(String::new());
    }
    if lines.len() > n {
        lines.split_off(lines.len() - n)
    } else {
        lines
    }
}

fn load_program(cli: &Cli) -> Result<Program, i32> {
    match Program::open(&cli.erbc_dir()) {
        Ok(p) => Ok(p),
        Err(e) => {
            println!("status=LOAD_ERROR");
            println!("message={e}");
            Err(2)
        }
    }
}

struct TargetInfo {
    key: String,
    name: String,
    position: String,
    entry: u32,
}

fn find_target(prog: &Program, name: &str) -> Result<TargetInfo, i32> {
    let key = name.to_uppercase();
    let Some(f) = prog.functions.iter().find(|f| f.key == key) else {
        println!("status=NOT_FOUND");
        println!("target={name}");
        println!("message=函数表中没有该函数（大写归一后未命中 metadata.functions）");
        return Err(2);
    };
    Ok(TargetInfo {
        key: f.key.clone(),
        name: f.name.clone(),
        position: f.position.clone(),
        entry: f.entry,
    })
}

fn make_session(prog: Program, capacity: usize) -> Result<DebugSession, i32> {
    match DebugSession::new(prog, capacity) {
        Ok(s) => Ok(s),
        Err(e) => {
            println!("status=LOAD_ERROR");
            println!("message={e}");
            Err(2)
        }
    }
}

fn print_run_summary(sess: &DebugSession, stop: &StopReason, target: &TargetInfo, elapsed: u128) {
    let st = status_from_stop(stop);
    let steps = sess.stats().statements;
    let location = match stop {
        StopReason::Error(_) | StopReason::StepLimit => {
            format!(
                "{}:pc={}",
                target.key,
                sess.last_trace_pc().unwrap_or(target.entry)
            )
        }
        _ => "-".to_string(),
    };
    println!("status={}", st.status);
    println!("target={}", target.name);
    println!("location={location}");
    println!("file={}", crate::sweep::file_column(&target.position));
    println!("message={}", st.message);
    println!("steps={steps}");
    println!("elapsedMs={elapsed}");
}

fn cmd_call(cli: &Cli) -> i32 {
    let pos = cli.positionals();
    let Some(name) = pos.get(1) else {
        eprintln!("用法: rusera-dbg call <函数名> [--args a,b] [--steps N] [--erbc DIR]");
        return 2;
    };
    let prog = match load_program(cli) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let target = match find_target(&prog, name) {
        Ok(t) => t,
        Err(code) => return code,
    };
    let args = parse_call_args(cli.value("--args").as_deref());
    let max_steps = match cli.long("--steps", DEFAULT_CALL_STEPS) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let mut sess = match make_session(prog, DEFAULT_TRACE_CAPACITY) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let start = Instant::now();
    if let Err(e) = sess.begin(&target.key, &args, 0) {
        let stop = StopReason::Error(e);
        let st = status_from_stop(&stop);
        println!("status={}", st.status);
        println!("target={}", target.name);
        println!("location=-");
        println!("file=-");
        println!("message={}", st.message);
        println!("steps=0");
        println!("elapsedMs={}", start.elapsed().as_millis());
        println!("--- console tail (0 lines) ---");
        return if st.status == "PASS" { 0 } else { 3 };
    }
    let stop = drive_to_end(&mut sess, max_steps);
    let elapsed = start.elapsed().as_millis();
    let status = status_from_stop(&stop).status;
    print_run_summary(&sess, &stop, &target, elapsed);
    if let StopReason::StepLimit = stop {
        let stack: Vec<String> = sess
            .stack()
            .iter()
            .map(|fr| format!("{}:pc={}", fr.fn_key, fr.pc))
            .collect();
        println!("callChain={}", stack.join(" <- "));
    }
    let tail = console_tail(&mut sess, DEFAULT_CONSOLE_TAIL_LINES);
    println!("--- console tail ({} lines) ---", tail.len());
    for l in &tail {
        println!("{l}");
    }
    if status == "PASS" {
        0
    } else {
        3
    }
}

fn cmd_trace(cli: &Cli) -> i32 {
    let pos = cli.positionals();
    let Some(name) = pos.get(1) else {
        eprintln!(
            "用法: rusera-dbg trace <函数名> [--args a,b] [--steps N] [--capacity N] [--out 文件]"
        );
        return 2;
    };
    let prog = match load_program(cli) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let target = match find_target(&prog, name) {
        Ok(t) => t,
        Err(code) => return code,
    };
    let capacity = match cli.long("--capacity", DEFAULT_TRACE_CAPACITY as u64) {
        Ok(v) => v.max(1) as usize,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let args = parse_call_args(cli.value("--args").as_deref());
    let max_steps = match cli.long("--steps", DEFAULT_CALL_STEPS) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let mut sess = match make_session(prog, capacity) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let start = Instant::now();
    let begin_res = sess.begin(&target.key, &args, 0);
    let stop = match begin_res {
        Ok(()) => drive_to_end(&mut sess, max_steps),
        Err(e) => StopReason::Error(e),
    };
    let elapsed = start.elapsed().as_millis();
    let status = status_from_stop(&stop).status;
    print_run_summary(&sess, &stop, &target, elapsed);
    let events = sess.trace();
    let dropped = sess.trace_dropped();
    let lines = render_trace_lines(&events, dropped, &stop);
    if let Some(out_file) = cli.value("--out") {
        let p = PathBuf::from(&out_file);
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        if let Err(e) = std::fs::write(&p, (lines.join("\n") + "\n").as_bytes()) {
            eprintln!("写 trace 文件失败 {}: {e}", p.display());
            return 3;
        }
        let abs = std::fs::canonicalize(&p).unwrap_or(p);
        println!("trace-file={}", abs.display());
    } else {
        for l in &lines {
            println!("{l}");
        }
    }
    if status == "PASS" {
        0
    } else {
        3
    }
}

fn cmd_sweep(cli: &Cli) -> i32 {
    let out = match cli.value("--out") {
        Some(o) => PathBuf::from(o),
        None => {
            eprintln!("sweep 需要 --out <输出目录>");
            return 2;
        }
    };
    let shard = match cli.value("--shard") {
        Some(raw) => match parse_shard_arg(&raw) {
            Ok(s) => Some(s),
            Err(e) => {
                eprintln!("{e}");
                return 2;
            }
        },
        None => None,
    };
    let prog = match Program::open(&cli.erbc_dir()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let opts = SweepOptions {
        out,
        only: cli.value("--only"),
        skip_methods: cli.flag("--skip-methods"),
        shard,
        resume: cli.flag("--resume"),
        wall_ms: match cli.long("--wall-ms", 10_000) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("{e}");
                return 2;
            }
        },
        steps: match cli.long("--steps", 2_000_000) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("{e}");
                return 2;
            }
        },
    };
    match crate::sweep::run_sweep_with_progress(&prog, &opts, &mut |line| eprintln!("{line}")) {
        Ok(o) => {
            for l in &o.stdout {
                println!("{l}");
            }
            0
        }
        Err(e) => {
            eprintln!("sweep 失败: {e}");
            2
        }
    }
}

fn cmd_ledger(cli: &Cli) -> i32 {
    let pos = cli.positionals();
    let sub = pos.get(1).map(|s| s.as_str()).unwrap_or("");
    match sub {
        "diff" => cmd_ledger_diff(cli),
        "dump" => {
            let file = cli.value("--file").or_else(|| cli.value("--base"));
            let Some(file) = file else {
                eprintln!("用法: ledger dump --file <sweep.jsonl>");
                return 2;
            };
            match load_terminal(&PathBuf::from(&file)) {
                Ok(map) => {
                    for rec in map.values() {
                        println!("{}", rec.to_json());
                    }
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    2
                }
            }
        }
        _ => {
            eprintln!("用法: ledger <diff|dump> ...");
            2
        }
    }
}

fn cmd_ledger_diff(cli: &Cli) -> i32 {
    let (Some(base), Some(head)) = (cli.value("--base"), cli.value("--head")) else {
        eprintln!("用法: ledger diff --base <sweep.jsonl> --head <sweep.jsonl>");
        return 2;
    };
    let (bp, hp) = (PathBuf::from(&base), PathBuf::from(&head));
    for p in [&bp, &hp] {
        if !p.is_file() {
            eprintln!("sweep.jsonl 不存在: {}", p.display());
            return 2;
        }
    }
    let base_map = match load_terminal(&bp) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let head_map = match load_terminal(&hp) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let d = diff(&base_map, &head_map);
    print!("{}", render_diff(&d));
    0
}

fn cmd_compare(cli: &Cli) -> i32 {
    // `compare` = `ledger diff` 的别名（vmdbg 原本没有 compare 子命令；平台差分用两份
    // sweep.jsonl 对拍：base = PC 侧 / K 侧，head = Rust 侧）。
    cmd_ledger_diff(cli)
}

fn cmd_step(cli: &Cli) -> i32 {
    let pos = cli.positionals();
    let Some(name) = pos.get(1) else {
        eprintln!(
            "用法: rusera-dbg step <函数名> [--steps N] [--break PC] [--break-fn KEY] [--args a,b]"
        );
        return 2;
    };
    let prog = match Program::open(&cli.erbc_dir()) {
        Ok(p) => p,
        Err(e) => {
            println!("status=LOAD_ERROR");
            println!("message={e}");
            return 2;
        }
    };
    let key = name.to_uppercase();
    if !prog.functions.iter().any(|f| f.key == key) {
        println!("status=NOT_FOUND");
        println!("target={name}");
        return 2;
    }
    let args = parse_call_args(cli.value("--args").as_deref());
    let max_steps = match cli.long("--steps", DEFAULT_STEP_STEPS) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let mut sess = match DebugSession::new(prog, STEP_TRACE_CAPACITY) {
        Ok(s) => s,
        Err(e) => {
            println!("status=LOAD_ERROR");
            println!("message={e}");
            return 2;
        }
    };
    if let Some(bp) = cli.value("--break") {
        let pc = match bp.parse::<u32>() {
            Ok(pc) => pc,
            Err(_) => {
                eprintln!("--break 非法 PC: {bp}");
                return 2;
            }
        };
        sess.set_breakpoint_pc(pc);
    }
    let mut bp_fn_error: Option<String> = None;
    for bf in cli
        .args
        .iter()
        .enumerate()
        .filter(|(_, a)| *a == "--break-fn")
        .filter_map(|(i, _)| cli.args.get(i + 1))
    {
        match sess.set_breakpoint_fn(bf) {
            Ok(_) => {}
            Err(e) => bp_fn_error = Some(e.to_string()),
        }
    }
    if let Some(e) = bp_fn_error {
        eprintln!("{e}");
        return 2;
    }
    if let Err(e) = sess.begin(&key, &args, 0) {
        println!("stop=ERROR");
        println!("message={e}");
        return 3;
    }
    // 逐条步进：--break/--break-fn 命中即停（后执行语义，停在断点 pc 上）。
    let mut executed = 0u64;
    let mut stop = StopReason::Done;
    let mut printed = 0u64;
    while executed < max_steps {
        let rep = match sess.single_step(0) {
            Ok(r) => r,
            Err(e) => {
                stop = StopReason::Error(e);
                break;
            }
        };
        for ev in &rep.events {
            if printed < MAX_STEP_EVENTS_PRINTED {
                println!(
                    "seq={} pc={} op={} fn={} line={} depth={}{}",
                    ev.seq,
                    ev.pc,
                    ev.op,
                    ev.fn_key,
                    ev.line,
                    ev.depth,
                    if ev.hit_breakpoint {
                        " HIT_BREAKPOINT"
                    } else {
                        ""
                    }
                );
                printed += 1;
            }
        }
        executed += rep.executed.max(1);
        match rep.stop {
            StopReason::StepLimit => continue,
            other => {
                stop = other;
                break;
            }
        }
    }
    if matches!(stop, StopReason::Done) && executed >= max_steps {
        stop = StopReason::StepLimit;
    }
    println!("stop={}", stop.token());
    let stack = sess.stack();
    let rendered: Vec<String> = stack
        .iter()
        .map(|fr| format!("#{} {}:pc={}", fr.depth, fr.fn_key, fr.pc))
        .collect();
    println!(
        "callDepth={} shadowDepth={}",
        sess.kernel_depth(),
        stack.len()
    );
    println!("stack={}", rendered.join(" <- "));
    println!(
        "traceEvents={} dropped={}",
        sess.trace().len(),
        sess.trace_dropped()
    );
    step_exit_code(&stop)
}

/// `step` 的退出码语义：只有执行错误非零；正常返回、断点、步数上限和等待态
/// 都属于成功观测到停止原因（0）。
fn step_exit_code(stop: &StopReason) -> i32 {
    if matches!(stop, StopReason::Error(_)) {
        3
    } else {
        0
    }
}

fn usage() -> &'static str {
    "rusera-dbg —— rusera Rust 内核调试工具（V5）\n\
用法: rusera-dbg [--erbc DIR] <子命令> [选项]\n\
子命令:\n\
  call <函数名> [--args a,b] [--steps N] [--erbc DIR]       调用并报告\n\
  trace <函数名> [--args a,b] [--steps N] [--capacity N] [--out FILE]  语句级轨迹\n\
  sweep --out DIR [--only REGEX] [--skip-methods] [--shard i/n] [--resume] [--wall-ms N] [--steps N]\n\
  ledger diff --base <sweep.jsonl> --head <sweep.jsonl>     台账 diff\n\
  ledger dump --file <sweep.jsonl>                          台账终态记录\n\
  compare --base <sweep.jsonl> --head <sweep.jsonl>         平台差分（= ledger diff）\n\
  step <函数名> [--steps N] [--break PC] [--break-fn KEY] [--args a,b]  断点式单步\n\
全局: --erbc <erbc 输出目录>（缺省 fixtures/kernel-m0/erbc-out）"
}

/// 进程入口：返回退出码（0 成功）。
pub fn run(args: &[String]) -> i32 {
    let cli = Cli {
        args: args.to_vec(),
    };
    if let Err(e) = cli.validate() {
        eprintln!("{e}");
        return 2;
    }
    let pos = cli.positionals();
    let Some(cmd) = pos.first().map(|s| s.as_str()) else {
        println!("{}", usage());
        return 0;
    };
    if cmd == "help" || cmd == "--help" || cmd == "-h" {
        println!("{}", usage());
        return 0;
    }
    match cmd {
        "call" => cmd_call(&cli),
        "trace" => cmd_trace(&cli),
        "sweep" => cmd_sweep(&cli),
        "ledger" => cmd_ledger(&cli),
        "compare" => cmd_compare(&cli),
        "step" => cmd_step(&cli),
        other => {
            eprintln!("未知子命令: {other}");
            eprintln!("{}", usage());
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_cli_options_reject_malformed_values() {
        let bad = Cli {
            args: vec!["--steps".into(), "seven".into()],
        };
        assert!(bad.long("--steps", 20).is_err());
        let missing = Cli {
            args: vec!["--steps".into()],
        };
        assert_eq!(missing.long("--steps", 20).unwrap(), 20);
        let ok = Cli {
            args: vec!["--steps=5".into()],
        };
        assert_eq!(
            ok.long("--steps", 20).unwrap(),
            5,
            "shared parser accepts --name=value"
        );
        let ok = Cli {
            args: vec!["--steps".into(), "6".into()],
        };
        assert_eq!(ok.long("--steps", 20).unwrap(), 6);
    }

    #[test]
    fn shared_validation_rejects_unknown_and_boolean_inline_values() {
        let unknown = Cli {
            args: vec!["--bogus".into()],
        };
        assert!(unknown.validate().is_err());
        let bad_bool = Cli {
            args: vec!["sweep".into(), "--resume=true".into()],
        };
        assert!(bad_bool.validate().is_err());
        let missing = Cli {
            args: vec!["--out".into()],
        };
        assert!(missing.validate().is_err());
        let ok = Cli {
            args: vec![
                "call".into(),
                "MAIN".into(),
                "--steps=7".into(),
                "--erbc".into(),
                "d".into(),
            ],
        };
        assert!(ok.validate().is_ok());
    }

    #[test]
    fn step_exit_code_is_nonzero_only_for_execution_error() {
        assert_eq!(step_exit_code(&StopReason::Error("bad".into())), 3);
        assert_eq!(
            step_exit_code(&StopReason::Returned {
                has_value: false,
                int: 0
            }),
            0
        );
        assert_eq!(step_exit_code(&StopReason::Breakpoint), 0);
        assert_eq!(step_exit_code(&StopReason::StepLimit), 0);
        assert_eq!(step_exit_code(&StopReason::AwaitingInput), 0);
        assert_eq!(step_exit_code(&StopReason::Done), 0);
    }
}
