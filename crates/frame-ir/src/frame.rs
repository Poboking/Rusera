//! 解码后的帧视图（零拷贝只读原始字节）与文本 advances 解码。
//!
//! `Frame` 的公共路径仍由 crate 根 `pub use frame::Frame` 保持。

use super::*;
use crate::wire;
use std::ops::Range;

/// 解码后的帧视图（零拷贝；只读原始字节）。
pub struct Frame<'a> {
    pub header: Header,
    /// 帧布局（由 `header.version` 决定）；实例段长按它解释。
    pub layout: Layout,
    uploads: &'a [u8],
    upload_data: &'a [u8],
    quads: &'a [u8],
    rects: &'a [u8],
    gradients: &'a [u8],
    specs: &'a [u8],
    cmds: &'a [u8],
    // —— v3 文本四段（§17.2）；v1/v2 恒为空切片 ——
    text_styles: &'a [u8],
    text_runs: &'a [u8],
    text_strings: &'a [u8],
    rubies: &'a [u8],
    // —— v5 脏段（v4 恒空切片）——
    dirty_rects: &'a [u8],
    // —— bit0 颜色矩阵块（无矩阵时恒空切片）——
    color_matrices: &'a [u8],
    quad_matrix_indices: &'a [u8],
    // —— bit1 文本 advances 尾段（flags bit1=0 时为空；按下标取 Option）——
    text_advances: Vec<Option<Vec<f32>>>,
}

/// 已编码帧的结构化元数据（`FrameBuilder::encode_indexed` 产出）：
/// 头/布局/各段在字节缓冲内的范围 + 文本 advances 表。
///
/// 与 `Frame<'a>` 的区别：`Frame` 是从字节**重新解析**出的只读视图，而本类型直接由
/// 编码器在写出各段时捕获范围，随 `Vec<u8>` 一同持有；[`Self::view`] 仅按范围切片
/// 重建借用的 `Frame`，不扫描/校验/解析字节，供 `rusera-present::ComposedFrame` 与
/// desktop 呈现端零往返消费（L13-P4-7）。
#[derive(Clone, Debug)]
pub struct FrameMeta {
    pub(crate) header: Header,
    pub(crate) layout: Layout,
    pub(crate) uploads: Range<usize>,
    pub(crate) upload_data: Range<usize>,
    pub(crate) quads: Range<usize>,
    pub(crate) rects: Range<usize>,
    pub(crate) gradients: Range<usize>,
    pub(crate) specs: Range<usize>,
    pub(crate) cmds: Range<usize>,
    pub(crate) text_styles: Range<usize>,
    pub(crate) text_runs: Range<usize>,
    pub(crate) text_strings: Range<usize>,
    pub(crate) rubies: Range<usize>,
    pub(crate) dirty_rects: Range<usize>,
    pub(crate) color_matrices: Range<usize>,
    pub(crate) quad_matrix_indices: Range<usize>,
    pub(crate) text_advances: Vec<Option<Vec<f32>>>,
}

impl FrameMeta {
    /// 编码时的最终头（计数/版本/flags 均已填好，与同一帧字节头逐字段相等）。
    pub fn header(&self) -> Header {
        self.header
    }

    /// 编码布局（v4/v5）。
    pub fn layout(&self) -> Layout {
        self.layout
    }

    /// 零解析借用编码缓冲为 [`Frame`]：仅克隆空的/小的 advances 表并切出各段子切片，
    /// 不读取魔数/不重算范围/不跑 decode 校验。`bytes` 必须是产出本元数据的同一缓冲。
    pub fn view<'a>(&self, bytes: &'a [u8]) -> Frame<'a> {
        debug_assert!(
            self.uploads.end <= bytes.len()
                && self.upload_data.end <= bytes.len()
                && self.quads.end <= bytes.len()
                && self.rects.end <= bytes.len()
                && self.gradients.end <= bytes.len()
                && self.specs.end <= bytes.len()
                && self.cmds.end <= bytes.len()
                && self.text_styles.end <= bytes.len()
                && self.text_runs.end <= bytes.len()
                && self.text_strings.end <= bytes.len()
                && self.rubies.end <= bytes.len()
                && self.dirty_rects.end <= bytes.len()
                && self.color_matrices.end <= bytes.len()
                && self.quad_matrix_indices.end <= bytes.len(),
            "FrameMeta::view bytes shorter than encoded metadata"
        );
        Frame {
            header: self.header,
            layout: self.layout,
            uploads: &bytes[self.uploads.clone()],
            upload_data: &bytes[self.upload_data.clone()],
            quads: &bytes[self.quads.clone()],
            rects: &bytes[self.rects.clone()],
            gradients: &bytes[self.gradients.clone()],
            specs: &bytes[self.specs.clone()],
            cmds: &bytes[self.cmds.clone()],
            text_styles: &bytes[self.text_styles.clone()],
            text_runs: &bytes[self.text_runs.clone()],
            text_strings: &bytes[self.text_strings.clone()],
            rubies: &bytes[self.rubies.clone()],
            dirty_rects: &bytes[self.dirty_rects.clone()],
            color_matrices: &bytes[self.color_matrices.clone()],
            quad_matrix_indices: &bytes[self.quad_matrix_indices.clone()],
            text_advances: self.text_advances.clone(),
        }
    }
}

impl<'a> Frame<'a> {
    pub fn decode(bytes: &'a [u8]) -> Result<Self, FrameError> {
        if bytes.len() < HEADER_SIZE_V1 {
            return Err(FrameError::TooShort(bytes.len()));
        }
        let magic = rd_u32(bytes, wire::header::MAGIC);
        if magic != MAGIC {
            return Err(FrameError::BadMagic(magic));
        }
        let version = rd_u16(bytes, wire::header::VERSION);
        let layout = Layout::of(version)?;
        if bytes.len() < layout.header_size() {
            return Err(FrameError::TooShort(bytes.len()));
        }
        let canvas_w = rd_u32(bytes, wire::header::CANVAS_W);
        let canvas_h = rd_u32(bytes, wire::header::CANVAS_H);
        let mut header = Header {
            version,
            flags: rd_u16(bytes, wire::header::FLAGS),
            generation: rd_u64(bytes, wire::header::GENERATION),
            screen_key: rd_u64(bytes, wire::header::SCREEN_KEY),
            canvas_w,
            canvas_h,
            bg_color: rd_u32(bytes, wire::header::BG_COLOR),
            cam_l: rd_f32(bytes, wire::header::CAM_L),
            cam_t: rd_f32(bytes, wire::header::CAM_T),
            cam_r: rd_f32(bytes, wire::header::CAM_R),
            cam_b: rd_f32(bytes, wire::header::CAM_B),
            n_uploads: rd_u32(bytes, wire::header::N_UPLOADS),
            n_glyphs: rd_u32(bytes, wire::header::N_GLYPHS),
            n_quads: rd_u32(bytes, wire::header::N_QUADS),
            n_rects: rd_u32(bytes, wire::header::N_RECTS),
            n_gradients: rd_u32(bytes, wire::header::N_GRADIENTS),
            upload_bytes: rd_u32(bytes, wire::header::UPLOAD_BYTES),
            n_specs: rd_u32(bytes, wire::header::N_SPECS),
            n_fonts: rd_u32(bytes, wire::header::N_FONTS),
            reserved0: rd_u32(bytes, wire::header::RESERVED0),
            reserved1: rd_u32(bytes, wire::header::RESERVED1),
            reserved2: rd_u32(bytes, wire::header::RESERVED2),
            // v1 缺省 = 整画布、缩放 1 —— 与 v1 的语义逐位等价。
            viewport_x: 0.0,
            viewport_y: 0.0,
            viewport_w: canvas_w as f32,
            viewport_h: canvas_h as f32,
            content_scale_x: 1.0,
            content_scale_y: 1.0,
            n_cmds: 0,
            reserved3: 0,
            n_dirty: 0,
            dirty_flags: 0,
            reserved4: 0,
        };
        if layout.has_cmds() {
            header.viewport_x = rd_f32(bytes, wire::header::VIEWPORT_X);
            header.viewport_y = rd_f32(bytes, wire::header::VIEWPORT_Y);
            header.viewport_w = rd_f32(bytes, wire::header::VIEWPORT_W);
            header.viewport_h = rd_f32(bytes, wire::header::VIEWPORT_H);
            header.content_scale_x = rd_f32(bytes, wire::header::CONTENT_SCALE_X);
            header.content_scale_y = rd_f32(bytes, wire::header::CONTENT_SCALE_Y);
            header.n_cmds = rd_u32(bytes, wire::header::N_CMDS);
            header.reserved3 = rd_u32(bytes, wire::header::RESERVED3);
        }
        if layout.has_dirty() {
            header.n_dirty = rd_u32(bytes, wire::header::N_DIRTY);
            header.dirty_flags = rd_u32(bytes, wire::header::DIRTY_FLAGS);
            header.reserved4 = rd_u64(bytes, wire::header::RESERVED4);
            if header.n_dirty > MAX_DIRTY_RECTS {
                return Err(FrameError::DirtyTooMany {
                    count: header.n_dirty,
                    max: MAX_DIRTY_RECTS,
                });
            }
        }

        let mut off = layout.header_size();
        if header.n_glyphs != 0 {
            return Err(FrameError::GlyphSectionForbidden {
                n_glyphs: header.n_glyphs,
            });
        }
        let (uploads, next) = take(bytes, off, header.n_uploads, UPLOAD_META_SIZE, "uploads")?;
        off = next;
        let (upload_data, next) = take(bytes, off, header.upload_bytes, 1, "upload_data")?;
        off = next;
        let (quads, next) = take(bytes, off, header.n_quads, layout.quad_size(), "quads")?;
        off = next;
        let (rects, next) = take(bytes, off, header.n_rects, layout.rect_size(), "rects")?;
        off = next;
        let (gradients, next) = take(
            bytes,
            off,
            header.n_gradients,
            GRADIENT_STOP_SIZE,
            "gradients",
        )?;
        off = next;
        let (specs, next) = take(bytes, off, header.n_specs, GLYPH_SPEC_SIZE, "specs")?;
        off = next;
        let (cmds, next) = take(bytes, off, header.n_cmds, CMD_SIZE, "cmds")?;
        off = next;

        // §17.2 尾部四段（仅 v3）：text_styles → text_runs → text_strings → ruby。
        // 计数为 0 时 take 返回空切片、off 不动；text_strings 是裸字节流（item=1）。
        let (text_styles, text_runs, text_strings, rubies) = if layout.has_text() {
            let (styles, next) =
                take(bytes, off, header.reserved1, TEXT_STYLE_SIZE, "text_styles")?;
            off = next;
            let (runs, next) = take(bytes, off, header.reserved0, TEXT_RUN_SIZE, "text_runs")?;
            off = next;
            let (strings, next) = take(bytes, off, header.reserved2, 1, "text_strings")?;
            off = next;
            let (rubies, next) = take(bytes, off, header.reserved3, RUBY_SIZE, "ruby")?;
            off = next;
            (styles, runs, strings, rubies)
        } else {
            (&[][..], &[][..], &[][..], &[][..])
        };
        // v5 脏段：追加在全部 v4 段（含文本四段）之后，16 B/条。
        let (dirty_rects, next) = if layout.has_dirty() {
            take(bytes, off, header.n_dirty, DIRTY_RECT_SIZE, "dirty")?
        } else {
            (&[][..], off)
        };
        off = next;
        // 可选尾段统一顺序：基础段（含 dirty）→ bit0 颜色矩阵块 → bit1 文本 advances 块。
        let has_matrices = header.flags & MATRIX_FLAG_BIT != 0;
        let (color_matrices, quad_matrix_indices) = if has_matrices {
            let pad = (4 - off % 4) % 4;
            let header_end = off
                .checked_add(pad)
                .and_then(|v| v.checked_add(4))
                .ok_or(FrameError::Overflow("color_matrices header"))?;
            if header_end > bytes.len() {
                return Err(FrameError::Overflow("color_matrices header"));
            }
            for b in &bytes[off..off + pad] {
                if *b != 0 {
                    return Err(FrameError::ColorMatrixPaddingNonZero { at: off });
                }
            }
            off += pad;
            let count = rd_u32(bytes, off);
            off += 4;
            if count == 0 {
                return Err(FrameError::ColorMatrixCountZero);
            }
            if count > MAX_COLOR_MATRICES {
                return Err(FrameError::ColorMatrixTooMany {
                    count,
                    max: MAX_COLOR_MATRICES,
                });
            }
            let (mats, next) = take(bytes, off, count, COLOR_MATRIX_SIZE, "color_matrices")?;
            off = next;
            let n_quads = header.n_quads as usize;
            let (indices, next) = take(bytes, off, n_quads as u32, 4, "quad_matrix_indices")?;
            off = next;
            for qi in 0..n_quads {
                let idx = rd_u32(indices, qi * 4);
                if idx != MATRIX_INDEX_NONE && idx >= count {
                    return Err(FrameError::ColorMatrixIndexOutOfRange {
                        quad: qi as u32,
                        index: idx,
                        count,
                    });
                }
            }
            (mats, indices)
        } else {
            (&[][..], &[][..])
        };

        let has_advances = header.flags & HEADER_FLAG_TEXT_ADVANCES != 0;
        let n_runs = header.reserved0 as usize;
        let text_advances = if has_advances {
            decode_text_advances(bytes, off, n_runs)?
        } else {
            (Vec::new(), off)
        };
        off = text_advances.1;
        if (layout.has_dirty() || has_matrices || has_advances) && off != bytes.len() {
            return Err(FrameError::TrailingBytes {
                at: off,
                extra: bytes.len() - off,
            });
        }

        let frame = Self {
            header,
            layout,
            uploads,
            upload_data,
            quads,
            rects,
            gradients,
            specs,
            cmds,
            text_styles,
            text_runs,
            text_strings,
            rubies,
            dirty_rects,
            color_matrices,
            quad_matrix_indices,
            text_advances: text_advances.0,
        };
        frame.validate_uploads()?;
        frame.validate_dirty()?;
        frame.validate_cmds()?;
        frame.validate_text()?;
        Ok(frame)
    }

    /// v3 文本段 fail-closed（§17.4/§17.5）：
    /// - 每个样式 `size_q != 0`；
    /// - 每条 run 的 `str_off/len` 落在字符串池内、两端都在 UTF-8 字符边界、切片为合法 UTF-8；
    /// - `style_id` 不越界；
    /// - 每条 ruby 的 `run_index` 合法，注音区间在池内且在字符边界，基文区间落在该 run 串内。
    ///
    /// 任一不满足即整帧丢弃（不做「跳过坏 run」的静默降级）。
    fn validate_text(&self) -> Result<(), FrameError> {
        if !self.layout.has_text() {
            return Ok(());
        }
        let n_styles = self.header.reserved1 as usize;
        let n_runs = self.header.reserved0 as usize;
        let pool = self.text_strings;

        for i in 0..n_styles {
            let s = self.text_style(i);
            if s.size_q == 0 {
                return Err(FrameError::TextSizeZero { style: i as u32 });
            }
        }

        for i in 0..n_runs {
            let r = self.text_run(i);
            if r.style_id as usize >= n_styles {
                return Err(FrameError::TextStyleOutOfRange {
                    run: i as u32,
                    style_id: r.style_id,
                    count: n_styles as u32,
                });
            }
            let start = r.str_off as usize;
            let end = start
                .checked_add(r.str_len as usize)
                .ok_or(FrameError::Overflow("text_strings"))?;
            if end > pool.len() || !is_utf8_boundary(pool, start) || !is_utf8_boundary(pool, end) {
                return Err(FrameError::TextUtf8Boundary {
                    run: i as u32,
                    off: r.str_off,
                    len: r.str_len,
                });
            }
            // 两端在边界且区间不越界 ⇒ 切片必为合法 UTF-8（边界校验已覆盖），这里再显式确认。
            if std::str::from_utf8(&pool[start..end]).is_err() {
                return Err(FrameError::TextUtf8Boundary {
                    run: i as u32,
                    off: r.str_off,
                    len: r.str_len,
                });
            }
        }

        for i in 0..self.header.reserved3 as usize {
            let rb = self.ruby(i);
            if rb.run_index as usize >= n_runs {
                return Err(FrameError::TextRubyOutOfRange {
                    ruby: i as u32,
                    run_index: rb.run_index,
                });
            }
            let run = self.text_run(rb.run_index as usize);
            // 注音文本：字符串池绝对偏移 + 字符边界。
            let a0 = rb.anno_off as usize;
            let a1 = a0
                .checked_add(rb.anno_len as usize)
                .ok_or(FrameError::Overflow("ruby_anno"))?;
            if a1 > pool.len() || !is_utf8_boundary(pool, a0) || !is_utf8_boundary(pool, a1) {
                return Err(FrameError::TextRubyOutOfRange {
                    ruby: i as u32,
                    run_index: rb.run_index,
                });
            }
            // 基文：run 内相对偏移，必须落在该 run 的字符串字节区间内且在字符边界。
            let base_len = run.str_len as usize;
            let b0 = rb.base_off as usize;
            let b1 = b0
                .checked_add(rb.base_len as usize)
                .ok_or(FrameError::Overflow("ruby_base"))?;
            if b1 > base_len
                || !is_utf8_boundary(self.run_bytes(run), b0)
                || !is_utf8_boundary(self.run_bytes(run), b1)
            {
                return Err(FrameError::TextRubyOutOfRange {
                    ruby: i as u32,
                    run_index: rb.run_index,
                });
            }
        }
        Ok(())
    }

    /// 命令流 fail-closed：未知操作码、实例下标越界、组未闭合 —— 任一即整帧丢弃。
    fn validate_cmds(&self) -> Result<(), FrameError> {
        let mut depth: u32 = 0;
        for i in 0..self.header.n_cmds as usize {
            let c = self.cmd(i);
            match c.op {
                cmd_op::GLYPH => return Err(FrameError::GlyphCmdForbidden { index: c.index }),
                cmd_op::QUAD => Self::check_index(c, c.index, self.header.n_quads)?,
                cmd_op::RECT => Self::check_index(c, c.index, self.header.n_rects)?,
                cmd_op::TEXT => Self::check_index(c, c.index, self.header.reserved0)?,
                cmd_op::PUSH_GROUP => depth += 1,
                cmd_op::POP_GROUP => depth = depth.saturating_sub(1),
                other => return Err(FrameError::UnknownCmdOp(other)),
            }
        }
        if depth != 0 {
            return Err(FrameError::GroupUnbalanced { depth });
        }
        Ok(())
    }

    fn check_index(c: Cmd, index: u32, count: u32) -> Result<(), FrameError> {
        if index >= count {
            return Err(FrameError::CmdOutOfRange {
                op: c.op,
                index,
                count,
            });
        }
        Ok(())
    }

    fn validate_uploads(&self) -> Result<(), FrameError> {
        let total = self.upload_data.len() as u32;
        for i in 0..self.header.n_uploads as usize {
            // 非法格式枚举必须整帧拒绝：UploadMeta::decode 的兜底只服务于合法帧访问器。
            let raw_format = self.uploads[i * UPLOAD_META_SIZE + 12];
            AtlasFormat::from_u8(raw_format)?;
            let u = self.upload(i);
            let end = u
                .data_off
                .checked_add(u.data_len)
                .ok_or(FrameError::Overflow("upload"))?;
            if end > total {
                return Err(FrameError::UploadOutOfRange {
                    id: u.id,
                    off: u.data_off,
                    len: u.data_len,
                    total,
                });
            }
            let expect = usize::from(u.w) * usize::from(u.h) * u.format.bpp();
            // 「仅触摸」条目（独立纹理 + 零字节）没有像素可校验：尺寸字段对渲染核心
            // 无意义（纹理早已驻显存）。其余形态仍按 w*h*bpp 严格对账。
            // v5 脏上传按脏矩形尺寸对账（在 validate_dirty 里做），不按全尺寸对账。
            let dirty_v5 = self.layout.has_dirty() && (u.flags & upload_flags::DIRTY != 0);
            let touch = !dirty_v5 && u.flags & upload_flags::PERSISTENT != 0 && u.data_len == 0;
            if !touch && !dirty_v5 && expect != u.data_len as usize {
                return Err(FrameError::UploadSizeMismatch {
                    id: u.id,
                    w: u.w,
                    h: u.h,
                    format: u.format,
                    len: u.data_len,
                });
            }
        }
        Ok(())
    }

    /// v5 脏段 fail-closed 校验（v4 直接放行）：
    /// - 头保留位 `dirty_flags` / `reserved4` 必须为 0；`n_dirty <= MAX_DIRTY_RECTS`（decode 已先查）；
    /// - 每条带 `DIRTY` 位的上传必须同时带 `PERSISTENT` 位且格式为 `Rgba8`；
    /// - 每条脏矩形：`upload_index < n_uploads`、不重复、`pad == 0`、`flags` 只允许
    ///   [`dirty_flags::MERGE_ADJACENT`]、目标上传同时带 `PERSISTENT | DIRTY` 且 `Rgba8`、
    ///   `w != 0 && h != 0`、`x + w <= UploadMeta.w`、`y + h <= UploadMeta.h`、
    ///   `data_len == w * h * 4`；
    /// - 每条带 `DIRTY` 位的上传必须被恰好一条脏矩形引用（1:1）。
    fn validate_dirty(&self) -> Result<(), FrameError> {
        if !self.layout.has_dirty() {
            return Ok(());
        }
        if self.header.dirty_flags != 0 || self.header.reserved4 != 0 {
            return Err(FrameError::DirtyHeaderReserved {
                dirty_flags: self.header.dirty_flags,
                reserved4: self.header.reserved4,
            });
        }
        if self.header.n_dirty > MAX_DIRTY_RECTS {
            return Err(FrameError::DirtyTooMany {
                count: self.header.n_dirty,
                max: MAX_DIRTY_RECTS,
            });
        }
        for i in 0..self.header.n_uploads as usize {
            let u = self.upload(i);
            if u.flags & upload_flags::DIRTY != 0
                && (u.flags & upload_flags::PERSISTENT == 0 || u.format != AtlasFormat::Rgba8)
            {
                return Err(FrameError::DirtyUploadFlags {
                    upload_index: i as u32,
                    flags: u.flags,
                    format: u.format,
                });
            }
        }
        // seen 按 n_uploads 开表：n_uploads 已受帧长 / 24 约束，O(1) 查重与配对。
        let mut seen = vec![false; self.header.n_uploads as usize];
        for i in 0..self.header.n_dirty as usize {
            let r = self.dirty(i);
            if r.pad != 0 {
                return Err(FrameError::DirtyPaddingNonZero {
                    index: i as u32,
                    pad: r.pad,
                });
            }
            if r.flags & !dirty_flags::MERGE_ADJACENT != 0 {
                return Err(FrameError::DirtyRectFlags {
                    index: i as u32,
                    flags: r.flags,
                });
            }
            if r.upload_index >= self.header.n_uploads {
                return Err(FrameError::DirtyOutOfRange {
                    index: i as u32,
                    upload_index: r.upload_index,
                    n_uploads: self.header.n_uploads,
                });
            }
            if seen[r.upload_index as usize] {
                return Err(FrameError::DirtyDuplicate {
                    index: i as u32,
                    upload_index: r.upload_index,
                });
            }
            seen[r.upload_index as usize] = true;
            let u = self.upload(r.upload_index as usize);
            if u.flags & upload_flags::DIRTY == 0
                || u.flags & upload_flags::PERSISTENT == 0
                || u.format != AtlasFormat::Rgba8
            {
                return Err(FrameError::DirtyUploadFlags {
                    upload_index: r.upload_index,
                    flags: u.flags,
                    format: u.format,
                });
            }
            if r.w == 0 || r.h == 0 {
                return Err(FrameError::DirtySizeMismatch {
                    index: i as u32,
                    upload_index: r.upload_index,
                    expect: 0,
                    got: u64::from(u.data_len),
                });
            }
            let x_end = u32::from(r.x) + u32::from(r.w);
            let y_end = u32::from(r.y) + u32::from(r.h);
            if x_end > u32::from(u.w) || y_end > u32::from(u.h) {
                return Err(FrameError::DirtyOutOfRange {
                    index: i as u32,
                    upload_index: r.upload_index,
                    n_uploads: self.header.n_uploads,
                });
            }
            let expect = u64::from(r.w) * u64::from(r.h) * 4;
            if expect != u64::from(u.data_len) {
                return Err(FrameError::DirtySizeMismatch {
                    index: i as u32,
                    upload_index: r.upload_index,
                    expect,
                    got: u64::from(u.data_len),
                });
            }
        }
        for i in 0..self.header.n_uploads as usize {
            let u = self.upload(i);
            if u.flags & upload_flags::DIRTY != 0 && !seen[i] {
                return Err(FrameError::DirtyUnpaired {
                    upload_index: i as u32,
                });
            }
        }
        Ok(())
    }

    pub fn upload(&self, i: usize) -> UploadMeta {
        let b = &self.uploads[i * UPLOAD_META_SIZE..(i + 1) * UPLOAD_META_SIZE];
        UploadMeta::decode(b)
    }

    pub fn upload_pixels(&self, u: &UploadMeta) -> &'a [u8] {
        // 外部手填的 UploadMeta 可能越界/加法溢出：用 checked 区间，越界返回空切片，
        // 不 panic（解码器校验过的帧恒命中完整切片）。
        let start = u.data_off as usize;
        match start.checked_add(u.data_len as usize) {
            Some(end) => self.upload_data.get(start..end).unwrap_or(&[]),
            None => &[],
        }
    }

    pub fn quad(&self, i: usize) -> QuadInst {
        let n = self.layout.quad_size();
        QuadInst::decode(&self.quads[i * n..(i + 1) * n], self.layout)
    }

    /// 颜色矩阵条数（无矩阵块时恒 0）。
    pub fn color_matrix_count(&self) -> usize {
        self.color_matrices.len() / COLOR_MATRIX_SIZE
    }

    /// 第 `i` 条颜色矩阵（20 个 `f32`，4 行 × 5 列行优先；越界即 panic）。
    pub fn color_matrix(&self, i: usize) -> [f32; COLOR_MATRIX_FLOATS] {
        let b = &self.color_matrices[i * COLOR_MATRIX_SIZE..(i + 1) * COLOR_MATRIX_SIZE];
        let mut out = [0f32; COLOR_MATRIX_FLOATS];
        for (k, slot) in out.iter_mut().enumerate() {
            *slot = rd_f32(b, k * 4);
        }
        out
    }

    /// 第 `quad_i` 条 quad 绑定的矩阵下标；[`MATRIX_INDEX_NONE`] = 该 quad 无矩阵。
    pub fn quad_matrix_index(&self, quad_i: usize) -> u32 {
        if self.quad_matrix_indices.is_empty() {
            MATRIX_INDEX_NONE
        } else {
            rd_u32(self.quad_matrix_indices, quad_i * 4)
        }
    }

    pub fn rect(&self, i: usize) -> RectInst {
        let n = self.layout.rect_size();
        RectInst::decode(&self.rects[i * n..(i + 1) * n], self.layout)
    }

    /// 命令流第 `i` 条（v1 帧 `n_cmds == 0`，越界即 panic —— 消费侧先看 [`Self::cmd_count`]）。
    pub fn cmd(&self, i: usize) -> Cmd {
        Cmd::decode(&self.cmds[i * CMD_SIZE..(i + 1) * CMD_SIZE])
    }

    pub fn cmd_count(&self) -> usize {
        self.header.n_cmds as usize
    }

    pub fn gradient(&self, i: usize) -> GradientStop {
        GradientStop::decode(&self.gradients[i * GRADIENT_STOP_SIZE..(i + 1) * GRADIENT_STOP_SIZE])
    }

    pub fn spec(&self, i: usize) -> GlyphSpec {
        GlyphSpec::decode(&self.specs[i * GLYPH_SPEC_SIZE..(i + 1) * GLYPH_SPEC_SIZE])
    }

    pub fn spec_count(&self) -> usize {
        self.header.n_specs as usize
    }

    pub fn upload_count(&self) -> usize {
        self.header.n_uploads as usize
    }

    /// v5 脏矩形条数（v4 恒 0）。
    pub fn dirty_rect_count(&self) -> usize {
        self.header.n_dirty as usize
    }

    /// 第 `i` 条脏矩形（先看 [`Self::dirty_rect_count`]，越界即 panic）。
    pub fn dirty(&self, i: usize) -> DirtyRect {
        let n = DIRTY_RECT_SIZE;
        DirtyRect::decode(&self.dirty_rects[i * n..(i + 1) * n])
    }

    /// 按 `upload_index` 查脏矩形（v4 或没有配对时返回 `None`）。
    pub fn dirty_for_upload(&self, upload_index: u32) -> Option<DirtyRect> {
        (0..self.dirty_rect_count())
            .map(|i| self.dirty(i))
            .find(|r| r.upload_index == upload_index)
    }

    /// 本帧布局是否带 v5 脏段语义。
    pub fn has_dirty(&self) -> bool {
        self.layout.has_dirty()
    }

    pub fn quad_count(&self) -> usize {
        self.header.n_quads as usize
    }

    pub fn rect_count(&self) -> usize {
        self.header.n_rects as usize
    }

    // —— v3 文本段访问器（§17.3–17.5）；v1/v2 计数为 0，越界即 panic（先看 count）。 ——

    pub fn text_style_count(&self) -> usize {
        self.header.reserved1 as usize
    }

    pub fn text_run_count(&self) -> usize {
        self.header.reserved0 as usize
    }

    pub fn ruby_count(&self) -> usize {
        self.header.reserved3 as usize
    }

    /// 字符串池总字节数（= 头 `reserved2` 字段）。
    pub fn text_string_bytes(&self) -> usize {
        self.text_strings.len()
    }

    /// 字符串池原始字节（注音等池绝对偏移区间用；UTF-8 合法性已在解码期校验）。
    pub fn text_pool(&self) -> &'a [u8] {
        self.text_strings
    }

    pub fn text_style(&self, i: usize) -> TextStyle {
        let n = TEXT_STYLE_SIZE;
        TextStyle::decode(&self.text_styles[i * n..(i + 1) * n])
    }

    pub fn text_run(&self, i: usize) -> TextRun {
        let n = TEXT_RUN_SIZE;
        TextRun::decode(&self.text_runs[i * n..(i + 1) * n])
    }

    /// 第 `i` 条文本 run 的逐格目标前进宽（物理 px，码点序与该 run 文本一致）；
    /// bit1 尾段缺省（`flags` bit1=0 或该 run 未登记）时返回 `None`。
    pub fn text_advances(&self, i: usize) -> Option<&[f32]> {
        self.text_advances.get(i).and_then(|v| v.as_deref())
    }

    pub fn ruby(&self, i: usize) -> Ruby {
        let n = RUBY_SIZE;
        Ruby::decode(&self.rubies[i * n..(i + 1) * n])
    }

    /// 一条 run 指向的原始 UTF-8 字节切片（已在 [`Self::validate_text`] 验过边界）。
    pub fn run_bytes(&self, run: TextRun) -> &'a [u8] {
        let s = run.str_off as usize;
        let e = s + run.str_len as usize;
        &self.text_strings[s..e]
    }

    /// 一条 run 指向的文本（合法 UTF-8；解码期已校验）。
    pub fn text_string(&self, run: TextRun) -> &'a str {
        std::str::from_utf8(self.run_bytes(run)).expect("validate_text 已保证 UTF-8")
    }
}

/// 字节偏移是否落在 UTF-8 字符边界（`i == len` 也算；续字节 `0x80..=0xBF` 不是边界）。
fn is_utf8_boundary(b: &[u8], i: usize) -> bool {
    i == b.len() || b[i] < 0x80 || b[i] >= 0xC0
}

fn take<'a>(
    bytes: &'a [u8],
    off: usize,
    count: u32,
    item: usize,
    name: &'static str,
) -> Result<(&'a [u8], usize), FrameError> {
    let len = (count as usize)
        .checked_mul(item)
        .ok_or(FrameError::Overflow(name))?;
    let end = off.checked_add(len).ok_or(FrameError::Overflow(name))?;
    if end > bytes.len() {
        return Err(FrameError::Overflow(name));
    }
    Ok((&bytes[off..end], end))
}

/// 解码 bit1 文本 advances 尾段（CAP-51/54）。
///
/// 布局：0..3 个 `0x00` 对齐 pad（块起点对齐 4 B）→ `u32 n` →
/// 条目 `[u32 run_index, u32 count, count×f32 目标前进宽 px]`。返回按下标索引的表与新偏移。
fn decode_text_advances(
    bytes: &[u8],
    off: usize,
    n_runs: usize,
) -> Result<(Vec<Option<Vec<f32>>>, usize), FrameError> {
    let pad = (4 - off % 4) % 4;
    if off
        .checked_add(pad)
        .ok_or(FrameError::Overflow("text_advances pad"))?
        > bytes.len()
    {
        return Err(FrameError::Overflow("text_advances pad"));
    }
    if bytes[off..off + pad].iter().any(|&p| p != 0) {
        return Err(FrameError::TextAdvancesPaddingNonZero { at: off });
    }
    let mut off = off + pad;
    if off + 4 > bytes.len() {
        return Err(FrameError::Overflow("text_advances count"));
    }
    let n = rd_u32(bytes, off);
    off += 4;
    if n > MAX_TEXT_ADV_RUNS {
        return Err(FrameError::TextAdvancesTooMany {
            count: n,
            max: MAX_TEXT_ADV_RUNS,
        });
    }
    let mut table: Vec<Option<Vec<f32>>> = vec![None; n_runs];
    for _ in 0..n {
        if off + 8 > bytes.len() {
            return Err(FrameError::Overflow("text_advances entry"));
        }
        let run_index = rd_u32(bytes, off);
        off += 4;
        let count = rd_u32(bytes, off);
        off += 4;
        if run_index as usize >= n_runs {
            return Err(FrameError::TextAdvancesOutOfRange {
                run: run_index,
                runs: n_runs as u32,
            });
        }
        if count > MAX_TEXT_ADV_PER_RUN {
            return Err(FrameError::TextAdvancesTooMany {
                count,
                max: MAX_TEXT_ADV_PER_RUN,
            });
        }
        let len = count as usize;
        let data_end = off
            .checked_add(len * 4)
            .ok_or(FrameError::Overflow("text_advances data"))?;
        if data_end > bytes.len() {
            return Err(FrameError::Overflow("text_advances data"));
        }
        let mut values = Vec::with_capacity(len);
        for _ in 0..len {
            values.push(rd_f32(bytes, off));
            off += 4;
        }
        table[run_index as usize] = Some(values);
    }
    Ok((table, off))
}
