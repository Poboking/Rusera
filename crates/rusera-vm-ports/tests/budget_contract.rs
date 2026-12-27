//! HeapBudget 语义契约测试：越限不截断、LRU 之外的账本规则、poison/abort、
//! `try_reserve` charge 路径与两本账不混。

use std::mem::size_of;

use rusera_vm_ports::{
    BudgetClass, BudgetError, BudgetOp, BudgetState, HeapBudget, OomReport,
};

#[test]
fn over_limit_never_partially_charges_or_truncates() {
    let b = HeapBudget::new();
    b.set_limit(100);
    assert!(b.try_charge(BudgetClass::Variables, 64).is_ok());
    let err = b.try_charge(BudgetClass::Variables, 40).unwrap_err();
    assert_eq!(
        err,
        BudgetError {
            class: BudgetClass::Variables,
            requested: 40,
            class_live: 64,
            live: 64,
            limit: 100,
        }
    );
    // 没有静默截断成 36：账不变，之后显式 36 才成功。
    assert_eq!(b.live(), 64);
    assert_eq!(b.class_live(BudgetClass::Variables), 64);
    assert_eq!(b.alloc_count(), 1);
    assert!(b.try_charge(BudgetClass::Variables, 36).is_ok());
    assert_eq!(b.live(), 100);
    assert_eq!(b.peak(), 100);
    let snap = b.snapshot();
    assert_eq!(snap.class_committed_of(BudgetClass::Variables), 100);
    assert!(snap.is_consistent());
    // 越限后无任何其他类被扣。
    for class in BudgetClass::ALL {
        if class != BudgetClass::Variables {
            assert_eq!(snap.class_committed_of(class), 0);
        }
    }
}

#[test]
fn all_eight_classes_accumulate_and_release_independently() {
    let b = HeapBudget::new();
    b.set_limit(0);
    let mut live = 0;
    for (i, class) in BudgetClass::ALL.iter().enumerate() {
        let n = (i as u64 + 1) * 10;
        b.try_charge(*class, n).unwrap();
        live += n;
    }
    let snap = b.snapshot();
    assert_eq!(snap.class_committed(), [10, 20, 30, 40, 50, 60, 70, 80]);
    assert_eq!(snap.live, live);
    assert_eq!(snap.alloc_count, 8);
    b.release(BudgetClass::Saves, 25);
    assert_eq!(b.class_live(BudgetClass::Saves), 45);
    assert_eq!(b.live(), live - 25);
    // 释放空类不减总账。
    let before = b.live();
    b.release(BudgetClass::Media, 9999);
    assert_eq!(b.live(), before - 80);
    assert_eq!(b.class_live(BudgetClass::Media), 0);
    assert!(b.is_consistent());
}

#[test]
fn two_ledgers_are_independent_and_only_explicit_charges_count() {
    let k = HeapBudget::new();
    let host = HeapBudget::new();
    k.set_limit(200);
    host.set_limit(50);
    k.try_charge(BudgetClass::Variables, 50).unwrap();
    host.try_charge(BudgetClass::Console, 30).unwrap();
    assert_eq!(k.live(), 50);
    assert_eq!(host.live(), 30);
    assert_eq!(k.class_live(BudgetClass::Console), 0);
    assert_eq!(host.class_live(BudgetClass::Variables), 0);
    host.release(BudgetClass::Console, 30);
    assert_eq!(host.live(), 0);
    assert_eq!(k.live(), 50);
    // 宿主侧自己的 limit 失败不影响内核账本。
    assert!(host.try_charge(BudgetClass::Media, 60).is_err());
    assert_eq!(k.live(), 50);
    assert_eq!(host.live(), 0);

    // 未显式 charge 的 Rust 分配不进入内核账本。
    let _unaccounted: Vec<u64> = vec![0; 4096];
    assert_eq!(k.snapshot().live, 50);
    assert_eq!(k.alloc_count(), 1);
    assert!(k.is_consistent());
}

#[test]
fn try_reserve_charged_success_and_soft_limit_rollback() {
    let b = HeapBudget::new();
    b.set_limit(64);
    let mut v: Vec<u32> = Vec::new();
    let grant = b.try_reserve_charged(BudgetClass::Strings, &mut v, 8).unwrap();
    assert_eq!(grant.class(), BudgetClass::Strings);
    assert_eq!(grant.bytes(), 8 * size_of::<u32>() as u64);
    assert_eq!(b.live(), 32);
    assert!(v.capacity() >= 8);
    // 第二次 16 个 u32 = 64 字节：32+64 > 64 → 整笔拒绝，容量与账本都不动。
    let cap_before = v.capacity();
    let err = b.try_reserve_charged(BudgetClass::Strings, &mut v, 16).unwrap_err();
    assert_eq!(err.class, BudgetClass::Strings);
    assert_eq!(err.requested, 64);
    assert_eq!(err.live, 32);
    assert_eq!(err.limit, 64);
    assert_eq!(b.live(), 32);
    assert_eq!(v.capacity(), cap_before);
    assert_eq!(b.class_live(BudgetClass::Strings), 32);
    // grant drop 自动归还。
    drop(grant);
    assert_eq!(b.live(), 0);
    assert_eq!(b.class_live(BudgetClass::Strings), 0);
    assert_eq!(b.alloc_count(), 1);
    assert!(b.is_consistent());
}

#[test]
fn try_reserve_charged_real_reserve_failure_rolls_back_charge() {
    let b = HeapBudget::new(); // limit 0 = 不限，确保失败来自 try_reserve 本身
    let mut v: Vec<u64> = Vec::new();
    // 构造必然触发容量溢出的请求（容量字节 > isize::MAX）。
    let additional = (isize::MAX as usize / size_of::<u64>()) + 1;
    let err = b.try_reserve_charged(BudgetClass::Saves, &mut v, additional).unwrap_err();
    assert_eq!(err.class, BudgetClass::Saves);
    assert_eq!(err.requested as usize, additional * size_of::<u64>());
    assert_eq!(err.live, 0);
    assert_eq!(err.limit, 0);
    assert_eq!(b.live(), 0);
    assert_eq!(b.class_live(BudgetClass::Saves), 0);
    assert_eq!(v.capacity(), 0);
    assert!(b.is_consistent());
}

#[test]
fn zero_and_overflow_charges_are_rejected_or_noops_consistently() {
    let b = HeapBudget::new();
    assert!(b.try_charge(BudgetClass::ProgramResident, 0).is_ok());
    assert_eq!(b.alloc_count(), 0);
    // 不限但 u64 溢出：拒绝且不改账（不允许饱和后破坏 Σ class == live）。
    assert!(b.try_charge(BudgetClass::Strings, u64::MAX / 2).is_ok());
    let err = b.try_charge(BudgetClass::Variables, u64::MAX / 2 + 2).unwrap_err();
    assert_eq!(err.requested, u64::MAX / 2 + 2);
    assert_eq!(err.live, u64::MAX / 2);
    assert_eq!(err.limit, 0);
    assert_eq!(b.live(), u64::MAX / 2);
    assert_eq!(b.class_live(BudgetClass::Variables), 0);
    assert_eq!(b.alloc_count(), 1);
    assert!(b.is_consistent());
}

#[test]
fn poison_is_terminal_and_freezes_the_ledger() {
    let b = HeapBudget::new();
    b.set_limit(100);
    b.try_charge(BudgetClass::Variables, 60).unwrap();
    let err = b.charge_or_poison(BudgetClass::Console, 50).unwrap_err();
    assert_eq!(err.class, BudgetClass::Console);
    assert_eq!(err.requested, 50);
    assert_eq!(err.live, 60);
    assert_eq!(err.limit, 100);
    assert!(b.is_poisoned());
    assert_eq!(b.state(), BudgetState::Poisoned);
    assert_eq!(
        b.poison_report(),
        Some(OomReport {
            class: BudgetClass::Console,
            requested: 50,
            committed: 60,
            limit: 100,
        })
    );
    assert_eq!(b.poison_class(), 4);
    assert_eq!(b.last_error().as_deref(), Some("class=4 requested=50 committed=60 limit=100"));

    // 冻结：即便金额本来放得下、释放、改上限，账都不再变。
    let snap_before = b.snapshot();
    assert!(b.try_charge(BudgetClass::Variables, 10).is_err());
    assert!(b.check(BudgetClass::Variables, 10).is_err());
    b.release(BudgetClass::Variables, 60);
    b.set_limit(500);
    assert_eq!(b.snapshot(), snap_before);
    assert_eq!(b.limit(), 100);
    assert!(b.is_consistent());

    // 再次 charge_or_poison 不覆盖首个报告。
    let err2 = b.charge_or_poison(BudgetClass::Media, 7).unwrap_err();
    assert_eq!(err2.class, BudgetClass::Console);
    assert_eq!(err2.requested, 50);
    assert_eq!(b.poison_report().unwrap().committed, 60);

    // 只有 stats / last_error / close 放行。
    for op in [BudgetOp::Stats, BudgetOp::LastError, BudgetOp::Close] {
        assert!(b.op_allowed(op), "{op:?}");
    }
    for op in [BudgetOp::Call, BudgetOp::Step, BudgetOp::SetHeapLimit, BudgetOp::Release, BudgetOp::Other] {
        assert!(!b.op_allowed(op), "{op:?}");
    }
}

#[test]
fn abort_is_reversible_and_never_overrides_poison() {
    let b = HeapBudget::new();
    b.set_limit(100);
    b.try_charge(BudgetClass::Variables, 20).unwrap();
    assert!(b.abort());
    assert!(!b.abort());
    assert!(b.is_aborted());
    assert_eq!(b.state(), BudgetState::Aborted);
    // Aborted 表示当前调用中止：清理释放仍要能记账。
    b.release(BudgetClass::Variables, 20);
    assert_eq!(b.live(), 0);
    assert!(b.try_charge(BudgetClass::Variables, 10).is_ok());
    assert!(b.clear_abort());
    assert!(!b.clear_abort());
    assert_eq!(b.state(), BudgetState::Active);
    assert_eq!(b.live(), 10);

    let err = b.try_charge(BudgetClass::Console, 1000).unwrap_err();
    b.poison(&err);
    assert!(!b.abort());
    assert!(!b.clear_abort());
    assert_eq!(b.state(), BudgetState::Poisoned);
    assert!(b.is_poisoned());
}

#[test]
fn grant_disarm_transfers_release_responsibility() {
    let b = HeapBudget::new();
    let grant = b.try_charge_grant(BudgetClass::BlockWindow, 40).unwrap();
    assert_eq!(b.live(), 40);
    grant.disarm();
    assert_eq!(b.live(), 40); // 不再自动归还
    b.release(BudgetClass::BlockWindow, 40);
    assert_eq!(b.live(), 0);

    // 零字节 grant 不计数。
    let g0 = b.try_charge_grant(BudgetClass::BlockWindow, 0).unwrap();
    drop(g0);
    assert_eq!(b.live(), 0);
    assert_eq!(b.alloc_count(), 1);
    assert!(b.is_consistent());
}

#[test]
fn poisoned_fallback_error_prefix_has_zero_requested() {
    // 未 poisoned 时 poison_error 仍是稳定前缀（requested=0）。
    let b = HeapBudget::new();
    b.try_charge(BudgetClass::Strings, 12).unwrap();
    let e = b.poison_error();
    assert_eq!(
        e.display_text(),
        "exec:OutOfMemory: class=0 requested=0 committed=12 limit=0"
    );
}
