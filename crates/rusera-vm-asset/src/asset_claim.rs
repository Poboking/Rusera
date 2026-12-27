//! 一条资产声明（claim）——「某个 owner 声称 key 的内容是 sha256」的可裁决事实
//! （源 `core/asset/AssetClaim.kt`）。

use std::cmp::Ordering;

use crate::asset_key::{compare_utf16, AssetKey};
use crate::asset_origin::{AssetOrigin, AssetOwner};

/// 64 位小写十六进制 sha256 判定（大写拒收：写侧恒小写，避免同内容两种写法）。
pub fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value.chars().all(|ch| ch.is_ascii_digit() || ('a'..='f').contains(&ch))
}

/// 资产声明。优先级比较写死在 [`AssetClaim::precedence_cmp`]（升序，**大者胜**）：
/// 1. [`AssetOrigin::rank`]（USER>MOD>PACK>BUNDLED）；
/// 2. `priority`（同 origin 内显式优先级）；
/// 3. `seq`（同 origin/priority 后装者胜）；
/// 4. `sha256` / `owner.kind` / `owner.id`（仅全序稳定，不代表语义优先级）。
#[derive(Clone, Debug)]
pub struct AssetClaim {
    pub key: AssetKey,
    pub origin: AssetOrigin,
    pub owner: AssetOwner,
    pub bytes: i64,
    pub sha256: String,
    pub priority: i32,
    pub seq: i64,
}

impl AssetClaim {
    pub fn new(
        key: AssetKey,
        origin: AssetOrigin,
        owner: AssetOwner,
        bytes: i64,
        sha256: impl Into<String>,
        priority: i32,
        seq: i64,
    ) -> Result<Self, String> {
        let sha256 = sha256.into();
        if bytes < 0 {
            return Err(format!("bytes 不得为负：{bytes}"));
        }
        if !is_sha256_hex(&sha256) {
            return Err(format!("sha256 必须是 64 位小写十六进制：'{}'", sha256.chars().take(80).collect::<String>()));
        }
        Ok(AssetClaim { key, origin, owner, bytes, sha256, priority, seq })
    }

    /// 是否胜过 other（严格大于；相等表示完全同权，由稳定尾键分开）。
    pub fn wins_over(&self, other: &AssetClaim) -> bool {
        self.precedence_cmp(other) == Ordering::Greater
    }

    /// 胜者优先级全序（不含 key/bytes）：语义裁决只用它；`PartialEq` 则比较全部字段，
    /// 两者不再混用（相同优先级的不同声明不相等）。
    pub fn precedence_cmp(&self, other: &AssetClaim) -> Ordering {
        self.origin
            .rank()
            .cmp(&other.origin.rank())
            .then_with(|| self.priority.cmp(&other.priority))
            .then_with(|| self.seq.cmp(&other.seq))
            .then_with(|| self.sha256.cmp(&other.sha256))
            .then_with(|| self.owner.kind.ordinal().cmp(&other.owner.kind.ordinal()))
            .then_with(|| compare_utf16(&self.owner.id, &other.owner.id))
    }

    /// 身份三元组：同键同 origin 同 owner 只允许一条（重复声明按坏档处理）。
    pub fn identity(&self) -> String {
        format!("{}\u{0000}{}\u{0000}{}", self.origin.token(), self.owner.kind.token(), self.owner.id)
    }
}

impl PartialEq for AssetClaim {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
            && self.origin == other.origin
            && self.owner == other.owner
            && self.bytes == other.bytes
            && self.sha256 == other.sha256
            && self.priority == other.priority
            && self.seq == other.seq
    }
}

impl Eq for AssetClaim {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_origin::AssetOwnerKind;

    fn claim(origin: AssetOrigin, priority: i32, seq: i64, sha: &str) -> AssetClaim {
        AssetClaim::new(
            AssetKey::require("a.png"),
            origin,
            AssetOwner::new(AssetOwnerKind::Pack, "p", "").unwrap(),
            10,
            sha,
            priority,
            seq,
        )
        .unwrap()
    }

    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn ordering_origin_priority_seq() {
        let bundled = claim(AssetOrigin::Bundled, 0, 0, SHA);
        let user = claim(AssetOrigin::User, 0, 0, SHA);
        assert!(user.wins_over(&bundled));
        let p1 = claim(AssetOrigin::Pack, 1, 0, SHA);
        let p0 = claim(AssetOrigin::Pack, 0, 0, SHA);
        assert!(p1.wins_over(&p0));
        let s2 = claim(AssetOrigin::Pack, 0, 2, SHA);
        let s1 = claim(AssetOrigin::Pack, 0, 1, SHA);
        assert!(s2.wins_over(&s1));
    }

    #[test]
    fn owner_tie_break_uses_utf16_order() {
        let with_id = |id: &str| {
            AssetClaim::new(
                AssetKey::require("a.png"),
                AssetOrigin::Pack,
                AssetOwner::new(AssetOwnerKind::Pack, id, "").unwrap(),
                10,
                SHA,
                0,
                0,
            )
            .unwrap()
        };
        let emoji = with_id("😀");
        let pua = with_id("\u{E000}");
        assert!(pua.wins_over(&emoji));
    }

    #[test]
    fn sha_validation_and_identity() {
        assert!(is_sha256_hex(SHA));
        assert!(!is_sha256_hex(&SHA.to_uppercase()));
        assert!(AssetClaim::new(
            AssetKey::require("a"),
            AssetOrigin::User,
            AssetOwner::user(),
            -1,
            SHA,
            0,
            0
        )
        .is_err());
        let c = claim(AssetOrigin::Pack, 0, 0, SHA);
        assert_eq!(c.identity(), "PACK\u{0000}PACK\u{0000}p");
    }
}

#[cfg(test)]
mod equality_tests {
    use super::*;
    use crate::asset_origin::AssetOwnerKind;

    #[test]
    fn equality_uses_all_fields_not_just_winner_precedence() {
        let sha = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let owner = AssetOwner::new(AssetOwnerKind::Pack, "p", "").unwrap();
        let a = AssetClaim::new(AssetKey::require("a.png"), AssetOrigin::Pack, owner.clone(), 10, sha, 0, 1).unwrap();
        let b = AssetClaim::new(AssetKey::require("b.png"), AssetOrigin::Pack, owner.clone(), 999, sha, 0, 1).unwrap();
        assert_eq!(a.precedence_cmp(&b), Ordering::Equal, "same winner precedence");
        assert_ne!(a, b, "different key/bytes must not compare equal");
        let clone = a.clone();
        assert_eq!(a, clone);
        let bytes_diff = AssetClaim::new(AssetKey::require("a.png"), AssetOrigin::Pack, owner, 11, sha, 0, 1).unwrap();
        assert_ne!(a, bytes_diff);
    }
}
