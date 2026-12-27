//! `DS2R` v2 decision-state codec (`DecisionStateCodec.kt`): deterministic
//! encoding, fail-closed decoding. Only version 2 is accepted; v1 is rejected.

use std::collections::HashSet;

use crate::binary::{Reader, Writer};
use crate::error::{ErrorKind, ModCompatError};
use crate::utf16::JStr;

pub const MAGIC: i32 = 0x4453_3252;
pub const VERSION: i32 = 2;
pub const MAX_ENTRIES: i32 = 1 << 20;
pub const MAX_UTF_BYTES: usize = 65535;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayCountEntry {
    pub package_id: JStr,
    pub candidate_key: JStr,
    pub day: i64,
    pub count: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActorCountEntry {
    pub package_id: JStr,
    pub candidate_key: JStr,
    pub day: i64,
    pub actor_raw: i64,
    pub count: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CooldownEntry {
    pub scoped_key: JStr,
    pub until_day: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReservationKey {
    pub kind: JStr,
    pub key: JStr,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DecisionState {
    pub decision_seed: i64,
    pub next_ordinal: i32,
    pub day_counts: Vec<DayCountEntry>,
    pub actor_counts: Vec<ActorCountEntry>,
    pub cooldown_until: Vec<CooldownEntry>,
    pub held_reservations: Vec<ReservationKey>,
}

fn require_key(value: &JStr, field: &str) -> Result<(), ModCompatError> {
    if value.is_blank() {
        return Err(ModCompatError::field(format!("决策态 {field} 键为空")));
    }
    let length = value.modified_utf8_len();
    if length > MAX_UTF_BYTES {
        return Err(ModCompatError::field(format!(
            "决策态 {field} 键超长：{length} 字节"
        )));
    }
    Ok(())
}

fn check_count_len(len: usize, segment: &str) -> Result<(), ModCompatError> {
    if len > MAX_ENTRIES as usize {
        return Err(ModCompatError::field(format!(
            "决策态 {segment} 条目数越界：{len}"
        )));
    }
    Ok(())
}

/// Encode deterministically. Lists are sorted by their Kotlin natural string
/// key orders and duplicate keys / negative counts are rejected.
pub fn encode_decision_state(state: &DecisionState) -> Result<Vec<u8>, ModCompatError> {
    if state.next_ordinal < 0 {
        return Err(ModCompatError::field(format!(
            "决策态 nextOrdinal 不能为负：{}",
            state.next_ordinal
        )));
    }

    let mut days = state.day_counts.clone();
    days.sort_by(|a, b| {
        a.package_id
            .cmp(&b.package_id)
            .then_with(|| a.candidate_key.cmp(&b.candidate_key))
            .then_with(|| a.day.cmp(&b.day))
    });
    check_count_len(days.len(), "dayCounts")?;
    {
        let mut seen: HashSet<(JStr, JStr, i64)> = HashSet::with_capacity(days.len());
        for entry in &days {
            require_key(&entry.package_id, "dayCounts 包名")?;
            require_key(&entry.candidate_key, "dayCounts 候选键")?;
            if entry.count < 0 {
                return Err(ModCompatError::field(format!(
                    "决策态 dayCounts 计数不能为负：{}",
                    entry.count
                )));
            }
            if !seen.insert((entry.package_id.clone(), entry.candidate_key.clone(), entry.day)) {
                return Err(ModCompatError::field("决策态 dayCounts 键重复"));
            }
        }
    }

    let mut actors = state.actor_counts.clone();
    actors.sort_by(|a, b| {
        a.package_id
            .cmp(&b.package_id)
            .then_with(|| a.candidate_key.cmp(&b.candidate_key))
            .then_with(|| a.day.cmp(&b.day))
            .then_with(|| a.actor_raw.cmp(&b.actor_raw))
    });
    check_count_len(actors.len(), "actorCounts")?;
    {
        let mut seen: HashSet<(JStr, JStr, i64, i64)> = HashSet::with_capacity(actors.len());
        for entry in &actors {
            require_key(&entry.package_id, "actorCounts 包名")?;
            require_key(&entry.candidate_key, "actorCounts 候选键")?;
            if entry.count < 0 {
                return Err(ModCompatError::field(format!(
                    "决策态 actorCounts 计数不能为负：{}",
                    entry.count
                )));
            }
            if !seen.insert((
                entry.package_id.clone(),
                entry.candidate_key.clone(),
                entry.day,
                entry.actor_raw,
            )) {
                return Err(ModCompatError::field("决策态 actorCounts 键重复"));
            }
        }
    }

    let mut cooldowns = state.cooldown_until.clone();
    cooldowns.sort_by(|a, b| a.scoped_key.cmp(&b.scoped_key));
    check_count_len(cooldowns.len(), "cooldownUntil")?;
    {
        let mut seen: HashSet<JStr> = HashSet::with_capacity(cooldowns.len());
        for entry in &cooldowns {
            require_key(&entry.scoped_key, "cooldownUntil 桶键")?;
            if !seen.insert(entry.scoped_key.clone()) {
                return Err(ModCompatError::field("决策态 cooldownUntil 键重复"));
            }
        }
    }

    let mut held = state.held_reservations.clone();
    held.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.key.cmp(&b.key)));
    check_count_len(held.len(), "heldReservations")?;
    {
        let mut seen: HashSet<(JStr, JStr)> = HashSet::with_capacity(held.len());
        for entry in &held {
            require_key(&entry.kind, "heldReservations kind")?;
            require_key(&entry.key, "heldReservations key")?;
            if !seen.insert((entry.kind.clone(), entry.key.clone())) {
                return Err(ModCompatError::field("决策态 heldReservations 键重复"));
            }
        }
    }

    let mut out = Writer::new();
    out.write_i32(MAGIC);
    out.write_i32(VERSION);
    out.write_i64(state.decision_seed);
    out.write_i32(state.next_ordinal);
    out.write_i32(days.len() as i32);
    for entry in &days {
        out.write_jstr(&entry.package_id)?;
        out.write_jstr(&entry.candidate_key)?;
        out.write_i64(entry.day);
        out.write_i32(entry.count);
    }
    out.write_i32(actors.len() as i32);
    for entry in &actors {
        out.write_jstr(&entry.package_id)?;
        out.write_jstr(&entry.candidate_key)?;
        out.write_i64(entry.day);
        out.write_i64(entry.actor_raw);
        out.write_i32(entry.count);
    }
    out.write_i32(cooldowns.len() as i32);
    for entry in &cooldowns {
        out.write_jstr(&entry.scoped_key)?;
        out.write_i64(entry.until_day);
    }
    out.write_i32(held.len() as i32);
    for entry in &held {
        out.write_jstr(&entry.kind)?;
        out.write_jstr(&entry.key)?;
    }
    Ok(out.into_bytes())
}

pub fn decode_decision_state(bytes: &[u8]) -> Result<DecisionState, ModCompatError> {
    // 内层 Reader 已带精确 kind/offset/message；不得在此丢掉 offset 或把所有类别误报为截断。
    decode_decision_state_inner(bytes)
}

fn decode_decision_state_inner(bytes: &[u8]) -> Result<DecisionState, ModCompatError> {
    let mut input = Reader::new(bytes);
    if input.read_i32()? != MAGIC {
        return Err(ModCompatError::field("决策态魔数不符"));
    }
    let version = input.read_i32()?;
    if version != VERSION {
        return Err(ModCompatError::new(
            ErrorKind::UnsupportedVersion,
            format!("决策态只接受版本 2（读到版本 {version}）"),
        ));
    }
    let decision_seed = input.read_i64()?;
    let next_ordinal = input.read_i32()?;
    if next_ordinal < 0 {
        return Err(ModCompatError::field(format!(
            "决策态 nextOrdinal 不能为负：{next_ordinal}"
        )));
    }

    let day_count = read_count(&mut input, "dayCounts")?;
    let mut day_counts = Vec::with_capacity(day_count);
    let mut day_seen: HashSet<(JStr, JStr, i64)> = HashSet::with_capacity(day_count * 2);
    for _ in 0..day_count {
        let package_id = read_key(&mut input, "dayCounts 包名")?;
        let candidate_key = read_key(&mut input, "dayCounts 候选键")?;
        let day = input.read_i64()?;
        let count = input.read_i32()?;
        if count < 0 {
            return Err(ModCompatError::field(format!(
                "决策态 dayCounts 计数不能为负：{count}"
            )));
        }
        if !day_seen.insert((package_id.clone(), candidate_key.clone(), day)) {
            return Err(ModCompatError::field("决策态 dayCounts 键重复"));
        }
        day_counts.push(DayCountEntry {
            package_id,
            candidate_key,
            day,
            count,
        });
    }

    let actor_count = read_count(&mut input, "actorCounts")?;
    let mut actor_counts = Vec::with_capacity(actor_count);
    let mut actor_seen: HashSet<(JStr, JStr, i64, i64)> = HashSet::with_capacity(actor_count * 2);
    for _ in 0..actor_count {
        let package_id = read_key(&mut input, "actorCounts 包名")?;
        let candidate_key = read_key(&mut input, "actorCounts 候选键")?;
        let day = input.read_i64()?;
        let actor_raw = input.read_i64()?;
        let count = input.read_i32()?;
        if count < 0 {
            return Err(ModCompatError::field(format!(
                "决策态 actorCounts 计数不能为负：{count}"
            )));
        }
        if !actor_seen.insert((package_id.clone(), candidate_key.clone(), day, actor_raw)) {
            return Err(ModCompatError::field("决策态 actorCounts 键重复"));
        }
        actor_counts.push(ActorCountEntry {
            package_id,
            candidate_key,
            day,
            actor_raw,
            count,
        });
    }

    let cooldown_count = read_count(&mut input, "cooldownUntil")?;
    let mut cooldown_until = Vec::with_capacity(cooldown_count);
    let mut cooldown_seen: HashSet<JStr> = HashSet::with_capacity(cooldown_count * 2);
    for _ in 0..cooldown_count {
        let scoped_key = read_key(&mut input, "cooldownUntil 桶键")?;
        let until_day = input.read_i64()?;
        if !cooldown_seen.insert(scoped_key.clone()) {
            return Err(ModCompatError::field("决策态 cooldownUntil 键重复"));
        }
        cooldown_until.push(CooldownEntry {
            scoped_key,
            until_day,
        });
    }

    let held_count = read_count(&mut input, "heldReservations")?;
    let mut held_reservations = Vec::with_capacity(held_count);
    let mut held_seen: HashSet<(JStr, JStr)> = HashSet::with_capacity(held_count * 2);
    for _ in 0..held_count {
        let kind = read_key(&mut input, "heldReservations kind")?;
        let key = read_key(&mut input, "heldReservations key")?;
        if !held_seen.insert((kind.clone(), key.clone())) {
            return Err(ModCompatError::field("决策态 heldReservations 键重复"));
        }
        held_reservations.push(ReservationKey { kind, key });
    }

    if input.remaining() != 0 {
        return Err(ModCompatError::new(
            ErrorKind::TrailingData,
            "决策态尾部多余字节",
        ));
    }
    Ok(DecisionState {
        decision_seed,
        next_ordinal,
        day_counts,
        actor_counts,
        cooldown_until,
        held_reservations,
    })
}

fn read_count(input: &mut Reader<'_>, segment: &str) -> Result<usize, ModCompatError> {
    let count = input.read_i32()?;
    if !(0..=MAX_ENTRIES).contains(&count) {
        return Err(ModCompatError::field(format!(
            "决策态 {segment} 条目数越界：{count}"
        )));
    }
    Ok(count as usize)
}

fn read_key(input: &mut Reader<'_>, field: &str) -> Result<JStr, ModCompatError> {
    let value = input.read_jstr()?;
    if value.is_blank() {
        return Err(ModCompatError::field(format!("决策态 {field} 键为空")));
    }
    Ok(value)
}
