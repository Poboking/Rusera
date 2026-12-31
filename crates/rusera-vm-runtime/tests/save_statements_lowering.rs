//! W20-L1 存档/读档语句族 runtime lowering 定向单测。
//!
//! 真实 erbc 语料（只读资产）中，L1 语句族必须被降级到 W20 OP/Site（SAVEDATA/LOADDATA/
//! SAVELOADGAME(+SAVEGAME/LOADGAME 别名)/RESETGLOBAL/SAVEVAR/LOADVAR/DELDATA）或复用
//! W19Long kind=2/3（LOADCHARA/SAVECHARA），且不再产生 `statement \`NAME\` not mapped` deferred gap。
//! SAVEGLOBAL/LOADGLOBAL 由 A3 已接通，这里做回归。
//!
//! 只降级含目标语句的函数（按 code pc→function entry 区间定位 owner），避免全量 prepare。
//! 语料缺失时 skip（不影响其他机器）；语料中未出现的语句名不强制（ lowering 臂由编译与
//! exec 定向测试覆盖），但 golden 阻塞语句 SAVEDATA 必须在语料中出现。
#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::path::Path;

use rusera_vm_ir::{LoadOptions, ProgramImage};
use rusera_vm_runtime::AdaptedImage;

const ERBC: &str = "D:/work/workspace-android/workspace-android/tools/erbcc/build/erbc-out/erbc.v1";

/// 11 条 ledger opcode 对应的语句名（SAVELOADGAME 含 SAVEGAME/LOADGAME 别名）。
const TARGET_NAMES: &[&str] = &[
    "SAVEDATA",
    "LOADDATA",
    "SAVELOADGAME",
    "SAVEGAME",
    "LOADGAME",
    "SAVEGLOBAL",
    "LOADGLOBAL",
    "RESETGLOBAL",
    "SAVECHARA",
    "LOADCHARA",
    "SAVEVAR",
    "LOADVAR",
    "DELDATA",
];

#[test]
fn save_io_statements_lower_without_deferred_gap() {
    let dir = Path::new(ERBC);
    if !dir.join("program.erbc").exists() {
        eprintln!("skip: read-only erbc asset absent at {ERBC}");
        return;
    }

    let image = ProgramImage::open(
        &dir.join("program.erbc"),
        &dir.join("program.meta"),
        &dir.join("program.stmt.idx"),
        &LoadOptions::default(),
    )
    .expect("open erbc");
    let prog = image.decoded().expect("decode");
    let stmts = prog.stmts.as_ref().expect("stmt pool");

    // code pc → owner function id（entry_pc 升序，end = 下一函数 entry）。
    let mut ranges: Vec<(i32, i32, u32)> = Vec::new();
    for (i, f) in prog.functions.iter().enumerate() {
        let start = f.entry_pc;
        let end = prog
            .functions
            .get(i + 1)
            .map(|n| n.entry_pc)
            .unwrap_or(prog.code.len() as i32);
        ranges.push((start, end, i as u32));
    }
    let owner_of_pc = |pc: usize| -> Option<u32> {
        let pc = pc as i32;
        ranges
            .iter()
            .find(|(s, e, _)| pc >= *s && pc < *e)
            .map(|(_, _, id)| *id)
    };

    let mut owners = BTreeSet::new();
    let mut found: BTreeSet<String> = BTreeSet::new();
    for (pc, ins) in prog.code.iter().enumerate() {
        let op = ins.op; if !(29..=197).contains(&op) {
            continue;
        }
        let si = ins.a as usize;
        let Some(st) = stmts.stmts.get(si) else {
            continue;
        };
        let Some(name) = stmts.strings.get(st.code as usize) else {
            continue;
        };
        if TARGET_NAMES.contains(&name.as_str()) {
            found.insert(name.clone());
            if let Some(id) = owner_of_pc(pc) {
                owners.insert(id);
            }
        }
    }

    // golden 唯一阻塞语句必须真实存在（否则本测试空转）。
    assert!(
        found.contains("SAVEDATA"),
        "erbc corpus missing golden blocker SAVEDATA; found={found:?}"
    );

    let mut adapted = AdaptedImage::from_image(&image).expect("adapted image");
    for id in &owners {
        adapted.ensure_function(*id).unwrap_or_else(|e| {
            panic!("ensure_function({id}) failed for W20-L1 owner: {e:?}");
        });
    }

    let gaps = adapted.deferred_gaps();
    for name in &found {
        let needle = format!("statement `{name}`");
        let hit = gaps.iter().any(|g| g.what.contains(&needle));
        assert!(
            !hit,
            "`{name}` still deferred: {}",
            gaps.iter().find(|g| g.what.contains(&needle)).unwrap().what
        );
    }

    eprintln!(
        "W20-L1 lowered {} target statement names in {} owner functions: {:?}",
        found.len(),
        owners.len(),
        found
    );
}
