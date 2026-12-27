//! GIF/WebP 像素解码（host [`AnimatedImageDecoder`] 的 desktop 实现）。
//!
//! - GIF（`gif 0.14.2`，Cargo.lock 已离线）：全帧 RGBA 展开，帧延迟 `delay*10ms`，
//!   NETSCAPE 循环次数（`Repeat::Infinite` → 0 表示无限）。
//! - WebP（`image-webp 0.2.5`，desktop 既有依赖）：非动画走 `read_image` 首帧；动画走
//!   `read_frame` 循环逐帧（返回帧时长 ms）+ `loop_count` 元数据。离线无 WebP 编码样本，
//!   动画逐帧路径仅经编译/坏字节降级验证，真机动画素材待 真机回归。
//!
//! 产出统一为 host 的 [`DecodedAnimation`]（ARGB `0xAARRGGBB` 像素 + 延迟 + 循环），
//! 供 desktop gfx 表 / present 帧循环消费。

#![forbid(unsafe_code)]

use std::io::Cursor;

use rusera_vm_host::{
    detect_format, AnimatedImageDecoder, DecodedAnimation, DecodedFrame, DecodedImage, ImageFormat,
};
use image_webp::{LoopCount, WebPDecoder};

/// 桌面端动画解码器（无状态；可共享注入）。
#[derive(Debug, Default, Clone, Copy)]
pub struct DesktopAnimatedDecoder;

impl DesktopAnimatedDecoder {
    pub fn new() -> Self {
        Self
    }
}

/// RGBA 字节 → ARGB u32（host `DecodedImage.pixels` 口径）。
fn rgba_to_argb(bytes: &[u8]) -> Vec<u32> {
    let mut out = Vec::with_capacity(bytes.chunks_exact(4).count());
    for px in bytes.chunks_exact(4) {
        out.push(
            ((px[3] as u32) << 24)
                | ((px[0] as u32) << 16)
                | ((px[1] as u32) << 8)
                | (px[2] as u32),
        );
    }
    out
}

/// RGB 字节 → 不透明 ARGB u32。
fn rgb_to_argb(bytes: &[u8]) -> Vec<u32> {
    let mut out = Vec::with_capacity(bytes.chunks_exact(3).count());
    for px in bytes.chunks_exact(3) {
        out.push(0xFF00_0000 | ((px[0] as u32) << 16) | ((px[1] as u32) << 8) | (px[2] as u32));
    }
    out
}

fn decode_gif(bytes: &[u8]) -> Option<DecodedAnimation> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut reader = options.read_info(Cursor::new(bytes)).ok()?;
    let width = reader.width() as u32;
    let height = reader.height() as u32;
    let loop_count = match reader.repeat() {
        gif::Repeat::Infinite => Some(0),
        gif::Repeat::Finite(0) => None, // 无 NETSCAPE 块 / 播放一次
        gif::Repeat::Finite(n) => Some(n),
    };
    let mut frames = Vec::new();
    loop {
        match reader.read_next_frame() {
            Ok(Some(frame)) => {
                let delay_ms = frame.delay as u64 * 10; // gif delay 单位 10ms
                let pixels = rgba_to_argb(&frame.buffer);
                frames.push(DecodedFrame {
                    width,
                    height,
                    pixels,
                    delay_ms,
                });
            }
            Ok(None) => break,
            // 中途解码错误不能伪装成正常 EOF 返回半截动画。
            Err(_) => return None,
        }
    }
    if frames.is_empty() {
        return None;
    }
    Some(DecodedAnimation {
        width,
        height,
        frames,
        loop_count,
    })
}

fn decode_webp(bytes: &[u8]) -> Option<DecodedAnimation> {
    let mut decoder = WebPDecoder::new(Cursor::new(bytes)).ok()?;
    let (width, height) = decoder.dimensions();
    let has_alpha = decoder.has_alpha();
    let size = decoder.output_buffer_size()?;
    let loop_count = match decoder.loop_count() {
        LoopCount::Forever => Some(0),
        LoopCount::Times(n) => Some(n.get()),
    };
    let mut frames = Vec::new();
    if decoder.is_animated() {
        // 动画 WebP：read_frame 逐帧写入全画布 buf，返回该帧时长(ms)；NoMoreFrames 结束。
        let mut buf = vec![0u8; size];
        loop {
            match decoder.read_frame(&mut buf) {
                Ok(delay_ms) => {
                    let pixels = if has_alpha {
                        rgba_to_argb(&buf)
                    } else {
                        rgb_to_argb(&buf)
                    };
                    frames.push(DecodedFrame {
                        width,
                        height,
                        pixels,
                        delay_ms: u64::from(delay_ms),
                    });
                }
                Err(image_webp::DecodingError::NoMoreFrames) => break,
                Err(_) => return None,
            }
        }
    } else {
        let mut buf = vec![0u8; size];
        decoder.read_image(&mut buf).ok()?;
        let pixels = if has_alpha {
            rgba_to_argb(&buf)
        } else {
            rgb_to_argb(&buf)
        };
        frames.push(DecodedFrame {
            width,
            height,
            pixels,
            delay_ms: 0,
        });
    }
    if frames.is_empty() {
        return None;
    }
    Some(DecodedAnimation {
        width,
        height,
        frames,
        loop_count,
    })
}

impl AnimatedImageDecoder for DesktopAnimatedDecoder {
    fn decode_first_frame(&self, bytes: &[u8]) -> Option<DecodedImage> {
        let animation = match detect_format(bytes) {
            ImageFormat::Gif => decode_gif(bytes),
            ImageFormat::Webp => decode_webp(bytes),
            _ => return None,
        };
        animation
            .and_then(|a| a.frames.into_iter().next())
            .map(|f| DecodedImage {
                width: f.width as i32,
                height: f.height as i32,
                pixels: f.pixels,
            })
    }

    fn decode_animation(&self, bytes: &[u8]) -> Option<DecodedAnimation> {
        match detect_format(bytes) {
            ImageFormat::Gif => decode_gif(bytes),
            ImageFormat::Webp => decode_webp(bytes),
            _ => None,
        }
    }
}

/// 把 desktop 动画解码器桥接进 host [`rusera_vm_host::ImageDecoderHost`] 端口
/// （`HostBundle::set_image_decoder_host`）。GIF/WebP 走本模块，PNG 由 `decode_any` 内建解码。
#[derive(Debug, Default, Clone, Copy)]
pub struct DesktopImageDecoderHost;

impl rusera_vm_host::ImageDecoderHost for DesktopImageDecoderHost {
    fn decode(&self, path: &str, bytes: &[u8]) -> Option<rusera_vm_host::DecodedImage> {
        let _ = path;
        rusera_vm_host::decode_any(bytes, Some(&DesktopAnimatedDecoder))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1×1 GIF89a（GCT 黑/白，单帧索引 0，无 NETSCAPE 循环块）。
    fn tiny_gif() -> Vec<u8> {
        vec![
            b'G', b'I', b'F', b'8', b'9', b'a', 0x01, 0x00, 0x01, 0x00, 0x80, 0x00,
            0x00, // LSD：1×1，GCT 2 色
            0x00, 0x00, 0x00, // GCT[0] 黑
            0xFF, 0xFF, 0xFF, // GCT[1] 白
            0x2C, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, // 图像描述符
            0x02, // LZW min code size
            0x02, 0x44, 0x01, 0x00, // 数据子块 + 块终止
            0x3B, // trailer
        ]
    }

    #[test]
    fn gif_decodes_frame_and_argb_pixels() {
        let decoder = DesktopAnimatedDecoder::new();
        let animation = decoder.decode_animation(&tiny_gif()).expect("gif decoded");
        assert_eq!(animation.width, 1);
        assert_eq!(animation.height, 1);
        assert_eq!(animation.frames.len(), 1);
        assert_eq!(animation.frames[0].pixels.len(), 1);
        assert_eq!(
            animation.frames[0].pixels[0], 0xFF00_0000,
            "索引 0 = 不透明黑"
        );
        assert_eq!(animation.loop_count, None, "无 NETSCAPE ⇒ 不循环");
        let first = decoder
            .decode_first_frame(&tiny_gif())
            .expect("first frame");
        assert_eq!(first.width, 1);
        assert_eq!(first.height, 1);
    }

    #[test]
    fn invalid_bytes_return_none() {
        let decoder = DesktopAnimatedDecoder::new();
        assert!(decoder.decode_animation(b"not an image").is_none());
        assert!(decoder.decode_first_frame(b"xxxx").is_none());
    }

    #[test]
    fn gif_truncated_mid_stream_is_rejected_not_returned_partial() {
        let mut broken = tiny_gif();
        // 截掉 trailer 与尾块终止，保留首帧描述符，让解码在流中途报错。
        broken.truncate(broken.len() - 1);
        let decoder = DesktopAnimatedDecoder::new();
        assert!(
            decoder.decode_animation(&broken).is_none(),
            "mid-stream GIF error must not be reported as a complete animation"
        );
    }
}
