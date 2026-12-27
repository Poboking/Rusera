//! W24-L5 定向探针（工具面/深路径扫描）：真实 erbc + 游戏根下跑 baseline 新游戏脚本
//! （`--continue-on-gap`），钉住 L5 核心分类结论（L1 合流后现状，2026-12-22）：
//!
//! - 合流 L1（REF 别名 / SPLIT_F 容量 / 裸 REF 标量维）后，开局路径上 `dynamic_gaps`
//!   哨兵命中仍为 0（total/unique=0、gaps=[]）；
//! - 主路径在 step34 被硬故障 `Exec/StackOverflow`（tick_error，call stack overflow，
//!   非 OP_GAP/deferred 哨兵）阻塞；此前的 CSTR:140 已随 L1 合流消失。
//!   因此「dynamic_gaps=0」不等于「整条开局链无缺口」——StackOverflow 修复前
//!   day1 / SEQUENCEINPUT / 宏预设等后置路径仍不可达。
//!
//! 环境门控：`RUSERA_ERBC_DIR` + `RUSERA_GAMEDIR` 缺失/非目录时跳过（不伪造读数）。
//!
//! 注意：本用例钉的是「当前硬阻塞点」。若后续 StackOverflow 修复后本用例变红
//! （rc=0 / status=STOPPED_ON 或 STOPPED_ON 第1日），应把断言改为「越过 step34 后
//! 继续采集 gap」，而不是保留阻塞断言。本测试不放宽任何引擎闸、不吞错。
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;

use rusera_realturn::driver::{parse_cli, run, CliAction};

fn env_dir(key: &str) -> Option<PathBuf> {
    std::env::var(key).ok().map(PathBuf::from).filter(|p| p.is_dir())
}

#[test]
fn zero_dynamic_gaps_but_stackoverflow_blocked() {
    let Some(erbc) = env_dir("RUSERA_ERBC_DIR") else {
        eprintln!("skip: RUSERA_ERBC_DIR 未设或非目录");
        return;
    };
    let Some(game) = env_dir("RUSERA_GAMEDIR") else {
        eprintln!("skip: RUSERA_GAMEDIR 未设或非目录");
        return;
    };
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tools")
        .join("kernel-oracle")
        .join("desktop-capture")
        .join("scripts")
        .join("title-newgame-firstscreen.txt");
    assert!(script.is_file(), "baseline 脚本缺失: {}", script.display());

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let out = std::env::temp_dir().join(format!("w24-l5-probe-{}-{stamp}", std::process::id()));
    fs::create_dir_all(&out).unwrap();

    let argv: Vec<String> = [
        "--erbc-dir",
        erbc.to_str().unwrap(),
        "--game-root",
        game.to_str().unwrap(),
        "--script",
        script.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--entry",
        "SYSTEM_TITLE",
        "--stop-on",
        "第1日",
        "--timeout-ms",
        "120000",
        "--max-steps",
        "120",
        "--continue-on-gap",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();

    let act = parse_cli(argv).expect("parse_cli 应接受探针参数");
    let CliAction::Run(args) = act else {
        panic!("expected CliAction::Run");
    };
    let rc = run(args);
    assert_eq!(
        rc,
        2,
        "baseline 新游戏脚本应在 Exec/StackOverflow 处 BLOCKED(rc=2)，out={out:?}"
    );

    // 不引 serde_json（rusera-realturn 测试面无此依赖，避免改共享 Cargo.toml）；
    // 落盘 JSON 为紧凑形态，去空白后做字段存在性断言。
    let dg = fs::read_to_string(out.join("dynamic_gaps.json")).expect("dynamic_gaps.json 应落盘");
    let dg = dg.replace(' ', "");
    for needle in [
        "\"total_hits\":0",
        "\"unique\":0",
        "\"status\":\"BLOCKED\"",
        "\"gaps\":[]",
    ] {
        assert!(dg.contains(needle), "dynamic_gaps.json 缺 {needle}: {dg}");
    }

    let bl = fs::read_to_string(out.join("blocked.json")).expect("blocked.json 应落盘");
    let bl = bl.replace(' ', "");
    assert!(bl.contains("\"reason\":\"tick_error\""), "blocked reason: {bl}");
    assert!(
        bl.contains("\"step\":34"),
        "L1 合流后硬阻塞稳定在 step34（CSTR:140 已消失）: {bl}"
    );
    assert!(
        bl.contains("\"kind\":\"Exec/StackOverflow\""),
        "blocked kind 应为 Exec/StackOverflow: {bl}"
    );
    assert!(
        bl.contains("StackOverflow"),
        "blocked message 应含 StackOverflow: {bl}"
    );

    let _ = fs::remove_dir_all(&out);
}
