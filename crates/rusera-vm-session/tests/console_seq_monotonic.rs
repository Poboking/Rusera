//! W28-L4 定向回归：进入游戏回合后连续 ≥50 拍，控制台片段序号 `console_seq` 单调增长、
//! 会话不锁 fault。
//!
//! 不依赖真实语料路径：手工 `ProgramBuilder` 构造一串 `PRINT; WAIT_INPUT` 回合，
//! 逐拍喂一行并取控制台增量，断言：
//! - 每拍增量内 chunk.seq 严格递增；
//! - 跨拍 chunk.seq 不回退（始终大于上一拍最大 seq）；
//! - 全程 `fault` 为 `None`，状态不进 `Fault`。
//!
//! 锚：控制台块环 append-only、seq 单调由 exec `vm.rs` 控制台面保证；本用例锁 session 层
//! 在多回合输入续跑下不回滚游标、不锁存错误。
#![forbid(unsafe_code)]

use rusera_vm_exec::{FlatImage, FuncMeta, ProgramBuilder, Site, OP_PRINT, OP_RETURN, OP_WAIT_INPUT};
use rusera_vm_session::{InputEvent, Session, SessionOptions, SessionState, WaitKind};

/// 回合数（≥50，覆盖回归阈值）。
const BEATS: usize = 52;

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

/// 构造 `BEATS` 对 `PRINT; WAIT_INPUT`，末尾 `RETURN`。
fn build_rounds() -> FlatImage {
    let mut b = ProgramBuilder::new();
    let form = b.template_form("round-line", &[]);
    let end = (BEATS * 2 + 1) as u32;
    b.add_func(meta("SYSTEM_TITLE", 0, end));
    for _ in 0..BEATS {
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
    b.finish().expect("valid image")
}

#[test]
fn console_seq_monotonic_across_50_plus_beats_without_fault() {
    let options = SessionOptions {
        entry: "SYSTEM_TITLE".to_string(),
        max_instructions: 100_000,
        ..SessionOptions::default()
    };
    let mut s = Session::from_image(build_rounds(), options).expect("session opens");

    // 开跑后落第一个输入等待；基线游标取首轮 PRINT 增量。
    assert_eq!(s.state(), SessionState::WaitInput);
    assert_eq!(s.waiting(), Some(WaitKind::Input));
    assert!(s.fault().is_none());
    let mut max_seq: u64 = s
        .take_console_delta()
        .chunks
        .last()
        .map(|c| c.seq)
        .unwrap_or(0);

    for beat in 1..=BEATS {
        assert!(s.fault().is_none(), "beat {beat}: fault latched");
        s.submit_input(InputEvent::Line(beat.to_string()));
        let report = s.tick(beat as u64).expect("tick");
        assert_ne!(report.state, SessionState::Fault, "beat {beat}: entered Fault");

        let delta = s.take_console_delta();
        let mut prev = max_seq;
        for chunk in &delta.chunks {
            assert!(
                chunk.seq > prev,
                "beat {beat}: console seq 回退 {} <= {}",
                chunk.seq,
                prev
            );
            prev = chunk.seq;
        }
        max_seq = prev;

        if beat < BEATS {
            assert_eq!(report.state, SessionState::WaitInput, "beat {beat}: 未落在输入等待");
        } else {
            assert_eq!(report.state, SessionState::Finished, "末拍应回到 RETURN 完成");
        }
    }

    assert!(max_seq > 0, "全程控制台应有输出片段");
    assert!(s.fault().is_none());
}
