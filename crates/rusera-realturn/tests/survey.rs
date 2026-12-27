//! W21-L2 定向单测：
//! - `--continue-on-gap` CLI 旗标解析（默认 false / 显式 true / USAGE 文档）；
//! - dynamic_gaps 聚合、count desc + pc asc 排序、JSON 字段与落盘（含 BLOCKED）；
//! - capture.json `timings` 结构字段与逐屏增量记录。
//!
//! 不读真实 erbc / 游戏根；全部为纯函数 + 临时目录落盘。

use std::fs;
use std::time::Instant;

use rusera_realturn::driver::{parse_cli, CliAction, USAGE};
use rusera_realturn::survey::{
    aggregate_gap_hits, record_screen_timing, render_dynamic_gaps_json, render_timings_json,
    write_dynamic_gaps, PhaseTimings, ScreenTiming, TimingReport,
};
use rusera_vm_exec::{GapHit, GapNeutral, GapSource};

fn argv(xs: &[&str]) -> Vec<String> {
    xs.iter().map(|s| s.to_string()).collect()
}

fn run_args(extra: &[&str]) -> Vec<String> {
    let mut v = vec![
        "--erbc-dir", "erbc",
        "--game-root", "game",
        "--script", "s.txt",
        "--out", "o",
    ];
    v.extend_from_slice(extra);
    argv(&v)
}

fn hit(pc: u32, erbc_pc: Option<u32>, source: GapSource, neutral: GapNeutral, message: &str) -> GapHit {
    GapHit {
        pc,
        erbc_pc,
        source,
        neutral,
        message: message.to_string(),
    }
}

#[test]
fn cli_continue_on_gap_defaults_off_and_parses_flag() {
    let act = parse_cli(run_args(&[])).unwrap();
    let CliAction::Run(a) = act else {
        panic!("expected Run");
    };
    assert!(!a.continue_on_gap, "默认必须 fail-closed（false）");

    let act = parse_cli(run_args(&["--continue-on-gap"])).unwrap();
    let CliAction::Run(a) = act else {
        panic!("expected Run");
    };
    assert!(a.continue_on_gap, "显式旗标必须置 true");

    // 旗标可与其它参数混排（位置无关）。
    let act = parse_cli(run_args(&["--max-steps", "200", "--continue-on-gap", "--timeout-ms", "600000"])).unwrap();
    let CliAction::Run(a) = act else {
        panic!("expected Run");
    };
    assert!(a.continue_on_gap);
    assert_eq!(a.max_steps, 200);
    assert_eq!(a.timeout_ms, 600_000);

    assert!(USAGE.contains("--continue-on-gap"), "USAGE 必须说明旗标");
    assert!(USAGE.contains("dynamic_gaps.json"), "USAGE 必须说明落盘文件");
}

#[test]
fn aggregate_groups_counts_and_sorts() {
    let hits = vec![
        hit(100, Some(1000), GapSource::Deferred, GapNeutral::Statement, "A"),
        hit(50, None, GapSource::OpGap, GapNeutral::ExprResult, "B"),
        hit(100, Some(1000), GapSource::Deferred, GapNeutral::Statement, "A"),
        hit(200, Some(2000), GapSource::Deferred, GapNeutral::CallReturn, "C"),
        hit(100, Some(1000), GapSource::Deferred, GapNeutral::Statement, "A"),
        hit(200, Some(2000), GapSource::Deferred, GapNeutral::CallReturn, "C"),
    ];
    let report = aggregate_gap_hits(&hits);
    assert_eq!(report.total_hits, 6);
    assert_eq!(report.unique, 3);
    assert_eq!(report.gaps.len(), 3);
    // count desc：100×3、200×2、50×1。
    assert_eq!(report.gaps[0].pc, 100);
    assert_eq!(report.gaps[0].count, 3);
    assert_eq!(report.gaps[0].source, "deferred");
    assert_eq!(report.gaps[0].neutral, "statement");
    assert_eq!(report.gaps[0].erbc_pc, Some(1000));
    assert_eq!(report.gaps[1].pc, 200);
    assert_eq!(report.gaps[1].count, 2);
    assert_eq!(report.gaps[1].neutral, "call_return");
    assert_eq!(report.gaps[2].pc, 50);
    assert_eq!(report.gaps[2].count, 1);
    assert_eq!(report.gaps[2].source, "op_gap");
    assert_eq!(report.gaps[2].neutral, "expr_result");
    assert_eq!(report.gaps[2].erbc_pc, None);
}

#[test]
fn aggregate_tie_break_pc_asc() {
    // 同 count 时按 pc 升序。
    let hits = vec![
        hit(200, None, GapSource::OpGap, GapNeutral::Statement, "x"),
        hit(50, None, GapSource::OpGap, GapNeutral::Statement, "y"),
    ];
    let report = aggregate_gap_hits(&hits);
    assert_eq!(report.gaps[0].pc, 50);
    assert_eq!(report.gaps[1].pc, 200);
}

#[test]
fn render_json_contract_fields_and_empty() {
    let report = aggregate_gap_hits(&[hit(7, None, GapSource::OpGap, GapNeutral::Statement, "m")]);
    let json = render_dynamic_gaps_json(&report, "BLOCKED", 36, 6_961_031);
    for needle in [
        "\"schema\":\"kernel-oracle-real-turn-gaps/v1\"",
        "\"mode\":\"runtime\"",
        "\"total_hits\":1",
        "\"unique\":1",
        "\"gaps\":[",
        "\"pc\":7",
        "\"erbc_pc\":null",
        "\"source\":\"op_gap\"",
        "\"neutral\":\"statement\"",
        "\"message\":\"m\"",
        "\"count\":1",
        "\"status\":\"BLOCKED\"",
        "\"screens\":36",
        "\"executed\":6961031",
    ] {
        assert!(json.contains(needle), "missing {needle} in {json}");
    }

    let empty = aggregate_gap_hits(&[]);
    let empty_json = render_dynamic_gaps_json(&empty, "STOPPED_ON", 2, 10);
    assert!(empty_json.contains("\"gaps\":[]"), "{empty_json}");
    assert!(empty_json.contains("\"total_hits\":0"));
    assert!(empty_json.contains("\"unique\":0"));
}

#[test]
fn write_dynamic_gaps_persists_blocked_and_creates_dir_file() {
    let dir = std::env::temp_dir().join(format!(
        "w21-l2-survey-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    let path = write_dynamic_gaps(
        &dir,
        &[hit(1, Some(2), GapSource::Deferred, GapNeutral::CallReturn, "x")],
        "BLOCKED",
        36,
        123,
    )
    .unwrap();
    assert_eq!(path, dir.join("dynamic_gaps.json"));
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"status\":\"BLOCKED\""));
    assert!(text.contains("\"count\":1"));
    assert!(text.contains("\"erbc_pc\":2"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn timing_report_renders_phases_and_screen_fields() {
    let report = TimingReport {
        phases: PhaseTimings {
            open_ms: 11,
            session_open_ms: 33,
            total_ms: 44,
        },
        screens: vec![
            ScreenTiming { step: 0, ms_since_prev: 10, elapsed_ms: 10, executed_delta: 100 },
            ScreenTiming { step: 1, ms_since_prev: 5, elapsed_ms: 15, executed_delta: 200 },
        ],
        executed: 300,
    };
    let json = render_timings_json(&report);
    for needle in [
        "\"phases\":{\"open_ms\":11,\"session_open_ms\":33,\"total_ms\":44}",
        "\"step\":0,\"ms_since_prev\":10,\"elapsed_ms\":10,\"executed_delta\":100",
        "\"step\":1,\"ms_since_prev\":5,\"elapsed_ms\":15,\"executed_delta\":200",
        "\"executed\":300",
    ] {
        assert!(json.contains(needle), "missing {needle} in {json}");
    }
}

#[test]
fn record_screen_timing_deltas() {
    let started = Instant::now();
    let mut screens = Vec::new();
    let mut prev_elapsed = 0u64;
    let mut prev_executed = 0u64;
    record_screen_timing(&mut screens, 0, started, &mut prev_elapsed, &mut prev_executed, 100);
    record_screen_timing(&mut screens, 1, started, &mut prev_elapsed, &mut prev_executed, 250);
    assert_eq!(screens.len(), 2);
    assert_eq!(screens[0].step, 0);
    assert_eq!(screens[0].executed_delta, 100);
    assert_eq!(screens[1].step, 1);
    assert_eq!(screens[1].executed_delta, 150);
    assert!(screens[1].elapsed_ms >= screens[0].elapsed_ms);
    assert!(screens[1].ms_since_prev <= screens[1].elapsed_ms);
}
