//! `ProgramStrings`：erbc 段 0 串池 → 扁平 UTF-16 arena（内核 `StrId` 寻址）。
//!
//! 布局（`ErbcFormat` 段 0 / `read_string_table`）：`u32 count | u32 dataLen |
//! (count+1)×u32 offsets | data[dataLen]`（各项为 UTF-8 串，偏移单调、末位 == dataLen）。
//! 解码策略（契约 §2.2 解码策略）：一次性解码为 UTF-16 单元扁平 arena，`spans[id] = (start, len)`。
//! 失败一律可观测（`Err(String)` → `LoadError::Format`），不产出占位串。

/// 扁平 UTF-16 字符串池（只读）。`StrId` 在 M0 定为 `u32` 下标（独立于尚未落地的 `rusera-vm-types`）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProgramStrings {
    arena: Vec<u16>,
    spans: Vec<(u32, u32)>,
}

impl ProgramStrings {
    /// 从若干 Rust 字符串建池（测试 / 既有 `Program.strings` 转存用）。
    pub fn from_iter_utf8<'a, I: IntoIterator<Item = &'a str>>(items: I) -> Self {
        let iter = items.into_iter().peekable();
        let (lower, _) = iter.size_hint();
        let mut out = ProgramStrings {
            arena: Vec::new(),
            spans: Vec::with_capacity(lower),
        };
        for s in iter {
            let start = out.arena.len() as u32;
            out.arena.extend(s.encode_utf16());
            let len = out.arena.len() as u32 - start;
            out.spans.push((start, len));
        }
        out
    }

    /// 直接解码段 0 段体。校验口径与 `program::read_string_table` 相同（越界/非单调/非 UTF-8 全拒）。
    pub fn decode_section(body: &[u8]) -> Result<Self, String> {
        let mut c = crate::program::Cur::new(body);
        let (data, offsets) = crate::program::read_string_table_parts(&mut c)?;
        if !c.rest().is_empty() {
            return Err(format!("段 0 尾部多出 {} 字节", c.rest().len()));
        }
        let count = offsets.len() - 1;
        let data_len = data.len();
        let mut arena: Vec<u16> = Vec::with_capacity(data_len);
        let mut spans = Vec::with_capacity(count);
        for i in 0..count {
            let s = std::str::from_utf8(&data[offsets[i]..offsets[i + 1]])
                .map_err(|_| format!("字符串表第 {i} 项不是合法 UTF-8"))?;
            let start = arena.len() as u32;
            arena.extend(s.encode_utf16());
            let len = arena.len() as u32 - start;
            spans.push((start, len));
        }
        Ok(ProgramStrings { arena, spans })
    }

    pub fn count(&self) -> u32 {
        self.spans.len() as u32
    }

    /// `id` 处的 UTF-16 单元切片；越界 = `None`（调用方转 `LoadError::PoolIndex`）。
    #[inline]
    pub fn get(&self, id: u32) -> Option<&[u16]> {
        let (start, len) = self.spans.get(id as usize).copied()?;
        let start = start as usize;
        Some(&self.arena[start..start + len as usize])
    }

    /// 调试/测试用：`id` 处转 Rust 字符串（`from_utf16_lossy`，不用于语义比较）。
    pub fn get_lossy(&self, id: u32) -> Option<String> {
        self.get(id).map(String::from_utf16_lossy)
    }

    /// UTF-16 arena 的字节数（`u16 × 2`；`ProgramResident` 记账口径）。
    pub fn arena_bytes(&self) -> u64 {
        (self.arena.len() as u64) * 2
    }

    pub fn unit_count(&self) -> u32 {
        self.arena.len() as u32
    }

    /// 按 UTF-16 单元值查下标（调用点实参名/函数名解析的兜底路径；M0 测试用）。
    pub fn find_units(&self, units: &[u16]) -> Option<u32> {
        self.spans.iter().enumerate().find_map(|(i, &(start, len))| {
            (len as usize == units.len()
                && &self.arena[start as usize..start as usize + len as usize] == units)
                .then_some(i as u32)
        })
    }
}

#[cfg(test)]
mod decode_tests {
    use super::ProgramStrings;
    fn body(offsets: &[u32], data: &[u8]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&((offsets.len() - 1) as u32).to_le_bytes());
        b.extend_from_slice(&(data.len() as u32).to_le_bytes());
        for x in offsets { b.extend_from_slice(&x.to_le_bytes()); }
        b.extend_from_slice(data);
        b
    }
    #[test]
    fn canonical_parser_roundtrip_and_fail_closed() {
        let data = "A😀B".as_bytes();
        let raw = body(&[0, 1, data.len() as u32], data);
        assert_eq!(ProgramStrings::decode_section(&raw).unwrap(), ProgramStrings::from_iter_utf8(["A", "😀B"]));
        let mut bad = raw.clone(); bad.push(0);
        assert!(ProgramStrings::decode_section(&bad).unwrap_err().contains("段 0 尾部多出 1 字节"));
        let nonmono = body(&[0, 2, 1, data.len() as u32], data);
        assert!(ProgramStrings::decode_section(&nonmono).unwrap_err().contains("少于前一项"));
        let mut bad_utf8 = raw; let pos = bad_utf8.len() - data.len(); bad_utf8[pos] = 0xff;
        assert!(ProgramStrings::decode_section(&bad_utf8).unwrap_err().contains("不是合法 UTF-8"));
        let mut huge = Vec::new(); huge.extend_from_slice(&(64*1024*1024u32+1).to_le_bytes()); huge.extend_from_slice(&0u32.to_le_bytes());
        assert!(ProgramStrings::decode_section(&huge).unwrap_err().contains("超过合理上界"));
    }
}

struct Cur<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Cur<'a> {
    fn new(b: &'a [u8]) -> Self {
        Cur { b, p: 0 }
    }
    fn remaining(&self) -> usize {
        self.b.len().saturating_sub(self.p)
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.remaining() < n {
            return Err(format!("读取越界（剩余 {}，需要 {n}）", self.remaining()));
        }
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    fn u32(&mut self) -> Result<u32, String> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
}
