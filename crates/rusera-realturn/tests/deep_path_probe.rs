//! W25-L5 定向探针（深路径/地点扩展，env-gated）：
//!
//! 真实 erbc + 游戏根下跑本 lane 新增的 4 个 `scripts/w25-*` 探针：
//! - `w25-01-deep-rest-to-8am`：rest-to-8am 深路径（首屏后休憩 17 次到次日 8:00 前菜单）；
//! - `w25-02/03/04-location-2000/2005/2011`：地点两步法（选点 + `1999` 确认）扩到 2000/2005/2011。
//!
//! 2026-12-22 de28a1716 实测（本 lane target/game-root，证据 `D:/work/w25-evidence/l5-probe-summary.md`）：
//! 四个脚本全部在 step34–36 被硬故障 `Exec/StackOverflow`（FIRSTTIME↔SET_UPDATECHECK↔GET_REF_VARNAME
//! 互递归，L1 域）阻塞，`dynamic_gaps` 哨兵均为 0/0、`gaps=[]`。即 StackOverflow 解除前，
//! day1 休憩/命令段与不同起始地点的后置路径全部被同一硬阻塞遮挡，0 动态 gap 不等于无缺口。
//!
//! 对齐约定（L1 合流后）：本用例钉的是「当前硬阻塞 + 0 动态 gap」现状。L1 修复越过 step34 后
//! 本用例应变红（rc=0 / status=STOPPED_ON 或出现 OP_GAP），届时由 L5/lead 把断言改为
//! 「越过 SO 后继续采集 dynamic_gaps 并核对后置语句/内建缺口」，不要保留阻塞断言、不放宽引擎闸。
//! 与 `dynamic_probe.rs`（钉 baseline 首屏 step34）互为补充；两者都需在 L1 合流后对齐。
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;

use rusera_realturn::driver::{parse_cli, run, CliAction};

fn env_dir(key: &str) -> Option<PathBuf> {
    std::env::var(key).ok().map(PathBuf::from).filter(|p| p.is_dir())
}

/// (脚本文件名, 是否钉死 step34 主路径)。地点变体 step 随初始化帧数在 34–36 间浮动，不钉具体值。
const W25_PROBES: &[(&str, bool)] = &[
    ("w25-01-deep-rest-to-8am.txt", true),
    ("w25-02-location-2000.txt", false),
    ("w25-03-location-2005.txt", false),
    ("w25-04-location-2011.txt", false),
];

#[test]
fn deep_and_location_probes_occluded_by_stackoverflow() {
    let Some(erbc) = env_dir("RUSERA_ERBC_DIR") else {
        eprintln!("skip: RUSERA_ERBC_DIR 未设或非目录");
        return;
    };
    let Some(game) = env_dir("RUSERA_GAMEDIR") else {
        eprintln!("skip: RUSERA_GAMEDIR 未设或非目录");
        return;
    };
    let scripts_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tools")
        .join("kernel-oracle")
        .join("desktop-capture")
        .join("scripts");

    for (script_name, pin_step34) in W25_PROBES {
        let script = scripts_dir.join(script_name);
        assert!(script.is_file(), "w25 探针脚本缺失: {}", script.display());

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let out = std::env::temp_dir().join(format!("w25-l5-probe-{script_name}-{stamp}-{}", std::process::id()));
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
            "180000",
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
            rc, 2,
            "{script_name} 应在 Exec/StackOverflow 处 BLOCKED(rc=2)，out={out:?}"
        );

        // 不引 serde_json（rusera-realturn 测试面无此依赖）；紧凑 JSON 去空白后做字段断言。
        let dg = fs::read_to_string(out.join("dynamic_gaps.json")).expect("dynamic_gaps.json 应落盘");
        let dg = dg.replace(' ', "");
        for needle in [
            "\"total_hits\":0",
            "\"unique\":0",
            "\"status\":\"BLOCKED\"",
            "\"gaps\":[]",
        ] {
            assert!(dg.contains(needle), "{script_name} dynamic_gaps.json 缺 {needle}: {dg}");
        }

        let bl = fs::read_to_string(out.join("blocked.json")).expect("blocked.json 应落盘");
        let bl = bl.replace(' ', "");
        assert!(
            bl.contains("\"kind\":\"Exec/StackOverflow\""),
            "{script_name} blocked kind 应为 Exec/StackOverflow: {bl}"
        );
        assert!(bl.contains("StackOverflow"), "{script_name} blocked message 应含 StackOverflow: {bl}");
        if *pin_step34 {
            assert!(
                bl.contains("\"step\":34"),
                "{script_name} 深路径主脚本应稳定在 step34（L1 合流后需对齐）: {bl}"
            );
        }

        let _ = fs::remove_dir_all(&out);
    }
}
