//! FrameIR wire-layout 的唯一权威字节偏移表。
//!
//! 所有常量单位均为**字节**，相对各自记录起点；整数/浮点均为 little-endian，
//! 与 [`crate::FrameBuilder`] 写出和 [`crate::Frame`] 解码保持同源。
//! 帧头前 128 B 在 v4/v5 同位；[`header::N_DIRTY`] 起的 16 B 仅 v5 使用。

use super::{
    Header, Layout, CMD_SIZE, DIRTY_RECT_SIZE, GLYPH_SPEC_SIZE, GRADIENT_STOP_SIZE, RUBY_SIZE,
    TEXT_RUN_SIZE, TEXT_STYLE_SIZE, UPLOAD_META_SIZE,
};

/// 帧头（v4/v5 公共前缀 128 B；v5 追加至 144 B）。
pub mod header {
    /// `u32` magic。
    pub const MAGIC: usize = 0;
    /// `u16` 版本号。
    pub const VERSION: usize = 4;
    /// `u16` flags。
    pub const FLAGS: usize = 6;
    /// `u64` generation。
    pub const GENERATION: usize = 8;
    /// `u64` screen_key。
    pub const SCREEN_KEY: usize = 16;
    /// `u32` 逻辑画布宽。
    pub const CANVAS_W: usize = 24;
    /// `u32` 逻辑画布高。
    pub const CANVAS_H: usize = 28;
    /// `u32` 0xAARRGGBB 背景色。
    pub const BG_COLOR: usize = 32;
    /// `f32` 设备空间 cam 左边。
    pub const CAM_L: usize = 36;
    /// `f32` cam 上边。
    pub const CAM_T: usize = 40;
    /// `f32` cam 右边。
    pub const CAM_R: usize = 44;
    /// `f32` cam 下边。
    pub const CAM_B: usize = 48;
    pub const N_UPLOADS: usize = 52;
    pub const N_GLYPHS: usize = 56;
    pub const N_QUADS: usize = 60;
    pub const N_RECTS: usize = 64;
    pub const N_GRADIENTS: usize = 68;
    pub const UPLOAD_BYTES: usize = 72;
    pub const N_SPECS: usize = 76;
    pub const N_FONTS: usize = 80;
    pub const RESERVED0: usize = 84;
    pub const RESERVED1: usize = 88;
    pub const RESERVED2: usize = 92;
    /// `f32` viewport 左上 x。
    pub const VIEWPORT_X: usize = 96;
    /// `f32` viewport 左上 y。
    pub const VIEWPORT_Y: usize = 100;
    /// `f32` viewport 逻辑宽。
    pub const VIEWPORT_W: usize = 104;
    /// `f32` viewport 逻辑高。
    pub const VIEWPORT_H: usize = 108;
    /// `f32` 逻辑 → 设备像素 x 缩放。
    pub const CONTENT_SCALE_X: usize = 112;
    /// `f32` 逻辑 → 设备像素 y 缩放。
    pub const CONTENT_SCALE_Y: usize = 116;
    pub const N_CMDS: usize = 120;
    pub const RESERVED3: usize = 124;
    /// `u32` v5 脏矩形条数；v4 头在此结束。
    pub const N_DIRTY: usize = 128;
    /// `u32` v5 脏段 flags。
    pub const DIRTY_FLAGS: usize = 132;
    /// `u64` v5 保留。
    pub const RESERVED4: usize = 136;
}

/// `Clip` 圆角裁剪盒（20 B）。
pub mod clip {
    pub const X0: usize = 0;
    pub const Y0: usize = 4;
    pub const X1: usize = 8;
    pub const Y1: usize = 12;
    pub const RADIUS: usize = 16;
}

/// `QuadInst`（v4/v5 定长 72 B，含 [`CLIP`] 20 B 与 4 B 尾填充）。
pub mod quad {
    pub const ID: usize = 0;
    pub const DX: usize = 8;
    pub const DY: usize = 12;
    pub const DW: usize = 16;
    pub const DH: usize = 20;
    pub const U0: usize = 24;
    pub const V0: usize = 28;
    pub const U1: usize = 32;
    pub const V1: usize = 36;
    pub const COLOR: usize = 40;
    pub const Z: usize = 44;
    pub const FLAGS: usize = 46;
    pub const BLEND: usize = 47;
    pub const CLIP: usize = 48;
}

/// `RectInst`（v4/v5 定长 56 B，含 [`CLIP`] 20 B 与 4 B 尾填充）。
pub mod rect {
    pub const X: usize = 0;
    pub const Y: usize = 4;
    pub const W: usize = 8;
    pub const H: usize = 12;
    pub const COLOR: usize = 16;
    pub const Z: usize = 20;
    pub const FLAGS: usize = 22;
    pub const GRADIENT_OFF: usize = 24;
    pub const GRADIENT_COUNT: usize = 28;
    pub const CLIP: usize = 32;
}

/// `GlyphSpec`（v4/v5 定长 24 B）。
pub mod glyph_spec {
    pub const ID: usize = 0;
    pub const FONT_ID: usize = 8;
    pub const CODE_POINT: usize = 12;
    pub const SIZE_PX: usize = 16;
    pub const STYLE_MASK: usize = 20;
    pub const FLAGS: usize = 21;
    pub const RESERVED: usize = 22;
}

/// `TextRun`（v4/v5 定长 60 B，含 [`CLIP`] 20 B）。
pub mod text_run {
    pub const BOX_X: usize = 0;
    pub const BOX_Y: usize = 4;
    pub const BOX_W: usize = 8;
    pub const BOX_H: usize = 12;
    pub const STR_OFF: usize = 16;
    pub const STR_LEN: usize = 20;
    pub const STYLE_ID: usize = 24;
    pub const COLOR_ARGB: usize = 28;
    pub const FLAGS: usize = 32;
    pub const PAD: usize = 34;
    pub const PAD2: usize = 36;
    pub const CLIP: usize = 40;
}

/// 必需段起点（字节偏移）的唯一计算器。`end` 是必需段末尾、可选矩阵/advances 尾段之前；
/// 帧头前 128 B 在 v4/v5 对齐，v5 只多 16 B 头与尾部 dirty 段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectionOffsets {
    pub uploads: usize,
    pub upload_data: usize,
    pub quads: usize,
    pub rects: usize,
    pub gradients: usize,
    pub specs: usize,
    pub cmds: usize,
    pub text_styles: usize,
    pub text_runs: usize,
    pub text_strings: usize,
    pub rubies: usize,
    pub dirty_rects: usize,
    pub end: usize,
}

impl SectionOffsets {
    /// 按帧头计数与布局计算必需段起点；不读取或验证帧体。
    pub fn of(header: &Header, layout: Layout) -> Self {
        let uploads = layout.header_size();
        let upload_data = uploads + header.n_uploads as usize * UPLOAD_META_SIZE;
        let quads = upload_data + header.upload_bytes as usize;
        let rects = quads + header.n_quads as usize * layout.quad_size();
        let gradients = rects + header.n_rects as usize * layout.rect_size();
        let specs = gradients + header.n_gradients as usize * GRADIENT_STOP_SIZE;
        let cmds = specs + header.n_specs as usize * GLYPH_SPEC_SIZE;
        let text_styles = cmds + header.n_cmds as usize * CMD_SIZE;
        let text_runs = text_styles + header.reserved1 as usize * TEXT_STYLE_SIZE;
        let text_strings = text_runs + header.reserved0 as usize * TEXT_RUN_SIZE;
        let rubies = text_strings + header.reserved2 as usize;
        let dirty_rects = rubies + header.reserved3 as usize * RUBY_SIZE;
        let end = dirty_rects
            + if layout.has_dirty() {
                header.n_dirty as usize * DIRTY_RECT_SIZE
            } else {
                0
            };
        Self {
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
            end,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Clip, Frame, FrameBuilder, GlyphSpec, QuadInst, RectInst, TextRun, TextStyle, VERSION_V4,
    };

    fn f32_at(b: &[u8], off: usize) -> f32 {
        f32::from_le_bytes(b[off..off + 4].try_into().unwrap())
    }
    fn u32_at(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
    }
    fn u64_at(b: &[u8], off: usize) -> u64 {
        u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
    }

    #[test]
    fn header_offsets_match_real_v4_encode_and_decode() {
        let mut b = FrameBuilder::new(640, 360);
        b.generation(0x1122_3344_5566_7788)
            .screen_key(0x99AA_BBCC_DDEE_FF00)
            .background(0xFF12_3456)
            .camera(11.0, 22.0, 630.0, 350.0);
        let bytes = b.encode();
        assert_eq!(u32_at(&bytes, header::MAGIC), crate::MAGIC);
        assert_eq!(u32_at(&bytes, header::CANVAS_W), 640);
        assert_eq!(u32_at(&bytes, header::CANVAS_H), 360);
        assert_eq!(u32_at(&bytes, header::BG_COLOR), 0xFF12_3456);
        assert_eq!(f32_at(&bytes, header::CAM_L), 11.0);
        assert_eq!(f32_at(&bytes, header::CAM_T), 22.0);
        assert_eq!(f32_at(&bytes, header::CAM_R), 630.0);
        assert_eq!(f32_at(&bytes, header::CAM_B), 350.0);
        assert_eq!(u64_at(&bytes, header::GENERATION), 0x1122_3344_5566_7788);
        assert_eq!(u64_at(&bytes, header::SCREEN_KEY), 0x99AA_BBCC_DDEE_FF00);
        assert_eq!(f32_at(&bytes, header::VIEWPORT_X), 0.0);
        assert_eq!(f32_at(&bytes, header::VIEWPORT_Y), 0.0);
        assert_eq!(f32_at(&bytes, header::VIEWPORT_W), 640.0);
        assert_eq!(f32_at(&bytes, header::VIEWPORT_H), 360.0);
        assert_eq!(f32_at(&bytes, header::CONTENT_SCALE_X), 1.0);
        assert_eq!(f32_at(&bytes, header::CONTENT_SCALE_Y), 1.0);
        // 真实解码回读与原始字节同位。
        let f = Frame::decode(&bytes).unwrap();
        assert_eq!(f.header.generation, u64_at(&bytes, header::GENERATION));
        assert_eq!(f.header.cam_r, f32_at(&bytes, header::CAM_R));
        assert_eq!(f.header.viewport_h, f32_at(&bytes, header::VIEWPORT_H));
        // v5 追加尾头字段与 v4 公共前缀同位。
        assert_eq!(
            u16::from_le_bytes(
                bytes[header::VERSION..header::VERSION + 2]
                    .try_into()
                    .unwrap()
            ),
            VERSION_V4
        );
        let v5 = FrameBuilder::new_v5(32, 16).encode();
        assert_eq!(u32_at(&v5, header::N_DIRTY), 0);
        assert_eq!(u32_at(&v5, header::DIRTY_FLAGS), 0);
        assert_eq!(u64_at(&v5, header::RESERVED4), 0);
        Frame::decode(&v5).unwrap();
    }

    #[test]
    fn instance_offsets_match_real_encode_and_decode() {
        let clip = Clip::new(1.0, 2.0, 30.0, 40.0, 3.0);
        let q = QuadInst {
            id: 0x0102_0304_0506_0708,
            dx: 7.0,
            dy: 8.0,
            dw: 9.0,
            dh: 10.0,
            u0: 0.1,
            v0: 0.2,
            u1: 0.3,
            v1: 0.4,
            color: 0xAABB_CCDD,
            z: -2,
            flags: 5,
            blend: 7,
            clip,
        };
        let mut qb = Vec::new();
        q.encode(&mut qb, Layout::V4);
        assert_eq!(u64_at(&qb, quad::ID), q.id);
        assert_eq!(f32_at(&qb, quad::DX), 7.0);
        assert_eq!(f32_at(&qb, quad::DY), 8.0);
        assert_eq!(f32_at(&qb, quad::DW), 9.0);
        assert_eq!(f32_at(&qb, quad::DH), 10.0);
        assert_eq!(u32_at(&qb, quad::COLOR), q.color);
        assert_eq!(f32_at(&qb, quad::CLIP + clip::X0), 1.0);
        assert_eq!(f32_at(&qb, quad::CLIP + clip::RADIUS), 3.0);

        let r = RectInst::solid(2.0, 4.0, 6.0, 8.0, 0x1122_3344).clipped(clip);
        let mut rb = Vec::new();
        r.encode(&mut rb, Layout::V4);
        assert_eq!(f32_at(&rb, rect::X), 2.0);
        assert_eq!(f32_at(&rb, rect::Y), 4.0);
        assert_eq!(f32_at(&rb, rect::W), 6.0);
        assert_eq!(f32_at(&rb, rect::H), 8.0);
        assert_eq!(u32_at(&rb, rect::COLOR), 0x1122_3344);
        assert_eq!(f32_at(&rb, rect::CLIP + clip::Y1), 40.0);

        let spec = GlyphSpec {
            id: 42,
            font_id: 3,
            code_point: 0x3042,
            size_px: 32,
            style_mask: 1,
            flags: 2,
            reserved: 0,
        };
        let mut sb = Vec::new();
        spec.encode(&mut sb);
        assert_eq!(u64_at(&sb, glyph_spec::ID), 42);
        assert_eq!(u32_at(&sb, glyph_spec::FONT_ID), 3);
        assert_eq!(u32_at(&sb, glyph_spec::CODE_POINT), 0x3042);
        assert_eq!(u32_at(&sb, glyph_spec::SIZE_PX), 32);

        let tr = TextRun {
            box_: [10.0, 12.0, 14.0, 16.0],
            str_off: 1,
            str_len: 2,
            style_id: 3,
            color_argb: 0xCAFE_BABEu32,
            flags: 4,
            pad: 0,
            pad2: 0,
            clip,
        };
        let mut tb = Vec::new();
        tr.encode(&mut tb);
        assert_eq!(f32_at(&tb, text_run::BOX_X), 10.0);
        assert_eq!(f32_at(&tb, text_run::BOX_Y), 12.0);
        assert_eq!(f32_at(&tb, text_run::BOX_W), 14.0);
        assert_eq!(f32_at(&tb, text_run::BOX_H), 16.0);
        assert_eq!(u32_at(&tb, text_run::COLOR_ARGB), 0xCAFE_BABE);
        assert_eq!(f32_at(&tb, text_run::CLIP + clip::X1), 30.0);

        // 真帧解码：把所有实例放进 v4 帧，再按 wire 常量读取原始字节。
        let mut b = FrameBuilder::new(64, 64);
        b.rect(r).quad(q).text_style(TextStyle {
            size_q: 16,
            ..TextStyle::default()
        });
        let (off, len) = b.push_text("x");
        b.text_run(TextRun {
            str_off: off,
            str_len: len,
            style_id: 0,
            ..tr
        });
        let bytes = b.encode();
        let f = Frame::decode(&bytes).unwrap();
        let sec = SectionOffsets::of(&f.header, f.layout);
        assert_eq!(f.rect(0), r);
        assert_eq!(f.quad(0), q);
        assert_eq!(
            f.text_run(0),
            TextRun {
                str_off: off,
                str_len: len,
                style_id: 0,
                ..tr
            }
        );
        assert_eq!(f32_at(&bytes, sec.rects + rect::W), r.w);
        assert_eq!(f32_at(&bytes, sec.quads + quad::DX), q.dx);
        assert_eq!(f32_at(&bytes, sec.text_runs + text_run::BOX_X), 10.0);
        assert_eq!(sec.end, bytes.len());
    }

    #[test]
    fn section_offsets_v5_only_appends_dirty_after_v4_base_end() {
        let mut h = Header::new(32, 16);
        h.n_dirty = 2;
        let v4 = SectionOffsets::of(&h, Layout::V4);
        let v5 = SectionOffsets::of(&h, Layout::V5);
        assert_eq!(v5.uploads, v4.uploads + 16);
        assert_eq!(v5.dirty_rects, v4.end + 16);
        assert_eq!(v5.end, v4.end + 16 + 2 * DIRTY_RECT_SIZE);
    }
}
