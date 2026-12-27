//! 段 3「语句/局部串只读视图」（零拷贝共享私有快照后端）。
//!
//! 设计目标：替代运行期常驻的 `StmtPool.stmts: Vec<Stmt>` 与 `StmtPool.strings: Vec<String>`。
//! - 语句记录字节与 UTF-8 局部串字节**直接借用 `ProgramImage` 的私有对齐快照**；
//!   本结构只增持该快照引用、语句起始偏移 `Box<[u32]>`（n+1 项，末位为 `record_bytes`）与
//!   串偏移 `Box<[u32]>`（m+1 项），没有任何逐语句/逐字符串的 `String` 堆分配，也不再 mmap
//!   外部文件，因此外部截断不会失效。
//! - [`MappedStmtPool::decode_stmt`] 按语句池下标切出单条记录并走与 `read_stmt_pool` 完全相同的
//!   `decode_stmt_slice` 解析器，保证产出的 `Stmt` 与全量解码逐字节等价。
//! - 串表 UTF-8 合法性在构建时并行预校验一次（fail-closed），之后 `get_str` 为纯切片借用 + 轻量校验。

use std::fmt;
use std::sync::Arc;

use crate::error::LoadError;
use crate::image::AlignedBytes;
use crate::program::{self, Stmt};
use crate::ProgramImage;

const MAX_STR_COUNT: usize = 64 * 1024 * 1024;

pub struct MappedStmtPool {
    /// 与 `ProgramImage::raw` 共享的私有不可变快照（不是 mmap；保留公开类型名兼容调用方）。
    bytes: Arc<AlignedBytes>,
    rec_abs_off: usize,
    rec_len: usize,
    stmt_count: u32,
    /// `stmt_count + 1` 项语句记录起始偏移（相对记录区起点；最后一项 = `rec_len`）。
    rec_offsets: Box<[u32]>,
    str_data_off: usize,
    /// `string_count + 1` 项局部串偏移（相对串数据区起点；末项 = `data_len`）。
    str_offsets: Box<[u32]>,
}

impl fmt::Debug for MappedStmtPool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MappedStmtPool")
            .field("stmt_count", &self.stmt_count)
            .field("string_count", &self.str_offsets.len().saturating_sub(1))
            .field("rec_len", &self.rec_len)
            .finish()
    }
}

impl PartialEq for MappedStmtPool {
    fn eq(&self, other: &Self) -> bool {
        self.stmt_count == other.stmt_count
            && self.rec_len == other.rec_len
            && self.str_offsets == other.str_offsets
            && self.rec_offsets == other.rec_offsets
            && self.str_data_off == other.str_data_off
            && self.rec_abs_off == other.rec_abs_off
            && self.bytes[self.rec_abs_off..self.rec_abs_off + self.rec_len]
                == other.bytes[other.rec_abs_off..other.rec_abs_off + other.rec_len]
            && self.str_offsets.last().is_none_or(|last| {
                let data = &self.bytes[self.str_data_off..self.str_data_off + *last as usize];
                let other_last = *other.str_offsets.last().unwrap_or(&last) as usize;
                data == &other.bytes[other.str_data_off..other.str_data_off + other_last]
            })
    }
}

impl Eq for MappedStmtPool {}

impl MappedStmtPool {
    pub(crate) fn from_program_image(img: &ProgramImage) -> Result<Self, LoadError> {
        // 无段 3 的裸 opcode 容器（open 已强制校验 stmt_count == 0）：返回空只读池。
        if img.stmt_section_off == 0 && img.stmt_count == 0 {
            return Ok(Self {
                bytes: img.raw.clone(),
                rec_abs_off: 0,
                rec_len: 0,
                stmt_count: 0,
                rec_offsets: vec![0].into_boxed_slice(),
                str_data_off: 0,
                str_offsets: vec![0].into_boxed_slice(),
            });
        }
        let raw = &img.raw;
        let sec_off = img.stmt_section_off;
        let base_end = sec_off
            .checked_add(16)
            .ok_or_else(|| LoadError::Format("段 3 头部偏移溢出".to_string()))?;
        if base_end > raw.len() || base_end > img.stmt_local_strings_end {
            return Err(LoadError::Format("段 3 头部越界".to_string()));
        }
        let read_u32 = |off: usize| -> u32 {
            u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]])
        };
        let str_count = read_u32(sec_off + 8) as usize;
        let data_len = read_u32(sec_off + 12) as usize;
        if str_count > MAX_STR_COUNT {
            return Err(LoadError::Format(format!("段 3 局部串数 {str_count} 超过上界")));
        }
        let offsets_start = sec_off + 16;
        let offsets_bytes = str_count
            .checked_add(1)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| LoadError::Format("段 3 串偏移表长度溢出".to_string()))?;
        let str_data_off = offsets_start
            .checked_add(offsets_bytes)
            .ok_or_else(|| LoadError::Format("段 3 串数据区偏移溢出".to_string()))?;
        let str_data_end = str_data_off
            .checked_add(data_len)
            .ok_or_else(|| LoadError::Format("段 3 串数据区长度溢出".to_string()))?;
        if str_data_end != img.stmt_local_strings_end || str_data_end > raw.len() {
            return Err(LoadError::Format(format!(
                "段 3 串表末尾 {str_data_end} 与 open 校验值 {} 不一致",
                img.stmt_local_strings_end
            )));
        }
        let mut str_offsets = Vec::with_capacity(str_count + 1);
        for i in 0..=str_count {
            str_offsets.push(read_u32(offsets_start + i * 4));
        }
        let mut prev = 0u32;
        for (i, &o) in str_offsets.iter().enumerate() {
            if (i > 0 && o < prev) || (o as usize) > data_len || (i == str_count && o as usize != data_len) {
                return Err(LoadError::Format(format!("段 3 局部串偏移第 {i} 项 {o} 越界/非单调")));
            }
            prev = o;
        }
        // 并行 UTF-8 校验（零 String 堆分配；与 read_string_table 同判据，fail-closed）。
        let data_slice = &raw[str_data_off..str_data_end];
        if str_count > 0 {
            let workers = std::thread::available_parallelism()
                .map(|p| p.get())
                .unwrap_or(4)
                .min(8)
                .max(1);
            let chunk = (str_count + workers - 1) / workers;
            std::thread::scope(|scope| -> Result<(), LoadError> {
                let mut handles = Vec::new();
                for w in 0..workers {
                    let lo = w * chunk;
                    let hi = (lo + chunk).min(str_count);
                    if lo >= hi {
                        continue;
                    }
                    let offs = &str_offsets;
                    handles.push(scope.spawn(move || -> Result<(), usize> {
                        for i in lo..hi {
                            let a = offs[i] as usize;
                            let b = offs[i + 1] as usize;
                            if std::str::from_utf8(&data_slice[a..b]).is_err() {
                                return Err(i);
                            }
                        }
                        Ok(())
                    }));
                }
                for h in handles {
                    if let Err(idx) = h.join().unwrap_or(Err(0)) {
                        return Err(LoadError::Format(format!("字符串表第 {idx} 项不是合法 UTF-8")));
                    }
                }
                Ok(())
            })?;
        }

        let idx_offsets = img.stmt_idx.offsets();
        if idx_offsets.len() != img.stmt_count as usize {
            return Err(LoadError::StmtIdx(format!(
                "语句偏移表长度 {} 与 stmt_count {} 不符",
                idx_offsets.len(),
                img.stmt_count
            )));
        }
        let rec_len = img.stmt_records_len;
        let mut rec_offsets = Vec::with_capacity(idx_offsets.len() + 1);
        rec_offsets.extend_from_slice(idx_offsets);
        rec_offsets.push(rec_len.min(u32::MAX as usize) as u32);

        Ok(Self {
            bytes: img.raw.clone(),
            rec_abs_off: sec_off + img.stmt_records_off,
            rec_len,
            stmt_count: img.stmt_count,
            rec_offsets: rec_offsets.into_boxed_slice(),
            str_data_off,
            str_offsets: str_offsets.into_boxed_slice(),
        })
    }

    #[inline]
    pub fn stmt_count(&self) -> u32 {
        self.stmt_count
    }

    #[inline]
    pub fn string_count(&self) -> usize {
        self.str_offsets.len().saturating_sub(1)
    }

    /// 只读驻留诊断：本表自有的堆字节（不含与 `ProgramImage` 共享的快照字节）。
    pub fn owned_heap_bytes(&self) -> usize {
        self.rec_offsets.len() * 4 + self.str_offsets.len() * 4
    }

    #[inline]
    pub fn get_str(&self, id: usize) -> Option<&str> {
        let a = *self.str_offsets.get(id)? as usize;
        let b = *self.str_offsets.get(id + 1)? as usize;
        std::str::from_utf8(&self.bytes[self.str_data_off + a..self.str_data_off + b]).ok()
    }

    #[inline]
    fn record_bounds(&self, idx: u32) -> Option<(usize, usize)> {
        if idx >= self.stmt_count {
            return None;
        }
        let start = *self.rec_offsets.get(idx as usize)? as usize;
        let end = *self.rec_offsets.get(idx as usize + 1)? as usize;
        if start > end || end > self.rec_len {
            return None;
        }
        Some((self.rec_abs_off + start, self.rec_abs_off + end))
    }

    /// 不解析语句，仅取记录首字节 `StmtTag`（供 `max_return` 等预扫描跳过无关语句）。
    pub fn record_tag(&self, idx: u32) -> Option<u8> {
        let (start, end) = self.record_bounds(idx)?;
        if start == end {
            return None;
        }
        self.bytes.get(start).copied()
    }

    /// 按段 3 语句下标从私有快照记录区解码一条 `Stmt`（与全量池解码同解析器、同下标空间）。
    pub fn decode_stmt(&self, idx: u32) -> Result<Stmt, String> {
        let (start, end) = self
            .record_bounds(idx)
            .ok_or_else(|| format!("statement index {idx} out of range ({})", self.stmt_count))?;
        let s = program::decode_stmt_slice(&self.bytes[start..end], idx as usize)?;
        if !(crate::tags::stmt::INSTRUCTION..=crate::tags::stmt::DATA).contains(&s.tag) {
            return Err(format!("段 3 第 {idx} 条语句的标签 {} 不在 1..=37", s.tag));
        }
        if let Some(a) = &s.arg {
            if a.tag > 47 {
                return Err(format!("段 3 第 {idx} 条语句的参数标签 {} 不在 0..=47", a.tag));
            }
        }
        Ok(s)
    }
}
