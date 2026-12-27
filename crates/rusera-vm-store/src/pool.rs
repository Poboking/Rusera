//! `StringTable` / `StrId` 池。
//!
//! 语义照 Kotlin `vars/StringTable.kt`：id 0 = 空串；intern 去重；`chars_total` 按
//! UTF-16 代码元计（R1）；`compact(live)` 0→0、未保活→-1、保活按旧 id 升序重排。
//! 与 POC 的差异：键与值都是 UTF-16 单元序列（`ErbStr`），不做 UTF-8 `String` 近似。

use std::collections::HashMap;

use crate::error::StoreFault;
use crate::types::ErbStr;

#[derive(Debug, Clone)]
pub struct StringTable {
    ids: HashMap<Vec<u16>, u32>,
    values: Vec<ErbStr>,
    chars: u64,
}

impl Default for StringTable {
    fn default() -> Self {
        Self::new()
    }
}

impl StringTable {
    pub fn new() -> Self {
        StringTable {
            ids: HashMap::new(),
            values: vec![ErbStr::empty()],
            chars: 0,
        }
    }

    /// 按 UTF-16 单元序列驻留。空串恒为 id 0。
    pub fn intern_units(&mut self, units: &[u16]) -> u32 {
        if units.is_empty() {
            return 0;
        }
        if let Some(&id) = self.ids.get(units) {
            return id;
        }
        let id = self.values.len() as u32;
        self.values.push(ErbStr::from_units(units));
        self.chars += units.len() as u64;
        self.ids.insert(units.to_vec(), id);
        id
    }

    /// 便捷入口：按 UTF-8 `&str` 编码为 UTF-16 后驻留。
    pub fn intern(&mut self, s: &str) -> u32 {
        let units: Vec<u16> = s.encode_utf16().collect();
        self.intern_units(&units)
    }

    pub fn lookup(&self, id: u32) -> Result<&ErbStr, StoreFault> {
        self.values
            .get(id as usize)
            .ok_or(StoreFault::PoolOutOfRange { id, size: self.values.len() })
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn chars_total(&self) -> u64 {
        self.chars
    }

    /// 仅查询驻留 id；命中不会改写池。空串恒为 0。
    pub(crate) fn id_of_units(&self, units: &[u16]) -> Option<u32> {
        if units.is_empty() {
            return Some(0);
        }
        self.ids.get(units).copied()
    }

    /// 越界返回 `None`（Kotlin `StringTable.lookupOrNull`，`StringTable.kt:84-85`）。
    pub fn lookup_or_null(&self, id: u32) -> Option<&ErbStr> {
        self.values.get(id as usize)
    }

    /// 按 UTF-8 串反查驻留 id；**不驻留**（Kotlin `StringTable.idOf`，`StringTable.kt:87`）。
    /// 空串恒为 id 0（池初始化即有，`intern_units` 对空串也返回 0）。
    pub fn id_of(&self, s: &str) -> Option<u32> {
        if s.is_empty() {
            return Some(0);
        }
        let units: Vec<u16> = s.encode_utf16().collect();
        self.ids.get(&units).copied()
    }

    /// 整池作废重建为仅含空串（Kotlin `StringTable.clear`，`StringTable.kt:96-102`）。
    /// 复位链不走此路（走 [`Self::compact`]）；清池会让仍持旧下标的槽悬空，
    /// 仅用于单测与「整池作废」的重建式时机。
    pub fn clear(&mut self) {
        self.ids.clear();
        self.values.clear();
        self.values.push(ErbStr::empty());
        self.chars = 0;
    }

    /// 按当前池大小开一张全 `false` 存活表（Kotlin `StringTable.newLiveMask`，
    /// `StringTable.kt:159`）；调用方逐载体标记存活后传给 [`Self::compact`]。
    pub fn new_live_mask(&self) -> Vec<bool> {
        vec![false; self.values.len()]
    }

    /// 保活压缩：返回旧 id → 新 id 映射（-1 = 死亡）。`live[0]` 恒为 true（空串）。
    pub fn compact(&mut self, live: &[bool]) -> Vec<i32> {
        let old = std::mem::take(&mut self.values);
        let mut remap = vec![-1i32; old.len()];
        if remap.is_empty() {
            self.ids.clear();
            self.values.push(ErbStr::empty());
            self.chars = 0;
            return remap;
        }
        remap[0] = 0;
        let kept_cap = old.len().min(live.iter().filter(|b| **b).count() + 1);
        let mut kept: Vec<ErbStr> = Vec::with_capacity(kept_cap);
        kept.push(ErbStr::empty());
        let mut kept_chars: u64 = 0;
        for i in 1..old.len() {
            if i < live.len() && live[i] {
                remap[i] = kept.len() as i32;
                kept_chars += old[i].len_units() as u64;
                kept.push(old[i].clone());
            }
        }
        if kept.len() == old.len() {
            // 无死亡条目：只刷新 chars，id 原样，不重建 map（Kotlin 同形）。
            self.chars = kept_chars;
            self.values = kept;
            return remap;
        }
        let mut ids: HashMap<Vec<u16>, u32> = HashMap::with_capacity(kept.len());
        for (idx, s) in kept.iter().enumerate().skip(1) {
            ids.insert(s.units().to_vec(), idx as u32);
        }
        self.ids = ids;
        self.values = kept;
        self.chars = kept_chars;
        remap
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intern_dedup_and_id_of() {
        let mut p = StringTable::new();
        assert_eq!(p.intern("AB"), 1);
        assert_eq!(p.intern("AB"), 1); // 同内容去重
        assert_eq!(p.intern("CD"), 2);
        assert_eq!(p.id_of("AB"), Some(1));
        assert_eq!(p.id_of("CD"), Some(2));
        assert_eq!(p.id_of("ZZ"), None); // 不驻留反查
        assert_eq!(p.id_of(""), Some(0)); // 空串恒为 0
        assert_eq!(p.len(), 3);
        assert_eq!(p.chars_total(), 4); // UTF-16 单元：AB(2)+CD(2)
    }

    #[test]
    fn lookup_or_null_and_clear() {
        let mut p = StringTable::new();
        p.intern("X");
        assert!(p.lookup_or_null(0).is_some());
        assert_eq!(p.lookup_or_null(1).map(|s| s.len_units()), Some(1));
        assert!(p.lookup_or_null(99).is_none());
        p.clear();
        assert_eq!(p.len(), 1);
        assert_eq!(p.chars_total(), 0);
        assert_eq!(p.id_of("X"), None);
        assert_eq!(p.lookup(0).unwrap().units(), &[] as &[u16]);
    }

    #[test]
    fn new_live_mask_and_compact_contracts() {
        let mut p = StringTable::new();
        p.intern("A"); // 旧 id 1
        p.intern("BB"); // 旧 id 2
        p.intern("CCC"); // 旧 id 3
        let mask = p.new_live_mask();
        assert_eq!(mask.len(), 4);
        assert!(mask.iter().all(|b| !b));

        // 存活 0 与 2：旧 0→0、旧 2→1；未保活 1/3→-1；保活按旧 id 升序重排。
        let mut live = vec![false; 4];
        live[0] = true;
        live[2] = true;
        let remap = p.compact(&live);
        assert_eq!(remap, vec![0, -1, 1, -1]);
        assert_eq!(p.len(), 2);
        assert_eq!(p.lookup(0).unwrap().units(), &[] as &[u16]);
        assert_eq!(String::from_utf16_lossy(p.lookup(1).unwrap().units()), "BB");
        assert_eq!(p.chars_total(), 2); // 仅保留 "BB"

        // 全存活捷径：remap 恒等、chars 不重建。
        let mut p2 = StringTable::new();
        p2.intern("A");
        let r2 = p2.compact(&[true, true]);
        assert_eq!(r2, vec![0, 1]);
        assert_eq!(p2.chars_total(), 1);
    }

    #[test]
    fn compacting_inconsistent_empty_values_restores_canonical_empty_pool() {
        let mut p = StringTable::new();
        p.values.clear();
        p.ids.insert(vec![b'X' as u16], 1);
        p.chars = 9;
        let remap = p.compact(&[]);
        assert!(remap.is_empty());
        assert_eq!(p.len(), 1);
        assert_eq!(p.chars_total(), 0);
        assert_eq!(p.lookup_or_null(0).unwrap().units(), &[] as &[u16]);
        assert_eq!(p.id_of("X"), None, "空 values 分支也必须丢弃悬空反查索引");
    }
}
