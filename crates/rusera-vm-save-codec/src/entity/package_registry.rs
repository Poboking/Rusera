//! 包短 ID 注册表（Kotlin `PackageShortIdRegistry.kt` 1:1 port）。
//!
//! 跨设备导入的**身份层**：包名 ↔ 15 位短 ID 双向映射 + 锁定集合 + 单调 nextId。
//! 编码格式（大端）：`"PREG"` + u16 版本 1 + i32 nextId + i32 条目数；
//! 每条 `i32 id + u8 locked + u16 nameLen + UTF-8 name`。
//! 装载期严格校验：魔数/版本/长度/双射/内核保留/尾部零字节，任何不符即拒绝，不静默重建。
//! 锚：`PackageShortIdRegistry.kt:14-213`。

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::entity::beio::{BeReader, BeWriter};
use crate::entity::error::{EntityError, EntityErrorKind, RegistryConflictError};
use crate::entity::id_codec::{CORE_PKG_SHORT_ID, MAX_PKG_SHORT_ID};

pub const CORE_PACKAGE_ID: &str = "__core__";
pub const MAGIC: i32 = 0x5052_4547; // "PREG"
pub const FORMAT_VERSION: u16 = 1;
pub const MAX_ENTRIES: usize = 32_768;

/// 注册表快照（跨设备导入计划的输入；`PackageShortIdRegistry.kt:31-36`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageRegistrySnapshot {
    /// 包名 → 短 ID（BTreeMap 保证编码/合并顺序确定）。
    pub entries: BTreeMap<String, i32>,
    pub next_id: i32,
    pub locked_ids: HashSet<i32>,
}

impl PackageRegistrySnapshot {
    pub fn new(
        entries: BTreeMap<String, i32>,
        next_id: i32,
        locked_ids: HashSet<i32>,
    ) -> Self {
        Self {
            entries,
            next_id,
            locked_ids,
        }
    }
}

/// 运行期注册表（Kotlin `PackageShortIdRegistry`）。
#[derive(Debug, Clone)]
pub struct PackageShortIdRegistry {
    by_name: HashMap<String, i32>,
    by_id: HashMap<i32, String>,
    /// 插入顺序（编码顺序与 Kotlin LinkedHashMap 一致）。
    order: Vec<String>,
    next_id: i32,
    locked_ids: HashSet<i32>,
}

impl Default for PackageShortIdRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl PackageShortIdRegistry {
    /// 新建并预注册内核包 `__core__ = 1`（`PackageShortIdRegistry.kt:46-49`）。
    pub fn new() -> Self {
        let mut by_name = HashMap::new();
        let mut by_id = HashMap::new();
        by_name.insert(CORE_PACKAGE_ID.to_string(), CORE_PKG_SHORT_ID);
        by_id.insert(CORE_PKG_SHORT_ID, CORE_PACKAGE_ID.to_string());
        Self {
            by_name,
            by_id,
            order: vec![CORE_PACKAGE_ID.to_string()],
            next_id: 2,
            locked_ids: HashSet::new(),
        }
    }

    /// 当前快照（`PackageShortIdRegistry.kt:52-58`）。
    pub fn snapshot(&self) -> PackageRegistrySnapshot {
        let entries: BTreeMap<String, i32> = self
            .order
            .iter()
            .map(|name| (name.clone(), self.by_name[name]))
            .collect();
        PackageRegistrySnapshot {
            entries,
            next_id: self.next_id,
            locked_ids: self.locked_ids.clone(),
        }
    }

    /// 用快照字节整体替换（读档恢复注册表；`PackageShortIdRegistry.kt:61-64`）。
    pub fn replace_snapshot(&mut self, bytes: &[u8]) -> Result<(), EntityError> {
        let restored = Self::decode(bytes)?;
        *self = restored;
        Ok(())
    }

    pub fn count(&self) -> usize {
        self.by_name.len()
    }

    pub fn short_id_of(&self, package_id: &str) -> Option<i32> {
        self.by_name.get(package_id).copied()
    }

    pub fn package_id_of(&self, short_id: i32) -> Option<&str> {
        self.by_id.get(&short_id).map(String::as_str)
    }

    pub fn is_locked(&self, short_id: i32) -> bool {
        self.locked_ids.contains(&short_id)
    }

    /// 分配短 ID：已存在幂等返回；否则取 nextId 并递增。锚：`:84-93`。
    pub fn allocate(&mut self, package_id: &str) -> Result<i32, EntityError> {
        if package_id.trim().is_empty() {
            return Err(EntityError::with_kind(EntityErrorKind::InvalidArgument, "packageId 不能为空"));
        }
        if let Some(&existing) = self.by_name.get(package_id) {
            return Ok(existing);
        }
        if self.next_id > MAX_PKG_SHORT_ID {
            return Err(EntityError::with_kind(EntityErrorKind::CapacityExceeded, format!(
                "包短 ID 已耗尽（上限 {MAX_PKG_SHORT_ID}）"
            )));
        }
        let id = self.next_id;
        self.next_id += 1;
        self.by_name.insert(package_id.to_string(), id);
        self.by_id.insert(id, package_id.to_string());
        self.order.push(package_id.to_string());
        Ok(id)
    }

    /// 锁定短 ID（跨设备导入后禁止再分配）。锚：`:96-101`。
    pub fn lock(&mut self, short_id: i32) -> Result<(), EntityError> {
        if !self.by_id.contains_key(&short_id) {
            return Err(EntityError::with_kind(
                EntityErrorKind::NotFound,
                format!("无法锁定未注册的短 ID: {short_id}"),
            ));
        }
        self.locked_ids.insert(short_id);
        Ok(())
    }

    /// 合并导入快照：同包同 ID 幂等；同包异 ID / 同 ID 异包 → [`RegistryConflictError`]。
    /// 新条目注册并锁定；nextId 取 max。锚：`PackageShortIdRegistry.kt:110-137`。
    pub fn merge_snapshot(&mut self, bytes: &[u8]) -> Result<(), RegistryConflictError> {
        let imported = Self::decode(bytes).map_err(RegistryConflictError::invalid_snapshot)?;
        let snapshot = imported.snapshot();
        // 先完成全部冲突校验，再一次性写入；中途拒绝不得留下已合并条目或锁。
        for (package_id, imported_id) in &snapshot.entries {
            if let Some(&existing_id) = self.by_name.get(package_id) {
                if existing_id != *imported_id {
                    return Err(RegistryConflictError::package_id_collision(format!(
                        "包 {package_id} 在本机已分配短 ID {existing_id}，导入快照为 {imported_id}（跨设备身份冲突，拒绝合并）"
                    )));
                }
            } else if let Some(existing_package) = self.by_id.get(imported_id) {
                return Err(RegistryConflictError::short_id_collision(format!(
                    "短 ID {imported_id} 在本机已属于包 {existing_package}，导入快照属于 {package_id}（跨设备身份冲突，拒绝合并）"
                )));
            }
        }
        for (package_id, imported_id) in &snapshot.entries {
            if !self.by_name.contains_key(package_id) {
                self.by_name.insert(package_id.clone(), *imported_id);
                self.by_id.insert(*imported_id, package_id.clone());
                self.order.push(package_id.clone());
            }
            self.locked_ids.insert(*imported_id);
        }
        self.next_id = self.next_id.max(snapshot.next_id);
        Ok(())
    }

    /// 编码当前注册表（`PackageShortIdRegistry.kt:140-158`）。
    pub fn encode(&self) -> Vec<u8> {
        Self::encode_entries(
            self.order.len(),
            self.order.iter().map(|name| (name.as_str(), self.by_name[name])),
            self.next_id,
            &self.locked_ids,
        )
    }

    /// 编码任意快照（导入计划把目标 + 源合并后的注册表落盘用；`EntityIdImportPlan.kt:124-138`）。
    pub fn encode_snapshot(
        entries: &BTreeMap<String, i32>,
        next_id: i32,
        locked_ids: &HashSet<i32>,
    ) -> Vec<u8> {
        Self::encode_entries(
            entries.len(),
            entries.iter().map(|(name, &id)| (name.as_str(), id)),
            next_id,
            locked_ids,
        )
    }

    /// 单一编码核（`encode`/`encode_snapshot` 仅决定条目来源与顺序）。
    fn encode_entries<'a>(
        count: usize,
        entries: impl Iterator<Item = (&'a str, i32)>,
        next_id: i32,
        locked_ids: &HashSet<i32>,
    ) -> Vec<u8> {
        let mut w = BeWriter::with_capacity(64 + count * 32);
        w.write_i32(MAGIC);
        w.write_u16(FORMAT_VERSION);
        w.write_i32(next_id);
        w.write_i32(count as i32);
        for (name, id) in entries {
            w.write_i32(id);
            w.write_u8(if locked_ids.contains(&id) { 1 } else { 0 });
            w.write_i32(name.len() as i32);
            w.write_bytes(name.as_bytes());
        }
        w.into_bytes()
    }

    /// 严格解码（`PackageShortIdRegistry.kt:161-212`）。
    pub fn decode(bytes: &[u8]) -> Result<Self, EntityError> {
        if bytes.len() < 14 {
            return Err(EntityError::with_kind(EntityErrorKind::Truncated, format!(
                "注册表快照长度不足: {}（至少 14 字节）",
                bytes.len()
            )));
        }
        let mut r = BeReader::new(bytes);
        let magic = r.read_i32().map_err(EntityError::from)?;
        if magic != MAGIC {
            return Err(EntityError::with_kind(
                EntityErrorKind::InvalidFormat,
                format!("注册表魔数不符: {magic:#x}"),
            ));
        }
        let version = r.read_u16().map_err(EntityError::from)?;
        if version != FORMAT_VERSION {
            return Err(EntityError::with_kind(
                EntityErrorKind::InvalidFormat,
                format!("注册表版本不支持: {version}"),
            ));
        }
        let next_id = r.read_i32().map_err(EntityError::from)?;
        if !(2..=(MAX_PKG_SHORT_ID + 1)).contains(&next_id) {
            return Err(EntityError::with_kind(
                EntityErrorKind::InvalidFormat,
                format!("nextId 越域: {next_id}"),
            ));
        }
        let count = r.read_i32().map_err(EntityError::from)?;
        if !(1..=MAX_ENTRIES as i32).contains(&count) {
            return Err(EntityError::with_kind(
                EntityErrorKind::InvalidFormat,
                format!("条目数越域: {count}"),
            ));
        }
        let mut registry = Self::new();
        let mut saw_core = false;
        for _ in 0..count {
            let id = r.read_i32().map_err(EntityError::from)?;
            if !(1..=MAX_PKG_SHORT_ID).contains(&id) {
                return Err(EntityError::with_kind(
                    EntityErrorKind::InvalidFormat,
                    format!("短 ID 越域: {id}"),
                ));
            }
            let locked = r.read_u8().map_err(EntityError::from)?;
            if locked > 1 {
                return Err(EntityError::with_kind(
                    EntityErrorKind::InvalidFormat,
                    format!("locked 标志非法: {locked}"),
                ));
            }
            // 注册表名长是 i32（与 EntityPayloadCodec 的 u16 名长不同，勿混）。
            let name_len = r.read_i32().map_err(EntityError::from)?;
            if name_len <= 0 || name_len as usize > bytes.len() {
                return Err(EntityError::with_kind(
                    EntityErrorKind::InvalidFormat,
                    format!("名长越界: {name_len}"),
                ));
            }
            let name_bytes = r.read_bytes(name_len as usize).map_err(EntityError::from)?;
            let name = std::str::from_utf8(name_bytes)
                .map(str::to_owned)
                .map_err(|e| {
                    EntityError::with_kind(
                        EntityErrorKind::InvalidFormat,
                        format!("包名不是合法 UTF-8: {e}"),
                    )
                })?;
            if name.is_empty() {
                return Err(EntityError::with_kind(EntityErrorKind::InvalidFormat, "空包名"));
            }
            // 双射一致性（构造期已预注册 __core__=1）。
            if let Some(existing_name) = registry.by_id.get(&id) {
                if existing_name != &name {
                    return Err(EntityError::with_kind(EntityErrorKind::InvalidFormat, format!(
                        "短 ID {id} 双射冲突：已属于 {existing_name}，快照为 {name}"
                    )));
                }
            }
            if let Some(existing_id) = registry.by_name.get(&name) {
                if existing_id != &id {
                    return Err(EntityError::with_kind(EntityErrorKind::InvalidFormat, format!(
                        "包 [{name}] 双射冲突：已占 {existing_id}，快照为 {id}"
                    )));
                }
            }
            if !registry.by_name.contains_key(&name) {
                registry.by_name.insert(name.clone(), id);
                registry.by_id.insert(id, name.clone());
                registry.order.push(name.clone());
            }
            if id == CORE_PKG_SHORT_ID {
                if name != CORE_PACKAGE_ID {
                    return Err(EntityError::with_kind(EntityErrorKind::InvalidFormat, format!(
                        "1 号短 ID 被非内核包占用: {name}"
                    )));
                }
                saw_core = true;
            }
            if locked == 1 {
                registry.locked_ids.insert(id);
            }
        }
        if !saw_core {
            return Err(EntityError::with_kind(EntityErrorKind::InvalidFormat, format!(
                "注册表缺少内核包 {CORE_PACKAGE_ID}（短 ID {CORE_PKG_SHORT_ID}）"
            )));
        }
        if r.remaining() != 0 {
            return Err(EntityError::with_kind(EntityErrorKind::InvalidFormat, format!(
                "注册表尾部多余 {} 字节",
                r.remaining()
            )));
        }
        if let Some(&max_id) = registry.by_id.keys().max() {
            if max_id >= next_id {
                return Err(EntityError::with_kind(EntityErrorKind::InvalidFormat, format!(
                    "nextId={next_id} 必须大于已用最大短 ID {max_id}"
                )));
            }
        }
        registry.next_id = next_id;
        Ok(registry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocate_idempotent_and_encode_decode_roundtrip() {
        let mut reg = PackageShortIdRegistry::new();
        assert_eq!(reg.allocate("mod.a").unwrap(), 2);
        assert_eq!(reg.allocate("mod.a").unwrap(), 2);
        assert_eq!(reg.allocate("mod.b").unwrap(), 3);
        reg.lock(2).unwrap();
        let bytes = reg.encode();
        let restored = PackageShortIdRegistry::decode(&bytes).unwrap();
        assert_eq!(restored.short_id_of("mod.a"), Some(2));
        assert_eq!(restored.short_id_of("mod.b"), Some(3));
        assert!(restored.is_locked(2));
        assert_eq!(restored.next_id, 4);
    }

    #[test]
    fn merge_conflict_rejected_and_idempotent() {
        // 同 ID 异包
        let mut target = PackageShortIdRegistry::new();
        target.allocate("mod.a").unwrap(); // 2
        let mut source = PackageShortIdRegistry::new();
        source.allocate("mod.b").unwrap(); // 2
        assert!(target.merge_snapshot(&source.encode()).is_err());

        // 同包异 ID：source 先占 2 给 mod.z，再把 mod.a 分到 3
        let mut target2 = PackageShortIdRegistry::new();
        target2.allocate("mod.a").unwrap(); // 2
        let mut source2 = PackageShortIdRegistry::new();
        source2.allocate("mod.z").unwrap(); // 2
        source2.allocate("mod.a").unwrap(); // 3
        assert!(target2.merge_snapshot(&source2.encode()).is_err());

        // 同包同 ID 幂等 + 新包合并成功
        let mut target3 = PackageShortIdRegistry::new();
        target3.allocate("mod.a").unwrap();
        let mut source3 = PackageShortIdRegistry::new();
        source3.allocate("mod.a").unwrap();
        source3.allocate("mod.b").unwrap();
        target3.merge_snapshot(&source3.encode()).unwrap();
        assert_eq!(target3.short_id_of("mod.b"), Some(3));
    }

    #[test]
    fn decode_rejects_bad_magic_and_trailing() {
        let mut bad = PackageShortIdRegistry::new().encode();
        bad[0] ^= 0xFF;
        assert!(PackageShortIdRegistry::decode(&bad).is_err());
        let mut good = PackageShortIdRegistry::new().encode();
        good.push(0);
        assert!(PackageShortIdRegistry::decode(&good).is_err());
    }

    #[test]
    fn merge_conflict_after_new_entries_leaves_registry_and_locks_untouched() {
        let mut target = PackageShortIdRegistry::new();
        target.allocate("mod.z").unwrap(); // 2
        let before = target.encode();
        let mut source = PackageShortIdRegistry::new();
        source.allocate("mod.a").unwrap(); // 2 (would sort before conflict)
        source.allocate("mod.z").unwrap(); // 3 conflicts with target mod.z=2
        let error = target.merge_snapshot(&source.encode()).unwrap_err();
        assert!(error.to_string().contains("mod.z"), "{error}");
        assert_eq!(target.short_id_of("mod.a"), None, "被拒导入不得吞入早先的新条目");
        assert!(!target.is_locked(2), "被拒导入不得残留短 ID 锁");
        assert_eq!(target.encode(), before, "失败合并必须原子无副作用");
    }
}
