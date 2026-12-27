//! tests/parity_native.rs — `NativeSession`（Rust 内核直连）对 Kotlin golden
//! （`fixtures/kernel-golden/**`，经生产 `DisplayState` 回放）与脚本字面契约的两路对拍。
//!
//! 同输入（erbc 夹具 / 本地 `--erim` 夹具）逐项比对，任何差异按项输出：
//! `item | expected[label] | actual[label] | first_diff_index`。
//!
//! 覆盖：
//! - `kernel-m0` / `kernel-m0-big`：NativeSession vs Kotlin golden（golden 经 `DisplayState` 回放）。
//! - `fixtures/title_wait.erim`：NativeSession vs 脚本字面契约（该夹具是 Rust `ProgramBuilder`
//!   字节码，Kotlin 引擎不消费 `.erim`，故无 Kotlin golden 文件；契约侧显式标注为 script
//!   contract，不冒充 Kotlin golden）。
//! - 真实 `program.erbc` 整回合：`real_erbc_whole_turn_native_blocked_probe` 作为探针真实跑到
//!   当前阻塞点（Fault/等待/步数上限），打印 Native console chunk 流与阻塞原文；不伪造一致。
//!   解除阻塞后应升级为完整对拍（参照 `m0_*` 与
//!   `fixtures/kernel-golden/real-turn/title-newgame-firstscreen/` ScriptPump golden）。
//!
//! 口径说明（与 `tests/parity.rs` 既有归一化一致）：
//! - 原始 `generation` 是生产 `DisplayState` 的内部变更计数（每个可见变更 bump 一次；
//!   两端回放与 NativeSession 共用同一累加器），跨路只比「归一化 generation=1」的快照/帧，
//!   原始值单独打印供报告记录。
//! - `pending_present`/`presented_generation` 按 `needs_present()` 语义归一化后再比。
//! - golden 只有 `events.jsonl`/`state.json`，无 host 事件、无可执行步数、无 console_seq；
//!   这些项对 golden 记 N/A（不计入 checks，单独报 skipped）。
//! - `state.json` 的 `rng_state_hex`/`pc` 是占位（空/0）；`return_int`/`call_depth` 实比。

use std::fs;
use std::path::{Path, PathBuf};

use rusera_desktop::{
    apply_console_chunks, ConsoleChunkView, ConsoleFrameComposer, DisplaySnapshot, DisplayState,
    NativeSession, SessionEvent,
};
use rusera_present::{
    ComposerConfig, DirtyLine, DirtyRegion, LineLayout, ScrollState, StyleRun, WaitState,
};
use rusera_vm_session::SessionState;

type Chunk = (u64, bool, Vec<u16>);

fn fixtures_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

// ─────────────────────────── 序列化/解析（既有 parity 口径）───────────────────────────

fn chunks_of_views(views: &[ConsoleChunkView]) -> Vec<Chunk> {
    views
        .iter()
        .map(|c| (c.seq, c.newline, c.units.clone()))
        .collect()
}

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

fn state_jsonl(return_int: Option<i64>, call_depth: Option<usize>) -> String {
    format!(
        "{{\"return_int\":{},\"rng_state_hex\":\"\",\"pc\":0,\"call_depth\":{}}}\n",
        return_int.unwrap_or(0),
        call_depth.unwrap_or(0)
    )
}

fn json_int(text: &str, key: &str) -> Option<i64> {
    let needle = format!("\"{key}\":");
    let start = text.find(&needle)? + needle.len();
    let rest = &text[start..];
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '-'))
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

fn parse_golden_chunks(text: &str) -> Vec<Chunk> {
    let mut out = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let seq = json_int(line, "seq").expect("golden event seq") as u64;
        if line.contains("\"kind\":\"newline\"") {
            out.push((seq, true, Vec::new()));
        } else if line.contains("\"kind\":\"print\"") {
            let needle = "\"utf16le_hex\":\"";
            let start = line.find(needle).expect("golden utf16le_hex key") + needle.len();
            let end = line[start..].find('"').expect("golden utf16le_hex end") + start;
            let hex = &line[start..end];
            assert!(
                hex.len() % 4 == 0,
                "golden utf16le_hex length {}",
                hex.len()
            );
            let mut units = Vec::with_capacity(hex.len() / 4);
            for i in (0..hex.len()).step_by(4) {
                let swapped = u16::from_str_radix(&hex[i..i + 4], 16).expect("golden hex unit");
                units.push(swapped.swap_bytes());
            }
            out.push((seq, false, units));
        } else {
            panic!("unknown golden event line: {line}");
        }
    }
    out
}

// ─────────────────────────── 快照/帧归一双化 ───────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AckView {
    pending_consistent: bool,
    needs_before: bool,
    needs_after: bool,
    generation_bumped: bool,
    presented_visible_after: bool,
}

fn ack_from(before: &DisplaySnapshot, after: &DisplaySnapshot, acked_generation: u64) -> AckView {
    AckView {
        pending_consistent: before.pending_present == before.needs_present()
            && after.pending_present == after.needs_present(),
        needs_before: before.needs_present(),
        needs_after: after.needs_present(),
        generation_bumped: after.generation != before.generation,
        presented_visible_after: after.presented_generation >= acked_generation
            && after.presented_generation == after.generation,
    }
}

fn normalize_snapshot(snapshot: &DisplaySnapshot) -> DisplaySnapshot {
    let needs = snapshot.needs_present();
    let mut snap = snapshot.clone();
    snap.generation = 1;
    snap.now_ms = 0;
    snap.pending_present = needs;
    snap.presented_generation = if needs { 0 } else { 1 };
    snap
}

#[derive(Debug)]
struct FrameView {
    generation: u64,
    bytes: Vec<u8>,
    hash: u64,
    dirty: Vec<DirtyLine>,
    dirty_regions: Vec<DirtyRegion>,
    lines: Vec<LineLayout>,
    scroll_top: usize,
    text_runs: usize,
    now_ms: u64,
    cursor_visible: bool,
    stats: (u32, u32, u32, u32),
}

fn compose_frame(snapshot: &DisplaySnapshot) -> FrameView {
    let mut snap = snapshot.clone();
    snap.generation = 1;
    snap.now_ms = 0;
    snap.pending_present = false;
    snap.presented_generation = 0;
    let mut composer = ConsoleFrameComposer::new(ComposerConfig::new(640, 360));
    let frame = composer.compose(&snap);
    let hash = frame.content_hash();
    FrameView {
        generation: frame.generation,
        bytes: frame.bytes.clone(),
        hash,
        dirty: frame.dirty.clone(),
        dirty_regions: frame.dirty_regions.clone(),
        lines: frame.lines.clone(),
        scroll_top: frame.scroll_top,
        text_runs: frame.text_runs,
        now_ms: frame.now_ms,
        cursor_visible: frame.cursor_visible,
        stats: (frame.rects, frame.quads, frame.uploads, frame.style_count),
    }
}

// ─────────────────────────── Side 视图 ───────────────────────────

#[derive(Debug)]
struct Side {
    label: String,
    chunks: Vec<Chunk>,
    events_jsonl: String,
    state_jsonl: String,
    return_int: Option<i64>,
    call_depth: Option<usize>,
    executed_total: Option<u64>,
    console_seq: Option<u64>,
    wait_state: WaitState,
    snapshot: DisplaySnapshot,
    raw_generation: u64,
    frame: FrameView,
    host_events: Option<Vec<SessionEvent>>,
    ack: AckView,
}

#[allow(clippy::too_many_arguments)]
fn build_side(
    label: &str,
    chunks: &[Chunk],
    host_events: Option<Vec<SessionEvent>>,
    return_int: Option<i64>,
    call_depth: Option<usize>,
    executed_total: Option<u64>,
    console_seq: Option<u64>,
    wait_state: WaitState,
    snapshot: DisplaySnapshot,
    ack: AckView,
) -> Side {
    let frame = compose_frame(&snapshot);
    Side {
        label: label.to_string(),
        chunks: chunks.to_vec(),
        events_jsonl: render_events(chunks),
        state_jsonl: state_jsonl(return_int, call_depth),
        return_int,
        call_depth,
        executed_total,
        console_seq,
        wait_state,
        raw_generation: snapshot.generation,
        snapshot: normalize_snapshot(&snapshot),
        frame,
        host_events,
        ack,
    }
}

// ─────────────────────────── 驱动器 ───────────────────────────

fn native_run_erbc(label: &str, dir: &Path, entry: &str, budget: u64) -> (Side, u32) {
    let mut s = NativeSession::new();
    s.set_budget(budget);
    s.load_dir_with_entry(dir, Some(entry))
        .expect("native load_dir_with_entry");
    let mut periods = 0u32;
    loop {
        match s.state().expect("native loaded") {
            SessionState::Finished => break,
            SessionState::Fault => panic!("native fault: {:?}", s.fault()),
            SessionState::WaitInput => {
                panic!(
                    "unexpected WAIT_INPUT in native erbc run {label}: {:?}",
                    s.lines()
                )
            }
            _ => {}
        }
        periods += 1;
        assert!(periods < 2_000_000, "native livelock in {label}");
        s.tick(0).expect("native tick");
    }
    let side = finish_native_side(label, &mut s);
    (side, periods)
}

fn finish_native_side(label: &str, s: &mut NativeSession) -> Side {
    let chunks = chunks_of_views(s.console_chunks());
    let host_events = s.take_events();
    let before = s.snapshot();
    let gen = s.generation();
    s.mark_presented(gen);
    let after = s.snapshot();
    let ack = ack_from(&before, &after, gen);
    build_side(
        label,
        &chunks,
        Some(host_events),
        s.finished_value(),
        s.call_depth(),
        Some(s.total_executed()),
        Some(s.console_seq()),
        s.wait_state(),
        before,
        ack,
    )
}

fn golden_side(label: &str, golden_dir: &Path) -> Side {
    let raw_events =
        fs::read_to_string(golden_dir.join("events.jsonl")).expect("golden events.jsonl");
    let raw_state = fs::read_to_string(golden_dir.join("state.json")).expect("golden state.json");
    let chunks = parse_golden_chunks(&raw_events);
    let return_int = json_int(&raw_state, "return_int").expect("golden return_int");
    let call_depth = json_int(&raw_state, "call_depth").expect("golden call_depth") as usize;

    let mut state = DisplayState::new();
    let views: Vec<ConsoleChunkView> = chunks
        .iter()
        .map(|(seq, newline, units)| ConsoleChunkView {
            seq: *seq,
            newline: *newline,
            units: units.clone(),
            fore: 0,
            back: 0,
            alignment: 0,
        })
        .collect();
    let changed = apply_console_chunks(&mut state, &views);
    if !chunks.is_empty() {
        assert!(changed, "golden chunks must change the console model");
    }
    assert!(
        state.set_wait_state(WaitState::Returned),
        "golden final wait state is Returned"
    );
    let before = state.snapshot_owned();
    let gen = state.snapshot().generation;
    assert!(
        gen >= 1,
        "golden replay must advance the shared accumulator"
    );
    assert!(state.mark_presented(gen));
    let after = state.snapshot_owned();
    let ack = ack_from(&before, &after, gen);
    build_side(
        label,
        &chunks,
        None,
        Some(return_int),
        Some(call_depth),
        None,
        None,
        state.snapshot().console.wait_state,
        before,
        ack,
    )
}

/// erim 脚本契约期望侧（`title_wait.erim` 是 Rust 侧 `ProgramBuilder` 夹具，Kotlin 引擎不消费
/// `.erim`，故此处契约侧 = 脚本字面契约，不是 Kotlin golden）：把期望 console 块经
/// 生产 `DisplayState` 回放成 `Side`，供两路逐项比对。
fn contract_side(
    label: &str,
    chunks: &[Chunk],
    return_int: Option<i64>,
    call_depth: Option<usize>,
    wait: WaitState,
) -> Side {
    let mut state = DisplayState::new();
    let views: Vec<ConsoleChunkView> = chunks
        .iter()
        .map(|(seq, newline, units)| ConsoleChunkView {
            seq: *seq,
            newline: *newline,
            units: units.clone(),
            fore: 0,
            back: 0,
            alignment: 0,
        })
        .collect();
    let changed = apply_console_chunks(&mut state, &views);
    if !chunks.is_empty() {
        assert!(changed, "contract chunks must change the console model");
    }
    assert!(state.set_wait_state(wait));
    let before = state.snapshot_owned();
    let gen = state.snapshot().generation;
    assert!(
        gen >= 1,
        "contract replay must advance the shared accumulator"
    );
    assert!(state.mark_presented(gen));
    let after = state.snapshot_owned();
    let ack = ack_from(&before, &after, gen);
    build_side(
        label,
        chunks,
        None,
        return_int,
        call_depth,
        None,
        None,
        state.snapshot().console.wait_state,
        before,
        ack,
    )
}

fn native_erim_phases(bytes: &[u8]) -> (Side, Side) {
    let mut s = NativeSession::new();
    s.set_budget(1_000_000);
    s.load_flat_bytes(bytes)
        .expect("native load_flat_bytes(erim)");
    assert_eq!(
        s.state(),
        Some(SessionState::WaitInput),
        "native erim phase1 state"
    );
    let phase1 = finish_native_side("NativeSession[phase1]", &mut s);
    s.submit_line("7");
    s.tick(0).expect("native tick after submit_line");
    assert_eq!(
        s.state(),
        Some(SessionState::Finished),
        "native erim phase2 state"
    );
    let phase2 = finish_native_side("NativeSession[phase2]", &mut s);
    (phase1, phase2)
}

// ─────────────────────────── 逐项比对 + 差异输出 ───────────────────────────

fn host_canon(events: &[SessionEvent]) -> Vec<String> {
    // 归一化：`Present` 是宿主重绘提示 `(generation, urgent)`；generation 是各侧内部计数
    // （原始值由 Side 另报），且连续多次 `Present`（中间无 ConsoleUpdated / InputRequested 等
    // 语义事件）在语义上是同一批「重绘 + 是否紧急」提示，合并为一次，urgent 取 OR。
    // 其余事件逐条原样保序，不做合并。驱动在等待 / 步进相位连续重绘时会产生多次非紧急
    // Present，正是该规则覆盖的瞬态重绘；原始事件条数在用例输出里另报。
    let mut out = Vec::with_capacity(events.len());
    let mut i = 0usize;
    while i < events.len() {
        if let SessionEvent::Present { urgent, .. } = &events[i] {
            let mut merged_urgent = *urgent;
            let mut j = i + 1;
            while let Some(SessionEvent::Present { urgent: u2, .. }) = events.get(j) {
                merged_urgent |= *u2;
                j += 1;
            }
            out.push(format!("Present(gen_norm=1,urgent={merged_urgent})"));
            i = j;
            continue;
        }
        let e = match &events[i] {
            SessionEvent::ConsoleUpdated { seq } => format!("ConsoleUpdated(seq={seq})"),
            SessionEvent::Present { .. } => unreachable!("handled above"),
            SessionEvent::InputRequested { kind } => format!("InputRequested({kind:?})"),
            SessionEvent::AwaitingTime { until_ms } => format!("AwaitingTime(until_ms={until_ms})"),
            SessionEvent::ScriptFinished { has_value, int } => {
                format!("ScriptFinished(has_value={has_value},int={int})")
            }
            SessionEvent::Log { message } => format!("Log({message:?})"),
        };
        out.push(e);
        i += 1;
    }
    out
}

fn styles_of(side: &Side) -> Vec<Vec<StyleRun>> {
    side.snapshot
        .console
        .lines
        .iter()
        .map(|l| l.style_runs.clone())
        .collect()
}

fn text_lines(snapshot: &DisplaySnapshot) -> Vec<String> {
    snapshot
        .console
        .lines
        .iter()
        .map(|l| String::from_utf16_lossy(&l.units))
        .collect()
}

#[derive(Debug)]
struct Diff {
    item: &'static str,
    expected_label: String,
    actual_label: String,
    expected: String,
    actual: String,
    first_index: Option<usize>,
}

fn truncate(s: &str) -> String {
    const MAX: usize = 260;
    if s.chars().count() <= MAX {
        s.to_string()
    } else {
        let t: String = s.chars().take(MAX).collect();
        format!("{t}…")
    }
}

struct Comparer {
    tag: String,
    checks: u32,
    skipped: u32,
    diffs: Vec<Diff>,
}

impl Comparer {
    fn new(tag: impl Into<String>) -> Self {
        Self {
            tag: tag.into(),
            checks: 0,
            skipped: 0,
            diffs: Vec::new(),
        }
    }

    fn skip(&mut self, n: u32) {
        self.skipped += n;
    }

    fn item<T: PartialEq + std::fmt::Debug>(
        &mut self,
        item: &'static str,
        expected_label: &str,
        expected: &T,
        actual_label: &str,
        actual: &T,
    ) {
        self.checks += 1;
        if expected != actual {
            self.diffs.push(Diff {
                item,
                expected_label: expected_label.to_string(),
                actual_label: actual_label.to_string(),
                expected: truncate(&format!("{expected:?}")),
                actual: truncate(&format!("{actual:?}")),
                first_index: None,
            });
        }
    }

    fn seq<T: PartialEq + std::fmt::Debug>(
        &mut self,
        item: &'static str,
        expected_label: &str,
        expected: &[T],
        actual_label: &str,
        actual: &[T],
    ) {
        self.checks += 1;
        if expected != actual {
            let n = expected.len().min(actual.len());
            let idx = (0..n).find(|&i| expected[i] != actual[i]).unwrap_or(n);
            let exp = expected
                .get(idx)
                .map(|v| truncate(&format!("{v:?}")))
                .unwrap_or_else(|| format!("<end; len={}>", expected.len()));
            let act = actual
                .get(idx)
                .map(|v| truncate(&format!("{v:?}")))
                .unwrap_or_else(|| format!("<end; len={}>", actual.len()));
            self.diffs.push(Diff {
                item,
                expected_label: expected_label.to_string(),
                actual_label: actual_label.to_string(),
                expected: format!("{exp} (len={})", expected.len()),
                actual: format!("{act} (len={})", actual.len()),
                first_index: Some(idx),
            });
        }
    }

    fn bytes(
        &mut self,
        item: &'static str,
        expected_label: &str,
        expected: &[u8],
        actual_label: &str,
        actual: &[u8],
    ) {
        self.checks += 1;
        if expected != actual {
            let n = expected.len().min(actual.len());
            let idx = (0..n).find(|&i| expected[i] != actual[i]).unwrap_or(n);
            let exp = expected
                .get(idx)
                .map(|b| format!("0x{b:02x}"))
                .unwrap_or_else(|| "<end>".to_string());
            let act = actual
                .get(idx)
                .map(|b| format!("0x{b:02x}"))
                .unwrap_or_else(|| "<end>".to_string());
            self.diffs.push(Diff {
                item,
                expected_label: expected_label.to_string(),
                actual_label: actual_label.to_string(),
                expected: format!("{exp} (len={})", expected.len()),
                actual: format!("{act} (len={})", actual.len()),
                first_index: Some(idx),
            });
        }
    }

    fn finish(self, context: &str) -> (u32, u32) {
        if self.diffs.is_empty() {
            return (self.checks, self.skipped);
        }
        let mut msg = format!(
            "[{}] {context}: {} diff(s) / {} checks ({} N/A skipped)\n",
            self.tag,
            self.diffs.len(),
            self.checks,
            self.skipped
        );
        for d in &self.diffs {
            msg.push_str(&format!(
                "- item={} | expected[{}]={} | actual[{}]={} | first_diff_index={}\n",
                d.item,
                d.expected_label,
                d.expected,
                d.actual_label,
                d.actual,
                d.first_index
                    .map(|i| i.to_string())
                    .unwrap_or_else(|| "n/a".to_string())
            ));
        }
        panic!("{msg}");
    }
}

/// 剥掉宿主侧专属字段（输入请求 / 按钮表 / 滚动态 / gfx 缓冲），把快照归一到
/// golden/contract 回放侧快照形态：回放只投影控制台正文/光标/样式，宿主专属字段不建模，
/// 把「未接线字段」误报成对拍漂移。
fn strip_host_only_fields(snap: &DisplaySnapshot) -> DisplaySnapshot {
    let mut out = snap.clone();
    out.console.input = None;
    out.console.buttons.clear();
    out.console.scroll_state = ScrollState::default();
    out.gfx.clear();
    out
}

fn compare_sides(c: &mut Comparer, expected_label: &str, e: &Side, actual_label: &str, a: &Side) {
    c.seq(
        "events.kernel",
        expected_label,
        &e.chunks,
        actual_label,
        &a.chunks,
    );
    match (&e.host_events, &a.host_events) {
        (Some(eh), Some(ah)) => {
            let ec = host_canon(eh);
            let ac = host_canon(ah);
            c.seq("events.host", expected_label, &ec, actual_label, &ac);
        }
        _ => c.skip(1),
    }
    c.item(
        "state.return_int",
        expected_label,
        &e.return_int,
        actual_label,
        &a.return_int,
    );
    match (e.call_depth, a.call_depth) {
        (Some(ed), Some(ad)) => {
            c.item("state.call_depth", expected_label, &ed, actual_label, &ad);
        }
        _ => c.skip(1),
    }
    match (e.executed_total, a.executed_total) {
        (Some(et), Some(at)) => {
            c.item(
                "state.executed_total",
                expected_label,
                &et,
                actual_label,
                &at,
            );
        }
        _ => c.skip(1),
    }
    match (e.console_seq, a.console_seq) {
        (Some(es), Some(as_)) => {
            c.item("state.console_seq", expected_label, &es, actual_label, &as_);
        }
        _ => c.skip(1),
    }
    c.item(
        "state.wait_state",
        expected_label,
        &e.wait_state,
        actual_label,
        &a.wait_state,
    );
    c.item("state.ack", expected_label, &e.ack, actual_label, &a.ack);

    c.seq(
        "console.lines",
        expected_label,
        &e.snapshot.console.lines,
        actual_label,
        &a.snapshot.console.lines,
    );
    c.item(
        "console.cursor",
        expected_label,
        &e.snapshot.console.cursor,
        actual_label,
        &a.snapshot.console.cursor,
    );
    let es = styles_of(e);
    let as_ = styles_of(a);
    c.seq("console.styles", expected_label, &es, actual_label, &as_);
    // 宿主侧字段（输入请求 / 按钮表 / 滚动态 / gfx 缓冲）在 golden/contract 回放侧不建模，
    // 快照比对前两侧统一剥除，避免把未接线字段当成对拍漂移（与 host_events N/A 同口径）。
    let es = strip_host_only_fields(&e.snapshot);
    let as_ = strip_host_only_fields(&a.snapshot);
    c.item(
        "snapshot.normalized",
        expected_label,
        &es,
        actual_label,
        &as_,
    );

    c.item(
        "frame.generation",
        expected_label,
        &e.frame.generation,
        actual_label,
        &a.frame.generation,
    );
    c.item(
        "frame.hash",
        expected_label,
        &e.frame.hash,
        actual_label,
        &a.frame.hash,
    );
    c.bytes(
        "frame.bytes",
        expected_label,
        &e.frame.bytes,
        actual_label,
        &a.frame.bytes,
    );
    c.seq(
        "frame.dirty",
        expected_label,
        &e.frame.dirty,
        actual_label,
        &a.frame.dirty,
    );
    c.seq(
        "frame.dirty_regions",
        expected_label,
        &e.frame.dirty_regions,
        actual_label,
        &a.frame.dirty_regions,
    );
    c.seq(
        "frame.lines",
        expected_label,
        &e.frame.lines,
        actual_label,
        &a.frame.lines,
    );
    c.item(
        "frame.text_runs",
        expected_label,
        &e.frame.text_runs,
        actual_label,
        &a.frame.text_runs,
    );
    c.item(
        "frame.layout_stats",
        expected_label,
        &(
            e.frame.scroll_top,
            e.frame.now_ms,
            e.frame.cursor_visible,
            e.frame.stats,
        ),
        actual_label,
        &(
            a.frame.scroll_top,
            a.frame.now_ms,
            a.frame.cursor_visible,
            a.frame.stats,
        ),
    );
}

fn compare_golden_files(c: &mut Comparer, side: &Side, golden_dir: &Path) {
    let raw_events =
        fs::read_to_string(golden_dir.join("events.jsonl")).expect("golden events.jsonl");
    let raw_state = fs::read_to_string(golden_dir.join("state.json")).expect("golden state.json");
    c.bytes(
        "events.golden-bytes",
        side.label.as_str(),
        side.events_jsonl.as_bytes(),
        "Kotlin golden",
        raw_events.as_bytes(),
    );
    c.bytes(
        "state.golden-bytes",
        side.label.as_str(),
        side.state_jsonl.as_bytes(),
        "Kotlin golden",
        raw_state.as_bytes(),
    );
}

// ─────────────────────────── 用例 ───────────────────────────

#[test]
fn m0_native_matches_kotlin_golden() {
    let dir = fixtures_root().join("kernel-m0/erbc-out");
    let golden_dir = fixtures_root().join("kernel-golden/m0");
    let budget = 1_000_000_000u64;

    let (native, native_periods) = native_run_erbc("NativeSession", &dir, "MAIN", budget);
    let golden = golden_side("Kotlin golden (model replay)", &golden_dir);

    assert_eq!(native.return_int, Some(40), "m0 return_int");
    assert_eq!(
        text_lines(&native.snapshot),
        vec!["m0-flow", "6", "sum=18", "high", "tail=40:\"done\"", ""],
        "m0 console lines"
    );
    assert_eq!(native.wait_state, WaitState::Returned);
    assert_eq!(native.call_depth, Some(0));

    let mut c = Comparer::new("m0");
    compare_sides(&mut c, &golden.label, &golden, &native.label, &native);
    compare_golden_files(&mut c, &native, &golden_dir);
    let (checks, skipped) = c.finish("m0 Native vs Kotlin golden");

    println!(
        "[parity-native] m0 single-slice: checks={checks} diffs=0 skipped={skipped} \
         periods(native)={native_periods} \
         raw_generation(native/golden)={}/{} \
         return_int=40 frame_hash=0x{:016x} frame_bytes={} dirty={} dirty_regions={} \
         executed_total={:?} console_seq={:?}",
        native.raw_generation,
        golden.raw_generation,
        native.frame.hash,
        native.frame.bytes.len(),
        native.frame.dirty.len(),
        native.frame.dirty_regions.len(),
        native.executed_total,
        native.console_seq
    );
}

#[test]
fn m0_chunked_budget_native_matches_kotlin_golden() {
    let dir = fixtures_root().join("kernel-m0/erbc-out");
    let golden_dir = fixtures_root().join("kernel-golden/m0");
    let budget = 7u64;

    let (native, native_periods) = native_run_erbc("NativeSession", &dir, "MAIN", budget);
    let golden = golden_side("Kotlin golden (model replay)", &golden_dir);

    assert_eq!(native.return_int, Some(40), "m0 chunked return_int");
    assert_eq!(
        text_lines(&native.snapshot),
        vec!["m0-flow", "6", "sum=18", "high", "tail=40:\"done\"", ""],
        "m0 chunked console lines"
    );
    assert!(
        numeric_gt_zero(native.executed_total),
        "native executed_total"
    );

    let mut c = Comparer::new("m0-chunked");
    compare_sides(&mut c, &golden.label, &golden, &native.label, &native);
    compare_golden_files(&mut c, &native, &golden_dir);
    let (checks, skipped) = c.finish("m0 chunked (budget=7) Native vs Kotlin golden");

    println!(
        "[parity-native] m0 chunked(budget={budget}): checks={checks} diffs=0 skipped={skipped} \
         periods(native)={native_periods} \
         raw_generation(native/golden)={}/{} \
         return_int=40 frame_hash=0x{:016x} frame_bytes={} dirty={} dirty_regions={} \
         executed_total={:?} console_seq={:?}",
        native.raw_generation,
        golden.raw_generation,
        native.frame.hash,
        native.frame.bytes.len(),
        native.frame.dirty.len(),
        native.frame.dirty_regions.len(),
        native.executed_total,
        native.console_seq
    );
}

fn numeric_gt_zero(v: Option<u64>) -> bool {
    v.map(|x| x > 0).unwrap_or(false)
}

#[test]
fn m0_big_native_matches_kotlin_golden() {
    let dir = fixtures_root().join("kernel-m0/erbc-out-big");
    let golden_dir = fixtures_root().join("kernel-golden/m0-big");
    let budget = 1_000_000_000u64;

    let (native, native_periods) = native_run_erbc("NativeSession", &dir, "MAIN", budget);
    let golden = golden_side("Kotlin golden (model replay)", &golden_dir);

    assert_eq!(native.return_int, Some(285), "m0-big return_int");
    assert_eq!(native.wait_state, WaitState::Returned);
    assert!(!native.frame.bytes.is_empty(), "m0-big frame bytes");
    assert_ne!(native.frame.hash, 0, "m0-big frame hash");

    let mut c = Comparer::new("m0-big");
    compare_sides(&mut c, &golden.label, &golden, &native.label, &native);
    compare_golden_files(&mut c, &native, &golden_dir);
    let (checks, skipped) = c.finish("m0-big Native vs Kotlin golden");

    println!(
        "[parity-native] m0-big single-slice: checks={checks} diffs=0 skipped={skipped} \
         periods(native)={native_periods} \
         raw_generation(native/golden)={}/{} \
         return_int=285 lines={} frame_hash=0x{:016x} frame_bytes={} dirty={} dirty_regions={} \
         text_runs={} executed_total={:?} console_seq={:?}",
        native.raw_generation,
        golden.raw_generation,
        native.snapshot.console.lines.len(),
        native.frame.hash,
        native.frame.bytes.len(),
        native.frame.dirty.len(),
        native.frame.dirty_regions.len(),
        native.frame.text_runs,
        native.executed_total,
        native.console_seq
    );
}

#[test]
fn erim_title_wait_native_matches_script_contract() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/title_wait.erim");
    let bytes = fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));

    let (n1, n2) = native_erim_phases(&bytes);

    assert_eq!(n1.wait_state, WaitState::AwaitingInput);
    assert_eq!(n1.return_int, None);
    assert_eq!(text_lines(&n1.snapshot), vec!["hello-title", ""]);
    assert_eq!(n2.wait_state, WaitState::Returned);
    assert_eq!(n2.return_int, Some(7));
    assert_eq!(n1.chunks.len(), 2, "phase1 chunks: print + newline");
    assert_eq!(
        n2.chunks.len(),
        4,
        "phase2 cumulative chunks: phase1 print+newline, phase2 echo 7 + newline"
    );
    // title_wait.erim 是 Rust 侧夹具（Kotlin 引擎不消费 .erim），无 Kotlin golden 文件；
    // 用脚本字面契约（PRINT "hello-title"+newline → WAIT_INPUT → RETURN 7）构造期望侧。
    // phase1：PRINT "hello-title" + newline（seq 0/1）。
    let expected_chunks_phase1: Vec<Chunk> = vec![
        (0, false, "hello-title".encode_utf16().collect()),
        (1, true, Vec::new()),
    ];
    // phase2：AnyKey 带文本确认回显交付原文 "7"（C# EmueraConsole.cs:1280 / Kotlin
    // QueueInputSink.kt:1527 echoTextFor），Text + Newline 两条（seq 2/3）。
    let expected_chunks_phase2: Vec<Chunk> = vec![
        (0, false, "hello-title".encode_utf16().collect()),
        (1, true, Vec::new()),
        (2, false, "7".encode_utf16().collect()),
        (3, true, Vec::new()),
    ];
    let c1 = contract_side(
        "erim script contract[phase1]",
        &expected_chunks_phase1,
        None,
        None,
        WaitState::AwaitingInput,
    );
    let c2 = contract_side(
        "erim script contract[phase2]",
        &expected_chunks_phase2,
        Some(7),
        Some(0),
        WaitState::Returned,
    );

    let mut c = Comparer::new("erim-title-wait");
    compare_sides(&mut c, &c1.label, &c1, &n1.label, &n1);
    compare_sides(&mut c, &c2.label, &c2, &n2.label, &n2);
    let (checks, skipped) = c.finish("erim title_wait phase1+phase2 Native vs script contract");

    println!(
        "[parity-native] erim title_wait (2 phases, Kotlin golden N/A, script-contract): checks={checks} diffs=0 skipped={skipped} \
         raw_generation(native p1/p2)={}/{} \
         raw_host_events(native p1/p2)={:?}/{:?} \
         call_depth(native p1/p2)={:?}/{:?} \
         return_int(p1)=None return_int(p2)=Some(7) lines=[\"hello-title\",\"\"] \
         frame_hash=0x{:016x} frame_bytes={} dirty={} dirty_regions={} \
         executed_total(p2)={:?} console_seq(p2)={:?}",
        n1.raw_generation,
        n2.raw_generation,
        n1.host_events.as_ref().map(Vec::len),
        n2.host_events.as_ref().map(Vec::len),
        n1.call_depth,
        n2.call_depth,
        n2.frame.hash,
        n2.frame.bytes.len(),
        n2.frame.dirty.len(),
        n2.frame.dirty_regions.len(),
        n2.executed_total,
        n2.console_seq
    );
}

/// 真实 erbc 整回合探针。
///
/// 现状：真实 `program.erbc` 整回合尚未跑通（历史阻塞：加载期 eager 降级硬 gap、
/// 运行期未映射调用如 `@Map紹介_0`）。本用例**不伪造一致通过**：用真实 erbc 驱动
/// NativeSession 到当前阻塞点（Fault / 等待 / 步数上限），打印 console chunk 流与阻塞原文，
/// 作为解阻的回归基线。解除阻塞后应升级为完整对拍：用
/// `fixtures/kernel-golden/real-turn/title-newgame-firstscreen/`
/// （desktop ScriptPump 整回合 golden：33 屏 / 19,221 events / 13 脚本输入，
/// schema `kernel-oracle-real-turn/v1`；按脚本 13 次输入驱动并按 events.jsonl 的
/// step/line 归一后比对）。
///
/// 环境：`RUSERA_REAL_ERBC_DIR` 覆盖默认真实 erbc 目录；四件套缺失时用例跳过（与
/// `gfx_resources.rs` 共享根缺省口径一致），不把缺环境计成红。
#[test]
fn real_erbc_whole_turn_native_blocked_probe() {
    let default_dir =
        r"D:\work\workspace-android\workspace-android\tools\erbcc\build\erbc-out\erbc.v1";
    let dir = PathBuf::from(
        std::env::var("RUSERA_REAL_ERBC_DIR").unwrap_or_else(|_| default_dir.to_string()),
    );
    if !dir.join("program.erbc").is_file() {
        eprintln!(
            "[parity-native-real] SKIP: real erbc four-piece missing under {} \
             (set RUSERA_REAL_ERBC_DIR)",
            dir.display()
        );
        return;
    }

    let budget = 5_000_000u64;
    let max_periods = 50_000u32;
    let max_waits = 64u32;

    // 真实游戏根（FsGlobalSave 落盘根：`<root>/sav/global.sav` 或 `<root>/global.sav`）。
    // 缺省指向 真实资产；可用 RUSERA_REAL_GAME_ROOT 覆盖（例如指向隔离副本，避免写共享资产）。
    let default_game_root = r"D:\work\tmp\game-root-w12";
    let game_root = PathBuf::from(
        std::env::var("RUSERA_REAL_GAME_ROOT").unwrap_or_else(|_| default_game_root.to_string()),
    );

    let native = probe_native_real(&dir, &game_root, budget, max_periods, max_waits);

    println!("[parity-native-real] erbc={}", dir.display());
    println!(
        "[parity-native-real] game_root={} (RUSERA_REAL_GAME_ROOT override; FsGlobalSave real FS)",
        game_root.display()
    );
    println!(
        "[parity-native-real] native: load_ok={} load_error={:?} state={} fault={:?} periods={} \
         executed={} chunks={} lines={} host_events={} waits={} wait_state={} save_path={:?}",
        native.load_ok,
        native.load_error,
        native.final_state,
        native.fault,
        native.periods,
        native.executed,
        native.chunks.len(),
        native.lines.len(),
        native.events,
        native.waits,
        native.wait_state,
        native.save_path
    );
    for line in native
        .lines
        .iter()
        .rev()
        .take(12)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        println!("[parity-native-real] native tail| {line}");
    }

    // 探针断言：真实执行必须在预算内终止（无 livelock），且装载成功时留下
    // fault / 等待 / 完成之一的可观测形态；不断言与 golden 相等（当前内核未通，不伪造通过）。
    assert!(
        native.periods < max_periods,
        "native probe hit period cap (possible livelock): state={} fault={:?}",
        native.final_state,
        native.fault
    );
    if native.load_ok {
        assert!(
            native.fault.is_some() || native.waits > 0 || native.final_state == "Finished",
            "native loaded but neither fault/wait/finished: state={} fault={:?}",
            native.final_state,
            native.fault
        );
    }
}

/// 真实 erbc 探针采集结果（Native 驱动）。
#[derive(Default, Debug)]
struct RealProbe {
    load_ok: bool,
    load_error: Option<String>,
    final_state: String,
    fault: Option<String>,
    periods: u32,
    executed: u64,
    chunks: Vec<Chunk>,
    lines: Vec<String>,
    events: usize,
    waits: u32,
    wait_state: String,
    /// 实际安装的 FsGlobalSave 落盘路径（`None` = 未解析到游戏根、未装钩子）。
    save_path: Option<String>,
}

/// NativeSession 真实驱动：WaitInput 时给中性输入（AnyKey 空行，其余 "0"，同 realturn driver），
/// 直到 Fault/Finished/等待上限/步数上限；不 panic，错误锁存进 `fault`。
fn probe_native_real(
    dir: &Path,
    game_root: &Path,
    budget: u64,
    max_periods: u32,
    max_waits: u32,
) -> RealProbe {
    let mut s = NativeSession::new();
    s.set_budget(budget);
    let mut probe = RealProbe::default();
    if let Err(e) = s.load_dir_with_entry_and_root(dir, None, Some(game_root)) {
        probe.load_error = Some(e.to_string());
        probe.final_state = "LoadFailed".to_string();
        return probe;
    }
    probe.load_ok = true;
    probe.save_path = s.global_save_path().map(|p| p.display().to_string());
    let mut periods = 0u32;
    let mut waits = 0u32;
    while periods < max_periods {
        periods += 1;
        let state = s.state();
        probe.final_state = format!("{state:?}");
        match state {
            Some(SessionState::Finished) => break,
            Some(SessionState::Fault) => {
                probe.fault = s.fault();
                break;
            }
            Some(SessionState::WaitInput) => {
                waits += 1;
                probe.wait_state = s.wait_spec_name().to_string();
                if waits > max_waits {
                    probe.fault = Some(format!("probe wait cap {max_waits} reached"));
                    break;
                }
                if s.wait_spec_name() == "any_key" {
                    s.submit_line("");
                } else {
                    s.submit_line("0");
                }
                if let Err(e) = s.tick(0) {
                    probe.fault = Some(e.to_string());
                    break;
                }
            }
            _ => {
                if let Err(e) = s.tick(0) {
                    probe.fault = Some(e.to_string());
                    break;
                }
            }
        }
    }
    probe.periods = periods;
    probe.waits = waits;
    probe.executed = s.total_executed();
    probe.chunks = chunks_of_views(s.console_chunks());
    probe.lines = text_lines(&s.snapshot());
    probe.events = s.take_events().len();
    if probe.wait_state.is_empty() {
        probe.wait_state = format!("{:?}", s.wait_state());
    }
    probe
}
