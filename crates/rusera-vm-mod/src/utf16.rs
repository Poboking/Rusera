//! Kotlin/Java string model: sequences of UTF-16 code units.
//!
//! Kotlin `String` comparison is code-unit order and its modified UTF-8 codec
//! encodes lone surrogates as three-byte sequences. Keeping units instead of a
//! Rust `String` preserves both properties. Keys in these codecs are only ever
//! compared for blankness and ordering; lossy conversion is for diagnostics.

use std::fmt;

use crate::error::{ErrorKind, ModCompatError};

#[derive(Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JStr(pub Vec<u16>);

impl JStr {
    pub fn from_str(value: &str) -> Self {
        Self(value.encode_utf16().collect())
    }

    pub fn from_units(units: Vec<u16>) -> Self {
        Self(units)
    }

    pub fn units(&self) -> &[u16] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Kotlin `Char.isWhitespace()` surface (BMP whitespace per JVM; surrogates
    /// are never whitespace). The exact Unicode-version edge set is a
    /// `TODO(verify)` item; ordinary ASCII/Latin separators match.
    pub fn is_blank(&self) -> bool {
        self.0.iter().all(|&u| {
            char::from_u32(u32::from(u))
                .map(|c| c.is_whitespace())
                .unwrap_or(false)
        })
    }

    pub fn to_lossy_string(&self) -> String {
        String::from_utf16_lossy(&self.0)
    }

    /// 严格转换 Rust Unicode 标量序列；孤立代理项不是合法运行时字符串，禁止替换成 U+FFFD。
    pub fn to_string_checked(&self) -> Result<String, ModCompatError> {
        String::from_utf16(&self.0)
            .map_err(|_| ModCompatError::new(ErrorKind::InvalidUtf8, "UTF-16 含孤立代理项，不能转换为运行时 String"))
    }

    /// Modified UTF-8 length (`DataOutputStream.writeUTF` counting rules).
    pub fn modified_utf8_len(&self) -> usize {
        self.0
            .iter()
            .map(|&u| match u {
                0 => 2,
                u if u < 0x80 => 1,
                u if u < 0x800 => 2,
                _ => 3,
            })
            .sum()
    }

    pub fn write_modified_utf8(&self, out: &mut Vec<u8>) -> Result<(), ModCompatError> {
        let len = self.modified_utf8_len();
        if len > 0xFFFF {
            return Err(ModCompatError::new(
                ErrorKind::LimitExceeded,
                format!("writeUTF encoding too long: {len} > 65535"),
            ));
        }
        out.extend_from_slice(&(len as u16).to_be_bytes());
        for &u in &self.0 {
            if u == 0 {
                out.push(0xC0);
                out.push(0x80);
            } else if u < 0x80 {
                out.push(u as u8);
            } else if u < 0x800 {
                out.push(0xC0 | (u >> 6) as u8);
                out.push(0x80 | (u & 0x3F) as u8);
            } else {
                out.push(0xE0 | (u >> 12) as u8);
                out.push(0x80 | ((u >> 6) & 0x3F) as u8);
                out.push(0x80 | (u & 0x3F) as u8);
            }
        }
        Ok(())
    }
}

/// Kotlin/JVM 字符串比较：按 UTF-16 code unit 字典序，绝不按 UTF-8 字节序。
pub(crate) fn cmp_code_units(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

impl fmt::Debug for JStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "JStr({:?})", self.to_lossy_string())
    }
}

impl fmt::Display for JStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_lossy_string())
    }
}

/// Strict modified-UTF-8 body decoder used by `Java DataInput.readUTF`-style
/// readers where continuation bytes must be `10xxxxxx`.
pub fn decode_modified_utf8_strict(raw: &[u8]) -> Result<JStr, ModCompatError> {
    let mut units = Vec::with_capacity(raw.len());
    let mut i = 0usize;
    while i < raw.len() {
        let b1 = raw[i];
        if b1 < 0x80 {
            units.push(u16::from(b1));
            i += 1;
        } else if (0xC0..=0xDF).contains(&b1) {
            let b2 = *raw.get(i + 1).ok_or_else(|| truncated())?;
            if b2 & 0xC0 != 0x80 {
                return Err(malformed("bad continuation byte in 2-byte sequence"));
            }
            units.push((u16::from(b1 & 0x1F) << 6) | u16::from(b2 & 0x3F));
            i += 2;
        } else if (0xE0..=0xEF).contains(&b1) {
            let b2 = *raw.get(i + 1).ok_or_else(|| truncated())?;
            let b3 = *raw.get(i + 2).ok_or_else(|| truncated())?;
            if b2 & 0xC0 != 0x80 || b3 & 0xC0 != 0x80 {
                return Err(malformed("bad continuation byte in 3-byte sequence"));
            }
            units.push(
                (u16::from(b1 & 0x0F) << 12)
                    | (u16::from(b2 & 0x3F) << 6)
                    | u16::from(b3 & 0x3F),
            );
            i += 3;
        } else {
            return Err(malformed("illegal lead byte"));
        }
    }
    Ok(JStr(units))
}

fn truncated() -> ModCompatError {
    ModCompatError::new(ErrorKind::Truncated, "modified-UTF8 sequence truncated")
}

fn malformed(message: &str) -> ModCompatError {
    ModCompatError::new(ErrorKind::InvalidUtf8, message)
}
