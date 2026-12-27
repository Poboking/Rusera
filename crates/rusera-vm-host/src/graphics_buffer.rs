//! 图形缓冲池（软件像素语义）与 CBG 背景池。
//!
//! 语义权威（4.981 蛇版）：Kotlin `core-vm .../host/GraphicsBuffer.kt`
//! （`GraphicsBuffer` 的生命周期、像素读写、`clear`/`clearRect`/`fillRect`/
//! `blendPixel`/`drawLine`，`GraphicsPool` 的惰性登记，`CbgPool` 的图层排序与按钮图）。
//! C# 锚：`GraphicsImage.cs` 簇（`dispose`/`clear`/`DrawLine` 的 GDI+ 行为）与
//! `FunctionMethodCreator.cs:7580-7684`（CBG 方法）。
//!
//! 未移植的是 Android 侧内存策略（堆额度、延迟解码、原生像素迁移、写版本号），
//! 它们只影响观测与源图失效，不改变脚本可见返回值与缓冲像素。

/// 单幅位图边长上限（与 Kotlin `GraphicsBuffer.kt` 的 `MAX_IMAGE_SIZE` 一致）。
pub const MAX_IMAGE_SIZE: i64 = 8192;
/// 未设置画刷时 GFILLRECTANGLE 的填充色（`0xFF000000`）。
pub const DEFAULT_BACK_COLOR: u32 = 0xFF00_0000;
/// 未设置画笔时 GDRAWLINE 的线色（`0xFFC0C0C0`）。
pub const DEFAULT_FORE_COLOR: u32 = 0xFFC0_C0C0;

/// 一幅图形缓冲（编号 + 可选像素表面 + 当前画刷/画笔）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphicsBuffer {
    id: i32,
    pixels: Option<Vec<u32>>,
    width: i32,
    height: i32,
    brush_color: Option<u32>,
    pen_color: Option<u32>,
    pen_width: i64,
}

/// source-over 直通域颜色合成（单一公式，`blend_pixel` 与热循环内联共用）。
/// `src` alpha=0 返回 `dst`；alpha=255 返回 `src`；其余按既有 oa/权重公式整数除法。
fn blend_over(d: u32, argb: u32) -> u32 {
    let a = (argb >> 24) & 0xFF;
    if a == 0 {
        return d;
    }
    if a == 255 {
        return argb;
    }
    let dst_a = (d >> 24) & 0xFF;
    let ia = 255 - a;
    let oa = a + dst_a * ia / 255;
    let w = dst_a * ia;
    let den = (oa * 255) as u64;
    let ch = |shift: u32| -> u64 {
        let s = ((argb >> shift) & 0xFF) as u64;
        let dd = ((d >> shift) & 0xFF) as u64;
        (s * a as u64 * 255 + dd * w as u64) / den
    };
    let r = ch(16);
    let g = ch(8);
    let b = ch(0);
    ((oa as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

impl GraphicsBuffer {
    pub fn new(id: i32) -> Self {
        Self {
            id,
            pixels: None,
            width: 0,
            height: 0,
            brush_color: None,
            pen_color: None,
            pen_width: 1,
        }
    }

    pub fn id(&self) -> i32 {
        self.id
    }

    /// 是否已 GCREATE（Kotlin `isCreated`：surface 非空，O(1)，不看宽高）。
    pub fn is_created(&self) -> bool {
        self.pixels.is_some()
    }

    /// 宽；未创建为 0（Kotlin `width`）。
    pub fn width(&self) -> i32 {
        self.width
    }

    /// 高；未创建为 0（Kotlin `height`）。
    pub fn height(&self) -> i32 {
        self.height
    }

    /// 清空整幅表面（GCREATE 先 `dispose()` 再分配，Kotlin `create(w,h)`）。
    pub fn create(&mut self, w: usize, h: usize) {
        // 与 create_from_argb 同一套尺寸闸：0 / 超 MAX_IMAGE_SIZE / 像素数溢出都不分配，
        // 失败关闭为空表面（调用方 GCREATE 仍先自行校验返回 0/CodeEE，不依赖此处兜底）。
        let Some(pixel_count) = w.checked_mul(h) else {
            self.dispose();
            return;
        };
        if w == 0
            || h == 0
            || w > MAX_IMAGE_SIZE as usize
            || h > MAX_IMAGE_SIZE as usize
            || pixel_count > isize::MAX as usize
        {
            self.dispose();
            return;
        }
        self.dispose();
        self.width = w as i32;
        self.height = h as i32;
        self.pixels = Some(vec![0u32; pixel_count]);
    }

    /// 从解码后的 `0xAARRGGBB` 像素直接建缓冲（Kotlin `createFromArgb`）。
    /// 尺寸非法（0 或超 `MAX_IMAGE_SIZE`）或像素长度不符返回 `false`，调用方按官方口径折 0。
    pub fn create_from_argb(&mut self, w: usize, h: usize, pixels: Vec<u32>) -> bool {
        if w == 0 || h == 0 || w > MAX_IMAGE_SIZE as usize || h > MAX_IMAGE_SIZE as usize {
            return false;
        }
        let Some(pixel_count) = w.checked_mul(h) else {
            return false;
        };
        if pixels.len() != pixel_count {
            return false;
        }
        self.dispose();
        self.width = w as i32;
        self.height = h as i32;
        self.pixels = Some(pixels);
        true
    }

    /// 释放表面并复位画刷/画笔（Kotlin `dispose()`）。
    pub fn dispose(&mut self) {
        self.pixels = None;
        self.width = 0;
        self.height = 0;
        self.brush_color = None;
        self.pen_color = None;
        self.pen_width = 1;
    }

    /// 读像素（越界返回 0，Kotlin `pixelAt`）。
    pub fn pixel_at(&self, x: i32, y: i32) -> u32 {
        let Some(px) = &self.pixels else { return 0 };
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return 0;
        }
        px[(y as usize) * (self.width as usize) + (x as usize)]
    }

    /// 写像素（越界忽略，Kotlin `setPixel`）。
    pub fn set_pixel(&mut self, x: i32, y: i32, argb: u32) {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return;
        }
        if let Some(px) = self.pixels.as_mut() {
            px[(y as usize) * (self.width as usize) + (x as usize)] = argb;
        }
    }

    /// 紧排 RGBA8 导出（`w*h*4`，行主序）；未创建返回 `false`。`0xAARRGGBB` → RGBA 通道重排。
    /// 直读 `pixels` 切片，不走逐像素访问器。
    pub fn copy_rgba8(&self, out: &mut Vec<u8>) -> bool {
        let Some(px) = &self.pixels else { return false };
        let w = self.width as usize;
        let h = self.height as usize;
        out.clear();
        out.reserve(w * h * 4);
        for c in px.iter() {
            let a = ((c >> 24) & 0xFF) as u8;
            let r = ((c >> 16) & 0xFF) as u8;
            let g = ((c >> 8) & 0xFF) as u8;
            let b = (c & 0xFF) as u8;
            out.extend_from_slice(&[r, g, b, a]);
        }
        true
    }

    /// 把源缓冲按源矩形 `(sx,sy,sw,sh)` 最近邻采样贴进本缓冲目标矩形 `(dx,dy,dw,dh)`。
    ///
    /// 语义对齐 Kotlin `GraphicsBuffer.blitFrom`（无颜色矩阵分支）：目标裁剪到表面；
    /// 源采样钳到源矩形内；逐像素 [`Self::blend_pixel`] source-over；空矩形/越界不写。
    /// 缩放取样为最近邻（`i*sw/dw` 整除，与 C# int 乘除同构；双线性差异属契约 §4 A4 豁免）。
    pub fn blit_from(
        &mut self,
        src: &GraphicsBuffer,
        dx: i32,
        dy: i32,
        dw: i32,
        dh: i32,
        sx: i32,
        sy: i32,
        sw: i32,
        sh: i32,
    ) {
        if dw <= 0 || dh <= 0 || sw <= 0 || sh <= 0 {
            return;
        }
        let (dst_w, dst_h) = (self.width, self.height);
        if dst_w <= 0 || dst_h <= 0 {
            return;
        }
        let src_w = src.width;
        let src_h = src.height;
        if src_w <= 0 || src_h <= 0 {
            return;
        }
        let dx_l = dx as i64;
        let dy_l = dy as i64;
        let dw_l = dw as i64;
        let dh_l = dh as i64;
        let i_lo = (0i64).max(-dx_l);
        let i_hi = dw_l.min(dst_w as i64 - dx_l);
        let j_lo = (0i64).max(-dy_l);
        let j_hi = dh_l.min(dst_h as i64 - dy_l);
        if i_lo >= i_hi || j_lo >= j_hi {
            return;
        }
        let sw_l = sw as i64;
        let sh_l = sh as i64;
        let sx_l = sx as i64;
        let sy_l = sy as i64;
        let src_x = |i: i64| -> i32 { (sx_l + (i * sw_l / dw_l).clamp(0, sw_l - 1)) as i32 };
        let src_y = |j: i64| -> i32 { (sy_l + (j * sh_l / dh_l).clamp(0, sh_l - 1)) as i32 };
        let src_pixels = src.pixels.as_deref();
        let Some(dst_pixels) = self.pixels.as_mut() else { return };
        let dst_stride = dst_w as usize;
        for j in j_lo..j_hi {
            let ty = (dy_l + j) as i32;
            let py = src_y(j);
            let dst_row = ty as usize * dst_stride;
            for i in i_lo..i_hi {
                let px = src_x(i);
                // 目标已裁剪到表面，行内直接下标写入，不再每像素走 blend_pixel 的越界检查。
                // 源越界/未创建按 pixel_at 语义取透明 0（alpha=0 直接跳过）。
                let raw = if px >= 0 && py >= 0 && px < src_w && py < src_h {
                    src_pixels
                        .map(|p| p[py as usize * src_w as usize + px as usize])
                        .unwrap_or(0)
                } else {
                    0
                };
                if (raw >> 24) == 0 {
                    continue;
                }
                let tx = (dx_l + i) as usize;
                let slot = &mut dst_pixels[dst_row + tx];
                *slot = blend_over(*slot, raw);
            }
        }
    }

    /// 整幅填充（Kotlin `clear(argb)`：alpha==0 时写全透明黑 0，其余直填）。
    pub fn clear(&mut self, argb: u32) {
        let Some(px) = self.pixels.as_mut() else { return };
        let v = if (argb >> 24) == 0 { 0 } else { argb };
        px.fill(v);
    }

    /// 矩形填充（Kotlin `fillRect` 的 replace=true 形态；GDI+ clearRect 口径）。
    pub fn clear_rect(&mut self, x: i32, y: i32, w: i32, h: i32, argb: u32) {
        self.fill_rect(x, y, w, h, argb, true);
    }

    /// 矩形填充（Kotlin `fillRect`：裁剪到表面；非 replace 时 alpha==0 早退、逐像素合成）。
    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, argb: u32, replace: bool) {
        if w <= 0 || h <= 0 || self.width <= 0 || self.height <= 0 {
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = ((self.width as i64).min(x as i64 + w as i64)) as i32;
        let y1 = ((self.height as i64).min(y as i64 + h as i64)) as i32;
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        if !replace && (argb >> 24) == 0 {
            return;
        }
        let v = if replace && (argb >> 24) == 0 { 0 } else { argb };
        let Some(px) = self.pixels.as_mut() else { return };
        let stride = self.width as usize;
        let a = (argb >> 24) & 0xFF;
        for ty in y0..y1 {
            let row = ty as usize * stride;
            let span = &mut px[row + x0 as usize..row + x1 as usize];
            if replace || a == 255 {
                // replace 的 v（alpha0 归零）或非 replace alpha255 都是直写。
                span.fill(if replace { v } else { argb });
            } else {
                for slot in span {
                    *slot = blend_over(*slot, argb);
                }
            }
        }
    }

    /// 直通域 Alpha 合成单像素（Kotlin `blendPixel`；越界/alpha==0 静默跳过，alpha==255 直写）。
    pub fn blend_pixel(&mut self, x: i32, y: i32, argb: u32) {
        let a = (argb >> 24) & 0xFF;
        if a == 0 {
            return;
        }
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return;
        }
        let Some(px) = self.pixels.as_mut() else { return };
        let idx = (y as usize) * (self.width as usize) + (x as usize);
        px[idx] = blend_over(px[idx], argb);
    }

    /// 画线（Kotlin `drawLine`：Liang-Barsky 裁剪 + 整数 Bresenham，不抗锯齿）。
    pub fn draw_line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, argb: u32) {
        if self.width <= 0 || self.height <= 0 {
            return;
        }
        let ax = x0 as f64;
        let ay = y0 as f64;
        let ddx = x1 as f64 - ax;
        let ddy = y1 as f64 - ay;
        let mut t0 = 0.0f64;
        let mut t1 = 1.0f64;
        let clip = |p: f64, q: f64, t0: &mut f64, t1: &mut f64| -> bool {
            if p == 0.0 {
                return q >= 0.0;
            }
            let r = q / p;
            if p < 0.0 {
                if r > *t1 {
                    return false;
                }
                if r > *t0 {
                    *t0 = r;
                }
            } else {
                if r < *t0 {
                    return false;
                }
                if r < *t1 {
                    *t1 = r;
                }
            }
            true
        };
        let max_x = (self.width - 1) as f64;
        let max_y = (self.height - 1) as f64;
        if !clip(-ddx, ax, &mut t0, &mut t1) {
            return;
        }
        if !clip(ddx, max_x - ax, &mut t0, &mut t1) {
            return;
        }
        if !clip(-ddy, ay, &mut t0, &mut t1) {
            return;
        }
        if !clip(ddy, max_y - ay, &mut t0, &mut t1) {
            return;
        }
        let coerce = |v: i64, hi: i64| v.max(0).min(hi);
        let mut x = coerce((ax + t0 * ddx) as i64, self.width as i64 - 1);
        let mut y = coerce((ay + t0 * ddy) as i64, self.height as i64 - 1);
        let ex = coerce((ax + t1 * ddx) as i64, self.width as i64 - 1);
        let ey = coerce((ay + t1 * ddy) as i64, self.height as i64 - 1);
        let dx = (ex - x).abs();
        let dy = -(ey - y).abs();
        let sx = if x < ex { 1 } else { -1 };
        let sy = if y < ey { 1 } else { -1 };
        let mut err = dx + dy;
        let max_steps = dx - dy + 2;
        let mut steps = 0i64;
        if (argb >> 24) == 0 {
            return;
        }
        let Some(px) = self.pixels.as_mut() else { return };
        let stride = self.width as usize;
        loop {
            // 端点已由 Liang-Barsky 裁剪并 coerce 到 [0,width-1]×[0,height-1]；
            // Bresenham 在两整数端点间单调步进，途中坐标始终在界内，直接下标合成。
            let slot = &mut px[y as usize * stride + x as usize];
            *slot = blend_over(*slot, argb);
            if (x == ex && y == ey) || steps >= max_steps {
                break;
            }
            steps += 1;
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x += sx;
            }
            if e2 <= dx {
                err += dx;
                y += sy;
            }
        }
    }

    pub fn brush_color(&self) -> Option<u32> {
        self.brush_color
    }
    pub fn set_brush_color(&mut self, c: u32) {
        self.brush_color = Some(c);
    }
    pub fn pen_color(&self) -> Option<u32> {
        self.pen_color
    }
    pub fn set_pen_color(&mut self, c: u32) {
        self.pen_color = Some(c);
    }
    pub fn pen_width(&self) -> i64 {
        self.pen_width
    }
    pub fn set_pen_width(&mut self, w: i64) {
        self.pen_width = w;
    }
}

/// 图形缓冲池。Kotlin `GraphicsPool` 对未登记编号在 `get(id)` 时惰性插入空缓冲。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GraphicsPool {
    buffers: std::collections::BTreeMap<i32, GraphicsBuffer>,
}

impl GraphicsPool {
    /// 取或惰性登记编号（Kotlin `get(id)` = `getOrPut(id) { GraphicsBuffer(id) }`）。
    pub fn get(&mut self, id: i32) -> &mut GraphicsBuffer {
        self.buffers
            .entry(id)
            .or_insert_with(|| GraphicsBuffer::new(id))
    }

    /// 只读窥视（不登记）。
    pub fn peek(&self, id: i32) -> Option<&GraphicsBuffer> {
        self.buffers.get(&id)
    }

    pub fn len(&self) -> usize {
        self.buffers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buffers.is_empty()
    }

    /// 全部登记编号（BTreeMap 升序；releaseUnused 遍历用，`GraphicsBuffer.kt:2902`）。
    pub fn ids(&self) -> impl Iterator<Item = i32> + '_ {
        self.buffers.keys().copied()
    }

    /// 摘除并返回条目（releaseUnused  dispose 后清空壳，`GraphicsBuffer.kt:2916`）。
    pub fn remove(&mut self, id: i32) -> Option<GraphicsBuffer> {
        self.buffers.remove(&id)
    }
}

/// CBG 图层绑定的一幅图（图形缓冲编号或精灵名）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CbgImage {
    Graphics(i32),
    Sprite {
        name: String,
        name_b: Option<String>,
    },
}

/// 一层 CBG 背景（对应 Kotlin `CbgPool.Layer` / C# `EmueraConsole.CBG` 表项）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CbgLayer {
    pub depth: i32,
    pub image: CbgImage,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub opacity: i32,
    pub is_button: bool,
    pub button_value: i32,
    pub tooltip: Option<String>,
}

/// CBG 背景池：按 depth 降序稳定排序（后加者同 depth 排后）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CbgPool {
    layers: Vec<CbgLayer>,
    button_map_gid: Option<i32>,
}

impl CbgPool {
    /// 追加一层并做 `sortByDescending { depth }`（Kotlin `CbgPool.add`）。
    pub fn add(&mut self, layer: CbgLayer) {
        self.layers.push(layer);
        self.layers.sort_by(|a, b| b.depth.cmp(&a.depth));
    }

    pub fn clear(&mut self) {
        self.layers.clear();
        self.button_map_gid = None;
    }

    /// 删除 depth 落在 `[zmin, zmax]` 的图层（跳过 depth==0 的保留层，与 Kotlin 一致）。
    pub fn remove_range(&mut self, zmin: i32, zmax: i32) {
        if zmin > zmax {
            return;
        }
        self.layers
            .retain(|l| l.depth == 0 || l.depth < zmin || l.depth > zmax);
    }

    /// 删除全部按钮层并清按钮图（Kotlin `CBGClearButton` 的 `clearButtons`）。
    pub fn clear_buttons(&mut self) {
        self.layers.retain(|l| !l.is_button);
        self.button_map_gid = None;
    }

    pub fn clear_button_map(&mut self) {
        self.button_map_gid = None;
    }

    pub fn layers(&self) -> &[CbgLayer] {
        &self.layers
    }

    pub fn button_map_gid(&self) -> Option<i32> {
        self.button_map_gid
    }

    pub fn set_button_map_gid(&mut self, gid: i32) {
        self.button_map_gid = Some(gid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_lifecycle_and_defaults() {
        let mut g = GraphicsBuffer::new(3);
        assert!(!g.is_created());
        assert_eq!((g.width(), g.height()), (0, 0));
        assert_eq!(g.pixel_at(0, 0), 0);
        g.create(4, 3);
        assert!(g.is_created());
        assert_eq!((g.width(), g.height()), (4, 3));
        assert_eq!(g.pen_width(), 1);
        g.set_brush_color(0xFF11_2233);
        g.set_pen_color(0xFF44_5566);
        g.set_pen_width(7);
        g.dispose();
        assert!(!g.is_created());
        assert_eq!((g.width(), g.height()), (0, 0));
        assert_eq!(g.brush_color(), None);
        assert_eq!(g.pen_color(), None);
        assert_eq!(g.pen_width(), 1);
    }

    #[test]
    fn pool_lazily_registers_id() {
        let mut pool = GraphicsPool::default();
        assert!(pool.peek(5).is_none());
        assert!(!pool.get(5).is_created());
        assert_eq!(pool.len(), 1);
        pool.get(5).create(2, 2);
        assert!(pool.peek(5).unwrap().is_created());
    }

    #[test]
    fn clear_and_fill_rect_alpha_rules() {
        // clear(alpha==0) 写全 0（pc-golden-root.txt:642 口径）。
        let mut g = GraphicsBuffer::new(0);
        g.create(4, 3);
        g.set_pixel(1, 1, 0xFFFF_FFFF);
        g.clear(0x0012_3456);
        for y in 0..2 {
            for x in 0..3 {
                assert_eq!(g.pixel_at(x, y), 0);
            }
        }
        g.clear(0xFF01_0203);
        assert_eq!(g.pixel_at(3, 2), 0xFF01_0203);

        // 非 replace 的 fillRect：alpha==0 直接早退不写。
        g.fill_rect(0, 0, 2, 2, 0x00FF_FFFF, false);
        assert_eq!(g.pixel_at(0, 0), 0xFF01_0203);

        // replace 的 clearRect：alpha==0 写 0。
        g.clear_rect(1, 0, 2, 2, 0x0000_0000);
        assert_eq!(g.pixel_at(1, 0), 0);
        assert_eq!(g.pixel_at(2, 1), 0);
        assert_eq!(g.pixel_at(0, 0), 0xFF01_0203);
        assert_eq!(g.pixel_at(3, 2), 0xFF01_0203);
        // 越界裁剪：负 x 与超出右边界都不写界外。
        g.clear(0xFF000000);
        g.fill_rect(-1, -1, 3, 3, 0xFFFF0000, true);
        assert_eq!(g.pixel_at(0, 0), 0xFFFF0000);
        assert_eq!(g.pixel_at(1, 1), 0xFFFF0000);
        assert_eq!(g.pixel_at(3, 2), 0xFF000000);
        g.fill_rect(2, 1, 5, 5, 0xFF00FF00, true);
        assert_eq!(g.pixel_at(2, 1), 0xFF00FF00);
        assert_eq!(g.pixel_at(3, 2), 0xFF00FF00);
        assert_eq!(g.pixel_at(0, 0), 0xFFFF0000);
    }

    #[test]
    fn blend_pixel_straight_alpha_and_opaque() {
        let mut g = GraphicsBuffer::new(0);
        g.create(2, 1);
        g.set_pixel(0, 0, 0xFF80_4020);
        // alpha==255 直写。
        g.blend_pixel(0, 0, 0xFF01_0203);
        assert_eq!(g.pixel_at(0, 0), 0xFF01_0203);
        // 半透明白盖在 0xFF010203 上：dstA=255 → ia=127，oa=128+255*127/255=255，
        // w=255*127=32385，den=255*255；r=(255*128*255 + 1*32385)/den = 128，
        // g=(255*128*255 + 2*32385)/den = 128，b=(255*128*255 + 3*32385)/den = 129。
        g.blend_pixel(0, 0, 0x80FF_FFFF);
        assert_eq!(g.pixel_at(0, 0), 0xFF80_8081);
        // alpha==0 跳过；越界跳过。
        g.set_pixel(1, 0, 0xFF00_0000);
        g.blend_pixel(1, 0, 0x00FF_FFFF);
        assert_eq!(g.pixel_at(1, 0), 0xFF00_0000);
        g.blend_pixel(-1, 0, 0xFFFF_FFFF);
        g.blend_pixel(2, 0, 0xFFFF_FFFF);
        // 半透明叠在透明上：dstA=0 → oa=a=128，r/g/b 保留源色 → 0x808080 白。
        g.create(2, 1);
        g.blend_pixel(0, 0, 0x80FF_FFFF);
        // r=(255*128*255)/ (128*255) = 255.
        assert_eq!(g.pixel_at(0, 0), 0x80FF_FFFF);
    }

    #[test]
    fn draw_line_covers_endpoints_and_clip() {
        let mut g = GraphicsBuffer::new(0);
        g.create(5, 5);
        g.draw_line(0, 0, 4, 4, 0xFFFF0000);
        for i in 0..5 {
            assert_eq!(g.pixel_at(i, i), 0xFFFF0000, "diag {i}");
        }
        // 完全在界外：不写任何像素。
        g.clear(0xFF000000);
        g.draw_line(-3, -3, -1, -1, 0xFFFFFFFF);
        g.draw_line(5, 0, 9, 4, 0xFFFFFFFF);
        for y in 0..5 {
            for x in 0..5 {
                assert_eq!(g.pixel_at(x, y), 0xFF000000);
            }
        }
        // 穿越裁剪：(-2,2) → (6,2) 只画 x=0..4 一横线。
        g.draw_line(-2, 2, 6, 2, 0xFF00FF00);
        for x in 0..5 {
            assert_eq!(g.pixel_at(x, 2), 0xFF00FF00, "hline {x}");
        }
        assert_eq!(g.pixel_at(0, 1), 0xFF000000);
    }

    #[test]
    fn copy_rgba8_matches_pixel_at_channel_by_channel() {
        let mut g = GraphicsBuffer::new(0);
        g.create(3, 2);
        g.set_pixel(0, 0, 0xFF112233);
        g.set_pixel(1, 0, 0x80445566);
        g.set_pixel(2, 1, 0x00778899);
        let mut out = Vec::new();
        assert!(g.copy_rgba8(&mut out));
        assert_eq!(out.len(), 3 * 2 * 4);
        // 等价性证明：与逐像素 pixel_at 拼出的 RGBA8 逐字节一致。
        let mut expected = Vec::with_capacity(3 * 2 * 4);
        for y in 0..2 {
            for x in 0..3 {
                let c = g.pixel_at(x, y);
                let a = ((c >> 24) & 0xFF) as u8;
                let r = ((c >> 16) & 0xFF) as u8;
                let gg = ((c >> 8) & 0xFF) as u8;
                let b = (c & 0xFF) as u8;
                expected.extend_from_slice(&[r, gg, b, a]);
            }
        }
        assert_eq!(out, expected);
        // 通道抽样核对。
        assert_eq!(&out[0..4], &[0x11, 0x22, 0x33, 0xFF]);
        assert_eq!(&out[4..8], &[0x44, 0x55, 0x66, 0x80]);
        // 未创建缓冲导出失败。
        let empty = GraphicsBuffer::new(1);
        assert!(!empty.copy_rgba8(&mut out));
    }

    #[test]
    fn blit_from_copies_source_rect_1to1_and_crops_dest() {
        let mut src = GraphicsBuffer::new(0);
        src.create(4, 4);
        for y in 0..4 {
            for x in 0..4 {
                src.set_pixel(x, y, 0xFF00_0000 | ((x as u32) << 16) | ((y as u32) << 8));
            }
        }
        let mut dst = GraphicsBuffer::new(1);
        dst.create(6, 6);
        // 源矩形 (1,1,2,2) 贴到目标 (2,1)；1:1 不缩放。
        dst.blit_from(&src, 2, 1, 2, 2, 1, 1, 2, 2);
        assert_eq!(dst.pixel_at(2, 1), src.pixel_at(1, 1));
        assert_eq!(dst.pixel_at(3, 2), src.pixel_at(2, 2));
        // 目标区外保持透明黑。
        assert_eq!(dst.pixel_at(0, 0), 0);
        assert_eq!(dst.pixel_at(5, 5), 0);
        // 越界目标矩形整笔裁没：不写任何像素。
        let mut dst2 = GraphicsBuffer::new(2);
        dst2.create(2, 2);
        dst2.blit_from(&src, 5, 5, 2, 2, 0, 0, 2, 2);
        for y in 0..2 {
            for x in 0..2 {
                assert_eq!(dst2.pixel_at(x, y), 0);
            }
        }
    }

    #[test]
    fn cbg_pool_order_remove_range_and_buttons() {
        let mut pool = CbgPool::default();
        let layer = |depth, gid, is_button| CbgLayer {
            depth,
            image: CbgImage::Graphics(gid),
            x: 0,
            y: 0,
            width: 0,
            height: 0,
            opacity: 255,
            is_button,
            button_value: if is_button { 7 } else { 0 },
            tooltip: None,
        };
        pool.add(layer(10, 1, false));
        pool.add(layer(20, 2, false));
        pool.add(layer(20, 3, true));
        assert_eq!(
            pool.layers().iter().map(|l| l.depth).collect::<Vec<_>>(),
            vec![20, 20, 10]
        );
        assert_eq!(pool.layers()[0].depth, 20);
        assert_eq!(pool.layers()[0].image, CbgImage::Graphics(2));
        pool.set_button_map_gid(9);
        pool.clear_buttons();
        assert_eq!(pool.button_map_gid(), None);
        assert_eq!(pool.layers().len(), 2);
        assert!(pool.layers().iter().all(|l| !l.is_button));
        // zmin>zmax 无操作；范围内删除。
        pool.remove_range(15, 10);
        assert_eq!(pool.layers().len(), 2);
        pool.remove_range(15, 25);
        assert_eq!(pool.layers().len(), 1);
        assert_eq!(pool.layers()[0].depth, 10);
        pool.clear();
        assert!(pool.layers().is_empty());
    }
}

#[cfg(test)]
mod host_buffer_create_guard_tests {
    use super::*;

    #[test]
    fn create_rejects_zero_oversize_and_overflow_without_panicking() {
        let mut b = GraphicsBuffer::new(3);
        b.create(2, 2);
        assert!(b.is_created());
        // 0 边：释放已有表面并保持未创建，不留下像素。
        b.create(0, 5);
        assert!(!b.is_created());
        assert_eq!((b.width(), b.height()), (0, 0));
        assert!(b.pixel_at(0, 0) == 0);
        // 超 MAX_IMAGE_SIZE。
        let over = MAX_IMAGE_SIZE as usize + 1;
        b.create(over, 1);
        assert!(!b.is_created());
        // checked_mul 溢出（避免旧实现 w*h debug panic / release 回绕少量分配）。
        b.create(usize::MAX, 2);
        assert!(!b.is_created());
        // 合法尺寸仍正常创建全零缓冲。
        b.create(3, 2);
        assert!(b.is_created());
        assert_eq!((b.width(), b.height()), (3, 2));
        assert_eq!(b.pixel_at(2, 1), 0);
    }
}

#[cfg(test)]
mod host_p4_pixel_inline_equivalence_tests {
    use super::*;

    fn assert_same(a: &GraphicsBuffer, b: &GraphicsBuffer) {
        assert_eq!((a.width, a.height), (b.width, b.height));
        for y in 0..a.height {
            for x in 0..a.width {
                assert_eq!(a.pixel_at(x, y), b.pixel_at(x, y), "pixel ({x},{y})");
            }
        }
    }

    fn patterned(w: i32, h: i32) -> GraphicsBuffer {
        let mut b = GraphicsBuffer::new(1);
        b.create(w as usize, h as usize);
        assert!(b.is_created());
        for y in 0..h {
            for x in 0..w {
                b.set_pixel(x, y, ((x as u32 * 37 + y as u32 * 11 + 1) % 254 + 1) << 24 | (x as u32 * 19) << 16 | (y as u32 * 23) << 8 | (x as u32 * 7 + y as u32));
            }
        }
        b
    }

    #[test]
    fn fill_blit_draw_inline_paths_match_per_pixel_blend_pixel_reference() {
        let base = patterned(7, 5);
        // fill_rect 半透明：参考逐像素 blend_pixel。
        let argb = 0x80_AA_55_33;
        let mut actual = base.clone();
        actual.fill_rect(1, 1, 8, 8, argb, false);
        let mut expected = base.clone();
        for y in 1..5 { for x in 1..7 { expected.blend_pixel(x, y, argb); } }
        assert_same(&actual, &expected);

        // blit_from：负目标偏移裁剪 + 最近邻放大 + 半透明合成，逐像素旧式参考。
        let src = patterned(3, 2);
        let mut actual = base.clone();
        actual.blit_from(&src, -1, 0, 8, 5, 0, 0, 3, 2);
        let mut expected = base.clone();
        let sx_l = 0i64; let sy_l = 0i64; let sw_l = 3i64; let sh_l = 2i64; let dw_l = 8i64; let dh_l = 5i64;
        for j in 0..dh_l { for i in 0..dw_l {
            let tx = -1 + i as i32; let ty = j as i32;
            if tx < 0 || ty < 0 || tx >= 7 || ty >= 5 { continue; }
            let px = (sx_l + (i * sw_l / dw_l).clamp(0, sw_l - 1)) as i32;
            let py = (sy_l + (j * sh_l / dh_l).clamp(0, sh_l - 1)) as i32;
            let raw = src.pixel_at(px, py);
            expected.blend_pixel(tx, ty, raw);
        }}
        assert_same(&actual, &expected);

        // draw_line 水平半透明：途中坐标都在界内，直接下标路径与 blend_pixel 等价。
        let mut actual = base.clone();
        actual.draw_line(1, 2, 5, 2, 0x73_11_EE_77);
        let mut expected = base.clone();
        for x in 1..=5 { expected.blend_pixel(x, 2, 0x73_11_EE_77); }
        assert_same(&actual, &expected);

        // 全透明 alpha0 画线/fill 无写入；replace 全透明仍清成0。
        let mut z = base.clone();
        z.draw_line(0, 0, 6, 4, 0x00_FF_FF_FF);
        z.fill_rect(0, 0, 7, 5, 0x00_FF_FF_FF, false);
        assert_same(&z, &base);
    }
}
