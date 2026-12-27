//! 把一份 v2 帧**改写成设备空间**（R12）：几何等比 + 居中留边 + 字形按设备像素重栅格。
//!
//! ## 为什么落在宿主、而不是加个 `content_scale` 就完事
//!
//! FrameIR v2 头里有 `viewport_*` / `content_scale_*`，但渲染侧只消费**设备尺寸**
//! （`header.device_size()` 决定目标纹理），几何一律按逻辑坐标进实例缓冲、由 `cam` 张成
//! 全屏。真要让 `content_scale = 2` 生效，只能在 `canvas` 里给每个实例再乘一次 ——
//! 而 `canvas` 是本波**不可改**的共享内核（另一路在改 text/atlas），且即便改了也解决不了
//! 字形：`BASELINE` 字形的四边形尺寸取自**图集位图**（`Canvas` 的 glyph 分支用 `r.w/r.h`），
//! 位图在 24 px 栅格、屏幕放大 2 倍 ⇒ 边缘软 2 px，正是「字糊」。
//!
//! 所以本层做的是「CPU 侧等比」（契约 §12.1 第 11 条的原口径）：
//!
//! - 所有几何字段乘 `scale` 再平移 `pad`，`viewport = 整表面`、`content_scale = 1`
//!   ⇒ `device_size` 恰等于表面像素 ⇒ `canvas` 走直画路径，**不经过 blit**；
//! - 字形 `spec.size_px` 同步乘 `scale` 并**换 id**（图集按 id 缓存，不换就会拿旧像素档
//!   的位图去画新尺寸）⇒ 一个字形位图纹素落在一个设备像素上，字不糊；
//! - 留边 = 帧头底色（`canvas` 的清屏色就是 `bg_color`），所以黑边不需要任何额外实例。
//!
//! 代价是每帧一次 `memcpy + O(n)` 平移——但只在 `scale != 1` 或有留边时才做，
//! 且宿主按 `(generation, surface)` 缓存改写结果（见 `host`）。1:1 窗口下与原路径
//! **逐字节相同**（[`Retarget::is_noop`]）。
//!
//! ## 边界
//!
//! - 只认 v2：v1 帧没有 viewport 段，改写无处落笔 ⇒ 明确报错，由宿主退回 R7 的 blit 路线。
//! - 只动几何/字号/id：颜色、z、uv、渐变停点、命令流、上传区一个字节都不碰
//!   （v2 的画笔序权威是命令流，重排或重建命令流等于换了一套渲染语义）。
//! - 位图字形（带外 `upload` 的 `RGBA8`）只能被拉伸，无法重栅格：这是位图来源的
//!   固有限制，不在这里假装解决。

use frame_ir::{
    wire, Frame, Layout, GLYPH_SPEC_SIZE, QUAD_INST_SIZE, RECT_INST_SIZE, TEXT_RUN_SIZE,
};

use crate::framing::Framing;

/// 字形位图的合法字号区间（与 `canvas::text` 的下限一致；上限防 f32 尺寸爆图集页）。
const MIN_RASTER_PX: u32 = 4;
const MAX_RASTER_PX: u32 = 1024;

/// 一次改写的参数：等比倍数 + 居中留边 + 目标表面尺寸。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Retarget {
    pub scale: f32,
    pub pad: (f32, f32),
    pub surface: (u32, u32),
}

impl Retarget {
    pub fn for_framing(f: &Framing) -> Self {
        Self {
            scale: f.scale,
            // `pad` 是「等比之后要加的那一笔平移」= 居中留边 − 内容原点 × 比例。
            pad: f.offset(),
            surface: f.surface,
        }
    }

    /// 所需的改写只剩「把 viewport 折成整表面」——几何原样。
    pub fn is_noop(&self) -> bool {
        self.scale == 1.0 && self.pad == (0.0, 0.0)
    }

    /// 改写一份 v2 帧。返回新字节（调用方负责缓存；本函数不改输入）。
    pub fn apply(&self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        let frame = Frame::decode(bytes).map_err(|e| format!("FrameIR 解码失败: {e}"))?;
        if frame.layout != Layout::V4 {
            return Err("非 v4 帧没有 viewport 段：桌面宿主只能退回 blit 等比（R7 路径）".into());
        }
        let h = frame.header;
        // 本层只改写 content_scale=1 的设备空间帧；非 1 意味着几何尚未折进设备像素，
        // 直接清零缩放而按 scale=1 改写会静默改变版面。明确拒绝，交回退路线处理。
        if h.content_scale_x != 1.0 || h.content_scale_y != 1.0 {
            return Err(format!(
                "Retarget 不支持输入帧 content_scale=({}, {}) != (1, 1)：几何尚未折进设备空间",
                h.content_scale_x, h.content_scale_y
            ));
        }
        let (sw, sh) = (self.surface.0.max(1), self.surface.1.max(1));
        let mut out = bytes.to_vec();

        let (s, (px, py)) = (self.scale, self.pad);
        // `cam` 是「逻辑矩形铺满整个目标纹理」的窗口。几何已经折进设备空间、目标就是整表面，
        // 所以 cam 必须是整表面：留边靠平移几何 + 底色清屏实现，**不能**靠收窄 cam
        // （cam 收窄会把内容重新拉满整表面，正是「letterbox 失效」那一脚）。
        put_f32(&mut out, wire::header::CAM_L, 0.0);
        put_f32(&mut out, wire::header::CAM_T, 0.0);
        put_f32(&mut out, wire::header::CAM_R, sw as f32);
        put_f32(&mut out, wire::header::CAM_B, sh as f32);
        // 设备目标 = 整表面；缩放已经折进几何，这里必须回到 1（再乘一次就是双重缩放）。
        put_f32(&mut out, wire::header::VIEWPORT_X, 0.0);
        put_f32(&mut out, wire::header::VIEWPORT_Y, 0.0);
        put_f32(&mut out, wire::header::VIEWPORT_W, sw as f32);
        put_f32(&mut out, wire::header::VIEWPORT_H, sh as f32);
        put_f32(&mut out, wire::header::CONTENT_SCALE_X, 1.0);
        put_f32(&mut out, wire::header::CONTENT_SCALE_Y, 1.0);

        if self.is_noop() && h.device_size() == (sw, sh) {
            return Ok(out);
        }

        let layout = wire::SectionOffsets::of(&h, frame.layout);
        self.patch_geometry(&mut out, &frame, &layout, s, (px, py))?;
        self.patch_specs(&mut out, &frame, layout.specs, s);
        Ok(out)
    }

    /// 几何段：矩形/四边形/字形的位置与尺寸、裁剪盒与圆角半径。返回 `specs` 段起点。
    fn patch_geometry(
        &self,
        out: &mut [u8],
        frame: &Frame<'_>,
        layout: &wire::SectionOffsets,
        s: f32,
        pad: (f32, f32),
    ) -> Result<(), String> {
        let h = frame.header;
        if layout.end > out.len() {
            return Err(format!(
                "段偏移越界：需要 {} B，实有 {} B",
                layout.end,
                out.len()
            ));
        }

        for i in 0..h.n_quads as usize {
            let base = layout.quads + i * QUAD_INST_SIZE;
            // 边值换算（x1 = (x+w)*s+pad）而不是「宽乘 s」：相邻矩形共边时两边算出的
            // 接缝必须逐位相同，否则分数缩放档下会出现 1 px 缝。
            let (x0, x1) = scale_axis(out, base + wire::quad::DX, base + wire::quad::DW, s, pad.0);
            let (y0, y1) = scale_axis(out, base + wire::quad::DY, base + wire::quad::DH, s, pad.1);
            put_f32(out, base + wire::quad::DX, x0);
            put_f32(out, base + wire::quad::DY, y0);
            put_f32(out, base + wire::quad::DW, x1 - x0);
            put_f32(out, base + wire::quad::DH, y1 - y0);
            patch_clip(out, base + wire::quad::CLIP, s, pad);
        }
        for i in 0..h.n_rects as usize {
            let base = layout.rects + i * RECT_INST_SIZE;
            let (x0, x1) = scale_axis(out, base + wire::rect::X, base + wire::rect::W, s, pad.0);
            let (y0, y1) = scale_axis(out, base + wire::rect::Y, base + wire::rect::H, s, pad.1);
            put_f32(out, base + wire::rect::X, x0);
            put_f32(out, base + wire::rect::Y, y0);
            put_f32(out, base + wire::rect::W, x1 - x0);
            put_f32(out, base + wire::rect::H, y1 - y0);
            patch_clip(out, base + wire::rect::CLIP, s, pad);
        }
        // v4 文本段：run 的 box 与 clip 也是逻辑坐标，必须与实例同倍缩放；
        // 样式（字号）不在这里改 —— 文本光栅由渲染器按 surface scale 处理。
        for i in 0..h.reserved0 as usize {
            let base = layout.text_runs + i * TEXT_RUN_SIZE;
            let (x0, x1) = scale_axis(
                out,
                base + wire::text_run::BOX_X,
                base + wire::text_run::BOX_W,
                s,
                pad.0,
            );
            let (y0, y1) = scale_axis(
                out,
                base + wire::text_run::BOX_Y,
                base + wire::text_run::BOX_H,
                s,
                pad.1,
            );
            put_f32(out, base + wire::text_run::BOX_X, x0);
            put_f32(out, base + wire::text_run::BOX_Y, y0);
            put_f32(out, base + wire::text_run::BOX_W, x1 - x0);
            put_f32(out, base + wire::text_run::BOX_H, y1 - y0);
            patch_clip(out, base + wire::text_run::CLIP, s, pad);
        }
        Ok(())
    }

    /// 字形规格：`size_px` 乘到设备像素，并按新字号换 id。
    fn patch_specs(&self, out: &mut [u8], frame: &Frame<'_>, spec_off: usize, s: f32) {
        for i in 0..frame.header.n_specs as usize {
            let base = spec_off + i * GLYPH_SPEC_SIZE;
            let old_id = get_u64(out, base + wire::glyph_spec::ID);
            let old_size = get_u32(out, base + wire::glyph_spec::SIZE_PX);
            let new_size = ((old_size as f32) * s)
                .round()
                .clamp(MIN_RASTER_PX as f32, MAX_RASTER_PX as f32)
                as u32;
            if new_size == old_size {
                continue;
            }
            let new_id = rekey(old_id, new_size);
            put_u32(out, base + wire::glyph_spec::SIZE_PX, new_size);
            put_u64(out, base + wire::glyph_spec::ID, new_id);
        }
    }
}

/// 旧 id + 新字号 → 新 id。只要求「同输入同输出、不同字号不同输出」，
/// 与编码侧的 `glyph_id` 哈希无关（那是跨语言合同；这里是宿主内部的图集键）。
fn rekey(id: u64, size: u32) -> u64 {
    let mut h = id ^ 0x9E37_79B9_7F4A_7C15;
    h = h.wrapping_mul(0x0000_0100_0000_01b3);
    h ^= u64::from(size);
    h.wrapping_mul(0x0000_0100_0000_01b3)
}

/// 一条轴上的边值等比：位置在 `pos_off`、长度在 `len_off`，返回 `(起点, 起点+长度)`。
/// 两条边都走同一条式子 —— 相邻矩形共边时算出的接缝才会逐位相同。
fn scale_axis(buf: &[u8], pos_off: usize, len_off: usize, s: f32, pad: f32) -> (f32, f32) {
    let a = get_f32(buf, pos_off) * s + pad;
    let b = (get_f32(buf, pos_off) + get_f32(buf, len_off)) * s + pad;
    (a, b)
}

/// 裁剪盒：**只在真的启用时**换算。空盒（全 0）若跟着平移就会变成「钉在留边上的
/// 一个小盒」，把整块内容裁没 —— 这是这条路径最容易踩的一脚。
fn patch_clip(buf: &mut [u8], off: usize, s: f32, pad: (f32, f32)) {
    let (x0, y0, x1, y1) = (
        get_f32(buf, off + wire::clip::X0),
        get_f32(buf, off + wire::clip::Y0),
        get_f32(buf, off + wire::clip::X1),
        get_f32(buf, off + wire::clip::Y1),
    );
    if !(x1 > x0 && y1 > y0) {
        return;
    }
    put_f32(buf, off + wire::clip::X0, x0 * s + pad.0);
    put_f32(buf, off + wire::clip::Y0, y0 * s + pad.1);
    put_f32(buf, off + wire::clip::X1, x1 * s + pad.0);
    put_f32(buf, off + wire::clip::Y1, y1 * s + pad.1);
    let r = get_f32(buf, off + wire::clip::RADIUS);
    put_f32(buf, off + wire::clip::RADIUS, r * s);
}

fn get_f32(buf: &[u8], off: usize) -> f32 {
    f32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn put_f32(buf: &mut [u8], off: usize, v: f32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn get_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn put_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn get_u64(buf: &[u8], off: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&buf[off..off + 8]);
    u64::from_le_bytes(b)
}

fn put_u64(buf: &mut [u8], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use frame_ir::{Clip, QuadInst, RectInst, TextRun, TextStyle};

    fn frame_bytes() -> Vec<u8> {
        let mut b = frame_ir::FrameBuilder::new(1280, 720);
        b.generation(7).screen_key(9).background(0xFF10_1218);
        b.camera(0.0, 0.0, 1280.0, 720.0);
        let mut bg = RectInst::solid(0.0, 0.0, 1280.0, 720.0, 0xFF10_1218);
        bg.z = -100;
        b.rect(bg);
        let mut clipped = RectInst::solid(10.0, 20.0, 100.0, 40.0, 0xFFAA_BBCC);
        clipped.clip = frame_ir::Clip::new(10.0, 20.0, 110.0, 60.0, 4.0);
        b.rect(clipped);
        b.quad(QuadInst {
            id: 0x1234,
            dx: 100.0,
            dy: 200.0,
            dw: 50.0,
            dh: 30.0,
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            color: 0xFFFF_FFFF,
            z: 1,
            flags: 0,
            blend: 0,
            clip: frame_ir::Clip::NONE,
        });
        b.text_style(TextStyle {
            size_q: 384,
            weight: 400,
            wrap: 0,
            ..TextStyle::default()
        });
        let (off, len) = b.push_text("あ");
        b.text_run(TextRun {
            box_: [300.0, 400.0, 24.0, 24.0],
            str_off: off,
            str_len: len,
            style_id: 0,
            color_argb: 0xFFEE_EEEE,
            flags: 0,
            pad: 0,
            pad2: 0,
            clip: Clip::new(300.0, 380.0, 324.0, 404.0, 2.0),
        });
        let (off, len) = b.push_text("abc");
        b.text_run(TextRun {
            box_: [500.0, 500.0, 16.0, 16.0],
            str_off: off,
            str_len: len,
            style_id: 0,
            color_argb: 0xFFFF_FFFF,
            flags: 0,
            pad: 0,
            pad2: 0,
            clip: Clip::NONE,
        });
        b.encode()
    }

    #[test]
    fn identity_retarget_only_folds_viewport() {
        let src = frame_bytes();
        let rt = Retarget {
            scale: 1.0,
            pad: (0.0, 0.0),
            surface: (1280, 720),
        };
        let out = rt.apply(&src).unwrap();
        let a = Frame::decode(&src).unwrap();
        let b = Frame::decode(&out).unwrap();
        assert_eq!(b.header.cam_l, a.header.cam_l);
        assert_eq!(b.rect(1).x, a.rect(1).x);
        assert_eq!(b.text_run(0).box_[0], a.text_run(0).box_[0]);
        assert_eq!(b.rect(1).clip.x0, a.rect(1).clip.x0);
        assert_eq!(b.text_run(0).clip.x0, a.text_run(0).clip.x0);
        assert_eq!(b.header.viewport_w, 1280.0);
        assert_eq!(b.header.content_scale_x, 1.0);
        assert_eq!(b.header.device_size(), (1280, 720));
    }

    #[test]
    fn scale_two_folds_geometry_and_text_boxes() {
        let src = frame_bytes();
        let rt = Retarget {
            scale: 2.0,
            pad: (0.0, 0.0),
            surface: (2560, 1440),
        };
        let out = rt.apply(&src).unwrap();
        let b = Frame::decode(&out).unwrap();
        assert_eq!(b.header.cam_r, 2560.0);
        assert_eq!(b.header.device_size(), (2560, 1440));
        // 整屏底色：边值等比，宽正好铺满。
        assert_eq!((b.rect(0).x, b.rect(0).w), (0.0, 2560.0));
        assert_eq!((b.rect(1).x, b.rect(1).w), (20.0, 200.0));
        // 裁剪盒与半径一起缩放。
        assert_eq!(b.rect(1).clip.x0, 20.0);
        assert_eq!(b.rect(1).clip.radius, 8.0);
        // 四边形位置/尺寸。
        assert_eq!((b.quad(0).dx, b.quad(0).dw), (200.0, 100.0));
        // 文本 run：box 与 clip 都 ×2；字符串与样式原样。
        let t = b.text_run(0);
        assert_eq!((t.box_[0], t.box_[2]), (600.0, 48.0));
        assert_eq!(t.clip.x0, 600.0);
        assert_eq!(t.clip.radius, 4.0);
        assert_eq!(b.text_run(1).clip, Clip::NONE, "空 clip 不许被平移钉成小盒");
    }

    #[test]
    fn letterbox_pads_without_touching_colors_or_order() {
        let src = frame_bytes();
        let rt = Retarget {
            scale: 1.5,
            pad: (0.0, 60.0),
            surface: (1920, 1200),
        };
        let out = rt.apply(&src).unwrap();
        let a = Frame::decode(&src).unwrap();
        let b = Frame::decode(&out).unwrap();
        // cam = 整表面（留边靠平移几何 + 底色），整屏底色矩形被挪到留边下方。
        assert_eq!((b.header.cam_l, b.header.cam_t), (0.0, 0.0));
        assert_eq!((b.header.cam_r, b.header.cam_b), (1920.0, 1200.0));
        assert_eq!(b.rect(0).y, 60.0);
        assert_eq!(b.rect(0).h, 1080.0);
        // 颜色/z/命令流/上传区一个字节都不许动。
        for i in 0..a.rect_count() {
            assert_eq!(b.rect(i).color, a.rect(i).color);
            assert_eq!(b.rect(i).z, a.rect(i).z);
        }
        assert_eq!(b.header.n_cmds, a.header.n_cmds);
        assert_eq!(b.header.bg_color, a.header.bg_color);
        assert_eq!(b.header.generation, a.header.generation);
    }

    #[test]
    fn inactive_clip_stays_inactive_under_padding() {
        let src = frame_bytes();
        let rt = Retarget {
            scale: 2.0,
            pad: (30.0, 40.0),
            surface: (2620, 1520),
        };
        let out = rt.apply(&src).unwrap();
        let b = Frame::decode(&out).unwrap();
        // 第二条 rect 的 clip 是启用的；quad 的是空盒 —— 空盒跟着平移就会被钉成小盒。
        assert!(b.quad(0).clip.is_active() == false);
        assert_eq!(b.quad(0).clip.x0, 0.0);
        assert!(b.rect(1).clip.is_active());
        assert_eq!(b.rect(1).clip.x1, 20.0 + 200.0 + 30.0);
    }

    #[test]
    fn legacy_versions_are_refused_not_silently_mangled() {
        let mut b = frame_ir::FrameBuilder::new(320, 240);
        b.camera(0.0, 0.0, 320.0, 240.0);
        let mut bytes = b.encode();
        bytes[4..6].copy_from_slice(&3u16.to_le_bytes());
        let rt = Retarget {
            scale: 2.0,
            pad: (0.0, 0.0),
            surface: (640, 480),
        };
        let err = rt.apply(&bytes).unwrap_err();
        assert!(err.contains("FrameIR 解码失败"), "{err}");
    }

    #[test]
    fn fractional_scale_keeps_shared_edges_flush() {
        let mut b = frame_ir::FrameBuilder::new(100, 100);
        b.camera(0.0, 0.0, 100.0, 100.0);
        b.rect(RectInst::solid(0.0, 0.0, 50.0, 100.0, 0xFF000000));
        b.rect(RectInst::solid(50.0, 0.0, 50.0, 100.0, 0xFFFFFFFF));
        let rt = Retarget {
            scale: 1.37,
            pad: (0.3, 0.7),
            surface: (137, 137),
        };
        let out = rt.apply(&b.encode()).unwrap();
        let f = Frame::decode(&out).unwrap();
        let left = f.rect(0);
        let right = f.rect(1);
        assert_eq!(
            left.x + left.w,
            right.x,
            "共边必须逐位相同，否则分数缩放出 1px 缝"
        );
    }

    #[test]
    fn non_unit_content_scale_is_rejected_instead_of_resetting_scale_without_scaling_geometry() {
        let rt = Retarget {
            scale: 1.0,
            pad: (0.0, 0.0),
            surface: (1280, 720),
        };
        for (x, y) in [(2.0f32, 1.0f32), (1.0, 2.0), (1.5, 1.5)] {
            let mut bytes = frame_bytes();
            let scale_x = wire::header::CONTENT_SCALE_X;
            bytes[scale_x..scale_x + 4].copy_from_slice(&x.to_le_bytes());
            bytes[scale_x + 4..scale_x + 8].copy_from_slice(&y.to_le_bytes());
            let decoded = Frame::decode(&bytes).expect("test frame must decode before retarget");
            assert_eq!(
                (
                    decoded.header.content_scale_x,
                    decoded.header.content_scale_y
                ),
                (x, y)
            );
            let err = rt
                .apply(&bytes)
                .expect_err("non-unit content_scale must not be silently normalized");
            assert!(
                err.contains("content_scale") && err.contains("(1, 1)"),
                "{err}"
            );
        }
        // 既有单位 content_scale 帧照常输出，结构保持可解码。
        let out = rt
            .apply(&frame_bytes())
            .expect("unit content_scale remains supported");
        let f = Frame::decode(&out).unwrap();
        assert_eq!(
            (f.header.content_scale_x, f.header.content_scale_y),
            (1.0, 1.0)
        );
    }

    #[test]
    fn glyph_spec_size_and_id_follow_wire_offsets_under_scale() {
        let mut b = frame_ir::FrameBuilder::new(320, 200);
        b.camera(0.0, 0.0, 320.0, 200.0);
        let mut spec = frame_ir::GlyphSpec::new(7, 0, 'あ' as u32, 24);
        spec.id = 0xABCD;
        b.spec(spec);
        let src = b.encode();
        let rt = Retarget {
            scale: 2.0,
            pad: (0.0, 0.0),
            surface: (640, 400),
        };
        let out = rt.apply(&src).unwrap();
        let f = Frame::decode(&out).unwrap();
        assert_eq!(f.spec_count(), 1);
        let scaled = f.spec(0);
        assert_eq!(scaled.size_px, 48);
        assert_ne!(scaled.id, spec.id);
        assert_eq!(scaled.font_id, spec.font_id);
        assert_eq!(
            Frame::decode(&src).unwrap().spec(0),
            spec,
            "input stays immutable"
        );
    }
}
