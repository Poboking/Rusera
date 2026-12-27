//! 桥接验证：`rusera-vm-ir::BlockWindow` 通过 `WindowBudget` 适配器接到
//! `HeapBudget`（`BudgetClass::BlockWindow`），核对真窗口的 LRU/预算语义与账本一致。
//! 真实接线由组长在 exec/ir 侧落一个同形适配器（ports 不依赖 ir）；
//! `Box<dyn WindowBudget>` 默认 `'static`，所以适配器持有 `Rc<HeapBudget>`（单线程内核）。

use std::mem::size_of;
use std::rc::Rc;

use rusera_vm_ir::{Block, BlockWindow, FlatStmt, LoadError, WindowBudget};
use rusera_vm_ports::{BudgetClass, HeapBudget};

struct BudgetAdapter(Rc<HeapBudget>);

impl WindowBudget for BudgetAdapter {
    fn try_charge(&mut self, bytes: u64) -> Result<(), (u64, u64)> {
        match self.0.try_charge(BudgetClass::BlockWindow, bytes) {
            Ok(()) => Ok(()),
            Err(e) => Err((e.live, e.limit)),
        }
    }

    fn release(&mut self, bytes: u64) {
        self.0.release(BudgetClass::BlockWindow, bytes);
    }
}

fn make_block(block_id: u32, stmts: usize) -> Block {
    let mut b = Block {
        block_id,
        first_pc: block_id * 100,
        count: stmts as u32,
        stmts: vec![FlatStmt::default(); stmts],
        payload: Vec::new(),
        nodes: Vec::new(),
        jumps: Vec::new(),
        bytes: 0,
    };
    b.refresh_bytes();
    b
}

fn acquire(win: &mut BlockWindow, id: u32, protected: &[u32]) -> Result<(), LoadError> {
    win.acquire(id, protected, |bid, blk| {
        *blk = make_block(bid, 2);
        Ok(())
    })
    .map(|_| ())
}

#[test]
fn block_window_lru_evicts_coldest_through_heap_budget() {
    let unit = (2 * size_of::<FlatStmt>()) as u64; // 每块 2 条语句的 refresh_bytes 口径
    let b = Rc::new(HeapBudget::new());
    b.set_limit(3 * unit);
    let mut win = BlockWindow::with_budget(8, Box::new(BudgetAdapter(Rc::clone(&b))));

    acquire(&mut win, 0, &[]).unwrap();
    acquire(&mut win, 1, &[]).unwrap();
    acquire(&mut win, 2, &[]).unwrap();
    assert_eq!(b.live(), 3 * unit);
    assert_eq!(win.window_bytes(), b.live());

    // 预算不足：BlockWindow 逐出最冷(0)后重试成功，窗口账与 HeapBudget 同步。
    acquire(&mut win, 3, &[]).unwrap();
    assert!(!win.contains(0));
    assert!(win.contains(1) && win.contains(2) && win.contains(3));
    assert_eq!(win.evictions(), 1);
    assert_eq!(b.live(), 3 * unit);
    assert_eq!(win.window_bytes(), b.live());
    assert_eq!(b.class_live(BudgetClass::BlockWindow), b.live());
    assert!(b.is_consistent());

    // touch 1 → 再入 4 时最冷变成 2。
    assert!(win.get(1).is_some());
    acquire(&mut win, 4, &[]).unwrap();
    assert!(!win.contains(2));
    assert!(win.contains(1) && win.contains(3) && win.contains(4));
    assert_eq!(win.evictions(), 2);
    assert_eq!(b.live(), 3 * unit);
    assert!(b.is_consistent());
}

#[test]
fn block_window_protected_blocks_trigger_budget_error_not_eviction() {
    let unit = (2 * size_of::<FlatStmt>()) as u64;
    let b = Rc::new(HeapBudget::new());
    b.set_limit(3 * unit);
    let mut win = BlockWindow::with_budget(8, Box::new(BudgetAdapter(Rc::clone(&b))));
    acquire(&mut win, 1, &[]).unwrap();
    acquire(&mut win, 2, &[]).unwrap();
    acquire(&mut win, 3, &[]).unwrap();

    // 全部受保护：不逐出，报 Budget，账本不变。
    let err = acquire(&mut win, 4, &[1, 2, 3]).unwrap_err();
    assert_eq!(
        err,
        LoadError::Budget {
            requested: unit,
            committed: 3 * unit,
            limit: 3 * unit,
        }
    );
    assert_eq!(win.len(), 3);
    assert_eq!(win.evictions(), 0);
    assert_eq!(b.live(), 3 * unit);

    // 只保护 1/2：最冷 3 被逐出后可入 4。
    acquire(&mut win, 4, &[1, 2]).unwrap();
    assert!(!win.contains(3));
    assert!(win.contains(1) && win.contains(2) && win.contains(4));
    assert_eq!(win.evictions(), 1);
    assert_eq!(win.window_bytes(), b.live());
    assert!(b.is_consistent());

    // 清空窗口归还全部预算。
    win.clear();
    assert_eq!(win.len(), 0);
    assert_eq!(win.window_bytes(), 0);
    assert_eq!(b.live(), 0);
    assert!(b.is_consistent());
}
