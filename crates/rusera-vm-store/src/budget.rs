//! 预算记账接入点（蓝图 §2.3.2 显式大块预算）。
//!
//! 正式 `HeapBudget` 在 `rusera-vm-ports::budget`（w-k0-exec 独占）。store 只依赖
//! 这个对象安全 trait，接线时用适配器把 `HeapBudget::try_charge` 包成 `BudgetSink`
//! 传进 [`crate::VariableStore::install_budget`] 即可。

use crate::error::{BudgetClass, OutOfMem};

/// store 侧预算接口。实现方负责累计与上限判定（0 上限 = 不限由实现方约定）。
pub trait BudgetSink {
    /// 尝试为 `class` 记入 `bytes` 字节；超限返回 [`OutOfMem`]。
    fn try_charge(&mut self, class: BudgetClass, bytes: u64) -> Result<(), OutOfMem>;
    /// 归还之前成功记入的字节（store 在 remove/compact 时调用）。
    fn uncharge(&mut self, class: BudgetClass, bytes: u64);
}

/// 测试/过渡用单账本软上限实现（两本账并存口径 §2.3.5：本账只记 store 的 Variables/Strings）。
#[derive(Debug)]
pub struct LedgerBudget {
    committed_variables: u64,
    committed_strings: u64,
    /// 0 = 不限。
    pub limit: u64,
}

impl Default for LedgerBudget {
    fn default() -> Self {
        Self::new(0)
    }
}

impl LedgerBudget {
    pub fn new(limit: u64) -> Self {
        LedgerBudget { committed_variables: 0, committed_strings: 0, limit }
    }

    pub fn committed(&self, class: BudgetClass) -> u64 {
        match class {
            BudgetClass::Variables => self.committed_variables,
            BudgetClass::Strings => self.committed_strings,
        }
    }

    pub fn total_committed(&self) -> u64 {
        self.committed_variables.saturating_add(self.committed_strings)
    }

    fn slot(&mut self, class: BudgetClass) -> &mut u64 {
        match class {
            BudgetClass::Variables => &mut self.committed_variables,
            BudgetClass::Strings => &mut self.committed_strings,
        }
    }
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    #[test]
    fn ledger_total_saturates_consistently_with_try_charge_accounting() {
        let mut budget = LedgerBudget {
            committed_variables: u64::MAX - 5,
            committed_strings: 10,
            limit: 0,
        };
        assert_eq!(budget.total_committed(), u64::MAX);
        // 无上限软账本保持 saturating，不得在汇总/再记账时 debug panic 或 release 回绕。
        budget.try_charge(BudgetClass::Strings, 7).unwrap();
        assert_eq!(budget.committed(BudgetClass::Strings), 17);
        assert_eq!(budget.total_committed(), u64::MAX);
        let default = LedgerBudget::default();
        let explicit = LedgerBudget::new(0);
        assert_eq!(default.total_committed(), explicit.total_committed());
        assert_eq!(default.limit, explicit.limit);
    }
}

impl BudgetSink for LedgerBudget {
    fn try_charge(&mut self, class: BudgetClass, bytes: u64) -> Result<(), OutOfMem> {
        let total = self.total_committed();
        if self.limit > 0 && total.saturating_add(bytes) > self.limit {
            return Err(OutOfMem {
                class,
                requested: bytes,
                committed: total,
                limit: self.limit,
            });
        }
        *self.slot(class) = self.slot(class).saturating_add(bytes);
        Ok(())
    }

    fn uncharge(&mut self, class: BudgetClass, bytes: u64) {
        let slot = self.slot(class);
        *slot = slot.saturating_sub(bytes);
    }
}
