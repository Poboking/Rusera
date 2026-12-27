//! 崩溃恢复动作执行器（`SavePlanExecutor.kt:34-169` 的 Rust 侧移植）。
//!
//! `SaveRecovery.plan` 是唯一判定真源；本执行器只把计划落成磁盘动作、不再判断：
//! 不重读 SHA、不另判一套、不因执行结果改选计划。动作全部经 [`SaveTransactionIo`]，
//! 纯 std、可注入、无静态可变全局；生产 I/O 与 `SaveTransaction` 编排归宿主/后续波次接线。
//!
//! 与 Kotlin 的注入差异（不建桩、不假翻牌）：
//! - `SaveTransaction.encodeJournal` 已在 [`crate::save_transaction::SaveTransaction::encode_journal`]
//!   落地；[`crate::save_transaction::SaveTransaction::plan_executor`] 把它与哈希器接进本执行器，
//!   测试/旧装配仍可经 [`SavePlanExecutor::new`] 显式注入 `encode_journal`/`hasher`；
//! - `sha256Hex` 的 `HashingPort` 以 `hasher` 闭包注入（见 [`crate::save_transaction_io::sha256_hex`]）。
//!
//! 各计划崩溃安全写序（`SavePlanExecutor.kt:15-32`）：
//! - `KeepOld`：删残件 → 删 journal（删除幂等，中途崩溃下轮重判）。
//! - `RollForward`：先完成剩余换名 → 补写 COMMITTED（已是 COMMITTED 则跳过）→ 删清理面 → 删 journal。
//! - `RollBack`：先删全部 `.part` → `read+write+fsync` 从 `.bak` 复制回目标并回读指纹校验 →
//!   删 journal → 删清理面；`.bak` 在 journal 删除前始终保留。
//! - `Halt`：零 I/O，原样返回原因。
//!
//! 锚点：`SavePlanExecutor.kt:34`（类）、`:43`（`ExecutionResult`）、`:71`（`execute`）、
//! `:116`（`restoreCopy`）、`:134`（`writeCommitted`）。
//! `recoverAndExecute`（`SavePlanExecutor.kt:153`）已由
//! [`crate::save_transaction::SaveTransaction::recover_and_execute`] 成组落地
//! （recover → plan → 本执行器 execute；撕裂 journal 先 quarantine 再返回 `TornQuarantined`）。

use std::collections::HashMap;

use crate::recovery::{CommitState, Journal, Move, RecoveryPlan};
use crate::save_transaction::SaveTransactionError;
use crate::save_transaction_io::{sha256_hex, SaveTransactionIo, SaveTransactionIoError};

/// 一次恢复执行的收口（`SavePlanExecutor.kt:43-64`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveExecutionResult {
    /// 盘上本来就没有 journal：不属于恢复管辖，旧档原样。
    NoJournal,
    /// PREPARED 未越界：旧档原样，残件已清。
    KeptOld,
    /// 向前补完：换名 `moved` 件、COMMITTED 已写、清理与 journal 删除完成。
    RolledForward { moved: usize },
    /// 整对回滚：从 `.bak` 恢复 `restored` 件、清理与 journal 删除完成。
    RolledBack { restored: usize },
    /// 介质损坏：零动作、原样报告。
    Halted { reason: String },
    /// journal 撕裂已隔离改名（`.torn` 后缀）：目标不动、旧档放行（由 recoverAndExecute 产出）。
    TornQuarantined { quarantine_path: String },
}

/// 计划构造、执行或回滚校验失败的结构化阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavePlanStage {
    EmptyJournalPath,
    RollbackSourceMissing,
    RollbackTargetNotInJournal,
    RollbackReadBackMissing,
    RollbackFingerprintMismatch,
    JournalEncode,
    /// 来自事务 I/O 端口的错误；具体操作种类保留在 `SaveIoErrorKind`。
    PortIo(crate::save_transaction_io::SaveIoErrorKind),
}

/// 执行期失败（Kotlin 侧为直接抛出的 `IllegalStateException`/I/O 异常；Rust 收口为 Result）。
#[derive(Debug)]
pub struct SavePlanError {
    stage: SavePlanStage,
    message: String,
    source: Option<Box<SaveTransactionIoError>>,
}

impl SavePlanError {
    pub fn new(stage: SavePlanStage, message: impl Into<String>) -> Self {
        Self { stage, message: message.into(), source: None }
    }
    pub fn from_io(stage: SavePlanStage, error: SaveTransactionIoError) -> Self {
        Self { stage, message: error.message().to_string(), source: Some(Box::new(error)) }
    }
    pub fn stage(&self) -> SavePlanStage { self.stage }
    pub fn message(&self) -> &str { &self.message }
    pub fn io_source(&self) -> Option<&SaveTransactionIoError> {
        self.source.as_deref()
    }
}

impl std::fmt::Display for SavePlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SavePlanError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source.as_deref().map(|error| error as &(dyn std::error::Error + 'static))
    }
}

impl From<SaveTransactionIoError> for SavePlanError {
    fn from(e: SaveTransactionIoError) -> Self {
        let stage = SavePlanStage::PortIo(e.kind());
        SavePlanError::from_io(stage, e)
    }
}

/// 崩溃恢复动作执行器（`SavePlanExecutor.kt:34`）。
pub struct SavePlanExecutor<'a> {
    io: &'a dyn SaveTransactionIo,
    journal_path: String,
    /// 序列化 journal 为磁盘字节（对应 `SaveTransaction.encodeJournal`）；由装配方传入，plan executor 已在 `write_committed` 实际调用。
    encode_journal: &'a dyn Fn(&Journal) -> Result<Vec<u8>, SaveTransactionError>,
    /// 事务侧 SHA-256 文本（对应 `defaultHashingPort().sha256Hex`）。
    hasher: &'a dyn Fn(&[u8]) -> String,
}

impl<'a> SavePlanExecutor<'a> {
    /// 构造并校验 journal 路径非空（`SavePlanExecutor.kt:38-40`）。
    pub fn new(
        io: &'a dyn SaveTransactionIo,
        journal_path: impl Into<String>,
        encode_journal: &'a dyn Fn(&Journal) -> Result<Vec<u8>, SaveTransactionError>,
        hasher: &'a dyn Fn(&[u8]) -> String,
    ) -> Result<Self, SavePlanError> {
        let journal_path = journal_path.into();
        if journal_path.trim().is_empty() {
            return Err(SavePlanError::new(SavePlanStage::EmptyJournalPath, "journal 路径为空"));
        }
        Ok(Self {
            io,
            journal_path,
            encode_journal,
            hasher,
        })
    }

    /// 按 `plan` 执行磁盘动作；`journal` 必须就是产出该计划的 journal（`SavePlanExecutor.kt:71`）。
    ///
    /// 任何 I/O 失败直接返回 `Err`：已落盘的 journal 状态仍可判定，下一次恢复按同一判定重做。
    pub fn execute(
        &self,
        journal: &Journal,
        plan: &RecoveryPlan,
    ) -> Result<SaveExecutionResult, SavePlanError> {
        match plan {
            RecoveryPlan::Halt { reason } => Ok(SaveExecutionResult::Halted {
                reason: reason.clone(),
            }),

            RecoveryPlan::KeepOld { discard } => {
                for path in discard {
                    self.io.delete(path)?;
                }
                self.io.delete(&self.journal_path)?;
                Ok(SaveExecutionResult::KeptOld)
            }

            RecoveryPlan::RollForward { moves, cleanup } => {
                for mv in moves {
                    self.io.rename(&mv.from, &mv.to)?;
                }
                if journal.commit_state != CommitState::Committed {
                    self.write_committed(journal)?;
                }
                for path in cleanup {
                    self.io.delete(path)?;
                }
                self.io.delete(&self.journal_path)?;
                Ok(SaveExecutionResult::RolledForward { moved: moves.len() })
            }

            RecoveryPlan::RollBack { restores, cleanup } => {
                // 先删全部 .part：否则回滚途中崩溃，仍有效的 .part 可能让下轮改走向前补完。
                for member in &journal.members {
                    self.io.delete(&member.part)?;
                }
                // 回滚期望指纹按目标路径对表：plan.restores 由 journal.members 产出
                // （SaveRecovery.kt:230 members.map { Move(it.bak, it.target) }）。
                let expected_sha_by_target: HashMap<String, String> = journal
                    .members
                    .iter()
                    .map(|m| (m.target.clone(), m.old_sha256.clone()))
                    .collect();
                for mv in restores {
                    self.restore_copy(mv, &expected_sha_by_target)?;
                }
                self.io.delete(&self.journal_path)?;
                for path in cleanup {
                    self.io.delete(path)?;
                }
                Ok(SaveExecutionResult::RolledBack {
                    restored: restores.len(),
                })
            }
        }
    }

    /// 回滚源先复制、后随 journal 一起丢弃；复制期崩溃可由下轮从仍在的 `.bak` 重做
    /// （`SavePlanExecutor.kt:116`）。写入后按 `oldSha256` 回读校验，不符即 `Err`。
    fn restore_copy(
        &self,
        mv: &Move,
        expected_sha_by_target: &HashMap<String, String>,
    ) -> Result<(), SavePlanError> {
        let bytes = self
            .io
            .read(&mv.from)?
            .ok_or_else(|| SavePlanError::new(SavePlanStage::RollbackSourceMissing, format!("回滚源缺失: {}（判定后介质变化，fail-closed）", mv.from)))?;
        self.io.write(&mv.to, &bytes)?;
        self.io.fsync(&mv.to)?;
        let expected = expected_sha_by_target.get(&mv.to).ok_or_else(|| {
            SavePlanError::new(SavePlanStage::RollbackTargetNotInJournal, format!("回滚目标不在 journal 成员表内: {}（fail-closed）", mv.to))
        })?;
        let written = self
            .io
            .read(&mv.to)?
            .ok_or_else(|| SavePlanError::new(SavePlanStage::RollbackReadBackMissing, format!("回滚写入后目标不可读: {}（fail-closed）", mv.to)))?;
        let got = sha256_hex(&written, self.hasher);
        if &got != expected {
            return Err(SavePlanError::new(SavePlanStage::RollbackFingerprintMismatch, format!(
                "回滚写入指纹不符: {} 期望 {} 实测 {}（写入未完整落盘；journal 与 .bak 保留，下一次恢复按同一判定重做）",
                mv.to, expected, got
            )));
        }
        Ok(())
    }

    /// 补写 COMMITTED journal（`SavePlanExecutor.kt:134`）；编码经注入闭包。
    fn write_committed(&self, journal: &Journal) -> Result<(), SavePlanError> {
        let committed = Journal {
            transaction_id: journal.transaction_id.clone(),
            old_pair_generation: journal.old_pair_generation,
            new_pair_generation: journal.new_pair_generation,
            members: journal.members.clone(),
            commit_state: CommitState::Committed,
        };
        let encoded = (self.encode_journal)(&committed).map_err(|error| SavePlanError::new(SavePlanStage::JournalEncode, error.message()))?;
        self.io.replace_atomic(&self.journal_path, &encoded)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recovery::MemberJournal;
    use crate::save_transaction_io::MemorySaveTransactionIo;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn sha64(c: char) -> String {
        std::iter::repeat(c).take(64).collect()
    }

    fn member() -> MemberJournal {
        MemberJournal::new(
            "save0.sav",
            "save0.sav.part",
            "save0.sav.bak",
            &sha64('0'),
            &sha64('1'),
        )
        .unwrap()
    }

    fn journal(state: CommitState) -> Journal {
        Journal::new("tx1", 1, 2, vec![member()], state).unwrap()
    }

    fn noop_encode(_j: &Journal) -> Result<Vec<u8>, SaveTransactionError> {
        Ok(b"J".to_vec())
    }

    fn const_hasher(_b: &[u8]) -> String {
        sha64('0')
    }

    #[test]
    fn keep_old_deletes_discard_and_journal() {
        let io = MemorySaveTransactionIo::new();
        io.seed("save0.sav.part", b"p");
        io.seed("save0.sav.rt2", b"j");
        let executor =
            SavePlanExecutor::new(&io, "save0.sav.rt2", &noop_encode, &const_hasher).unwrap();
        let plan = RecoveryPlan::KeepOld {
            discard: vec!["save0.sav.part".to_string()],
        };
        let result = executor
            .execute(&journal(CommitState::Prepared), &plan)
            .unwrap();
        assert_eq!(result, SaveExecutionResult::KeptOld);
        assert!(io.file_bytes("save0.sav.part").is_none());
        assert!(io.file_bytes("save0.sav.rt2").is_none());
    }

    #[test]
    fn roll_forward_renames_and_writes_committed() {
        let io = MemorySaveTransactionIo::new();
        io.seed("save0.sav.part", b"NEW");
        io.seed("save0.sav.rt2", b"oldj");
        let seen_state = Rc::new(RefCell::new(None::<CommitState>));
        let encoded_seen = Rc::new(RefCell::new(Vec::<u8>::new()));
        let seen = seen_state.clone();
        let encoded = encoded_seen.clone();
        let encode = move |j: &Journal| {
            *seen.borrow_mut() = Some(j.commit_state);
            let out = b"COMMITTED".to_vec();
            *encoded.borrow_mut() = out.clone();
            Ok(out)
        };
        let executor =
            SavePlanExecutor::new(&io, "save0.sav.rt2", &encode, &const_hasher).unwrap();
        let plan = RecoveryPlan::RollForward {
            moves: vec![Move {
                from: "save0.sav.part".to_string(),
                to: "save0.sav".to_string(),
            }],
            cleanup: vec![],
        };
        let result = executor
            .execute(&journal(CommitState::BackedUp), &plan)
            .unwrap();
        assert_eq!(result, SaveExecutionResult::RolledForward { moved: 1 });
        assert_eq!(io.file_bytes("save0.sav"), Some(b"NEW".to_vec()));
        // COMMITTED 补写后 journal 在收尾被删除；编码内容经闭包捕获核对。
        assert!(io.file_bytes("save0.sav.rt2").is_none());
        assert_eq!(*encoded_seen.borrow(), b"COMMITTED");
        assert_eq!(*seen_state.borrow(), Some(CommitState::Committed));
        let events = io.events();
        assert!(events
            .iter()
            .any(|e| e == "rename:save0.sav.part->save0.sav"));
        assert!(events.iter().any(|e| e == "write:save0.sav.rt2"));
        assert!(events.iter().any(|e| e == "fsync:save0.sav.rt2"));
        assert_eq!(events.last().map(String::as_str), Some("delete:save0.sav.rt2"));
    }

    #[test]
    fn roll_back_restores_and_rejects_bad_sha() {
        // 正常回滚：.bak → 目标，.part/journal 删除，.bak 保留（轮转归 M1-2）。
        let io = MemorySaveTransactionIo::new();
        io.seed("save0.sav.bak", b"OLD");
        io.seed("save0.sav.part", b"P");
        io.seed("save0.sav.rt2", b"j");
        let executor =
            SavePlanExecutor::new(&io, "save0.sav.rt2", &noop_encode, &const_hasher).unwrap();
        let plan = RecoveryPlan::RollBack {
            restores: vec![Move {
                from: "save0.sav.bak".to_string(),
                to: "save0.sav".to_string(),
            }],
            cleanup: vec![],
        };
        let result = executor
            .execute(&journal(CommitState::Committed), &plan)
            .unwrap();
        assert_eq!(result, SaveExecutionResult::RolledBack { restored: 1 });
        assert_eq!(io.file_bytes("save0.sav"), Some(b"OLD".to_vec()));
        assert!(io.file_bytes("save0.sav.part").is_none());
        assert!(io.file_bytes("save0.sav.rt2").is_none());
        assert!(io.file_bytes("save0.sav.bak").is_some());

        // 指纹不符 fail-closed：journal 与 .bak 保留，下轮可重做。
        let io2 = MemorySaveTransactionIo::new();
        io2.seed("save0.sav.bak", b"OLD");
        io2.seed("save0.sav.rt2", b"j");
        let bad_hasher = |_b: &[u8]| sha64('f');
        let executor2 =
            SavePlanExecutor::new(&io2, "save0.sav.rt2", &noop_encode, &bad_hasher).unwrap();
        let err = executor2
            .execute(&journal(CommitState::Committed), &plan)
            .unwrap_err();
        assert_eq!(err.stage(), SavePlanStage::RollbackFingerprintMismatch);
        assert_eq!(err.message(), err.to_string());
        assert!(err.message().contains("指纹不符"), "{}", err.message());
        assert!(io2.file_bytes("save0.sav.rt2").is_some());
        assert!(io2.file_bytes("save0.sav.bak").is_some());
    }

    #[test]
    fn plan_error_preserves_io_stage_message_and_source_chain() {
        use std::error::Error;
        let io_error = SaveTransactionIoError::with_source(
            crate::save_transaction_io::SaveIoErrorKind::Rename,
            std::io::Error::new(std::io::ErrorKind::PermissionDenied, "rename denied"),
        );
        let original = io_error.message().to_string();
        let plan_error = SavePlanError::from(io_error);
        assert_eq!(plan_error.message(), original);
        assert_eq!(plan_error.to_string(), original);
        assert_eq!(plan_error.stage(), SavePlanStage::PortIo(crate::save_transaction_io::SaveIoErrorKind::Rename));
        assert!(plan_error.source().is_some());
        assert_eq!(plan_error.io_source().unwrap().kind(), crate::save_transaction_io::SaveIoErrorKind::Rename);
        assert_eq!(plan_error.io_source().unwrap().io_source().unwrap().kind(), std::io::ErrorKind::PermissionDenied);
        let empty = SavePlanExecutor::new(&MemorySaveTransactionIo::new(), "  ", &|_| unreachable!(), &|_| unreachable!()).err().unwrap();
        assert_eq!(empty.stage(), SavePlanStage::EmptyJournalPath);
        assert_eq!(empty.message(), "journal 路径为空");
        assert!(empty.source().is_none());
    }
}
