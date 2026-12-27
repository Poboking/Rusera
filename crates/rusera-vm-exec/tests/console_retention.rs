//! L33-P2-7 回归：真实 VM 长会话控制台窗口有界、尾窗/逻辑行与无界基线一致、
//! 慢客户端降级全屏后恢复增量、等待/回显/CLEARLINE 下 Console 预算守恒。
#![forbid(unsafe_code)]

use std::mem::size_of;

use rusera_vm_exec::{
    Awaiting, ConsoleChunk, ExecConfig, ExtendedYield, FlatImage, FuncMeta, KernelExec, PrintKind,
    ProgramBuilder, Site, StepOutcome, WaitSpec, YieldKind, NO_EXPR, OP_CLEARLINE, OP_FOR, OP_NEXT,
    OP_PRINT, OP_RETURN, OP_WAIT_INPUT,
};
use rusera_vm_input::wait::WaitValue;
use rusera_vm_ports::BudgetClass;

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

/// 真实 VM FOR 循环：执行 `lines` 次 PRINTL（每次 Text+Newline 两块）。
fn build_print_loop(lines: i64) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let zero = b.int_const(0);
    let limit = b.int_const(lines);
    let rec = b.add_for_rec(
        Some(rusera_vm_exec::VarRef::GlobalInt(0)),
        zero,
        limit,
        NO_EXPR,
    );
    let form = b.literal_form("row");
    b.add_func(meta("MAIN", 0, 4));
    b.add_stmt(OP_FOR, Site::ForInit { rec });
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form,
            newline: true,
            wait: false,
        },
    );
    b.add_stmt(OP_NEXT, Site::Next { rec });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.set_for_bounds(rec, 1, 2).unwrap();
    b.finish().expect("valid print loop image")
}

#[test]
fn long_real_vm_session_bounds_window_matches_unbounded_tail_and_conserves_budget() {
    const LINES: i64 = 12_500;
    let chunk = size_of::<ConsoleChunk>() as u64;
    let img = build_print_loop(LINES);

    let bounded_cfg = ExecConfig {
        console_retention_chunks: 64,
        ..ExecConfig::default()
    };
    let mut bounded = KernelExec::new(img.clone(), bounded_cfg);
    let mut baseline = KernelExec::new(img, ExecConfig::default());

    let out = bounded.call_function("MAIN", 1_000_000, 0).expect("bounded run");
    assert!(matches!(out.kind, YieldKind::Returned { .. }), "{:?}", out.kind);
    let base_out = baseline.call_function("MAIN", 1_000_000, 0).expect("baseline run");
    assert!(matches!(base_out.kind, YieldKind::Returned { .. }));
    assert_eq!(bounded.console_seq(), LINES as u64 * 2);
    assert_eq!(baseline.console_seq(), bounded.console_seq());

    let st = bounded.console_retention_stats();
    assert_eq!(st.capacity_chunks, 64);
    assert!(st.retained_chunks <= 64, "window must stay bounded: {st:?}");
    assert_eq!(st.retained_chunks, 64, "two-chunk lines keep the full aligned window");
    assert_eq!(st.retained_budgeted_chunks, 64);
    assert_eq!(st.retained_unbudgeted_chunks, 0);
    assert_eq!(st.base_seq, st.next_seq - 64);
    assert_eq!(st.dropped_chunks, st.base_seq);
    assert_eq!(st.logical_lines, LINES);
    assert_eq!(st.retained_bytes, 64 * chunk + 64 / 2 * rusera_vm_types::ErbStr::from_str("row").buf_bytes());
    assert_eq!(bounded.stats().console_bytes, st.retained_bytes);
    assert_eq!(
        bounded.stats().class_committed[BudgetClass::Console.index()],
        st.retained_budgeted_chunks as u64 * chunk,
        "Console budget equals retained charged chunks; eviction released the rest"
    );
    assert_eq!(
        baseline.stats().class_committed[BudgetClass::Console.index()],
        LINES as u64 * 2 * chunk,
        "unbounded baseline keeps charging every live chunk"
    );
    assert!(bounded.stats().console_bytes < baseline.stats().console_bytes);
    assert!(st.backing_capacity_chunks <= 256, "backing storage O(configured cap): {st:?}");

    // 保留窗口必须逐块等于无界基线的同 seq 尾窗（内容/样式/顺序/序列号一致）。
    let full = bounded.console_delta(0);
    assert_eq!(full.seq_base, st.base_seq, "evicted start returns a new full window baseline");
    assert_eq!(full.chunks.len(), st.retained_chunks);
    assert_eq!(full.chunks.first().unwrap().seq, st.base_seq);
    assert_eq!(full.chunks.last().unwrap().seq, st.next_seq - 1);
    assert!(full
        .chunks
        .windows(2)
        .all(|pair| pair[0].seq + 1 == pair[1].seq));
    let baseline_tail = baseline.console_delta(st.base_seq);
    assert_eq!(baseline_tail.seq_base, st.base_seq);
    assert_eq!(full, baseline_tail, "bounded tail must equal unbounded baseline tail");
    assert_eq!(bounded.console_delta(0), full, "repeated snapshot request is idempotent");
    assert_eq!(bounded.console_delta(st.base_seq - 1), full, "any rolled-out since maps to same snapshot");

    // 单调 & 恢复增量：窗口内起点正常增量，不重复旧块。
    let incremental = bounded.console_delta(st.base_seq + 2);
    assert_eq!(incremental.seq_base, st.base_seq + 2);
    assert_eq!(incremental.chunks.len(), 62);
    assert_eq!(incremental.chunks.first().unwrap().seq, st.base_seq + 2);
    assert_eq!(&incremental.chunks[..], &full.chunks[2..]);
    let empty = bounded.console_delta(st.next_seq);
    assert!(empty.chunks.is_empty());
    assert_eq!(empty.seq_base, st.next_seq);
    assert!(!bounded.is_poisoned());
}

/// 真实 WAIT + 文本回显 + CLEARLINE：等待不发块，回显同走记账槽，CLEARLINE 归还尾行。
#[test]
fn wait_input_echo_clearline_under_retention_releases_exact_budget_and_keeps_seq() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 1); // GlobalInt(0) + GlobalStr(0) text input writeback target
    let first = b.literal_form("first");
    let second = b.literal_form("second");
    let one = b.int_const(1);
    b.add_func(meta("MAIN", 0, 5));
    b.add_stmt(OP_PRINT, Site::Print { form: first, newline: true, wait: false });
    let wait_pc = b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.set_wait_spec(
        wait_pc,
        WaitSpec::Text {
            max_len: 64,
            timeout_ms: 0,
        },
    );
    b.add_stmt(OP_PRINT, Site::Print { form: second, newline: true, wait: false });
    b.add_stmt(OP_CLEARLINE, Site::ClearLine { lines: one });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let img = b.finish().expect("valid wait image");

    let cfg = ExecConfig {
        console_retention_chunks: 8,
        ..ExecConfig::default()
    };
    let mut exec = KernelExec::new(img, cfg);
    let chunk = size_of::<ConsoleChunk>() as u64;
    let console_idx = BudgetClass::Console.index();

    let out = exec.call_function("MAIN", 1_000, 0).expect("enters wait");
    assert!(matches!(out.kind, YieldKind::BudgetExhausted { .. }));
    assert_eq!(exec.awaiting(), Some(Awaiting::Input));
    assert_eq!(exec.console_seq(), 2, "wait adds no chunk");
    assert_eq!(exec.console_retention_stats().retained_chunks, 2);
    assert_eq!(exec.stats().class_committed[console_idx], 2 * chunk);

    let text: Vec<u16> = "echo".encode_utf16().collect();
    let out = exec
        .resume_with(WaitValue::Text(text), 1_000, 10)
        .expect("resume with echo");
    assert!(
        matches!(
            out,
            ExtendedYield::Yield(StepOutcome {
                kind: YieldKind::Returned { .. },
                ..
            })
        ),
        "{out:?}"
    );
    assert_eq!(exec.console_seq(), 6, "first(2)+echo(2)+cleared second(2)");
    let delta = exec.console_delta(0);
    let visible: Vec<(PrintKind, String)> = delta
        .chunks
        .iter()
        .map(|c| (c.kind, c.text.to_string()))
        .collect();
    assert_eq!(
        visible,
        vec![
            (PrintKind::Text, "first".to_string()),
            (PrintKind::Newline, String::new()),
            (PrintKind::Text, "echo".to_string()),
            (PrintKind::Newline, String::new()),
        ]
    );
    let st = exec.console_retention_stats();
    assert_eq!(st.retained_chunks, 4);
    assert_eq!(st.retained_budgeted_chunks, 4);
    assert_eq!(st.logical_lines, 2, "first + echo; second cleared");
    assert_eq!(st.base_seq, 0);
    assert_eq!(
        exec.stats().class_committed[console_idx],
        4 * chunk,
        "WAIT adds nothing; echo charged; CLEARLINE returned cleared line's two chunks"
    );
    assert_eq!(exec.stats().console_bytes, st.retained_bytes);

    // 继续回显超过 8 块窗口：淘汰只归还记账块，预算与新窗口一一对应。
    for i in 0..8 {
        exec.echo_host_input_line(&format!("tail-{i}"));
    }
    let st = exec.console_retention_stats();
    assert!(st.retained_chunks <= 8);
    assert_eq!(st.retained_chunks, 8);
    assert_eq!(st.retained_budgeted_chunks, 8);
    assert_eq!(st.base_seq, 14, "seq 4..5 were cleared; tails 0..2 (seq 6..13) evicted as aligned lines");
    assert_eq!(st.logical_lines, 10, "first + echo + 8 tail lines");
    assert_eq!(exec.stats().class_committed[console_idx], 8 * chunk);
    let full = exec.console_delta(0);
    assert_eq!(full.seq_base, 14);
    assert_eq!(full.chunks.first().unwrap().seq, 14);
    assert_eq!(full.chunks.last().unwrap().seq, 21);
    assert_eq!(exec.console_delta(3), full, "old since degrades to the same full window");
}
