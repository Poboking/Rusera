//! 帧解码/校验错误类型（`FrameError` + `Display` + `std::error::Error`）。

use super::*;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameError {
    TooShort(usize),
    BadMagic(u32),
    VersionMismatch(u16),
    Overflow(&'static str),
    BadFormat(u8),
    UploadOutOfRange {
        id: u64,
        off: u32,
        len: u32,
        total: u32,
    },
    UploadSizeMismatch {
        id: u64,
        w: u16,
        h: u16,
        format: AtlasFormat,
        len: u32,
    },
    /// v4：帧内字形段必须为空（`n_glyphs` 必须为 0）。
    GlyphSectionForbidden {
        n_glyphs: u32,
    },
    /// v4：命令流不得出现 `GLYPH` 操作（文本只经 `text_runs`）。
    GlyphCmdForbidden {
        index: u32,
    },
    /// 命令流引用了不存在的实例下标（fail-closed：绝不读越界实例）。
    CmdOutOfRange {
        op: u8,
        index: u32,
        count: u32,
    },
    /// 命令流里有未知操作码。
    UnknownCmdOp(u8),
    /// 组未闭合（`PUSH_GROUP` 多于 `POP_GROUP`）。
    GroupUnbalanced {
        depth: u32,
    },
    /// v3 文本：`str_off/str_len` 越界或切在 UTF-8 字符边界中间（fail-closed 整帧丢弃）。
    TextUtf8Boundary {
        run: u32,
        off: u32,
        len: u32,
    },
    /// v3 文本：样式 `size_q == 0`（非法字号，整帧丢弃）。
    TextSizeZero {
        style: u32,
    },
    /// v3 文本：run 引用了不存在的样式。
    TextStyleOutOfRange {
        run: u32,
        style_id: u32,
        count: u32,
    },
    /// v3 文本：ruby 引用了不存在的 run，或注音/基文区间越界/不在字符边界。
    TextRubyOutOfRange {
        ruby: u32,
        run_index: u32,
    },
    /// v5：脏矩形条数超过 [`MAX_DIRTY_RECTS`]（协议硬上限，fail-closed）。
    DirtyTooMany {
        count: u32,
        max: u32,
    },
    /// v5：头 @132 `dirty_flags` 或 @136 `reserved4` 非 0（保留位必须为 0）。
    DirtyHeaderReserved {
        dirty_flags: u32,
        reserved4: u64,
    },
    /// v5：`DirtyRect.flags` 出现未定义的位（只允许 bit0 `MERGE_ADJACENT`）。
    DirtyRectFlags {
        index: u32,
        flags: u16,
    },
    /// v5：`DirtyRect.pad` 非 0。
    DirtyPaddingNonZero {
        index: u32,
        pad: u16,
    },
    /// v5：`upload_index` 越界、或脏矩形超出目标纹理全尺寸（`x+w>W` / `y+h>H`）。
    DirtyOutOfRange {
        index: u32,
        upload_index: u32,
        n_uploads: u32,
    },
    /// v5：同一 `upload_index` 被多条脏矩形重复引用。
    DirtyDuplicate {
        index: u32,
        upload_index: u32,
    },
    /// v5：脏矩形尺寸为 0、或 `UploadMeta.data_len != w*h*4`。
    DirtySizeMismatch {
        index: u32,
        upload_index: u32,
        expect: u64,
        got: u64,
    },
    /// v5：带 DIRTY 位的上传缺 `PERSISTENT` 位 / 非 `Rgba8`；或被脏矩形引用的上传
    /// 没有同时带 `PERSISTENT | DIRTY`。
    DirtyUploadFlags {
        upload_index: u32,
        flags: u8,
        format: AtlasFormat,
    },
    /// v5：带 DIRTY 位的上传没有被任何脏矩形引用（脏段与脏上传必须 1:1）。
    DirtyUnpaired {
        upload_index: u32,
    },
    /// v5：脏段之后多出未归属字节（长度/计数不一致）。
    TrailingBytes {
        at: usize,
        extra: usize,
    },
    /// bit0 颜色矩阵块：条数超过 [`MAX_COLOR_MATRICES`]（fail-closed）。
    ColorMatrixTooMany {
        count: u32,
        max: u32,
    },
    /// bit0 颜色矩阵：单条矩阵的元素个数不是 [`COLOR_MATRIX_FLOATS`]（编码侧调用错误）。
    ColorMatrixLen {
        got: usize,
        expect: usize,
    },
    /// bit0 颜色矩阵块：4 字节对齐填充位非 0。
    ColorMatrixPaddingNonZero {
        at: usize,
    },
    /// bit0 颜色矩阵块：flag 置位但矩阵条数为 0（非法）。
    ColorMatrixCountZero,
    /// bit0 颜色矩阵块：某 quad 的矩阵下标既非 [`MATRIX_INDEX_NONE`] 又越出矩阵表。
    ColorMatrixIndexOutOfRange {
        quad: u32,
        index: u32,
        count: u32,
    },
    /// bit1 文本 advances 尾段：条目引用的 run 下标越界。
    TextAdvancesOutOfRange {
        run: u32,
        runs: u32,
    },
    /// bit1 文本 advances 尾段：条数或单条个数超过硬上限。
    TextAdvancesTooMany {
        count: u32,
        max: u32,
    },
    /// bit1 文本 advances 尾段：条目区前的 4 字节对齐填充里有非 0 字节。
    TextAdvancesPaddingNonZero {
        at: usize,
    },
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort(n) => write!(f, "FrameIR too short: {n} bytes"),
            Self::BadMagic(m) => write!(f, "FrameIR magic mismatch: {m:#010x}"),
            Self::VersionMismatch(v) => write!(f, "FrameIR version mismatch: {v}"),
            Self::Overflow(s) => write!(f, "FrameIR section overflow at {s}"),
            Self::BadFormat(v) => write!(f, "FrameIR unknown atlas format {v}"),
            Self::UploadOutOfRange { id, off, len, total } => write!(
                f,
                "FrameIR upload {id:#x} data [{off}, +{len}) outside blob of {total}"
            ),
            Self::UploadSizeMismatch {
                id,
                w,
                h,
                format,
                len,
            } => write!(
                f,
                "FrameIR upload {id:#x} {w}x{h} {format:?} expects {} bytes, got {len}",
                usize::from(*w) * usize::from(*h) * format.bpp()
            ),
            Self::GlyphSectionForbidden { n_glyphs } => write!(
                f,
                "FrameIR v4 forbids in-frame glyphs (n_glyphs={n_glyphs}, must be 0)"
            ),
            Self::GlyphCmdForbidden { index } => write!(
                f,
                "FrameIR v4 forbids GLYPH commands (text must go through text_runs; index={index})"
            ),
            Self::CmdOutOfRange { op, index, count } => write!(
                f,
                "FrameIR cmd op {op} references instance {index} outside 0..{count}"
            ),
            Self::UnknownCmdOp(op) => write!(f, "FrameIR unknown cmd op {op}"),
            Self::GroupUnbalanced { depth } => {
                write!(f, "FrameIR command stream ends with {depth} unclosed group(s)")
            }
            Self::TextUtf8Boundary { run, off, len } => write!(
                f,
                "FrameIR text run {run} str [{off}, +{len}) is out of pool or not on a UTF-8 boundary"
            ),
            Self::TextSizeZero { style } => {
                write!(f, "FrameIR text style {style} has size_q=0 (illegal)")
            }
            Self::TextStyleOutOfRange {
                run,
                style_id,
                count,
            } => write!(
                f,
                "FrameIR text run {run} references style {style_id} outside 0..{count}"
            ),
            Self::TextRubyOutOfRange { ruby, run_index } => write!(
                f,
                "FrameIR ruby {ruby} references run {run_index} or an out-of-range span"
            ),
            Self::DirtyTooMany { count, max } => {
                write!(f, "FrameIR v5 has {count} dirty rects, exceeding limit {max}")
            }
            Self::DirtyHeaderReserved {
                dirty_flags,
                reserved4,
            } => write!(
                f,
                "FrameIR v5 reserved header fields must be 0 (dirty_flags={dirty_flags}, reserved4={reserved4})"
            ),
            Self::DirtyRectFlags { index, flags } => write!(
                f,
                "FrameIR dirty rect {index} has undefined flag bits {flags:#06x}"
            ),
            Self::DirtyPaddingNonZero { index, pad } => {
                write!(f, "FrameIR dirty rect {index} has non-zero pad {pad}")
            }
            Self::DirtyOutOfRange {
                index,
                upload_index,
                n_uploads,
            } => write!(
                f,
                "FrameIR dirty rect {index} (upload_index={upload_index}, n_uploads={n_uploads}) is out of range"
            ),
            Self::DirtyDuplicate {
                index,
                upload_index,
            } => write!(
                f,
                "FrameIR dirty rect {index} duplicates upload_index {upload_index}"
            ),
            Self::DirtySizeMismatch {
                index,
                upload_index,
                expect,
                got,
            } => write!(
                f,
                "FrameIR dirty rect {index} (upload_index={upload_index}) expects {expect} bytes, got {got}"
            ),
            Self::DirtyUploadFlags {
                upload_index,
                flags,
                format,
            } => write!(
                f,
                "FrameIR dirty upload {upload_index} must be PERSISTENT|DIRTY Rgba8 (flags={flags:#04x}, format={format:?})"
            ),
            Self::DirtyUnpaired { upload_index } => write!(
                f,
                "FrameIR dirty upload {upload_index} is not referenced by any dirty rect"
            ),
            Self::TrailingBytes { at, extra } => write!(
                f,
                "FrameIR v5 has {extra} trailing byte(s) after the last section (at {at})"
            ),
            Self::ColorMatrixTooMany { count, max } => write!(
                f,
                "FrameIR color matrix block has {count} matrices, exceeding limit {max}"
            ),
            Self::ColorMatrixLen { got, expect } => write!(
                f,
                "FrameIR color matrix has {got} floats, expected {expect}"
            ),
            Self::ColorMatrixPaddingNonZero { at } => {
                write!(f, "FrameIR color matrix block padding at {at} must be 0")
            }
            Self::ColorMatrixCountZero => {
                write!(f, "FrameIR color matrix block flag set but matrix count is 0")
            }
            Self::ColorMatrixIndexOutOfRange {
                quad,
                index,
                count,
            } => write!(
                f,
                "FrameIR quad {quad} matrix index {index} outside 0..{count}"
            ),
            Self::TextAdvancesOutOfRange { run, runs } => write!(
                f,
                "FrameIR text advances entry references run {run} outside 0..{runs}"
            ),
            Self::TextAdvancesTooMany { count, max } => write!(
                f,
                "FrameIR text advances count {count} exceeds limit {max}"
            ),
            Self::TextAdvancesPaddingNonZero { at } => write!(
                f,
                "FrameIR text advances alignment padding at {at} must be 0"
            ),
        }
    }
}

impl std::error::Error for FrameError {}
