//! 显式小端二进制编解码（wire 协议）。
//!
//! 这里不用 `serde`/任何平台自适应布局：`rusera` ABI 的字节序、字段宽度、
//! 长度前缀都钉死，宿主与 guest 共用同一份 [`Writer`]/[`Reader`] 实现。

use core::fmt;

/// wire 层错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireError {
    /// 输入提前结束。
    UnexpectedEof,
    /// UTF-8 解码失败。
    BadUtf8,
    /// 字段超过协议上限。
    TooLarge,
    /// 编码结束后还有多余字节。
    TrailingBytes,
    /// 命令数量超过调用方给定的上限。
    TooManyCommands { max: usize, got: usize },
    /// 未知的命令 tag。
    UnknownTag(u8),
    /// 字段值不合法（空字符串、未知 level 等）。
    InvalidField(&'static str),
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WireError::UnexpectedEof => f.write_str("wire: unexpected end of input"),
            WireError::BadUtf8 => f.write_str("wire: invalid utf-8"),
            WireError::TooLarge => f.write_str("wire: field exceeds protocol limit"),
            WireError::TrailingBytes => f.write_str("wire: trailing bytes after encoding"),
            WireError::TooManyCommands { max, got } => {
                write!(f, "wire: too many commands ({got} > {max})")
            }
            WireError::UnknownTag(t) => write!(f, "wire: unknown command tag {t}"),
            WireError::InvalidField(what) => write!(f, "wire: invalid field {what}"),
        }
    }
}

impl std::error::Error for WireError {}

/// 小端写入器。
#[derive(Debug, Default, Clone)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
        }
    }

    pub fn put_u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub fn put_u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn put_u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn put_u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn put_i64(&mut self, v: i64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn put_bytes(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }

    /// 长度前缀（u32）+ 原始字节；长度超过协议字段宽度时拒绝而非截断。
    pub fn put_blob(&mut self, b: &[u8]) -> Result<(), WireError> {
        let len = u32::try_from(b.len()).map_err(|_| WireError::TooLarge)?;
        self.put_u32(len);
        self.put_bytes(b);
        Ok(())
    }

    /// 长度前缀（u32）+ UTF-8 字节。
    pub fn put_str(&mut self, s: &str) -> Result<(), WireError> {
        self.put_blob(s.as_bytes())
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }
}

/// 小端读取器（带边界检查）。
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    pub fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], WireError> {
        if self.remaining() < n {
            return Err(WireError::UnexpectedEof);
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    pub fn get_u8(&mut self) -> Result<u8, WireError> {
        Ok(self.take(1)?[0])
    }

    pub fn get_u16(&mut self) -> Result<u16, WireError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    pub fn get_u32(&mut self) -> Result<u32, WireError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn get_u64(&mut self) -> Result<u64, WireError> {
        let b = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_le_bytes(a))
    }

    pub fn get_i64(&mut self) -> Result<i64, WireError> {
        Ok(self.get_u64()? as i64)
    }

    /// 读恰好 `n` 个字节（无长度前缀）；不足返回 `UnexpectedEof`。
    pub fn get_bytes(&mut self, n: usize) -> Result<&'a [u8], WireError> {
        self.take(n)
    }

    /// 取走并返回尚未消费的尾部字节；读取器随即变空。
    pub fn take_remaining(&mut self) -> &'a [u8] {
        let rest = &self.data[self.pos..];
        self.pos = self.data.len();
        rest
    }

    /// 读长度前缀 + 字节；`max` 是协议层字段上限。
    pub fn get_blob(&mut self, max: usize) -> Result<&'a [u8], WireError> {
        let len = self.get_u32()? as usize;
        if len > max {
            return Err(WireError::TooLarge);
        }
        self.take(len)
    }

    /// 读长度前缀 UTF-8 字符串；`max` 是字段字节上限。
    pub fn get_str(&mut self, max: usize) -> Result<String, WireError> {
        let b = self.get_blob(max)?;
        core::str::from_utf8(b)
            .map(str::to_owned)
            .map_err(|_| WireError::BadUtf8)
    }

    /// 要求输入被精确读空。
    pub fn finish(self) -> Result<(), WireError> {
        if self.is_empty() {
            Ok(())
        } else {
            Err(WireError::TrailingBytes)
        }
    }
}

/// 整字节流的 CRC32（IEEE 802.3，反射多项式 0xEDB88320）。
///
/// 用于快照封包的完整性闸；宿主与 guest 都不需要外部 crate。
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn u32_u16_fixed_width_recording() {
        let mut w = Writer::new();
        w.put_u8(7);
        w.put_u16(0x1234);
        w.put_u32(0xDEAD_BEEF);
        w.put_i64(-2);
        assert_eq!(
            w.as_slice(),
            &[7, 0x34, 0x12, 0xEF, 0xBE, 0xAD, 0xDE, 0xFE, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]
        );
        let mut r = Reader::new(w.as_slice());
        assert_eq!(r.get_u8().unwrap(), 7);
        assert_eq!(r.get_u16().unwrap(), 0x1234);
        assert_eq!(r.get_u32().unwrap(), 0xDEAD_BEEF);
        assert_eq!(r.get_i64().unwrap(), -2);
        r.finish().unwrap();
    }

    #[test]
    fn blob_and_str_roundtrip_rejects_truncation_and_bad_utf8() {
        let mut w = Writer::new();
        w.put_blob(&[1, 2, 3]).unwrap();
        w.put_str("你好").unwrap();
        let mut r = Reader::new(w.as_slice());
        assert_eq!(r.get_blob(8).unwrap(), &[1, 2, 3]);
        assert_eq!(r.get_str(64).unwrap(), "你好");
        r.finish().unwrap();

        // 截断
        let mut r = Reader::new(&[3, 0, 0, 0, 1, 2]);
        assert_eq!(r.get_blob(8), Err(WireError::UnexpectedEof));
        // 超限
        let mut r = Reader::new(&[9, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
        assert_eq!(r.get_blob(8), Err(WireError::TooLarge));
        // 坏 UTF-8
        let mut w = Writer::new();
        w.put_blob(&[0xFF, 0xFE]).unwrap();
        let mut r = Reader::new(w.as_slice());
        assert_eq!(r.get_str(8), Err(WireError::BadUtf8));
        // 尾部多余字节
        let r = Reader::new(&[1, 2]);
        assert_eq!(r.finish(), Err(WireError::TrailingBytes));
    }

    #[test]
    fn crc32_standard_check_vector() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
        assert_ne!(crc32(b"a"), crc32(b"b"));
    }
}
