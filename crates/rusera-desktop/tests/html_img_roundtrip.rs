//! HTML `<img>` 上屏像素验收（headless wgpu 回读）。
//!
//! - `title_webp_roundtrip_1to1_is_byte_exact`：真实 `title.webp` 解码出的 RGBA8，
//!   以 1:1（`dw=纹理宽`、不缩放）贴到空帧后回读，必须与解码字节逐字节相等。
//!   覆盖解码出口 → 独立纹理上传 → uv → 回读整条通路；任一 stride / 通道序 /
//!   uv 基准错位都会在这一用例上红。
//! - `scaled_quad_corners_sample_correct_source`：缩放通路只钉角点采样（四角对应源四角），
//!   不要求缩放后逐像素相等。
//!
//! 真实游戏根由 `RUSERA_GAMEDIR` 覆盖；样本缺失或本机无 headless adapter 时用例跳过
//! （不伪造像素结果）。

use canvas::{Canvas, CanvasConfig};
use rusera_desktop::decode_image;
use frame_ir::{quad_flags, Clip, Frame, FrameBuilder, QuadInst};

fn headless(width: u32, height: u32) -> Option<Canvas> {
    let mut cfg = CanvasConfig::new(width, height);
    cfg.atlas_size = 2048;
    cfg.image_budget_bytes = 256 << 20;
    match Canvas::headless(cfg) {
        Ok(c) => Some(c),
        Err(e) => {
            eprintln!("跳过：本机无 headless adapter（{e}）");
            None
        }
    }
}

#[test]
fn title_webp_roundtrip_1to1_is_byte_exact() {
    let Some(root) = std::env::var("RUSERA_GAMEDIR").ok() else {
        eprintln!("跳过：未设 RUSERA_GAMEDIR");
        return;
    };
    let abs = std::path::Path::new(&root).join("resources/MISC/title.webp");
    if !abs.is_file() {
        eprintln!("跳过：样本不存在 {abs:?}");
        return;
    }
    let bytes = std::fs::read(&abs).unwrap();
    let img = decode_image(&bytes).unwrap();
    let Some(mut c) = headless(img.width, img.height) else {
        return;
    };

    let mut b = FrameBuilder::new(img.width, img.height);
    b.background(0xFF00_0000);
    b.upload_persistent_rgba8(1, img.width as u16, img.height as u16, &img.rgba8);
    b.quad(QuadInst {
        id: 1,
        dx: 0.0,
        dy: 0.0,
        dw: img.width as f32,
        dh: img.height as f32,
        u0: 0.0,
        v0: 0.0,
        u1: 1.0,
        v1: 1.0,
        color: 0xFFFF_FFFF,
        z: 0,
        flags: quad_flags::TEX_STANDALONE,
        blend: 0,
        clip: Clip::NONE,
    });
    c.submit_and_wait(&Frame::decode(&b.encode()).unwrap());

    let buf = c.read_pixels();
    assert_eq!(buf.len(), img.rgba8.len(), "回读帧长度应 = 解码 RGBA8 长度");
    assert_eq!(
        buf, img.rgba8,
        "1:1 贴帧回读必须与解码 RGBA8 逐字节相等（stride / 通道序 / uv 基准错位会在此红）"
    );
}

#[test]
fn scaled_quad_corners_sample_correct_source() {
    let Some(mut c) = headless(8, 4) else {
        return;
    };
    // 4×2 源：ro红 绿 蓝 白；ro青 品红 黄 黑。
    let tex: Vec<u8> = vec![
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255, 0, 255, 255, 255, 255,
        0, 255, 255, 255, 255, 0, 255, 0, 0, 0, 255,
    ];
    let mut b = FrameBuilder::new(8, 4);
    b.background(0xFF00_0000);
    b.upload_persistent_rgba8(2, 4, 2, &tex);
    b.quad(QuadInst {
        id: 2,
        dx: 0.0,
        dy: 0.0,
        dw: 8.0,
        dh: 4.0,
        u0: 0.0,
        v0: 0.0,
        u1: 1.0,
        v1: 1.0,
        color: 0xFFFF_FFFF,
        z: 0,
        flags: quad_flags::TEX_STANDALONE,
        blend: 0,
        clip: Clip::NONE,
    });
    c.submit_and_wait(&Frame::decode(&b.encode()).unwrap());

    let buf = c.read_pixels();
    let px = |x: u32, y: u32| {
        let o = ((y * 8 + x) * 4) as usize;
        [buf[o], buf[o + 1], buf[o + 2], buf[o + 3]]
    };
    // 缩放四角对应源四角（双线性在顶点处取源角点）。
    assert_eq!(px(0, 0), [255, 0, 0, 255], "左上 = 源左上");
    assert_eq!(px(7, 0), [255, 255, 255, 255], "右上 = 源右上");
    assert_eq!(px(0, 3), [0, 255, 255, 255], "左下 = 源左下");
    assert_eq!(px(7, 3), [0, 0, 0, 255], "右下 = 源右下");
}
