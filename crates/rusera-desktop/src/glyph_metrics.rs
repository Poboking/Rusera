//! desktop 侧真实字形度量（canvas `text_engine` 整形）实现 present [`GlyphMetrics`]。
//!
//! 分层边界：`rusera-present` 不加载字体、不依赖整形引擎；本模块在 desktop 层持有独立的
//! canvas [`TextEngine`]（CPU cosmic-text 整形，不触 GPU），按单字 `layout` 的 bounds 宽度
//! 提供 advance，经 `ConsoleFrameComposer::set_glyph_metrics` 注入合成器。字体字节由
//! [`crate::fonts`] 从随包 `assets/fonts` 或游戏 `font/` 目录装载。
//!
//! 不自行实现字宽算法：宽度全部来自 canvas 现有 `TextEngine::layout`；整形失败/零宽时
//! 才回落半角/全角估算（与 present `EstimateGlyphMetrics` 同口径的兜底）。

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use canvas::text_engine::{RunSpec, TextEngine};
use rusera_present::metrics::GlyphMetrics;
use rusera_vm_host::GlyphMask;

/// 基于 canvas 文本引擎的字形度量（`Send + Sync`：内部 `Mutex<TextEngine>`）。
pub struct CanvasGlyphMetrics {
    engine: Mutex<TextEngine>,
    font_id: u32,
    cache: Mutex<HashMap<(char, u32), f32>>,
}

impl std::fmt::Debug for CanvasGlyphMetrics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CanvasGlyphMetrics")
            .field("font_id", &self.font_id)
            .finish_non_exhaustive()
    }
}

impl CanvasGlyphMetrics {
    /// 注册单一字体族并构造度量；字体字节无效时注册不报错（layout 阶段走兜底）。
    pub fn new(family: &str, font_bytes: Vec<u8>) -> Self {
        let mut engine = TextEngine::new();
        let font_id = engine.register_font(family, font_bytes);
        Self {
            engine: Mutex::new(engine),
            font_id,
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// 追加注册一族：度量引擎必须随包装齐兜底链（默认族 → Sarasa → Unifont），
    /// 否则单装一个展示族时，粗体权重失配会让 cosmic 把它当「缺族」，而 `other_i`
    /// 又禁止展示族插队，最终在空 eligible 集上 `expect("no default font found")` panic。
    pub fn register_font(&mut self, family: &str, font_bytes: Vec<u8>) {
        self.engine
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .register_font(family, font_bytes);
    }

    /// 注册的 FrameIR 字体句柄（与合成器 `font_family` 哈希一致）。
    pub fn font_id(&self) -> u32 {
        self.font_id
    }

    fn measure_char(&self, cp: char, size_px: f32) -> f32 {
        let size_key = size_px.to_bits();
        {
            let cache = self.cache.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(width) = cache.get(&(cp, size_key)) {
                return *width;
            }
        }
        let mut buf = [0u8; 4];
        let text = cp.encode_utf8(&mut buf);
        let run = run_spec(
            self.font_id,
            text,
            size_px,
            [0.0, 0.0, 0.0, 0.0],
            400,
            false,
        );
        // 空/损坏字体在 cosmic-text 整形期可能 panic（无可用 face）；在宿主边界捕获并
        // 回落估算，绝不让单字度量 panic 杀掉泵线程。
        let measured = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.engine
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .layout(&run)
                .ok()
                .map(|layout| layout.bounds[2].max(0.0))
        }));
        let width = match measured {
            Ok(Some(width)) if width > 0.0 => width,
            _ => fallback_advance(cp, size_px),
        };
        self.cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert((cp, size_key), width);
        width
    }

    /// 用 canvas 文本引擎取单字 R8 覆盖度掩码，供 host
    /// [`rusera_vm_host::GlyphMaskHost`] 实现（GDRAWTEXT 真字形合成）。`None` = 整形无字形、
    /// 零尺寸、alpha 长度不符或引擎 panic（调用方回落推进盒）。
    ///
    /// 坐标原点系对齐 Kotlin `GlyphMaskHost.kt:39-59`：`bearing_x` = 光栅相对笔位左偏
    /// （`RasterGlyph.left`），`bearing_y` = 光栅顶相对行盒顶（单字 layout 盒顶为 0，取
    /// `GlyphPlacement.y` 取整）；`alpha` 为 swash R8 覆盖度（行主序）。`style_mask` 的
    /// Bold/Italic 映射到 canvas weight/style；Strikeout/Underline 引擎不支持，忽略。
    /// `font_name` 不做二次选择：度量句柄固定为首族，缺字由引擎回落链兜底。
    pub fn glyph_mask(&self, cp: char, size_px: f64, style_mask: u32) -> Option<GlyphMask> {
        let bold = style_mask & 1 != 0;
        let italic = style_mask & 2 != 0;
        let mut buf = [0u8; 4];
        let text = cp.encode_utf8(&mut buf);
        // 宿主字号是 f64；先在宿主精度计算行盒，再仅在 canvas RunSpec 的 f32 渲染边界
        // 做一次显式舍入（不是整数截断），掩码几何仍由引擎按 f32 像素光栅化。
        let (render_size_px, box_height) = host_f64_to_canvas_metrics(size_px);
        let run = run_spec(
            self.font_id,
            text,
            render_size_px,
            [0.0, 0.0, 0.0, box_height],
            if bold { 700 } else { 400 },
            italic,
        );
        let layout = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.engine
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .layout(&run)
                .ok()
        }))
        .ok()
        .flatten()?;
        let g = layout.glyphs.first()?;
        let r = &g.raster;
        if r.width == 0 || r.height == 0 || r.data.len() != (r.width as usize) * (r.height as usize)
        {
            return None;
        }
        Some(GlyphMask {
            width: r.width as i32,
            height: r.height as i32,
            bearing_x: r.left,
            bearing_y: g.y.round() as i32,
            alpha: r.data.clone(),
        })
    }
}

/// 度量与掩码共用的单字 RunSpec 唯一构造点；两处只在 text/字号/盒/weight/italic 不同。
fn run_spec<'a>(
    font_id: u32,
    text: &'a str,
    size_px: f32,
    box_: [f32; 4],
    weight: u16,
    italic: bool,
) -> RunSpec<'a> {
    RunSpec {
        text,
        box_,
        font_id,
        size_px,
        weight,
        italic,
        letter_spacing: 0.0,
        line_height: None,
        wrap: 2,
        align: 0,
        max_lines: Some(1),
        ellipsis: false,
        balance: false,
        pretty: false,
        rtl: false,
        first_indent: 0.0,
        hanging_indent: 0.0,
        tab_stop: 0.0,
        features_on: 0,
        features_off: 0,
        vertical: false,
        fit_box: false,
        lcd_subpixel: false,
        cell_advances_px: None,
    }
}

/// 半角格宽 = 字号 / 2 × 1.04（原版口径，spec: `StringMeasure.cs:37`）；全角 = 2 半角格。
const CELL_PIXEL_FACTOR: f32 = 1.04;

/// 宿主字号 f64 → canvas RunSpec 的两个 f32 字段。先以 f64 计算行盒，再各自显式舍入；
/// 不做整数截断，也不把宿主数值先压成 f32 再乘 1.25。
fn host_f64_to_canvas_metrics(size_px: f64) -> (f32, f32) {
    (size_px as f32, (size_px * 1.25) as f32)
}

/// 整形不可用时的保守兜底：ASCII 半角、其余全角。格宽系数对齐原版 `fontDisplaySize`，
/// 只在真实整形缺字/失败时生效，不替代引擎度量。
fn fallback_advance(cp: char, size_px: f32) -> f32 {
    let half = size_px * 0.5 * CELL_PIXEL_FACTOR;
    if cp.is_ascii() {
        half
    } else {
        half * 2.0
    }
}

impl GlyphMetrics for CanvasGlyphMetrics {
    fn char_advance(&self, cp: char, font_size_px: f32) -> f32 {
        self.measure_char(cp, font_size_px)
    }
}

/// 从字体目录装载全部可用随包字体并构造共享度量（首族为默认族，其余进缺字回落链）；
/// 目录为空/字体无效返回 `None`（合成器保持默认格宽估算，不阻断启动）。
pub fn install_from_font_dir(dir: &std::path::Path) -> Option<Arc<CanvasGlyphMetrics>> {
    install_from_fonts(&crate::fonts::load_font_assets(dir))
}

/// 用已装载并拆面的同一字体表构造度量（首族默认，其余回落）；避免 TTC 在
/// 显示器与度量器各扫描一次产生不同顺序或重复解压。
pub fn install_from_fonts(fonts: &[(String, Vec<u8>)]) -> Option<Arc<CanvasGlyphMetrics>> {
    let (first_family, first_bytes) = fonts.first()?;
    let mut metrics = CanvasGlyphMetrics::new(first_family, first_bytes.clone());
    for (family, bytes) in fonts.iter().skip(1) {
        metrics.register_font(family, bytes.clone());
    }
    Some(Arc::new(metrics))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// 仓库内真实 OTF 测试夹具（非 Git LFS 指针）。缺失即失败，不静默跳过。
    fn fixture_font_dir() -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let font = dir.join("real-test-font.otf");
        let meta = std::fs::metadata(&font)
            .unwrap_or_else(|e| panic!("missing real font fixture {}: {e}", font.display()));
        assert!(
            meta.len() > 1024,
            "fixture must be a real font, not an LFS pointer"
        );
        dir
    }

    #[test]
    fn measures_ascii_and_cjk_with_real_engine() {
        let dir = fixture_font_dir();
        let metrics = install_from_font_dir(&dir).expect("real fixture font must register");
        let ascii = metrics.char_advance('A', 24.0);
        let cjk = metrics.char_advance('中', 24.0);
        assert!(ascii > 0.0, "ASCII advance 应来自真实整形: {ascii}");
        assert!(cjk > 0.0, "CJK advance 应来自真实整形: {cjk}");
        assert!(cjk >= ascii, "CJK 全角不应窄于 ASCII: a={ascii} z={cjk}");
        // 缓存命中幂等。
        assert_eq!(metrics.char_advance('A', 24.0), ascii);
    }

    #[test]
    fn missing_font_falls_back_without_panic() {
        let metrics = CanvasGlyphMetrics::new("NoSuchFamily", Vec::new());
        assert!(metrics.char_advance('A', 24.0) > 0.0);
        assert!(metrics.char_advance('中', 24.0) > 0.0);
    }

    #[test]
    fn shared_run_spec_preserves_measure_and_mask_configuration() {
        let r = run_spec(7, "A", 24.5, [0.0, 0.0, 0.0, 30.625], 700, true);
        assert_eq!(
            (r.font_id, r.text, r.size_px, r.weight, r.italic),
            (7, "A", 24.5, 700, true)
        );
        assert_eq!(r.box_, [0.0, 0.0, 0.0, 30.625]);
        assert_eq!((r.wrap, r.align, r.max_lines), (2, 0, Some(1)));
        assert_eq!(
            (r.letter_spacing, r.first_indent, r.hanging_indent),
            (0.0, 0.0, 0.0)
        );
        assert!(!r.vertical && !r.fit_box && !r.lcd_subpixel && r.cell_advances_px.is_none());
    }

    #[test]
    fn poisoned_engine_and_cache_locks_still_measure() {
        let mut metrics = CanvasGlyphMetrics::new("NoSuchFamily", Vec::new());
        let before = metrics.char_advance('A', 24.0);
        std::thread::scope(|scope| {
            let h = scope.spawn(|| {
                let _g = metrics.engine.lock().unwrap();
                panic!("intentional engine poison");
            });
            assert!(h.join().is_err());
            let h = scope.spawn(|| {
                let _g = metrics.cache.lock().unwrap();
                panic!("intentional cache poison");
            });
            assert!(h.join().is_err());
        });
        assert!(metrics.engine.is_poisoned());
        assert!(metrics.cache.is_poisoned());
        // 两把锁都以 into_inner 恢复：缓存写读与实测都不再永久降级。
        assert_eq!(metrics.char_advance('A', 24.0), before);
        assert!(metrics.char_advance('B', 24.0) > 0.0);
        metrics.register_font("NoSuchFamily", Vec::new());
    }

    #[test]
    fn glyph_mask_from_canvas_engine_is_sane() {
        let dir = fixture_font_dir();
        let metrics = install_from_font_dir(&dir).expect("real fixture font must register");
        for cp in ['A', '中'] {
            let mask = metrics.glyph_mask(cp, 24.0, 0).expect("canvas 应产出掩码");
            assert!(mask.is_sane(), "{cp} 掩码自洽");
            assert!(mask.width > 0 && mask.height > 0);
            assert_eq!(mask.alpha.len(), mask.width as usize * mask.height as usize);
        }
        // Bold/Italic 位不 panic（单字体无独立粗体 face 时 cosmic 回落同字形）。
        assert!(metrics.glyph_mask('A', 24.0, 1 | 2).is_some());
    }

    #[test]
    fn glyph_mask_accepts_host_f64_size_without_integer_truncation() {
        // 宿主新口径 f64：非整数、微小量都必须先进入 f64 行盒计算，再显式转 f32；
        // 24.75 不能按 i32 截成 24。真实光栅夹具归旧 glyph_mask_from_canvas_engine_is_sane。
        // 小数 f64 在宿主精度下算行盒，显式转 f32 时保留小数，不按整数截断。
        let (render, box_h) = host_f64_to_canvas_metrics(24.75_f64);
        assert_eq!(render, 24.75_f32);
        assert_eq!(box_h, 30.9375_f32);
        assert_ne!(render, 24.0_f32, "must not truncate fractional size");
        let (_, tiny_box) = host_f64_to_canvas_metrics(33.333_333_333_f64);
        assert!((tiny_box - (33.333_333_333_f64 * 1.25) as f32).abs() < f32::EPSILON);
    }
}
