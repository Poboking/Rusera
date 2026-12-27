//! W28-L1：宿主侧字形覆盖度掩码合成纯核（`core/host/GlyphMaskHost.kt` 等价移植）。
//!
//! 背景：`:core-vm` 没有字体栅格器，`GDRAWTEXT` 的 M11-D 形态是「推进盒」替代字形；
//! 本模块补的是真字形的**数据通道 + 合成运算**：宿主（Android 侧 Paint/Bitmap 提 alpha、
//! desktop canvas 字体引擎）按码位交出 8 位覆盖度掩码，核心侧把「画刷填充 + 画笔描边」
//! 两遍合成进 [`GraphicsBuffer`] 的像素数组，对应原版 `GraphicsImage.GDrawString`
//! （`emuera-cs/.../Game/image/GraphicsImage.cs:154-188`）的 `FillPath`（:172-179）
//! → `DrawPath`（:180-187）两遍。
//!
//! 与 Kotlin 一致的能力判定：消费点经可选 host 能力探测（[`GlyphMaskHostProvider`]），
//! 没有 provider / host 为 null / 某码位返回 null 掩码都回落推进盒，行为与 M11-D 逐位一致。
//!
//! W28-R2-L1 r9：本模块在纯函数核之外补齐 host 侧接缝——[`GlyphRequest`]、
//! [`GlyphMaskHost`] 能力 trait、[`GlyphMaskHostProvider`] 探测 trait；`HostBundle` 实现
//! provider 并持可注入槽（仿 `ImageDecoderHost`）。desktop 侧用 canvas 文本引擎实现
//! [`GlyphMaskHost`]（`rusera_desktop::glyph_mask_host::CanvasGlyphMaskHost`）。
//! **exec/builtins 的 GDRAWTEXT 消费点仍属禁改面**：未来接线只需
//! `host.glyph_mask_host().and_then(|h| h.glyph_mask(cp, &req))` 后调 [`composite_glyph_mask`]，
//! 无 provider / 返回 `None` 时回落既有推进盒。
//!
//! 原点系约定（宿主实现者必须逐字遵守，Kotlin `GlyphMaskHost.kt:39-67`）：
//! 掩码左上角 `(mask(0,0))` 贴在画布 `(⌊penX⌋ + bearing_x, lineTop + bearing_y)`；
//! `bearing_x` 正数向右、不参与 advance；`bearing_y` 正数向下（行盒顶系，非基线系）；
//! 两者可为负，越界部分由合成按 Long 坐标裁到画布内、不报错。

use crate::graphics_buffer::GraphicsBuffer;

/// 单个码位的覆盖度掩码（行主序，`alpha[y*width+x]` = 0..255 覆盖度）。
///
/// 自洽性（宽高为正、`alpha.len() == width*height`）由 [`GlyphMask::is_sane`] 判定；
/// 不自洽的掩码视为宿主实现缺陷，调用方回落推进盒，合成函数也直接无操作。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlyphMask {
    pub width: i32,
    pub height: i32,
    /// 掩码左缘相对笔位的水平偏移（正数向右）；不参与推进。
    pub bearing_x: i32,
    /// 掩码顶缘相对行盒顶的垂直偏移（正数向下）。
    pub bearing_y: i32,
    /// 行主序覆盖度，长度须为 `width*height`。
    pub alpha: Vec<u8>,
}

impl GlyphMask {
    /// 宽高为正、`width*height` 落在 i32 内且与 `alpha` 长度一致。
    pub fn is_sane(&self) -> bool {
        if self.width <= 0 || self.height <= 0 {
            return false;
        }
        let n = self.width as i64 * self.height as i64;
        n <= i32::MAX as i64 && self.alpha.len() as i64 == n
    }
}

/// 取掩码的请求三键（Kotlin `GlyphRequest`，`GlyphMaskHost.kt:34`）。
///
/// - `font_name`：本行测量用字体名（缓冲 `GSETFONT` 请求名；缓冲未设字体时是回退
///   `Config.FontName`）；宿主据此映射具体字面，映射/回落策略属宿主侧。
/// - `size_px`：em 字号（像素）。
/// - `style_mask`：FontStyle 位掩码（Bold=1 / Italic=2 / Strikeout=4 / Underline=8，
///   `GlyphMaskHost.kt:30`）；宿主可忽略不支持的位，但不得把它当已生效宣称。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GlyphRequest {
    pub font_name: Option<String>,
    pub size_px: f64,
    pub style_mask: u32,
}

impl GlyphRequest {
    pub fn new(font_name: Option<String>, size_px: f64, style_mask: u32) -> Self {
        Self {
            font_name,
            size_px,
            style_mask,
        }
    }
}

/// 宿主字形掩码能力（Kotlin `GlyphMaskHost`，`GlyphMaskHost.kt:76-79`）。
///
/// 取单个码位的 8 位覆盖度掩码；`None` = 无此字形（调用方回落推进盒）。
/// 掩码原点系（bearing）与 alpha 布局见模块头与 [`GlyphMask`] 文档。
pub trait GlyphMaskHost {
    fn glyph_mask(&self, cp: u32, req: &GlyphRequest) -> Option<GlyphMask>;
}

/// 宿主透出点（Kotlin `GlyphMaskHostProvider`，`GlyphMaskHost.kt:88`）。
///
/// Kotlin 消费方写 `(c.host as? GlyphMaskHostProvider)?.glyphMaskHost`；Rust 无跨 trait
/// 向下转型，host 侧由 `HostBundle` 实现本 trait，未来 exec/builtins 持 `&HostBundle`
/// 或 `&dyn GlyphMaskHostProvider` 即可探测，`BuiltinHost` 本身无需改动。
pub trait GlyphMaskHostProvider {
    fn glyph_mask_host(&self) -> Option<&dyn GlyphMaskHost>;
}

/// 把一块字形掩码合成进 `buffer`（Kotlin `compositeGlyphMask` 等价）。
///
/// - **fill**：brush 色按 alpha 预乘混合（`a = (fillA * cov) / 255` 整除截尾），再经
///   [`GraphicsBuffer::blend_pixel`] 做 source-over；`cov == 0` 或合成 alpha 为 0 的像素跳过。
/// - **outline**：掩码集（cov>0）的切比雪夫距离在 `1..=outline_width` 内、且自身不属于
///   掩码集的像素，以 `outline_color` **原样**（自带 alpha）着色；`outline_width <= 0` 不描，
///   超过掩码尺寸时饱和到 `max(width,height)`。
/// - 先 fill 后 outline（FillPath → DrawPath）；两集合按构造不相交，顺序在结果上不可见。
/// - 贴放坐标 `dest_x/dest_y` 为 i64（GDRAWTEXT 原点可含 Int 极值），画布外丢弃、不报错。
///
/// `mask` 未过 [`GlyphMask::is_sane`] 或缓冲未创建时直接无操作。
pub fn composite_glyph_mask(
    buffer: &mut GraphicsBuffer,
    dest_x: i64,
    dest_y: i64,
    mask: &GlyphMask,
    fill_color: u32,
    outline_color: u32,
    outline_width: i64,
) {
    if !mask.is_sane() || !buffer.is_created() {
        return;
    }
    let w = mask.width as i64;
    let h = mask.height as i64;
    let alpha = &mask.alpha;

    // ---- fill：brush 色按覆盖度预乘（FillPath，GraphicsImage.cs:172-179）----
    let brush_a = (fill_color >> 24) & 0xFF;
    if brush_a != 0 {
        let rgb = fill_color & 0x00FF_FFFF;
        for my in 0..h {
            let ty = dest_y + my;
            if ty < 0 || ty >= buffer.height() as i64 {
                continue;
            }
            let row_base = my as usize * mask.width as usize;
            for mx in 0..w {
                let cov = alpha[row_base + mx as usize] as u32;
                if cov == 0 {
                    continue;
                }
                let tx = dest_x + mx;
                if tx < 0 || tx >= buffer.width() as i64 {
                    continue;
                }
                let a = (brush_a * cov) / 255;
                if a == 0 {
                    continue;
                }
                buffer.blend_pixel(tx as i32, ty as i32, (a << 24) | rgb);
            }
        }
    }

    // ---- outline：掩码边界（膨胀 penWidth 减自身）描 pen 色（DrawPath，:180-187）----
    if outline_width > 0 && ((outline_color >> 24) & 0xFF) != 0 {
        let radius = outline_width.min(w.max(h)).max(0) as i32;
        // 前缀和：每像素附近是否有覆盖改为 O(1) 矩形计数，整体 O(w*h + 输出范围)，
        // 不再对每个输出像素重扫 (2r+1)^2 窗口（旧实现大字号粗描边为四次方级）。
        let prefix = build_coverage_prefix(alpha, mask.width, mask.height);
        let stride = mask.width as usize + 1;
        for my in -radius as i64..h + radius as i64 {
            let ty = dest_y + my;
            if ty < 0 || ty >= buffer.height() as i64 {
                continue;
            }
            for mx in -radius as i64..w + radius as i64 {
                let tx = dest_x + mx;
                if tx < 0 || tx >= buffer.width() as i64 {
                    continue;
                }
                let inside = mx >= 0 && mx < w && my >= 0 && my < h;
                if inside {
                    let idx = my as usize * mask.width as usize + mx as usize;
                    if (alpha[idx] & 0xFF) != 0 {
                        continue;
                    }
                }
                if !coverage_near_from_prefix(
                    &prefix,
                    stride,
                    mask.width,
                    mask.height,
                    mx,
                    my,
                    radius,
                ) {
                    continue;
                }
                buffer.blend_pixel(tx as i32, ty as i32, outline_color);
            }
        }
    }
}

/// 掩码覆盖位图（`alpha & 0xFF != 0`）的二维前缀和，步长 `w + 1`，尺寸 `(h+1)*(w+1)`。
fn build_coverage_prefix(alpha: &[u8], w: i32, h: i32) -> Vec<u32> {
    let w = w.max(0) as usize;
    let h = h.max(0) as usize;
    let stride = w + 1;
    let mut prefix = vec![0u32; stride * (h + 1)];
    for y in 0..h {
        let mut run = 0u32;
        for x in 0..w {
            if (alpha[y * w + x] & 0xFF) != 0 {
                run += 1;
            }
            prefix[(y + 1) * stride + (x + 1)] = prefix[y * stride + (x + 1)] + run;
        }
    }
    prefix
}

/// 像素 `(x,y)`（可越出掩码矩形）的切比雪夫距离 `radius` 内是否存在覆盖度 > 0 的掩码像素。
/// 用前缀和做夹取后的矩形求和；负坐标先夹到 0 再转 usize，全程无未检查负数转换。
fn coverage_near_from_prefix(
    prefix: &[u32],
    stride: usize,
    w: i32,
    h: i32,
    x: i64,
    y: i64,
    radius: i32,
) -> bool {
    let r = i64::from(radius);
    let x0 = (x - r).max(0);
    let x1 = (x + r).min(i64::from(w) - 1);
    let y0 = (y - r).max(0);
    let y1 = (y + r).min(i64::from(h) - 1);
    if x0 > x1 || y0 > y1 {
        return false;
    }
    let (x0, x1, y0, y1) = (x0 as usize, x1 as usize, y0 as usize, y1 as usize);
    let sum = i64::from(prefix[(y1 + 1) * stride + (x1 + 1)])
        - i64::from(prefix[y0 * stride + (x1 + 1)])
        - i64::from(prefix[(y1 + 1) * stride + x0])
        + i64::from(prefix[y0 * stride + x0]);
    sum > 0
}

/// 像素 `(x,y)`（可越出掩码矩形）的切比雪夫距离 `radius` 内是否存在覆盖度 > 0 的掩码像素。
/// 窗口按掩码矩形夹取：矩形外像素到 mask 集的距离即「到矩形内最近覆盖像素」的切比雪夫距离。
#[cfg(test)]
fn has_coverage_near(
    alpha: &[u8],
    w: i32,
    h: i32,
    x: i64,
    y: i64,
    radius: i32,
) -> bool {
    let r = i64::from(radius);
    let x0 = (x - r).max(0);
    let x1 = (x + r).min(i64::from(w) - 1);
    let y0 = (y - r).max(0);
    let y1 = (y + r).min(i64::from(h) - 1);
    if x0 > x1 || y0 > y1 {
        return false;
    }
    let (x0, x1, y0, y1) = (x0 as usize, x1 as usize, y0 as usize, y1 as usize);
    for yy in y0..=y1 {
        let base = yy * w as usize;
        for xx in x0..=x1 {
            if (alpha[base + xx] & 0xFF) != 0 {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(w: usize, h: usize) -> GraphicsBuffer {
        let mut b = GraphicsBuffer::new(1);
        b.create(w, h);
        b
    }

    #[test]
    fn sane_rejects_bad_shape_and_length() {
        let ok = GlyphMask {
            width: 2,
            height: 2,
            bearing_x: 0,
            bearing_y: 0,
            alpha: vec![1, 2, 3, 4],
        };
        assert!(ok.is_sane());
        assert!(!GlyphMask { width: 0, height: 1, ..ok.clone() }.is_sane());
        assert!(!GlyphMask { width: 2, height: 2, alpha: vec![1, 2, 3], ..ok.clone() }.is_sane());
        assert!(!GlyphMask { width: 2, height: 2, alpha: vec![0; 5], ..ok.clone() }.is_sane());
    }

    #[test]
    fn fill_premultiplies_alpha_and_blends_over_transparent() {
        // 1x1 掩码 cov=128，fill 纯红不透明；预乘 a=128，源-over 到透明底得 A=128/R=255。
        let mask = GlyphMask {
            width: 1,
            height: 1,
            bearing_x: 0,
            bearing_y: 0,
            alpha: vec![128],
        };
        let mut buf = buffer(1, 1);
        composite_glyph_mask(&mut buf, 0, 0, &mask, 0xFFFF_0000, 0, 0);
        assert_eq!(buf.pixel_at(0, 0), 0x80FF_0000);
    }

    #[test]
    fn outline_paints_neighbor_but_skips_mask_core() {
        // 3x3 缓冲，1x1 实心掩码贴中心 (1,1)；penWidth=1 描绿。
        let mask = GlyphMask {
            width: 1,
            height: 1,
            bearing_x: 0,
            bearing_y: 0,
            alpha: vec![255],
        };
        let mut buf = buffer(3, 3);
        composite_glyph_mask(&mut buf, 1, 1, &mask, 0x0000_0000, 0xFF00_FF00, 1);
        // 中心是掩码自身（fill A=0 不画、outline 跳过），保持透明。
        assert_eq!(buf.pixel_at(1, 1), 0x0000_0000);
        // 左邻在切比雪夫距离 1 内，被描成不透明绿。
        assert_eq!(buf.pixel_at(0, 1), 0xFF00_FF00);
        // 对角邻同样在 3x3 方核内。
        assert_eq!(buf.pixel_at(0, 0), 0xFF00_FF00);
    }

    #[test]
    fn clips_negative_dest_without_panic() {
        let mask = GlyphMask {
            width: 2,
            height: 2,
            bearing_x: 0,
            bearing_y: 0,
            alpha: vec![255; 4],
        };
        let mut buf = buffer(4, 4);
        composite_glyph_mask(&mut buf, -100, -100, &mask, 0xFFFF_0000, 0xFF00_FF00, 2);
        assert_eq!(buf.pixel_at(0, 0), 0x0000_0000);
    }

    #[test]
    fn unsane_mask_is_noop() {
        let mask = GlyphMask { width: 1, height: 1, bearing_x: 0, bearing_y: 0, alpha: vec![] };
        let mut buf = buffer(2, 2);
        composite_glyph_mask(&mut buf, 0, 0, &mask, 0xFFFF_0000, 0xFF00_FF00, 1);
        assert_eq!(buf.pixel_at(0, 0), 0x0000_0000);
    }
}

#[cfg(test)]
mod host_outline_prefix_oracle_tests {
    use super::*;

    #[test]
    fn prefix_window_matches_bruteforce_for_interior_border_and_negative_coords() {
        // 多种掩码形状/覆盖分布（含全空、单点、边缘、带 alpha 但 RGB 为 0），半径 0..5，
        // 坐标覆盖负值、矩形内空洞与外部四角，逐点与旧 O(r^2) 参考实现比较。
        for (w, h) in [(1, 1), (2, 3), (4, 5), (7, 3)] {
            let mut alpha = vec![0u8; w * h];
            for i in 0..w * h {
                // 稀疏覆盖：每 3 个里 1 个，值用不同 alpha 高位，确保只看低字节。
                alpha[i] = if (i * 7 + 3) % 5 == 0 { 0x80 | (1 << (i % 8)) } else { 0 };
            }
            let prefix = build_coverage_prefix(&alpha, w as i32, h as i32);
            let stride = w + 1;
            for r in 0..=5i32 {
                for y in -6..h as i64 + 6 {
                    for x in -6..w as i64 + 6 {
                        let got = coverage_near_from_prefix(&prefix, stride, w as i32, h as i32, x, y, r);
                        let want = has_coverage_near(&alpha, w as i32, h as i32, x, y, r);
                        assert_eq!(got, want, "w={w} h={h} r={r} x={x} y={y}");
                    }
                }
            }
        }
    }
}
