//! 资产索引 = 「键 → 有序候选表」的不可变快照（`format=1`）（源 `core/asset/AssetIndex.kt`）。
//!
//! 每个键的候选表按 [`AssetClaim`] 降序，`claims(key).first()` 即胜者；败者由
//! [`AssetIndex::conflicts`] 交给可观测面，不静默丢弃。`MOD` 是装载期事实，不进落盘索引。

use std::collections::BTreeMap;

use crate::asset_claim::AssetClaim;
use crate::asset_key::AssetKey;

/// 不可变资产索引。
#[derive(Clone, Debug, Default)]
pub struct AssetIndex {
    table: BTreeMap<AssetKey, Vec<AssetClaim>>,
}

impl AssetIndex {
    /// 线格式版本：改结构必须进位（老端认不出即拒，不猜）。
    pub const FORMAT: i32 = 1;

    /// 空索引（Kotlin `AssetIndex.EMPTY`）。
    pub fn empty() -> Self {
        Self { table: BTreeMap::new() }
    }

    /// 不同资产键的个数（不是 claim/entries 条数；需要条目数用 [`Self::claim_count`]）。
    pub fn key_count(&self) -> usize {
        self.table.len()
    }

    /// 全部 claim（= 线格式 `entries`）条数；一个键可有多条候选，故可大于 [`Self::key_count`]。
    pub fn claim_count(&self) -> usize {
        self.table.values().map(Vec::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    /// 全部键（按路径升序，供 lint/诊断稳定输出）。
    pub fn keys(&self) -> Vec<AssetKey> {
        self.table.keys().cloned().collect()
    }

    /// 某键的候选表（降序，首条即胜者）；未命中返回空切片。
    pub fn claims(&self, key: &AssetKey) -> &[AssetClaim] {
        self.table.get(key).map(Vec::as_slice).unwrap_or(&[])
    }

    /// 某键的胜者；未命中返回 `None`。
    pub fn winner(&self, key: &AssetKey) -> Option<&AssetClaim> {
        self.table.get(key).and_then(|v| v.first())
    }

    /// 某键的败者（胜者之后的所有候选），用于 `AssetConflict` 记账。
    pub fn conflicts(&self, key: &AssetKey) -> &[AssetClaim] {
        self.table.get(key).map(|v| &v[1..]).unwrap_or(&[])
    }

    pub fn contains(&self, key: &AssetKey) -> bool {
        self.table.contains_key(key)
    }

    /// 追加一条 claim，返回新索引（同键重新排序）。同键同身份（origin + owner.kind +
    /// owner.id）重复返回 `Err` —— 与 [`AssetIndex::of`]/解码期同一口径，保证
    /// `encode → decode` 往返闭合。
    pub fn plus(&self, claim: AssetClaim) -> Result<AssetIndex, String> {
        let mut table = self.table.clone();
        let entry = table.entry(claim.key.clone()).or_default();
        push_checked(entry, claim)?;
        entry.sort_by(|a, b| b.precedence_cmp(a));
        Ok(AssetIndex { table })
    }

    /// 由 claim 集合建索引。
    ///
    /// 同键同身份（origin + owner.kind + owner.id）出现两条 ⇒ `Err`：重复声明是坏档，
    /// 不能靠「后者覆盖前者」把数据问题藏起来。
    pub fn of(claims: impl IntoIterator<Item = AssetClaim>) -> Result<AssetIndex, String> {
        let list: Vec<AssetClaim> = claims.into_iter().collect();
        if list.is_empty() {
            return Ok(AssetIndex::empty());
        }
        let mut grouped: BTreeMap<AssetKey, Vec<AssetClaim>> = BTreeMap::new();
        for claim in list {
            let entry = grouped.entry(claim.key.clone()).or_default();
            push_checked(entry, claim)?;
        }
        for vec in grouped.values_mut() {
            vec.sort_by(|a, b| b.precedence_cmp(a));
        }
        Ok(AssetIndex { table: grouped })
    }

    /// 由单条 claim 建索引（测试与装配期逐条登记用）。
    pub fn single(claim: AssetClaim) -> Result<AssetIndex, String> {
        Self::of([claim])
    }
}

/// 同键候选表内插入前的唯一性校验（身份 = origin + owner.kind + owner.id）。
fn push_checked(entry: &mut Vec<AssetClaim>, claim: AssetClaim) -> Result<(), String> {
    if entry.iter().any(|c| c.identity() == claim.identity()) {
        return Err(format!(
            "重复声明：key={} origin={:?} owner={}",
            claim.key, claim.origin, claim.owner.id
        ));
    }
    entry.push(claim);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_origin::{AssetOrigin, AssetOwner, AssetOwnerKind};

    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn claim(key: &str, origin: AssetOrigin, seq: i64) -> AssetClaim {
        AssetClaim::new(
            AssetKey::require(key),
            origin,
            AssetOwner::new(AssetOwnerKind::Pack, "p", "").unwrap(),
            10,
            SHA,
            0,
            seq,
        )
        .unwrap()
    }

    #[test]
    fn winner_descending_and_conflicts() {
        let idx = AssetIndex::of([
            claim("a.png", AssetOrigin::Pack, 1),
            claim("a.png", AssetOrigin::User, 2),
            claim("b.png", AssetOrigin::Bundled, 0),
        ])
        .unwrap();
        assert_eq!(idx.key_count(), 2);
        assert_eq!(idx.claim_count(), 3);
        assert_eq!(idx.winner(&AssetKey::require("a.png")).unwrap().origin, AssetOrigin::User);
        assert_eq!(idx.conflicts(&AssetKey::require("a.png")).len(), 1);
        assert!(idx.winner(&AssetKey::require("missing")).is_none());
        assert_eq!(idx.keys().len(), 2);
    }

    #[test]
    fn plus_returns_new_snapshot_and_duplicate_identity_rejected() {
        let idx = AssetIndex::single(claim("a.png", AssetOrigin::Pack, 1)).unwrap();
        let next = idx.plus(claim("a.png", AssetOrigin::User, 2)).unwrap();
        assert_eq!(idx.key_count(), 1); // 原索引不变
        assert_eq!(idx.claim_count(), 1);
        assert_eq!(next.key_count(), 1);
        assert_eq!(next.claim_count(), 2);
        assert_eq!(next.winner(&AssetKey::require("a.png")).unwrap().origin, AssetOrigin::User);

        let dup = AssetIndex::of([
            claim("a.png", AssetOrigin::Pack, 1),
            claim("a.png", AssetOrigin::Pack, 2), // 同 origin/owner/key ⇒ 同身份
        ]);
        assert!(dup.is_err());
        // plus 与 of 同口径：重复身份被拒，且 encode→decode 对 plus 产物闭合。
        let err = idx.plus(claim("a.png", AssetOrigin::Pack, 9));
        assert!(err.is_err(), "plus must reject duplicate identity");
        let idx2 = next.plus(claim("a.png", AssetOrigin::Bundled, 3)).unwrap();
        let encoded = crate::asset_index_codec::encode(&idx2).unwrap();
        let decoded = crate::asset_index_codec::decode(&encoded).unwrap();
        assert_eq!(decoded.key_count(), 1);
        assert_eq!(decoded.claim_count(), 3);
        assert_eq!(decoded.claims(&AssetKey::require("a.png")).len(), 3);
    }
}
