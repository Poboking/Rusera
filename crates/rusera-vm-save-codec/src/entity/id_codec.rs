//! EntityId 位域编解码 —— v6.1-u ABI-1 冻结契约（Kotlin `EntityIdCodec.kt` 1:1 port）。
//!
//! 位布局（64 位，符号位恒 0）：
//! ```text
//! [Bit63]    = 0（恒零，保证 ERB Long 语义下非负）
//! [Bit48..62] = pkgShortId，15 位，1..32767（0 = NULL 保留）
//! [Bit32..47] = generation，16 位，槽位复用时单调递增防悬空引用
//! [Bit0..31]  = handleSlot，32 位，稳定句柄槽（按无符号解释）
//! ```
//!
//! `0` = NULL；`matches` 是全位域同一性判据（resolveAlive 半边）。
//! 纯函数、无状态。锚：`EntityIdCodec.kt:26-89`。

use crate::entity::error::EntityError;

/// 空引用。ERB 侧 `RESULT == 0` 即判空。
pub const NULL: i64 = 0;
/// `__core__` 的固定短 ID（ABI-2：1 号保留给内核包）。
pub const CORE_PKG_SHORT_ID: i32 = 1;
/// pkgShortId 上界（15 位全 1）。
pub const MAX_PKG_SHORT_ID: i32 = 0x7FFF;
/// generation 上界（16 位全 1）。
pub const MAX_GENERATION: i32 = 0xFFFF;

const PKG_MASK: i64 = 0x7FFF;
const GEN_MASK: i64 = 0xFFFF;
const SLOT_MASK: i64 = 0xFFFF_FFFF;

/// EntityId 位域编解码（Kotlin `object EntityIdCodec`）。
pub struct EntityIdCodec;

impl EntityIdCodec {
    /// 空引用（与模块级 [`NULL`] 同值，供 `EntityIdCodec::NULL` 调用点）。
    pub const NULL: i64 = crate::entity::id_codec::NULL;

    /// 组装 EntityId。三段任一越域返回 [`EntityError`]，不静默截断。
    /// 锚：`EntityIdCodec.kt:50-60`。
    pub fn encode(pkg_short_id: i32, generation: i32, handle_slot: i32) -> Result<i64, EntityError> {
        if !(1..=MAX_PKG_SHORT_ID).contains(&pkg_short_id) {
            return Err(EntityError::new(format!(
                "pkgShortId 越域: {pkg_short_id}（合法 1..{MAX_PKG_SHORT_ID}；0 是 NULL 保留）"
            )));
        }
        if !(0..=MAX_GENERATION).contains(&generation) {
            return Err(EntityError::new(format!(
                "generation 越域: {generation}（合法 0..{MAX_GENERATION}）"
            )));
        }
        Ok(((pkg_short_id as i64) & PKG_MASK) << 48
            | ((generation as i64) & GEN_MASK) << 32
            | ((handle_slot as i64) & SLOT_MASK))
    }

    /// 取 pkgShortId 段；NULL 返回 0。锚：`:63`。
    pub fn pkg_short_id_of(id: i64) -> i32 {
        (((id as u64) >> 48) as i64 & PKG_MASK) as i32
    }

    /// 取 generation 段；NULL 返回 0。锚：`:66`。
    pub fn generation_of(id: i64) -> i32 {
        (((id as u64) >> 32) as i64 & GEN_MASK) as i32
    }

    /// 取 handleSlot 段（低 32 位原样，按无符号解释）；NULL 返回 0。锚：`:69`。
    pub fn handle_slot_of(id: i64) -> i32 {
        (id as u32) as i32
    }

    /// 锚：`:71`。
    pub fn is_null(id: i64) -> bool {
        id == NULL
    }

    /// 形态合法性：非 NULL、符号位为 0、pkg 段非 0。不查存活。锚：`:77-78`。
    pub fn is_well_formed(id: i64) -> bool {
        id != NULL && id >= 0 && Self::pkg_short_id_of(id) != 0
    }

    /// 全位域同一性判据（resolveAlive 的比对半边）。NULL 与任何三段都不匹配。
    /// 锚：`EntityIdCodec.kt:84-88`。
    pub fn matches(id: i64, pkg_short_id: i32, generation: i32, handle_slot: i32) -> bool {
        if id == NULL {
            return false;
        }
        if !(1..=MAX_PKG_SHORT_ID).contains(&pkg_short_id)
            || !(0..=MAX_GENERATION).contains(&generation)
        {
            return false;
        }
        match Self::encode(pkg_short_id, generation, handle_slot) {
            Ok(encoded) => id == encoded,
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_decode_roundtrip_segments() {
        let id = EntityIdCodec::encode(123, 7, 0x1234_5678u32 as i32).unwrap();
        assert_eq!(EntityIdCodec::pkg_short_id_of(id), 123);
        assert_eq!(EntityIdCodec::generation_of(id), 7);
        assert_eq!(EntityIdCodec::handle_slot_of(id), 0x1234_5678u32 as i32);
        assert!(EntityIdCodec::is_well_formed(id));
        assert!(EntityIdCodec::matches(id, 123, 7, 0x1234_5678u32 as i32));
        assert!(!EntityIdCodec::matches(id, 123, 8, 0x1234_5678u32 as i32));
    }

    #[test]
    fn null_and_malformed_rejected() {
        assert!(!EntityIdCodec::is_well_formed(0));
        assert!(!EntityIdCodec::is_well_formed(-1));
        assert!(!EntityIdCodec::is_well_formed(1)); // 低 32 位槽非零但 pkg 段为 0
        assert!(EntityIdCodec::encode(0, 0, 0).is_err());
        assert!(EntityIdCodec::encode(MAX_PKG_SHORT_ID + 1, 0, 0).is_err());
        assert!(EntityIdCodec::encode(1, MAX_GENERATION + 1, 0).is_err());
    }
}
