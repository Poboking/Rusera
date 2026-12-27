//! 文本段类型与编解码：样式 flags、`TextStyle` / `TextRun` / `Ruby` 及其 wire 编解码。

use super::*;

/// v3 文本样式 flags 位（CONTRACT-WGPU-RENDER §17.3，位次冻结）。
pub mod text_style_flags {
    /// bit0 斜体。
    pub const ITALIC: u32 = 1 << 0;
    /// bit1 下划线。
    pub const UNDERLINE: u32 = 1 << 1;
    /// bit2 删除线。
    pub const STRIKETHROUGH: u32 = 1 << 2;
    /// bit3 上划线。
    pub const OVERLINE: u32 = 1 << 3;
    /// bit4 省略号。
    pub const ELLIPSIS: u32 = 1 << 4;
    /// bit5 竖排。
    pub const VERTICAL: u32 = 1 << 5;
    /// bit6 RTL 基准。
    pub const RTL: u32 = 1 << 6;
    /// bit7 两端对齐。
    pub const JUSTIFY: u32 = 1 << 7;
    /// bit8 balance。
    pub const BALANCE: u32 = 1 << 8;
    /// bit9 pretty。
    pub const PRETTY: u32 = 1 << 9;
}

/// v3 文本样式 reserved `extra` 字段位（保留区首次启用位，其余位仍为 0）。
pub mod text_style_extra {
    /// bit0：单字形 run 的覆盖图横向缩放到 `TextRun.box.w`（等价旧 Canvas `textScaleX`）。
    pub const FIT_BOX: u32 = 1 << 0;
    /// bit1：请求 LCD RGB 亚像素字形（R/G/B 子像素覆盖率分别混合）。
    /// 默认关闭以保持旧 Canvas 灰度抗锯齿的同口径；需要更高横向清晰度或后续二游级 UI
    /// 文字时由编码侧显式打开。
    pub const LCD_SUBPIXEL: u32 = 1 << 1;
}

/// v3 文本 run flags 位（§17.4）。
pub mod text_run_flags {
    /// bit0 = 渲染侧负责断行；0 = 编码侧已断好、逐行一条 run（不得二次折行）。
    pub const WRAP: u16 = 1 << 0;
}

/// v3 文本样式表条目（**定长 64 B**，CONTRACT-WGPU-RENDER §17.3）。
///
/// 所有数值字段按合同偏移编解码；`size_q` 单位 1/16 px，**0 = 非法**（解码整帧丢弃）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStyle {
    pub font_id: u32,
    pub size_q: u16,
    pub weight: u16,
    pub letter_spacing_q: i16,
    pub line_height_q: u16,
    pub features_on: u32,
    pub features_off: u32,
    pub lang: [u8; 4],
    pub script: [u8; 4],
    pub flags: u32,
    pub align: u8,
    pub wrap: u8,
    pub max_lines: u16,
    pub first_indent_q: i16,
    pub hanging_indent_q: i16,
    pub outline_px: u8,
    pub glow_px: u8,
    pub shadow_dx: i8,
    pub shadow_dy: i8,
    pub outline_color: u32,
    pub shadow_color: u32,
    pub tab_stop_q: u16,
    pub pad0: u16,
    pub extra: u32,
    pub pad1: u32,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            font_id: 0,
            size_q: 0,
            weight: 400,
            letter_spacing_q: 0,
            line_height_q: 0,
            features_on: 0,
            features_off: 0,
            lang: [0; 4],
            script: [0; 4],
            flags: 0,
            align: 0,
            wrap: 0,
            max_lines: 0,
            first_indent_q: 0,
            hanging_indent_q: 0,
            outline_px: 0,
            glow_px: 0,
            shadow_dx: 0,
            shadow_dy: 0,
            outline_color: 0,
            shadow_color: 0,
            tab_stop_q: 0,
            pad0: 0,
            extra: 0,
            pad1: 0,
        }
    }
}

impl TextStyle {
    pub fn encode(&self, out: &mut Vec<u8>) {
        put_u32(out, self.font_id); // 0
        put_u16(out, self.size_q); // 4
        put_u16(out, self.weight); // 6
        put_u16(out, self.letter_spacing_q as u16); // 8
        put_u16(out, self.line_height_q); // 10
        put_u32(out, self.features_on); // 12
        put_u32(out, self.features_off); // 16
        out.extend_from_slice(&self.lang); // 20
        out.extend_from_slice(&self.script); // 24
        put_u32(out, self.flags); // 28
        out.push(self.align); // 32
        out.push(self.wrap); // 33
        put_u16(out, self.max_lines); // 34
        put_u16(out, self.first_indent_q as u16); // 36
        put_u16(out, self.hanging_indent_q as u16); // 38
        out.push(self.outline_px); // 40
        out.push(self.glow_px); // 41
        out.push(self.shadow_dx as u8); // 42
        out.push(self.shadow_dy as u8); // 43
        put_u32(out, self.outline_color); // 44
        put_u32(out, self.shadow_color); // 48
        put_u16(out, self.tab_stop_q); // 52
        put_u16(out, self.pad0); // 54
        put_u32(out, self.extra); // 56
        put_u32(out, self.pad1); // 60
    }

    pub(crate) fn decode(b: &[u8]) -> Self {
        Self {
            font_id: rd_u32(b, 0),
            size_q: rd_u16(b, 4),
            weight: rd_u16(b, 6),
            letter_spacing_q: rd_u16(b, 8) as i16,
            line_height_q: rd_u16(b, 10),
            features_on: rd_u32(b, 12),
            features_off: rd_u32(b, 16),
            lang: [b[20], b[21], b[22], b[23]],
            script: [b[24], b[25], b[26], b[27]],
            flags: rd_u32(b, 28),
            align: b[32],
            wrap: b[33],
            max_lines: rd_u16(b, 34),
            first_indent_q: rd_u16(b, 36) as i16,
            hanging_indent_q: rd_u16(b, 38) as i16,
            outline_px: b[40],
            glow_px: b[41],
            shadow_dx: b[42] as i8,
            shadow_dy: b[43] as i8,
            outline_color: rd_u32(b, 44),
            shadow_color: rd_u32(b, 48),
            tab_stop_q: rd_u16(b, 52),
            pad0: rd_u16(b, 54),
            extra: rd_u32(b, 56),
            pad1: rd_u32(b, 60),
        }
    }
}

/// v4/v5 文本 run（**定长 60 B** = v3 的 40 B + 尾部 `clip` 20 B）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextRun {
    /// 逻辑坐标盒 `[x, y, w, h]`；`w <= 0` = 水平不约束（逐行 run 口径）。
    pub box_: [f32; 4],
    pub str_off: u32,
    pub str_len: u32,
    pub style_id: u32,
    pub color_argb: u32,
    pub flags: u16,
    pub pad: u16,
    pub pad2: u32,
    /// v4 追加：画布空间圆角裁剪盒（与实例 clip 同口径）；[`Clip::NONE`] = 不裁剪。
    pub clip: Clip,
}

impl TextRun {
    pub fn encode(&self, out: &mut Vec<u8>) {
        for v in self.box_ {
            put_f32(out, v); // 0..16
        }
        put_u32(out, self.str_off); // 16
        put_u32(out, self.str_len); // 20
        put_u32(out, self.style_id); // 24
        put_u32(out, self.color_argb); // 28
        put_u16(out, self.flags); // 32
        put_u16(out, self.pad); // 34
        put_u32(out, self.pad2); // 36
        self.clip.encode(out); // 40..60
    }

    pub(crate) fn decode(b: &[u8]) -> Self {
        Self {
            box_: [
                rd_f32(b, wire::text_run::BOX_X),
                rd_f32(b, wire::text_run::BOX_Y),
                rd_f32(b, wire::text_run::BOX_W),
                rd_f32(b, wire::text_run::BOX_H),
            ],
            str_off: rd_u32(b, wire::text_run::STR_OFF),
            str_len: rd_u32(b, wire::text_run::STR_LEN),
            style_id: rd_u32(b, wire::text_run::STYLE_ID),
            color_argb: rd_u32(b, wire::text_run::COLOR_ARGB),
            flags: rd_u16(b, wire::text_run::FLAGS),
            pad: rd_u16(b, wire::text_run::PAD),
            pad2: rd_u32(b, wire::text_run::PAD2),
            clip: Clip::decode(&b[wire::text_run::CLIP..wire::text_run::CLIP + 20]),
        }
    }
}

/// v3 注音条目（**定长 24 B**，CONTRACT-WGPU-RENDER §17.5）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ruby {
    pub run_index: u32,
    /// run 内字节相对偏移（基文）。
    pub base_off: u32,
    pub base_len: u32,
    /// 字符串池绝对偏移（注音文本）。
    pub anno_off: u32,
    pub anno_len: u32,
    pub size_permille: u16,
    pub pad: u16,
}

impl Ruby {
    pub fn encode(&self, out: &mut Vec<u8>) {
        put_u32(out, self.run_index); // 0
        put_u32(out, self.base_off); // 4
        put_u32(out, self.base_len); // 8
        put_u32(out, self.anno_off); // 12
        put_u32(out, self.anno_len); // 16
        put_u16(out, self.size_permille); // 20
        put_u16(out, self.pad); // 22
    }

    pub(crate) fn decode(b: &[u8]) -> Self {
        Self {
            run_index: rd_u32(b, 0),
            base_off: rd_u32(b, 4),
            base_len: rd_u32(b, 8),
            anno_off: rd_u32(b, 12),
            anno_len: rd_u32(b, 16),
            size_permille: rd_u16(b, 20),
            pad: rd_u16(b, 22),
        }
    }
}
