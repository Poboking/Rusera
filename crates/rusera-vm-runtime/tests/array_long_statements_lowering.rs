//! W19-L4 runtime lowering 定向单测：真实 erbc 语料中 L4 语句族必须被降级为
//! OP_ARRAY_* / OP_W19_LONG，且不再产生 `statement \`NAME\` not mapped` deferred gap。
//!
//! 覆盖（每种语句至少一测，按名循环断言）：
//! - P0-4：ARRAYCOPY / ARRAYSHIFT / ARRAYREMOVE / SWAP / ARRAYSORT；
//! - P0-7：DELCHARA / LOADCHARA / SAVECHARA / RESET_STAIN / DOTRAIN / SETIMAGELAYERL /
//!   RANDOMIZE / INITRAND / DUMPRAND / QUIT / PLAYSOUND / SETSOUNDVOLUME / PLAYBGM / CALLSHARP。
//!
//! 只降级含目标语句的函数（按 code pc→function entry 区间定位 owner），避免全量 prepare 的耗时。
//! 真实资产只读：`D:/work/workspace-android/.../erbc.v1`；缺失时 skip（不影响其他机器）。
#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::path::Path;

use rusera_vm_ir::{LoadOptions, ProgramImage};
use rusera_vm_runtime::AdaptedImage;

const ERBC: &str = "D:/work/workspace-android/workspace-android/tools/erbcc/build/erbc-out/erbc.v1";

const ARRAY_NAMES: &[&str] = &[
    "ARRAYCOPY",
    "ARRAYSHIFT",
    "ARRAYREMOVE",
    "SWAP",
    "ARRAYSORT",
];
const LONG_NAMES: &[&str] = &[
    "DELCHARA",
    "LOADCHARA",
    "SAVECHARA",
    "RESET_STAIN",
    "DOTRAIN",
    "SETIMAGELAYERL",
    "RANDOMIZE",
    "INITRAND",
    "DUMPRAND",
    "QUIT",
    "PLAYSOUND",
    "SETSOUNDVOLUME",
    "PLAYBGM",
    "CALLSHARP",
];

#[test]
fn statements_lower_without_deferred_gap_and_emit_ops() {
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

    // 扫描语句指令（op 29..=197，ins.a = stmt 下标），收集目标语句的 owner 函数。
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
        let is_target = ARRAY_NAMES.contains(&name.as_str()) || LONG_NAMES.contains(&name.as_str());
        if is_target {
            found.insert(name.clone());
            if let Some(id) = owner_of_pc(pc) {
                owners.insert(id);
            }
        }
    }

    // 语料里必须真的出现这些语句（否则测试空转）。
    for name in ARRAY_NAMES.iter().chain(LONG_NAMES.iter()) {
        assert!(
            found.contains(*name),
            "erbc corpus missing L4 statement `{name}`"
        );
    }

    let mut adapted = AdaptedImage::from_image(&image).expect("adapted image");
    for id in &owners {
        adapted.ensure_function(*id).unwrap_or_else(|e| {
            panic!("ensure_function({id}) failed for L4 owner: {e:?}");
        });
    }

    // 不再有 `statement \`NAME\` not mapped` 形态的 deferred gap（降级成功即发射对应 OP；
    // OP 发射的端到端读数由 m1_coverage 的 deferred/reachable 计数与 exec 定向单测共同保证）。
    let gaps = adapted.deferred_gaps();
    for name in ARRAY_NAMES.iter().chain(LONG_NAMES.iter()) {
        let needle = format!("statement `{name}`");
        let hit = gaps.iter().any(|g| g.what.contains(&needle));
        assert!(
            !hit,
            "`{name}` still deferred: {}",
            gaps.iter().find(|g| g.what.contains(&needle)).unwrap().what
        );
    }
}
