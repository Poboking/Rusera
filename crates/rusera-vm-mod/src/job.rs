//! `JS4R` v2 job-scheduler state codec (`JobSchedulerStateCodec.kt`).
//! Only version 2 is accepted; v1 is rejected with an explicit message.

use std::collections::HashSet;

use crate::binary::{Reader, Writer};
use crate::error::{ErrorKind, ModCompatError};
use crate::utf16::JStr;

pub const MAGIC: i32 = 0x4A53_3452;
pub const VERSION: i32 = 2;
pub const MAX_ENTRIES: i32 = 1 << 20;
pub const MAX_UTF_BYTES: usize = 65535;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    Pending,
    Done,
    Canceled,
}

impl JobState {
    pub fn name(self) -> &'static str {
        match self {
            JobState::Pending => "PENDING",
            JobState::Done => "DONE",
            JobState::Canceled => "CANCELED",
        }
    }

    pub fn parse(name: &[u16]) -> Option<Self> {
        // 状态名恒 ASCII；直接逐 code unit 比字面量，避免每次比较构造临时 JStr/Vec。
        for (state, literal) in [
            (JobState::Pending, "PENDING"),
            (JobState::Done, "DONE"),
            (JobState::Canceled, "CANCELED"),
        ] {
            if name.len() == literal.len()
                && name.iter().copied().eq(literal.bytes().map(u16::from))
            {
                return Some(state);
            }
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobInstance {
    pub package_id: JStr,
    pub template_key: JStr,
    pub seq: i64,
    pub at_day: i64,
    pub payload_ref: Option<i64>,
    pub state: JobState,
}

impl JobInstance {
    pub fn instance_key(&self) -> JStr {
        let mut units: Vec<u16> = Vec::new();
        units.extend_from_slice(self.package_id.units());
        units.extend("::".encode_utf16());
        units.extend_from_slice(self.template_key.units());
        units.push(u16::from(b'#'));
        units.extend(self.seq.to_string().encode_utf16());
        JStr::from_units(units)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobSchedulerSnapshot {
    /// `jobKey -> nextFireDay`; unique keys enforced by encode/decode.
    pub next_fire_days: Vec<(JStr, i64)>,
    pub instances: Vec<JobInstance>,
    /// `scopeKey (packageId::templateKey) -> nextSeq`; unique keys enforced.
    pub next_seq_by_template: Vec<(JStr, i64)>,
}

fn check_utf(value: &JStr, label: &str) -> Result<(), ModCompatError> {
    let len = value.modified_utf8_len();
    if len > MAX_UTF_BYTES {
        return Err(ModCompatError::field(format!(
            "{label} 超长: {len}"
        )));
    }
    Ok(())
}

pub fn encode_job_snapshot(snapshot: &JobSchedulerSnapshot) -> Result<Vec<u8>, ModCompatError> {
    let mut statics = snapshot.next_fire_days.clone();
    statics.sort_by(|a, b| a.0.cmp(&b.0));
    let mut instances = snapshot.instances.clone();
    // 键只需每个实例计算一次并按缓存排序，不在 O(n log n) 每次比较重新分配两份 JStr。
    instances.sort_by_cached_key(|a| a.instance_key());
    let mut seqs = snapshot.next_seq_by_template.clone();
    seqs.sort_by(|a, b| a.0.cmp(&b.0));
    if statics.len() > MAX_ENTRIES as usize {
        return Err(ModCompatError::field(format!(
            "任务态静态条目数越界: {}",
            statics.len()
        )));
    }
    if instances.len() > MAX_ENTRIES as usize {
        return Err(ModCompatError::field(format!(
            "任务态实例数越界: {}",
            instances.len()
        )));
    }
    if seqs.len() > MAX_ENTRIES as usize {
        return Err(ModCompatError::field(format!(
            "任务态序号表条目数越界: {}",
            seqs.len()
        )));
    }
    {
        let mut seen: HashSet<JStr> = HashSet::with_capacity(statics.len() * 2);
        for (key, next) in &statics {
            if key.is_blank() {
                return Err(ModCompatError::field("任务态键为空"));
            }
            if *next < 0 {
                return Err(ModCompatError::field(format!(
                    "任务态下次触发日不能为负: {key}={next}"
                )));
            }
            check_utf(key, "任务态键")?;
            if !seen.insert(key.clone()) {
                return Err(ModCompatError::field(format!("任务态键重复: {key}")));
            }
        }
    }
    {
        let mut seen: HashSet<JStr> = HashSet::with_capacity(instances.len() * 2);
        for instance in &instances {
            if instance.package_id.is_blank() {
                return Err(ModCompatError::field("任务态实例 packageId 为空"));
            }
            if instance.template_key.is_blank() {
                return Err(ModCompatError::field("任务态实例 templateKey 为空"));
            }
            if instance.seq < 0 {
                return Err(ModCompatError::field(format!(
                    "任务态实例序号不能为负: {}",
                    instance.instance_key()
                )));
            }
            if instance.at_day < 0 {
                return Err(ModCompatError::field(format!(
                    "任务态实例触发日不能为负: {}",
                    instance.instance_key()
                )));
            }
            if !seen.insert(instance.instance_key()) {
                return Err(ModCompatError::field(format!(
                    "任务态实例键重复: {}",
                    instance.instance_key()
                )));
            }
            check_utf(&instance.package_id, "任务态实例 packageId")?;
            check_utf(&instance.template_key, "任务态实例 templateKey")?;
        }
    }
    {
        let mut seen: HashSet<JStr> = HashSet::with_capacity(seqs.len() * 2);
        for (scope, next) in &seqs {
            if scope.is_blank() {
                return Err(ModCompatError::field("任务态序号键为空"));
            }
            if *next < 0 {
                return Err(ModCompatError::field(format!(
                    "任务态序号不能为负: {scope}={next}"
                )));
            }
            check_utf(scope, "任务态序号键")?;
            if !seen.insert(scope.clone()) {
                return Err(ModCompatError::field(format!("任务态序号键重复: {scope}")));
            }
        }
    }

    let mut out = Writer::new();
    out.write_i32(MAGIC);
    out.write_i32(VERSION);
    out.write_i32(statics.len() as i32);
    for (key, next) in &statics {
        out.write_jstr(key)?;
        out.write_i64(*next);
    }
    out.write_i32(instances.len() as i32);
    for instance in &instances {
        out.write_jstr(&instance.package_id)?;
        out.write_jstr(&instance.template_key)?;
        out.write_i64(instance.seq);
        out.write_i64(instance.at_day);
        out.write_bool(instance.payload_ref.is_some());
        if let Some(raw) = instance.payload_ref {
            out.write_i64(raw);
        }
        out.write_jstr(&JStr::from_str(instance.state.name()))?;
    }
    out.write_i32(seqs.len() as i32);
    for (scope, next) in &seqs {
        out.write_jstr(scope)?;
        out.write_i64(*next);
    }
    Ok(out.into_bytes())
}

pub fn decode_job_snapshot(bytes: &[u8]) -> Result<JobSchedulerSnapshot, ModCompatError> {
    // 保留内层 Reader 的 kind/offset/message，不统一冠名“截断或畸形”。
    decode_job_snapshot_inner(bytes)
}

fn decode_job_snapshot_inner(bytes: &[u8]) -> Result<JobSchedulerSnapshot, ModCompatError> {
    let mut input = Reader::new(bytes);
    if input.read_i32()? != MAGIC {
        return Err(ModCompatError::field("任务态魔数不符"));
    }
    let version = input.read_i32()?;
    if version != VERSION {
        return Err(ModCompatError::new(
            ErrorKind::UnsupportedVersion,
            format!(
                "任务态只接受版本 2（实际 {version}）；旧 v1 不双版本读取，请用 v2 编码器重出任务态"
            ),
        ));
    }

    let static_count = read_count(&mut input, "任务态条目数越界")?;
    let mut next_fire_days: Vec<(JStr, i64)> = Vec::with_capacity(static_count);
    let mut static_seen: HashSet<JStr> = HashSet::with_capacity(static_count * 2);
    for _ in 0..static_count {
        let key = input.read_jstr()?;
        let next = input.read_i64()?;
        if key.is_blank() {
            return Err(ModCompatError::field("任务态键为空"));
        }
        if next < 0 {
            return Err(ModCompatError::field(format!(
                "任务态下次触发日不能为负: {key}={next}"
            )));
        }
        if !static_seen.insert(key.clone()) {
            return Err(ModCompatError::field(format!("任务态键重复: {key}")));
        }
        next_fire_days.push((key, next));
    }

    let instance_count = read_count(&mut input, "任务态实例数越界")?;
    let mut instances = Vec::with_capacity(instance_count);
    let mut instance_seen: HashSet<JStr> = HashSet::with_capacity(instance_count * 2);
    for _ in 0..instance_count {
        let package_id = input.read_jstr()?;
        let template_key = input.read_jstr()?;
        let seq = input.read_i64()?;
        let at_day = input.read_i64()?;
        let has_payload = input.read_bool()?;
        let payload_ref = if has_payload {
            Some(input.read_i64()?)
        } else {
            None
        };
        let state_name = input.read_jstr()?;
        let state = JobState::parse(state_name.units()).ok_or_else(|| {
            ModCompatError::new(
                ErrorKind::InvalidState,
                format!("任务态实例状态非法: {state_name}"),
            )
        })?;
        if package_id.is_blank() {
            return Err(ModCompatError::field("任务态实例 packageId 为空"));
        }
        if template_key.is_blank() {
            return Err(ModCompatError::field("任务态实例 templateKey 为空"));
        }
        if seq < 0 || at_day < 0 {
            return Err(ModCompatError::field(
                "任务态实例序号/触发日不能为负",
            ));
        }
        let instance = JobInstance {
            package_id,
            template_key,
            seq,
            at_day,
            payload_ref,
            state,
        };
        if !instance_seen.insert(instance.instance_key()) {
            return Err(ModCompatError::field(format!(
                "任务态实例键重复: {}",
                instance.instance_key()
            )));
        }
        instances.push(instance);
    }

    let seq_count = read_count(&mut input, "任务态序号表条目数越界")?;
    let mut next_seq_by_template: Vec<(JStr, i64)> = Vec::with_capacity(seq_count);
    let mut seq_seen: HashSet<JStr> = HashSet::with_capacity(seq_count * 2);
    for _ in 0..seq_count {
        let scope = input.read_jstr()?;
        let next = input.read_i64()?;
        if scope.is_blank() {
            return Err(ModCompatError::field("任务态序号键为空"));
        }
        if next < 0 {
            return Err(ModCompatError::field(format!(
                "任务态序号不能为负: {scope}={next}"
            )));
        }
        if !seq_seen.insert(scope.clone()) {
            return Err(ModCompatError::field(format!("任务态序号键重复: {scope}")));
        }
        next_seq_by_template.push((scope, next));
    }

    if input.remaining() != 0 {
        return Err(ModCompatError::new(
            ErrorKind::TrailingData,
            "任务态尾部多余字节",
        ));
    }
    Ok(JobSchedulerSnapshot {
        next_fire_days,
        instances,
        next_seq_by_template,
    })
}

fn read_count(input: &mut Reader<'_>, label: &str) -> Result<usize, ModCompatError> {
    let count = input.read_i32()?;
    if !(0..=MAX_ENTRIES).contains(&count) {
        return Err(ModCompatError::field(format!("{label}: {count}")));
    }
    Ok(count as usize)
}
