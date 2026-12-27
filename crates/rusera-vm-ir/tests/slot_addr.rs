//! W26-L3 定向单测：`code/Instruction.kt` SlotAddr 槽操作数编码（bit31 全局 / 局部 / NONE）。
use rusera_vm_ir::slot_addr::SlotAddr;

#[test]
fn global_local_none_format_and_index() {
    let g0 = SlotAddr::global(0).unwrap();
    assert_eq!(g0, i32::MIN);
    assert!(SlotAddr::is_global(g0));
    assert_eq!(SlotAddr::index(g0), 0);
    assert_eq!(SlotAddr::format(g0), "G0");

    let g3 = SlotAddr::global(3).unwrap();
    assert_eq!(SlotAddr::index(g3), 3);
    assert_eq!(SlotAddr::format(g3), "G3");

    let r5 = SlotAddr::local(5).unwrap();
    assert_eq!(r5, 5);
    assert!(!SlotAddr::is_global(r5));
    assert_eq!(SlotAddr::format(r5), "R5");

    assert!(SlotAddr::is_none(SlotAddr::NONE));
    assert!(!SlotAddr::is_global(SlotAddr::NONE));
    assert_eq!(SlotAddr::format(SlotAddr::NONE), "none");
}

#[test]
fn rejects_out_of_range_and_negative() {
    // 0x7FFFFFFF 编码后恰好等于 NONE 哨兵，真实全局槽禁止。
    assert!(SlotAddr::global(i32::MAX).is_err());
    assert!(SlotAddr::global(-1).is_err());
    assert!(SlotAddr::local(-1).is_err());
    // 上界 0x7FFFFFFE 合法（编码为 -2，不撞 -1 哨兵）。
    assert!(SlotAddr::global(SlotAddr::MAX_GLOBAL_SLOT).is_ok());
}
