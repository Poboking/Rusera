//! mod 语义快照信封与 schema 迁移。
//!
//! 快照 = 宿主信封（magic/格式版本/state_schema/mod id/代际/payload/crc32）
//! 包住 guest 自己序列化的语义 payload。宿主不理解 payload 语义；跨 schema
//! 升级由宿主侧 [`SnapshotMigrator`] 逐步迁移，迁移链必须严格递增、无环、
//! 不超过 [`MAX_MIGRATION_STEPS`] 步。

use std::collections::BTreeMap;
use std::fmt;

use rusera_mod_sdk::wire::{crc32, Reader, Writer};

pub const SNAPSHOT_MAGIC: &[u8; 9] = b"RUSERASNP";
pub const SNAPSHOT_FORMAT_VERSION: u16 = 1;
pub const MAX_SNAPSHOT_PAYLOAD: usize = 16 * 1024 * 1024;
pub const MAX_SNAPSHOT_ID: usize = 128;
pub const MAX_MIGRATION_STEPS: usize = 64;

/// 带宿主信封的语义快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModSnapshot {
    pub mod_id: String,
    pub generation: u64,
    pub state_schema: u16,
    pub payload: Vec<u8>,
}

/// 快照/迁移错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotError {
    Corrupt(&'static str),
    CrcMismatch,
    UnsupportedFormat(u16),
    PayloadTooLarge,
    IdTooLong,
    ModIdMismatch { expected: String, found: String },
    SchemaRegression { from: u16, to: u16 },
    MissingMigration { from: u16, to: u16 },
    TooManySteps,
    BadStep { from: u16, to: u16 },
    MigrationFailed { step: u16, reason: String },
}

impl fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SnapshotError::Corrupt(w) => write!(f, "snapshot corrupt: {w}"),
            SnapshotError::CrcMismatch => write!(f, "snapshot crc mismatch"),
            SnapshotError::UnsupportedFormat(v) => {
                write!(f, "snapshot format version {v} unsupported")
            }
            SnapshotError::PayloadTooLarge => write!(f, "snapshot payload too large"),
            SnapshotError::IdTooLong => write!(f, "snapshot mod id is empty or too long"),
            SnapshotError::ModIdMismatch { expected, found } => {
                write!(f, "snapshot mod id {found:?} does not match target {expected:?}")
            }
            SnapshotError::SchemaRegression { from, to } => {
                write!(f, "snapshot schema regression {from} -> {to}")
            }
            SnapshotError::MissingMigration { from, to } => {
                write!(f, "no snapshot migration step {from} -> {to}")
            }
            SnapshotError::TooManySteps => write!(f, "snapshot migration chain too long"),
            SnapshotError::BadStep { from, to } => {
                write!(f, "snapshot migration step must move forward, got {from} -> {to}")
            }
            SnapshotError::MigrationFailed { step, reason } => {
                write!(f, "snapshot migration failed at schema {step}: {reason}")
            }
        }
    }
}

impl std::error::Error for SnapshotError {}

impl ModSnapshot {
    pub fn new(mod_id: &str, generation: u64, state_schema: u16, payload: Vec<u8>) -> Self {
        Self {
            mod_id: mod_id.to_string(),
            generation,
            state_schema,
            payload,
        }
    }

    /// 编码为字节串：`magic | fmt u16 | schema u16 | id_len u16 | id | gen u64 | payload_len u32 | payload | crc32 u32`。
    pub fn encode(&self) -> Result<Vec<u8>, SnapshotError> {
        let id = self.mod_id.as_bytes();
        if id.is_empty() || id.len() > MAX_SNAPSHOT_ID {
            return Err(SnapshotError::IdTooLong);
        }
        if self.payload.len() > MAX_SNAPSHOT_PAYLOAD {
            return Err(SnapshotError::PayloadTooLarge);
        }
        let payload_len = self.payload.len() as u32;
        let mut w = Writer::with_capacity(
            SNAPSHOT_MAGIC.len() + 2 + 2 + 2 + id.len() + 8 + 4 + payload_len as usize + 4,
        );
        w.put_bytes(SNAPSHOT_MAGIC);
        w.put_u16(SNAPSHOT_FORMAT_VERSION);
        w.put_u16(self.state_schema);
        w.put_u16(id.len() as u16);
        w.put_bytes(id);
        w.put_u64(self.generation);
        w.put_u32(payload_len);
        w.put_bytes(&self.payload);
        let mut out = w.into_bytes();
        let crc = crc32(&out);
        out.extend_from_slice(&crc.to_le_bytes());
        Ok(out)
    }

    /// 从字节串解码并校验 magic/格式版本/CRC32/边界。
    pub fn decode(bytes: &[u8]) -> Result<Self, SnapshotError> {
        if bytes.len() < SNAPSHOT_MAGIC.len() + 4 {
            return Err(SnapshotError::Corrupt("too short"));
        }
        let (body, crc_bytes) = bytes.split_at(bytes.len() - 4);
        let expected = u32::from_le_bytes([crc_bytes[0], crc_bytes[1], crc_bytes[2], crc_bytes[3]]);
        if crc32(body) != expected {
            return Err(SnapshotError::CrcMismatch);
        }
        let mut r = Reader::new(body);
        let magic = r
            .get_bytes(SNAPSHOT_MAGIC.len())
            .map_err(|_| SnapshotError::Corrupt("magic"))?;
        if magic != SNAPSHOT_MAGIC {
            return Err(SnapshotError::Corrupt("magic"));
        }
        let format = r.get_u16().map_err(|_| SnapshotError::Corrupt("format"))?;
        if format != SNAPSHOT_FORMAT_VERSION {
            return Err(SnapshotError::UnsupportedFormat(format));
        }
        let state_schema = r.get_u16().map_err(|_| SnapshotError::Corrupt("schema"))?;
        let id_len = r.get_u16().map_err(|_| SnapshotError::Corrupt("id_len"))? as usize;
        if id_len == 0 || id_len > MAX_SNAPSHOT_ID {
            return Err(SnapshotError::Corrupt("id_len"));
        }
        let id_bytes = r
            .get_bytes(id_len)
            .map_err(|_| SnapshotError::Corrupt("id"))?;
        let mod_id = std::str::from_utf8(id_bytes)
            .map_err(|_| SnapshotError::Corrupt("id_utf8"))?
            .to_string();
        let generation = r.get_u64().map_err(|_| SnapshotError::Corrupt("generation"))?;
        let payload_len = r.get_u32().map_err(|_| SnapshotError::Corrupt("payload_len"))? as usize;
        if payload_len > MAX_SNAPSHOT_PAYLOAD {
            return Err(SnapshotError::PayloadTooLarge);
        }
        let payload = r
            .get_bytes(payload_len)
            .map_err(|_| SnapshotError::Corrupt("payload"))?
            .to_vec();
        if !r.is_empty() {
            return Err(SnapshotError::Corrupt("trailing"));
        }
        Ok(Self {
            mod_id,
            generation,
            state_schema,
            payload,
        })
    }
}

/// 宿主侧单步迁移函数：输入旧 schema 的 guest payload，输出新 schema 的 payload。
pub type MigrateFn = dyn Fn(&[u8]) -> Result<Vec<u8>, String>;

/// schema 迁移表：`from -> (to, fn)`，按 from 唯一。
#[derive(Default)]
pub struct SnapshotMigrator {
    steps: BTreeMap<u16, (u16, Box<MigrateFn>)>,
}

impl fmt::Debug for SnapshotMigrator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnapshotMigrator")
            .field("steps", &self.steps.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl SnapshotMigrator {
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册一步 `from -> to`（必须 `from >= 1` 且 `to > from`）。
    /// 因此表内每一步严格前进，迁移链天然无环；环分支不存在，也不保留死错误。
    pub fn register(
        &mut self,
        from: u16,
        to: u16,
        f: impl Fn(&[u8]) -> Result<Vec<u8>, String> + 'static,
    ) -> Result<(), SnapshotError> {
        if from == 0 || to <= from {
            return Err(SnapshotError::BadStep { from, to });
        }
        if self.steps.len() >= MAX_MIGRATION_STEPS {
            return Err(SnapshotError::TooManySteps);
        }
        self.steps.insert(from, (to, Box::new(f)));
        Ok(())
    }

    /// 把 schema `from` 的 payload 迁移到 schema `to`。
    ///
    /// `to == from` 直接原样返回；`to < from` 报 [`SnapshotError::SchemaRegression`]；
    /// 链断裂报 [`SnapshotError::MissingMigration`]；步数超限报 [`SnapshotError::TooManySteps`]。
    pub fn migrate(&self, from: u16, to: u16, payload: &[u8]) -> Result<Vec<u8>, SnapshotError> {
        if to < from {
            return Err(SnapshotError::SchemaRegression { from, to });
        }
        let mut cur = from;
        let mut data = payload.to_vec();
        let mut taken = 0usize;
        while cur < to {
            if taken >= MAX_MIGRATION_STEPS {
                return Err(SnapshotError::TooManySteps);
            }
            let Some((next, f)) = self.steps.get(&cur) else {
                return Err(SnapshotError::MissingMigration { from: cur, to });
            };
            let next = *next;
            debug_assert!(next > cur, "register enforces strictly increasing schemas");
            if next > to {
                return Err(SnapshotError::MissingMigration { from: cur, to });
            }
            data = f(&data).map_err(|reason| SnapshotError::MigrationFailed { step: cur, reason })?;
            cur = next;
            taken += 1;
        }
        if cur != to {
            return Err(SnapshotError::MissingMigration { from: cur, to });
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_roundtrip_and_crc_rejection() {
        let s = ModSnapshot::new("hello.guest", 7, 2, vec![1, 2, 3, 4]);
        let bytes = s.encode().unwrap();
        assert_eq!(ModSnapshot::decode(&bytes).unwrap(), s);
        // 翻转 payload 某字节 → crc 不匹配
        let mut bad = bytes.clone();
        let idx = bad.len() - 6;
        bad[idx] ^= 0xFF;
        assert_eq!(ModSnapshot::decode(&bad), Err(SnapshotError::CrcMismatch));
        // 截断
        assert!(matches!(
            ModSnapshot::decode(&bytes[..bytes.len() - 10]),
            Err(SnapshotError::CrcMismatch) | Err(SnapshotError::Corrupt(_))
        ));
        // 尾部多余字节（重算 crc 后仍应被拒绝）
        let mut extra = bytes.clone();
        extra.extend_from_slice(b"x");
        let n = extra.len();
        let crc = crc32(&extra[..n - 4]);
        extra[n - 4..].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(ModSnapshot::decode(&extra), Err(SnapshotError::Corrupt("trailing")));
        // 空串
        assert!(ModSnapshot::decode(&[]).is_err());
        // 非法 magic（重算 crc 后应报 magic）
        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'X';
        let n = bad_magic.len();
        let crc = crc32(&bad_magic[..n - 4]);
        bad_magic[n - 4..].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(ModSnapshot::decode(&bad_magic), Err(SnapshotError::Corrupt("magic")));
    }

    #[test]
    fn snapshot_rejects_unsupported_format_version() {
        let mut s = ModSnapshot::new("m", 1, 1, vec![]).encode().unwrap();
        // format u16 在 magic 之后
        s[9..11].copy_from_slice(&9u16.to_le_bytes());
        let n = s.len();
        let crc = crc32(&s[..n - 4]);
        s[n - 4..].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(ModSnapshot::decode(&s), Err(SnapshotError::UnsupportedFormat(9)));
    }

    #[test]
    fn migrator_runs_chained_steps_and_passthrough() {
        let mut m = SnapshotMigrator::new();
        m.register(1, 2, |b| Ok([b, &[0x10]].concat())).unwrap();
        m.register(2, 3, |b| Ok([b, &[0x20]].concat())).unwrap();
        assert_eq!(m.migrate(2, 2, b"x").unwrap(), b"x");
        assert_eq!(m.migrate(1, 3, b"x").unwrap(), vec![b'x', 0x10, 0x20]);
        assert_eq!(m.migrate(1, 2, b"x").unwrap(), vec![b'x', 0x10]);
        assert_eq!(
            m.migrate(1, 4, b"x"),
            Err(SnapshotError::MissingMigration { from: 3, to: 4 })
        );
        assert_eq!(
            m.migrate(3, 2, b"x"),
            Err(SnapshotError::SchemaRegression { from: 3, to: 2 })
        );
        assert_eq!(m.migrate(3, 3, b"").unwrap(), b"");
    }

    #[test]
    fn migrator_rejects_bad_steps_and_reports_failures() {
        let mut m = SnapshotMigrator::new();
        assert_eq!(m.register(2, 2, |b| Ok(b.to_vec())), Err(SnapshotError::BadStep { from: 2, to: 2 }));
        assert_eq!(m.register(2, 1, |b| Ok(b.to_vec())), Err(SnapshotError::BadStep { from: 2, to: 1 }));
        m.register(1, 2, |_| Err("boom".to_string())).unwrap();
        assert_eq!(
            m.migrate(1, 2, b""),
            Err(SnapshotError::MigrationFailed { step: 1, reason: "boom".into() })
        );
        // 注册步数上限可精确触达，且刚好满额后下一步被拒。
        let mut full = SnapshotMigrator::new();
        for i in 0..MAX_MIGRATION_STEPS as u16 {
            let from = 100 + i * 2;
            full.register(from, from + 2, |b| Ok(b.to_vec())).unwrap();
        }
        assert_eq!(
            full.register(900, 902, |b| Ok(b.to_vec())),
            Err(SnapshotError::TooManySteps)
        );
        let max_from = 100 + (MAX_MIGRATION_STEPS as u16 - 1) * 2;
        assert_eq!(full.migrate(100, max_from + 2, b"x").unwrap(), b"x");
        assert_eq!(
            full.migrate(100, max_from + 4, b"x"),
            Err(SnapshotError::TooManySteps)
        );
    }

    #[test]
    fn encode_rejects_oversize_instead_of_truncating_or_asserting() {
        let too_big = ModSnapshot::new("m", 1, 1, vec![7; MAX_SNAPSHOT_PAYLOAD + 1]);
        assert_eq!(too_big.encode(), Err(SnapshotError::PayloadTooLarge));
        let long_id = ModSnapshot::new(&"x".repeat(MAX_SNAPSHOT_ID + 1), 1, 1, vec![]);
        assert_eq!(long_id.encode(), Err(SnapshotError::IdTooLong));
        let empty_id = ModSnapshot::new("", 1, 1, vec![]);
        assert_eq!(empty_id.encode(), Err(SnapshotError::IdTooLong));
        let exact = ModSnapshot::new("m", 1, 1, vec![3; MAX_SNAPSHOT_PAYLOAD]).encode().unwrap();
        assert_eq!(ModSnapshot::decode(&exact).unwrap().payload.len(), MAX_SNAPSHOT_PAYLOAD);
    }
}
