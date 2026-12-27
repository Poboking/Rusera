//! sidecar v3 的 entity-ref 声明段编解码（Kotlin `EntityRefDeclarationCodec.kt` 1:1 port）。
//!
//! 格式（大端）：`"ERF3"` + u16 版本 1 + i32 条数 + 每条（i32 长度 + UTF-8 packageId、
//! i32 长度 + UTF-8 canonical key、u8 scope 序号）。声明按 (packageId, key, scope) 严格递增，
//! 键必须已是 `TextCase.upper` 的 canonical 形且无首尾空白。

use std::cmp::Ordering;

use crate::error::{ErrorKind, SaveError};

pub const MAGIC: i32 = 0x4552_4633;
pub const VERSION: u16 = 1;
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 1 << 20;
const MAX_NAME_BYTES: usize = 1024;
const MAX_KEY_BYTES: usize = 512;

/// Manifest entity-ref 变量槽的持久化作用域（`EntityRefDeclaration.kt`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EntityRefScope {
    Normal = 0,
    Global = 1,
    Chara = 2,
}

impl EntityRefScope {
    fn from_ordinal(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Normal),
            1 => Some(Self::Global),
            2 => Some(Self::Chara),
            _ => None,
        }
    }
}

/// 一条声明；键已是 ModuleDescriptor 的 canonical 形。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredEntityRef {
    pub package_id: String,
    pub key: String,
    pub scope: EntityRefScope,
}

/// Kotlin `String.compareTo` = UTF-16 code unit 比较。
pub(crate) fn cmp_utf16(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// Kotlin `TextCase.upper`（Locale.ROOT，经共享大小写表）。
///
/// 与实体域 [`crate::entity::upper_key`] 是同一语义：直接复用其 ASCII 快路径与
/// 共享 UTF-16 大小写表实现，避免本文件再维护一份副本。
pub(crate) fn text_upper(text: &str) -> String {
    crate::entity::upper_key(text)
}

fn err(kind: ErrorKind, offset: usize, message: impl Into<String>) -> SaveError {
    SaveError::new(kind, offset, message)
}

fn order_key(d: &DeclaredEntityRef) -> (&str, &str, u8) {
    (d.package_id.as_str(), d.key.as_str(), d.scope as u8)
}

fn compare(a: &DeclaredEntityRef, b: &DeclaredEntityRef) -> Ordering {
    let (ap, ak, asc) = order_key(a);
    let (bp, bk, bsc) = order_key(b);
    cmp_utf16(ap, bp)
        .then_with(|| cmp_utf16(ak, bk))
        .then_with(|| asc.cmp(&bsc))
}

fn validate(declaration: &DeclaredEntityRef, offset: usize) -> Result<(), SaveError> {
    if declaration.package_id.is_empty() {
        return Err(err(
            ErrorKind::InvalidStructure,
            offset,
            "entity-ref packageId 为空",
        ));
    }
    if declaration.key.is_empty() || declaration.key != text_upper(&declaration.key) {
        return Err(err(
            ErrorKind::InvalidStructure,
            offset,
            format!("entity-ref key 不是 canonical 形：{}", declaration.key),
        ));
    }
    if declaration.key.trim() != declaration.key {
        return Err(err(
            ErrorKind::InvalidStructure,
            offset,
            format!("entity-ref key 含首尾空白：{}", declaration.key),
        ));
    }
    Ok(())
}

/// 编码为声明段字节（Kotlin `EntityRefDeclarationCodec.encode`）。
pub fn encode(declarations: &[DeclaredEntityRef]) -> Result<Vec<u8>, SaveError> {
    if declarations.len() > MAX_ENTRIES {
        return Err(err(
            ErrorKind::LimitExceeded,
            0,
            format!("entity-ref 声明数超容量：{}", declarations.len()),
        ));
    }
    let mut ordered: Vec<&DeclaredEntityRef> = declarations.iter().collect();
    ordered.sort_by(|a, b| compare(a, b));
    let mut out = Vec::new();
    out.extend_from_slice(&MAGIC.to_be_bytes());
    out.extend_from_slice(&VERSION.to_be_bytes());
    out.extend_from_slice(&(ordered.len() as i32).to_be_bytes());
    let mut previous: Option<&DeclaredEntityRef> = None;
    for declaration in ordered {
        validate(declaration, 0)?;
        if let Some(prev) = previous {
            if compare(prev, declaration) != Ordering::Less {
                return Err(err(
                    ErrorKind::NonCanonical,
                    0,
                    "entity-ref 声明重复或未严格排序",
                ));
            }
        }
        previous = Some(declaration);
        write_text(&mut out, &declaration.package_id, MAX_NAME_BYTES, "packageId")?;
        write_text(&mut out, &declaration.key, MAX_KEY_BYTES, "canonical key")?;
        out.push(declaration.scope as u8);
    }
    if out.len() > MAX_BYTES {
        return Err(err(
            ErrorKind::LimitExceeded,
            0,
            format!("entity-ref 声明段超容量：{}", out.len()),
        ));
    }
    Ok(out)
}

fn write_text(out: &mut Vec<u8>, text: &str, cap: usize, what: &str) -> Result<(), SaveError> {
    let bytes = text.as_bytes();
    if bytes.len() > cap {
        return Err(err(
            ErrorKind::LimitExceeded,
            0,
            format!("{what} 超容量：{}", bytes.len()),
        ));
    }
    out.extend_from_slice(&(bytes.len() as i32).to_be_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }

    fn truncated(&self) -> SaveError {
        err(ErrorKind::Truncated, self.pos, "entity-ref 声明段被截断")
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], SaveError> {
        if n > self.remaining() {
            return Err(self.truncated());
        }
        let slice = &self.bytes[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, SaveError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, SaveError> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn i32(&mut self) -> Result<i32, SaveError> {
        let b = self.take(4)?;
        Ok(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn text(&mut self, cap: usize, what: &str) -> Result<String, SaveError> {
        let length = self.i32()?;
        if length < 1 || length as usize > cap {
            return Err(err(
                ErrorKind::InvalidString,
                self.pos,
                format!("{what} 长度越界：{length}"),
            ));
        }
        let length = length as usize;
        if length > self.remaining() {
            return Err(err(
                ErrorKind::InvalidString,
                self.pos,
                format!("{what} 长度超出剩余字节：{length}"),
            ));
        }
        let slice = self.take(length)?;
        String::from_utf8(slice.to_vec()).map_err(|_| {
            err(
                ErrorKind::InvalidString,
                self.pos,
                format!("{what} 不是合法 UTF-8"),
            )
        })
    }
}

/// 严格解码声明段（Kotlin `EntityRefDeclarationCodec.decode`）。
pub fn decode(bytes: &[u8]) -> Result<Vec<DeclaredEntityRef>, SaveError> {
    if bytes.len() < 10 || bytes.len() > MAX_BYTES {
        return Err(err(
            ErrorKind::LimitExceeded,
            0,
            format!("entity-ref 声明段长度越界：{}", bytes.len()),
        ));
    }
    let mut input = Reader::new(bytes);
    let magic = input.i32()?;
    if magic != MAGIC {
        return Err(err(
            ErrorKind::BadMagic,
            0,
            "entity-ref 声明段魔数不符",
        ));
    }
    let version = input.u16()?;
    if version != VERSION {
        return Err(err(
            ErrorKind::UnsupportedVersion,
            4,
            "entity-ref 声明段版本不支持",
        ));
    }
    let count = input.i32()?;
    if count < 0 || count as usize > MAX_ENTRIES {
        return Err(err(
            ErrorKind::LimitExceeded,
            6,
            format!("entity-ref 声明数越界：{count}"),
        ));
    }
    let mut result = Vec::with_capacity(count as usize);
    let mut previous: Option<DeclaredEntityRef> = None;
    for _ in 0..count {
        let package_id = input.text(MAX_NAME_BYTES, "packageId")?;
        let key = input.text(MAX_KEY_BYTES, "canonical key")?;
        let code = input.u8()?;
        let scope = EntityRefScope::from_ordinal(code).ok_or_else(|| {
            err(
                ErrorKind::InvalidStructure,
                input.pos.saturating_sub(1),
                format!("entity-ref scope 编码非法：{code}"),
            )
        })?;
        let declaration = DeclaredEntityRef {
            package_id,
            key,
            scope,
        };
        validate(&declaration, input.pos)?;
        if let Some(prev) = &previous {
            if compare(prev, &declaration) != Ordering::Less {
                return Err(err(
                    ErrorKind::NonCanonical,
                    input.pos,
                    format!(
                        "entity-ref 声明重复或排序错误：{}/{}",
                        declaration.package_id, declaration.key
                    ),
                ));
            }
        }
        previous = Some(declaration.clone());
        result.push(declaration);
    }
    if input.remaining() != 0 {
        return Err(err(
            ErrorKind::InvalidStructure,
            input.pos,
            "entity-ref 声明段尾部多余字节",
        ));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_upper_is_shared_with_entity_domain() {
        for name in ["", "avatar.id", "Master", "関係", "Straße", "İstanbul"] {
            assert_eq!(text_upper(name), crate::entity::upper_key(name), "{name}");
        }
        let bad = DeclaredEntityRef {
            package_id: "pkg".to_string(),
            key: "Mixed".to_string(),
            scope: EntityRefScope::Normal,
        };
        let error = encode(&[bad]).unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidStructure);
        let good = DeclaredEntityRef {
            package_id: "pkg".to_string(),
            key: "MIXED".to_string(),
            scope: EntityRefScope::Normal,
        };
        let bytes = encode(&[good.clone()]).unwrap();
        assert_eq!(decode(&bytes).unwrap(), vec![good]);
    }
}
