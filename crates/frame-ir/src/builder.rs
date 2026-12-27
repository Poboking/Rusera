//! 帧构建器（编码侧）：连续字节缓冲写入，v4/v5 公共 API 的编码实现。
//!
//! `FrameBuilder` 的公共路径仍由 crate 根 `pub use builder::FrameBuilder` 保持。

use super::*;

/// 帧构建器（编码侧）。一次构建 = 一块连续字节缓冲。
///
/// [`Self::new`] 写 **v4**（历史 golden / 迁移基线逐字节不变），[`Self::new_v5`] 写
/// **v5**（144 B 头 + 尾部脏段）。v1/v2/v3 已无写入口；文本段与 `TextRun.clip` 是
/// v4/v5 的一等公民。
#[derive(Default)]
pub struct FrameBuilder {
    header: Option<Header>,
    layout: Layout,
    uploads: Vec<UploadMeta>,
    upload_data: Vec<u8>,
    quads: Vec<QuadInst>,
    rects: Vec<RectInst>,
    gradients: Vec<GradientStop>,
    specs: Vec<GlyphSpec>,
    cmds: Vec<Cmd>,
    // —— v4 文本四段 ——
    text_styles: Vec<TextStyle>,
    text_runs: Vec<TextRun>,
    text_strings: Vec<u8>,
    rubies: Vec<Ruby>,
    // —— v5 脏段（仅 Layout::V5 写出）——
    dirty_rects: Vec<DirtyRect>,
    // —— bit0 颜色矩阵块（CAP-70M）——
    /// 已去重的颜色矩阵表（位模式全等即同一条）。
    color_matrices: Vec<[f32; COLOR_MATRIX_FLOATS]>,
    /// 与 quad 段一一对应的矩阵下标；[MATRIX_INDEX_NONE] = 该 quad 无矩阵。
    quad_matrix: Vec<u32>,
    // —— bit1 可选尾段：逐格目标前进宽（按 text_runs 下标关联；空 = 不写尾段、flags bit1=0）——
    text_advances: Vec<(u32, Vec<f32>)>,
}

impl FrameBuilder {
    /// 构建一帧 **v4**（字节与历史 golden 完全一致）。
    pub fn new(canvas_w: u32, canvas_h: u32) -> Self {
        Self {
            header: Some(Header::new(canvas_w, canvas_h)),
            layout: Layout::V4,
            ..Default::default()
        }
    }

    /// 构建一帧 **v5**（144 B 头 + 尾部 `DirtyRect[n_dirty]` 脏段）。
    ///
    /// 不追加任何脏矩形时，v5 帧 = v4 字节 + 16 B 全零尾头（`n_dirty=0, dirty_flags=0,
    /// reserved4=0`）且 version 字 = 5，语义与 v4 一致。
    pub fn new_v5(canvas_w: u32, canvas_h: u32) -> Self {
        Self {
            header: Some(Header::new(canvas_w, canvas_h)),
            layout: Layout::V5,
            ..Default::default()
        }
    }

    pub fn layout(&self) -> Layout {
        self.layout
    }

    /// 追加一条文本样式（§17.3，64 B）。
    pub fn text_style(&mut self, style: TextStyle) -> &mut Self {
        assert!(self.layout.has_text(), "文本段只在 FrameIR v4/v5 帧有效");
        self.text_styles.push(style);
        self
    }

    /// 追加一条文本 run（v4，60 B，尾部带 `clip`）。`str_off/len` 由 [`Self::push_text`] 分配。
    ///
    /// §17.6 z 序交错：同步往命令流追加一条 `CMD_OP_TEXT`，`index` = 本 run 在 `text_runs`
    /// 段内的下标；渲染侧按命令流画笔序在该位置发射本 run 的字形实例。
    pub fn text_run(&mut self, run: TextRun) -> &mut Self {
        assert!(self.layout.has_text(), "文本段只在 FrameIR v4/v5 帧有效");
        let index = self.text_runs.len() as u32;
        self.text_runs.push(run);
        self.draw_cmd(cmd_op::TEXT, index);
        self
    }

    /// 把一段 UTF-8 文本追加进字符串池，返回 `(str_off, str_len)`（§17.5，无结尾 0）。
    pub fn push_text(&mut self, text: &str) -> (u32, u32) {
        assert!(self.layout.has_text(), "文本段只在 FrameIR v4/v5 帧有效");
        let off = self.text_strings.len() as u32;
        let len = text.len() as u32;
        self.text_strings.extend_from_slice(text.as_bytes());
        (off, len)
    }

    /// 追加一条注音（§17.5，24 B）。
    pub fn ruby(&mut self, ruby: Ruby) -> &mut Self {
        assert!(self.layout.has_text(), "文本段只在 FrameIR v4/v5 帧有效");
        self.rubies.push(ruby);
        self
    }

    pub fn text_style_count(&self) -> usize {
        self.text_styles.len()
    }

    pub fn text_run_count(&self) -> usize {
        self.text_runs.len()
    }

    pub fn ruby_count(&self) -> usize {
        self.rubies.len()
    }

    /// 登记一条文本 run 的逐格目标前进宽（物理 px，码点序与该 run 文本一致）。
    ///
    /// 空切片等价未登记；只有非空登记时编码器才置头部 `flags` bit1 并追加自描述尾段。
    /// `run_index` 必须是 [`Self::text_run`] 已登记的下标（调用方保证）。
    pub fn text_advances(&mut self, run_index: u32, advances: &[f32]) -> &mut Self {
        if !advances.is_empty() {
            self.text_advances.push((run_index, advances.to_vec()));
        }
        self
    }

    /// bit1 尾段占位字节数。块起点对齐到 4 B（前端 0..3 个 0x00 pad），再是 `u32 n` + 条目体；
    /// pad 取决于尾段之前的总长度 `base`（与 encode 时 `out.len()` 对齐口径一致）。
    fn text_advances_bytes(&self, base: usize) -> usize {
        if self.text_advances.is_empty() {
            return 0;
        }
        let body = 4 + self
            .text_advances
            .iter()
            .map(|(_, v)| 8 + v.len() * 4)
            .sum::<usize>();
        let pad = (4 - base % 4) % 4;
        pad + body
    }

    pub fn header_mut(&mut self) -> &mut Header {
        self.header.as_mut().expect("header initialized in new()")
    }

    /// 内容矩形（逻辑画布坐标）：逻辑 → 设备映射的起点。v2 缺省 = 整画布。
    pub fn viewport(&mut self, x: f32, y: f32, w: f32, h: f32) -> &mut Self {
        let head = self.header_mut();
        head.viewport_x = x;
        head.viewport_y = y;
        head.viewport_w = w;
        head.viewport_h = h;
        self
    }

    /// 逻辑 → 设备像素缩放（DPR 档 = (dpr, dpr)）。v2 缺省 = 1。
    pub fn content_scale(&mut self, sx: f32, sy: f32) -> &mut Self {
        let head = self.header_mut();
        head.content_scale_x = sx;
        head.content_scale_y = sy;
        self
    }

    pub fn generation(&mut self, generation: u64) -> &mut Self {
        self.header_mut().generation = generation;
        self
    }

    pub fn screen_key(&mut self, key: u64) -> &mut Self {
        self.header_mut().screen_key = key;
        self
    }

    pub fn background(&mut self, argb: u32) -> &mut Self {
        self.header_mut().bg_color = argb;
        self
    }

    pub fn camera(&mut self, l: f32, t: f32, r: f32, b: f32) -> &mut Self {
        let h = self.header_mut();
        h.cam_l = l;
        h.cam_t = t;
        h.cam_r = r;
        h.cam_b = b;
        self
    }

    /// 上传一张 RGBA8 直通 alpha 图集块（行主序，`w*h*4` 字节）。
    pub fn upload_rgba8(&mut self, id: u64, w: u16, h: u16, pixels: &[u8]) -> &mut Self {
        self.upload(id, w, h, AtlasFormat::Rgba8, pixels)
    }

    /// 上传一张 R8 覆盖度图集块（`w*h` 字节）。
    pub fn upload_r8(&mut self, id: u64, w: u16, h: u16, pixels: &[u8]) -> &mut Self {
        self.upload(id, w, h, AtlasFormat::R8, pixels)
    }

    /// 上传一张 MSDF 图集块（RGBA，`w*h*4` 字节；RGB = 三组边距离，A 忽略）。
    ///
    /// 与 [Self::upload_rgba8] 字节布局相同、**语义不同**：渲染核心据此选 `mode::MSDF`
    /// 解码（三通道中值 + 屏幕空间导数阈值），同一块可服务任意字号。
    pub fn upload_msdf(&mut self, id: u64, w: u16, h: u16, pixels: &[u8]) -> &mut Self {
        self.upload(id, w, h, AtlasFormat::Msdf, pixels)
    }

    fn upload(&mut self, id: u64, w: u16, h: u16, format: AtlasFormat, pixels: &[u8]) -> &mut Self {
        self.upload_flagged(id, w, h, format, 0, pixels)
    }

    /// 上传一张 **独立纹理**（RGBA8，直通 alpha，不进图集）。同 id 重传 = 覆盖。
    ///
    /// 用于 `PRINT_IMG` / 立绘 / CBG 这类按资源名键控、尺寸不受图集管理的图；
    /// 帧内后续四边形用 [quad_flags::TEX_STANDALONE] 引用它。
    pub fn upload_persistent_rgba8(&mut self, id: u64, w: u16, h: u16, pixels: &[u8]) -> &mut Self {
        self.upload_flagged(
            id,
            w,
            h,
            AtlasFormat::Rgba8,
            upload_flags::PERSISTENT,
            pixels,
        )
    }

    /// 只**触摸**一张已在显存里的独立纹理（LRU 刷新，零字节）。
    ///
    /// 编码侧每帧对「本帧要画、但字节没变」的图调它一次 —— 不触摸的纹理在预算
    /// 紧张时会被渲染核心按 LRU 淘汰，下次用又要重传解码后的整张位图。
    pub fn touch_texture(&mut self, id: u64) -> &mut Self {
        self.uploads.push(UploadMeta {
            id,
            w: 0,
            h: 0,
            format: AtlasFormat::Rgba8,
            flags: upload_flags::PERSISTENT,
            data_off: self.upload_data.len() as u32,
            data_len: 0,
        });
        self
    }

    fn upload_flagged(
        &mut self,
        id: u64,
        w: u16,
        h: u16,
        format: AtlasFormat,
        flags: u8,
        pixels: &[u8],
    ) -> &mut Self {
        assert_eq!(
            pixels.len(),
            usize::from(w) * usize::from(h) * format.bpp(),
            "上传像素长度与 w*h*bpp 不符"
        );
        let off = self.upload_data.len();
        self.upload_data.extend_from_slice(pixels);
        while !self.upload_data.len().is_multiple_of(4) {
            self.upload_data.push(0);
        }
        self.uploads.push(UploadMeta {
            id,
            w,
            h,
            format,
            flags,
            data_off: off as u32,
            data_len: pixels.len() as u32,
        });
        self
    }

    pub fn quad(&mut self, q: QuadInst) -> &mut Self {
        self.quad_matrix(q, MATRIX_INDEX_NONE)
    }

    /// 追加一条带颜色矩阵的 quad；`matrix_index` 来自 [`Self::add_color_matrix`]，
    /// 传 [`MATRIX_INDEX_NONE`] 与 [`Self::quad`] 等价（普通 alpha 路径）。
    pub fn quad_matrix(&mut self, q: QuadInst, matrix_index: u32) -> &mut Self {
        let index = self.quads.len() as u32;
        self.quads.push(q);
        self.quad_matrix.push(matrix_index);
        self.draw_cmd(cmd_op::QUAD, index);
        self
    }

    /// 登记一条颜色矩阵（20 个 `f32`，4 行 × 5 列行优先），返回表内下标；
    /// 位模式完全相同的矩阵按首次出现顺序去重。
    ///
    /// 恒等矩阵 / null / 长度非 20 的过滤由生产侧完成（CAP-70M 编码口径）；本方法只做
    /// 去重与上限 fail-closed。
    pub fn add_color_matrix(&mut self, m: &[f32]) -> Result<u32, FrameError> {
        if m.len() != COLOR_MATRIX_FLOATS {
            return Err(FrameError::ColorMatrixLen {
                got: m.len(),
                expect: COLOR_MATRIX_FLOATS,
            });
        }
        for (i, existing) in self.color_matrices.iter().enumerate() {
            if existing
                .iter()
                .zip(m.iter())
                .all(|(a, b)| a.to_bits() == b.to_bits())
            {
                return Ok(i as u32);
            }
        }
        if self.color_matrices.len() as u32 >= MAX_COLOR_MATRICES {
            return Err(FrameError::ColorMatrixTooMany {
                // 与 DirtyTooMany 同口径：count 报「请求的条数」（现有 + 这一条），不是现有条数。
                count: self.color_matrices.len() as u32 + 1,
                max: MAX_COLOR_MATRICES,
            });
        }
        let mut row = [0f32; COLOR_MATRIX_FLOATS];
        row.copy_from_slice(m);
        self.color_matrices.push(row);
        Ok((self.color_matrices.len() - 1) as u32)
    }

    pub fn rect(&mut self, r: RectInst) -> &mut Self {
        let index = self.rects.len() as u32;
        self.rects.push(r);
        self.draw_cmd(cmd_op::RECT, index);
        self
    }

    fn draw_cmd(&mut self, op: u8, index: u32) {
        if self.layout.has_cmds() {
            self.cmds.push(Cmd::draw(op, index));
        }
    }

    /// 开一个组：直到对应 [`Self::end_layer`] 的实例都乘上 `opacity/255`，
    /// `flags` 带 [`group_flags::ADDITIVE`] 时整组按加色叠加（片元输出 alpha = 0）。
    ///
    /// 组是**命令流概念**，不进实例缓冲 —— 所以「整组加光」不需要改每一行 quad。
    pub fn begin_layer(&mut self, opacity: u8, flags: u8) -> &mut Self {
        self.begin_layer_id(opacity, flags, 0)
    }

    /// 同上，附带组 id（诊断/嵌套回显）。
    pub fn begin_layer_id(&mut self, opacity: u8, flags: u8, group_id: u32) -> &mut Self {
        assert!(
            self.layout.has_cmds(),
            "FrameIR v1 没有命令流：组只能出现在 v2 帧"
        );
        self.cmds.push(Cmd::push_group(flags, opacity, group_id));
        self
    }

    /// 关一个组。
    pub fn end_layer(&mut self) -> &mut Self {
        assert!(
            self.layout.has_cmds(),
            "FrameIR v1 没有命令流：组只能出现在 v2 帧"
        );
        self.cmds.push(Cmd::pop_group());
        self
    }

    pub fn cmd_count(&self) -> usize {
        self.cmds.len()
    }

    pub fn gradient(&mut self, s: GradientStop) -> &mut Self {
        self.gradients.push(s);
        self
    }

    /// 登记一条「渲染核心自建字形」规格（SDF 源）。同 id 重复登记由消费侧去重。
    pub fn spec(&mut self, s: GlyphSpec) -> &mut Self {
        self.specs.push(s);
        self
    }

    pub fn spec_count(&self) -> usize {
        self.specs.len()
    }

    pub fn upload_count(&self) -> usize {
        self.uploads.len()
    }

    /// 追加一条脏矩形（v5 专用）。协议层不合并、不排序，按调用顺序写出。
    ///
    /// 调用方须保证它与某条 [`upload_flags::DIRTY`] 上传 1:1 配对且坐标/尺寸合法；
    /// 非法配对由解码侧 [`Frame::validate_dirty`] 整帧拒绝。
    pub fn dirty_rect(&mut self, r: DirtyRect) -> &mut Self {
        assert!(
            self.layout.has_dirty(),
            "脏段只在 FrameIR v5 帧有效（用 FrameBuilder::new_v5）"
        );
        self.dirty_rects.push(r);
        self
    }

    /// 追加一次**脏矩形 RGBA8 补丁上传**（v5）：像素按 `w*4` 字节/行紧密排放，
    /// `UploadMeta.w/h` 记目标纹理全尺寸 `tex_w/tex_h`，`data_len = w*h*4`。
    ///
    /// 返回本帧的 `upload_index`（供解码侧 1:1 校验）；同帧同 id 多条补丁按调用顺序
    /// 依次应用（后者覆盖前者）。
    #[allow(clippy::too_many_arguments)]
    pub fn upload_dirty_rgba8(
        &mut self,
        id: u64,
        tex_w: u16,
        tex_h: u16,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        pixels: &[u8],
    ) -> u32 {
        assert!(
            self.layout.has_dirty(),
            "脏段只在 FrameIR v5 帧有效（用 FrameBuilder::new_v5）"
        );
        assert_eq!(
            pixels.len(),
            usize::from(w) * usize::from(h) * 4,
            "脏段像素长度必须为 dirty_w*dirty_h*4"
        );
        let upload_index = self.uploads.len() as u32;
        let off = self.upload_data.len();
        self.upload_data.extend_from_slice(pixels);
        while !self.upload_data.len().is_multiple_of(4) {
            self.upload_data.push(0);
        }
        self.uploads.push(UploadMeta {
            id,
            w: tex_w,
            h: tex_h,
            format: AtlasFormat::Rgba8,
            flags: upload_flags::PERSISTENT | upload_flags::DIRTY,
            data_off: off as u32,
            data_len: pixels.len() as u32,
        });
        self.dirty_rects
            .push(DirtyRect::new(upload_index, x, y, w, h));
        upload_index
    }

    pub fn dirty_rect_count(&self) -> usize {
        self.dirty_rects.len()
    }

    pub fn total_size(&self) -> usize {
        let l = self.layout;
        let pre = l.header_size()
            + self.uploads.len() * UPLOAD_META_SIZE
            + self.upload_data.len()
            + self.quads.len() * l.quad_size()
            + self.rects.len() * l.rect_size()
            + self.gradients.len() * GRADIENT_STOP_SIZE
            + self.specs.len() * GLYPH_SPEC_SIZE
            + self.cmds.len() * CMD_SIZE
            + self.text_styles.len() * TEXT_STYLE_SIZE
            + self.text_runs.len() * TEXT_RUN_SIZE
            + self.text_strings.len()
            + self.rubies.len() * RUBY_SIZE
            + if l.has_dirty() {
                self.dirty_rects.len() * DIRTY_RECT_SIZE
            } else {
                0
            };
        let after_matrix = pre + self.matrix_block_size(pre);
        after_matrix + self.text_advances_bytes(after_matrix)
    }

    /// bit0 颜色矩阵块字节数（无矩阵 = 0；含 0..3 字节对齐填充 + 计数 + 矩阵表 + quad 下标侧表）。
    /// `pre` = 块之前既有段的总字节数，用于把 `n_color_matrices` 起点对齐到 4 字节。
    fn matrix_block_size(&self, pre: usize) -> usize {
        if self.color_matrices.is_empty() {
            return 0;
        }
        let pad = (4 - pre % 4) % 4;
        pad + 4 + self.color_matrices.len() * COLOR_MATRIX_SIZE + self.quads.len() * 4
    }

    /// 仅取编码字节（与 `encode_indexed().0` 逐字节相同）。
    pub fn encode(&self) -> Vec<u8> {
        self.encode_indexed().0
    }

    /// 编码并同时捕获 [`FrameMeta`]（段范围/最终头/advances）：宿主与合成器把字节和
    /// 元数据一起持有即可经 [`FrameMeta::view`] 零解析借用为 [`Frame`]，省掉
    /// encode→decode 往返扫描（L13-P4-7）。字节与 `encode()` 完全一致。
    pub fn encode_indexed(&self) -> (Vec<u8>, FrameMeta) {
        let l = self.layout;
        assert!(
            matches!(l, Layout::V4 | Layout::V5),
            "FrameBuilder 只写 v4 / v5"
        );
        if !l.has_dirty() {
            assert!(self.dirty_rects.is_empty(), "脏段只在 FrameIR v5 帧有效");
        }
        let mut h = self.header.expect("FrameBuilder::new");
        h.version = match l {
            Layout::V4 => VERSION_V4,
            Layout::V5 => VERSION,
        };
        h.n_uploads = self.uploads.len() as u32;
        h.n_glyphs = 0;
        h.n_quads = self.quads.len() as u32;
        h.n_rects = self.rects.len() as u32;
        h.n_gradients = self.gradients.len() as u32;
        h.upload_bytes = self.upload_data.len() as u32;
        h.n_specs = self.specs.len() as u32;
        h.n_fonts = 0;
        h.n_cmds = self.cmds.len() as u32;
        h.reserved0 = self.text_runs.len() as u32;
        h.reserved1 = self.text_styles.len() as u32;
        h.reserved2 = self.text_strings.len() as u32;
        h.reserved3 = self.rubies.len() as u32;
        h.n_dirty = if l.has_dirty() {
            self.dirty_rects.len() as u32
        } else {
            0
        };
        h.dirty_flags = 0;
        h.reserved4 = 0;
        let has_matrices = !self.color_matrices.is_empty();
        h.flags = 0;
        if has_matrices {
            h.flags |= MATRIX_FLAG_BIT;
        }
        if !self.text_advances.is_empty() {
            h.flags |= HEADER_FLAG_TEXT_ADVANCES;
        }
        debug_assert_eq!(
            self.group_depth(),
            0,
            "命令流的组必须闭合（begin_layer 与 end_layer 成对）"
        );

        let mut out = Vec::with_capacity(self.total_size());
        put_u32(&mut out, MAGIC);
        put_u16(&mut out, h.version);
        put_u16(&mut out, h.flags);
        put_u64(&mut out, h.generation);
        put_u64(&mut out, h.screen_key);
        put_u32(&mut out, h.canvas_w);
        put_u32(&mut out, h.canvas_h);
        put_u32(&mut out, h.bg_color);
        put_f32(&mut out, h.cam_l);
        put_f32(&mut out, h.cam_t);
        put_f32(&mut out, h.cam_r);
        put_f32(&mut out, h.cam_b);
        put_u32(&mut out, h.n_uploads);
        put_u32(&mut out, h.n_glyphs);
        put_u32(&mut out, h.n_quads);
        put_u32(&mut out, h.n_rects);
        put_u32(&mut out, h.n_gradients);
        put_u32(&mut out, h.upload_bytes);
        put_u32(&mut out, h.n_specs);
        put_u32(&mut out, h.n_fonts);
        put_u32(&mut out, h.reserved0);
        put_u32(&mut out, h.reserved1);
        put_u32(&mut out, h.reserved2);
        if l.has_cmds() {
            put_f32(&mut out, h.viewport_x);
            put_f32(&mut out, h.viewport_y);
            put_f32(&mut out, h.viewport_w);
            put_f32(&mut out, h.viewport_h);
            put_f32(&mut out, h.content_scale_x);
            put_f32(&mut out, h.content_scale_y);
            put_u32(&mut out, h.n_cmds);
            put_u32(&mut out, h.reserved3);
        }
        if l.has_dirty() {
            put_u32(&mut out, h.n_dirty);
            put_u32(&mut out, h.dirty_flags);
            put_u64(&mut out, h.reserved4);
        }
        debug_assert_eq!(out.len(), l.header_size());
        let header_end = out.len();
        debug_assert_eq!(header_end, l.header_size());

        let uploads_start = out.len();
        for u in &self.uploads {
            u.encode(&mut out);
        }
        let uploads = uploads_start..out.len();
        let upload_data_start = out.len();
        out.extend_from_slice(&self.upload_data);
        let upload_data = upload_data_start..out.len();
        // v4 没有 glyphs 段：字形实例不进帧。
        let quads_start = out.len();
        for q in &self.quads {
            q.encode(&mut out, l);
        }
        let quads = quads_start..out.len();
        let rects_start = out.len();
        for r in &self.rects {
            r.encode(&mut out, l);
        }
        let rects = rects_start..out.len();
        let gradients_start = out.len();
        for s in &self.gradients {
            s.encode(&mut out);
        }
        let gradients = gradients_start..out.len();
        let specs_start = out.len();
        for s in &self.specs {
            s.encode(&mut out);
        }
        let specs = specs_start..out.len();
        let cmds_start = out.len();
        if l.has_cmds() {
            for c in &self.cmds {
                c.encode(&mut out);
            }
        }
        let cmds = cmds_start..out.len();
        // §17.2 段序尾部四段：text_styles → text_runs → text_strings → ruby。
        // 计数为 0 时各段零字节；text_strings 是裸 UTF-8 流，不做 4 字节对齐填充。
        let text_styles_start = out.len();
        if l.has_text() {
            for s in &self.text_styles {
                s.encode(&mut out);
            }
        }
        let text_styles = text_styles_start..out.len();
        let text_runs_start = out.len();
        if l.has_text() {
            for r in &self.text_runs {
                r.encode(&mut out);
            }
        }
        let text_runs = text_runs_start..out.len();
        let text_strings_start = out.len();
        if l.has_text() {
            out.extend_from_slice(&self.text_strings);
        }
        let text_strings = text_strings_start..out.len();
        let rubies_start = out.len();
        if l.has_text() {
            for r in &self.rubies {
                r.encode(&mut out);
            }
        }
        let rubies = rubies_start..out.len();
        // v5 脏段：追加在全部 v4 段（含文本四段）之后，16 B/条。
        let dirty_start = out.len();
        if l.has_dirty() {
            for r in &self.dirty_rects {
                r.encode(&mut out);
            }
        }
        let dirty_rects = dirty_start..out.len();
        // bit0 颜色矩阵扩展块：紧跟既有段之后，位于 bit1 之前。
        let mut color_matrices = 0..0;
        let mut quad_matrix_indices = 0..0;
        if has_matrices {
            let pad = (4 - out.len() % 4) % 4;
            out.extend(std::iter::repeat(0u8).take(pad));
            put_u32(&mut out, self.color_matrices.len() as u32);
            let matrices_start = out.len();
            for m in &self.color_matrices {
                for v in m {
                    put_f32(&mut out, *v);
                }
            }
            color_matrices = matrices_start..out.len();
            let indices_start = out.len();
            for idx in &self.quad_matrix {
                put_u32(&mut out, *idx);
            }
            quad_matrix_indices = indices_start..out.len();
        }
        // bit1 文本 advances 可选尾段：bit0 块之后；自描述、4 B 对齐。
        // 布局：0..3 个 0x00 对齐 pad → u32 n → 条目 [u32 run_index, u32 count, count×f32]。
        if !self.text_advances.is_empty() {
            let pad = (4 - out.len() % 4) % 4;
            out.extend(std::iter::repeat(0u8).take(pad));
            put_u32(&mut out, self.text_advances.len() as u32);
            for (run_index, advances) in &self.text_advances {
                put_u32(&mut out, *run_index);
                put_u32(&mut out, advances.len() as u32);
                for v in advances {
                    put_f32(&mut out, *v);
                }
            }
        }
        debug_assert_eq!(out.len(), self.total_size());
        // advances 表直接由构建器登记表生成（与解码器逐 run 映射同形）；present 从不登记
        // advances，此时为空 Vec（零分配）。
        let text_advances: Vec<Option<Vec<f32>>> = if self.text_advances.is_empty() {
            Vec::new()
        } else {
            let mut table = vec![None; self.text_runs.len()];
            for (run_index, advances) in &self.text_advances {
                if let Some(slot) = table.get_mut(*run_index as usize) {
                    *slot = Some(advances.clone());
                }
            }
            table
        };
        let meta = FrameMeta {
            header: h,
            layout: l,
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
            text_advances,
        };
        (out, meta)
    }

    /// 命令流里未闭合的组层数（0 = 合法）。
    fn group_depth(&self) -> u32 {
        let mut depth: u32 = 0;
        for c in &self.cmds {
            match c.op {
                cmd_op::PUSH_GROUP => depth += 1,
                cmd_op::POP_GROUP => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        depth
    }
}
