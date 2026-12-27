//! `DisplaySnapshot` → FrameIR 帧字节的合成器（呈现适配层，不依赖 wgpu）。
//!
//! 口径：
//! - 只消费 [`DisplaySnapshot`](crate::DisplaySnapshot)，不接触内核类型；
//! - 文本 = 可视行按 [`resolve_line_spans`] 切段：每个样式段一个 `TextRun`
//!   （`flags = 0` 即不重折行，见 `frame-ir` 的 `TextRun` 文档与 `canvas::text_draw`
//!   对 `WRAP` 位的解释）；无样式行是一个整行 run（与旧口径逐字节一致：base
//!   样式仍在 id 0，空行也发一个空串 run）；
//! - 行背景 / 样式段背景 / 光标 = `RectInst::solid`（经 `color::resolve` 保留显式 alpha，
//!   旧 24 位 RGB 补 0xFF；present 不 blend，alpha 原样进 FrameIR，由 canvas 混合）；
//! - 图形缓冲 `gfx` = 每条可见且 `blob` 可解析的缓冲一次
//!   `upload_persistent_rgba8` + 一个 `QuadInst`（`TEX_STANDALONE`）；
//! - 帧格式 = FrameIR v5（`FrameBuilder::new_v5`）；帧尾 dirty 段是「纹理上传
//!   dirty」语义（`DirtyRect.upload_index`，见 `frame-ir` 头注释），**不是屏幕
//!   像素脏矩形**，故本合成器不用它，另行在 [`ComposedFrame::dirty`] /
//!   [`ComposedFrame::dirty_regions`] 给出屏幕级脏矩形；
//! - 光标闪烁 / 动画时钟由外部 `now_ms` 驱动：`blink_on = now_ms / cursor_blink_ms
//!   % 2 == 0`（`cursor_blink_ms == 0` 恒亮），同一快照 + 同一 `now_ms` ⇒ 确定；
//! - `screen_key` / 画布尺寸 / 颜色 / 字号来自 [`ComposerConfig`]，同一配置 +
//!   同一快照 + 同一 `now_ms` ⇒ 逐字节确定的 FrameIR。

use frame_ir::{
    quad_flags, Clip, Frame, FrameBuilder, FrameMeta, QuadInst, RectInst, TextRun, TextStyle,
};

use crate::buttons::{button_rects, ButtonRect};
use crate::metrics::GlyphMetrics;
use crate::model::{
    color, gfx_format, style_kind, style_mask, BlobId, ConsoleButton, ConsoleView, DisplaySnapshot,
    GfxBufferRef, ScrollState, StyleRun, TextLine,
};
use std::collections::HashMap;
use std::sync::Arc;

/// 按下态按钮底色：半透明白（锚 `render/.../view/RunChrome.kt:33` `PRESSED_BACK`）。
const BUTTON_PRESSED_BACK: u32 = 0x66FF_FFFF;

/// 合成器配置。默认值 = 黑底白字、每行 28px、边距 8px、族名 `Saitamaar`
/// （与桌面既有 `BUNDLED_FONTS` 族名一致，见 `rusera-desktop/src/fonts.rs`）。
#[derive(Clone, Debug, PartialEq)]
pub struct ComposerConfig {
    pub canvas_width: u32,
    pub canvas_height: u32,
    pub margin_x: f32,
    pub margin_y: f32,
    pub font_family: String,
    pub font_size_px: f32,
    pub line_height_px: f32,
    pub weight: u16,
    pub color_argb: u32,
    pub background_argb: u32,
    pub screen_key: u64,
    /// 光标闪烁半周期（毫秒）；`0` = 恒亮不闪。
    pub cursor_blink_ms: u64,
    /// 光标竖条宽度（像素）。
    pub cursor_width_px: f32,
    /// 光标颜色（ARGB；`opaque` 后落笔）。
    pub cursor_color_argb: u32,
    /// 是否绘光标（桌面由焦点态决定；默认 `false` = 不出光标）。
    pub show_cursor: bool,
    /// 半角字符格宽（像素）；`0` = `font_size_px * 0.5`。
    pub half_cell_width_px: f32,
    /// 粗体字重（`style_mask::BOLD` 时）；默认 700。
    pub bold_weight: u16,
}

impl ComposerConfig {
    /// 以画布尺寸建默认配置。
    pub fn new(canvas_width: u32, canvas_height: u32) -> Self {
        ComposerConfig {
            canvas_width,
            canvas_height,
            margin_x: 8.0,
            margin_y: 8.0,
            font_family: "Saitamaar".to_string(),
            font_size_px: 24.0,
            line_height_px: 28.0,
            weight: 400,
            color_argb: 0xFFFF_FFFF,
            background_argb: 0xFF00_0000,
            screen_key: fnv1a64(b"rusera-console"),
            cursor_blink_ms: 500,
            cursor_width_px: 2.0,
            cursor_color_argb: 0xFFFF_FFFF,
            show_cursor: false,
            half_cell_width_px: 0.0,
            bold_weight: 700,
        }
    }

    /// 半角格宽（px）：显式 `half_cell_width_px > 0` 优先，否则取 `font_size_px * 0.5`。
    /// 合成器文本落格与按钮命中几何共用这一份（画在哪 = 点哪里）。
    pub(crate) fn half_px(&self) -> f32 {
        if self.half_cell_width_px > 0.0 {
            self.half_cell_width_px
        } else {
            self.font_size_px * 0.5
        }
    }

    /// 一个可视屏最多容纳多少行（按画布高度与行高算，0 = 一行也放不下）。
    pub fn visible_line_capacity(&self) -> usize {
        line_capacity(self.canvas_height, self.line_height_px, self.margin_y)
    }
}

/// 可视行容量唯一算式：`(画布高 - 2×边距) / 行高` 向下取整，非正输入返回 0。
/// 配置方法 [`ComposerConfig::visible_line_capacity`] 与合成器 `capacity_for`
/// （画布尺寸可被快照覆盖）都走这里。
fn line_capacity(canvas_height: u32, line_height_px: f32, margin_y: f32) -> usize {
    if line_height_px <= 0.0 || canvas_height == 0 {
        return 0;
    }
    let usable = canvas_height as f32 - 2.0 * margin_y;
    if usable <= 0.0 {
        0
    } else {
        (usable / line_height_px).floor().max(0.0) as usize
    }
}

/// 一行在画布上的逻辑盒（`line_index` 指向快照 `console.lines` 的下标）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineLayout {
    pub line_index: usize,
    pub rect: [f32; 4],
}

/// 行级脏矩形（逻辑坐标 [x, y, w, h]）：仅包含与上一次合成相比可见内容发生
/// 变化的屏上槽位。注意与 FrameIR v5 的 `DirtyRect`（纹理上传语义）区分。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DirtyLine {
    pub slot: usize,
    pub line_index: usize,
    pub rect: [f32; 4],
}

/// 非行级屏幕脏区的种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirtyKind {
    /// 可视行内容（文本/样式/行背景）变化；与 [`ComposedFrame::dirty`] 同一批槽位。
    Line,
    /// 光标移动/显隐（旧位置与新位置各一条）。
    Cursor,
    /// 整屏背景/默认色变化（保留）。
    Background,
    /// 图形缓冲新增/移除/换内容（`id` 维度）。
    Gfx,
}

/// 屏幕级脏矩形（逻辑坐标 [x, y, w, h]），与 [`DirtyLine`] 互补：行级槽位放
/// `dirty`，光标/图形这类非行矩形放这里。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DirtyRegion {
    pub rect: [f32; 4],
    pub kind: DirtyKind,
}

/// 合成结果。
#[derive(Clone, Debug)]
pub struct ComposedFrame {
    /// 快照代次（写入 FrameIR header 的 `generation`）。
    pub generation: u64,
    /// 帧字节（FrameIR v5）：可直接 `frame_ir::Frame::decode` → `Canvas::submit`。
    pub bytes: Vec<u8>,
    /// 编码时同步捕获的段范围/最终头（与 `bytes` 同源成对）；[`Self::frame`] 据此
    /// 零解析借用为 `Frame`，省掉桌面呈现端的 encode→decode 往返。
    frame_meta: FrameMeta,
    /// 本帧逐行布局（从上到下的槽位顺序）。
    pub lines: Vec<LineLayout>,
    /// 相对上次合成的行级脏矩形。
    pub dirty: Vec<DirtyLine>,
    /// 合成时的滚动首行下标（可视区第一个槽位对应的快照行号）。
    pub scroll_top: usize,
    /// 本帧 TextRun 数（≥ 可视行槽位数；有样式行按段拆分）。
    pub text_runs: usize,
    /// 本帧合成时用的时钟（毫秒）。
    pub now_ms: u64,
    /// 本帧是否画了光标。
    pub cursor_visible: bool,
    /// 本帧 `RectInst` 数（行背景 + 段背景 + 光标）。
    pub rects: u32,
    /// 本帧 `QuadInst` 数（gfx 缓冲）。
    pub quads: u32,
    /// 本帧纹理上传数（gfx 缓冲的持久纹理上传）。
    pub uploads: u32,
    /// 本帧 TextStyle 表大小（≥1，id 0 = 基础样式）。
    pub style_count: u32,
    /// 光标/图形等非行级脏区。
    pub dirty_regions: Vec<DirtyRegion>,
    /// 本帧可见按钮的像素几何（与 [`button_rects`] 同源；宿主命中/后续高亮渲染复用）。
    pub button_rects: Vec<ButtonRect>,
}

impl ComposedFrame {
    /// 零拷贝借用已组装帧（不发 `Frame::decode`、不重扫段范围）：直接返回借用
    /// [`Self::bytes`] 的 `Frame<'_>`，供 `Canvas::submit` / `submit_and_wait` 消费。
    ///
    /// `bytes` 与本元数据由同一次编码成对产出；调用方勿单独改写公开的 `bytes`，
    /// 否则借用视图可能与字节不一致（需重新编码）。纯读消费可随取随用，零分配
    /// （present 不产出 advances 表时其 Vec 为空）。
    pub fn frame(&self) -> Frame<'_> {
        self.frame_meta.view(&self.bytes)
    }

    /// 编码时同步产出的只读结构元数据（最终头/布局/各段范围/advances）。
    pub fn frame_meta(&self) -> &FrameMeta {
        &self.frame_meta
    }

    /// 帧字节的 FNV-1a 64 内容哈希（对拍/缓存键用）。
    pub fn content_hash(&self) -> u64 {
        fnv1a64(&self.bytes)
    }

    /// 行级脏（文本/样式/行背景变化）。
    pub fn is_dirty(&self) -> bool {
        !self.dirty.is_empty()
    }

    /// 本帧是否有任何屏幕级可见变化（行级脏 ∪ 光标/图形脏区）。无变化帧可
    /// 跳过 present（见 [`GenerationTracker::plan`](crate::presenter::GenerationTracker::plan)）。
    pub fn needs_present(&self) -> bool {
        !self.dirty.is_empty() || !self.dirty_regions.is_empty()
    }
}

/// 图形缓冲像素来源：把 `blob` 句柄解析成 RGBA8 紧排字节（`w*h*4`，行主序）。
/// 宿主（桌面/Android 图形层）实现；未知句柄返回 `None`（该缓冲本帧不画）。
pub trait GfxBlobSource {
    fn rgba8(&self, blob: BlobId) -> Option<&[u8]>;
}

/// 一张已上传到渲染侧的 gfx 纹理身份（按 `id` 键控）：只有 `generation`/尺寸/格式
/// 全部相同的后续帧才可省掉全量转换与重传，改发零字节 [`FrameBuilder::touch_texture`]。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GfxResident {
    generation: u64,
    w: u32,
    h: u32,
    fmt: u8,
}

/// 单条图形缓冲：blob 可解析则上传持久纹理并发射一个独立纹理 quad。
///
/// 返回 `(是否上传纹理, 是否发射 quad)`；拒画 / 缺 blob / 长度不符时均为 `false`。
/// `resident` 记录本合成器已随某帧完整上传过的纹理身份：同 `id` 且
/// `generation`/`w`/`h`/`fmt` 全同 ⇒ **不转换像素、不携带字节**，只写一条
/// `touch_texture`（LRU 刷新）并照常发 quad；任一项变化才整幅重传。
/// 与 C# `GDRAWG`（`GraphicsImage.cs:522-534`）同口径：`srcRect` 选源子矩形、
/// `destRect(x, y, dw, dh)` 管落点与缩放。像素格式：RGBA8 直传；BGRA8 逐像素交换 R/B；
/// R8 灰度展开 `[v, v, v, 255]`。
fn emit_gfx_quad(
    g: &GfxBufferRef,
    b: &mut FrameBuilder,
    blobs: Option<&dyn GfxBlobSource>,
    resident: &mut HashMap<u64, GfxResident>,
    residency_enabled: bool,
) -> (bool, bool) {
    let mut uploaded = false;
    let mut drawn = false;
    if !g.visible || g.w == 0 || g.h == 0 {
        return (uploaded, drawn);
    }
    let Some(blob) = g.blob else {
        return (uploaded, drawn);
    };
    let Some(src) = blobs else {
        return (uploaded, drawn);
    };
    let Some(px) = src.rgba8(blob) else {
        return (uploaded, drawn);
    };
    let bpp = gfx_format::bytes_per_pixel(g.fmt);
    let need_src = (g.w as usize)
        .saturating_mul(g.h as usize)
        .saturating_mul(bpp);
    if px.len() != need_src {
        return (uploaded, drawn);
    }
    if g.w > u16::MAX as u32 || g.h > u16::MAX as u32 {
        return (uploaded, drawn);
    }
    if !matches!(
        g.fmt,
        gfx_format::RGBA8 | gfx_format::BGRA8 | gfx_format::R8
    ) {
        // 未知格式：不画（不猜格式）。
        return (uploaded, drawn);
    }
    // 源子矩形：全 0 = 整张；给了就必须落在缓冲内（不越界读像素）。
    let (sx, sy, sw, sh) = if g.src_rect == [0, 0, 0, 0] {
        (0u32, 0u32, g.w, g.h)
    } else {
        let [rx, ry, rw, rh] = g.src_rect;
        if rw == 0 || rh == 0 {
            return (uploaded, drawn);
        }
        let (Some(rx1), Some(ry1)) = (rx.checked_add(rw), ry.checked_add(rh)) else {
            return (uploaded, drawn);
        };
        if rx1 > g.w || ry1 > g.h {
            return (uploaded, drawn);
        }
        (rx, ry, rw, rh)
    };
    let tex_id = g.id as u64;
    let stamp = GfxResident {
        generation: g.generation,
        w: g.w,
        h: g.h,
        fmt: g.fmt,
    };
    if residency_enabled && resident.get(&tex_id) == Some(&stamp) {
        // 未换代：像素字节与渲染侧驻留副本等价，零字节触摸即可（不再转换/拷贝/重传整图）。
        b.touch_texture(tex_id);
    } else {
        // 线格式 → RGBA8（独立纹理存储恒 4 B/px，锚 `canvas/src/images.rs`）。
        let mut converted: Vec<u8>;
        let upload_px: &[u8] = match g.fmt {
            gfx_format::RGBA8 => px,
            gfx_format::BGRA8 => {
                converted = px.to_vec();
                for c in converted.chunks_exact_mut(4) {
                    c.swap(0, 2);
                }
                &converted
            }
            gfx_format::R8 => {
                converted = Vec::with_capacity(need_src * 4);
                for &v in px {
                    converted.extend_from_slice(&[v, v, v, 255]);
                }
                &converted
            }
            _ => return (uploaded, drawn),
        };
        let need_upload = (g.w as usize)
            .saturating_mul(g.h as usize)
            .saturating_mul(4);
        if upload_px.len() != need_upload {
            return (uploaded, drawn);
        }
        // 首次/换代/尺寸格式变化：整幅带字节上传（渲染侧同 id 重传 = 覆盖）。
        b.upload_persistent_rgba8(tex_id, g.w as u16, g.h as u16, upload_px);
        if residency_enabled {
            resident.insert(tex_id, stamp);
        } else {
            // 未启用 / 刚停用：不留任何「可能已驻留」的记忆，下一次仍整幅上传。
            resident.remove(&tex_id);
        }
        uploaded = true;
    }
    let tint = ((g.alpha as u32) << 24) | 0x00FF_FFFF;
    // 目标尺寸 0 = 原尺寸；负值不存在（u32）。
    let dw = if g.dw != 0 { g.dw } else { g.w };
    let dh = if g.dh != 0 { g.dh } else { g.h };
    let clip = if g.clip[2] > g.clip[0] && g.clip[3] > g.clip[1] {
        Clip::rect(
            g.clip[0] as f32,
            g.clip[1] as f32,
            g.clip[2] as f32,
            g.clip[3] as f32,
        )
    } else {
        Clip::NONE
    };
    b.quad(QuadInst {
        id: tex_id,
        dx: g.x as f32,
        dy: g.y as f32,
        dw: dw as f32,
        dh: dh as f32,
        u0: sx as f32 / g.w as f32,
        v0: sy as f32 / g.h as f32,
        u1: (sx + sw) as f32 / g.w as f32,
        v1: (sy + sh) as f32 / g.h as f32,
        color: tint,
        z: g.z,
        flags: quad_flags::TEX_STANDALONE,
        blend: g.blend,
        clip,
    });
    drawn = true;
    (uploaded, drawn)
}

/// 合成器统一口径（宿主只看这一口）。
pub trait Composer {
    /// 以快照自带时钟合成一帧。
    fn compose(&mut self, snapshot: &DisplaySnapshot) -> ComposedFrame;
    /// 以外部确定性时钟 `now_ms` 合成一帧（光标闪烁/动画驱动）。
    fn compose_at(&mut self, snapshot: &DisplaySnapshot, now_ms: u64) -> ComposedFrame;
    fn config(&self) -> &ComposerConfig;
    /// 清空上一帧记忆（下次合成整屏脏）。
    fn reset(&mut self);
}

/// 已解析的一段样式区间（UTF-16 下标 `[start, end)`）。
///
/// 字段是「该区间生效的值」：`fg`/`bg` 为 `color::UNSET` = 继承快照/配置默认
/// （`bg` 亦继承行背景）；`style_mask` 见 [`style_mask`]；`font_id == 0` = 基础字体。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedSpan {
    pub start: usize,
    pub end: usize,
    pub fg: u32,
    pub bg: u32,
    pub style_mask: u8,
    pub font_id: u32,
}

mod span_rule {
    //! [`resolve_line_spans`] 的规则文档（私有模块只为挂注释）：
    //!
    //! 1. 无效片段（`at >= units.len()`）丢弃；`len > 0` 的终点取
    //!    `min(at + len, units.len())`。
    //! 2. `len == 0`（尾部片段）的终点 = 下一个 run 的 `at`（同起点则为空段），
    //!    没有下一个 run 则到行尾。
    //! 3. 所有区间端点（0、行尾、各 run 的 `at` 与终点）切成原子区间；
    //!    每个原子区间取「按 `(at, 原序)` 排序后最后一个覆盖其起点的 run」。
    //! 4. `kind == EXPLICIT` 时四项全部绝对覆盖（`UNSET`/0 也清回默认）；否则
    //!    非 `UNSET`/0 的字段覆写，`UNSET`/0 沿用紧邻上一区间的生效值（仅当上一
    //!    原子区间也由 run 覆盖且在该处结束）；无活跃 run 或中间有空隙时回到默认。
    //!    `style_mask` 非 0（或旧单属性 `kind` 折算后非 0）时替换为新值，否则沿用。
    //! 5. 相邻且五项全同的区间合并；整行无样式时输出单个 `[0, len)` 默认段。
}

impl ResolvedSpan {
    fn same_style(&self, other: &ResolvedSpan) -> bool {
        self.fg == other.fg
            && self.bg == other.bg
            && self.style_mask == other.style_mask
            && self.font_id == other.font_id
    }
}

/// 一条焦点（选中）按钮在本行的列区间：UTF-16 code unit `[start, end)`；`color`
/// 为 `Some` = 按钮字色（`ButtonColor`），`None` = 继承所在行前景。
///
/// 锚：`KernelModels.kt:306-311`（`focusFore` = 焦点态字色，`StringStyle.ButtonColor`）、
/// `ConsoleButtonString.cs:319-320`（`isFocus = ButtonIsSelected`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FocusHit {
    start: usize,
    end: usize,
    color: Option<u32>,
}

/// 把一个样式段按焦点按钮区间切成子段；无重叠时整段返回。
///
/// 区间口径与 `StyleRun` 一致（UTF-16 code unit 列）；代理对不跨列切断（孤立代理项
/// 由 [`unit_prefix_widths`] 的 `decode_utf16` 兜底）。
fn split_span_by_focus(
    span: &ResolvedSpan,
    focus: &[FocusHit],
) -> Vec<(usize, usize, Option<u32>)> {
    let mut segs: Vec<(usize, usize, Option<u32>)> = vec![(span.start, span.end, None)];
    for f in focus {
        let a = f.start.max(span.start);
        let b = f.end.min(span.end);
        if b <= a {
            continue;
        }
        let mut next: Vec<(usize, usize, Option<u32>)> = Vec::new();
        for (s, e, o) in segs {
            if e <= a || s >= b {
                next.push((s, e, o));
                continue;
            }
            if s < a {
                next.push((s, a, o));
            }
            next.push((s.max(a), e.min(b), f.color));
            if e > b {
                next.push((b, e, o));
            }
        }
        segs = next;
    }
    segs
}

/// 旧单属性 `kind` 折算成 [`style_mask`] 位。
fn kind_bit(kind: u8) -> u8 {
    match kind {
        style_kind::BOLD => style_mask::BOLD,
        style_kind::ITALIC => style_mask::ITALIC,
        style_kind::UNDERLINE => style_mask::UNDERLINE,
        _ => 0,
    }
}

/// 把一行文本的 [`StyleRun`] 表解析成互不重叠、按位置升序的 [`ResolvedSpan`]
/// 列表（规则见 [`span_rule`]）。
pub fn resolve_line_spans(line: &TextLine) -> Vec<ResolvedSpan> {
    let n = line.units.len();
    if n == 0 {
        return Vec::new();
    }
    // (at, end, 原序, run)
    let mut runs: Vec<(usize, usize, usize, StyleRun)> = Vec::with_capacity(line.style_runs.len());
    for (ord, r) in line.style_runs.iter().enumerate() {
        let at = r.at as usize;
        if at >= n {
            continue;
        }
        let end = if r.len == 0 {
            n
        } else {
            at.saturating_add(r.len as usize).min(n)
        };
        runs.push((at, end, ord, *r));
    }
    runs.sort_by_key(|(at, _, ord, _)| (*at, *ord));
    // 尾段终点 = 下一个 run 的起点（同起点 → 空段）。
    for i in 0..runs.len() {
        if runs[i].3.len == 0 {
            let next_at = runs.get(i + 1).map(|r| r.0).unwrap_or(n);
            runs[i].1 = next_at.max(runs[i].0);
        }
    }
    let mut bounds: Vec<usize> = Vec::with_capacity(runs.len() * 2 + 2);
    bounds.push(0);
    bounds.push(n);
    for (at, end, _, _) in &runs {
        bounds.push(*at);
        bounds.push((*end).min(n));
    }
    bounds.sort_unstable();
    bounds.dedup();

    let mut out: Vec<ResolvedSpan> = Vec::new();
    let mut prev = (color::UNSET, color::UNSET, 0u8, 0u32);
    let mut prev_end = 0usize;
    let mut prev_had_run = false;
    for w in bounds.windows(2) {
        let (a, b) = (w[0], w[1]);
        if a >= b {
            continue;
        }
        let mut active: Option<&StyleRun> = None;
        for (at, end, _, run) in &runs {
            if *at <= a && a < *end {
                active = Some(run);
            }
        }
        let defaults = (color::UNSET, color::UNSET, 0u8, 0u32);
        let (mut fg, mut bg, mut mask, mut font_id) = match active {
            None => defaults,
            Some(r) if r.kind == style_kind::EXPLICIT => {
                // 显式快照覆盖全部属性：mask=0 / UNSET / font 0 都是真正的清空。
                (r.color, r.bg, r.style_mask, r.font_id)
            }
            Some(_) if prev_had_run && prev_end == a => prev,
            Some(_) => defaults,
        };
        if let Some(r) = active.filter(|r| r.kind != style_kind::EXPLICIT) {
            if r.color != color::UNSET {
                fg = r.color;
            }
            if r.bg != color::UNSET {
                bg = r.bg;
            }
            if r.font_id != 0 {
                font_id = r.font_id;
            }
            let m = r.style_mask | kind_bit(r.kind);
            if m != 0 {
                mask = m;
            }
        }
        prev = (fg, bg, mask, font_id);
        prev_end = b;
        prev_had_run = active.is_some();
        if let Some(last) = out.last_mut() {
            if last.end == a
                && last.same_style(&ResolvedSpan {
                    start: 0,
                    end: 0,
                    fg,
                    bg,
                    style_mask: mask,
                    font_id,
                })
            {
                last.end = b;
                continue;
            }
        }
        out.push(ResolvedSpan {
            start: a,
            end: b,
            fg,
            bg,
            style_mask: mask,
            font_id,
        });
    }
    out
}

/// 半角判定：**唯一真源是 [`rusera_vm_text::width::is_half_width`]**（`CellWidth.kt:852-862`）。
/// 本函数只是 `char` 适配层（转 `i32` 码点后原样委托），不再保留第二份区间表，
/// 保证 present 估算格宽、按钮命中与内核列宽在半角假名/控制符/未分配码点上永不漂移。
///
/// 锚：`rusera-vm-text/src/width.rs:21-29`。宽度口径：compose 阶段用「半角 = `half_px`、
/// 全角 = `full_px`」格宽估算（present 不加载字体、不依赖整形引擎，见 crate 分层约束）；
/// 真实字形 advance 经 [`ConsoleFrameComposer::set_glyph_metrics`] 注入宿主度量后，
/// `prefix_widths_for` 自动改走 `GlyphMetrics::prefix_widths`（canvas text_engine 整形），
/// 未注入时保持估算兜底；按钮/光标/段盒位置在无度量时存在估算误差，属预期降级。
pub fn is_halfwidth(cp: char) -> bool {
    rusera_vm_text::width::is_half_width(cp as i32)
}

/// 每个 UTF-16 边界处的累计像素宽（下标 0..=units.len()；孤立代理项按 1 个
/// 全角占位宽）。`prefix[i]` = 前 `i` 个 code unit 的估算宽。
pub fn unit_prefix_widths(units: &[u16], full_px: f32, half_px: f32) -> Vec<f32> {
    let mut out = vec![0.0f32; units.len() + 1];
    let mut i = 0usize;
    let mut acc = 0.0f32;
    for r in char::decode_utf16(units.iter().copied()) {
        let (cp, consumed) = match r {
            Ok(ch) => (ch, ch.len_utf16()),
            Err(_) => ('\u{FFFD}', 1),
        };
        acc += if is_halfwidth(cp) { half_px } else { full_px };
        let end = (i + consumed).min(units.len());
        for k in (i + 1)..=end {
            out[k] = acc;
        }
        i = end;
    }
    out
}

/// 样式表去重键：字体、字重、`TextStyle::flags`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StyleKey {
    font_id: u32,
    weight: u16,
    flags: u32,
}

fn style_flags(mask: u8) -> u32 {
    let mut f = 0u32;
    if mask & style_mask::ITALIC != 0 {
        f |= frame_ir::text_style_flags::ITALIC;
    }
    if mask & style_mask::UNDERLINE != 0 {
        f |= frame_ir::text_style_flags::UNDERLINE;
    }
    if mask & style_mask::STRIKE != 0 {
        f |= frame_ir::text_style_flags::STRIKETHROUGH;
    }
    f
}

fn style_from_key(cfg: &ComposerConfig, key: StyleKey) -> TextStyle {
    let mut style = TextStyle::default();
    style.font_id = key.font_id;
    style.size_q = (cfg.font_size_px * 16.0).round().clamp(0.0, 65535.0) as u16;
    style.weight = key.weight;
    style.line_height_q = (cfg.line_height_px * 16.0).round().clamp(0.0, 65535.0) as u16;
    style.flags = key.flags;
    style.align = 0;
    style.wrap = 0;
    style
}

fn style_id(
    b: &mut FrameBuilder,
    keys: &mut Vec<StyleKey>,
    cfg: &ComposerConfig,
    key: StyleKey,
) -> u32 {
    if let Some(i) = keys.iter().position(|k| *k == key) {
        return i as u32;
    }
    let id = keys.len() as u32;
    keys.push(key);
    b.text_style(style_from_key(cfg, key));
    id
}

/// 图形缓冲的可见变化键（不含 `blob` 像素内容；内容换代由 `generation` 体现）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GfxDrawKey {
    id: u32,
    fmt: u8,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    dw: u32,
    dh: u32,
    src_rect: [u32; 4],
    clip: [i32; 4],
    z: i16,
    blend: u8,
    visible: bool,
    generation: u64,
    blob: Option<BlobId>,
    alpha: u8,
}

/// 按钮影响帧内容的状态。文本行相同不代表按钮高亮相同：按下底色与焦点字色
/// 由这些字段驱动，脏跟踪必须显式纳入它们。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ButtonVisual {
    line: u32,
    start_col: u32,
    end_col: u32,
    color: u32,
    focused: bool,
    pressed: bool,
}

fn button_visual(b: &ConsoleButton) -> ButtonVisual {
    ButtonVisual {
        line: b.line,
        start_col: b.start_col,
        end_col: b.end_col,
        color: b.color,
        focused: b.focused,
        pressed: b.pressed,
    }
}

fn gfx_key(g: &GfxBufferRef) -> GfxDrawKey {
    GfxDrawKey {
        id: g.id,
        fmt: g.fmt,
        x: g.x,
        y: g.y,
        w: g.w,
        h: g.h,
        dw: g.dw,
        dh: g.dh,
        src_rect: g.src_rect,
        clip: g.clip,
        z: g.z,
        blend: g.blend,
        visible: g.visible,
        generation: g.generation,
        blob: g.blob,
        alpha: g.alpha,
    }
}

fn gfx_rect(k: &GfxDrawKey) -> [f32; 4] {
    // 落点矩形按目标尺寸（`dw`/`dh` = 0 时用缓冲原尺寸），与 quad 发射口径一致。
    let dw = if k.dw != 0 { k.dw } else { k.w };
    let dh = if k.dh != 0 { k.dh } else { k.h };
    [k.x as f32, k.y as f32, dw as f32, dh as f32]
}

/// 角色面板右栏的布局盒（逻辑像素）。
#[derive(Clone, Copy, Debug)]
struct PanelColumn {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

/// 一帧用于脏区对照的当前帧输出（只读借用；上帧记忆从 `&self` 读）。
struct DirtyFrame<'a> {
    visible: &'a [TextLine],
    layout: &'a [LineLayout],
    cursor_rect: Option<[f32; 4]>,
    gfx_keys: &'a [GfxDrawKey],
    button_visuals: &'a [ButtonVisual],
    defaults: (u32, u32),
    cw: u32,
    ch: u32,
}

/// 脏区对照顺带判出的「行外视觉状态是否变化」（供随后更新 prev_* 记忆）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DirtySignals {
    buttons_changed: bool,
    panels_changed: bool,
}

/// 内联图是否应画在本行文字之前（C# `ypos < 0` 抬到行上方的口径）。
///
/// 宿主把 `ypos` 投影成 `g.y = parent_line * line_height + ypos_px`（console 内容坐标），
/// 所以 `g.y < parent_line * line_height` 等价于 `ypos < 0`。无父行的独立图层恒为 false。
fn gfx_above_text(g: &GfxBufferRef, line_height_px: f32) -> bool {
    match g.parent_line {
        Some(line) => f64::from(g.y) < f64::from(line) * f64::from(line_height_px),
        None => false,
    }
}

/// 控制台帧合成器：持有上一帧的可视行快照 / 光标矩形 / 默认色 / 图形键，用于
/// 算脏矩形。
///
/// 单线程使用（呈现线程 / 泵所有者线程）；不要求 `Sync`。
#[derive(Clone, Debug)]
pub struct ConsoleFrameComposer {
    cfg: ComposerConfig,
    prev_visible: Option<Vec<TextLine>>,
    prev_scroll_top: usize,
    prev_cursor_rect: Option<[f32; 4]>,
    prev_defaults: Option<(u32, u32)>,
    prev_canvas: Option<(u32, u32)>,
    prev_gfx: Vec<GfxDrawKey>,
    frames: u64,
    /// 宿主注入的真实字形度量；`None` = 用半角/全角格宽估算（旧口径）。
    glyph_metrics: Option<Arc<dyn GlyphMetrics>>,
    /// W28-L6：角色面板结构化数据（专属右栏分区；空 = 不画面板）。
    chara_panels: Vec<crate::chara_panel::CharaPanelData>,
    /// 上帧按钮视觉态；变化时整屏标脏（按下/焦点态不体现在 TextLine 中）。
    prev_buttons: Option<Vec<ButtonVisual>>,
    /// 上帧面板数据；变化时右栏及整屏标脏。
    prev_panels: Option<Vec<crate::chara_panel::CharaPanelData>>,
    /// 已完整上传过像素的 gfx 纹理身份（id → generation/尺寸/格式）。
    /// 命中即零字节 `touch_texture`；`reset()` 或 `note_missing_textures` 使其失效。
    gfx_resident: HashMap<u64, GfxResident>,
    /// gfx 驻留快路径开关，**默认 `false`（fail-open：每帧整幅上传，永不会只 touch 缺图）**。
    /// 宿主接入渲染回执后才可 `set_gfx_residency_enabled(true)` 打开零字节触摸优化。
    gfx_residency_enabled: bool,
}

/// 单帧发射上下文：独占借用 builder/style 表/gfx 驻留表与计数，避免每行反复拆借。
struct FrameEmit<'a> {
    builder: &'a mut FrameBuilder,
    style_keys: &'a mut Vec<StyleKey>,
    blobs: Option<&'a dyn GfxBlobSource>,
    cfg: &'a ComposerConfig,
    glyph_metrics: Option<&'a dyn GlyphMetrics>,
    gfx_resident: &'a mut HashMap<u64, GfxResident>,
    gfx_residency_enabled: bool,
    uploads: u32,
    quads: u32,
    rects: u32,
    run_count: u32,
}

impl FrameEmit<'_> {
    fn emit_gfx(&mut self, g: &GfxBufferRef) {
        let (u, d) = emit_gfx_quad(
            g,
            self.builder,
            self.blobs,
            self.gfx_resident,
            self.gfx_residency_enabled,
        );
        self.uploads += u as u32;
        self.quads += d as u32;
    }

    fn prefix_widths(&self, units: &[u16], half_px: f32) -> Vec<f32> {
        match self.glyph_metrics {
            Some(metrics) => metrics.prefix_widths(units, self.cfg.font_size_px),
            None => unit_prefix_widths(units, self.cfg.font_size_px, half_px),
        }
    }
}

/// 单行公共只读上下文：按钮命中几何/默认前景/基准字形样式。
struct LineEmitContext<'a> {
    console: &'a ConsoleView,
    buttons: &'a [ButtonRect],
    def_fore: u32,
    base_key: StyleKey,
    half_px: f32,
}

/// 图形缓冲绘制序分组：无父行 below（按旧 z/父行/类别/id）、有父行按行号升序且同 id 排序。
fn group_gfx_buffers<'a>(
    snapshot: &'a DisplaySnapshot,
) -> (
    Vec<GfxDrawKey>,
    Vec<&'a GfxBufferRef>,
    std::collections::BTreeMap<u32, Vec<&'a GfxBufferRef>>,
) {
    let mut gfx_keys: Vec<GfxDrawKey> = Vec::with_capacity(snapshot.gfx.len());
    for g in &snapshot.gfx {
        gfx_keys.push(gfx_key(g));
    }
    let mut below_gfx: Vec<&GfxBufferRef> = Vec::new();
    // 有序表同时保证兜底发射按父行升序；同父行的图再按 id 排序。
    let mut inline_by_line: std::collections::BTreeMap<u32, Vec<&GfxBufferRef>> =
        std::collections::BTreeMap::new();
    for g in &snapshot.gfx {
        match g.parent_line {
            Some(line) => inline_by_line.entry(line).or_default().push(g),
            None => below_gfx.push(g),
        }
    }
    for imgs in inline_by_line.values_mut() {
        imgs.sort_by(|a, b| a.id.cmp(&b.id));
    }
    // 旧口径：背景部件按 z / 父行 / 类别 / id 稳定升序。
    below_gfx.sort_by(|a, b| {
        a.z.cmp(&b.z)
            .then(
                a.parent_line
                    .unwrap_or(u32::MAX)
                    .cmp(&b.parent_line.unwrap_or(u32::MAX)),
            )
            .then((a.kind as u8).cmp(&(b.kind as u8)))
            .then(a.id.cmp(&b.id))
    });
    (gfx_keys, below_gfx, inline_by_line)
}

/// 发射一条可视控制台行：内联图上下分流 → 行/按钮/样式段底色 → 文本 spans + 焦点切色 → 行后图。
fn emit_console_line(
    emit: &mut FrameEmit<'_>,
    ctx: &LineEmitContext<'_>,
    line: &TextLine,
    line_index: usize,
    lay: &LineLayout,
    inline_imgs: Option<Vec<&GfxBufferRef>>,
) {
    let [_, y, _, _] = lay.rect;

    // 本行内联图先分流：`ypos < 0` 的图在本行文字（连同行/段底色）之前发射；
    // 其余仍按文档序在文字之后发射。
    let mut below_imgs: Vec<&GfxBufferRef> = Vec::new();
    if let Some(imgs) = inline_imgs {
        for g in imgs {
            if gfx_above_text(g, emit.cfg.line_height_px) {
                emit.emit_gfx(g);
            } else {
                below_imgs.push(g);
            }
        }
    }

    // 整行背景（TEXT_BGC / 行底色）。
    if color::is_set(line.background) {
        emit.builder.rect(RectInst::solid(
            lay.rect[0],
            y,
            lay.rect[2],
            emit.cfg.line_height_px,
            color::resolve(line.background),
        ));
        emit.rects += 1;
    }

    // 本行按钮底色：按下态铺半透明白（锚 `RunChrome.kt:33`）；普通态不铺底色
    // （锚 `RunChrome.kt:45`，原版按钮就是普通文字）。底色矩形先于文本 run 发射，
    // 文本在其上不被盖住。焦点态字色切换见下方 `split_span_by_focus` 切段。
    for btn in ctx.buttons.iter().filter(|b| b.line_index == line_index) {
        let Some(src) = ctx.console.buttons.get(btn.button_index) else {
            continue;
        };
        if src.pressed {
            // 半透明底色：保留 0x66 alpha，不走 `opaque` 补不透明。
            emit.builder.rect(RectInst::solid(
                btn.rect[0],
                btn.rect[1],
                btn.rect[2],
                btn.rect[3],
                BUTTON_PRESSED_BACK,
            ));
            emit.rects += 1;
        }
    }

    if line.units.is_empty() {
        // 旧口径：空行也发一个空串 run（无样式行 1 槽 1 run）。
        let (str_off, str_len) = emit.builder.push_text("");
        emit.builder.text_run(TextRun {
            box_: lay.rect,
            str_off,
            str_len,
            style_id: 0,
            color_argb: ctx.def_fore,
            flags: 0,
            pad: 0,
            pad2: 0,
            clip: Clip::NONE,
        });
        emit.run_count += 1;
    } else {
        let n = line.units.len();
        // 本行焦点（选中）按钮：列区间裁到行内，字色未设则继承行前景。
        let focus: Vec<FocusHit> = ctx
            .console
            .buttons
            .iter()
            .filter(|btn| btn.focused && btn.line as usize == line_index)
            .map(|btn| FocusHit {
                start: (btn.start_col as usize).min(n),
                end: (btn.end_col as usize).min(n),
                color: if color::is_set(btn.color) {
                    Some(btn.color)
                } else {
                    None
                },
            })
            .filter(|f| f.end > f.start)
            .collect();
        let styleless = line.style_runs.is_empty();
        let spans: Vec<ResolvedSpan> = if styleless {
            vec![ResolvedSpan {
                start: 0,
                end: n,
                fg: color::UNSET,
                bg: color::UNSET,
                style_mask: 0,
                font_id: 0,
            }]
        } else {
            resolve_line_spans(line)
        };
        let prefixes = emit.prefix_widths(&line.units, ctx.half_px);
        let line_w = prefixes.last().copied().unwrap_or(0.0);
        let avail = lay.rect[2];
        // 行对齐水平偏移（Kotlin `alignmentShift` 口径，`ConsoleAdapter.kt:379-382`）：
        // 居中 = 可用宽/2 − 行宽/2，靠右 = 可用宽 − 行宽；长行超宽时偏移一律归 0，不把
        // 行首推出左边界。0=左（缺省）、1=中、2=右，与 `TextLine.alignment` 同编码。
        let offset = match line.alignment {
            1 => (avail - line_w) / 2.0,
            2 => avail - line_w,
            _ => 0.0,
        };
        let offset = offset.max(0.0);
        for sp in spans {
            let sx = lay.rect[0] + offset + prefixes.get(sp.start).copied().unwrap_or(0.0);
            let ex = lay.rect[0] + offset + prefixes.get(sp.end).copied().unwrap_or(0.0);
            let seg_rect = [sx, y, (ex - sx).max(1.0), emit.cfg.line_height_px];
            if color::is_set(sp.bg) {
                emit.builder.rect(RectInst::solid(
                    seg_rect[0],
                    seg_rect[1],
                    seg_rect[2],
                    seg_rect[3],
                    color::resolve(sp.bg),
                ));
                emit.rects += 1;
            }
            let fg_base = if color::is_set(sp.fg) {
                sp.fg
            } else {
                ctx.def_fore
            };
            let key = StyleKey {
                font_id: if sp.font_id != 0 {
                    sp.font_id
                } else {
                    ctx.base_key.font_id
                },
                weight: if sp.style_mask & style_mask::BOLD != 0 {
                    emit.cfg.bold_weight
                } else {
                    emit.cfg.weight
                },
                flags: style_flags(sp.style_mask),
            };
            let sid = style_id(emit.builder, emit.style_keys, emit.cfg, key);
            for (s, e, ov) in split_span_by_focus(&sp, &focus) {
                let fg = ov.unwrap_or(fg_base);
                let sub_sx = lay.rect[0] + offset + prefixes.get(s).copied().unwrap_or(0.0);
                let sub_ex = lay.rect[0] + offset + prefixes.get(e).copied().unwrap_or(0.0);
                let sub_rect = [
                    sub_sx,
                    y,
                    (sub_ex - sub_sx).max(1.0),
                    emit.cfg.line_height_px,
                ];
                // 基线口径：无样式行且无焦点切段时 run 盒 = 整行盒；有样式段 / 焦点
                // 切段用测量段盒（与基线 style 段一致）。左对齐 offset=0 时整行盒与
                // `lay.rect` 逐字节一致。
                let box_ = if styleless && focus.is_empty() {
                    [lay.rect[0] + offset, y, avail, emit.cfg.line_height_px]
                } else {
                    sub_rect
                };
                let text = String::from_utf16_lossy(&line.units[s..e]);
                let (str_off, str_len) = emit.builder.push_text(&text);
                emit.builder.text_run(TextRun {
                    box_,
                    str_off,
                    str_len,
                    style_id: sid,
                    color_argb: color::resolve(fg),
                    flags: 0,
                    pad: 0,
                    pad2: 0,
                    clip: Clip::NONE,
                });
                emit.run_count += 1;
            }
        }
    }
    // 本行内联图：非负纵向偏移的图在文字之后发射（先文字后图）。
    for g in below_imgs {
        emit.emit_gfx(g);
    }
}

impl ConsoleFrameComposer {
    pub fn new(cfg: ComposerConfig) -> Self {
        ConsoleFrameComposer {
            cfg,
            prev_visible: None,
            prev_scroll_top: 0,
            prev_cursor_rect: None,
            prev_defaults: None,
            prev_canvas: None,
            prev_gfx: Vec::new(),
            frames: 0,
            glyph_metrics: None,
            chara_panels: Vec::new(),
            prev_buttons: None,
            prev_panels: None,
            gfx_resident: HashMap::new(),
            gfx_residency_enabled: false,
        }
    }

    /// 注入真实字形度量（宿主字体引擎实现）；`None` 恢复格宽估算。
    pub fn set_glyph_metrics(&mut self, metrics: Option<Arc<dyn GlyphMetrics>>) {
        let changed = match (self.glyph_metrics.as_ref(), metrics.as_ref()) {
            (None, None) => false,
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            _ => true,
        };
        if !changed {
            return;
        }
        self.glyph_metrics = metrics;
        // 度量尺变化会改所有前缀宽度/按钮命中盒，不能沿用旧脏记忆。
        self.reset();
    }

    /// 当前注入的字形度量（测试/宿主读取用）。
    pub fn glyph_metrics(&self) -> Option<&Arc<dyn GlyphMetrics>> {
        self.glyph_metrics.as_ref()
    }

    /// W28-L6：注入/清空角色面板数据（每帧合成前由泵调用）。
    pub fn set_chara_panels(&mut self, panels: Vec<crate::chara_panel::CharaPanelData>) {
        if self.chara_panels != panels {
            self.chara_panels = panels;
        }
    }

    /// 当前面板数据（测试/宿主读取用）。
    pub fn chara_panels(&self) -> &[crate::chara_panel::CharaPanelData] {
        &self.chara_panels
    }

    /// 文本度量（字号/行高，逻辑像素）：改配置并重置脏记忆（行距变化 → 整屏重排）。
    ///
    /// 权威来源是 `emuera.config` 的 `FONT SIZE` / `LINE HEIGHT` 生效值
    /// （`ConfigData.cs:66-67`；行高低于字号时抬到字号，见 `Config.cs:436-440`）。
    pub fn set_text_metrics(&mut self, font_size_px: f32, line_height_px: f32) {
        let size = font_size_px.max(1.0);
        let line = line_height_px.max(size);
        if (self.cfg.font_size_px - size).abs() > f32::EPSILON
            || (self.cfg.line_height_px - line).abs() > f32::EPSILON
        {
            self.cfg.font_size_px = size;
            self.cfg.line_height_px = line;
            self.reset();
        }
    }

    pub fn config(&self) -> &ComposerConfig {
        &self.cfg
    }

    /// 已合成帧数（调试/报告用）。
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// 清空「上一帧」记忆：下一次合成所有可视行都算脏。
    pub fn reset(&mut self) {
        self.prev_visible = None;
        self.prev_scroll_top = 0;
        self.prev_cursor_rect = None;
        self.prev_defaults = None;
        self.prev_canvas = None;
        self.prev_gfx.clear();
        self.prev_buttons = None;
        self.prev_panels = None;
        self.gfx_resident.clear();
    }

    /// 渲染侧回执：这些独立纹理 id 已不在显存（`FrameStats::missing_texture_ids` /
    /// 预算淘汰/设备重建）。把它们从上传记忆移除，下一次合成重新携带完整像素。
    ///
    /// **这是 `set_gfx_residency_enabled(true)` 的前置契约**：宿主必须在每次 canvas
    /// 提交后回灌缺失回执；同一设备重建/显存存储重置还要调 [`Self::invalidate_gfx_textures`]。
    /// 未接回执时保持默认关闭（fail-open 整幅上传），绝不出现「只发 touch 而渲染侧没有纹理」。
    pub fn note_missing_textures(&mut self, ids: &[u64]) {
        for id in ids {
            self.gfx_resident.remove(id);
        }
    }

    /// 丢弃全部 gfx 上传记忆（设备丢失/重建显存后由宿主调用；`reset()` 也会清）。
    pub fn invalidate_gfx_textures(&mut self) {
        self.gfx_resident.clear();
    }

    /// 开关 gfx「同 id+代次+尺寸+格式 → 只发零字节 `touch_texture`」的驻留快路径。
    ///
    /// **默认关闭 = 安全默认（fail-open）**：每帧携带完整 RGBA8 载荷，任何宿主即使完全
    /// 不接回执也不会缺图，只是少了省流量/省转换的优化。`true` 前须完成两项接线：
    /// 1. 每次 canvas 提交/呈现后把 `FrameStats::missing_texture_ids` 回灌
    ///    [`Self::note_missing_textures`]；2. 设备重建/显存存储重置时调
    ///    [`Self::invalidate_gfx_textures`]（或 [`Self::reset`]）。切换开关本身会清空驻留记忆，
    ///    因此从 `true` 退回 `false` 后的下一帧必为整幅上传。
    pub fn set_gfx_residency_enabled(&mut self, enabled: bool) {
        if self.gfx_residency_enabled != enabled {
            self.gfx_residency_enabled = enabled;
            self.gfx_resident.clear();
        }
    }

    /// 当前是否允许 gfx 触摸快路径（默认 `false`）。
    pub fn gfx_residency_enabled(&self) -> bool {
        self.gfx_residency_enabled
    }

    /// 当前被记为渲染侧驻留的 gfx 纹理 id 集（诊断/宿主对账用，顺序不保证）。
    pub fn resident_gfx_ids(&self) -> Vec<u64> {
        self.gfx_resident.keys().copied().collect()
    }

    /// 画布尺寸变化（窗口 resize）：改配置并重置脏记忆（新尺寸下整屏重画）。
    pub fn set_canvas_size(&mut self, width: u32, height: u32) {
        if self.cfg.canvas_width != width || self.cfg.canvas_height != height {
            self.cfg.canvas_width = width.max(1);
            self.cfg.canvas_height = height.max(1);
            self.reset();
        }
    }

    /// 文本前缀宽度：注入真实字形度量时走宿主整形结果，否则用半角/全角格宽估算。
    ///
    /// 注入度量后 `half_px`（含 `ComposerConfig::half_cell_width_px` 覆盖）被忽略，
    /// 因为真实 advance 已包含字宽/字距；未注入时保持旧估算口径逐字节不变。
    fn prefix_widths_for(&self, units: &[u16], half_px: f32) -> Vec<f32> {
        match &self.glyph_metrics {
            Some(metrics) => metrics.prefix_widths(units, self.cfg.font_size_px),
            None => unit_prefix_widths(units, self.cfg.font_size_px, half_px),
        }
    }

    fn capacity_for(&self, canvas_height: u32) -> usize {
        line_capacity(canvas_height, self.cfg.line_height_px, self.cfg.margin_y)
    }

    /// 脏区规划（纯比较，不改上帧记忆）：行级脏行 + 非行级脏区（按钮/面板整屏背景、光标
    /// 新旧位置、gfx 增删/换代/移位），并返回按钮/面板变化信号供调用方更新 `prev_*`。
    fn plan_dirty(&self, cur: &DirtyFrame<'_>) -> (Vec<DirtyLine>, Vec<DirtyRegion>, DirtySignals) {
        let x = self.cfg.margin_x;
        let w = (cur.cw as f32 - 2.0 * x).max(1.0);
        let defaults = cur.defaults;
        // 首帧/重置后的第一帧本来就没有上帧记忆，整屏脏由 prev_visible=None 负责；
        // 不能把「初始化记忆」误判成按钮/面板变化再额外报 Background。
        let has_prev = self.prev_visible.is_some();
        let buttons_changed = has_prev && self.prev_buttons.as_deref() != Some(cur.button_visuals);
        let panels_changed =
            has_prev && self.prev_panels.as_deref() != Some(self.chara_panels.as_slice());
        // 首帧/重置后的首帧 prev_defaults/prev_canvas 为 None，不额外 force：
        // prev_visible=None 分支已把全部可视槽标脏。只有「有上帧记忆且默认色/画布变」才强制全脏。
        let force_all = self.prev_defaults.is_some_and(|p| p != defaults)
            || self.prev_canvas.is_some_and(|c| c != (cur.cw, cur.ch))
            || buttons_changed
            || panels_changed;
        let mut dirty = Vec::new();
        match &self.prev_visible {
            None => {
                for (slot, lay) in cur.layout.iter().enumerate() {
                    dirty.push(DirtyLine {
                        slot,
                        line_index: lay.line_index,
                        rect: lay.rect,
                    });
                }
            }
            Some(prev) => {
                let n = cur.visible.len().max(prev.len());
                for slot in 0..n {
                    let now = cur.visible.get(slot);
                    let old = prev.get(slot);
                    if force_all || now != old {
                        if let Some(lay) = cur.layout.get(slot) {
                            dirty.push(DirtyLine {
                                slot,
                                line_index: lay.line_index,
                                rect: lay.rect,
                            });
                        } else {
                            // 槽位被移除：仍需通知后端清掉该槽（rect 取上一帧形状）。
                            let y = self.cfg.margin_y + slot as f32 * self.cfg.line_height_px;
                            dirty.push(DirtyLine {
                                slot,
                                line_index: self.prev_scroll_top + slot,
                                rect: [x, y, w, self.cfg.line_height_px],
                            });
                        }
                    }
                }
            }
        }

        // 非行级脏区：光标（旧/新位置）与 gfx（增删/换内容）。
        let mut dirty_regions: Vec<DirtyRegion> = Vec::new();
        if buttons_changed || panels_changed {
            // 按钮/面板不属于行文本比较范围：给整屏背景脏区，避免右栏或行外高亮残留。
            dirty_regions.push(DirtyRegion {
                rect: [0.0, 0.0, cur.cw as f32, cur.ch as f32],
                kind: DirtyKind::Background,
            });
        }
        if self.prev_cursor_rect != cur.cursor_rect {
            if let Some(r) = self.prev_cursor_rect {
                dirty_regions.push(DirtyRegion {
                    rect: r,
                    kind: DirtyKind::Cursor,
                });
            }
            if let Some(r) = cur.cursor_rect {
                dirty_regions.push(DirtyRegion {
                    rect: r,
                    kind: DirtyKind::Cursor,
                });
            }
        }
        for (i, old) in self.prev_gfx.iter().enumerate() {
            let new = cur.gfx_keys.get(i);
            if new != Some(old) {
                dirty_regions.push(DirtyRegion {
                    rect: gfx_rect(old),
                    kind: DirtyKind::Gfx,
                });
            }
        }
        for k in self.prev_gfx.len()..cur.gfx_keys.len() {
            dirty_regions.push(DirtyRegion {
                rect: gfx_rect(&cur.gfx_keys[k]),
                kind: DirtyKind::Gfx,
            });
        }
        (
            dirty,
            dirty_regions,
            DirtySignals {
                buttons_changed,
                panels_changed,
            },
        )
    }

    /// 发射角色面板专属右栏（半透明背景板 + 逐面板标题/数据行样式 run，不混入控制台行流）。
    /// 行预算按右栏高度扣除上下留白计算；返回本栏新增的 text run 数。
    fn emit_panel_column(
        &self,
        b: &mut FrameBuilder,
        style_keys: &mut Vec<StyleKey>,
        base_key: StyleKey,
        def_fore: u32,
        half_px: f32,
        col: PanelColumn,
    ) -> u32 {
        /// 右栏背景（半透明深色板，锚 §右栏分区口径）。
        const PANEL_BG: u32 = 0xCC12_121A;
        const PANEL_PAD: f32 = 8.0;
        const PANEL_TOP_INSET: f32 = 6.0;
        const PANEL_BOTTOM_RESERVE: f32 = 12.0;
        b.rect(RectInst::solid(col.x, col.y, col.w, col.h, PANEL_BG));
        let line_h = self.cfg.line_height_px;
        let max_lines = ((col.h - PANEL_BOTTOM_RESERVE) / line_h).floor().max(0.0) as usize;
        let panel_x = col.x + PANEL_PAD;
        let mut cursor_y = col.y + PANEL_TOP_INSET;
        let mut emitted = 0usize;
        let mut runs = 0u32;
        'panels: for panel in &self.chara_panels {
            for pline in crate::chara_panel::render_chara_panel(panel) {
                if emitted >= max_lines {
                    break 'panels;
                }
                let prefixes = self.prefix_widths_for(&pline.units, half_px);
                for sp in resolve_line_spans(&pline) {
                    let text = String::from_utf16_lossy(&pline.units[sp.start..sp.end]);
                    let (str_off, str_len) = b.push_text(&text);
                    let key = StyleKey {
                        font_id: if sp.font_id != 0 {
                            sp.font_id
                        } else {
                            base_key.font_id
                        },
                        weight: if sp.style_mask & style_mask::BOLD != 0 {
                            self.cfg.bold_weight
                        } else {
                            self.cfg.weight
                        },
                        flags: style_flags(sp.style_mask),
                    };
                    let sid = style_id(b, style_keys, &self.cfg, key);
                    let fg = if color::is_set(sp.fg) {
                        sp.fg
                    } else {
                        def_fore
                    };
                    let sx = panel_x + prefixes.get(sp.start).copied().unwrap_or(0.0);
                    let ex = panel_x + prefixes.get(sp.end).copied().unwrap_or(0.0);
                    b.text_run(TextRun {
                        box_: [sx, cursor_y, (ex - sx).max(1.0), line_h],
                        str_off,
                        str_len,
                        style_id: sid,
                        color_argb: color::resolve(fg),
                        flags: 0,
                        pad: 0,
                        pad2: 0,
                        clip: Clip::NONE,
                    });
                    runs += 1;
                }
                cursor_y += line_h;
                emitted += 1;
            }
        }
        runs
    }

    /// 有效画布：快照给了非零画布尺寸就用它，否则回落配置。
    fn effective_canvas(&self, snapshot: &DisplaySnapshot) -> (u32, u32) {
        let w = if snapshot.canvas_width != 0 {
            snapshot.canvas_width
        } else {
            self.cfg.canvas_width
        };
        let h = if snapshot.canvas_height != 0 {
            snapshot.canvas_height
        } else {
            self.cfg.canvas_height
        };
        (w.max(1), h.max(1))
    }

    /// 取可视区窗口并物化本帧可见行：返回 `(scroll_top, 可见行)`。
    ///
    /// 规则：`scroll_state.follow_tail`（默认 true）⇒ 尾部跟随，能放多少行就显示
    /// 最近多少行；`follow_tail == false` ⇒ 从 `scroll_state.top_line` 起固定
    /// 窗口（夹到末行）；放不下任何行时整帧只有底色。
    ///
    /// `input_line` = 当前等待输入的合成草稿行（`ConsoleView.input` → `draft_display_text`
    /// + 尾随 `_` 光标）。它作为逻辑末行参与滚动窗口：尾部跟随时恒在屏底并挤掉最旧一行，
    /// 固定上滚时只有槽位落入才显示，不抢滚动位置。返回的 `Vec<TextLine>` 同时用于本帧
    /// 发射与下一帧脏比较，避免再 clone 一份。
    fn visible_window(
        &self,
        lines: &[TextLine],
        scroll: &ScrollState,
        canvas_height: u32,
        input_line: Option<&TextLine>,
    ) -> (usize, Vec<TextLine>) {
        let cap = self.capacity_for(canvas_height);
        let total = lines.len() + usize::from(input_line.is_some());
        if cap == 0 {
            return (total, Vec::new());
        }
        let top = if scroll.follow_tail {
            total.saturating_sub(cap)
        } else {
            (scroll.top_line as usize).min(total.saturating_sub(1))
        };
        let end = top.saturating_add(cap).min(total);
        let mut visible = Vec::with_capacity(end.saturating_sub(top));
        let logs_end = end.min(lines.len());
        if top < logs_end {
            visible.extend_from_slice(&lines[top..logs_end]);
        }
        if let Some(inp) = input_line {
            if top <= lines.len() && lines.len() < end {
                visible.push(inp.clone());
            }
        }
        (top, visible)
    }

    /// 以快照自带时钟合成一帧（文本/行背景/光标；gfx 缓冲不画）。
    ///
    /// **权威入口与兼容层**：真实实现只有一条链路
    /// `ConsoleFrameComposer::{compose/compose_at}(固有) → compose_impl`；
    /// [`Composer`] trait 实现只是把这四个方法逐一转发回本组固有方法（全零逻辑副本），
    /// 因此老调用方（desktop 多处未 `use rusera_present::Composer`）与 `&mut dyn Composer`
    /// 调用方得到逐字节相同的帧。新增合成能力先加在固有方法/`compose_impl`，trait 仅转发。
    pub fn compose(&mut self, snapshot: &DisplaySnapshot) -> ComposedFrame {
        let now_ms = snapshot.now_ms;
        self.compose_at(snapshot, now_ms)
    }

    /// 以外部确定性时钟 `now_ms` 合成一帧（文本/行背景/光标；gfx 不画）。
    pub fn compose_at(&mut self, snapshot: &DisplaySnapshot, now_ms: u64) -> ComposedFrame {
        self.compose_impl(snapshot, now_ms, None)
    }

    /// 带图形像素来源的合成：`gfx` 里可见且 `blob` 可解析的缓冲上传为独立
    /// 纹理并画 `QuadInst`。
    pub fn compose_with_blobs(
        &mut self,
        snapshot: &DisplaySnapshot,
        now_ms: u64,
        blobs: &dyn GfxBlobSource,
    ) -> ComposedFrame {
        self.compose_impl(snapshot, now_ms, Some(blobs))
    }

    fn compose_impl(
        &mut self,
        snapshot: &DisplaySnapshot,
        now_ms: u64,
        blobs: Option<&dyn GfxBlobSource>,
    ) -> ComposedFrame {
        let (cw, ch) = self.effective_canvas(snapshot);
        let console: &ConsoleView = &snapshot.console;
        let lines = &console.lines;
        // 行缓冲草稿：当前 InputRequest 的可编辑行（Text/Str/Number）+ 常亮 `_` 光标。
        // 只读 ConsoleView.input；不修改快照、不依赖 now_ms（不会因光标闪烁等 tick 才出现）。
        let input_line = console.input.as_ref().and_then(|req| {
            req.draft_display_text().map(|mut draft| {
                draft.push('_');
                TextLine::from_str(&draft)
            })
        });
        let (scroll_top, visible_lines) =
            self.visible_window(lines, &console.scroll_state, ch, input_line.as_ref());
        let visible = visible_lines.as_slice();
        let half_px = self.cfg.half_px();

        let def_fore = if color::is_set(console.default_fore) {
            console.default_fore
        } else {
            self.cfg.color_argb
        };
        let def_back = if color::is_set(console.default_back) {
            console.default_back
        } else {
            self.cfg.background_argb
        };

        let mut b = FrameBuilder::new_v5(cw, ch);
        b.generation(snapshot.generation)
            .screen_key(self.cfg.screen_key)
            .background(def_back);

        let base_key = StyleKey {
            font_id: frame_ir::font_id(&self.cfg.font_family),
            weight: self.cfg.weight,
            flags: 0,
        };
        let mut style_keys: Vec<StyleKey> = vec![base_key];
        b.text_style(style_from_key(&self.cfg, base_key));

        let x = self.cfg.margin_x;
        let w = (cw as f32 - 2.0 * x).max(1.0);
        // W28-L6：有角色面板时预留右栏，控制台行盒收窄，避免面板压在正文尾行上。
        let panel_col_w = if self.chara_panels.is_empty() {
            0.0
        } else {
            (cw as f32 * 0.32).clamp(160.0, 280.0)
        };
        let panel_gap = 12.0_f32;
        let console_w = if panel_col_w > 0.0 {
            // 右栏打开时控制台行盒不得越出可用宽 `w`：先保底 120px 再夹回 `w`
            // （窄画布 w < 120 时取 w，行盒不伸到边距外）。
            (w - panel_col_w - panel_gap).max(120.0).min(w)
        } else {
            w
        };
        let mut layout = Vec::with_capacity(visible.len());
        let mut cursor_slot: Option<(usize, f32)> = None;

        // 第一遍：只摆布局（行盒 + 光标列位），不发射命令。
        for (slot, line) in visible.iter().enumerate() {
            let line_index = scroll_top + slot;
            let y = self.cfg.margin_y + slot as f32 * self.cfg.line_height_px;
            let rect = [x, y, console_w, self.cfg.line_height_px];
            if console.cursor.line == line_index as u32 {
                let prefixes = self.prefix_widths_for(&line.units, half_px);
                let col = (console.cursor.column as usize).min(line.units.len());
                let cx = x + prefixes.get(col).copied().unwrap_or(0.0);
                cursor_slot = Some((slot, cx));
            }
            layout.push(LineLayout { line_index, rect });
        }

        // 按钮几何：命中表与绘制共用这一份算式（[`button_rects`]）。
        let buttons = button_rects(console, &layout, &self.cfg, self.glyph_metrics.as_deref());

        let (gfx_keys, below_gfx, mut inline_by_line) = group_gfx_buffers(snapshot);
        let mut emit = FrameEmit {
            builder: &mut b,
            style_keys: &mut style_keys,
            blobs,
            cfg: &self.cfg,
            glyph_metrics: self.glyph_metrics.as_deref(),
            gfx_resident: &mut self.gfx_resident,
            gfx_residency_enabled: self.gfx_residency_enabled,
            uploads: 0,
            quads: 0,
            rects: 0,
            run_count: 0,
        };
        // 背景 / 独立图层：文本之下，先发射。
        for g in &below_gfx {
            emit.emit_gfx(g);
        }
        // 第二遍：逐可视行发射（行/按钮/段底色 → 文本 → 行前后内联图）。
        let line_ctx = LineEmitContext {
            console,
            buttons: &buttons,
            def_fore,
            base_key,
            half_px,
        };
        for (slot, line) in visible.iter().enumerate() {
            let line_index = scroll_top + slot;
            let inline_imgs = inline_by_line.remove(&(line_index as u32));
            emit_console_line(
                &mut emit,
                &line_ctx,
                line,
                line_index,
                &layout[slot],
                inline_imgs,
            );
        }
        // 父行滚出可视区的内联图：旧口径兜底，落到文本之后发射，不丢图。
        for imgs in inline_by_line.into_values() {
            for g in imgs {
                emit.emit_gfx(g);
            }
        }
        let (uploads, quads, mut rects, mut run_count) =
            (emit.uploads, emit.quads, emit.rects, emit.run_count);
        drop(emit);

        // W28-L6：角色面板专属右栏分区（背景板 + 逐面板样式行；不混入控制台行流）。
        if panel_col_w > 0.0 {
            let col = PanelColumn {
                x: x + console_w + panel_gap,
                y: self.cfg.margin_y,
                w: panel_col_w,
                h: (ch as f32 - 2.0 * self.cfg.margin_y).max(0.0),
            };
            rects += 1;
            run_count +=
                self.emit_panel_column(&mut b, &mut style_keys, base_key, def_fore, half_px, col);
        }

        // 光标：显隐 + 外部时钟驱动的闪烁（blink_ms == 0 恒亮）。
        let blink_on =
            self.cfg.cursor_blink_ms == 0 || (now_ms / self.cfg.cursor_blink_ms) % 2 == 0;
        let cursor_rect = if self.cfg.show_cursor && blink_on {
            cursor_slot.map(|(slot, cx)| {
                let y = self.cfg.margin_y + slot as f32 * self.cfg.line_height_px;
                [
                    cx,
                    y,
                    self.cfg.cursor_width_px.max(1.0),
                    self.cfg.line_height_px,
                ]
            })
        } else {
            None
        };
        if let Some(cr) = cursor_rect {
            b.rect(RectInst::solid(
                cr[0],
                cr[1],
                cr[2],
                cr[3],
                color::resolve(self.cfg.cursor_color_argb),
            ));
            rects += 1;
        }
        let cursor_visible = cursor_rect.is_some();

        // 行级脏矩形：按屏上槽位比较；「整屏因素」（默认色 / 画布尺寸）变了
        // 则所有可视槽位都算脏。
        let defaults = (console.default_fore, console.default_back);
        let button_visuals: Vec<ButtonVisual> = console.buttons.iter().map(button_visual).collect();
        let (dirty, dirty_regions, signals) = self.plan_dirty(&DirtyFrame {
            visible,
            layout: &layout,
            cursor_rect,
            gfx_keys: &gfx_keys,
            button_visuals: &button_visuals,
            defaults,
            cw,
            ch,
        });
        let DirtySignals {
            buttons_changed,
            panels_changed,
        } = signals;

        // 直接把本帧可见行移作下一帧脏比较基线（含合成输入行），不再二次 clone。
        self.prev_visible = Some(visible_lines);
        self.prev_scroll_top = scroll_top;
        self.prev_cursor_rect = cursor_rect;
        self.prev_defaults = Some(defaults);
        self.prev_canvas = Some((cw, ch));
        self.prev_gfx = gfx_keys;
        if self.prev_buttons.is_none() || buttons_changed {
            self.prev_buttons = Some(button_visuals);
        }
        if self.prev_panels.is_none() || panels_changed {
            self.prev_panels = Some(self.chara_panels.clone());
        }
        self.frames = self.frames.saturating_add(1);

        let (bytes, frame_meta) = b.encode_indexed();
        ComposedFrame {
            generation: snapshot.generation,
            bytes,
            frame_meta,
            lines: layout,
            dirty,
            scroll_top,
            text_runs: run_count as usize,
            now_ms,
            cursor_visible,
            rects,
            quads,
            uploads,
            style_count: style_keys.len() as u32,
            dirty_regions,
            button_rects: buttons,
        }
    }
}

/// **兼容适配层（唯一实现仍在固有方法）**：trait 四个方法只做静态转发，不复制任何合成/重置
/// 逻辑。这样 desktop 的固有方法调用点无需修改，而 `&mut dyn Composer` 多态调用仍可用；
/// `inherent_and_trait_composer_paths_share_single_impl` 回归钉住两条路径逐字节一致。
impl Composer for ConsoleFrameComposer {
    fn compose(&mut self, snapshot: &DisplaySnapshot) -> ComposedFrame {
        ConsoleFrameComposer::compose(self, snapshot)
    }

    fn compose_at(&mut self, snapshot: &DisplaySnapshot, now_ms: u64) -> ComposedFrame {
        ConsoleFrameComposer::compose_at(self, snapshot, now_ms)
    }

    fn config(&self) -> &ComposerConfig {
        ConsoleFrameComposer::config(self)
    }

    fn reset(&mut self) {
        ConsoleFrameComposer::reset(self);
    }
}

/// FNV-1a 64 口径统一由 `frame-ir` 提供，这里再导出保持 `rusera_present::fnv1a64` API。
pub use frame_ir::fnv1a64;
