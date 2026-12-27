//! Little-endian cursor primitives mirroring `ModuleContainer.kt` `Cursor`/`Sink`.

use crate::error::{PatchError, PatchErrorKind};

pub struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn pos(&self) -> usize {
        self.pos
    }

    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    fn need(&self, n: usize, what: &str) -> Result<(), PatchError> {
        if self.pos.checked_add(n).is_none_or(|end| end > self.data.len()) {
            return Err(PatchError::new(
                PatchErrorKind::Truncated,
                what,
                format!(
                    "偏移 {} 需要 {} 字节，总长 {}（剩余 {}）",
                    self.pos,
                    n,
                    self.data.len(),
                    self.remaining()
                ),
            ));
        }
        Ok(())
    }

    pub fn u8(&mut self) -> Result<u8, PatchError> {
        self.need(1, "u8")?;
        let v = self.data[self.pos];
        self.pos += 1;
        Ok(v)
    }

    pub fn u16(&mut self) -> Result<u16, PatchError> {
        self.need(2, "u16")?;
        let v = u16::from_le_bytes([self.data[self.pos], self.data[self.pos + 1]]);
        self.pos += 2;
        Ok(v)
    }

    pub fn u32(&mut self) -> Result<u32, PatchError> {
        self.need(4, "u32")?;
        let v = u32::from_le_bytes([
            self.data[self.pos],
            self.data[self.pos + 1],
            self.data[self.pos + 2],
            self.data[self.pos + 3],
        ]);
        self.pos += 4;
        Ok(v)
    }

    pub fn i32(&mut self) -> Result<i32, PatchError> {
        Ok(self.u32()? as i32)
    }

    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8], PatchError> {
        self.need(n, "bytes")?;
        let slice = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    /// u16 length-prefixed UTF-8 like `Cursor.str()` (JVM replacement decoding).
    pub fn str(&mut self) -> Result<String, PatchError> {
        let n = usize::from(self.u16()?);
        let raw = self.bytes(n)?;
        String::from_utf8(raw.to_vec()).map_err(|e| {
            PatchError::new(
                PatchErrorKind::Utf8,
                "string",
                format!("非法 UTF-8（偏移 {}，{} 字节）：{e}", self.pos - n, n),
            )
        })
    }

    pub fn str_list(&mut self) -> Result<Vec<String>, PatchError> {
        let n = self.count("strList", 2)?;
        let mut out = Vec::with_capacity(n.min(self.remaining().saturating_add(1)));
        for _ in 0..n {
            out.push(self.str()?);
        }
        Ok(out)
    }

    /// `Cursor.count`: read u32, reject > i32::MAX, and reject counts that
    /// cannot fit in the remaining bytes at the given minimum item width.
    pub fn count(&mut self, what: &str, min_bytes_per_item: usize) -> Result<usize, PatchError> {
        let v = self.u32()?;
        if v > i32::MAX as u32 {
            return Err(PatchError::new(
                PatchErrorKind::Limit,
                what,
                format!("计数越界(u32={v})"),
            ));
        }
        let v = v as usize;
        if min_bytes_per_item > 1 {
            let need = (v as u64).saturating_mul(min_bytes_per_item as u64);
            if need > self.remaining() as u64 {
                return Err(PatchError::new(
                    PatchErrorKind::Truncated,
                    what,
                    format!("计数({v})至少需 {need} 字节，剩余 {}", self.remaining()),
                ));
            }
        } else if v > self.remaining() {
            return Err(PatchError::new(
                PatchErrorKind::Truncated,
                what,
                format!("计数({v})大于剩余字节 {}", self.remaining()),
            ));
        }
        Ok(v)
    }

    pub fn blob(&mut self) -> Result<Vec<u8>, PatchError> {
        let n = self.count("blob", 1)?;
        Ok(self.bytes(n)?.to_vec())
    }

    pub fn remaining_bytes(&mut self) -> Result<&'a [u8], PatchError> {
        let n = self.remaining();
        self.bytes(n)
    }
}

#[derive(Default, Clone)]
pub struct Sink {
    data: Vec<u8>,
}

impl Sink {
    pub fn new() -> Self {
        Self { data: Vec::new() }
    }

    pub fn u8(&mut self, v: u8) {
        self.data.push(v);
    }

    pub fn u16(&mut self, v: u16) {
        self.data.extend_from_slice(&v.to_le_bytes());
    }

    pub fn u32(&mut self, v: u32) {
        self.data.extend_from_slice(&v.to_le_bytes());
    }

    pub fn i32(&mut self, v: i32) {
        self.u32(v as u32);
    }

    pub fn bytes(&mut self, b: &[u8]) {
        self.data.extend_from_slice(b);
    }

    pub fn str(&mut self, s: &str) -> Result<(), PatchError> {
        let b = s.as_bytes();
        if b.len() > u16::MAX as usize {
            return Err(PatchError::new(
                PatchErrorKind::Limit,
                "str",
                format!("UTF-8 长度 {} 超过 u16 上界", b.len()),
            ));
        }
        self.u16(b.len() as u16);
        self.bytes(b);
        Ok(())
    }

    pub fn str_list(&mut self, items: &[String]) -> Result<(), PatchError> {
        let count = u32::try_from(items.len()).map_err(|_| PatchError::new(
            PatchErrorKind::Limit, "str_list", format!("列表项数 {} 超出 u32", items.len()),
        ))?;
        self.u32(count);
        for item in items {
            self.str(item)?;
        }
        Ok(())
    }

    pub fn blob(&mut self, data: &[u8]) -> Result<(), PatchError> {
        let len = u32::try_from(data.len()).map_err(|_| PatchError::new(
            PatchErrorKind::Limit, "blob", format!("字节数 {} 超出 u32", data.len()),
        ))?;
        self.u32(len);
        self.bytes(data);
        Ok(())
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.data
    }
}
