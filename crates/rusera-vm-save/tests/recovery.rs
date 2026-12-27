//! `SaveRecovery` 纯函数移植的定向单测：覆盖 `SaveRecovery.kt:41-50` 六断电点矩阵、
//! 观测面校验、rollback 的 `.bak` 完整性闸、空间预算与 SHA 归一。

use rusera_vm_save::recovery::{
    has_space_budget, normalize_sha, plan, CommitState, Journal, MemberJournal, MemberObservation,
    Move, RecoveryPlan,
};

const TARGET: &str = "D:/data/save00.sav";
const PART: &str = "D:/data/save00.sav.part";
const BAK: &str = "D:/data/save00.sav.bak";
const RT2_TARGET: &str = "D:/data/save00.sav.rt2";
const RT2_PART: &str = "D:/data/save00.sav.rt2.part";
const RT2_BAK: &str = "D:/data/save00.sav.rt2.bak";

fn sha(ch: char) -> String {
    ch.to_string().repeat(64)
}

const OLD: char = 'a';
const NEW: char = 'b';
const OTHER: char = 'c';

fn member(target: &str, part: &str, bak: &str) -> MemberJournal {
    MemberJournal::new(target, part, bak, &sha(OLD), &sha(NEW)).unwrap()
}

fn single(state: CommitState) -> Journal {
    Journal::new("tx-1", 1, 2, vec![member(TARGET, PART, BAK)], state).unwrap()
}

fn pair(state: CommitState) -> Journal {
    Journal::new(
        "tx-2",
        7,
        8,
        vec![
            member(TARGET, PART, BAK),
            member(RT2_TARGET, RT2_PART, RT2_BAK),
        ],
        state,
    )
    .unwrap()
}

fn obs(target: &str, part: Option<char>, target_sha: Option<char>, bak: Option<char>) -> MemberObservation {
    let part = part.map(|c| sha(c));
    let target_sha = target_sha.map(|c| sha(c));
    let bak = bak.map(|c| sha(c));
    MemberObservation::new(target, part.as_deref(), target_sha.as_deref(), bak.as_deref()).unwrap()
}

#[test]
fn normalize_sha_rules() {
    assert_eq!(normalize_sha(&sha('a'), "指纹").unwrap(), sha('a'));
    let upper = "AB".repeat(32);
    assert_eq!(normalize_sha(&upper, "指纹").unwrap(), "ab".repeat(32));
    assert_eq!(
        normalize_sha("abc", "旧指纹").unwrap_err().to_string(),
        "旧指纹 长度不是 64: 3"
    );
    let bad = format!("{}g{}", "a".repeat(31), "a".repeat(32));
    assert_eq!(
        normalize_sha(&bad, "新指纹").unwrap_err().to_string(),
        "新指纹 含非十六进制字符: g"
    );
    // 长度按 UTF-16 码元计：32 个 astral 字符 = 64 个码元 → 过长度闸、栽在非十六进制字符。
    let astral = "😀".repeat(32);
    assert_eq!(
        normalize_sha(&astral, "指纹").unwrap_err().to_string(),
        "指纹 含非十六进制字符: 😀"
    );
    // 16 个 astral 字符 = 32 个码元 ≠ 64。
    let astral16 = "😀".repeat(16);
    assert_eq!(
        normalize_sha(&astral16, "指纹").unwrap_err().to_string(),
        "指纹 长度不是 64: 32"
    );
}

#[test]
fn member_journal_validation_and_normalization() {
    let m = MemberJournal::new(TARGET, PART, BAK, &"AB".repeat(32), &sha('d')).unwrap();
    assert_eq!(m.old_sha256, "ab".repeat(32));
    assert_eq!(m.new_sha256, sha('d'));

    // 先归一 SHA，再查路径。
    assert_eq!(
        MemberJournal::new(TARGET, PART, BAK, "x", &sha('d')).unwrap_err().to_string(),
        format!("{TARGET} 旧指纹 长度不是 64: 1")
    );
    assert_eq!(
        MemberJournal::new(TARGET, PART, BAK, &sha('a'), "short").unwrap_err().to_string(),
        format!("{TARGET} 新指纹 长度不是 64: 5")
    );
    assert_eq!(
        MemberJournal::new("  ", PART, BAK, &sha('a'), &sha('b')).unwrap_err().to_string(),
        "成员 target 路径为空"
    );
    assert_eq!(
        MemberJournal::new(TARGET, "", BAK, &sha('a'), &sha('b')).unwrap_err().to_string(),
        "成员 part 路径为空"
    );
    assert_eq!(
        MemberJournal::new(TARGET, PART, " ", &sha('a'), &sha('b')).unwrap_err().to_string(),
        "成员 bak 路径为空"
    );
    assert_eq!(
        MemberJournal::new(TARGET, TARGET, BAK, &sha('a'), &sha('b')).unwrap_err().to_string(),
        format!("成员三路径必须互不相同: target={TARGET} part={TARGET} bak={BAK}")
    );
}

#[test]
fn journal_validation() {
    let m = member(TARGET, PART, BAK);
    assert_eq!(
        Journal::new(" ", 1, 2, vec![m.clone()], CommitState::Prepared).unwrap_err().to_string(),
        "transactionId 为空"
    );
    assert_eq!(
        Journal::new("tx", 1, 2, vec![], CommitState::Prepared).unwrap_err().to_string(),
        "存档事务成员数必须是 1 或 2，实为 0"
    );
    let three = vec![
        member("a", "b", "c"),
        member("d", "e", "f"),
        member("g", "h", "i"),
    ];
    assert_eq!(
        Journal::new("tx", 1, 2, three, CommitState::Prepared).unwrap_err().to_string(),
        "存档事务成员数必须是 1 或 2，实为 3"
    );
    assert_eq!(
        Journal::new("tx", 5, 5, vec![m.clone()], CommitState::Prepared).unwrap_err().to_string(),
        "配对世代必须单调递增: old=5 new=5"
    );
    let dup = vec![m.clone(), member(TARGET, "p2", "b2")];
    assert_eq!(
        Journal::new("tx", 1, 2, dup, CommitState::Prepared).unwrap_err().to_string(),
        format!("事务内 target 路径重复: [{TARGET}, {TARGET}]")
    );
}

#[test]
fn observation_validation_normalizes_and_names_target() {
    let o = MemberObservation::new(
        TARGET,
        Some(&"AB".repeat(32)),
        None,
        Some(&sha('c')),
    )
    .unwrap();
    assert_eq!(o.part_sha.as_deref(), Some("ab".repeat(32).as_str()));
    assert_eq!(o.target_sha, None);
    assert_eq!(o.bak_sha.as_deref(), Some(sha('c').as_str()));
    assert_eq!(
        MemberObservation::new(TARGET, Some("zz"), None, None)
            .unwrap_err()
            .to_string(),
        format!("{TARGET} .part 指纹 长度不是 64: 2")
    );
}

#[test]
fn plan_requires_one_to_one_observations() {
    let journal = pair(CommitState::BackedUp);
    // 观测 target 重复。
    let dup = vec![
        obs(TARGET, Some(NEW), Some(NEW), Some(OLD)),
        obs(TARGET, Some(NEW), Some(NEW), Some(OLD)),
    ];
    assert_eq!(
        plan(&journal, &dup).unwrap_err().to_string(),
        format!("观测面 target 重复: {TARGET}")
    );
    // 成员数不足。
    let short = vec![obs(TARGET, Some(NEW), Some(NEW), Some(OLD))];
    assert_eq!(
        plan(&journal, &short).unwrap_err().to_string(),
        "观测面成员数 1 与 journal 2 不符"
    );
    // 数量对但 target 不对应。
    let wrong = vec![
        obs(TARGET, Some(NEW), Some(NEW), Some(OLD)),
        obs("D:/data/other.sav", Some(NEW), Some(NEW), Some(OLD)),
    ];
    assert_eq!(
        plan(&journal, &wrong).unwrap_err().to_string(),
        format!("journal 成员 {RT2_TARGET} 没有对应观测")
    );
}

#[test]
fn prepared_keeps_old_and_discards_residue() {
    let single_plan = plan(
        &single(CommitState::Prepared),
        &[obs(TARGET, Some(NEW), None, Some(OLD))],
    )
    .unwrap();
    assert_eq!(
        single_plan,
        RecoveryPlan::KeepOld {
            discard: vec![PART.to_string(), BAK.to_string()]
        }
    );

    // 双成员：即使 part 指纹正好也不向前补完。
    let pair_plan = plan(
        &pair(CommitState::Prepared),
        &[
            obs(TARGET, Some(NEW), None, None),
            obs(RT2_TARGET, Some(NEW), None, None),
        ],
    )
    .unwrap();
    assert_eq!(
        pair_plan,
        RecoveryPlan::KeepOld {
            discard: vec![
                PART.to_string(),
                BAK.to_string(),
                RT2_PART.to_string(),
                RT2_BAK.to_string(),
            ]
        }
    );
}

#[test]
fn backed_up_all_parts_roll_forward() {
    let result = plan(
        &single(CommitState::BackedUp),
        &[obs(TARGET, Some(NEW), Some(OLD), Some(OLD))],
    )
    .unwrap();
    assert_eq!(
        result,
        RecoveryPlan::RollForward {
            moves: vec![Move {
                from: PART.to_string(),
                to: TARGET.to_string(),
            }],
            cleanup: vec![PART.to_string(), BAK.to_string()],
        }
    );
}

#[test]
fn backed_up_sav_replaced_rt2_pending_rolls_forward_one_move() {
    // 断电点「sav 已替换、rt2 未替换」：sav 的新副本在目标里，rt2 的新副本在 .part。
    let result = plan(
        &pair(CommitState::BackedUp),
        &[
            obs(RT2_TARGET, Some(NEW), Some(OLD), Some(OLD)),
            obs(TARGET, None, Some(NEW), Some(OLD)),
        ],
    )
    .unwrap();
    assert_eq!(
        result,
        RecoveryPlan::RollForward {
            moves: vec![Move {
                from: RT2_PART.to_string(),
                to: RT2_TARGET.to_string(),
            }],
            cleanup: vec![
                PART.to_string(),
                BAK.to_string(),
                RT2_PART.to_string(),
                RT2_BAK.to_string(),
            ],
        }
    );
}

#[test]
fn committed_or_fully_replaced_has_no_moves() {
    let observations = [
        obs(TARGET, None, Some(NEW), Some(OLD)),
        obs(RT2_TARGET, None, Some(NEW), Some(OLD)),
    ];
    let expected = RecoveryPlan::RollForward {
        moves: vec![],
        cleanup: vec![
            PART.to_string(),
            BAK.to_string(),
            RT2_PART.to_string(),
            RT2_BAK.to_string(),
        ],
    };
    // 双替换完成、COMMITTED 未写（BACKED_UP）。
    assert_eq!(
        plan(&pair(CommitState::BackedUp), &observations).unwrap(),
        expected
    );
    // COMMITTED 已写、清理未完成：同一计划（只清理）。
    assert_eq!(
        plan(&pair(CommitState::Committed), &observations).unwrap(),
        expected
    );
}

#[test]
fn target_bad_but_part_good_uses_part() {
    let result = plan(
        &single(CommitState::BackedUp),
        &[obs(TARGET, Some(NEW), Some(OTHER), Some(OLD))],
    )
    .unwrap();
    assert_eq!(
        result,
        RecoveryPlan::RollForward {
            moves: vec![Move {
                from: PART.to_string(),
                to: TARGET.to_string(),
            }],
            cleanup: vec![PART.to_string(), BAK.to_string()],
        }
    );
}

#[test]
fn missing_new_copy_rolls_back_whole_pair() {
    // sav 已是新版本，rt2 既非新 .part 也非新目标 → 整对从 .bak 回滚。
    let result = plan(
        &pair(CommitState::BackedUp),
        &[
            obs(TARGET, None, Some(NEW), Some(OLD)),
            obs(RT2_TARGET, Some(OTHER), Some(OLD), Some(OLD)),
        ],
    )
    .unwrap();
    assert_eq!(
        result,
        RecoveryPlan::RollBack {
            restores: vec![
                Move {
                    from: BAK.to_string(),
                    to: TARGET.to_string(),
                },
                Move {
                    from: RT2_BAK.to_string(),
                    to: RT2_TARGET.to_string(),
                },
            ],
            cleanup: vec![
                PART.to_string(),
                BAK.to_string(),
                RT2_PART.to_string(),
                RT2_BAK.to_string(),
            ],
        }
    );
}

#[test]
fn rollback_halts_on_missing_or_mismatched_bak() {
    // .bak 缺失：停止并报告（原文锚 SaveRecovery.kt:220）。
    let missing = plan(
        &pair(CommitState::BackedUp),
        &[
            obs(TARGET, Some(OTHER), Some(OLD), None),
            obs(RT2_TARGET, Some(OTHER), Some(OLD), Some(OLD)),
        ],
    )
    .unwrap();
    assert_eq!(
        missing,
        RecoveryPlan::Halt {
            reason: format!(
                "回滚所需 .bak 缺失: {BAK}（BACKED_UP 不变量已被破坏，停止并报告）"
            ),
        }
    );

    // .bak 指纹不符：附期望/实测（原文锚 SaveRecovery.kt:223-225）。
    let mismatch = plan(
        &single(CommitState::BackedUp),
        &[obs(TARGET, Some(OTHER), Some(OTHER), Some(OTHER))],
    )
    .unwrap();
    assert_eq!(
        mismatch,
        RecoveryPlan::Halt {
            reason: format!(
                "回滚所需 .bak 指纹不符: {BAK} 期望 {} 实测 {}（介质损坏，停止并报告）",
                sha(OLD),
                sha(OTHER)
            ),
        }
    );
}

#[test]
fn space_budget_is_three_times_sum() {
    assert_eq!(has_space_budget(&[100], 300).unwrap(), true);
    assert_eq!(has_space_budget(&[100], 299).unwrap(), false);
    assert_eq!(has_space_budget(&[100, 250], 1050).unwrap(), true);
    assert_eq!(has_space_budget(&[100, 250], 1049).unwrap(), false);
    assert_eq!(has_space_budget(&[0], 0).unwrap(), true);

    // 溢出分支返回 false，不 panic。
    assert_eq!(has_space_budget(&[i64::MAX], i64::MAX).unwrap(), false);
    assert_eq!(has_space_budget(&[i64::MAX / 3], i64::MAX).unwrap(), true);
    assert_eq!(
        has_space_budget(&[i64::MAX / 3 + 1, 0], i64::MAX).unwrap(),
        false
    );
    // 单成员不溢出，但峰值累加超过 i64::MAX → false（SaveRecovery.kt:249）。
    assert_eq!(
        has_space_budget(&[i64::MAX / 3, 2], i64::MAX).unwrap(),
        false
    );
    // 单成员 3n 超 i64::MAX 的守卫（n > i64::MAX/3 → false，SaveRecovery.kt:247）。
    assert_eq!(
        has_space_budget(&[i64::MAX / 3 * 2, 1], i64::MAX).unwrap(),
        false
    );

    // 入参校验。
    assert_eq!(
        has_space_budget(&[], 10).unwrap_err().to_string(),
        "存档事务成员数必须是 1 或 2，实为 0"
    );
    assert_eq!(
        has_space_budget(&[1, 2, 3], 10).unwrap_err().to_string(),
        "存档事务成员数必须是 1 或 2，实为 3"
    );
    assert_eq!(
        has_space_budget(&[1, -2], 10).unwrap_err().to_string(),
        "成员字节数为负: [1, -2]"
    );
    assert_eq!(
        has_space_budget(&[1], -1).unwrap_err().to_string(),
        "可用字节为负: -1"
    );
}
