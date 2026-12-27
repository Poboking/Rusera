//! 确定性实体派生（Kotlin `DeterministicDeriver.kt` 1:1 port）。
//!
//! 按实体**全位域身份**（含 generation，槽位复用必改值）+ purpose + ordinal + salt 派生 64 位整数。
//! 纯函数、与调用顺序无关、跨存读/跨进程/跨设备逐位复现。算法 = SplitMix64 finalizer +
//! FNV-1a 64（UTF-8 吸收），全程 i64 环绕运算，无浮点、无平台字符集。
//! 锚：`DeterministicDeriver.kt:36-88`。

use crate::entity::error::EntityError;
use crate::entity::id_codec::EntityIdCodec;

const GOLDEN: i64 = -7046029254386353131; // 0x9E3779B97F4A7C15 as i64
const FNV_OFFSET: i64 = -3750763034362895579; // 0xCBF29CE484222325 as i64
const FNV_PRIME: i64 = 1099511628211;

/// 确定性派生器（Kotlin `object DeterministicDeriver`）。
pub struct DeterministicDeriver;

impl DeterministicDeriver {
    /// 派生一个 64 位整数。
    ///
    /// - `entity`：实体全位域；NULL 显式拒绝（fail-closed，调用侧身份没拿到）。
    /// - `purpose`：用途标签，非空；按 UTF-8 显式编码参与混合。
    /// - `ordinal`：同 (实体,用途) 内第几个取值，≥ 0；取第 3 个不依赖前 2 个。
    /// - `salt`：会话/存档级盐，默认 0。
    /// 锚：`DeterministicDeriver.kt:56-66`。
    pub fn derive(entity: i64, purpose: &str, ordinal: i64, salt: i64) -> Result<i64, EntityError> {
        if EntityIdCodec::is_null(entity) {
            return Err(EntityError::new(
                "不得用 EntityId.NULL 派生特征值（调用侧的实体身份没拿到，fail-closed）",
            ));
        }
        if purpose.is_empty() {
            return Err(EntityError::new(
                "purpose 不能为空串：派生键缺一段，不同实体会互相撞值",
            ));
        }
        if ordinal < 0 {
            return Err(EntityError::new(format!("ordinal 不能为负: {ordinal}")));
        }
        let mut state = entity.wrapping_add(GOLDEN);
        state = avalanche(state ^ DeterministicDeriver::fnv1a64(purpose));
        state = avalanche(state.wrapping_add(ordinal.wrapping_mul(GOLDEN)));
        state = avalanche(state.wrapping_add(salt.wrapping_mul(GOLDEN)));
        Ok(state)
    }

    /// FNV-1a 64 over UTF-8 bytes（internal 可见，供公布测试向量对拍）。锚：`:80-87`。
    pub fn fnv1a64(text: &str) -> i64 {
        let mut hash = FNV_OFFSET;
        for byte in text.as_bytes() {
            hash ^= (*byte as i64) & 0xFF;
            hash = hash.wrapping_mul(FNV_PRIME);
        }
        hash
    }
}

/// SplitMix64 finalizer：两轮乘 + 移位异或扩散。锚：`DeterministicDeriver.kt:69-74`。
fn avalanche(input: i64) -> i64 {
    let mut z = input;
    z = (z ^ (z >> 30)).wrapping_mul(-4658895280548449495);
    z = (z ^ (z >> 27)).wrapping_mul(-7723592293110705685);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_and_order_independent() {
        let id = EntityIdCodec::encode(2, 1, 7).unwrap();
        let a = DeterministicDeriver::derive(id, "family.hair", 3, 0).unwrap();
        let b = DeterministicDeriver::derive(id, "family.hair", 3, 0).unwrap();
        assert_eq!(a, b);
        // 乱序取第 3 个与先取 0/1/2 无关
        let _ = DeterministicDeriver::derive(id, "family.hair", 0, 0).unwrap();
        let _ = DeterministicDeriver::derive(id, "family.hair", 1, 0).unwrap();
        let c = DeterministicDeriver::derive(id, "family.hair", 3, 0).unwrap();
        assert_eq!(a, c);
        // 不同 ordinal / purpose / salt / entity 都应不同（概率上；此处用确定性断言）
        assert_ne!(a, DeterministicDeriver::derive(id, "family.hair", 4, 0).unwrap());
        assert_ne!(a, DeterministicDeriver::derive(id, "family.eye", 3, 0).unwrap());
        assert_ne!(a, DeterministicDeriver::derive(id, "family.hair", 3, 1).unwrap());
        let id2 = EntityIdCodec::encode(2, 2, 7).unwrap();
        assert_ne!(a, DeterministicDeriver::derive(id2, "family.hair", 3, 0).unwrap());
    }

    #[test]
    fn rejects_null_empty_purpose_negative_ordinal() {
        assert!(DeterministicDeriver::derive(0, "x", 0, 0).is_err());
        let id = EntityIdCodec::encode(2, 1, 1).unwrap();
        assert!(DeterministicDeriver::derive(id, "", 0, 0).is_err());
        assert!(DeterministicDeriver::derive(id, "x", -1, 0).is_err());
    }

    #[test]
    fn fnv1a64_known_vector() {
        // FNV-1a 64("") = offset basis 0xcbf29ce484222325
        assert_eq!(DeterministicDeriver::fnv1a64(""), -3750763034362895579);
        // FNV-1a 64("a") = 0xaf63dc4c8601ec8c（有符号 i64 解释）
        assert_eq!(DeterministicDeriver::fnv1a64("a"), -5808556873153909620i64);
    }
}
