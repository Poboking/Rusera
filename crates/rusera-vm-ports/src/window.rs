//! `BlockWindowBudget`：块窗 LRU 的预算账本（契约 §2.3.2 / §2.6.1）。
//!
//! 只记「块号 → 已记字节 + 最近使用序号」的窗口索引，不持有块数据；`rusera-vm-ir`
//! 的 `BlockWindow` 负责重建/丢弃块体。接线方式见 crate 文档与
//! `tests/ir_window_bridge.rs`：
//!
//! - 新块入窗前 `admit(block_id, bytes, protected)`：先按容量逐出最冷块，再对
//!   `BudgetClass::BlockWindow` 调 `try_charge`；不足时继续逐出最冷且不在
//!   `protected` 内的块并重试；无可逐出 ⇒ 返回 `Err(BudgetError)`（零残留）。
//! - 命中走 `touch(block_id)` 刷新 LRU。
//! - 逐出/移除/清空/`Drop` 都按该块已记字节 `release` 回 `HeapBudget`。
//! - `protected` 内的块不可逐出（当前执行块、调用栈涉及块）。
//! - 被 `HeapBudget::poison` 冻结后，`try_charge` 一律失败，账本不再产生新块。
#![forbid(unsafe_code)]

use crate::budget::{BudgetClass, BudgetError, HeapBudget};

/// `admit` 失败原因：预算不足（可转 OOM）或容量被受保护块占满（非 OOM）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowAdmitError {
    Budget(BudgetError),
    AllProtected { max_blocks: u32 },
}

impl WindowAdmitError {
    /// 预算不足时取拒绝观测。
    pub fn budget_error(&self) -> Option<&BudgetError> {
        match self {
            WindowAdmitError::Budget(e) => Some(e),
            WindowAdmitError::AllProtected { .. } => None,
        }
    }
}

struct Entry {
    block_id: u32,
    bytes: u64,
    last_use: u64,
}

/// 预算门控的块窗 LRU 索引（借用共享的 [`HeapBudget`]）。
pub struct BlockWindowBudget<'a> {
    budget: &'a HeapBudget,
    max_blocks: u32,
    entries: Vec<Entry>,
    tick: u64,
    evictions: u64,
    charge_failures: u64,
}

impl std::fmt::Debug for BlockWindowBudget<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlockWindowBudget")
            .field("max_blocks", &self.max_blocks)
            .field("blocks", &self.entries.len())
            .field("bytes", &self.bytes())
            .field("evictions", &self.evictions)
            .field("charge_failures", &self.charge_failures)
            .finish()
    }
}

impl<'a> BlockWindowBudget<'a> {
    /// `max_blocks == 0` → 默认 8（与 `rusera-vm-ir::BlockWindow` 同口径）。
    pub fn new(budget: &'a HeapBudget, max_blocks: u32) -> Self {
        BlockWindowBudget {
            budget,
            max_blocks: if max_blocks == 0 { 8 } else { max_blocks },
            entries: Vec::new(),
            tick: 0,
            evictions: 0,
            charge_failures: 0,
        }
    }

    #[inline]
    pub fn max_blocks(&self) -> u32 {
        self.max_blocks
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 窗口内驻留块记在 `BlockWindow` 类上的总字节。
    pub fn bytes(&self) -> u64 {
        self.entries.iter().map(|e| e.bytes).sum()
    }

    /// 因容量或预算逐出而丢弃的块数（`remove`/`clear` 不计）。
    #[inline]
    pub fn evictions(&self) -> u64 {
        self.evictions
    }

    /// `try_charge` 失败次数（含逐出后重试的中间失败）。
    #[inline]
    pub fn charge_failures(&self) -> u64 {
        self.charge_failures
    }

    pub fn contains(&self, block_id: u32) -> bool {
        self.entries.iter().any(|e| e.block_id == block_id)
    }

    /// 命中刷新 LRU；未命中返回 false。
    pub fn touch(&mut self, block_id: u32) -> bool {
        let tick = self.next_tick();
        if let Some(e) = self.entries.iter_mut().find(|e| e.block_id == block_id) {
            e.last_use = tick;
            true
        } else {
            false
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn lru_victim(&self, protected: &[u32]) -> Option<usize> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| !protected.contains(&e.block_id))
            .min_by_key(|(_, e)| e.last_use)
            .map(|(i, _)| i)
    }

    fn drop_entry(&mut self, idx: usize) -> u64 {
        let e = self.entries.remove(idx);
        self.budget.release(BudgetClass::BlockWindow, e.bytes);
        e.bytes
    }

    fn evict_one(&mut self, protected: &[u32]) -> Result<u64, WindowAdmitError> {
        let Some(v) = self.lru_victim(protected) else {
            return Err(WindowAdmitError::AllProtected {
                max_blocks: self.max_blocks,
            });
        };
        self.evictions = self.evictions.wrapping_add(1);
        Ok(self.drop_entry(v))
    }

    /// 新块入窗：容量逐出 → 预算 charge（失败逐出最冷非保护块重试）→ 记账。
    ///
    /// 已驻留块走 `touch` 语义（不重复 charge）。失败时本调用造成的逐出已归还
    /// 预算、且不会把新块入账（可能已逐出旧块，这是 LRU 的正常后果）。
    pub fn admit(
        &mut self,
        block_id: u32,
        bytes: u64,
        protected: &[u32],
    ) -> Result<(), WindowAdmitError> {
        if self.contains(block_id) {
            self.touch(block_id);
            return Ok(());
        }
        // poisoned 是终态：任何 try_charge 都必然失败，提前拒绝，绝不先逐出整窗再报错。
        if self.budget.is_poisoned() {
            if let Err(be) = self.budget.check(BudgetClass::BlockWindow, bytes) {
                return Err(WindowAdmitError::Budget(be));
            }
        }
        while self.entries.len() as u32 >= self.max_blocks {
            self.evict_one(protected)?;
        }
        loop {
            match self.budget.try_charge(BudgetClass::BlockWindow, bytes) {
                Ok(()) => break,
                Err(be) => {
                    self.charge_failures = self.charge_failures.wrapping_add(1);
                    match self.lru_victim(protected) {
                        Some(v) => {
                            self.evictions = self.evictions.wrapping_add(1);
                            self.drop_entry(v);
                        }
                        None => return Err(WindowAdmitError::Budget(be)),
                    }
                }
            }
        }
        let tick = self.next_tick();
        self.entries.push(Entry {
            block_id,
            bytes,
            last_use: tick,
        });
        Ok(())
    }

    /// 主动失效（非逐出）：归还该块预算，`evictions` 不增。返回是否命中。
    pub fn remove(&mut self, block_id: u32) -> bool {
        if let Some(i) = self.entries.iter().position(|e| e.block_id == block_id) {
            self.drop_entry(i);
            true
        } else {
            false
        }
    }

    /// 清空窗口并归还全部预算（`evictions` 不增）。
    pub fn clear(&mut self) {
        for e in self.entries.drain(..) {
            self.budget.release(BudgetClass::BlockWindow, e.bytes);
        }
    }
}

impl Drop for BlockWindowBudget<'_> {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lru_evicts_coldest_and_keeps_ledger() {
        let budget = HeapBudget::new();
        budget.set_limit(30);
        let mut win = BlockWindowBudget::new(&budget, 8);
        win.admit(1, 10, &[]).unwrap();
        win.admit(2, 10, &[]).unwrap();
        // touch 1 → 2 变成最冷
        assert!(win.touch(1));
        win.admit(3, 10, &[]).unwrap();
        assert_eq!(budget.live(), 30);
        // 预算不足：逐出最冷的 2，再入 4
        win.admit(4, 10, &[]).unwrap();
        assert!(win.contains(1));
        assert!(!win.contains(2));
        assert!(win.contains(3));
        assert!(win.contains(4));
        assert_eq!(win.evictions(), 1);
        assert_eq!(budget.class_live(BudgetClass::BlockWindow), 30);
        assert_eq!(win.bytes(), 30);
        assert!(budget.is_consistent());
    }

    #[test]
    fn protected_blocks_are_not_evicted() {
        let budget = HeapBudget::new();
        budget.set_limit(20);
        let mut win = BlockWindowBudget::new(&budget, 8);
        win.admit(1, 10, &[]).unwrap();
        win.admit(2, 10, &[]).unwrap();
        // 两个都受保护：第三个装不下且无处可逐出
        let err = win.admit(3, 10, &[1, 2]).unwrap_err();
        match err {
            WindowAdmitError::Budget(be) => {
                assert_eq!(be.class, BudgetClass::BlockWindow);
                assert_eq!(be.requested, 10);
                assert_eq!(be.live, 20);
                assert_eq!(be.limit, 20);
            }
            _ => panic!("expected budget error"),
        }
        assert_eq!(win.len(), 2);
        assert_eq!(budget.live(), 20);
        // 只保护 2：1 可逐出
        win.admit(3, 10, &[2]).unwrap();
        assert!(!win.contains(1));
        assert!(win.contains(2) && win.contains(3));
        assert_eq!(win.evictions(), 1);
        assert!(budget.is_consistent());
    }

    #[test]
    fn capacity_evicts_lru_and_all_protected_is_not_budget_error() {
        let budget = HeapBudget::new();
        budget.set_limit(0);
        let mut win = BlockWindowBudget::new(&budget, 2);
        win.admit(1, 5, &[]).unwrap();
        win.admit(2, 5, &[]).unwrap();
        assert!(win.touch(1));
        win.admit(3, 7, &[]).unwrap();
        assert!(!win.contains(2));
        assert!(win.contains(1) && win.contains(3));
        assert_eq!(win.len(), 2);
        assert_eq!(win.bytes(), 12);
        assert_eq!(budget.live(), 12);

        // 容量满且全部受保护
        let err = win.admit(4, 7, &[1, 3]).unwrap_err();
        assert_eq!(err, WindowAdmitError::AllProtected { max_blocks: 2 });
        assert_eq!(win.len(), 2);
        assert_eq!(budget.live(), 12);
    }

    #[test]
    fn remove_clear_drop_release_exactly_once() {
        let budget = HeapBudget::new();
        let mut win = BlockWindowBudget::new(&budget, 8);
        win.admit(1, 10, &[]).unwrap();
        win.admit(2, 20, &[]).unwrap();
        assert_eq!(budget.live(), 30);
        assert!(win.remove(1));
        assert_eq!(budget.live(), 20);
        assert_eq!(win.evictions(), 0);
        win.clear();
        assert_eq!(budget.live(), 0);
        assert_eq!(win.evictions(), 0);
        win.admit(3, 40, &[]).unwrap();
        assert_eq!(budget.live(), 40);
        drop(win);
        assert_eq!(budget.live(), 0);
        assert_eq!(budget.alloc_count(), 3);
        assert!(budget.is_consistent());
    }

    #[test]
    fn poisoned_budget_stops_new_admits() {
        let budget = HeapBudget::new();
        budget.set_limit(10);
        let mut win = BlockWindowBudget::new(&budget, 8);
        let be = budget.try_charge(BudgetClass::Variables, 11).unwrap_err();
        budget.poison(&be);
        let err = win.admit(1, 5, &[]).unwrap_err();
        assert!(matches!(err, WindowAdmitError::Budget(_)));
        assert_eq!(win.len(), 0);
        assert_eq!(budget.live(), 0);
    }

    #[test]
    fn default_max_blocks_is_eight() {
        let budget = HeapBudget::new();
        let win = BlockWindowBudget::new(&budget, 0);
        assert_eq!(win.max_blocks(), 8);
    }
}

#[cfg(test)]
mod host_builtins_p3_tests {
    use super::*;

    #[test]
    fn poisoned_budget_rejects_before_any_eviction() {
        let budget = HeapBudget::new();
        budget.set_limit(10);
        let mut win = BlockWindowBudget::new(&budget, 8);
        win.admit(1, 10, &[]).unwrap();
        let frozen = BudgetError {
            class: BudgetClass::BlockWindow,
            requested: 1,
            class_live: 10,
            live: 10,
            limit: 10,
        };
        budget.poison(&frozen);
        let err = win.admit(2, 1, &[]).unwrap_err();
        assert!(matches!(err, WindowAdmitError::Budget(_)));
        assert_eq!(
            win.evictions(),
            0,
            "poisoned budget must not evict existing blocks"
        );
        assert!(win.contains(1));
        assert!(!win.contains(2));
    }
}
