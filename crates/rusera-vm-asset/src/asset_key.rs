//! 资产键 = 归一化相对路径（`/` 分隔、大小写敏感）（源 `core/asset/AssetKey.kt`）。
//!
//! 归一化只做**拒绝**不做**改写**：盘符、反斜杠、点段一律判非法，不悄悄转 `/`，
//! 避免「索引里的键」与「盘上真实路径」出现两套事实。

use std::fmt;

/// 单键长度上限（真实资源路径远小于此；超限按坏键，不读进堆）。
pub const MAX_LENGTH: usize = 512;

/// UTF-16 code unit 数（Kotlin/JVM `String.length` 口径；BMP 1、增补标量 2）。
#[inline]
pub fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// 资产键（包装合法相对路径）。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AssetKey(String);

/// JVM `String.compareTo` 的 UTF-16 code unit 字典序（零分配）。
pub fn compare_utf16(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

impl PartialOrd for AssetKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for AssetKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        compare_utf16(&self.0, &other.0)
    }
}

impl AssetKey {
    /// 合法则返回键，非法返回 `None`（fail-closed 读档用，不抛）。
    pub fn of(raw: &str) -> Option<Self> {
        if Self::is_valid_path(raw) {
            Some(AssetKey(raw.to_string()))
        } else {
            None
        }
    }

    /// 非法即 panic（供调用方已确信合法的位置；错误信息带原串便于定位）。
    #[cfg(test)]
    pub fn require(raw: &str) -> Self {
        Self::of(raw).unwrap_or_else(|| panic!("非法资产键：'{}'（见 AssetKey 口径）", raw.chars().take(120).collect::<String>()))
    }

    /// 只判定不构造：索引解码逐条校验时用它给「哪一条坏了」的精确报错。
    pub fn is_valid_path(raw: &str) -> bool {
        if raw.is_empty() || utf16_len(raw) > MAX_LENGTH {
            return false;
        }
        if raw.contains('\\') || raw.contains(':') {
            return false;
        }
        let bytes = raw.as_bytes();
        let mut segment_start = 0usize;
        let mut i = 0usize;
        while i <= bytes.len() {
            let at_end = i == bytes.len();
            if at_end || bytes[i] == b'/' {
                let len = i - segment_start;
                if len == 0 {
                    return false; // 空段（含 `//`、前导与尾随斜杠，统一在此拒绝）
                }
                if len == 1 && bytes[segment_start] == b'.' {
                    return false;
                }
                if len == 2 && bytes[segment_start] == b'.' && bytes[segment_start + 1] == b'.' {
                    return false;
                }
                segment_start = i + 1;
            } else {
                // 路径为 UTF-8；按字符判可打印 ASCII 以上（>=0x20 且 != DEL）。
                // 非 ASCII 字符（多字节）一律放行（Kotlin 按 Char.code，CJK >= 0x80 合法）。
                if bytes[i] < 0x80 {
                    let code = bytes[i] as u32;
                    if code < 0x20 || code == 0x7F {
                        return false;
                    }
                }
            }
            i += 1;
        }
        true
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AssetKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_and_invalid_keys() {
        assert!(AssetKey::of("bg/教室.png").is_some());
        assert!(AssetKey::of("a/b/c.txt").is_some());
        for bad in ["", "/a", "a/", "a//b", "a\\b", "C:/x", "a/./b", "a/../b", "a/"] {
            assert!(AssetKey::of(bad).is_none(), "应拒绝 {bad:?}");
        }
        assert!(AssetKey::of(&"x".repeat(MAX_LENGTH + 1)).is_none());
    }

    #[test]
    fn asset_key_order_is_utf16_code_unit_order() {
        let emoji = AssetKey::of("😀.png").unwrap();
        let pua = AssetKey::of("\u{E000}.png").unwrap();
        assert!(emoji < pua, "D83D < E000 even though U+1F600 > U+E000 as a scalar");
    }
}
