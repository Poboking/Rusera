//! 文本实例的原子发射层：图集层（R8 覆盖 / RGBA 彩色 / LCD 三通道）与实心装饰线实例。
//! 被父模块 	ext_draw 的 mit_text_run 调用；组混合状态与游标用参数对象传递。

use super::*;

#[derive(Clone, Copy, Debug)]
pub(crate) struct GroupPaint {
    pub alpha: f32,
    pub additive: bool,
    pub premul: bool,
}

impl Default for GroupPaint {
    fn default() -> Self {
        Self {
            alpha: 1.0,
            additive: false,
            premul: false,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct LayerBitmap<'a> {
    pub(super) gid: u64,
    pub(super) rect: [f32; 4],
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) data: &'a [u8],
}

pub(crate) struct EmitSink<'a> {
    pub inst_idx: &'a mut u32,
    pub cur_slot: &'a mut Option<Slot>,
    pub report: &'a mut TextDrawReport,
}

impl<'a> EmitSink<'a> {
    pub(super) fn new(
        inst_idx: &'a mut u32,
        cur_slot: &'a mut Option<Slot>,
        report: &'a mut TextDrawReport,
    ) -> Self {
        Self {
            inst_idx,
            cur_slot,
            report,
        }
    }
}
/// 按比例缩放颜色 alpha（ARGB 直通 alpha），用于发光层的多层递减。
pub(super) fn scale_color_alpha(color: u32, factor: f32) -> u32 {
    let a = ((color >> 24) & 0xFF) as f32;
    let scaled = (a * factor).round().clamp(0.0, 255.0) as u32;
    (color & 0x00FF_FFFF) | (scaled << 24)
}

/// 普通覆盖率/彩色字形实例只能追加到同纹理且非 LCD 的 run；LCD run 必须独立。
pub(super) fn can_extend_text_run(cur_slot: Option<Slot>, last: Option<&Run>, slot: Slot) -> bool {
    cur_slot == Some(slot) && matches!(last, Some(run) if run.lcd.is_none() && run.slot == slot)
}

impl Canvas {
    /// 发射一个 R8 覆盖层实例（字形填充 / 投影副本 / 描边 / 发光层共用）：
    /// 图集按 `gid` 缓存（首帧新条目计入 `report.uploaded`），同页实例续写当前纹理 run。
    /// 返回是否真的发射（图集满导致 insert 失败时为 false）。
    pub(super) fn emit_coverage_layer(
        &mut self,
        bmp: &LayerBitmap<'_>,
        color: u32,
        clip: &Clip,
        paint: GroupPaint,
        sink: &mut EmitSink<'_>,
    ) -> bool {
        let LayerBitmap {
            gid,
            rect,
            width,
            height,
            data,
        } = *bmp;
        let GroupPaint {
            alpha,
            additive,
            premul,
        } = paint;
        let EmitSink {
            inst_idx,
            cur_slot,
            report,
        } = sink;
        let inst_idx = &mut **inst_idx;
        let cur_slot = &mut **cur_slot;
        let report = &mut **report;
        let fresh = !self.atlas.contains(gid);
        let Some((page, atlas_rect)) = self.atlas.insert(gid, width, height, AtlasFormat::R8, data)
        else {
            return false;
        };
        let (u0, v0, u1, v1) = self.atlas.uv(&atlas_rect);
        let inst = InstSpec::new(rect, [u0, v0, u1, v1], color, gmode::COVERAGE)
            .clip(clip)
            .group(alpha, additive, premul);
        push_inst(&mut self.scratch, inst);
        let slot = Slot::Atlas {
            page,
            linear: false,
        };
        if can_extend_text_run(*cur_slot, self.runs.last(), slot) {
            if let Some(last) = self.runs.last_mut() {
                last.end = *inst_idx + 1;
            }
        } else {
            self.runs.push(Run {
                slot,
                start: *inst_idx,
                end: *inst_idx + 1,
                lcd: None,
            });
            *cur_slot = Some(slot);
        }
        *inst_idx += 1;
        if fresh {
            report.uploaded += 1;
        }
        true
    }

    /// 发射彩色字形（RGBA 直通 alpha）实例：保留字形自带颜色，不乘 run 颜色。
    /// 仅投影/描边/发光等基于覆盖掩码的效果跳过（彩色 COLR/emoji 无单通道掩码）。
    pub(super) fn emit_color_glyph_layer(
        &mut self,
        bmp: &LayerBitmap<'_>,
        clip: &Clip,
        paint: GroupPaint,
        sink: &mut EmitSink<'_>,
    ) -> bool {
        let LayerBitmap {
            gid,
            rect,
            width,
            height,
            data,
        } = *bmp;
        let GroupPaint {
            alpha,
            additive,
            premul,
        } = paint;
        let EmitSink {
            inst_idx,
            cur_slot,
            report,
        } = sink;
        let inst_idx = &mut **inst_idx;
        let cur_slot = &mut **cur_slot;
        let report = &mut **report;
        let need = width as usize * height as usize * 4;
        if data.len() < need {
            return false;
        }
        let fresh = !self.atlas.contains(gid);
        let Some((page, atlas_rect)) =
            self.atlas
                .insert(gid, width, height, AtlasFormat::Rgba8, &data[..need])
        else {
            return false;
        };
        let (u0, v0, u1, v1) = self.atlas.uv(&atlas_rect);
        let inst = InstSpec::new(rect, [u0, v0, u1, v1], 0xFFFF_FFFF, gmode::COLOR_GLYPH)
            .clip(clip)
            .group(alpha, additive, premul);
        push_inst(&mut self.scratch, inst);
        let slot = Slot::Atlas {
            page,
            linear: false,
        };
        if can_extend_text_run(*cur_slot, self.runs.last(), slot) {
            if let Some(last) = self.runs.last_mut() {
                last.end = *inst_idx + 1;
            }
        } else {
            self.runs.push(Run {
                slot,
                start: *inst_idx,
                end: *inst_idx + 1,
                lcd: None,
            });
            *cur_slot = Some(slot);
        }
        *inst_idx += 1;
        if fresh {
            report.uploaded += 1;
        }
        true
    }

    /// 发射 LCD RGB 亚像素字形实例：图集三通道是 R/G/B 子像素覆盖率。
    /// 同槽同文字 RGB 的连续字形合并为同一 run；记录文字 RGB 供管线 `set_blend_constant`。
    pub(super) fn emit_lcd_glyph_layer(
        &mut self,
        bmp: &LayerBitmap<'_>,
        color: u32,
        clip: &Clip,
        paint: GroupPaint,
        sink: &mut EmitSink<'_>,
    ) -> bool {
        let LayerBitmap {
            gid,
            rect,
            width,
            height,
            data,
        } = *bmp;
        let alpha = paint.alpha;
        let EmitSink {
            inst_idx,
            cur_slot,
            report,
        } = sink;
        let inst_idx = &mut **inst_idx;
        let cur_slot = &mut **cur_slot;
        let report = &mut **report;
        let need = width as usize * height as usize * 3;
        if data.len() < need {
            return false;
        }
        let fresh = !self.atlas.contains(gid);
        let Some((page, atlas_rect)) =
            self.atlas
                .insert(gid, width, height, AtlasFormat::Subpixel, &data[..need])
        else {
            return false;
        };
        let (u0, v0, u1, v1) = self.atlas.uv(&atlas_rect);
        let inst = InstSpec::new(rect, [u0, v0, u1, v1], color, gmode::LCD_GLYPH)
            .clip(clip)
            .group(alpha, false, false);
        push_inst(&mut self.scratch, inst);
        let slot = Slot::Atlas {
            page,
            linear: false,
        };
        let rgb = color & 0x00FF_FFFF;
        let merged = match self.runs.last_mut() {
            Some(last) if last.slot == slot && last.lcd == Some(rgb) => {
                last.end = *inst_idx + 1;
                true
            }
            _ => false,
        };
        if !merged {
            self.runs.push(Run {
                slot,
                start: *inst_idx,
                end: *inst_idx + 1,
                lcd: Some(rgb),
            });
        }
        // LCD 段走独立管线，后续普通/实心实例不得续写进来。
        *cur_slot = None;
        *inst_idx += 1;
        if fresh {
            report.uploaded += 1;
        }
        true
    }

    /// 发射文本实心装饰线（下划线/删除线）：始终走普通管线，必要时另起一段普通 run。
    pub(super) fn emit_text_solid(
        &mut self,
        rect: [f32; 4],
        color: u32,
        clip: &Clip,
        paint: GroupPaint,
        sink: &mut EmitSink<'_>,
    ) {
        let GroupPaint {
            alpha,
            additive,
            premul,
        } = paint;
        let EmitSink {
            inst_idx, cur_slot, ..
        } = sink;
        let inst_idx = &mut **inst_idx;
        let cur_slot = &mut **cur_slot;
        let inst = InstSpec::new(rect, [0.0, 0.0, 0.0, 0.0], color, gmode::SOLID)
            .clip(clip)
            .group(alpha, additive, premul);
        push_inst(&mut self.scratch, inst);
        let extend_normal = self
            .runs
            .last()
            .is_some_and(|r| r.lcd.is_none() && *cur_slot == Some(r.slot));
        if extend_normal {
            if let Some(last) = self.runs.last_mut() {
                last.end = *inst_idx + 1;
            }
        } else {
            let slot = self.runs.last().map(|r| r.slot).unwrap_or(Slot::Atlas {
                page: 0,
                linear: false,
            });
            self.runs.push(Run {
                slot,
                start: *inst_idx,
                end: *inst_idx + 1,
                lcd: None,
            });
            *cur_slot = Some(slot);
        }
        *inst_idx += 1;
    }
}
