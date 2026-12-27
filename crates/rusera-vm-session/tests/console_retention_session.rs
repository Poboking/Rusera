//! L33-P2-7 session 集成回归：真实 `Session` 多回合 PRINT+WAIT_INPUT+输入回显，
//! 慢客户端游标滚出 exec 保留窗口后降级全屏窗口、推进游标、恢复连续增量；
//! 尾窗与默认窗口（无界语义内）基线一致，Console 预算与保留块守恒。
#![forbid(unsafe_code)]

use std::mem::size_of;

use rusera_vm_exec::{
    ConsoleChunk, ExecConfig, FlatImage, FlatStmtSource, FuncMeta, ProgramBuilder, Site, OP_PRINT,
    OP_RETURN, OP_WAIT_INPUT,
};
use rusera_vm_ports::BudgetClass;
use rusera_vm_session::{InputEvent, Session, SessionOptions, SessionState, WaitKind};

const ROUNDS: usize = 80;
const CAP: usize = 32;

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

fn build_rounds() -> FlatImage {
    let mut b = ProgramBuilder::new();
    let form = b.template_form("round-line", &[]);
    b.add_func(meta("SYSTEM_TITLE", 0, (ROUNDS * 2 + 1) as u32));
    for _ in 0..ROUNDS {
        b.add_stmt(
            OP_PRINT,
            Site::Print {
                form,
                newline: true,
                wait: false,
            },
        );
        b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    }
    b.add_stmt(OP_RETURN, Site::Return { expr: rusera_vm_exec::NO_EXPR });
    b.finish().expect("valid rounds image")
}

fn options(cap: usize) -> SessionOptions {
    SessionOptions {
        entry: "SYSTEM_TITLE".to_string(),
        max_instructions: 100_000,
        exec: ExecConfig {
            console_retention_chunks: cap,
            ..ExecConfig::default()
        },
        ..SessionOptions::default()
    }
}

fn submit_round<S: FlatStmtSource>(s: &mut Session<S>, round: usize) -> SessionState {
    s.submit_input(InputEvent::Line(format!("input-{round}")));
    let report = s.tick((round + 1) as u64).expect("tick");
    assert!(s.fault().is_none(), "round {round}: unexpected fault: {:?}", s.fault());
    report.state
}

fn assert_monotonic(delta_chunks: &[ConsoleChunk], floor: u64) {
    let mut prev = floor;
    for chunk in delta_chunks {
        assert!(chunk.seq > prev || (prev == floor && chunk.seq == floor), "seq regression: {} after {}", chunk.seq, prev);
        prev = chunk.seq;
    }
    assert!(delta_chunks.windows(2).all(|pair| pair[0].seq < pair[1].seq));
}

#[test]
fn slow_session_cursor_resyncs_to_full_window_then_resumes_incremental_and_tail_matches_baseline() {
    let img = build_rounds();
    let mut s = Session::from_image(img.clone(), options(CAP)).expect("session opens");
    assert_eq!(s.state(), SessionState::WaitInput);
    assert_eq!(s.waiting(), Some(WaitKind::Input));
    let chunk_bytes = size_of::<ConsoleChunk>() as u64;
    let console_idx = BudgetClass::Console.index();

    // 前三拍正常轮询：连续增量（seq_base == 读前游标），同时驱动真实 WAIT/回显。
    for round in 0..3 {
        let before = s.console_cursor();
        let delta = s.take_console_delta();
        assert_eq!(delta.seq_base, before, "healthy cursor is a continuous delta");
        assert!(!delta.chunks.is_empty());
        assert_eq!(delta.chunks.first().unwrap().seq, before);
        assert_monotonic(&delta.chunks, before);
        assert_eq!(s.console_cursor(), delta.chunks.last().unwrap().seq + 1);
        assert_eq!(submit_round(&mut s, round), SessionState::WaitInput);
    }

    // 客户端停读 40 拍：每次输入回显(2块)+下一回合打印(2块)持续挤出旧窗口。
    for round in 3..=42 {
        assert_eq!(submit_round(&mut s, round), SessionState::WaitInput);
    }
    let stale_cursor = s.console_cursor();
    let snapshot = s.console_snapshot_delta();
    assert!(snapshot.seq_base > stale_cursor, "test setup: stale cursor must be evicted");
    assert!(!snapshot.chunks.is_empty());
    assert!(snapshot.chunks.len() <= CAP);
    assert_eq!(snapshot.chunks.first().unwrap().seq, snapshot.seq_base);
    assert_eq!(snapshot.chunks.last().unwrap().seq, s.kernel().console_seq() - 1);

    let resync = s.take_console_delta();
    assert!(resync.seq_base > stale_cursor, "rolled-out cursor degrades to new full window");
    assert_eq!(resync, snapshot, "full window equals session snapshot projection");
    assert_eq!(s.console_cursor(), resync.chunks.last().unwrap().seq + 1);
    let repeated = s.take_console_delta();
    assert!(repeated.chunks.is_empty(), "after resync cursor is caught up");
    assert_eq!(repeated.seq_base, s.console_cursor());
    assert!(repeated.seq_base >= stale_cursor, "seq/cursor never moves backwards");

    // 重同步后下一拍恢复普通增量（seq_base == 读前游标），不会重复返回整屏。
    for round in 43..ROUNDS {
        let before = s.console_cursor();
        let state = submit_round(&mut s, round);
        if round + 1 < ROUNDS {
            assert_eq!(state, SessionState::WaitInput);
        } else {
            assert_eq!(state, SessionState::Finished);
        }
        let delta = s.take_console_delta();
        assert_eq!(delta.seq_base, before, "post-resync delta resumes at fresh cursor");
        let expected = if round + 1 < ROUNDS { 4 } else { 2 };
        assert_eq!(delta.chunks.len(), expected, "echo(2) + next round print(2 unless final RETURN)");
        assert_eq!(delta.chunks.first().unwrap().seq, before);
        assert_eq!(delta.chunks.last().unwrap().seq, before + expected as u64 - 1);
    }
    assert_eq!(s.state(), SessionState::Finished);
    assert_eq!(s.console_cursor(), s.kernel().console_seq());

    let st = s.kernel().console_retention_stats();
    assert!(st.retained_chunks <= CAP, "retention bounded: {st:?}");
    assert_eq!(st.base_seq, st.next_seq - st.retained_chunks as u64);
    assert_eq!(
        s.kernel().stats().class_committed[console_idx],
        st.retained_budgeted_chunks as u64 * chunk_bytes,
        "Console budget matches retained charged chunks after eviction/clearline/echo"
    );
    assert_eq!(s.kernel().stats().console_bytes, st.retained_bytes);
    let bounded_tail = s.console_snapshot_delta();
    assert_eq!(bounded_tail.seq_base, st.base_seq);
    assert_eq!(bounded_tail.chunks.len(), st.retained_chunks);

    // 默认窗口基线（块数低于默认 65536，等价于无界历史）同一程序/输入：按 seq 过滤尾窗逐块相等。
    let mut baseline = Session::from_image(img, options(0)).expect("baseline opens");
    for round in 0..ROUNDS {
        let _ = submit_round(&mut baseline, round);
    }
    assert_eq!(baseline.state(), SessionState::Finished);
    let baseline_all = baseline.console_snapshot_delta();
    let expected: Vec<ConsoleChunk> = baseline_all
        .chunks
        .into_iter()
        .filter(|chunk| chunk.seq >= bounded_tail.seq_base)
        .collect();
    assert_eq!(
        bounded_tail.chunks, expected,
        "bounded retained window is chunk-for-chunk identical to unbounded baseline tail"
    );
}
