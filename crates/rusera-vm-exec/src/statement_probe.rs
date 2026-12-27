//! 语句级观测口（`proc/StatementProbe.kt`）。
//!
//! 每条真实 ERB 语句执行完毕后由运行时在 VM 线程同步回调一次；生产缺省 `None` = 零行为。
//! 回调实现不得阻塞、不得抛（探针异常由运行时折进吞口，不得反噬语句语义）。
//!
//! Rust 侧不照搬 Kotlin 的 `StmtEnv`/`StmtOutcome` 完整对象树（属 L3 `code`），只把
//! 计数器实际消费的 `pc` 与四种结局收敛成最小参数；接线到 KernelExec 语句出口时
//! 由调用点填入真实 pc/outcome/error。
// 锚：proc/StatementProbe.kt:44

use std::collections::HashSet;

use rusera_vm_types::ErbError;

/// 语句执行结局（对应 Kotlin `StmtOutcome` 的 Normal/Transfer/Stop/Unwind，`StatementProbe.kt:13`）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StmtOutcome {
    Normal,
    Transfer,
    Stop,
    Unwind,
}

/// 对象树通道（非扁平池）拿不到语句池下标时的哨兵（`StatementProbe.kt:71`）。
pub const NO_STMT_INDEX: i32 = -1;

/// 语句探针 trait（`StatementProbe.kt:44-45`）。
///
/// `op` = 语句函数码 ordinal；`index` = 语句池下标（对象树通道为 [`NO_STMT_INDEX`]）；
/// `pc` = marker 指令 pc（计数器的稳定键）；`outcome` 与 `error` 互斥（失败时 error 非空）。
pub trait StatementProbe {
    #[allow(clippy::too_many_arguments)]
    fn on_statement(
        &mut self,
        op: i32,
        index: i32,
        pc: i32,
        outcome: Option<StmtOutcome>,
        error: Option<&ErbError>,
        elapsed_ns: i64,
    );
}

/// 语句执行计数器（`StatementProbe.kt:94-115`）：区间过滤 + 按 pc 去重的执行计数。
///
/// 单 VM 线程顺序回调（ADR-003），读数无需同步；语句失败路径的回调也计入
/// （「执行过」≠「成功」，error 回调同样落 `executed_pcs`）。
pub struct StatementExecutionCounter {
    /// 区间下界（含），缺省 `i32::MIN`。
    pub pc_from_inclusive: i32,
    /// 区间上界（不含），缺省 `i32::MAX`。
    pub pc_to_exclusive: i32,
    /// 回调总次数（区间过滤后）。
    pub executions: u64,
    /// 执行过的 marker pc 集合（按 pc 去重）。
    pub executed_pcs: HashSet<i32>,
}

impl StatementExecutionCounter {
    pub fn new(pc_from_inclusive: i32, pc_to_exclusive: i32) -> Self {
        Self {
            pc_from_inclusive,
            pc_to_exclusive,
            executions: 0,
            executed_pcs: HashSet::new(),
        }
    }

    /// distinct 语句数（= 至少执行过一次的语句条数，`StatementProbe.kt:114`）。
    pub fn distinct_statements(&self) -> usize {
        self.executed_pcs.len()
    }
}

impl Default for StatementExecutionCounter {
    fn default() -> Self {
        Self::new(i32::MIN, i32::MAX)
    }
}

impl StatementProbe for StatementExecutionCounter {
    fn on_statement(
        &mut self,
        _op: i32,
        _index: i32,
        pc: i32,
        _outcome: Option<StmtOutcome>,
        _error: Option<&ErbError>,
        _elapsed_ns: i64,
    ) {
        if pc < self.pc_from_inclusive || pc >= self.pc_to_exclusive {
            return;
        }
        self.executions += 1;
        self.executed_pcs.insert(pc);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusera_vm_types::{ErbStr, ExecErrorKind};

    #[test]
    fn counter_dedups_pcs_and_filters_range() {
        // 锚：proc/StatementProbe.kt:106-114
        let mut c = StatementExecutionCounter::new(100, 200);
        // 同一 pc 执行多次只计一次 distinct，但 executions 每次累加。
        c.on_statement(1, 0, 100, Some(StmtOutcome::Normal), None, 10);
        c.on_statement(1, 0, 100, Some(StmtOutcome::Normal), None, 11);
        c.on_statement(2, 1, 150, Some(StmtOutcome::Transfer), None, 12);
        // 区间外（下界含、上界不含）忽略。
        c.on_statement(3, 2, 99, None, None, 1);
        c.on_statement(3, 2, 200, None, None, 1);
        assert_eq!(c.executions, 3);
        assert_eq!(c.distinct_statements(), 2);
        assert!(c.executed_pcs.contains(&100));
        assert!(c.executed_pcs.contains(&150));
    }

    #[test]
    fn counter_counts_error_callbacks() {
        // 锚：proc/StatementProbe.kt:91-92（失败路径回调也计入）。
        let mut c = StatementExecutionCounter::default();
        let err = ErbError::Exec {
            kind: ExecErrorKind::InvalidOperand,
            message: ErbStr::from_str("statement failed"),
            line: 42,
        };
        c.on_statement(7, NO_STMT_INDEX, 42, Some(StmtOutcome::Unwind), Some(&err), 5);
        assert_eq!(c.executions, 1);
        assert_eq!(c.distinct_statements(), 1);
        assert!(c.executed_pcs.contains(&42));
        assert_eq!(NO_STMT_INDEX, -1);
    }
}
