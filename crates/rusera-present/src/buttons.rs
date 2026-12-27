//! 控制台按钮的屏幕像素命中区（纯函数；不依赖任何 `rusera-vm-*` crate）。
//!
//! 输入 = `ConsoleView::buttons`（按钮表）+ 合成器逐行布局 [`LineLayout`] +
//! [`ComposerConfig`]；输出 = 画布像素坐标的半开矩形 [`ButtonHitArea`]，与
//! `rusera-vm-input::HitRegion` 同口径（左上原点、整数像素、`[x, x+w) × [y, y+h)`），
//! 由宿主直接转成命中区，供 runtime lane 调 `set_wait_spec`（本 crate 不碰 runtime/exec）。
//!
//! 锚：
//! - **列区间半开**：Kotlin `ButtonLayer.hit`（`render/.../button/ButtonLayer.kt`）把
//!   每个按钮占的区间定为 `[colStart, colEnd)`，是原版像素判式
//!   `PointX > x || PointX + Width < x`（`EmueraConsole.cs:2361`）的整数网格形态；
//!   相邻按钮不共用同一格。
//! - **与绘制同一把尺**：`ButtonLayer` 类文档「命中的列区间必须与绘制侧列推进同一把尺，
//!   否则 SETFONT 段上看得见与点得到会错位」。本函数与合成器绘制共用
//!   [`unit_prefix_widths`] + 同一 `font_size_px` / `half_cell_width_px` 口径，保证
//!   「画在哪 = 点哪里」。
//! - **纵向＝整个行带**：文本按钮没有行内纵向门（`ButtonLayer.hit` 的无纵向信息口径 =
//!   整个行高都可点；图元段才有纵盒，文本节点缺省带 `[0, FontSize]`，
//!   `AConsoleDisplayNode.cs:29-31`，语料口径 `LINE HEIGHT == FONT SIZE` 下即整行）。
//!   本函数取 `LineLayout.rect` 的整行盒（y..y+h）。内嵌图片按钮的图段纵盒已由
//!   `ConsoleButton.image_box`（画布坐标 `[x,y,w,h]`，W28-R2-L1）承载：[`button_rects`]
//!   对 `Some` 图盒改用图段像素矩形，`None` 文本按钮仍取整行带；图字节走
//!   `ConsoleButton.image_blob`，由合成器经 blob 源取 RGBA。
//! - **列索引是行内 UTF-16 code unit**：`ConsoleButton.start_col/end_col` 按
//!   `ConsoleView::lines[line]` 的 UTF-16 下标计；越界列收敛到行宽，收敛后 `end <= start`
//!   的按钮不产出命中区（空/反向区间不可点）。
//! - **可见性**：只有 `layout` 里出现的行（本帧可视窗口内的行）才产出命中区；滚出
//!   视口的按钮（行不在 `layout`、或行号越界）不产出。

use crate::compose::{unit_prefix_widths, ComposerConfig, LineLayout};
use crate::metrics::GlyphMetrics;
use crate::model::ConsoleView;

/// 按钮的屏幕像素矩形（画布坐标，左上原点，半开区间）。
///
/// `button_index` 是按钮在 `ConsoleView::buttons` 里的下标（快照顺序）；宿主把它当
/// `HitRegion::id` 时即可在命中后回查 `buttons[button_index]`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ButtonHitArea {
    /// 按钮在 `ConsoleView::buttons` 里的下标。
    pub button_index: usize,
    /// 按钮所在行（`ConsoleView::lines` 下标）。
    pub line_index: usize,
    /// 像素矩形 `[x, y, w, h]`，半开：`[x, x+w) × [y, y+h)`。
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl ButtonHitArea {
    pub const fn new(
        button_index: usize,
        line_index: usize,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) -> Self {
        Self {
            button_index,
            line_index,
            x,
            y,
            w,
            h,
        }
    }

    /// 半开矩形命中测试（`w`/`h` 非正永不命中；i64 算边界防 i32 溢出，
    /// 与 `rusera-vm-input::HitRegion::contains` 同口径）。
    pub fn contains(&self, px: i32, py: i32) -> bool {
        if self.w <= 0 || self.h <= 0 {
            return false;
        }
        let left = self.x as i64;
        let top = self.y as i64;
        let px = px as i64;
        let py = py as i64;
        px >= left && px < left + self.w as i64 && py >= top && py < top + self.h as i64
    }

    /// `[x, y, w, h]` 便捷读出。
    pub const fn rect(&self) -> [i32; 4] {
        [self.x, self.y, self.w, self.h]
    }
}

/// 按钮的浮点像素矩形（画布坐标，左上原点，半开区间）。
///
/// 与 [`ButtonHitArea`] 同一份几何算式的浮点形态：合成器画按钮底色/高亮时用它，
/// 命中表由 [`button_hit_areas`] 把同一把几何取整得到，保证「画在哪 = 点哪里」。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ButtonRect {
    /// 按钮在 `ConsoleView::buttons` 里的下标。
    pub button_index: usize,
    /// 按钮所在行（`ConsoleView::lines` 下标）。
    pub line_index: usize,
    /// 像素矩形 `[x, y, w, h]`，半开：`[x, x+w) × [y, y+h)`。
    pub rect: [f32; 4],
    /// 命中的精确右沿（UTF-16 前缀边界原值）。命中区取整直接用右沿，避免
    /// `sx + (ex - sx)` 的浮点回加误差把相邻按钮挤出 1px 重叠/缝隙。
    pub right: f32,
    /// 命中的精确下沿。
    pub bottom: f32,
}

/// 在命中区列表里找第一个包含 `(px, py)` 的按钮（列表顺序 = 优先级；与
/// `rusera-vm-input::hit_test` 同口径）。
pub fn hit_test_button(areas: &[ButtonHitArea], px: i32, py: i32) -> Option<&ButtonHitArea> {
    areas.iter().find(|a| a.contains(px, py))
}

/// 计算本帧可见按钮的浮点像素矩形（按 `console.buttons` 顺序返回，保持快照顺序 =
/// `HitRegion` 的优先级顺序）。
///
/// `layout` 传合成结果的 `ComposedFrame::lines`（本帧逐行布局）。行号不在 `layout`
/// 里（滚出视口）的按钮跳过；列区间越界按行宽收敛；收敛后空/反向的区间跳过。
///
/// 这是**命中几何与绘制几何的唯一算式**：[`button_hit_areas`] 把它的结果取整，
/// 合成器发按钮底色/高亮矩形也走它。
///
/// W28-L6：`metrics` 非空时前缀宽走真实字形度量（[`GlyphMetrics::prefix_widths`]，
/// desktop 侧由 canvas `TextEngine` 实现并经合成器注入）；`None` 回落估算格宽。
/// 内嵌图片按钮（[`ConsoleButton::image_box`] 为 `Some`）：命中矩形与合成器按下底色
/// 直接使用该图段像素盒 `[x, y, w, h]` 并覆盖整行带默认口径；`None` 的文本按钮取
/// 本行前缀列边界 + 整行带高度。
pub fn button_rects(
    console: &ConsoleView,
    layout: &[LineLayout],
    cfg: &ComposerConfig,
    metrics: Option<&dyn GlyphMetrics>,
) -> Vec<ButtonRect> {
    let mut out = Vec::new();
    let half = cfg.half_px();
    // 每行前缀宽只算一次（同一行多个按钮共用）。
    let mut prefix_cache: Vec<(usize, Vec<f32>)> = Vec::new();
    for (button_index, btn) in console.buttons.iter().enumerate() {
        let line_index = btn.line as usize;
        let Some(line) = console.lines.get(line_index) else {
            continue;
        };
        let Some(lay) = layout.iter().find(|l| l.line_index == line_index) else {
            continue;
        };
        let units = line.units.len();
        let start = (btn.start_col as usize).min(units);
        let end = (btn.end_col as usize).min(units);
        if end <= start {
            continue;
        }
        let prefixes = if let Some((_, p)) = prefix_cache.iter().find(|(i, _)| *i == line_index) {
            p.clone()
        } else {
            let p = match metrics {
                Some(m) => m.prefix_widths(&line.units, cfg.font_size_px),
                None => unit_prefix_widths(&line.units, cfg.font_size_px, half),
            };
            prefix_cache.push((line_index, p.clone()));
            p
        };
        let sx = lay.rect[0] + prefixes[start];
        let ex = lay.rect[0] + prefixes[end];
        let y = lay.rect[1];
        let h = lay.rect[3];
        let w = ex - sx;
        // 内嵌图片按钮：命中盒用图段自身像素矩形（画布坐标），覆盖整行带默认口径。
        let rect = if let Some(ib) = btn.image_box {
            [ib[0] as f32, ib[1] as f32, ib[2] as f32, ib[3] as f32]
        } else {
            [sx, y, w, h]
        };
        if rect[2] <= 0.0 || rect[3] <= 0.0 {
            continue;
        }
        out.push(ButtonRect {
            button_index,
            line_index,
            rect,
            right: if btn.image_box.is_some() {
                rect[0] + rect[2]
            } else {
                ex
            },
            bottom: if btn.image_box.is_some() {
                rect[1] + rect[3]
            } else {
                y + h
            },
        });
    }
    out
}

/// 计算本帧可见按钮的像素命中区（按 `console.buttons` 顺序返回，保持快照顺序 =
/// `HitRegion` 的优先级顺序）。
///
/// 几何算式与 [`button_rects`] 同源；此处把左右沿按同一取整函数（`round`）落在
/// **共享列边界**上，相邻按钮无缝且不重叠（左闭右开）；整数格宽下与精确值逐位相同。
pub fn button_hit_areas(
    console: &ConsoleView,
    layout: &[LineLayout],
    cfg: &ComposerConfig,
    metrics: Option<&dyn GlyphMetrics>,
) -> Vec<ButtonHitArea> {
    button_rects(console, layout, cfg, metrics)
        .into_iter()
        .map(|r| {
            let [sx, sy, _, _] = r.rect;
            let x0 = sx.round() as i32;
            let x1 = r.right.round() as i32;
            let y0 = sy.round() as i32;
            let y1 = r.bottom.round() as i32;
            let (w, h) = (x1.saturating_sub(x0), y1.saturating_sub(y0));
            ButtonHitArea {
                button_index: r.button_index,
                line_index: r.line_index,
                x: x0,
                y: y0,
                w,
                h,
            }
        })
        .filter(|a| a.w > 0 && a.h > 0)
        .collect()
}
