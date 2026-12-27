//! 存档事务恢复判定核心（`SaveRecovery.kt:1-263` 的 Rust 侧纯函数移植）。
//!
//! `saveNN.sav` + `saveNN.sav.rt2` 是一个逻辑存档：崩溃后按磁盘上的 journal
//! 与逐成员观测（`.part` / 目标 / `.bak` 三候选 SHA-256）产出 [`RecoveryPlan`]，
//! 执行者只做动作、不再判断。本模块不碰文件系统、不持全局状态；输入由调用方
//! 观测后喂入，校验失败一律返回 [`RecoveryError`]（对应 Kotlin `IllegalArgumentException`），
//! 不 panic、不静默兜底。
//!
//! 锚点：`SaveRecovery.kt:56-263`（`CommitState` / `MemberJournal` / `Journal` /
//! `MemberObservation` / `Move` / `RecoveryPlan` / `plan` / `hasSpaceBudget` / `normalizeSha`）。

/// 入参校验失败（Kotlin `IllegalArgumentException` 的 Rust 形态）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryError(pub String);

impl std::fmt::Display for RecoveryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RecoveryError {}

fn invalid(message: impl Into<String>) -> RecoveryError {
    RecoveryError(message.into())
}

/// journal 的提交状态：语义 = 「已经完成了哪一步」，不是「打算做哪一步」
/// （`SaveRecovery.kt:58-68`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitState {
    /// 两个 `.part` 已落盘并校验；目标一个都没动，`.bak` 对未必完整。
    Prepared,
    /// 旧 `.bak` 对已落盘并按旧 SHA 校验；目标可能已被部分替换。
    BackedUp,
    /// 两个目标都已替换为新版本并校验；只剩清理。
    Committed,
}

/// 一个事务成员（sav 或 rt2）的路径与新旧指纹（`SaveRecovery.kt:76-94`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberJournal {
    pub target: String,
    pub part: String,
    pub bak: String,
    pub old_sha256: String,
    pub new_sha256: String,
}

impl MemberJournal {
    /// 构造期校验并归一 SHA（小写）。校验顺序同 Kotlin：先归一 old/new，再查
    /// 路径非空与三路径互不相同。
    pub fn new(
        target: impl Into<String>,
        part: impl Into<String>,
        bak: impl Into<String>,
        old_sha256: &str,
        new_sha256: &str,
    ) -> Result<Self, RecoveryError> {
        let target = target.into();
        let part = part.into();
        let bak = bak.into();
        let old_sha256 = normalize_sha(old_sha256, &format!("{target} 旧指纹"))?;
        let new_sha256 = normalize_sha(new_sha256, &format!("{target} 新指纹"))?;
        if target.trim().is_empty() {
            return Err(invalid("成员 target 路径为空"));
        }
        if part.trim().is_empty() {
            return Err(invalid("成员 part 路径为空"));
        }
        if bak.trim().is_empty() {
            return Err(invalid("成员 bak 路径为空"));
        }
        if target == part || target == bak || part == bak {
            return Err(invalid(format!(
                "成员三路径必须互不相同: target={target} part={part} bak={bak}"
            )));
        }
        Ok(Self {
            target,
            part,
            bak,
            old_sha256,
            new_sha256,
        })
    }
}

/// 事务 journal：成员数恒 1 或 2（`SaveRecovery.kt:102-120`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Journal {
    pub transaction_id: String,
    pub old_pair_generation: i64,
    pub new_pair_generation: i64,
    pub members: Vec<MemberJournal>,
    pub commit_state: CommitState,
}

impl Journal {
    pub fn new(
        transaction_id: impl Into<String>,
        old_pair_generation: i64,
        new_pair_generation: i64,
        members: Vec<MemberJournal>,
        commit_state: CommitState,
    ) -> Result<Self, RecoveryError> {
        let transaction_id = transaction_id.into();
        if transaction_id.trim().is_empty() {
            return Err(invalid("transactionId 为空"));
        }
        if members.is_empty() || members.len() > 2 {
            return Err(invalid(format!(
                "存档事务成员数必须是 1 或 2，实为 {}",
                members.len()
            )));
        }
        if new_pair_generation <= old_pair_generation {
            return Err(invalid(format!(
                "配对世代必须单调递增: old={old_pair_generation} new={new_pair_generation}"
            )));
        }
        let targets: Vec<&str> = members.iter().map(|m| m.target.as_str()).collect();
        let mut distinct = targets.clone();
        distinct.sort_unstable();
        distinct.dedup();
        if distinct.len() != targets.len() {
            let listed: Vec<&str> = targets.clone();
            return Err(invalid(format!(
                "事务内 target 路径重复: [{}]",
                listed.join(", ")
            )));
        }
        Ok(Self {
            transaction_id,
            old_pair_generation,
            new_pair_generation,
            members,
            commit_state,
        })
    }
}

/// 调用方对某成员三个候选文件（`.part` / 目标 / `.bak`）的观测结果
/// （`SaveRecovery.kt:128-137`）。`None` = 不存在或读不出。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberObservation {
    pub target: String,
    pub part_sha: Option<String>,
    pub target_sha: Option<String>,
    pub bak_sha: Option<String>,
}

impl MemberObservation {
    pub fn new(
        target: impl Into<String>,
        part_sha256: Option<&str>,
        target_sha256: Option<&str>,
        bak_sha256: Option<&str>,
    ) -> Result<Self, RecoveryError> {
        let target = target.into();
        let part_sha = match part_sha256 {
            Some(raw) => Some(normalize_sha(raw, &format!("{target} .part 指纹"))?),
            None => None,
        };
        let target_sha = match target_sha256 {
            Some(raw) => Some(normalize_sha(raw, &format!("{target} 目标指纹"))?),
            None => None,
        };
        let bak_sha = match bak_sha256 {
            Some(raw) => Some(normalize_sha(raw, &format!("{target} .bak 指纹"))?),
            None => None,
        };
        Ok(Self {
            target,
            part_sha,
            target_sha,
            bak_sha,
        })
    }
}

/// 一次换名/回滚动作：把 `from` 的字节放到 `to`（`SaveRecovery.kt:140`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Move {
    pub from: String,
    pub to: String,
}

/// 恢复判定产出；执行者只做动作，不再判断（`SaveRecovery.kt:143-170`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryPlan {
    /// PREPARED 但未 BACKED_UP：保留旧档、丢弃残件。
    KeepOld { discard: Vec<String> },
    /// 全成员都有有效新副本：向前补完。
    RollForward { moves: Vec<Move>, cleanup: Vec<String> },
    /// 任一成员无有效新副本：整对从 `.bak` 回滚。
    RollBack { restores: Vec<Move>, cleanup: Vec<String> },
    /// 介质损坏 / journal 与磁盘事实矛盾到无法安全恢复：停止并报告。
    Halt { reason: String },
}

fn find_observation<'a>(
    observations: &'a [MemberObservation],
    target: &str,
) -> Option<&'a MemberObservation> {
    observations.iter().find(|o| o.target == target)
}

/// 判定一次崩溃后的恢复动作（`SaveRecovery.kt:180-229`）。
///
/// `observations` 必须与 `journal.members` 按 target 一一对应（顺序无关）；
/// 缺一/重复/多出一律 `Err`。
pub fn plan(
    journal: &Journal,
    observations: &[MemberObservation],
) -> Result<RecoveryPlan, RecoveryError> {
    let mut seen: Vec<&str> = Vec::with_capacity(observations.len());
    for o in observations {
        if seen.contains(&o.target.as_str()) {
            return Err(invalid(format!("观测面 target 重复: {}", o.target)));
        }
        seen.push(o.target.as_str());
    }
    if seen.len() != journal.members.len() {
        return Err(invalid(format!(
            "观测面成员数 {} 与 journal {} 不符",
            seen.len(),
            journal.members.len()
        )));
    }
    for m in &journal.members {
        if !seen.contains(&m.target.as_str()) {
            return Err(invalid(format!("journal 成员 {} 没有对应观测", m.target)));
        }
    }

    let mut residue: Vec<String> = Vec::with_capacity(journal.members.len() * 2);
    for m in &journal.members {
        residue.push(m.part.clone());
        residue.push(m.bak.clone());
    }

    // PREPARED：顺序不变量 ⇒ 目标一个都没动；即便 .part 指纹正好也不向前补完。
    if journal.commit_state == CommitState::Prepared {
        return Ok(RecoveryPlan::KeepOld { discard: residue });
    }

    // BACKED_UP / COMMITTED：每成员三候选（.part 或已替换的目标）。
    let mut moves = Vec::with_capacity(journal.members.len());
    let mut all_new = true;
    for m in &journal.members {
        let o = find_observation(observations, &m.target)
            .ok_or_else(|| invalid(format!("journal 成员 {} 没有对应观测", m.target)))?;
        let target_is_new = o.target_sha.as_deref() == Some(m.new_sha256.as_str());
        let part_is_new = o.part_sha.as_deref() == Some(m.new_sha256.as_str());
        if !target_is_new && !part_is_new {
            all_new = false;
            break;
        }
        // 目标已是新版本 ⇒ 无需动作；否则以 .part 为准（目标坏而 .part 好也走这支）。
        if !target_is_new {
            moves.push(Move {
                from: m.part.clone(),
                to: m.target.clone(),
            });
        }
    }
    if all_new {
        return Ok(RecoveryPlan::RollForward {
            moves,
            cleanup: residue,
        });
    }

    // 整对回滚：先证全部 .bak 有效，再产出动作。
    for m in &journal.members {
        let o = find_observation(observations, &m.target)
            .ok_or_else(|| invalid(format!("journal 成员 {} 没有对应观测", m.target)))?;
        match &o.bak_sha {
            None => {
                return Ok(RecoveryPlan::Halt {
                    reason: format!(
                        "回滚所需 .bak 缺失: {}（BACKED_UP 不变量已被破坏，停止并报告）",
                        m.bak
                    ),
                });
            }
            Some(got) if *got != m.old_sha256 => {
                return Ok(RecoveryPlan::Halt {
                    reason: format!(
                        "回滚所需 .bak 指纹不符: {} 期望 {} 实测 {}（介质损坏，停止并报告）",
                        m.bak, m.old_sha256, got
                    ),
                });
            }
            Some(_) => {}
        }
    }
    let restores = journal
        .members
        .iter()
        .map(|m| Move {
            from: m.bak.clone(),
            to: m.target.clone(),
        })
        .collect();
    Ok(RecoveryPlan::RollBack {
        restores,
        cleanup: residue,
    })
}

/// 空间预算（`SaveRecovery.kt:241-253`）：事务峰值 ≈ 3N；不足返回 `false`（或溢出）。
pub fn has_space_budget(member_bytes: &[i64], available_bytes: i64) -> Result<bool, RecoveryError> {
    if member_bytes.is_empty() || member_bytes.len() > 2 {
        return Err(invalid(format!(
            "存档事务成员数必须是 1 或 2，实为 {}",
            member_bytes.len()
        )));
    }
    if member_bytes.iter().any(|n| *n < 0) {
        return Err(invalid(format!(
            "成员字节数为负: [{}]",
            member_bytes
                .iter()
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    if available_bytes < 0 {
        return Err(invalid(format!("可用字节为负: {available_bytes}")));
    }
    let mut peak: i64 = 0;
    for n in member_bytes {
        if *n > i64::MAX / 3 {
            return Ok(false);
        }
        let triple = n * 3;
        if peak > i64::MAX - triple {
            return Ok(false);
        }
        peak += triple;
    }
    Ok(available_bytes >= peak)
}

/// SHA-256 文本归一（`SaveRecovery.kt:256-262`）：64 位十六进制、小写；
/// 形态不符当场拒（不静默截断/补零）。长度按 UTF-16 码元计（同 Kotlin `String.length`）。
pub fn normalize_sha(raw: &str, what: &str) -> Result<String, RecoveryError> {
    let length = raw.encode_utf16().count();
    if length != 64 {
        return Err(invalid(format!("{what} 长度不是 64: {length}")));
    }
    for ch in raw.chars() {
        if !(ch.is_ascii_hexdigit()) {
            return Err(invalid(format!("{what} 含非十六进制字符: {ch}")));
        }
    }
    Ok(raw.to_ascii_lowercase())
}
