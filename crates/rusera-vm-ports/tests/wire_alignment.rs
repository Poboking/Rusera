//! 与 `rusera-kernel-wire` / `rusera-vm-types` 的字段与口径对齐测试。
//! 本 crate 生产依赖不引入 wire（保持零业务）；此处经 dev-dependency 钉住同序与映射。

use rusera_vm_ports::{
    string_bytes, string_live_bytes, BudgetClass, BudgetOp, HeapBudget,
};
use rusera_vm_types::{align8, erbstr_buf_bytes, ErbStr, ExecErrorKind, ErbError};
use rusera_kernel_wire::stats::{
    KernelStats, BUDGET_CLASS_BLOCK_WINDOW, BUDGET_CLASS_CONSOLE, BUDGET_CLASS_COUNT,
    BUDGET_CLASS_MEDIA, BUDGET_CLASS_MODULES, BUDGET_CLASS_NAMES, BUDGET_CLASS_PROGRAM_RESIDENT,
    BUDGET_CLASS_SAVES, BUDGET_CLASS_STRINGS, BUDGET_CLASS_VARIABLES, STATS_WIRE_LEN,
};

#[test]
fn budget_class_order_matches_wire_constants_and_names() {
    assert_eq!(BudgetClass::COUNT, BUDGET_CLASS_COUNT);
    assert_eq!(BudgetClass::ALL.len(), BUDGET_CLASS_COUNT);
    let expected = [
        (BudgetClass::ProgramResident, BUDGET_CLASS_PROGRAM_RESIDENT, "ProgramResident"),
        (BudgetClass::BlockWindow, BUDGET_CLASS_BLOCK_WINDOW, "BlockWindow"),
        (BudgetClass::Variables, BUDGET_CLASS_VARIABLES, "Variables"),
        (BudgetClass::Strings, BUDGET_CLASS_STRINGS, "Strings"),
        (BudgetClass::Console, BUDGET_CLASS_CONSOLE, "Console"),
        (BudgetClass::Modules, BUDGET_CLASS_MODULES, "Modules"),
        (BudgetClass::Saves, BUDGET_CLASS_SAVES, "Saves"),
        (BudgetClass::Media, BUDGET_CLASS_MEDIA, "Media"),
    ];
    for (i, (class, wire_idx, wire_name)) in expected.iter().enumerate() {
        assert_eq!(class.index(), *wire_idx, "index of {wire_name}");
        assert_eq!(*wire_idx, i);
        assert_eq!(BudgetClass::from_u8(*wire_idx as u8), Some(*class));
        assert_eq!(BudgetClass::ALL[i], *class);
        assert_eq!(BUDGET_CLASS_NAMES[i], *wire_name);
    }
    assert_eq!(BudgetClass::from_u8(BUDGET_CLASS_COUNT as u8), None);
}

#[test]
fn snapshot_maps_all_kernel_stats_heap_fields() {
    let b = HeapBudget::new();
    b.set_limit(100);
    let amounts = [1u64, 2, 3, 5, 7, 11, 13, 17];
    for (i, class) in BudgetClass::ALL.iter().enumerate() {
        assert!(b.try_charge(*class, amounts[i]).is_ok());
    }
    // 一次释放，验证 class_committed 只降对应槽。
    b.release(BudgetClass::Strings, 3);
    let snap = b.snapshot();
    assert_eq!(snap.heap_used(), 1 + 2 + 3 + 2 + 7 + 11 + 13 + 17);
    assert_eq!(snap.heap_peak(), 59);
    assert_eq!(snap.alloc_count, 8);
    assert_eq!(snap.heap_soft_limit(), 100);
    assert_eq!(snap.class_committed(), [1, 2, 3, 2, 7, 11, 13, 17]);
    assert_eq!(snap.class_committed_of(BudgetClass::Strings), 2);
    assert!(snap.is_consistent());

    // 与 rusera-kernel-ffi 的映射同形（逐字段赋值），再走 wire 往返。
    let mut stats = KernelStats::default();
    stats.heap_used = snap.heap_used();
    stats.heap_peak = snap.heap_peak();
    stats.alloc_count = snap.alloc_count;
    stats.heap_soft_limit = snap.heap_soft_limit();
    stats.class_committed = snap.class_committed();
    stats.poisoned = 0;
    stats.poison_class = b.poison_class();

    let encoded = stats.encode();
    assert_eq!(encoded.len(), STATS_WIRE_LEN);
    let decoded = KernelStats::decode(&encoded).unwrap();
    assert_eq!(decoded, stats);
    assert_eq!(decoded.heap_used, snap.live);
    assert_eq!(decoded.heap_peak, snap.peak);
    assert_eq!(decoded.class_committed, snap.class_live);
    assert_eq!(decoded.heap_soft_limit, 100);

    // 越限 OOM 后 poisoned/poison_class 与 last_error 前缀一致。
    let err = b.charge_or_poison(BudgetClass::Console, 1000).unwrap_err();
    assert_eq!(err.class, BudgetClass::Console);
    assert_eq!(err.requested, 1000);
    assert_eq!(err.live, 56);
    assert_eq!(err.limit, 100);
    assert_eq!(err.last_error_prefix(), "class=4 requested=1000 committed=56 limit=100");
    assert!(b.is_poisoned());
    assert_eq!(b.poison_class(), BUDGET_CLASS_CONSOLE as u8);
    let snap2 = b.snapshot();
    stats.heap_used = snap2.heap_used();
    stats.poisoned = 1;
    stats.poison_class = b.poison_class();
    let decoded2 = KernelStats::decode(&stats.encode()).unwrap();
    assert_eq!(decoded2.poisoned, 1);
    assert_eq!(decoded2.poison_class, 4);
    assert_eq!(b.last_error().unwrap(), "class=4 requested=1000 committed=56 limit=100");

    // poisoned 后只允许 stats / last_error / close。
    for op in [BudgetOp::Stats, BudgetOp::LastError, BudgetOp::Close] {
        assert!(b.op_allowed(op));
    }
    for op in [
        BudgetOp::Call,
        BudgetOp::Step,
        BudgetOp::SetHeapLimit,
        BudgetOp::Release,
        BudgetOp::Other,
    ] {
        assert!(!b.op_allowed(op));
    }

    let e = err.to_erb_error();
    match e {
        ErbError::Exec { kind, message, line } => {
            assert_eq!(kind, ExecErrorKind::OutOfMemory);
            assert_eq!(line, -1);
            assert_eq!(message.to_string(), "class=4 requested=1000 committed=56 limit=100");
        }
        other => panic!("expected Exec OutOfMemory, got {other:?}"),
    }
}

#[test]
fn string_bytes_align8_formula_matches_erbstr_accounting() {
    for len in 0u32..=64 {
        let expected = align8(12 + 2 * len as usize) as u64;
        assert_eq!(string_bytes(len), expected, "len={len}");
        if len > 0 {
            assert_eq!(string_live_bytes(len), erbstr_buf_bytes(len), "len={len}");
        } else {
            // erbstr_buf_bytes 是通用布局公式（空串也算头 12 对齐成 16）；账本里空串借用静态样式，0 字节。
            assert_eq!(erbstr_buf_bytes(0), 16);
            assert_eq!(string_live_bytes(0), 0);
        }
        let s = ErbStr::from_units(&vec![0x41u16; len as usize]);
        assert_eq!(s.buf_bytes(), string_live_bytes(len), "len={len}");
        if len > 0 {
            assert_eq!(string_live_bytes(len), expected);
        } else {
            assert_eq!(string_live_bytes(0), 0);
        }
    }
    assert_eq!(string_bytes(1), 16);
    assert_eq!(string_bytes(2), 16);
    assert_eq!(string_bytes(10), 32);
}
