//! CONVERGE S1：FrameIR v4 文本段 → cosmic-text 整形/断行 + swash R8 光栅 → 既有图集与实例缓冲。
//!
//! 边界：
//! - 字形光栅只此一份（Rust）；Kotlin 只发字符串与样式。
//! - 文本段是内容语义：盒、颜色、对齐、断行标志、圆角裁剪都从帧里读。
//! - 效果（描边/发光/投影）真实渲染：复用字形图集 R8 覆盖层，按「投影 → 发光层（外→内，
//!   alpha 递减）→ 外扩描边 → 填充」顺序发射；外扩掩码来自 `TextEngine::dilated_raster`，
//!   半径上界饱和到 [`MAX_EFFECT_RADIUS`]（64 px）。
//! - `effect_runs` 统计带效果字段的文本 run 数；`effect_fallbacks` 只统计真实退化
//!   （半径超限截断、效果掩码零尺寸、效果图集耗尽被跳过），正常效果渲染不计退化。
//! - 文本几何（每 run 的 bounds）回传给 Kotlin 做自由排版命中；控制台半角格列命中不在此处。

use crate::text_engine::{LineRuleMetrics, RunSpec, TextLayout, MAX_EFFECT_RADIUS};
mod layers;
#[cfg(test)]
use layers::can_extend_text_run;
use layers::{scale_color_alpha, LayerBitmap};
pub(crate) use layers::{EmitSink, GroupPaint};

use crate::{push_inst, Canvas, InstSpec, Run, Slot};
use frame_ir::{
    mode as gmode, text_run_flags, text_style_flags, AtlasFormat, Clip, Frame, TextRun, TextStyle,
};
use std::borrow::Cow;

/// 一条文本 run 的几何回传（逻辑画布坐标）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextRunGeometry {
    pub run_index: u32,
    pub bounds: [f32; 4],
    pub lines: u32,
}

/// Ruby 注音阶段的本段输入（合并几何/可见性参数，避免函数参数膨胀）。
struct RubyEmitCtx<'a, 'f> {
    frame: &'a Frame<'f>,
    ri: usize,
    layout: &'a TextLayout,
    run: TextRun,
    has_visible_glyph: bool,
}

/// 一次 v4 文本提交的诊断读数。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TextDrawReport {
    pub runs: u32,
    pub glyphs: u32,
    pub uploaded: u32,
    pub no_font: bool,
    pub effect_fallbacks: u32,
    /// 带效果字段（描边/发光/投影）的 run 次数。
    pub effect_runs: u32,
}

/// 效果/粗体掩码的设备空间矩形。格位压缩的 `scale_x` 必须同时作用于横向宽度与
/// 对称外扩半径的横向偏移；否则膨胀掩码按原宽发射，会比压缩后的填充更宽。
/// 一个效果/粗体掩码的设备空间矩形输入（原点、字形格位、掩码尺寸、水平压缩、外扩半径、整盒缩放）。
#[derive(Clone, Copy)]
struct MaskRect {
    origin: [f32; 2],
    glyph: [f32; 2],
    mask: [f32; 2],
    scale_x: f32,
    expand_px: f32,
    fit_scale: f32,
}

fn compressed_mask_rect(m: MaskRect) -> [f32; 4] {
    let MaskRect {
        origin,
        glyph,
        mask,
        scale_x,
        expand_px,
        fit_scale,
    } = m;
    [
        origin[0] + (glyph[0] - expand_px * scale_x) * fit_scale,
        origin[1] + glyph[1] - expand_px,
        mask[0] * scale_x * fit_scale,
        mask[1],
    ]
}

const HASH_SEED: u64 = 0xcbf2_9ce4_8422_2325;
const HASH_PRIME: u64 = 0x0000_0100_0000_01b3;

#[inline]
fn hash_mix(h: &mut u64, v: u64) {
    *h ^= v;
    *h = h.wrapping_mul(HASH_PRIME);
}

/// 图集字形键的全部维度（同一字形的亚像素分箱/斜体/flags/LCD 各占独立槽，互不撞键）。
#[derive(Clone, Copy, Debug)]
struct GlyphAtlasKey {
    font_id: u32,
    glyph_id: u16,
    size_px: f32,
    weight: u16,
    rotated: bool,
    italic: bool,
    x_bin: u8,
    y_bin: u8,
    flags: u32,
    lcd: bool,
    /// 光栅缩放比（f32 位模式）：远端字体栅格化把缩放/斜体/粗体烘进 swash 光栅，键必须含它。
    raster_scale_bits: u32,
}

impl GlyphAtlasKey {
    /// 从排版落位的字形 + 目标图集槽位（是否 LCD 三通道）取键。
    fn of(g: &crate::text_engine::GlyphPlacement, lcd: bool) -> Self {
        Self {
            font_id: g.font_id,
            glyph_id: g.glyph_id,
            size_px: g.size_px,
            weight: g.weight,
            rotated: g.rotated,
            italic: g.italic,
            x_bin: g.x_bin,
            y_bin: g.y_bin,
            flags: g.flags,
            lcd,
            raster_scale_bits: g.raster_scale_bits,
        }
    }
}

fn glyph_atlas_id(k: GlyphAtlasKey) -> u64 {
    let mut h = HASH_SEED;
    for v in [
        u64::from(k.font_id),
        u64::from(k.glyph_id),
        u64::from(k.size_px.to_bits()),
        u64::from(k.weight),
        u64::from(k.rotated),
        u64::from(k.italic),
        u64::from(k.x_bin),
        u64::from(k.y_bin),
        u64::from(k.flags),
        u64::from(k.lcd),
        u64::from(k.raster_scale_bits),
    ] {
        hash_mix(&mut h, v);
    }
    h
}

fn style_has_effects(s: &TextStyle) -> bool {
    s.outline_px > 0 || s.glow_px > 0 || s.shadow_dx != 0 || s.shadow_dy != 0
}

/// 记录一次真实退化的效果层（不是「带效果字段的 run」计数）。
fn note_effect_fallback(report: &mut TextDrawReport) {
    report.effect_fallbacks = report.effect_fallbacks.saturating_add(1);
}

/// 发光多层近似：`(半径分子 / 3, 该层不透明度)`，从外到内（半径递减、alpha 递增）。
/// 发光半径 `G` 时三层半径 = `ceil(G*3/3) = G`、`ceil(G*2/3)`、`ceil(G*1/3)`。
const GLOW_LAYERS: [(u32, f32); 3] = [(3, 0.15), (2, 0.30), (1, 0.50)];

/// 效果掩码的图集键：在同一字形的基础键上混入外扩半径，与基础填充/阴影槽位分开。
fn effect_atlas_id(base_gid: u64, radius: u16) -> u64 {
    let mut h = HASH_SEED;
    hash_mix(&mut h, base_gid);
    hash_mix(&mut h, u64::from(radius));
    let rot = h.rotate_left(17);
    hash_mix(&mut h, rot);
    h
}

/// 一条 run 的相对排版 → 屏幕发射的几何参数（原点取整 + 可选 fit_box 横向缩放）。
#[derive(Clone, Copy)]
struct RunPlacement {
    origin_x: f32,
    origin_y: f32,
    fit_scale: f32,
}

/// 单条 run 的公共绘制上下文：样式/本体色/几何/裁剪/组混合只读借用，无堆分配。
#[derive(Clone, Copy)]
struct TextPass<'a> {
    style: &'a TextStyle,
    color_argb: u32,
    place: RunPlacement,
    clip: &'a Clip,
    paint: GroupPaint,
}

fn text_run_spec<'a>(frame: &'a Frame, ri: usize, run: TextRun, style: &TextStyle) -> RunSpec<'a> {
    let size_px = style.size_q as f32 / 16.0;
    // bit1 尾段：逐格目标前进宽（码点序与本 run 文本一致）；缺省 = 自然排版路径。
    let cell_advances = frame.text_advances(ri);
    RunSpec {
        text: frame.text_string(run),
        box_: run.box_,
        font_id: style.font_id,
        size_px,
        weight: style.weight,
        italic: style.flags & text_style_flags::ITALIC != 0,
        letter_spacing: style.letter_spacing_q as f32 / 16.0,
        line_height: (style.line_height_q > 0).then(|| style.line_height_q as f32 / 16.0),
        wrap: if run.flags & text_run_flags::WRAP == 0 {
            2
        } else {
            style.wrap.min(2)
        },
        align: if style.flags & text_style_flags::JUSTIFY != 0 {
            3
        } else {
            style.align.min(3)
        },
        max_lines: (style.max_lines > 0).then_some(u32::from(style.max_lines)),
        ellipsis: style.flags & text_style_flags::ELLIPSIS != 0,
        balance: style.flags & text_style_flags::BALANCE != 0,
        pretty: style.flags & text_style_flags::PRETTY != 0,
        rtl: style.flags & text_style_flags::RTL != 0,
        first_indent: style.first_indent_q as f32 / 16.0,
        hanging_indent: style.hanging_indent_q as f32 / 16.0,
        tab_stop: style.tab_stop_q as f32 / 16.0,
        features_on: style.features_on,
        features_off: style.features_off,
        vertical: style.flags & text_style_flags::VERTICAL != 0,
        fit_box: style.extra & frame_ir::text_style_extra::FIT_BOX != 0,
        lcd_subpixel: style.extra & frame_ir::text_style_extra::LCD_SUBPIXEL != 0,
        cell_advances_px: cell_advances.map(Cow::Borrowed),
    }
}

impl Canvas {
    /// 命令流未引用的旧 v4 run 兜底：命令流之后按 run 序补画（行为与兼容旧帧一致）。
    ///
    /// 返回诊断读数与按 run 序排列的几何；被命令流 TEXT 引用的 run 由 [`Self::emit_text_run`]
    /// 在画笔序位置发射，不在这里重复。
    pub(crate) fn emit_v4_text(
        &mut self,
        frame: &Frame,
        referenced: &[bool],
        geometries: &mut Vec<TextRunGeometry>,
    ) -> TextDrawReport {
        let mut report = TextDrawReport::default();
        let n_runs = frame.text_run_count();
        let Some(mut inst_idx) = self.checked_inst_base() else {
            return report;
        };
        // LCD 段带特殊混合常量，绝不能作为普通覆盖率/彩色字形 run 的延续种子。
        let mut cur_slot: Option<Slot> =
            self.runs.last().filter(|r| r.lcd.is_none()).map(|r| r.slot);
        for ri in 0..n_runs {
            if referenced.get(ri).copied().unwrap_or(false) {
                continue;
            }
            let mut sink = EmitSink {
                inst_idx: &mut inst_idx,
                cur_slot: &mut cur_slot,
                report: &mut report,
            };
            let geom = self.emit_text_run(frame, ri, GroupPaint::default(), &mut sink);
            geometries.push(geom);
        }
        report
    }

    /// 发射单条 run：排版 → 字形/效果层 → 装饰线 → ruby 注音 → 回传几何。
    ///
    /// 各阶段只借用栈上 `TextPass` 与现有图集/实例缓冲；不新建中间 Vec 或效果层抽象。
    pub(crate) fn emit_text_run(
        &mut self,
        frame: &Frame,
        ri: usize,
        paint: GroupPaint,
        sink: &mut EmitSink<'_>,
    ) -> TextRunGeometry {
        let EmitSink {
            inst_idx,
            cur_slot,
            report,
        } = sink;
        let inst_idx = &mut **inst_idx;
        let cur_slot = &mut **cur_slot;
        let report = &mut **report;
        let run: TextRun = frame.text_run(ri);
        // CAP-50：排版相对盒左上角；发射加回原点。原点/行落点吸附整数像素，避免最近邻
        // 图集采样把笔画拉糊。行盒裁剪用吸附后的原点 + 向上取整，保证末列/行墨迹完整。
        let origin_x = run.box_[0].round();
        let origin_y = run.box_[1].round();
        let row_box = Clip::rect(
            origin_x,
            origin_y,
            origin_x + run.box_[2].ceil(),
            origin_y + run.box_[3].ceil(),
        );
        let eff_clip = row_box.intersect(run.clip);
        let style = frame.text_style(run.style_id as usize);
        if style_has_effects(&style) {
            report.effect_runs += 1;
            self.text_engine.effect_runs += 1;
        }
        let fallback_before = report.effect_fallbacks;
        let spec = text_run_spec(frame, ri, run, &style);
        let layout = match self.text_engine.layout(&spec) {
            Ok(l) => l,
            Err(_) => {
                report.no_font = true;
                return TextRunGeometry {
                    run_index: ri as u32,
                    bounds: [0.0; 4],
                    lines: 0,
                };
            }
        };
        // 单字形横向贴合（旧 Canvas textScaleX）：普通 fit_box run 以盒左沿为锚点缩到 box.w；
        // 格位模式的贴合已在 swash 单字光栅化阶段完成，这里恒为 1，避免发射期二次最近邻采样。
        let fit_scale = if spec.fit_box
            && spec.cell_advances_px.is_none()
            && run.box_[2] > 0.0
            && layout.bounds[2] > 0.0
        {
            run.box_[2] / layout.bounds[2]
        } else {
            1.0
        };
        let place = RunPlacement {
            origin_x,
            origin_y,
            fit_scale,
        };
        let pass = TextPass {
            style: &style,
            color_argb: run.color_argb,
            place,
            clip: &eff_clip,
            paint,
        };
        let has_visible_glyph = layout
            .glyphs
            .iter()
            .any(|g| g.raster.width > 0 && g.raster.height > 0);
        self.emit_text_glyphs(
            &layout,
            pass,
            has_visible_glyph,
            &mut EmitSink::new(&mut *inst_idx, &mut *cur_slot, &mut *report),
        );
        self.emit_text_decorations(
            &layout,
            pass,
            has_visible_glyph,
            &mut EmitSink::new(&mut *inst_idx, &mut *cur_slot, &mut *report),
        );
        report.runs += 1;
        self.emit_ruby_annotations(
            RubyEmitCtx {
                frame,
                ri,
                layout: &layout,
                run,
                has_visible_glyph,
            },
            &spec,
            pass,
            &mut EmitSink::new(&mut *inst_idx, &mut *cur_slot, &mut *report),
        );

        self.text_engine.effect_fallbacks = self
            .text_engine
            .effect_fallbacks
            .saturating_add(report.effect_fallbacks.saturating_sub(fallback_before));
        let lb = layout.bounds;
        TextRunGeometry {
            run_index: ri as u32,
            // 回传做命中：bounds 是屏幕绝对坐标（排版输出相对盒左上角 ⇒ 加回原点）。
            bounds: [origin_x + lb[0], origin_y + lb[1], lb[2], lb[3]],
            lines: layout.lines,
        }
    }

    /// 字形与效果层阶段：投影 → 发光（外→内）→ 描边 → 填充，按 1 次/字形复用光栅与覆盖掩码。
    fn emit_text_glyphs(
        &mut self,
        layout: &TextLayout,
        pass: TextPass<'_>,
        has_visible_glyph: bool,
        sink: &mut EmitSink<'_>,
    ) {
        let style = pass.style;
        let color_argb = pass.color_argb;
        let paint = pass.paint;
        let additive = paint.additive;
        let premul = paint.premul;
        let RunPlacement {
            origin_x,
            origin_y,
            fit_scale,
        } = pass.place;
        let sx = |x: f32| origin_x + x * fit_scale;
        let sy = |y: f32| (origin_y + y).round();
        let sw = |w: f32| w * fit_scale;
        let eff_clip = *pass.clip;
        let outline_r = u32::from(style.outline_px).min(MAX_EFFECT_RADIUS);
        let glow_r = u32::from(style.glow_px).min(MAX_EFFECT_RADIUS);
        let shadow_dx = style.shadow_dx as f32;
        let shadow_dy = style.shadow_dy as f32;
        let has_shadow = shadow_dx != 0.0 || shadow_dy != 0.0;
        // 半径超限后饱和到 64 px 属于真实退化；透明描边/发光本来就不发射，不计退化。
        if has_visible_glyph
            && u32::from(style.outline_px) > MAX_EFFECT_RADIUS
            && style.outline_color >> 24 != 0
        {
            note_effect_fallback(sink.report);
        }
        let glow_color = if style.outline_color >> 24 != 0 {
            style.outline_color
        } else {
            color_argb
        };
        if has_visible_glyph
            && u32::from(style.glow_px) > MAX_EFFECT_RADIUS
            && glow_color >> 24 != 0
        {
            note_effect_fallback(sink.report);
        }

        for g in &layout.glyphs {
            // 直接用排版阶段实际取到的那张光栅。按 (font,glyph,size,weight) 回查会把
            // 同一字形的不同亚像素分箱混在一起（HashMap 序不定），重放 sha 必漂。
            let raster = &g.raster;
            if raster.width == 0 || raster.height == 0 {
                continue;
            }
            let glyph_key = GlyphAtlasKey::of(g, raster.subpixel);
            let gid = glyph_atlas_id(glyph_key);
            // 覆盖掩码（投影/描边/发光/加色/预乘组）与 LCD 三通道图集分槽：
            // 同一字形在同一帧里可能同时以两种格式入图集，共用键会导致第二次 insert 失败。
            let cov_gid = if raster.subpixel {
                glyph_atlas_id(GlyphAtlasKey {
                    lcd: false,
                    ..glyph_key
                })
            } else {
                gid
            };

            // 彩色字形（COLR/emoji）：RGBA 直通 alpha 原样上屏；覆盖掩码类效果（投影/描边/
            // 发光/粗体叠画）对彩色图无定义，跳过。单色字形继续走下面的覆盖度路径。
            if raster.color {
                let layer = LayerBitmap {
                    gid,
                    rect: [
                        sx(g.x),
                        sy(g.y),
                        sw(raster.width as f32 * g.scale_x),
                        raster.height as f32,
                    ],
                    width: raster.width,
                    height: raster.height,
                    data: &raster.data,
                };
                if !self.emit_color_glyph_layer(&layer, &eff_clip, paint, sink) {
                    note_effect_fallback(sink.report);
                }
                continue;
            }

            // LCD 填充走独立管线（仅普通组）；效果层/加色/预乘组仍用灰度覆盖度。
            // 粗体已在光栅阶段用 swash 轮廓 embolden 原生加粗（与旧 Skia isFakeBoldText 同源，
            // 保留亚像素三通道），这里不再四向膨胀、也不再强制 LCD 粗体退化成灰度。
            let use_lcd = raster.subpixel && !additive && !premul;
            let needs_coverage = raster.subpixel
                && (!use_lcd
                    || has_shadow
                    || glow_r > 0
                    || (outline_r > 0 && style.outline_color >> 24 != 0));
            let coverage = needs_coverage.then(|| self.text_engine.coverage_for(g));
            let cov = coverage.as_deref().unwrap_or(raster);

            // 1) 投影：偏移副本先画（复用本字形覆盖掩码，不新增图集条目；负偏移合法）。
            //    颜色 alpha 为 0 时与 `effects.rs` 同口径退化为不透明黑。
            if has_shadow {
                let shadow_color = if style.shadow_color >> 24 != 0 {
                    style.shadow_color
                } else {
                    0xFF00_0000
                };
                let layer = LayerBitmap {
                    gid: cov_gid,
                    rect: {
                        let mut r = compressed_mask_rect(MaskRect {
                            origin: [origin_x, origin_y],
                            glyph: [g.x, g.y],
                            mask: [cov.width as f32, cov.height as f32],
                            scale_x: g.scale_x,
                            expand_px: 0.0,
                            fit_scale,
                        });
                        r[0] += shadow_dx;
                        r[1] += shadow_dy;
                        r
                    },
                    width: cov.width,
                    height: cov.height,
                    data: &cov.data,
                };
                if !self.emit_coverage_layer(&layer, shadow_color, &eff_clip, paint, sink) {
                    note_effect_fallback(sink.report);
                }
            }

            // 2) 发光：多层外扩，从外到内半径递减、alpha 递增（≈ 柔边光晕）。
            //    颜色取 `outline_color`（FrameIR §17.3 无独立 glow_color）；其 alpha 为 0 时用本体色。
            if glow_r > 0 {
                for &(num, layer_alpha) in &GLOW_LAYERS {
                    let r = (glow_r * num + 2) / 3; // ceil(glow_r * num / 3)
                    let color = scale_color_alpha(glow_color, layer_alpha);
                    if color >> 24 == 0 {
                        continue;
                    }
                    let mask = self.text_engine.dilated_raster(g, r);
                    if mask.width == 0 || mask.height == 0 {
                        note_effect_fallback(sink.report);
                        continue;
                    }
                    let layer_gid = effect_atlas_id(cov_gid, r as u16);
                    let layer = LayerBitmap {
                        gid: layer_gid,
                        rect: compressed_mask_rect(MaskRect {
                            origin: [origin_x, origin_y],
                            glyph: [g.x, g.y],
                            mask: [mask.width as f32, mask.height as f32],
                            scale_x: g.scale_x,
                            expand_px: r as f32,
                            fit_scale,
                        }),
                        width: mask.width,
                        height: mask.height,
                        data: &mask.data,
                    };
                    if !self.emit_coverage_layer(&layer, color, &eff_clip, paint, sink) {
                        note_effect_fallback(sink.report);
                    }
                }
            }

            // 3) 描边：外扩 outline_px 的掩码先画，填充层随后盖住内部 → 外侧描边。
            if outline_r > 0 && style.outline_color >> 24 != 0 {
                let mask = self.text_engine.dilated_raster(g, outline_r);
                if mask.width != 0 && mask.height != 0 {
                    let layer_gid = effect_atlas_id(cov_gid, outline_r as u16);
                    let layer = LayerBitmap {
                        gid: layer_gid,
                        rect: compressed_mask_rect(MaskRect {
                            origin: [origin_x, origin_y],
                            glyph: [g.x, g.y],
                            mask: [mask.width as f32, mask.height as f32],
                            scale_x: g.scale_x,
                            expand_px: outline_r as f32,
                            fit_scale,
                        }),
                        width: mask.width,
                        height: mask.height,
                        data: &mask.data,
                    };
                    if !self.emit_coverage_layer(
                        &layer,
                        style.outline_color,
                        &eff_clip,
                        paint,
                        sink,
                    ) {
                        note_effect_fallback(sink.report);
                    }
                } else {
                    note_effect_fallback(sink.report);
                }
            }

            // 4) 填充本体（垫在所有效果层之上）：LCD 模式逐通道混合，其余走灰度覆盖度。
            //    粗体与普通字形的光栅尺寸一致，不再需要额外外移落点；斜体/缩放已在光栅阶段完成。
            let fill_rect = [
                sx(g.x),
                sy(g.y),
                sw(raster.width as f32 * g.scale_x),
                raster.height as f32,
            ];
            let filled = if use_lcd {
                let layer = LayerBitmap {
                    gid,
                    rect: fill_rect,
                    width: raster.width,
                    height: raster.height,
                    data: &raster.data,
                };
                self.emit_lcd_glyph_layer(&layer, color_argb, &eff_clip, paint, sink)
            } else {
                let layer = LayerBitmap {
                    gid: cov_gid,
                    rect: fill_rect,
                    width: cov.width,
                    height: cov.height,
                    data: &cov.data,
                };
                self.emit_coverage_layer(&layer, color_argb, &eff_clip, paint, sink)
            };
            if filled {
                sink.report.glyphs += 1;
            } else {
                note_effect_fallback(sink.report);
            }
        }
    }

    /// 装饰线阶段：横排按请求族逐行度量（无度量时整盒兜底），竖排按列几何内缩防行盒裁边。
    fn emit_text_decorations(
        &mut self,
        layout: &TextLayout,
        pass: TextPass<'_>,
        has_visible_glyph: bool,
        sink: &mut EmitSink<'_>,
    ) {
        let style = pass.style;
        let color_argb = pass.color_argb;
        let paint = pass.paint;
        let RunPlacement {
            origin_x,
            origin_y,
            fit_scale,
        } = pass.place;
        let sx = |x: f32| origin_x + x * fit_scale;
        let sy = |y: f32| (origin_y + y).round();
        let sw = |w: f32| w * fit_scale;
        let eff_clip = *pass.clip;
        let size_px = style.size_q as f32 / 16.0;
        // 5) 下划线/删除线/上划线：旧 Canvas Paint 的 underline/strike 位 + FrameIR OVERLINE。
        // 横排按请求族字体度量逐行画；竖排按列度量画纵向线，不再退回整盒单线。
        let bounds = layout.bounds;
        let line_flags = text_style_flags::UNDERLINE
            | text_style_flags::STRIKETHROUGH
            | text_style_flags::OVERLINE;
        if has_visible_glyph && style.flags & line_flags != 0 {
            if !layout.vertical_rules.is_empty() {
                for rule in &layout.vertical_rules {
                    let thickness = rule.stroke_size.max(1.0);
                    let y0 = sy(rule.top);
                    let len = rule.bottom - rule.top;
                    if len <= 0.0 {
                        continue;
                    }
                    if style.flags & text_style_flags::UNDERLINE != 0 {
                        // 竖排 underline 贴列右缘内侧，行盒 clip 恰好到列右缘：画在缘外会被
                        // 整条裁掉（此前 sx(underline_x)+向右侧伸出版宽）。
                        self.emit_text_solid(
                            [sx(rule.underline_x) - thickness, y0, thickness, len],
                            color_argb,
                            &eff_clip,
                            paint,
                            sink,
                        );
                    }
                    if style.flags & text_style_flags::STRIKETHROUGH != 0 {
                        self.emit_text_solid(
                            [sx(rule.strikeout_x) - thickness * 0.5, y0, thickness, len],
                            color_argb,
                            &eff_clip,
                            paint,
                            sink,
                        );
                    }
                    if style.flags & text_style_flags::OVERLINE != 0 {
                        // 由 underline_x = col_x + col_w、strikeout_x = col_x + col_w/2 反推列左缘。
                        let col_x = 2.0 * rule.strikeout_x - rule.underline_x;
                        self.emit_text_solid(
                            [sx(col_x), y0, thickness, len],
                            color_argb,
                            &eff_clip,
                            paint,
                            sink,
                        );
                    }
                }
            } else {
                let fallback;
                let rules: &[LineRuleMetrics] = if layout.line_rules.is_empty() {
                    // 无逐行度量的兜底：整盒一条，基线用盒内 0.88 比例近似。
                    let thickness = (size_px / 18.0).max(1.0);
                    let ascent = bounds[3] * 0.88;
                    fallback = [LineRuleMetrics {
                        left: bounds[0],
                        right: bounds[0] + bounds[2],
                        baseline: bounds[1] + ascent - thickness,
                        ascent,
                        underline_offset: 0.0,
                        strikeout_offset: -bounds[3] * 0.33,
                        stroke_size: thickness,
                    }];
                    &fallback
                } else {
                    &layout.line_rules
                };
                for rule in rules {
                    let x0 = sx(rule.left);
                    let x1 = sx(rule.right);
                    let w = sw(rule.right - rule.left);
                    let thickness = rule.stroke_size.max(1.0);
                    if !(x1 > x0) || w <= 0.0 {
                        continue;
                    }
                    if style.flags & text_style_flags::UNDERLINE != 0 {
                        let y = sy(rule.baseline + rule.underline_offset);
                        self.emit_text_solid(
                            [x0, y, w, thickness],
                            color_argb,
                            &eff_clip,
                            paint,
                            sink,
                        );
                    }
                    if style.flags & text_style_flags::STRIKETHROUGH != 0 {
                        let y = sy(rule.baseline + rule.strikeout_offset);
                        self.emit_text_solid(
                            [x0, y, w, thickness],
                            color_argb,
                            &eff_clip,
                            paint,
                            sink,
                        );
                    }
                    if style.flags & text_style_flags::OVERLINE != 0 {
                        let y = sy(rule.baseline - rule.ascent - thickness - 1.0);
                        self.emit_text_solid(
                            [x0, y, w, thickness],
                            color_argb,
                            &eff_clip,
                            paint,
                            sink,
                        );
                    }
                }
            }
        }
    }

    /// Ruby 注音阶段：按 cluster 几何取基字范围，在基线上方/竖排右侧排一行小号注音并发射。
    fn emit_ruby_annotations(
        &mut self,
        ctx: RubyEmitCtx<'_, '_>,
        spec: &RunSpec<'_>,
        pass: TextPass<'_>,
        sink: &mut EmitSink<'_>,
    ) {
        let RubyEmitCtx {
            frame,
            ri,
            layout,
            run,
            has_visible_glyph,
        } = ctx;
        let style = pass.style;
        let paint = pass.paint;
        let RunPlacement {
            origin_x,
            origin_y,
            fit_scale: _,
        } = pass.place;
        let size_px = style.size_q as f32 / 16.0;
        // 6) Ruby 注音（FrameIR v3 富文本段）：按 base 字节区间取 cluster 几何，在基线上方
        // 居中排一行小号注释。旧 Canvas 没有 ruby；这是新渲染层的富文本能力。
        if has_visible_glyph && frame.ruby_count() > 0 {
            let pool = frame.text_pool();
            for rbi in 0..frame.ruby_count() {
                let ruby = frame.ruby(rbi);
                if ruby.run_index as usize != ri || ruby.base_len == 0 || ruby.anno_len == 0 {
                    continue;
                }
                let a0 = ruby.anno_off as usize;
                let a1 = a0.saturating_add(ruby.anno_len as usize);
                let Some(anno) = pool.get(a0..a1).and_then(|b| std::str::from_utf8(b).ok()) else {
                    continue;
                };
                let base_start = ruby.base_off;
                let base_end = ruby.base_off.saturating_add(ruby.base_len);
                let mut bx0 = f32::INFINITY;
                let mut bx1 = f32::NEG_INFINITY;
                let mut by0 = f32::INFINITY;
                let mut by1 = f32::NEG_INFINITY;
                for span in &layout.cluster_spans {
                    if span.end > base_start && span.start < base_end {
                        bx0 = bx0.min(span.x0);
                        bx1 = bx1.max(span.x1);
                        by0 = by0.min(span.y0);
                        by1 = by1.max(span.y1);
                    }
                }
                if !bx0.is_finite() || !(bx1 > bx0) {
                    bx0 = layout.bounds[0];
                    bx1 = layout.bounds[0] + layout.bounds[2];
                    by0 = layout.bounds[1];
                    by1 = layout.bounds[1] + layout.bounds[3];
                }
                // cluster 几何是相对盒左上角的（CAP-50），ruby 盒子要加回屏幕原点。
                bx0 += origin_x;
                bx1 += origin_x;
                by0 += origin_y;
                by1 += origin_y;
                let permille = if ruby.size_permille == 0 {
                    500u32
                } else {
                    u32::from(ruby.size_permille)
                };
                let anno_size = (size_px * permille as f32 / 1000.0).max(4.0);
                let anno_lh = anno_size * 1.25;
                let anno_box = if spec.vertical {
                    [bx1 + 2.0, by0, anno_lh * 2.0, (by1 - by0).max(anno_lh)]
                } else {
                    [bx0, by0 - anno_lh - 1.0, (bx1 - bx0).max(1.0), anno_lh]
                };
                let anno_spec = crate::text_engine::RunSpec {
                    text: anno,
                    box_: anno_box,
                    font_id: style.font_id,
                    size_px: anno_size,
                    weight: style.weight,
                    italic: spec.italic,
                    letter_spacing: 0.0,
                    line_height: Some(anno_lh),
                    wrap: 2,
                    align: 1,
                    max_lines: Some(1),
                    ellipsis: false,
                    balance: false,
                    pretty: false,
                    rtl: spec.rtl,
                    first_indent: 0.0,
                    hanging_indent: 0.0,
                    tab_stop: spec.tab_stop,
                    features_on: spec.features_on,
                    features_off: spec.features_off,
                    vertical: false,
                    fit_box: false,
                    lcd_subpixel: false,
                    cell_advances_px: None,
                };
                let Ok(anno_layout) = self.text_engine.layout(&anno_spec) else {
                    continue;
                };
                // anno_layout 同样相对 `anno_box` 左上角（CAP-50），加回 `anno_box[0..2]`。
                let anno_ox = anno_box[0];
                let anno_oy = anno_box[1];
                for g in &anno_layout.glyphs {
                    let raster = &g.raster;
                    if raster.width == 0 || raster.height == 0 {
                        continue;
                    }
                    let gid = glyph_atlas_id(GlyphAtlasKey::of(g, raster.subpixel));
                    let rect = [
                        (anno_ox + g.x).round(),
                        (anno_oy + g.y).round(),
                        g.raster.width as f32 * g.scale_x,
                        g.raster.height as f32,
                    ];
                    // ruby 注音按基线抬升到盒顶之上，不吃行盒裁剪（只受帧显式 clip 约束）。
                    if raster.color {
                        let layer = LayerBitmap {
                            gid,
                            rect,
                            width: raster.width,
                            height: raster.height,
                            data: &raster.data,
                        };
                        self.emit_color_glyph_layer(&layer, &run.clip, paint, sink);
                    } else {
                        let layer = LayerBitmap {
                            gid,
                            rect,
                            width: raster.width,
                            height: raster.height,
                            data: &raster.data,
                        };
                        self.emit_coverage_layer(&layer, run.color_argb, &run.clip, paint, sink);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        can_extend_text_run, compressed_mask_rect, effect_atlas_id, glyph_atlas_id,
        scale_color_alpha, GlyphAtlasKey, MaskRect,
    };
    use crate::{Run, Slot};

    /// 同一字形只要亚像素分箱 / 斜体 / flags 不同，图集键必须不同：
    /// 撞槽位时后到的光栅会直接命中旧条目（不上传），屏幕上就会画成别的分箱/直立体。
    #[test]
    fn glyph_atlas_id_separates_subpixel_bins_italic_and_flags() {
        let base_key = GlyphAtlasKey {
            font_id: 7,
            glyph_id: 42,
            size_px: 24.0,
            weight: 400,
            rotated: false,
            italic: false,
            x_bin: 0,
            y_bin: 0,
            flags: 0,
            lcd: false,
            raster_scale_bits: 1.0f32.to_bits(),
        };
        let base = glyph_atlas_id(base_key);
        assert_eq!(base, glyph_atlas_id(base_key), "同输入必须稳定");
        for (name, got) in [
            (
                "x_bin",
                glyph_atlas_id(GlyphAtlasKey {
                    x_bin: 2,
                    ..base_key
                }),
            ),
            (
                "y_bin",
                glyph_atlas_id(GlyphAtlasKey {
                    y_bin: 3,
                    ..base_key
                }),
            ),
            (
                "italic",
                glyph_atlas_id(GlyphAtlasKey {
                    italic: true,
                    ..base_key
                }),
            ),
            (
                "flags",
                glyph_atlas_id(GlyphAtlasKey {
                    flags: 1,
                    ..base_key
                }),
            ),
            (
                "rotated",
                glyph_atlas_id(GlyphAtlasKey {
                    rotated: true,
                    ..base_key
                }),
            ),
            (
                "weight",
                glyph_atlas_id(GlyphAtlasKey {
                    weight: 700,
                    ..base_key
                }),
            ),
            (
                "glyph",
                glyph_atlas_id(GlyphAtlasKey {
                    glyph_id: 43,
                    ..base_key
                }),
            ),
            (
                "lcd",
                glyph_atlas_id(GlyphAtlasKey {
                    lcd: true,
                    ..base_key
                }),
            ),
            (
                "raster_scale",
                glyph_atlas_id(GlyphAtlasKey {
                    raster_scale_bits: 0.867f32.to_bits(),
                    ..base_key
                }),
            ),
        ] {
            assert_ne!(base, got, "{name} 必须改变图集键");
        }
    }

    #[test]
    fn effect_atlas_id_separates_radius_from_fill_slot() {
        let base = glyph_atlas_id(GlyphAtlasKey {
            font_id: 7,
            glyph_id: 42,
            size_px: 24.0,
            weight: 400,
            rotated: false,
            italic: false,
            x_bin: 0,
            y_bin: 0,
            flags: 0,
            lcd: false,
            raster_scale_bits: 1.0f32.to_bits(),
        });
        assert_eq!(effect_atlas_id(base, 3), effect_atlas_id(base, 3));
        assert_ne!(effect_atlas_id(base, 3), base);
        assert_ne!(effect_atlas_id(base, 3), effect_atlas_id(base, 4));
        assert_eq!(scale_color_alpha(0xFF00_FF00, 0.5), 0x8000_FF00);
        assert_eq!(scale_color_alpha(0x0000_FF00, 0.5) >> 24, 0);
        // 0 倍 → 全透明；>1 倍饱和到 0xFF。
        assert_eq!(scale_color_alpha(0x8000_FF00, 0.0), 0x0000_FF00);
        assert_eq!(scale_color_alpha(0x8000_FF00, 4.0), 0xFF00_FF00);
    }

    #[test]
    fn grayscale_and_color_glyphs_never_extend_lcd_run() {
        let slot = Slot::Atlas {
            page: 0,
            linear: false,
        };
        let lcd_run = Run {
            slot,
            start: 0,
            end: 4,
            lcd: Some(0x00FF_FFFF),
        };
        let gray_run = Run {
            slot,
            start: 4,
            end: 6,
            lcd: None,
        };
        assert!(!can_extend_text_run(Some(slot), Some(&lcd_run), slot));
        assert!(can_extend_text_run(Some(slot), Some(&gray_run), slot));
        assert!(!can_extend_text_run(None, Some(&gray_run), slot));
        let other = Slot::Atlas {
            page: 1,
            linear: false,
        };
        assert!(!can_extend_text_run(Some(slot), Some(&gray_run), other));
    }

    #[test]
    fn compressed_cell_scales_effect_mask_width_and_horizontal_expansion_together() {
        let mask = |origin: [f32; 2],
                    glyph: [f32; 2],
                    size: [f32; 2],
                    scale_x: f32,
                    expand: f32,
                    fit: f32| {
            compressed_mask_rect(MaskRect {
                origin,
                glyph,
                mask: size,
                scale_x,
                expand_px: expand,
                fit_scale: fit,
            })
        };
        // 普通字形 scale_x=1：与旧公式逐值一致。
        assert_eq!(
            mask([0.0, 0.0], [100.0, 20.0], [30.0, 24.0], 1.0, 3.0, 1.0),
            [97.0, 17.0, 30.0, 24.0]
        );
        // 格位压缩 0.5：填充本体宽 30*0.5=15；外扩 3px 的掩码也必须只有 15 宽，
        // 左偏移按 3*0.5=1.5 而不是原 3，才对称包住压缩后的字形。
        let outline = mask([0.0, 0.0], [100.0, 20.0], [30.0, 24.0], 0.5, 3.0, 1.0);
        assert_eq!(outline, [98.5, 17.0, 15.0, 24.0]);
        let fill_width = 30.0 * 0.5;
        assert_eq!(fill_width, 15.0);
        assert_eq!(
            outline[2], fill_width,
            "mask must not stay at original 30px width"
        );
        // 投影无外扩但同样随格位压缩；偏移 shadow_dx 由调用方额外加到 x。
        let shadow = mask([0.0, 0.0], [100.0, 20.0], [30.0, 24.0], 0.5, 0.0, 1.0);
        assert_eq!(shadow, [100.0, 20.0, 15.0, 24.0]);
        // 整盒 fit_box 再次等比缩放时，外扩的水平位移也吃 fit_scale，垂直位移不重复缩放。
        assert_eq!(
            mask([10.0, 5.0], [100.0, 20.0], [30.0, 24.0], 0.5, 4.0, 0.5),
            [59.0, 21.0, 7.5, 24.0]
        );
    }
}
