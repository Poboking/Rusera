//! W28-L1：GIF / WebP 解码面（格式探测 + 解码端口缝 + GIF 元数据纯逻辑）。
//!
//! 任务口径：GIF/WebP 用现成开源库或自研最小解；离线不可得时落能编译的接口 + 纯逻辑。
//!
//! 现状（2026-12-22 离线盘点，`crates/Cargo.lock`）：
//! - `gif 0.14.2`（weezl 0.1.12）与 `image-webp 0.2.5` 均在锁内（desktop 已用 image-webp）；
//!   但 host crate 为纯 JVM 语义层、当前只依赖 `png 0.18`，本轮先落**零新依赖**的
//!   格式探测 / GIF 头与 NETSCAPE 循环元数据解析 / 动画解码 trait 缝；
//! - PNG 走既有 `host_logic::graphics_buffer_ops::decode_png_rgba`（真实解码入 `DecodedImage`）；
//! - GIF/WebP 像素解码由宿主（desktop `rusera-desktop`，已锁 image-webp；gif 可按需加依赖）
//!   注入 [`AnimatedImageDecoder`]；未注入时 `decode_any` 对动画格式返回 `None`，
//!   调用方按既有缺图支兜住，不造假像素。
//!
//! 已落地（W28-L2/L4）：desktop `rusera-desktop/src/image_decode.rs` 实现
//! `DesktopAnimatedDecoder`（gif 0.14 RGBA 全帧 + image-webp 0.2.5 逐帧/循环），并经
//! `DesktopImageDecoderHost` 注入 `HostBundle::set_image_decoder_host`；`DecodedAnimation`
//! 帧表已产出。把动画帧灌进 `GraphicsBuffer`/SpritePort 的 exec/渲染接线仍属 Q10。

#![forbid(unsafe_code)]

use crate::host_logic::graphics_buffer_ops::decode_png_rgba;
use crate::host_logic::image_decoder_host::DecodedImage;

/// 识别到的位图格式（魔数探测；不做扩展名猜测）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Gif,
    Webp,
    Jpeg,
    Unknown,
}

/// 按文件头魔数探测格式（`bytes` 不足时返回 [`ImageFormat::Unknown`]）。
pub fn detect_format(bytes: &[u8]) -> ImageFormat {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        ImageFormat::Png
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        ImageFormat::Gif
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        ImageFormat::Webp
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        ImageFormat::Jpeg
    } else {
        ImageFormat::Unknown
    }
}

/// PNG 解码为 ARGB [`DecodedImage`]（复用 host 既有 png 0.18 路径）。
pub fn decode_png(bytes: &[u8]) -> Option<DecodedImage> {
    let (w, h, pixels) = decode_png_rgba(bytes)?;
    // PNG 宽高为 u32；超出 i32 范围（或 0）不静默截断，按解码失败返回 None。
    let width = i32::try_from(w).ok().filter(|v| *v > 0)?;
    let height = i32::try_from(h).ok().filter(|v| *v > 0)?;
    Some(DecodedImage { width, height, pixels })
}

/// 动画帧（ARGB 像素 + 帧延迟毫秒）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    /// `0xAARRGGBB` 像素（与 [`DecodedImage::pixels`] 同口径）。
    pub pixels: Vec<u32>,
    /// 帧延迟（毫秒；GIF 以 10ms 为单位，WebP 由解码器给出）。
    pub delay_ms: u64,
}

/// 动画解码结果：全部帧 + 循环次数（`None` = 播放一次/不循环）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedAnimation {
    pub width: u32,
    pub height: u32,
    pub frames: Vec<DecodedFrame>,
    pub loop_count: Option<u16>,
}

/// 动画格式（GIF/WebP）解码端口；宿主注入真实库实现。
pub trait AnimatedImageDecoder: Send + Sync {
    /// 解首帧为 ARGB；格式不认/损坏/超尺寸返回 `None`。
    fn decode_first_frame(&self, bytes: &[u8]) -> Option<DecodedImage>;

    /// 解全部帧（含延迟/循环）；缺省实现退化为首帧单帧动画。
    fn decode_animation(&self, bytes: &[u8]) -> Option<DecodedAnimation> {
        self.decode_first_frame(bytes).map(|img| DecodedAnimation {
            width: img.width as u32,
            height: img.height as u32,
            frames: vec![DecodedFrame {
                width: img.width as u32,
                height: img.height as u32,
                pixels: img.pixels,
                delay_ms: 0,
            }],
            loop_count: None,
        })
    }
}

/// 缺省动画解码器：不支持（未接 gif/webp 像素库时的 fail-closed 缝）。
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedAnimatedDecoder;

impl AnimatedImageDecoder for UnsupportedAnimatedDecoder {
    fn decode_first_frame(&self, _bytes: &[u8]) -> Option<DecodedImage> {
        None
    }
}

/// 统一解码入口：PNG 直解；GIF/WebP 走注入的动画解码器；其余 `None`。
pub fn decode_any(
    bytes: &[u8],
    animated: Option<&dyn AnimatedImageDecoder>,
) -> Option<DecodedImage> {
    match detect_format(bytes) {
        ImageFormat::Png => decode_png(bytes),
        ImageFormat::Gif | ImageFormat::Webp => animated.and_then(|d| d.decode_first_frame(bytes)),
        ImageFormat::Jpeg | ImageFormat::Unknown => None,
    }
}

/// 动画统一入口：PNG 包成单帧动画；GIF/WebP 走注入解码器；其余 `None`。
pub fn decode_any_animation(
    bytes: &[u8],
    animated: Option<&dyn AnimatedImageDecoder>,
) -> Option<DecodedAnimation> {
    match detect_format(bytes) {
        ImageFormat::Png => decode_png(bytes).map(|img| DecodedAnimation {
            width: img.width as u32,
            height: img.height as u32,
            frames: vec![DecodedFrame {
                width: img.width as u32,
                height: img.height as u32,
                pixels: img.pixels,
                delay_ms: 0,
            }],
            loop_count: None,
        }),
        ImageFormat::Gif | ImageFormat::Webp => animated.and_then(|d| d.decode_animation(bytes)),
        ImageFormat::Jpeg | ImageFormat::Unknown => None,
    }
}

/// GIF 逻辑屏幕元数据（纯头解析，不做 LZW 像素解码）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GifInfo {
    pub width: u16,
    pub height: u16,
    /// NETSCAPE2.0 循环次数；`None` = 无循环扩展（播放一次）。
    pub loop_count: Option<u16>,
}

/// 跳过 GIF 数据子块链（len byte + payload … 直到 0 长度终止块），返回终止块之后的下标。
fn skip_gif_subblocks(bytes: &[u8], mut i: usize) -> Option<usize> {
    loop {
        let len = *bytes.get(i)? as usize;
        i += 1;
        if len == 0 {
            return Some(i);
        }
        i = i.checked_add(len)?;
        if i > bytes.len() {
            return None;
        }
    }
}

/// 解析 GIF 头与 NETSCAPE2.0 循环扩展（`GIF87a/89a` 魔数 + 逻辑屏幕宽高 + 循环计数）。
///
/// 按 GIF 块结构顺序行走：逻辑屏幕 → 可选全局色表 → 扩展块/图像描述符（跳过其局部色表与
/// 数据子块）→ 尾标记 `0x3B`。NETSCAPE 应用扩展只在真实块边界识别（首个数据子块必须恰好是
/// 11 字节 `NETSCAPE2.0`，后续子块首字节 1 取循环计数），像素数据里同名字节串不会被误报。
/// 非 GIF / 截断或畸形块返回 `None`。
pub fn probe_gif(bytes: &[u8]) -> Option<GifInfo> {
    if detect_format(bytes) != ImageFormat::Gif || bytes.len() < 13 {
        return None;
    }
    let width = u16::from_le_bytes([bytes[6], bytes[7]]);
    let height = u16::from_le_bytes([bytes[8], bytes[9]]);
    let mut loop_count = None;
    let packed = bytes[10];
    let mut i = 13usize;
    if packed & 0x80 != 0 {
        let gct = 3usize << ((packed & 0x07) as usize + 1);
        i += gct;
    }
    while i < bytes.len() {
        match bytes[i] {
            0x3B => break, // trailer
            0x21 => {
                // 扩展：标签 + 数据子块链；应用扩展先看首子块。
                let label = *bytes.get(i + 1)?;
                i += 2;
                if label == 0xFF {
                    let first_len = *bytes.get(i)? as usize;
                    let first_start = i + 1;
                    let first_end = first_start.checked_add(first_len)?;
                    if first_end > bytes.len() {
                        return None;
                    }
                    let is_netscape = first_len == 11 && &bytes[first_start..first_end] == b"NETSCAPE2.0";
                    i = first_end;
                    // 逐个子块扫描（其它应用扩展只跳过，不猜内容）。
                    loop {
                        let n = *bytes.get(i)? as usize;
                        i += 1;
                        if n == 0 {
                            break;
                        }
                        let end = i.checked_add(n)?;
                        if end > bytes.len() {
                            return None;
                        }
                        if is_netscape && n >= 3 && bytes[i] == 1 && loop_count.is_none() {
                            loop_count = Some(u16::from_le_bytes([bytes[i + 1], bytes[i + 2]]));
                        }
                        i = end;
                    }
                } else {
                    i = skip_gif_subblocks(bytes, i)?;
                }
            }
            0x2C => {
                // 图像描述符 9 字节（含 packed），随后可选局部色表、LZW 最小码长、数据子块。
                let packed_at = i.checked_add(9)?;
                let local_packed = *bytes.get(packed_at)?;
                i = packed_at + 1;
                if local_packed & 0x80 != 0 {
                    let lct = 3usize << ((local_packed & 0x07) as usize + 1);
                    i = i.checked_add(lct)?;
                }
                // LZW minimum code size（1 字节），再跳过数据子块。
                if i >= bytes.len() {
                    return None;
                }
                i = skip_gif_subblocks(bytes, i + 1)?;
            }
            _ => return None,
        }
    }
    Some(GifInfo {
        width,
        height,
        loop_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_common_magic_bytes() {
        assert_eq!(
            detect_format(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
            ImageFormat::Png
        );
        assert_eq!(detect_format(b"GIF89a...."), ImageFormat::Gif);
        assert_eq!(
            detect_format(b"RIFF\x00\x00\x00\x00WEBP"),
            ImageFormat::Webp
        );
        assert_eq!(detect_format(&[0xFF, 0xD8, 0xFF, 0xE0]), ImageFormat::Jpeg);
        assert_eq!(detect_format(b"not-an-image"), ImageFormat::Unknown);
        assert_eq!(detect_format(&[0x89, b'P']), ImageFormat::Unknown);
    }

    #[test]
    fn probe_gif_reads_dimensions_and_netscape_loop() {
        // GIF89a 头 6 字节 + 逻辑屏幕描述符 7 字节（宽 320=0x0140、高 240=0x00F0）。
        let mut gif = Vec::new();
        gif.extend_from_slice(b"GIF89a");
        gif.extend_from_slice(&[0x40, 0x01, 0xF0, 0x00, 0x00, 0x00, 0x00]);
        // NETSCAPE2.0 应用扩展：21 FF 0B + 11 字节 id + 03 01 + loop=3 + 00。
        gif.extend_from_slice(&[0x21, 0xFF, 0x0B]);
        gif.extend_from_slice(b"NETSCAPE2.0");
        gif.extend_from_slice(&[0x03, 0x01, 0x03, 0x00, 0x00]);
        let info = probe_gif(&gif).expect("gif probe");
        assert_eq!(info.width, 320);
        assert_eq!(info.height, 240);
        assert_eq!(info.loop_count, Some(3));

        // 无 NETSCAPE 扩展 ⇒ loop_count=None。
        let mut plain = Vec::new();
        plain.extend_from_slice(b"GIF87a");
        plain.extend_from_slice(&[0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00]);
        let info = probe_gif(&plain).unwrap();
        assert_eq!(info.width, 1);
        assert_eq!(info.loop_count, None);

        assert!(probe_gif(b"PNG-not-gif").is_none());
    }

    #[test]
    fn animated_decoder_seam_fails_closed() {
        let gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00";
        assert!(decode_any(gif, None).is_none());
        let decoder = UnsupportedAnimatedDecoder;
        assert!(decode_any(gif, Some(&decoder)).is_none());
        // 未知格式不调解码器。
        assert!(decode_any(b"xxx", Some(&decoder)).is_none());
    }
}

#[cfg(test)]
mod host_builtins_p3_gif_tests {
    use super::*;

    #[test]
    fn probe_gif_ignores_netscape_bytes_inside_image_data_subblocks() {
        let mut gif = Vec::new();
        gif.extend_from_slice(b"GIF89a");
        gif.extend_from_slice(&[2, 0, 3, 0, 0x00, 0, 0]); // 2x3, no GCT
        // 无扩展，直接一个 1x1 图像描述符（9 字节含 packed=0）。
        gif.push(0x2C);
        gif.extend_from_slice(&[0, 0, 0, 0, 1, 0, 1, 0, 0]);
        gif.push(2); // LZW minimum code size
        let mut fake = vec![0x21, 0xFF, 0x0B];
        fake.extend_from_slice(b"NETSCAPE2.0");
        fake.extend_from_slice(&[0x03, 0x01, 5, 0, 0]);
        gif.push(fake.len() as u8);
        gif.extend_from_slice(&fake);
        gif.push(0); // 数据子块终止
        gif.push(0x3B); // trailer
        let info = probe_gif(&gif).expect("valid structured gif");
        assert_eq!((info.width, info.height), (2, 3));
        assert_eq!(info.loop_count, None, "bytes inside LZW subblock must not be parsed as an extension");
        // 截断子块链必须失败关闭，不返回半成品。
        let mut truncated = gif.clone();
        truncated.pop();
        truncated.pop();
        assert!(probe_gif(&truncated).is_none());
    }

    #[test]
    fn probe_gif_walks_local_color_table_and_skips_unknown_extensions() {
        let mut gif = Vec::new();
        gif.extend_from_slice(b"GIF89a");
        gif.extend_from_slice(&[1, 0, 1, 0, 0x80, 0, 0]); // global color table 2 entries = 6 bytes
        gif.extend_from_slice(&[0, 0, 0, 255, 255, 255]);
        // 注释扩展 21 FE：子块 "NETSCAPE2.0" 是普通文本，不能当应用扩展
        gif.extend_from_slice(&[0x21, 0xFE, 11]);
        gif.extend_from_slice(b"NETSCAPE2.0");
        gif.push(0);
        // 图像描述符带局部色表（4 项 = 12 字节）
        gif.push(0x2C);
        gif.extend_from_slice(&[0, 0, 0, 0, 1, 0, 1, 0, 0x81]);
        gif.extend_from_slice(&[0u8; 12]);
        gif.extend_from_slice(&[2, 2, 1, 2, 0]); // min code + one data subblock len2 + terminator
        gif.push(0x3B);
        let info = probe_gif(&gif).expect("valid gif with LCT");
        assert_eq!((info.width, info.height, info.loop_count), (1, 1, None));
    }
}
