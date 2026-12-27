//! `core/host/GraphicsBuffer.kt` 中可在 headless 软件像素上落地的缓冲级纯操作：
//! 字节账（:205/:485/:1060）、`strokeRect`（:1380-1407）、PNG 降级编码/晋升解码
//! （`demotePixelsToPng`/`encodeForDemote` 的 headless 等价，png 0.18 已在离线 lock）。
//!
//! 不映射的 Android 面（显式剩余，不造桩）：`OffHeapPixels` direct buffer 迁移
//! （`demotePixelsToNative`/`demoteToNativeLocked`/`claimOffHeap`）、`PngPayloadStore` mmap
//! 载荷、`createDeferred` 延迟解码与 `regionPixels` 区域懒解（需文件源 + 解码器接线，留 B1b）。

use crate::graphics_buffer::GraphicsBuffer;

/// 单像素字节数（`GRAPHICS_BYTES_PER_PIXEL = 4`，`GraphicsBuffer.kt:2300`）。
pub const BYTES_PER_PIXEL: i64 = 4;

/// 已解码像素阵列字节（`GraphicsBuffer.pixelBytes`：`w*h*4`；降级态恒 0）。
pub fn pixel_bytes(width: i32, height: i32) -> i64 {
    (width.max(0) as i64).saturating_mul(height.max(0) as i64).saturating_mul(BYTES_PER_PIXEL)
}

/// 本代实际占有字节（`GraphicsBuffer.retainedBytes`，:205）：降级态含 PNG 压缩载荷，
/// 否则为像素阵列字节。
pub fn retained_bytes(width: i32, height: i32, demoted_png_len: Option<usize>) -> i64 {
    match demoted_png_len {
        Some(len) => len as i64,
        None => pixel_bytes(width, height),
    }
}

/// native 像素字节（headless 无 off-heap，与像素阵列同值；真实 direct buffer 为剩余项）。
pub fn native_pixel_bytes(width: i32, height: i32) -> i64 {
    pixel_bytes(width, height)
}

/// 矩形描边（`GraphicsBuffer.strokeRect`，:1380-1407）：只画框内边，SourceOver 合成。
/// 坐标按 i64 求交后丢弃画布外部分；`thickness<=0` 直接返回（Kotlin 入口仍 bump 写代数，
/// 写代数由 [`super::graphics_pool::GraphicsEvictionController::note_write`] 在宿主侧记账）。
pub fn stroke_rect(
    buf: &mut GraphicsBuffer,
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
    argb: u32,
    thickness: i64,
) {
    if thickness <= 0 {
        return;
    }
    let left = x0.min(x1);
    let top = y0.min(y1);
    let right = x0.max(x1);
    let bottom = y0.max(y1);
    let w = buf.width() as i64;
    let h = buf.height() as i64;
    let cx0 = 0i64.max(left);
    let cy0 = 0i64.max(top);
    let cx1 = w.min(right);
    let cy1 = h.min(bottom);
    if cx0 >= cx1 || cy0 >= cy1 {
        return;
    }
    // 极端坐标/线宽不得在 debug 溢出 panic；饱和运算使内边界落在 i64 可表示范围。
    let inner_left = left.saturating_add(thickness);
    let inner_right = right.saturating_sub(thickness);
    let inner_top = top.saturating_add(thickness);
    let inner_bottom = bottom.saturating_sub(thickness);
    for ty in cy0..cy1 {
        let on_horizontal_edge = ty < inner_top || ty >= inner_bottom;
        for tx in cx0..cx1 {
            if on_horizontal_edge || tx < inner_left || tx >= inner_right {
                buf.blend_pixel(tx as i32, ty as i32, argb);
            }
        }
    }
}

/// 降级 PNG 编码失败原因：区分「输入缓冲尺寸非法」与「编码器真实报错」，不再都压成 None。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PngDemoteError {
    InvalidSize { width: i32, height: i32 },
    Encode(String),
}

impl std::fmt::Display for PngDemoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidSize { width, height } => {
                write!(f, "PNG 降级编码失败：缓冲尺寸非法 {width}x{height}")
            }
            Self::Encode(detail) => write!(f, "PNG 降级编码失败：{detail}"),
        }
    }
}

impl std::error::Error for PngDemoteError {}

/// 把缓冲当前像素编码为 RGBA8 PNG（`encodeForDemote` 的 headless 等价）。
/// 尺寸非法返回 [`PngDemoteError::InvalidSize`]；png 编码阶段错误返回
/// [`PngDemoteError::Encode`] 并保留具体阶段/原因，不再与尺寸错误混为 `None`。
pub fn encode_png_demote(buf: &GraphicsBuffer) -> Result<Vec<u8>, PngDemoteError> {
    let w = buf.width();
    let h = buf.height();
    if w <= 0 || h <= 0 {
        return Err(PngDemoteError::InvalidSize { width: w, height: h });
    }
    let pixel_count = (w as usize)
        .checked_mul(h as usize)
        .ok_or(PngDemoteError::InvalidSize { width: w, height: h })?;
    let capacity = pixel_count
        .checked_mul(4)
        .ok_or(PngDemoteError::InvalidSize { width: w, height: h })?;
    let mut rgba = Vec::with_capacity(capacity);
    for y in 0..h {
        for x in 0..w {
            let c = buf.pixel_at(x, y);
            rgba.push(((c >> 16) & 0xFF) as u8); // R
            rgba.push(((c >> 8) & 0xFF) as u8); // G
            rgba.push((c & 0xFF) as u8); // B
            rgba.push(((c >> 24) & 0xFF) as u8); // A
        }
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w as u32, h as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc
            .write_header()
            .map_err(|e| PngDemoteError::Encode(format!("写 PNG 头失败：{e}")))?;
        writer
            .write_image_data(&rgba)
            .map_err(|e| PngDemoteError::Encode(format!("写 PNG 像素数据失败：{e}")))?;
    }
    Ok(out)
}

/// 解码 PNG 为行主序 `0xAARRGGBB` 像素（降级态首次真读时透明晋升用）。
/// 仅支持 RGBA8/RGB8；其它色彩类型返回 `None`（调用方按晋升失败处理，不造透明图）。
pub fn decode_png_rgba(bytes: &[u8]) -> Option<(usize, usize, Vec<u32>)> {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder.read_info().ok()?;
    let mut raw = vec![0u8; reader.output_buffer_size().unwrap_or(0)];
    let info = reader.next_frame(&mut raw).ok()?;
    let w = info.width as usize;
    let h = info.height as usize;
    // 只接受 8-bit RGBA/RGB：16-bit 样本的高字节不是独立像素，按 8-bit 切片会静默误解。
    let (channels, rgb) = match (info.color_type, info.bit_depth) {
        (png::ColorType::Rgba, png::BitDepth::Eight) => (4usize, false),
        (png::ColorType::Rgb, png::BitDepth::Eight) => (3usize, true),
        _ => return None,
    };
    let expected = w.checked_mul(h)?.checked_mul(channels)?;
    if raw.len() < expected {
        return None;
    }
    let pixels = if rgb {
        raw[..expected]
            .chunks_exact(3)
            .map(|p| 0xFF00_0000 | ((p[0] as u32) << 16) | ((p[1] as u32) << 8) | p[2] as u32)
            .collect()
    } else {
        raw[..expected]
            .chunks_exact(4)
            .map(|p| u32::from_be_bytes([p[3], p[0], p[1], p[2]]))
            .collect()
    };
    Some((w, h, pixels))
}

#[cfg(test)]
mod png_demote_error_tests {
    use super::*;
    use crate::graphics_buffer::GraphicsBuffer;

    #[test]
    fn invalid_size_is_distinct_from_successful_encode_and_reports_dimensions() {
        let uncreated = GraphicsBuffer::new(1);
        let err = encode_png_demote(&uncreated).expect_err("uncreated buffer must not encode");
        assert_eq!(err, PngDemoteError::InvalidSize { width: 0, height: 0 });
        assert!(err.to_string().contains("尺寸非法"), "{err}");

        let mut b = GraphicsBuffer::new(2);
        b.create(2, 1);
        b.set_pixel(0, 0, 0xFF11_2233);
        let bytes = encode_png_demote(&b).expect("valid buffer encodes");
        assert!(bytes.starts_with(&[0x89, b'P', b'N', b'G']));
        let (w, h, pixels) = decode_png_rgba(&bytes).expect("roundtrip decode");
        assert_eq!((w, h), (2, 1));
        assert_eq!(pixels[0], 0xFF11_2233);
    }
}
