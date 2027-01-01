//! 全量函数清扫（`sweep`，与 Kotlin `CmdSweep` 同输出面：sweep.jsonl / summary.md / 进度文本）。
//!
//! 与 Kotlin 实现的已知差异（最小可运行路径，交付里注明）：
//! - 每个函数用**全新的** `KernelExec`（干净状态）但共享同一份只读 `Arc<AdaptedImage>`；
//!   Kotlin 在同一会话里跑（状态串染）。summary.md 明确写 Rust 路径无状态串染。
//! - 覆盖率的语句 marker 口径：Rust 内核未导出 `INTERNAL_COUNT/MAX_STATEMENT_OPCODE`，
//!   这里取 `1..=OP_RESETDATA`（`rusera-vm-exec/src/source.rs` 的语句 opcode 区间，`OP_NOP=0` 不计）。
//! - 覆盖率计数按 `TracingImage` 观测到的每条 op 事件在函数区间内去重（不含嵌套被调方，
//!   因为被调方 pc 落在其自身函数区间）；全片 `touched` 取全部观测事件的 distinct pc 中 marker 数。
//! - 错误类名/消息：Rust 无异常类层次，`cls` 用映射（`CodeEE` / `CallStackOverflow` /
//!   `StepLimitExceeded` / `WallLimitExceeded` / `Exec` / `Internal` / `Aborted` / `NoSuchFunction`）。
//!   `pc` 只有 `CodeEE`/`STACK_OVERFLOW` 记最后观测到的 op pc（Rust 错误无 pc 字段），其余 -1。
//! - 函数文件名列（`file`）照 Kotlin `fileColumn`（`·` 合成 → `-`，绝对路径 → `<absolute>`）。
//! - AwaitingInput / AwaitingTime 归为 `ERROR`（Kotlin 侧由输入 sink 处理，Rust 最小路径不模拟输入）。

use std::collections::BTreeSet;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use rusera_vm_exec::{
    CallError, ExecConfig, ExtendedYield, FlatStmtSource, KernelExec, YieldKind, OP_RESETDATA,
};
use rusera_vm_types::{ErbError, ExecErrorKind, Value};

use crate::jsonl;
use crate::ledger::{fingerprint, normalize_message, SweptRecord, OrderedMap};
use crate::noise::is_known_noise;
use crate::program::{Program, SharedImage};
use crate::trace::TracingImage;

/// 单次 `step_ext` 的预算切片，避免一次长预算饿死墙钟/取消检查。
const STEP_BUDGET_SLICE: u64 = 65_536;

/// sweep 选项（缺省值与 Kotlin `Cli` 常量一致：wall 10_000ms / steps 2_000_000 / out 必填）。
#[derive(Clone, Debug)]
pub struct SweepOptions {
    pub out: PathBuf,
    pub only: Option<String>,
    pub skip_methods: bool,
    pub shard: Option<(u32, u32)>,
    pub resume: bool,
    pub wall_ms: u64,
    pub steps: u64,
}

impl Default for SweepOptions {
    fn default() -> Self {
        SweepOptions {
            out: PathBuf::new(),
            only: None,
            skip_methods: false,
            shard: None,
            resume: false,
            wall_ms: 10_000,
            steps: 2_000_000,
        }
    }
}

#[cfg(test)]
mod shell_ui_sweep_log_tests {
    use super::*;

    fn rec(key: &str, status: &str, msg: &str) -> SweptRecord {
        SweptRecord {
            fn_name: format!("FN_{key}"),
            key: key.to_string(),
            status: status.to_string(),
            msg: msg.to_string(),
            ..SweptRecord::default()
        }
    }

    #[test]
    fn resume_compacts_log_to_last_terminal_records_without_running_rows() {
        let dir = std::env::temp_dir().join(format!("rusera-sweep-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sweep.jsonl");
        let old = rec("A", "FAIL", "old");
        let new = rec("A", "PASS", "fixed");
        let running = rec("B", "RUNNING", "");
        std::fs::write(
            &path,
            format!("{}\n{}\n{}\n", old.to_json(), new.to_json(), running.to_json()),
        )
        .unwrap();
        let keys = rewrite_without_running(&path).unwrap();
        assert_eq!(keys.len(), 1);
        assert!(keys.contains("A"));
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 1);
        let fields = jsonl::parse_flat(text.lines().next().unwrap()).unwrap();
        assert_eq!(jsonl::field(&fields, "status").unwrap().as_str(), "PASS");
        assert!(!text.contains("RUNNING"));
        assert!(!dir.read_dir().unwrap().flatten().any(|e| e.file_name().to_string_lossy().contains(".tmp-")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_resume_log_is_rejected_and_original_preserved() {
        let dir = std::env::temp_dir().join(format!("rusera-sweep-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sweep.jsonl");
        let original = "not-json\n";
        std::fs::write(&path, original).unwrap();
        let err = rewrite_without_running(&path).unwrap_err();
        assert!(err.contains("第1行"), "unexpected error: {err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failure_tables_escape_pipes_and_newlines_in_cells() {
        let mut r = rec("K", "FAIL", "bad|pipe\nsecond\\tail");
        r.cls = "Cls|Odd".into();
        r.fn_name = "FN|NAME".into();
        let mut sb = String::new();
        append_failure_layers(&mut sb, &[&r]);
        assert!(sb.contains("Cls\\|Odd"), "{sb}");
        assert!(sb.contains("FN\\|NAME"), "{sb}");
        assert!(sb.contains("bad\\|pipe second\\\\tail"), "{sb}");
        assert!(!sb.contains("| Cls|Odd |"), "raw pipe must not create extra column");
        let row = sb.lines().find(|l| l.contains("FN\\|NAME")).unwrap();
        assert_eq!(row.matches(" | ").count(), 7, "exactly 8 cells: {row}");
        assert_eq!(markdown_cell("a|b\\c\r\nd"), "a\\|b\\\\c  d");
    }

    #[test]
    fn progress_is_delivered_to_live_callback_and_outcome_buffer() {
        let mut seen = Vec::new();
        let mut buffered = Vec::new();
        let mut cb = |line: &str| seen.push(line.to_string());
        emit_progress(&mut buffered, &mut cb, "sweep 进度 500/1000".to_string());
        emit_progress(&mut buffered, &mut cb, "sweep 进度 1000/1000".to_string());
        assert_eq!(seen.len(), 2, "callback must fire per progress line, before sweep ends");
        assert_eq!(seen, buffered);
        assert!(seen[0].contains("500/1000"));
    }
}

/// sweep 运行结果：输出文件 + 打印行。
#[derive(Clone, Debug)]
pub struct SweepOutcome {
    pub out_dir: PathBuf,
    pub jsonl: PathBuf,
    pub summary: PathBuf,
    pub selected: usize,
    pub pass: usize,
    pub fail: usize,
    pub stdout: Vec<String>,
    pub stderr: Vec<String>,
    pub records: Vec<SweptRecord>,
}

fn count_markers(image: &rusera_vm_runtime::AdaptedImage, start: u32, end: u32) -> u32 {
    let mut n = 0u32;
    for pc in start..end {
        let op = image.op(pc);
        if (1..=OP_RESETDATA).contains(&op) {
            n += 1;
        }
    }
    n
}

fn is_marker(op: u8) -> bool {
    (1..=OP_RESETDATA).contains(&op)
}

fn parse_shard(raw: &str) -> Result<(u32, u32), String> {
    let Some((left, right)) = raw.split_once('/') else {
        return Err(format!("--shard 形如 i/n: {raw}"));
    };
    let i: i64 = left.trim().parse().map_err(|_| format!("--shard 形如 i/n: {raw}"))?;
    let n: i64 = right.trim().parse().map_err(|_| format!("--shard 形如 i/n: {raw}"))?;
    if n <= 0 || i < 0 || i >= n {
        return Err(format!("--shard 越界（要求 0 <= i < n）: {raw}"));
    }
    Ok((i as u32, n as u32))
}

pub fn parse_shard_arg(raw: &str) -> Result<(u32, u32), String> {
    parse_shard(raw)
}

/// `--resume` 前置清理：读旧 sweep.jsonl，同 key 取最后一条终态，剔 RUNNING，重写纯终态文件。
fn rewrite_without_running(jsonl_path: &Path) -> Result<BTreeSet<String>, String> {
    let text = std::fs::read_to_string(jsonl_path)
        .map_err(|e| format!("读旧 sweep.jsonl 失败 {}: {e}", jsonl_path.display()))?;
    let mut last_by_key: OrderedMap<String, SweptRecord> = OrderedMap::new();
    for (line_no, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let fields = jsonl::parse_flat(line)
            .ok_or_else(|| format!("sweep.jsonl 第{}行不是合法 JSON 对象", line_no + 1))?;
        let Some(status) = jsonl::field(&fields, "status") else {
            continue;
        };
        if status.as_str() == "RUNNING" {
            continue;
        }
        let Some(rec) = SweptRecord::from_fields(&fields) else {
            continue;
        };
        last_by_key.insert(rec.key.clone(), rec);
    }
    let mut rewritten = String::new();
    for rec in last_by_key.values() {
        rewritten.push_str(&rec.to_json());
        rewritten.push('\n');
    }
    atomic_replace(jsonl_path, rewritten.as_bytes())
        .map_err(|e| format!("重写 sweep.jsonl 失败 {}: {e}", jsonl_path.display()))?;
    Ok(last_by_key.keys().cloned().collect())
}

fn append_line(path: &Path, line: &str) -> Result<(), String> {
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("打开 sweep.jsonl 失败 {}: {e}", path.display()))?;
    f.write_all(format!("{line}\n").as_bytes())
        .map_err(|e| format!("写 sweep.jsonl 失败 {}: {e}", path.display()))?;
    Ok(())
}

/// 同目录临时文件写完并 flush 后原子替换，重写台账期间崩溃不会留下半份终态集。
fn atomic_replace(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let tmp = parent.join(format!(
        ".{}.tmp-{}",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("sweep.jsonl"),
        std::process::id()
    ));
    let result = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new().write(true).create(true).truncate(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.flush()?;
        drop(f);
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.map_err(|e| e.to_string())
}

/// 文件名列（照 Kotlin `fileColumn` + `SourceMap.parsePosition`）。
pub fn file_column(position: &str) -> String {
    let raw = position.trim();
    if raw.is_empty() || raw.starts_with('·') {
        return "-".to_string();
    }
    let cut = raw.rfind(':');
    let Some(cut) = cut else {
        return "-".to_string();
    };
    if !(cut >= 1 && cut + 1 < raw.len()) {
        return "-".to_string();
    }
    let digits = &raw[cut + 1..];
    if digits.is_empty()
        || !digits.chars().all(|c| c.is_ascii_digit())
        || digits.parse::<i32>().is_err()
    {
        return "-".to_string();
    }
    let file = &raw[..cut];
    mask_file_column(file)
}

fn mask_file_column(file: &str) -> String {
    if file.is_empty() {
        "-".to_string()
    } else if is_absolute_path(file) {
        "<absolute>".to_string()
    } else {
        file.to_string()
    }
}

fn is_absolute_path(p: &str) -> bool {
    if p.starts_with('/') || p.starts_with('\\') {
        return true;
    }
    let b = p.as_bytes();
    b.len() >= 2 && b[1] == b':' && p.chars().next().map(|c| c.is_alphabetic()).unwrap_or(false)
}

struct RunResult {
    status: String,
    cls: String,
    line: i32,
    pc: i32,
    msg: String,
    steps: i64,
    elapsed_ms: i64,
}

/// sweep 覆盖率去重器：`seen_gen` 按「函数代」复用，避免每个 marker 事件都进 `BTreeSet`
/// 分配/比较；全局覆盖也改成按语句 pc 的 bitset，summary 只需 popcount。
struct CoverageTracker {
    seen_gen: Vec<u32>,
    generation: u32,
    touched: Vec<u32>,
    global_bits: Vec<u64>,
}

impl CoverageTracker {
    fn new(total_stmts: u32) -> Self {
        let n = total_stmts as usize;
        CoverageTracker {
            seen_gen: vec![0u32; n],
            generation: 0,
            touched: Vec::new(),
            global_bits: vec![0u64; (n + 63) / 64],
        }
    }

    fn begin_function(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.seen_gen.fill(0);
            self.generation = 1;
        }
        self.touched.clear();
    }

    #[inline]
    fn touch(&mut self, pc: u32) {
        let Some(slot) = self.seen_gen.get_mut(pc as usize) else {
            return;
        };
        if *slot != self.generation {
            *slot = self.generation;
            self.touched.push(pc);
        }
    }

    #[inline]
    fn mark_global(&mut self, pc: u32) {
        let idx = pc as usize;
        if let Some(word) = self.global_bits.get_mut(idx / 64) {
            *word |= 1u64 << (idx % 64);
        }
    }

    fn global_count(&self) -> usize {
        self.global_bits
            .iter()
            .map(|w| w.count_ones() as usize)
            .sum()
    }

    fn count_current_in_range(&self, lo: u32, hi: u32) -> i32 {
        let mut n = 0i32;
        for &pc in &self.touched {
            if pc >= lo && pc < hi {
                n += 1;
            }
        }
        n
    }

    fn merge_current_to_global(&mut self) {
        for i in 0..self.touched.len() {
            let pc = self.touched[i];
            self.mark_global(pc);
        }
    }
}

fn classify_err(e: &CallError) -> (&'static str, &'static str, i32, String) {
    // (status, cls, line, msg)
    match e {
        CallError::Erb(erb) => match erb {
            ErbError::Code { message, line, .. } => (
                "CODEEE",
                "CodeEE",
                *line,
                message.to_string(),
            ),
            ErbError::Exec { kind, message, line } => match kind {
                ExecErrorKind::StackOverflow => (
                    "STACK_OVERFLOW",
                    "CallStackOverflow",
                    *line,
                    message.to_string(),
                ),
                _ => ("ERROR", "Exec", *line, message.to_string()),
            },
            ErbError::Internal { at, detail } => (
                "ERROR",
                "Internal",
                -1,
                format!("internal:{at}: {detail}"),
            ),
            ErbError::Aborted => ("ERROR", "Aborted", -1, "aborted".to_string()),
            _ => ("ERROR", "ErbError", -1, erb.display_text()),
        },
        CallError::NoSuchFunction(n) => ("ERROR", "NoSuchFunction", -1, format!("{n}")),
        CallError::NotInCall => ("ERROR", "NotInCall", -1, "not in call".to_string()),
        CallError::InCall => ("ERROR", "InCall", -1, "already in call".to_string()),
    }
}

fn str_value(s: &str) -> Value {
    Value::Str(rusera_vm_types::ErbStr::from_str(s))
}

// 单函数清扫并写入覆盖 tracker；所有函数共享 Program 的只读映像与复用缓冲。
fn run_one_with_coverage(
    prog: &Program,
    key: &str,
    arg_int: u32,
    arg_str: u32,
    steps_cap: u64,
    wall_ms: u64,
    coverage: &mut CoverageTracker,
    op_scratch: &mut Vec<crate::trace::OpEvent>,
) -> RunResult {
    coverage.begin_function();
    let tracing = TracingImage::new(SharedImage(prog.image.clone()));
    let mut kernel = KernelExec::new(tracing, ExecConfig::default());
    let mut args: Vec<Value> = Vec::new();
    for _ in 0..arg_int {
        args.push(Value::Int(0));
    }
    for _ in 0..arg_str {
        args.push(str_value(""));
    }
    let start = Instant::now();
    let mut steps_done: u64 = 0;
    // 每条退出路径（begin_call 失败 / 步数上限 / 墙钟上限 / step 出错 / PASS / ERROR）都赋值。
    let status: String;
    let mut cls = "-".to_string();
    let mut line: i32 = -1;
    let mut pc: i32 = -1;
    let mut msg = String::new();
    let mut last_pc: Option<u32> = None;

    if let Err(e) = kernel.begin_call(key, &args, 0) {
        let (s, c, l, m) = classify_err(&e);
        status = s.to_string();
        cls = c.to_string();
        line = l;
        msg = m;
    } else {
        loop {
            if steps_done >= steps_cap {
                status = "STEP_LIMIT".to_string();
                cls = "StepLimitExceeded".to_string();
                msg = format!("执行步数超过上限 {steps_cap}");
                break;
            }
            if start.elapsed().as_millis() as u64 >= wall_ms {
                status = "WALL_LIMIT".to_string();
                cls = "WallLimitExceeded".to_string();
                msg = format!("执行墙钟超过上限 {wall_ms}ms");
                break;
            }
            let now_ms = start.elapsed().as_millis() as u64;
            let budget = (steps_cap - steps_done).min(STEP_BUDGET_SLICE);
            let yield_now = match kernel.step_ext(budget, now_ms) {
                Ok(y) => y,
                Err(e) => {
                    let (s, c, l, m) = classify_err(&e);
                    status = s.to_string();
                    cls = c.to_string();
                    line = l;
                    msg = m;
                    break;
                }
            };
            kernel.image().take_ops_into(op_scratch);
            for ev in op_scratch.iter() {
                if is_marker(ev.op) {
                    coverage.touch(ev.pc);
                }
                last_pc = Some(ev.pc);
            }
            match yield_now {
                ExtendedYield::Yield(outcome) => {
                    steps_done += outcome.executed;
                    match outcome.kind {
                        YieldKind::Returned { .. } => {
                            status = "PASS".to_string();
                            break;
                        }
                        YieldKind::Aborted => {
                            status = "ERROR".to_string();
                            cls = "Aborted".to_string();
                            msg = "aborted".to_string();
                            break;
                        }
                        YieldKind::BudgetExhausted { .. } => continue,
                    }
                }
                ExtendedYield::AwaitingInput { executed } => {
                    steps_done += executed;
                    status = "ERROR".to_string();
                    cls = "AwaitingInput".to_string();
                    msg = "function awaits input".to_string();
                    break;
                }
                ExtendedYield::AwaitingTime { executed, .. } => {
                    steps_done += executed;
                    status = "ERROR".to_string();
                    cls = "AwaitingTime".to_string();
                    msg = "function awaits time".to_string();
                    break;
                }
            }
        }
    }
    kernel.image().take_ops_into(op_scratch);
    for ev in op_scratch.iter() {
        if is_marker(ev.op) {
            coverage.touch(ev.pc);
        }
        last_pc = Some(ev.pc);
    }
    if status == "CODEEE" || status == "STACK_OVERFLOW" {
        pc = last_pc.map(|p| p as i32).unwrap_or(-1);
    }
    let elapsed_ms = start.elapsed().as_millis() as i64;
    RunResult {
        status,
        cls,
        line,
        pc,
        msg,
        steps: steps_done as i64,
        elapsed_ms,
    }
}

/// 执行全量清扫。
pub fn run_sweep(prog: &Program, opts: &SweepOptions) -> Result<SweepOutcome, String> {
    run_sweep_with_progress(prog, opts, &mut |_| {})
}

/// 同 [`run_sweep`]，但每条进度行产生时立刻回调（CLI 用它边扫边打印，不攒到结束）。
/// 返回的 `SweepOutcome.stderr` 仍保留同样文本，API/测试调用方无需改变读取方式。
pub fn run_sweep_with_progress(
    prog: &Program,
    opts: &SweepOptions,
    progress: &mut dyn FnMut(&str),
) -> Result<SweepOutcome, String> {
    let out_path = if opts.out.is_absolute() {
        opts.out.clone()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("取当前目录失败: {e}"))?
            .join(&opts.out)
    };
    let only_re = match &opts.only {
        Some(raw) => Some(regex::Regex::new(raw).map_err(|e| format!("--only 正则非法: {e}"))?),
        None => None,
    };
    let all = &prog.functions;
    let skipped_event = all
        .iter()
        .filter(|m| m.is_event() || m.position == "·event-entry·" || m.position == "synthetic-event-entry")
        .count();
    std::fs::create_dir_all(&out_path)
        .map_err(|e| format!("创建 --out 目录失败 {}: {e}", out_path.display()))?;
    let jsonl_path = out_path.join("sweep.jsonl");
    if !opts.resume {
        let _ = std::fs::remove_file(&jsonl_path);
    }
    let mut resumed_keys: BTreeSet<String> = BTreeSet::new();
    if opts.resume && jsonl_path.is_file() {
        resumed_keys = rewrite_without_running(&jsonl_path)?;
    }
    let mut resumed_skipped = 0usize;
    let mut selected: Vec<&crate::program::DbgFunction> = Vec::new();
    for (idx, m) in all.iter().enumerate() {
        if m.is_event() || m.position == "·event-entry·" || m.position == "synthetic-event-entry" {
            continue;
        }
        if m.key.contains('#') {
            continue;
        }
        if opts.skip_methods && m.is_method() {
            continue;
        }
        if let Some(re) = &only_re {
            if !(re.is_match(&m.name) || re.is_match(&m.key)) {
                continue;
            }
        }
        if let Some((i, n)) = opts.shard {
            if (idx as u32) % n != i {
                continue;
            }
        }
        if resumed_keys.contains(&m.key) {
            resumed_skipped += 1;
            continue;
        }
        selected.push(m);
    }
    let resumed_out_of_filter = resumed_keys.len().saturating_sub(resumed_skipped);
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut head = format!(
        "sweep: 清单 {} 跳过事件/合成入口 {} 本次清扫 {}",
        all.len(),
        skipped_event,
        selected.len()
    );
    if let Some((i, n)) = opts.shard {
        head.push_str(&format!(" shard={i}/{n}"));
    }
    if opts.resume {
        head.push_str(&format!(
            " resume(跳过 {} 个/终态集 {} 个（其中 {} 个不在本片/本过滤命中内，不构成跳过）)",
            resumed_skipped,
            resumed_keys.len(),
            resumed_out_of_filter
        ));
    }
    head.push_str(&format!(" steps={} wallMs={}", opts.steps, opts.wall_ms));
    stdout.push(head);

    let t0 = Instant::now();
    let mut pass = 0usize;
    let mut records: Vec<SweptRecord> = Vec::with_capacity(selected.len());
    let total_stmts = prog.stmt_total();
    let mut coverage = CoverageTracker::new(total_stmts);
    let mut op_scratch: Vec<crate::trace::OpEvent> = Vec::new();

    for (i, m) in selected.iter().enumerate() {
        // 仅追加日志：RUNNING 占位后直接追加终态行，同 key 由读取端取最后一条；
        // 不再截断覆盖，因此没有 metadata 失败→offset=0→整本台账被截成一行的问题。
        append_line(
            &jsonl_path,
            &jsonl::obj(&[
                ("fn", jsonl::jstr(&m.name)),
                ("key", jsonl::jstr(&m.key)),
                ("status", jsonl::jstr("RUNNING")),
            ]),
        )?;
        let lo = m.entry;
        let hi = if m.end > m.entry { m.end } else { total_stmts.min(m.entry) };
        let hi = hi.min(total_stmts);
        let stmts_count = if m.fid >= 0 && lo < hi {
            count_markers(&prog.image, lo, hi)
        } else {
            0
        };
        let steps_here = if opts.steps == 0 { 1 } else { opts.steps };
        let res = run_one_with_coverage(
            prog,
            &m.key,
            m.arg_int,
            m.arg_str,
            steps_here,
            opts.wall_ms,
            &mut coverage,
            &mut op_scratch,
        );
        let covered: i32 = if m.fid >= 0 && lo < hi {
            let n = coverage.count_current_in_range(lo, hi);
            if stmts_count == 0 { 0 } else { n }
        } else {
            -1
        };
        let stmts_field: i32 = if m.fid >= 0 && lo < hi {
            stmts_count as i32
        } else {
            -1
        };
        coverage.merge_current_to_global();
        let rec = SweptRecord {
            fn_name: m.name.clone(),
            key: m.key.clone(),
            status: res.status.clone(),
            cls: res.cls.clone(),
            line: res.line,
            pc: res.pc,
            msg: res.msg.clone(),
            steps: res.steps,
            elapsed_ms: res.elapsed_ms,
            covered,
            stmts: stmts_field,
            file: file_column(&m.position),
        };
        records.push(rec.clone());
        append_line(&jsonl_path, &rec.to_json())?;
        if rec.status == "PASS" {
            pass += 1;
        }
        if (i + 1) % 500 == 0 || i + 1 == selected.len() {
            emit_progress(&mut stderr, progress, format!(
                "sweep 进度 {}/{}（PASS {}，失败 {}，{} ms）",
                i + 1,
                selected.len(),
                pass,
                i + 1 - pass,
                t0.elapsed().as_millis()
            ));
        }
    }

    let summary = render_summary(
        all.len(),
        skipped_event,
        &records,
        opts.shard,
        resumed_skipped,
        resumed_keys.len(),
        total_stmts,
        coverage.global_count(),
    );
    let summary_path = out_path.join("summary.md");
    std::fs::write(&summary_path, summary.as_bytes())
        .map_err(|e| format!("写 summary.md 失败 {}: {e}", summary_path.display()))?;
    stdout.push(format!(
        "sweep 完成：清扫 {}（PASS {} / 失败 {}）",
        records.len(),
        pass,
        records.len() - pass
    ));
    stdout.push(format!("out={}", out_path.display()));
    Ok(SweepOutcome {
        out_dir: out_path,
        jsonl: jsonl_path,
        summary: summary_path,
        selected: selected.len(),
        pass,
        fail: records.len() - pass,
        stdout,
        stderr,
        records,
    })
}

fn emit_progress(
    stderr: &mut Vec<String>,
    progress: &mut dyn FnMut(&str),
    message: String,
) {
    progress(&message);
    stderr.push(message);
}

fn fmt_pct(v: f64) -> String {
    format!("{v:.1}")
}

fn render_summary(
    list_size: usize,
    skipped_event: usize,
    records: &[SweptRecord],
    shard: Option<(u32, u32)>,
    reused: usize,
    reused_total: usize,
    program_stmt_total: u32,
    touched_stmts: usize,
) -> String {
    let mut sb = String::new();
    sb.push_str("# vmdbg sweep summary\n\n");
    sb.push_str("> sweep 结果是挖虫线索，不是功能判据；PASS 不证明该函数正确。\n");
    sb.push_str("> Rust 路径：每个函数使用独立的 KernelExec（无状态串染）；对拍请用 call 单函数验证。\n\n");
    sb.push_str(&format!("- 清单（metadata.functions）: {list_size}\n"));
    sb.push_str(&format!("- 跳过事件/合成入口: {skipped_event}\n"));
    if let Some((i, n)) = shard {
        sb.push_str(&format!("- 分片: {i}/{n}\n"));
    }
    if reused_total > 0 || reused > 0 {
        sb.push_str(&format!(
            "- resume：本轮实际跳过 {reused} 个（旧 jsonl 终态集 {reused_total} 个，其余 {} 个不在本片/本过滤命中内）\n",
            reused_total.saturating_sub(reused)
        ));
        sb.push_str("> 提示：--resume 的跳过集跨过滤复用 —— 换了 --only/--shard/--skip-methods\n");
        sb.push_str("> 却复用同一个 --out，命中的函数会**静默不重跑**；要换过滤请换新目录。\n");
    }
    sb.push_str(&format!("- 本次清扫: {}\n\n", records.len()));

    // 状态计数（按状态字典序）
    let mut by_status: Vec<(String, usize)> = Vec::new();
    for r in records {
        if let Some(slot) = by_status.iter_mut().find(|(s, _)| *s == r.status) {
            slot.1 += 1;
        } else {
            by_status.push((r.status.clone(), 1));
        }
    }
    by_status.sort_by(|a, b| a.0.cmp(&b.0));
    sb.push_str("## 状态计数\n\n| 状态 | 条数 |\n|---|---|\n");
    for (s, c) in &by_status {
        sb.push_str(&format!("| {s} | {c} |\n"));
    }
    sb.push('\n');

    let failures: Vec<&SweptRecord> = records.iter().filter(|r| r.failed()).collect();
    append_failure_layers(&mut sb, &failures);

    sb.push_str("\n## 语句覆盖率\n\n");
    let touched_pct = if program_stmt_total > 0 {
        fmt_pct(touched_stmts as f64 * 100.0 / program_stmt_total as f64)
    } else {
        "-1".to_string()
    };
    sb.push_str(&format!(
        "- 本片函数群触碰 distinct 语句（全程序语句池 {program_stmt_total} 条口径）: {touched_stmts}（{touched_pct}%）\n"
    ));
    let measured: Vec<&SweptRecord> = records
        .iter()
        .filter(|r| r.covered >= 0 && r.stmts > 0)
        .collect();
    if !measured.is_empty() {
        let mut pcts: Vec<f64> = measured
            .iter()
            .map(|r| r.covered as f64 * 100.0 / r.stmts as f64)
            .collect();
        pcts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let mean = pcts.iter().sum::<f64>() / pcts.len() as f64;
        let median = if pcts.len() % 2 == 1 {
            pcts[pcts.len() / 2]
        } else {
            (pcts[pcts.len() / 2 - 1] + pcts[pcts.len() / 2]) / 2.0
        };
        let bucket = |lo: f64, hi: f64| pcts.iter().filter(|v| **v >= lo && **v < hi).count();
        sb.push_str(&format!(
            "- 有分母样本 {} 条（stmts=0 的函数不适用，计 {} 条）\n",
            measured.len(),
            records.len() - measured.len()
        ));
        sb.push_str(&format!(
            "- 覆盖率均值 {}% / 中位 {}%\n",
            fmt_pct(mean),
            fmt_pct(median)
        ));
        sb.push_str(&format!(
            "- 分布: 0% {} 条 · (0,25)% {} · [25,50)% {} · [50,75)% {} · [75,100)% {} · 100% {} 条\n",
            pcts.iter().filter(|v| **v == 0.0).count(),
            bucket(0.0, 25.0),
            bucket(25.0, 50.0),
            bucket(50.0, 75.0),
            bucket(75.0, 100.0),
            pcts.iter().filter(|v| **v == 100.0).count()
        ));
    } else {
        sb.push_str("- （本片无可测样本）\n");
    }
    sb
}

/// 按指纹聚簇再按 `NoisePolicy` 分层：返回 (noise, fresh)，各组内保持首次出现序。
pub fn partition_clusters(
    failures: &[&SweptRecord],
) -> (Vec<(String, Vec<SweptRecord>)>, Vec<(String, Vec<SweptRecord>)>) {
    let mut grouped: Vec<(String, Vec<SweptRecord>)> = Vec::new();
    for r in failures {
        let fp = fingerprint(&r.cls, Some(&r.fn_name), r.line, r.pc, &r.msg);
        if let Some(slot) = grouped.iter_mut().find(|(k, _)| *k == fp) {
            slot.1.push((*r).clone());
        } else {
            grouped.push((fp, vec![(*r).clone()]));
        }
    }
    let mut noise = Vec::new();
    let mut fresh = Vec::new();
    for (fp, group) in grouped {
        let head = &group[0];
        if is_known_noise(&head.cls, &head.msg) {
            noise.push((fp, group));
        } else {
            fresh.push((fp, group));
        }
    }
    (noise, fresh)
}

/// Markdown 表格单元：反斜杠与竖线转义，CR/LF 折叠为空格，防止错误文本破坏列/行。
fn markdown_cell(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '|' => out.push_str("\\|"),
            '\r' | '\n' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}

fn append_failure_layers(sb: &mut String, failures: &[&SweptRecord]) {
    let (noise_groups, fresh_groups) = partition_clusters(failures);
    let fresh_count: usize = fresh_groups.iter().map(|(_, g)| g.len()).sum();
    let noise_count: usize = noise_groups.iter().map(|(_, g)| g.len()).sum();
    sb.push_str(&format!(
        "- 失败分层: fresh 线索 {fresh_count} 条（{} 簇） / 已知噪声 {noise_count} 条（{} 簇，见下表）\n\n",
        fresh_groups.len(),
        noise_groups.len()
    ));
    let mut clusters: Vec<(String, Vec<SweptRecord>)> = fresh_groups;
    clusters.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));
    clusters.truncate(50);
    sb.push_str(&format!(
        "## 失败指纹 TOP（fresh 线索，{} 簇，按次数降序；指纹口径见 Ledger.fingerprint）\n\n",
        clusters.len()
    ));
    sb.push_str("| 次数 | 状态 | 异常类 | 函数 | 行 | pc | message(归一化) | 指纹 |\n");
    sb.push_str("|---|---|---|---|---|---|---|---|\n");
    for (fp, group) in &clusters {
        let head = &group[0];
        let msg = normalize_message(&head.msg);
        let msg_short: String = msg.chars().take(80).collect();
        let fp_short: String = fp.chars().take(12).collect();
        sb.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} |\n",
            group.len(),
            markdown_cell(&head.status),
            markdown_cell(&head.cls),
            markdown_cell(&head.fn_name),
            head.line,
            head.pc,
            markdown_cell(&msg_short),
            fp_short
        ));
    }
    if !noise_groups.is_empty() {
        let mut noise_sorted = noise_groups;
        noise_sorted.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));
        sb.push_str(&format!(
            "\n## 已知噪声（{} 簇，符合 NoisePolicy 模式的结构性失败；只累计，不占 TOP 榜位）\n\n",
            noise_sorted.len()
        ));
        sb.push_str("| 次数 | 状态 | 函数数 | message(归一化样例) |\n");
        sb.push_str("|---|---|---|---|\n");
        for (_, group) in &noise_sorted {
            let head = &group[0];
            let fn_count = {
                let mut names: Vec<&str> = group.iter().map(|r| r.fn_name.as_str()).collect();
                names.sort();
                names.dedup();
                names.len()
            };
            let msg = normalize_message(&head.msg);
            let msg_short: String = msg.chars().take(80).collect();
            sb.push_str(&format!(
                "| {} | {} | {} | {} |\n",
                group.len(),
                markdown_cell(&head.status),
                fn_count,
                markdown_cell(&msg_short)
            ));
        }
    }
}
