//! Kotlin→Rust 移植：`save/SaveTransaction.kt`（存档事务编排器，ERA Runtime 2.0 §8 / M1-5）。
//!
//! `SaveRecovery.plan`（[`crate::recovery::plan`]）是恢复判定唯一真源，本类只驱动它、不改判定：
//! 按固定写序把 PREPARED / BACKED_UP / COMMITTED 三态 journal 真正落到可恢复介质，逐成员三候选
//! SHA 对账，崩溃后把磁盘事实转成 [`MemberObservation`] 喂回 plan。恢复动作（换名/回滚/清理）
//! 由 [`SavePlanExecutor`] 执行；[`SaveTransaction::recover_and_execute`] 把 recover→plan→execute
//! 串成一组，替换上批 executor 的 encode/recover 注入缝（encode 用本模块 [`SaveTransaction::encode_journal`]）。
//!
//! 固定写序（`SaveTransaction.kt:199-345`）：两 `.part` → SHA → fsync → PREPARED journal →
//! 写 `.bak` 对 → 按旧 SHA 校验 → fsync → BACKED_UP journal → 定序替换目标 → 校验新配对 →
//! COMMITTED → 清理。空间预算峰值 = journal + 各成员 `.part`/`.bak` 字节，写第一份 `.part` 前放行。
//!
//! 事务身份闸：execute 只对**同一 transactionId** 的 COMMITTED journal 幂等；其它事务未完成
//! journal ⇒ 拒绝（先 recover）；其它事务 COMMITTED 残留 ⇒ 删 journal 后继续。
//!
//! 与 Kotlin 的差异（注入缝，非桩）：
//! - `SaveTransactionIo` 端口已在 [`crate::save_transaction_io`] 落地（失败即 `Err`，不折 Boolean）；
//! - SHA-256 哈希器显式注入（生产由宿主接 sha2 实现，测试用确定性假体）；
//! - `SaveDiagnostics` 为可选实例（[`crate::save_diagnostics::SaveDiagnostics`]）；
//! - journal 序列化是 RT2 自研形态（魔数 `0x4A525432`="JRT2"、版本 1；r16 已核对字段序与
//!   `SaveTransaction.kt:123-180` encode/decodeJournal 逐字段同构）。C# 原版存档为单文件原地覆盖、
//!   无 sidecar/journal/配对事务（`SaveTransaction.kt:27-32` 引 `VariableEvaluator.cs:2644-2686`），
//!   故「无 C# 锚」是原版事实而非待查疑云，权威 = 蓝图第 8 节 + `SaveRecovery` 顺序不变量。
//!   文件后缀由调用方决定：事务 journal = `.journal`（`FileSystemOps.kt:397`），侧车容器 = `.rt2`
//!   （`FileSystemOps.kt:395`）；本类不拼后缀。
//!
//! 锚点：`SaveTransaction.kt:44`（类）、`:199`（execute）、`:355`（recover）、`:399`（quarantine）、
//! `:133`（encodeJournal）、`:159`（decodeJournal）。

use crate::recovery::{
    plan as recovery_plan, CommitState, Journal, MemberJournal, MemberObservation, RecoveryPlan,
};
use crate::save_diagnostics::SaveDiagnostics;
use crate::save_plan_executor::{SaveExecutionResult, SavePlanError, SavePlanExecutor};
use crate::save_transaction_io::{
    sha256_hex, SaveTransactionIo, SaveTransactionIoError, AVAILABLE_UNKNOWN,
};

/// 事务编排错误（Kotlin 侧为 IllegalArgumentException / IOException；Rust 收口为 Result）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveTransactionErrorKind {
    Other,
    Io(crate::save_transaction_io::SaveIoErrorKind),
    Plan(crate::save_plan_executor::SavePlanStage),
}

#[derive(Debug)]
enum SaveTransactionErrorSource {
    Io(Box<SaveTransactionIoError>),
    Plan(Box<SavePlanError>),
}

#[derive(Debug)]
pub struct SaveTransactionError {
    kind: SaveTransactionErrorKind,
    message: String,
    source: Option<SaveTransactionErrorSource>,
}

impl SaveTransactionError {
    pub fn new(kind: SaveTransactionErrorKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into(), source: None }
    }
    pub fn kind(&self) -> SaveTransactionErrorKind { self.kind }
    pub fn message(&self) -> &str { &self.message }
    pub fn io_source(&self) -> Option<&SaveTransactionIoError> {
        match self.source.as_ref() { Some(SaveTransactionErrorSource::Io(e)) => Some(e), _ => None }
    }
    pub fn plan_source(&self) -> Option<&SavePlanError> {
        match self.source.as_ref() { Some(SaveTransactionErrorSource::Plan(e)) => Some(e), _ => None }
    }
}

impl std::fmt::Display for SaveTransactionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for SaveTransactionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self.source.as_ref() {
            Some(SaveTransactionErrorSource::Io(e)) => Some(e.as_ref()),
            Some(SaveTransactionErrorSource::Plan(e)) => Some(e.as_ref()),
            None => None,
        }
    }
}

impl From<SaveTransactionIoError> for SaveTransactionError {
    fn from(e: SaveTransactionIoError) -> Self {
        let kind = SaveTransactionErrorKind::Io(e.kind());
        let message = e.message().to_string();
        Self { kind, message, source: Some(SaveTransactionErrorSource::Io(Box::new(e))) }
    }
}
impl From<SavePlanError> for SaveTransactionError {
    fn from(e: SavePlanError) -> Self {
        let kind = SaveTransactionErrorKind::Plan(e.stage());
        let message = e.message().to_string();
        Self { kind, message, source: Some(SaveTransactionErrorSource::Plan(Box::new(e))) }
    }
}

/// 一次保存请求：逐成员旧/新字节与三路径（`SaveTransaction.kt:49`）。
#[derive(Debug, Clone)]
pub struct MemberSpec {
    pub target: String,
    pub part: String,
    pub bak: String,
    pub old_bytes: Vec<u8>,
    pub new_bytes: Vec<u8>,
}

impl MemberSpec {
    pub fn new(
        target: impl Into<String>,
        part: impl Into<String>,
        bak: impl Into<String>,
        old_bytes: Vec<u8>,
        new_bytes: Vec<u8>,
    ) -> Self {
        Self {
            target: target.into(),
            part: part.into(),
            bak: bak.into(),
            old_bytes,
            new_bytes,
        }
    }
}

/// 一次保存请求（`SaveTransaction.kt:57`）；构造期校验事务身份/世代/路径。
#[derive(Debug, Clone)]
pub struct SaveRequest {
    pub transaction_id: String,
    pub old_pair_generation: i64,
    pub new_pair_generation: i64,
    pub members: Vec<MemberSpec>,
}

impl SaveRequest {
    pub fn new(
        transaction_id: impl Into<String>,
        old_pair_generation: i64,
        new_pair_generation: i64,
        members: Vec<MemberSpec>,
    ) -> Result<Self, SaveTransactionError> {
        let transaction_id = transaction_id.into();
        if transaction_id.trim().is_empty() {
            return Err(SaveTransactionError::new(SaveTransactionErrorKind::Other, "transactionId 为空".to_string()));
        }
        if members.is_empty() || members.len() > 2 {
            return Err(SaveTransactionError::new(SaveTransactionErrorKind::Other, format!(
                "存档事务成员数必须是 1 或 2，实为 {}",
                members.len()
            )));
        }
        if new_pair_generation <= old_pair_generation {
            return Err(SaveTransactionError::new(SaveTransactionErrorKind::Other,
                "配对世代必须单调递增".to_string(),
            ));
        }
        let targets: Vec<&str> = members.iter().map(|m| m.target.as_str()).collect();
        let mut distinct = targets.clone();
        distinct.sort_unstable();
        distinct.dedup();
        if distinct.len() != targets.len() {
            return Err(SaveTransactionError::new(SaveTransactionErrorKind::Other, format!(
                "事务内 target 路径重复: {targets:?}"
            )));
        }
        for m in &members {
            if m.target == m.part || m.target == m.bak || m.part == m.bak {
                return Err(SaveTransactionError::new(SaveTransactionErrorKind::Other, format!(
                    "成员三路径必须互不相同: {}",
                    m.target
                )));
            }
        }
        Ok(Self {
            transaction_id,
            old_pair_generation,
            new_pair_generation,
            members,
        })
    }
}

/// execute 收口（`SaveTransaction.kt:78`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecuteResult {
    /// COMMITTED 已写、清理已做。
    Committed,
    /// 重入时磁盘已有同事务 COMMITTED journal：不重复写，只补清理。
    AlreadyCommitted,
    /// 空间预算不足：任何写入之前拒绝。
    Rejected { reason: String },
}

/// recover 收口（`SaveTransaction.kt:90`）。
#[derive(Debug, Clone)]
pub enum RecoveryResult {
    /// 盘上无 journal：根本没调用 plan。
    NoJournal,
    /// journal 撕裂/损坏解不开：交宿主隔离出口，不静默当无 journal。
    TornJournal { reason: String },
    /// 已解出 journal 与恢复计划。
    Decided { journal: Journal, plan: RecoveryPlan },
}

const JOURNAL_MAGIC: u32 = 0x4A52_5432;
const JOURNAL_VERSION: i32 = 1;
const MAX_TORN_COPIES: usize = 64;

const EV_BUDGET_OK: &str = "BUDGET_OK";
const EV_WRITE_PART: &str = "WRITE_PART";
const EV_VERIFY_PART: &str = "VERIFY_PART";
const EV_FSYNC_PART: &str = "FSYNC_PART";
const EV_JOURNAL_PREPARED: &str = "JOURNAL_PREPARED";
const EV_WRITE_BAK: &str = "WRITE_BAK";
const EV_VERIFY_BAK: &str = "VERIFY_BAK";
const EV_FSYNC_BAK: &str = "FSYNC_BAK";
const EV_JOURNAL_BACKED_UP: &str = "JOURNAL_BACKED_UP";
const EV_RENAME: &str = "RENAME";
const EV_VERIFY_TARGET: &str = "VERIFY_TARGET";
const EV_JOURNAL_COMMITTED: &str = "JOURNAL_COMMITTED";
const EV_CLEANUP: &str = "CLEANUP";
const EV_PLAN_INVOKED: &str = "PLAN_INVOKED";
const EV_IDEMPOTENT: &str = "IDEMPOTENT";

/// 存档事务编排器（`SaveTransaction.kt:44`）。
pub struct SaveTransaction<'a> {
    io: &'a dyn SaveTransactionIo,
    journal_path: String,
    hasher: &'a dyn Fn(&[u8]) -> String,
    diagnostics: Option<&'a SaveDiagnostics>,
    events: Vec<String>,
}

impl<'a> SaveTransaction<'a> {
    pub fn new(
        io: &'a dyn SaveTransactionIo,
        journal_path: impl Into<String>,
        hasher: &'a dyn Fn(&[u8]) -> String,
        diagnostics: Option<&'a SaveDiagnostics>,
    ) -> Result<Self, SaveTransactionError> {
        let journal_path = journal_path.into();
        if journal_path.trim().is_empty() {
            return Err(SaveTransactionError::new(SaveTransactionErrorKind::Other, "journal 路径为空".to_string()));
        }
        Ok(Self {
            io,
            journal_path,
            hasher,
            diagnostics,
            events: Vec::with_capacity(32),
        })
    }

    /// 运行时写序记录（`SaveTransaction.kt:104`）。
    pub fn trace(&self) -> Vec<String> {
        self.events.clone()
    }

    /// 把 Journal 确定性序列化为字节（`SaveTransaction.kt:133`，RT2 自研、无 C# 锚）。
    pub fn encode_journal(journal: &Journal) -> Result<Vec<u8>, SaveTransactionError> {
        let mut out = Vec::with_capacity(256);
        put_i32(&mut out, JOURNAL_MAGIC as i32);
        put_i32(&mut out, JOURNAL_VERSION);
        put_utf(&mut out, &journal.transaction_id)?;
        put_i64(&mut out, journal.old_pair_generation);
        put_i64(&mut out, journal.new_pair_generation);
        put_i32(&mut out, journal.commit_state as i32);
        put_i32(&mut out, journal.members.len() as i32);
        for m in &journal.members {
            put_utf(&mut out, &m.target)?;
            put_utf(&mut out, &m.part)?;
            put_utf(&mut out, &m.bak)?;
            put_utf(&mut out, &m.old_sha256)?;
            put_utf(&mut out, &m.new_sha256)?;
        }
        Ok(out)
    }

    /// 反序列化；字节损坏/形态不符一律 `Err`（不静默当无 journal）（`SaveTransaction.kt:159`）。
    pub fn decode_journal(bytes: &[u8]) -> Result<Journal, SaveTransactionError> {
        let mut r = Reader::new(bytes);
        if r.i32()? != JOURNAL_MAGIC as i32 {
            return Err(SaveTransactionError::new(SaveTransactionErrorKind::Other, "journal 魔数不符".to_string()));
        }
        if r.i32()? != JOURNAL_VERSION {
            return Err(SaveTransactionError::new(SaveTransactionErrorKind::Other, "journal 版本不支持".to_string()));
        }
        let tx = r.utf()?;
        let old_gen = r.i64()?;
        let new_gen = r.i64()?;
        let state_ord = r.i32()?;
        let state = match state_ord {
            0 => CommitState::Prepared,
            1 => CommitState::BackedUp,
            2 => CommitState::Committed,
            other => {
                return Err(SaveTransactionError::new(SaveTransactionErrorKind::Other, format!(
                    "journal commitState 越界: {other}"
                )))
            }
        };
        let count = r.i32()?;
        if !(1..=2).contains(&count) {
            return Err(SaveTransactionError::new(SaveTransactionErrorKind::Other, format!(
                "journal 成员数越界: {count}"
            )));
        }
        let mut members = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let target = r.utf()?;
            let part = r.utf()?;
            let bak = r.utf()?;
            let old_sha = r.utf()?;
            let new_sha = r.utf()?;
            members.push(
                MemberJournal::new(target, part, bak, &old_sha, &new_sha)
                    .map_err(|e| SaveTransactionError::new(SaveTransactionErrorKind::Other, e.0))?,
            );
        }
        if r.pos != bytes.len() {
            return Err(SaveTransactionError::new(SaveTransactionErrorKind::Other, "journal 尾部多余字节".to_string()));
        }
        Journal::new(tx, old_gen, new_gen, members, state).map_err(|e| SaveTransactionError::new(SaveTransactionErrorKind::Other, e.0))
    }

    /// 从磁盘读回当前 journal；不存在返回 `Ok(None)`（`SaveTransaction.kt:184`）。
    pub fn read_journal(&self) -> Result<Option<Journal>, SaveTransactionError> {
        match self.io.read(&self.journal_path)? {
            None => Ok(None),
            Some(bytes) => Ok(Some(Self::decode_journal(&bytes)?)),
        }
    }

    /// 本次事务峰值占用 = journal + 各成员 `.part`/`.bak` 字节（`SaveTransaction.kt:187`）。
    pub fn required_bytes(&self, request: &SaveRequest) -> Result<i64, SaveTransactionError> {
        let members = self.member_journals(request)?;
        let prepared = self.journal_of(request, CommitState::Prepared, members)?;
        let journal_bytes = Self::encode_journal(&prepared)?.len() as i64;
        let member_bytes: i64 = request
            .members
            .iter()
            .map(|m| m.new_bytes.len() as i64 + m.old_bytes.len() as i64)
            .sum();
        Ok(journal_bytes + member_bytes)
    }

    /// 按固定写序推进一次保存（`SaveTransaction.kt:199`）。
    pub fn execute(&mut self, request: &SaveRequest) -> Result<ExecuteResult, SaveTransactionError> {
        let members = self.member_journals(request)?;

        // 1. 空间预算：写第一份 .part 之前的唯一放行门。
        let required = self.required_bytes(request)?;
        let available = self.io.available_bytes();
        if available == AVAILABLE_UNKNOWN {
            self.note(
                "SAVETX",
                &self.journal_path,
                &format!(
                    "空间预算按未知放行 transactionId={} 需要={required}B",
                    request.transaction_id
                ),
            );
        }
        if available < required {
            let sizes = request
                .members
                .iter()
                .map(|m| format!("{}/{}", m.new_bytes.len(), m.old_bytes.len()))
                .collect::<Vec<_>>()
                .join(",");
            return Ok(ExecuteResult::Rejected {
                reason: format!(
                    "存档事务空间预算不足: transactionId={} 需要={required}B(journal + 两 .part + .bak) 可用={available}B 逐成员新/旧字节=[{sizes}]；已在任何写入之前拒绝，不产出半截事务",
                    request.transaction_id
                ),
            });
        }
        self.events.push(EV_BUDGET_OK.to_string());

        // 2. 事务身份 / 前置闸。
        let existing = match self.read_journal() {
            Ok(j) => j,
            Err(e) => {
                // 撕裂 journal：隔离后按无 journal 放行（本次整对重写并逐字节校验，顺手治愈）。
                if self.quarantine_torn_journal("SAVETX").is_none() {
                    return Ok(ExecuteResult::Rejected {
                        reason: format!(
                            "journal 不可解码且隔离失败: {}；拒绝覆盖不可判定现场（先恢复/隔离 journal 再保存）",
                            e.message()
                        ),
                    });
                }
                None
            }
        };
        if let Some(existing) = existing {
            match existing.commit_state {
                CommitState::Committed if existing.transaction_id == request.transaction_id => {
                    self.events.push(EV_IDEMPOTENT.to_string());
                    self.cleanup(request)?;
                    return Ok(ExecuteResult::AlreadyCommitted);
                }
                CommitState::Committed => {
                    // 其它事务已提交、残留 journal 只是清理没做完。
                    self.io.delete(&self.journal_path)?;
                }
                _ => {
                    return Ok(ExecuteResult::Rejected {
                        reason: format!(
                            "磁盘存在未完成事务 journal：transactionId={} state={:?}；必须先 recover 并由宿主执行恢复计划，再开始新的保存（拒绝覆盖可恢复状态）",
                            existing.transaction_id, existing.commit_state
                        ),
                    });
                }
            }
        }

        // 3. 两个 .part。
        for m in &request.members {
            self.io.write(&m.part, &m.new_bytes)?;
            self.events.push(EV_WRITE_PART.to_string());
        }
        // 4. SHA 校验 .part。
        for (m, j) in request.members.iter().zip(members.iter()) {
            let got = self
                .io
                .read(&m.part)?
                .map(|b| sha256_hex(&b, self.hasher));
            if got.as_deref() != Some(j.new_sha256.as_str()) {
                return Err(SaveTransactionError::new(SaveTransactionErrorKind::Other, format!(
                    ".part 指纹不符: {} 期望 {} 实测 {got:?}",
                    m.part, j.new_sha256
                )));
            }
            self.events.push(EV_VERIFY_PART.to_string());
        }
        // 5. fsync .part。
        for m in &request.members {
            self.io.fsync(&m.part)?;
            self.events.push(EV_FSYNC_PART.to_string());
        }
        // 6. PREPARED journal。
        let prepared = self.journal_of(request, CommitState::Prepared, members.clone())?;
        self.write_journal(&prepared, EV_JOURNAL_PREPARED)?;

        // 7. 写 .bak 对（旧版本字节）。
        for m in &request.members {
            self.io.write(&m.bak, &m.old_bytes)?;
            self.events.push(EV_WRITE_BAK.to_string());
        }
        // 8. 按旧 SHA 校验 .bak。
        for (m, j) in request.members.iter().zip(members.iter()) {
            let got = self
                .io
                .read(&m.bak)?
                .map(|b| sha256_hex(&b, self.hasher));
            if got.as_deref() != Some(j.old_sha256.as_str()) {
                return Err(SaveTransactionError::new(SaveTransactionErrorKind::Other, format!(
                    ".bak 指纹不符: {} 期望 {} 实测 {got:?}",
                    m.bak, j.old_sha256
                )));
            }
            self.events.push(EV_VERIFY_BAK.to_string());
        }
        // 9. fsync .bak。
        for m in &request.members {
            self.io.fsync(&m.bak)?;
            self.events.push(EV_FSYNC_BAK.to_string());
        }
        // 10. BACKED_UP journal。
        let backed = self.journal_of(request, CommitState::BackedUp, members.clone())?;
        self.write_journal(&backed, EV_JOURNAL_BACKED_UP)?;

        // 11. 定序替换目标。
        for m in &request.members {
            self.io.rename(&m.part, &m.target)?;
            self.events.push(EV_RENAME.to_string());
        }
        // 12. 校验新配对。
        for (m, j) in request.members.iter().zip(members.iter()) {
            let got = self
                .io
                .read(&m.target)?
                .map(|b| sha256_hex(&b, self.hasher));
            if got.as_deref() != Some(j.new_sha256.as_str()) {
                return Err(SaveTransactionError::new(SaveTransactionErrorKind::Other, format!(
                    "目标新配对指纹不符: {} 期望 {} 实测 {got:?}",
                    m.target, j.new_sha256
                )));
            }
            self.events.push(EV_VERIFY_TARGET.to_string());
        }
        // 13. COMMITTED。
        let committed = self.journal_of(request, CommitState::Committed, members)?;
        self.write_journal(&committed, EV_JOURNAL_COMMITTED)?;

        // 14. 清理。
        self.cleanup(request)?;
        Ok(ExecuteResult::Committed)
    }

    /// 崩溃恢复判定面（`SaveTransaction.kt:355`）；无 journal 直接 NoJournal，不调 plan。
    pub fn recover(&mut self) -> Result<RecoveryResult, SaveTransactionError> {
        let bytes = match self.io.read(&self.journal_path)? {
            None => return Ok(RecoveryResult::NoJournal),
            Some(b) => b,
        };
        self.recover_decoded(&bytes)
    }

    fn recover_decoded(&mut self, bytes: &[u8]) -> Result<RecoveryResult, SaveTransactionError> {
        let journal = match Self::decode_journal(bytes) {
            Ok(j) => j,
            Err(e) => return Ok(RecoveryResult::TornJournal { reason: e.message().to_string() }),
        };
        let mut observations = Vec::with_capacity(journal.members.len());
        for m in &journal.members {
            let part_sha = self
                .io
                .read(&m.part)?
                .map(|b| sha256_hex(&b, self.hasher));
            let target_sha = self
                .io
                .read(&m.target)?
                .map(|b| sha256_hex(&b, self.hasher));
            let bak_sha = self
                .io
                .read(&m.bak)?
                .map(|b| sha256_hex(&b, self.hasher));
            observations.push(
                MemberObservation::new(
                    &m.target,
                    part_sha.as_deref(),
                    target_sha.as_deref(),
                    bak_sha.as_deref(),
                )
                .map_err(|e| SaveTransactionError::new(SaveTransactionErrorKind::Other, e.0))?,
            );
        }
        self.events.push(EV_PLAN_INVOKED.to_string());
        let plan = recovery_plan(&journal, &observations).map_err(|e| SaveTransactionError::new(SaveTransactionErrorKind::Other, e.0))?;
        Ok(RecoveryResult::Decided { journal, plan })
    }

    /// 撕裂 journal 隔离出口：改名 `.torn`（重名 `.torn-1`…）保留取证，目标不动（`SaveTransaction.kt:399`）。
    pub fn quarantine_torn_journal(&mut self, op: &str) -> Option<String> {
        let mut quarantine = format!("{}.torn", self.journal_path);
        let mut n = 0usize;
        while self.io.read(&quarantine).ok().flatten().is_some() && n < MAX_TORN_COPIES {
            n += 1;
            quarantine = format!("{}.torn-{n}", self.journal_path);
        }
        if self.io.read(&quarantine).ok().flatten().is_some() {
            return None;
        }
        match self.io.rename(&self.journal_path, &quarantine) {
            Ok(()) => {
                self.note(
                    op,
                    &self.journal_path,
                    &format!("journal 不可解码，已隔离改名 → {quarantine}"),
                );
                Some(quarantine)
            }
            Err(e) => {
                self.report(op, &self.journal_path, "journal-quarantine", e.message());
                None
            }
        }
    }

    /// 用本事务的 journal 编码与哈希器构造恢复执行器（替换 executor 注入缝）。
    pub fn plan_executor(&self) -> Result<SavePlanExecutor<'_>, SavePlanError> {
        SavePlanExecutor::new(
            self.io,
            self.journal_path.clone(),
            &SaveTransaction::encode_journal,
            self.hasher,
        )
    }

    /// recover → plan → execute 一组（对应 Kotlin `SavePlanExecutor.recoverAndExecute`）。
    /// 撕裂 journal 先隔离再返回 [`SaveExecutionResult::TornQuarantined`]；Halt 零 I/O 原样返回。
    pub fn recover_and_execute(&mut self) -> Result<SaveExecutionResult, SaveTransactionError> {
        match self.recover()? {
            RecoveryResult::NoJournal => Ok(SaveExecutionResult::NoJournal),
            RecoveryResult::TornJournal { reason } => {
                match self.quarantine_torn_journal("SAVETX") {
                    Some(path) => Ok(SaveExecutionResult::TornQuarantined {
                        quarantine_path: path,
                    }),
                    None => Err(SaveTransactionError::new(SaveTransactionErrorKind::Other, format!(
                        "journal 撕裂且隔离失败: {reason}"
                    ))),
                }
            }
            RecoveryResult::Decided { journal, plan } => {
                let executor = self.plan_executor()?;
                Ok(executor.execute(&journal, &plan)?)
            }
        }
    }

    // ===== 内部 =====

    fn member_journals(&self, request: &SaveRequest) -> Result<Vec<MemberJournal>, SaveTransactionError> {
        request
            .members
            .iter()
            .map(|m| {
                let old_sha = sha256_hex(&m.old_bytes, self.hasher);
                let new_sha = sha256_hex(&m.new_bytes, self.hasher);
                MemberJournal::new(&m.target, &m.part, &m.bak, &old_sha, &new_sha)
                    .map_err(|e| SaveTransactionError::new(SaveTransactionErrorKind::Other, e.0))
            })
            .collect()
    }

    fn journal_of(
        &self,
        request: &SaveRequest,
        state: CommitState,
        members: Vec<MemberJournal>,
    ) -> Result<Journal, SaveTransactionError> {
        Journal::new(
            request.transaction_id.clone(),
            request.old_pair_generation,
            request.new_pair_generation,
            members,
            state,
        )
        .map_err(|e| SaveTransactionError::new(SaveTransactionErrorKind::Other, e.0))
    }

    fn write_journal(&mut self, journal: &Journal, event: &str) -> Result<(), SaveTransactionError> {
        let encoded = Self::encode_journal(journal)?;
        self.io.replace_atomic(&self.journal_path, &encoded)?;
        self.events.push(event.to_string());
        Ok(())
    }

    /// 清序 = `.part` → journal → `.bak`（`SaveTransaction.kt:445`）。
    fn cleanup(&mut self, request: &SaveRequest) -> Result<(), SaveTransactionError> {
        for m in &request.members {
            self.io.delete(&m.part)?;
        }
        self.io.delete(&self.journal_path)?;
        for m in &request.members {
            self.io.delete(&m.bak)?;
        }
        self.events.push(EV_CLEANUP.to_string());
        Ok(())
    }

    fn note(&self, op: &str, path: &str, detail: &str) {
        if let Some(d) = self.diagnostics {
            d.note(op, path, detail);
        }
    }

    fn report(&self, op: &str, path: &str, stage: &str, message: &str) {
        if let Some(d) = self.diagnostics {
            d.report(
                op,
                path,
                stage,
                "SaveTransactionIoError",
                Some(message),
                "",
                "",
            );
        }
    }
}

// ===== 极简大端字节编解码（journal 专用，RT2 自研形态） =====

fn put_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_be_bytes());
}
fn put_i64(out: &mut Vec<u8>, v: i64) {
    out.extend_from_slice(&v.to_be_bytes());
}
/// 对齐 `ByteWriter.writeUTF`（`SaveTransaction.kt:134`）：2 字节大端长度 + UTF-8 字节。
/// 路径/事务 id/SHA 均为 ASCII，与 modified UTF-8 逐字节等价；U+0000/增补平面不在此域。
fn put_utf(out: &mut Vec<u8>, s: &str) -> Result<(), SaveTransactionError> {
    let bytes = s.as_bytes();
    let length = u16::try_from(bytes.len()).map_err(|_| {
        SaveTransactionError::new(SaveTransactionErrorKind::Other, format!(
            "journal UTF 字段超 u16 长度：{} 字节（上限 65535）",
            bytes.len()
        ))
    })?;
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(b: &'a [u8]) -> Self {
        Self { b, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], SaveTransactionError> {
        if self.pos + n > self.b.len() {
            return Err(SaveTransactionError::new(SaveTransactionErrorKind::Other, "journal 字节截断".to_string()));
        }
        let s = &self.b[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    fn u16(&mut self) -> Result<u16, SaveTransactionError> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }
    fn i32(&mut self) -> Result<i32, SaveTransactionError> {
        let b = self.take(4)?;
        Ok(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn i64(&mut self) -> Result<i64, SaveTransactionError> {
        let b = self.take(8)?;
        Ok(i64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
    fn utf(&mut self) -> Result<String, SaveTransactionError> {
        let len = self.u16()? as usize;
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec())
            .map_err(|e| SaveTransactionError::new(SaveTransactionErrorKind::Other, format!("journal UTF 非法: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::save_transaction_io::MemorySaveTransactionIo;

    /// 事务回归使用全仓唯一 FIPS 180-4 实现，不再维护本地哈希核或测试假摘要。
    fn test_hasher(b: &[u8]) -> String {
        rusera_vm_types::sha256::sha256_hex(b)
    }

    fn request() -> SaveRequest {
        SaveRequest::new(
            "tx1",
            1,
            2,
            vec![MemberSpec::new(
                "save0.sav",
                "save0.sav.part",
                "save0.sav.bak",
                b"OLD".to_vec(),
                b"NEW".to_vec(),
            )],
        )
        .unwrap()
    }

    fn make_tx<'a>(io: &'a MemorySaveTransactionIo) -> SaveTransaction<'a> {
        SaveTransaction::new(io, "save0.sav.rt2", &test_hasher, None).unwrap()
    }

    #[test]
    fn execute_committed_writes_ordered_journal_and_cleans() {
        let io = MemorySaveTransactionIo::new();
        let mut tx = make_tx(&io);
        let result = tx.execute(&request()).unwrap();
        assert_eq!(result, ExecuteResult::Committed);
        // 目标已是新字节；.part/.bak/journal 清理。
        assert_eq!(io.file_bytes("save0.sav"), Some(b"NEW".to_vec()));
        assert!(io.file_bytes("save0.sav.part").is_none());
        assert!(io.file_bytes("save0.sav.bak").is_none());
        assert!(io.file_bytes("save0.sav.rt2").is_none());
        // 写序钉：PREPARED 先于 BACKED_UP 先于 COMMITTED，RENAME 在 BACKED_UP 之后。
        let trace = tx.trace();
        let pos = |e: &str| trace.iter().position(|x| x == e).unwrap();
        assert!(pos(EV_JOURNAL_PREPARED) < pos(EV_JOURNAL_BACKED_UP));
        assert!(pos(EV_JOURNAL_BACKED_UP) < pos(EV_RENAME));
        assert!(pos(EV_RENAME) < pos(EV_JOURNAL_COMMITTED));
        assert!(pos(EV_JOURNAL_COMMITTED) < pos(EV_CLEANUP));
    }

    #[test]
    fn same_tx_committed_is_idempotent() {
        let io = MemorySaveTransactionIo::new();
        // 预置同事务 COMMITTED journal + 已替换目标。
        let journal = Journal::new(
            "tx1",
            1,
            2,
            vec![MemberJournal::new(
                "save0.sav",
                "save0.sav.part",
                "save0.sav.bak",
                &test_hasher(b"OLD"),
                &test_hasher(b"NEW"),
            )
            .unwrap()],
            CommitState::Committed,
        )
        .unwrap();
        io.seed("save0.sav.rt2", &SaveTransaction::encode_journal(&journal).unwrap());
        io.seed("save0.sav", b"NEW");
        let mut tx = make_tx(&io);
        let result = tx.execute(&request()).unwrap();
        assert_eq!(result, ExecuteResult::AlreadyCommitted);
        assert!(io.file_bytes("save0.sav.rt2").is_none());
    }

    #[test]
    fn oversized_journal_path_returns_error_instead_of_panicking_in_utf_encoder() {
        let long_target = "x".repeat(65_536);
        let member = MemberJournal::new(
            long_target.clone(),
            format!("{long_target}.part"),
            format!("{long_target}.bak"),
            &test_hasher(b"OLD"),
            &test_hasher(b"NEW"),
        )
        .unwrap();
        let journal = Journal::new(
            "tx-overlong",
            1,
            2,
            vec![member],
            CommitState::Prepared,
        )
        .unwrap();
        let error = SaveTransaction::encode_journal(&journal).expect_err("must be Result error");
        assert!(error.message().contains("65535") && error.message().contains("65536"), "{error}");
    }

    #[test]
    fn unfinished_journal_rejects_new_transaction() {
        let io = MemorySaveTransactionIo::new();
        let journal = Journal::new(
            "tx-old",
            1,
            2,
            vec![MemberJournal::new(
                "save0.sav",
                "save0.sav.part",
                "save0.sav.bak",
                &test_hasher(b"OLD"),
                &test_hasher(b"NEW"),
            )
            .unwrap()],
            CommitState::Prepared,
        )
        .unwrap();
        io.seed("save0.sav.rt2", &SaveTransaction::encode_journal(&journal).unwrap());
        let mut tx = make_tx(&io);
        let result = tx.execute(&request()).unwrap();
        assert!(matches!(result, ExecuteResult::Rejected { .. }));
        // 未完成 journal 原样保留。
        assert!(io.file_bytes("save0.sav.rt2").is_some());
    }

    #[test]
    fn recover_and_execute_roll_forward_and_torn_quarantine() {
        // RollForward：BACKED_UP journal + 有效 .part，目标缺失。
        let io = MemorySaveTransactionIo::new();
        let journal = Journal::new(
            "tx1",
            1,
            2,
            vec![MemberJournal::new(
                "save0.sav",
                "save0.sav.part",
                "save0.sav.bak",
                &test_hasher(b"OLD"),
                &test_hasher(b"NEW"),
            )
            .unwrap()],
            CommitState::BackedUp,
        )
        .unwrap();
        io.seed("save0.sav.rt2", &SaveTransaction::encode_journal(&journal).unwrap());
        io.seed("save0.sav.part", b"NEW");
        io.seed("save0.sav.bak", b"OLD");
        let mut tx = make_tx(&io);
        let result = tx.recover_and_execute().unwrap();
        assert_eq!(result, SaveExecutionResult::RolledForward { moved: 1 });
        assert_eq!(io.file_bytes("save0.sav"), Some(b"NEW".to_vec()));
        assert!(io.file_bytes("save0.sav.rt2").is_none());

        // 撕裂 journal：recover 判 Torn，recover_and_execute 隔离改名。
        let io2 = MemorySaveTransactionIo::new();
        io2.seed("save0.sav.rt2", b"not-a-journal-\x00\xff");
        let mut tx2 = make_tx(&io2);
        let result2 = tx2.recover_and_execute().unwrap();
        assert!(matches!(result2, SaveExecutionResult::TornQuarantined { .. }));
        assert!(io2.file_bytes("save0.sav.rt2").is_none());
        assert!(io2.file_bytes("save0.sav.rt2.torn").is_some());
    }
}
