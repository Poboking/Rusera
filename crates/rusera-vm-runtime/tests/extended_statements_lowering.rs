//! W21-L4 runtime lowering 定向单测：12 条 no-fields 长尾语句与 opcode 245 `_CALL_STR`
//! 必须被降级为 `OP_W21_L4`（`PendingSite::W21L4`），且不再产生 deferred gap。
//!
//! 覆盖（按名循环断言，语料真实出现，避免空转）：
//! - 12 no-fields：ADDCOPYCHARA / COPYCHARA / DISABLE_INPUT_MACRO / DT_COLUMN_OPTIONS /
//!   ENABLE_INPUT_MACRO / HTML_TAGSPLIT / PICKUPCHARA / POWER / PUTFORM / SEQUENCEINPUT /
//!   SWAPCHARA / VARSIZE；
//! - opcode 245 `_CALL_STR`（运行时函数调用 + COMPONENT_TAB_MENU(_SIDEBAR) 共 5 处）。
//!
//! 只降级含目标的函数（按 code pc→function entry 区间定位 owner），避免全量 prepare。
//! 真实资产只读：`D:/work/workspace-android/.../erbc.v1`；缺失时 skip（不影响其他机器）。
#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::path::Path;

use rusera_vm_ir::{LoadOptions, ProgramImage};
use rusera_vm_runtime::AdaptedImage;

const ERBC: &str = "D:/work/workspace-android/workspace-android/tools/erbcc/build/erbc-out/erbc.v1";

/// 12 条 no-fields 语句（lower_stmt.rs `[W21-L4]` 标记段）。
const NO_FIELDS_NAMES: &[&str] = &[
    "ADDCOPYCHARA",
    "COPYCHARA",
    "DISABLE_INPUT_MACRO",
    "DT_COLUMN_OPTIONS",
    "ENABLE_INPUT_MACRO",
    "HTML_TAGSPLIT",
    "PICKUPCHARA",
    "POWER",
    "PUTFORM",
    "SEQUENCEINPUT",
    "SWAPCHARA",
    "VARSIZE",
];

/// opcode 245 `_CALL_STR`（lower_driver.rs `[W21-L4]` 245 臂）。
const CALL_STR_OP: u8 = 245;

#[test]
fn no_fields_lower_without_deferred_gap() {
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
    let mut call_str_count = 0usize;

    for (pc, ins) in prog.code.iter().enumerate() {
        // 语句 marker（op 29..=197，ins.a = 语句下标）。
        let op = ins.op; if (29..=197).contains(&op) {
            let si = ins.a as usize;
            if let Some(st) = stmts.stmts.get(si) {
                if let Some(name) = stmts.strings.get(st.code as usize) {
                    if NO_FIELDS_NAMES.contains(&name.as_str()) {
                        found.insert(name.clone());
                        if let Some(id) = owner_of_pc(pc) {
                            owners.insert(id);
                        }
                    }
                }
            }
        }
        // opcode 245 `_CALL_STR`（驱动指令，非语句池 marker）。
        if ins.op == CALL_STR_OP as i32 {
            call_str_count += 1;
            if let Some(id) = owner_of_pc(pc) {
                owners.insert(id);
            }
        }
    }

    // 语料里必须真的出现这些目标（否则测试空转）。
    for name in NO_FIELDS_NAMES {
        assert!(
            found.contains(*name),
            "erbc corpus missing W21-L4 statement `{name}`"
        );
    }
    assert!(
        call_str_count >= 5,
        "expected >=5 opcode 245 occurrences, got {call_str_count}"
    );

    let mut adapted = AdaptedImage::from_image(&image).expect("adapted image");
    for id in &owners {
        adapted.ensure_function(*id).unwrap_or_else(|e| {
            panic!("ensure_function({id}) failed for W21-L4 owner: {e:?}");
        });
    }

    let gaps = adapted.deferred_gaps();
    for name in NO_FIELDS_NAMES {
        let needle = format!("statement `{name}`");
        let hit = gaps.iter().any(|g| g.what.contains(&needle));
        assert!(
            !hit,
            "`{name}` still deferred: {}",
            gaps.iter().find(|g| g.what.contains(&needle)).unwrap().what
        );
    }
    let call_str_gap = gaps.iter().any(|g| g.what.contains("opcode 245"));
    assert!(
        !call_str_gap,
        "opcode 245 still deferred: {:?}",
        gaps.iter().find(|g| g.what.contains("opcode 245"))
    );
}
