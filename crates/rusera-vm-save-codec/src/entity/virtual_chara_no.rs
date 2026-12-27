//! 虚拟角色编号注册表（Kotlin `VirtualCharaNoRegistry.kt` 1:1 port；§16 主方案 D）。
//!
//! 给投射实体分配 ≥10000 的虚拟 NO，与语料原生 `(NO:ARG)` 下标解耦；永不复用、
//! 同实体幂等、随 `.rt2` 持久化。无 Mod 时注册表为空，解析层完全旁路。
//! 宿主必须喂 `is_native_csv_no`（生产 = CharacterTable 模板 NO 集合），core 不扫 CSV。
//! 锚：`VirtualCharaNoRegistry.kt:34-332`。

use std::collections::HashMap;
use std::rc::Rc;

use crate::entity::error::EntityError;

pub const VIRTUAL_NO_BASE: i32 = 10_000;
pub const MAGIC: i32 = 0x564E_4F31; // "VNO1"
pub const FORMAT_VERSION: u16 = 1;
pub const MAX_ENTRIES: usize = 1 << 20;

/// 持久化形状：虚拟 NO → EntityId + 续发游标。锚：`:114-117`。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VirtualNoSnapshot {
    pub entries: HashMap<i32, i64>,
    pub next_candidate: i32,
}

/// 虚拟 NO 注册表（Kotlin `class VirtualCharaNoRegistry`）。
pub struct VirtualCharaNoRegistry {
    is_native_csv_no: Rc<dyn Fn(i32) -> bool>,
    entity_to_virtual_no: HashMap<i64, i32>,
    virtual_no_to_entity: HashMap<i32, i64>,
    next_candidate: i32,
}

impl VirtualCharaNoRegistry {
    /// 默认无原生 CSV 判定（测试 / 无 Mod 旁路）。
    pub fn new() -> Self {
        Self::with_native_csv_check(|_| false)
    }

    /// 注入宿主原生 CSV 编号判定。锚：`:35`。
    pub fn with_native_csv_check<F>(is_native_csv_no: F) -> Self
    where
        F: Fn(i32) -> bool + 'static,
    {
        Self {
            is_native_csv_no: Rc::new(is_native_csv_no),
            entity_to_virtual_no: HashMap::new(),
            virtual_no_to_entity: HashMap::new(),
            next_candidate: VIRTUAL_NO_BASE,
        }
    }

    fn is_native(&self, no: i32) -> bool {
        (self.is_native_csv_no)(no)
    }

    pub fn size(&self) -> usize {
        self.virtual_no_to_entity.len()
    }

    /// 为实体分配/取回虚拟 NO。NULL 实体拒绝；空间耗尽 fail-closed。锚：`:51-72`。
    pub fn allocate(&mut self, entity_id: i64) -> Result<i32, EntityError> {
        if entity_id == 0 {
            return Err(EntityError::new(
                "EntityId 为 NULL（0），不能分配虚拟 NO",
            ));
        }
        if let Some(&existing) = self.entity_to_virtual_no.get(&entity_id) {
            return Ok(existing);
        }
        let mut candidate = if self.next_candidate < VIRTUAL_NO_BASE {
            VIRTUAL_NO_BASE
        } else {
            self.next_candidate
        };
        while candidate <= i32::MAX
            && (self.is_native(candidate) || self.virtual_no_to_entity.contains_key(&candidate))
        {
            if candidate == i32::MAX {
                return Err(EntityError::new(format!(
                    "虚拟 NO 空间耗尽（候选已达 Int.MAX_VALUE 且被占用）：已分配 {} 个",
                    self.size()
                )));
            }
            candidate += 1;
        }
        if !(candidate >= VIRTUAL_NO_BASE && candidate <= i32::MAX) {
            return Err(EntityError::new(format!(
                "虚拟 NO 空间耗尽（候选越过 Int.MAX_VALUE）：已分配 {} 个",
                self.size()
            )));
        }
        self.entity_to_virtual_no.insert(entity_id, candidate);
        self.virtual_no_to_entity.insert(candidate, entity_id);
        self.next_candidate = if candidate == i32::MAX {
            i32::MAX
        } else {
            candidate + 1
        };
        Ok(candidate)
    }

    pub fn virtual_no_of(&self, entity_id: i64) -> Option<i32> {
        self.entity_to_virtual_no.get(&entity_id).copied()
    }

    pub fn entity_of(&self, virtual_no: i32) -> Option<i64> {
        self.virtual_no_to_entity.get(&virtual_no).copied()
    }

    /// 实体离场：解绑并让号退休（永不回池）。锚：`:84-88`。
    pub fn retire(&mut self, entity_id: i64) -> Option<i32> {
        let no = self.entity_to_virtual_no.remove(&entity_id)?;
        self.virtual_no_to_entity.remove(&no);
        Some(no)
    }

    pub fn snapshot(&self) -> VirtualNoSnapshot {
        VirtualNoSnapshot {
            entries: self.virtual_no_to_entity.clone(),
            next_candidate: self.next_candidate,
        }
    }

    /// 世界重置：只清登记、不动续发游标（幂等）。锚：`:108-111`。
    pub fn reset_identities(&mut self) {
        self.entity_to_virtual_no.clear();
        self.virtual_no_to_entity.clear();
    }

    /// 编码为 `.rt2` 虚拟 NO 段（大端）。锚：`:130-142`。
    pub fn encode(&self) -> Vec<u8> {
        let mut w = crate::entity::beio::BeWriter::new();
        w.write_i32(MAGIC);
        w.write_u16(FORMAT_VERSION);
        w.write_i32(self.next_candidate);
        w.write_i32(self.virtual_no_to_entity.len() as i32);
        // Map 的迭代序随哈希种子变化；持久化段按虚拟 NO 升序规范化。
        let mut entries: Vec<(i32, i64)> = self
            .virtual_no_to_entity
            .iter()
            .map(|(&no, &entity_id)| (no, entity_id))
            .collect();
        entries.sort_unstable_by_key(|(no, _)| *no);
        for (no, entity_id) in entries {
            w.write_i32(no);
            w.write_i64(entity_id);
        }
        w.into_bytes()
    }

    /// 并集合并（两遍：先全量校验，再写入；冲突绝不半并）。锚：`:152-166`。
    pub fn merge(&mut self, other: &VirtualCharaNoRegistry) -> Result<(), EntityError> {
        let mut ordered: Vec<(i32, i64)> = other
            .virtual_no_to_entity
            .iter()
            .map(|(&no, &entity_id)| (no, entity_id))
            .collect();
        ordered.sort_unstable_by_key(|(no, _)| *no);
        for &(no, entity_id) in &ordered {
            if no < VIRTUAL_NO_BASE {
                return Err(EntityError::new(format!(
                    "并入的虚拟 NO 越界：{no}（下界 {VIRTUAL_NO_BASE}）"
                )));
            }
            if self.is_native(no) {
                return Err(EntityError::new(format!(
                    "并入的虚拟 NO {no} 与现存 CSV 编号冲突"
                )));
            }
            if let Some(&mine) = self.virtual_no_to_entity.get(&no) {
                if mine != entity_id {
                    return Err(EntityError::new(format!(
                        "虚拟 NO {no} 分裂：本地 {mine} vs 快照 {entity_id}"
                    )));
                }
            }
            if let Some(&my_no) = self.entity_to_virtual_no.get(&entity_id) {
                if my_no != no {
                    return Err(EntityError::new(format!(
                        "实体 {entity_id} 分裂：本地 {my_no} vs 快照 {no}"
                    )));
                }
            }
        }
        for &(no, entity_id) in &ordered {
            self.virtual_no_to_entity.insert(no, entity_id);
            self.entity_to_virtual_no.insert(entity_id, no);
        }
        if other.next_candidate > self.next_candidate {
            self.next_candidate = other.next_candidate;
        }
        Ok(())
    }

    /// 解码快照字节并 merge 并入。锚：`:169-171`。
    pub fn merge_snapshot(&mut self, bytes: &[u8]) -> Result<(), EntityError> {
        let other = Self::decode(bytes, |_| false)?;
        self.merge(&other)
    }

    /// 用当前宿主原生判定校验快照，返回待提交副本（活注册表零写入）。锚：`:174`。
    pub fn prepare_snapshot(
        &self,
        snapshot: &VirtualNoSnapshot,
    ) -> Result<VirtualCharaNoRegistry, EntityError> {
        Self::restore(snapshot.clone(), self.is_native_csv_no.clone())
    }

    /// 校验并编码一个快照。锚：`:177`。
    pub fn encode_snapshot(
        &self,
        snapshot: &VirtualNoSnapshot,
    ) -> Result<Vec<u8>, EntityError> {
        Ok(self.prepare_snapshot(snapshot)?.encode())
    }

    /// prepare 合并：两遍校验并构造合并结果，活注册表零写入。锚：`:180-194`。
    pub fn prepare_merge_snapshot(
        &self,
        bytes: &[u8],
    ) -> Result<VirtualCharaNoRegistry, EntityError> {
        let other = Self::decode(bytes, |_| false)?;
        for (&no, &entity_id) in &other.virtual_no_to_entity {
            if let Some(&mine) = self.virtual_no_to_entity.get(&no) {
                if mine != entity_id {
                    return Err(EntityError::new(format!(
                        "虚拟 NO {no} 分裂：本地 {mine} vs 快照 {entity_id}"
                    )));
                }
            }
            if let Some(&my_no) = self.entity_to_virtual_no.get(&entity_id) {
                if my_no != no {
                    return Err(EntityError::new(format!(
                        "实体 {entity_id} 分裂：本地 {my_no} vs 快照 {no}"
                    )));
                }
            }
        }
        let other_next = other.next_candidate;
        let mut entries = HashMap::with_capacity(
            self.virtual_no_to_entity.len() + other.virtual_no_to_entity.len(),
        );
        entries.extend(self.virtual_no_to_entity.iter().map(|(&k, &v)| (k, v)));
        // other 在本函数内不再使用：直接 move 其映射，省一份整表克隆。
        entries.extend(other.virtual_no_to_entity);
        let merged = VirtualNoSnapshot {
            entries,
            next_candidate: self.next_candidate.max(other_next),
        };
        Self::restore(merged, self.is_native_csv_no.clone())
    }

    /// 槽档身份替换：空段清登记并保留续发游标。锚：`:197`。
    pub fn prepare_empty_snapshot(&self) -> Result<VirtualCharaNoRegistry, EntityError> {
        Self::restore(
            VirtualNoSnapshot {
                entries: HashMap::new(),
                next_candidate: self.next_candidate,
            },
            self.is_native_csv_no.clone(),
        )
    }

    /// commit：只接收本实例 prepare 出的已验证槽档身份。锚：`:200-206`。
    pub fn adopt_snapshot(&mut self, prepared: &VirtualCharaNoRegistry) {
        self.entity_to_virtual_no = prepared.entity_to_virtual_no.clone();
        self.virtual_no_to_entity = prepared.virtual_no_to_entity.clone();
        self.next_candidate = prepared.next_candidate;
    }

    /// 从 encode 产物重建（结构 + 语义全量校验）。锚：`:230-254`。
    pub fn decode<F>(bytes: &[u8], is_native_csv_no: F) -> Result<Self, EntityError>
    where
        F: Fn(i32) -> bool + 'static,
    {
        if bytes.len() < 14 {
            return Err(EntityError::new(format!(
                "虚拟 NO 注册表快照损坏: 长度不足: {}",
                bytes.len()
            )));
        }
        let mut r = crate::entity::beio::BeReader::new(bytes);
        let magic = r.read_i32()?;
        if magic != MAGIC {
            return Err(EntityError::new(format!("虚拟 NO 注册表快照损坏: 魔数不符 {magic:#x}")));
        }
        let version = r.read_u16()?;
        if version != FORMAT_VERSION {
            return Err(EntityError::new(format!(
                "虚拟 NO 注册表快照损坏: 版本 {version} 不支持（本引擎 v{FORMAT_VERSION}）"
            )));
        }
        let next_candidate = r.read_i32()?;
        let count = r.read_i32()?;
        if count < 0 || count as usize > MAX_ENTRIES {
            return Err(EntityError::new(format!("条目数越界: {count}")));
        }
        if next_candidate < VIRTUAL_NO_BASE {
            return Err(EntityError::new(format!("续发游标越界: {next_candidate}")));
        }
        let mut entries = HashMap::with_capacity(count as usize);
        for _ in 0..count {
            let no = r.read_i32()?;
            let entity_id = r.read_i64()?;
            if no < VIRTUAL_NO_BASE {
                return Err(EntityError::new(format!("虚拟 NO 越界: {no}")));
            }
            if entity_id == 0 {
                return Err(EntityError::new(format!("虚拟 NO {no} 绑定 NULL 实体")));
            }
            if entries.insert(no, entity_id).is_some() {
                return Err(EntityError::new(format!("虚拟 NO 重复: {no}")));
            }
        }
        if r.remaining() != 0 {
            return Err(EntityError::new(format!(
                "虚拟 NO 注册表快照损坏: 尾部多余 {} 字节",
                r.remaining()
            )));
        }
        Self::restore(
            VirtualNoSnapshot {
                entries,
                next_candidate,
            },
            Rc::new(is_native_csv_no),
        )
    }

    /// 从快照恢复（逐项 fail-closed）。锚：`:262-288`。
    pub fn restore(
        snapshot: VirtualNoSnapshot,
        is_native_csv_no: Rc<dyn Fn(i32) -> bool>,
    ) -> Result<VirtualCharaNoRegistry, EntityError> {
        if snapshot.next_candidate < VIRTUAL_NO_BASE {
            return Err(EntityError::new(format!(
                "虚拟 NO 续发游标越界：{}（下界 {VIRTUAL_NO_BASE}）",
                snapshot.next_candidate
            )));
        }
        let mut registry = VirtualCharaNoRegistry {
            is_native_csv_no,
            entity_to_virtual_no: HashMap::new(),
            virtual_no_to_entity: HashMap::new(),
            next_candidate: VIRTUAL_NO_BASE,
        };
        let mut max_used = VIRTUAL_NO_BASE - 1;
        let mut ordered: Vec<(i32, i64)> = snapshot
            .entries
            .iter()
            .map(|(&no, &entity_id)| (no, entity_id))
            .collect();
        ordered.sort_unstable_by_key(|(no, _)| *no);
        for (no, entity_id) in ordered {
            if no < VIRTUAL_NO_BASE {
                return Err(EntityError::new(format!(
                    "持久化虚拟 NO 越界：{no}（下界 {VIRTUAL_NO_BASE}）"
                )));
            }
            if entity_id == 0 {
                return Err(EntityError::new(format!(
                    "持久化虚拟 NO {no} 绑定 NULL 实体"
                )));
            }
            if registry.is_native(no) {
                return Err(EntityError::new(format!(
                    "持久化虚拟 NO {no} 与现存 CSV 编号冲突"
                )));
            }
            if registry.virtual_no_to_entity.contains_key(&no) {
                return Err(EntityError::new(format!("持久化虚拟 NO 重复：{no}")));
            }
            if let Some(existing_no) = registry.entity_to_virtual_no.get(&entity_id) {
                return Err(EntityError::new(format!(
                    "同一实体被持久化了两个虚拟 NO：{:?} 与 {no}",
                    Some(existing_no)
                )));
            }
            registry.virtual_no_to_entity.insert(no, entity_id);
            registry.entity_to_virtual_no.insert(entity_id, no);
            if no > max_used {
                max_used = no;
            }
        }
        if snapshot.next_candidate <= max_used {
            return Err(EntityError::new(format!(
                "虚拟 NO 续发游标 {} 不大于已用最大值 {max_used}（会复用已退休的号）",
                snapshot.next_candidate
            )));
        }
        registry.next_candidate = snapshot.next_candidate;
        Ok(registry)
    }
}

impl Default for VirtualCharaNoRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// 角色下标的唯一解析入口（Kotlin `VirtualCharaIndexResolver`，`:309-332`）。
///
/// `resolve(raw, chara_num) = if raw < chara_num { raw } else { registry.entity_of(raw)?.row }`，
/// 越界/未投射返回 [`VirtualCharaIndexResolver::OOR`]。解析层不持有投射状态、不做懒投影。
pub struct VirtualCharaIndexResolver<'a> {
    registry: &'a VirtualCharaNoRegistry,
    /// 与注册表 `is_native_csv_no` / 投射器 `activity_gate` 同一句柄口径：共享 `Rc<dyn Fn>`。
    row_of_entity: Rc<dyn Fn(i64) -> i32>,
}

impl<'a> VirtualCharaIndexResolver<'a> {
    pub const OOR: i32 = -1;

    pub fn new<F>(registry: &'a VirtualCharaNoRegistry, row_of_entity: F) -> Self
    where
        F: Fn(i64) -> i32 + 'static,
    {
        Self {
            registry,
            row_of_entity: Rc::new(row_of_entity),
        }
    }

    /// 复用已共享的行查询闭包（避免为同一宿主映射再包一层）。
    pub fn with_shared_row_lookup(
        registry: &'a VirtualCharaNoRegistry,
        row_of_entity: Rc<dyn Fn(i64) -> i32>,
    ) -> Self {
        Self {
            registry,
            row_of_entity,
        }
    }

    /// 解析角色下标；返回行号或 OOR。`chara_num` 为解析时刻 CHARANUM（≥0）。锚：`:318-326`。
    pub fn resolve(&self, raw: i64, chara_num: i32) -> Result<i32, EntityError> {
        if chara_num < 0 {
            return Err(EntityError::new(format!("CHARANUM 不能为负：{chara_num}")));
        }
        if raw < 0 {
            return Ok(Self::OOR);
        }
        if raw < chara_num as i64 {
            return Ok(raw as i32);
        }
        if raw > i32::MAX as i64 {
            return Ok(Self::OOR);
        }
        let entity_id = match self.registry.entity_of(raw as i32) {
            Some(id) => id,
            None => return Ok(Self::OOR),
        };
        let row = (self.row_of_entity)(entity_id);
        if (0..chara_num).contains(&row) {
            Ok(row)
        } else {
            Ok(Self::OOR)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocate_idempotent_and_never_reuses() {
        let mut reg = VirtualCharaNoRegistry::new();
        let id = 0x0002_0001_0000_0001i64;
        let no = reg.allocate(id).unwrap();
        assert_eq!(no, VIRTUAL_NO_BASE);
        assert_eq!(reg.allocate(id).unwrap(), no);
        assert_eq!(reg.virtual_no_of(id), Some(no));
        assert_eq!(reg.entity_of(no), Some(id));
        assert_eq!(reg.retire(id), Some(no));
        assert_eq!(reg.virtual_no_of(id), None);
        // 退休后再分配拿新号，不回池
        let no2 = reg.allocate(id).unwrap();
        assert_eq!(no2, VIRTUAL_NO_BASE + 1);
    }

    #[test]
    fn native_csv_conflict_skipped() {
        let mut reg = VirtualCharaNoRegistry::with_native_csv_check(|n| n == VIRTUAL_NO_BASE);
        let id = 1i64;
        assert_eq!(reg.allocate(id).unwrap(), VIRTUAL_NO_BASE + 1);
    }

    #[test]
    fn encode_decode_roundtrip_and_restore_guard() {
        let mut reg = VirtualCharaNoRegistry::new();
        let id = 0x0002_0001_0000_0001i64;
        reg.allocate(id).unwrap();
        let bytes = reg.encode();
        let restored = VirtualCharaNoRegistry::decode(&bytes, |_| false).unwrap();
        assert_eq!(restored.virtual_no_of(id), Some(VIRTUAL_NO_BASE));
        // 游标不大于已用最大值 → 拒绝
        let mut bad = reg.snapshot();
        bad.next_candidate = VIRTUAL_NO_BASE; // 游标 <= 已用最大（10000）→ 拒绝复用
        assert!(VirtualCharaNoRegistry::restore(bad, Rc::new(|_| false)).is_err());
    }

    #[test]
    fn resolver_native_and_virtual() {
        let mut reg = VirtualCharaNoRegistry::new();
        let id = 0x0002_0001_0000_0001i64;
        let no = reg.allocate(id).unwrap();
        let resolver = VirtualCharaIndexResolver::new(&reg, move |e| if e == id { 3 } else { -1 });
        assert_eq!(resolver.resolve(0, 200).unwrap(), 0);
        assert_eq!(resolver.resolve(150, 200).unwrap(), 150);
        assert_eq!(resolver.resolve(no as i64, 200).unwrap(), 3);
        assert_eq!(resolver.resolve(99999, 200).unwrap(), VirtualCharaIndexResolver::OOR);
        assert_eq!(resolver.resolve(-1, 200).unwrap(), VirtualCharaIndexResolver::OOR);
    }

    #[test]
    fn encoded_entries_are_sorted_and_stable_across_hash_seeds() {
        let build = || {
            let mut reg = VirtualCharaNoRegistry::new();
            reg.allocate(0x2000_0000_0000_0002).unwrap();
            reg.allocate(0x2000_0000_0000_0001).unwrap();
            reg.encode()
        };
        let left = build();
        let right = build();
        assert_eq!(left, right);
        // magic(4)+version(2)+cursor(4)+count(4) 后每条 12B，NO 必须严格升序。
        let count = i32::from_be_bytes(left[10..14].try_into().unwrap());
        assert_eq!(count, 2);
        let first = i32::from_be_bytes(left[14..18].try_into().unwrap());
        let second = i32::from_be_bytes(left[26..30].try_into().unwrap());
        assert!(first < second);
    }

    #[test]
    fn restore_duplicate_entity_diagnostic_is_stable_and_names_lower_no_first() {
        let entity = 0x0002_0001_0000_0001i64;
        for _ in 0..12 {
            let snapshot = VirtualNoSnapshot {
                entries: HashMap::from([
                    (VIRTUAL_NO_BASE + 7, entity),
                    (VIRTUAL_NO_BASE + 2, entity),
                    (VIRTUAL_NO_BASE + 5, entity),
                ]),
                next_candidate: VIRTUAL_NO_BASE + 100,
            };
            let error = match VirtualCharaNoRegistry::restore(snapshot, Rc::new(|_| false)) {
                Err(error) => error,
                Ok(_) => panic!("duplicate entity mapping must be rejected"),
            };
            let lower = VIRTUAL_NO_BASE + 2;
            assert!(
                error.message.contains(&format!("Some({lower}) 与 {}", lower + 3)),
                "{}",
                error.message
            );
        }
    }
}
