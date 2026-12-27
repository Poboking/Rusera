//! 实体域持久化字节原语（Kotlin `com.rusera.port.spi.ByteWriter` / `ByteReader` 的固定大端口径）。
//!
//! 仅服务 entity 包内的注册表 / 实体段 / 虚拟 NO 段编码；与 save 包二进制存档的小端模型无关。
//! 锚：`EntityPayloadCodec.kt:31-33`、`PackageShortIdRegistry.kt:20-21`。

/// 可增长大端写口（内部倍增扩容，正确性不依赖初始容量）。
#[derive(Debug, Default, Clone)]
pub struct BeWriter {
    buf: Vec<u8>,
}

impl BeWriter {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn with_capacity(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
        }
    }

    pub fn write_u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub fn write_i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_be_bytes());
    }

    pub fn write_u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_be_bytes());
    }

    pub fn write_i64(&mut self, v: i64) {
        self.buf.extend_from_slice(&v.to_be_bytes());
    }

    pub fn write_bytes(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }
}

/// 大端只读游标；越界读返回 [`BeReadError::Truncated`]（对应 Kotlin `ByteReader 越界`）。
#[derive(Debug, Clone)]
pub struct BeReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

/// 越界错误消息前缀与 Kotlin `ByteReader` 固定文案对齐（`EntityPayloadCodec.kt:43`）。
pub const BOUNDS_MARKER: &str = "ByteReader 越界";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BeReadError {
    pub kind: BeReadErrorKind,
    pub message: String,
}

/// 大端读取失败分类：越界截断与非法 UTF-8 分开，调用方不再按消息前缀判断。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BeReadErrorKind {
    Truncated { needed: usize, remaining: usize },
    InvalidUtf8,
}

impl BeReadError {
    fn truncated(need: usize, remaining: usize) -> Self {
        Self {
            kind: BeReadErrorKind::Truncated {
                needed: need,
                remaining,
            },
            message: format!("{BOUNDS_MARKER}: 需要 {need} 字节，剩余 {remaining}"),
        }
    }

    pub fn is_truncated(&self) -> bool {
        matches!(self.kind, BeReadErrorKind::Truncated { .. })
    }
}

impl std::fmt::Display for BeReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BeReadError {}

impl<'a> BeReader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    pub fn position(&self) -> usize {
        self.pos
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], BeReadError> {
        if n > self.remaining() {
            return Err(BeReadError::truncated(n, self.remaining()));
        }
        let slice = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    pub fn read_u8(&mut self) -> Result<u8, BeReadError> {
        Ok(self.take(1)?[0])
    }

    pub fn read_i32(&mut self) -> Result<i32, BeReadError> {
        let b = self.take(4)?;
        Ok(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn read_u16(&mut self) -> Result<u16, BeReadError> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    pub fn read_i64(&mut self) -> Result<i64, BeReadError> {
        let b = self.take(8)?;
        Ok(i64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }

    pub fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], BeReadError> {
        self.take(n)
    }

    /// 读 u16 长度前缀的 UTF-8 名（Kotlin `readName`）。
    pub fn read_name(&mut self) -> Result<String, BeReadError> {
        let len = self.read_u16()? as usize;
        let bytes = self.take(len)?;
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|e| BeReadError {
                kind: BeReadErrorKind::InvalidUtf8,
                message: format!("名字不是合法 UTF-8: {e}"),
            })
    }
}
