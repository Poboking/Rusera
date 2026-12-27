//! 真实字形度量接口（契约 §2.2 第 3 项：「真实字形度量接口/接线」）。
//!
//! ## 分层约束
//!
//! `rusera-present` 只依赖 `frame-ir`，**不加载字体、不依赖整形引擎**（见
//! [`crate::lib`] 顶层说明）。因此合成器默认用「半角 = `font_size * 0.5`、
//! 全角 = `font_size`」的格宽估算（[`crate::compose::unit_prefix_widths`]）。
//! 桌面 / Android 宿主在自己的层用字体引擎（`canvas::text_engine` /
//! `fontdb`+`ttf-parser` 等）实现 [`GlyphMetrics`]，经
//! [`crate::compose::ConsoleFrameComposer::set_glyph_metrics`] 注入，合成器在
//! 文本前缀宽度 / 光标与按钮几何处改用真实 advance。
//!
//! 本模块只定义接口、可离线测试的默认估算实现与 UTF-16 前缀映射；真实字体
//! 整形实现归宿主 crate（`rusera-desktop` / Android 薄壳），不在本 crate。

use std::sync::Arc;

use crate::compose::{is_halfwidth, unit_prefix_widths};

/// 字形 advance 度量源。
///
/// 宿主实现须是 `Send + Sync`（合成器在呈现/泵线程单线程使用，但配置可能跨线程
/// 共享）；`Debug` 用于合成器派生调试输出。所有宽度单位均为**像素**，与
/// [`crate::compose::ComposerConfig::font_size_px`] 同口径。
pub trait GlyphMetrics: std::fmt::Debug + Send + Sync {
    /// 单个字符在 `font_size_px` 字号下的 advance 宽度（像素）。
    ///
    /// 孤立代理项 / 替换字符按 1 个全角占位处理（与
    /// [`crate::compose::unit_prefix_widths`] 一致）。
    fn char_advance(&self, cp: char, font_size_px: f32) -> f32;

    /// 一段 UTF-16 文本的总 advance（像素）= 最后一个前缀边界。
    fn text_advance(&self, units: &[u16], font_size_px: f32) -> f32 {
        self.prefix_widths(units, font_size_px)
            .last()
            .copied()
            .unwrap_or(0.0)
    }

    /// 每个 UTF-16 边界处的累计像素宽（下标 `0..=units.len()`；`prefix[i]` =
    /// 前 `i` 个 code unit 的 advance）。
    ///
    /// 默认实现逐字符累加 [`GlyphMetrics::char_advance`]；宿主若有整形结果
    /// （kerning / 连字 / 字距调整）可覆盖本方法直接返回整形前缀。
    fn prefix_widths(&self, units: &[u16], font_size_px: f32) -> Vec<f32> {
        let mut out = vec![0.0f32; units.len() + 1];
        let mut i = 0usize;
        let mut acc = 0.0f32;
        for r in char::decode_utf16(units.iter().copied()) {
            let (cp, consumed) = match r {
                Ok(ch) => (ch, ch.len_utf16()),
                Err(_) => ('\u{FFFD}', 1),
            };
            acc += self.char_advance(cp, font_size_px);
            let end = (i + consumed).min(units.len());
            for k in (i + 1)..=end {
                out[k] = acc;
            }
            i = end;
        }
        out
    }
}

/// 默认格宽估算度量：半角 `0.5 * font_size`、全角 `font_size`。
///
/// 与 [`unit_prefix_widths`] 同口径（`is_halfwidth` 判定），保证未注入真实
/// 度量时合成结果逐字节不变。
#[derive(Clone, Copy, Debug, Default)]
pub struct EstimateGlyphMetrics;

impl GlyphMetrics for EstimateGlyphMetrics {
    fn char_advance(&self, cp: char, font_size_px: f32) -> f32 {
        if is_halfwidth(cp) {
            font_size_px * 0.5
        } else {
            font_size_px
        }
    }

    fn prefix_widths(&self, units: &[u16], font_size_px: f32) -> Vec<f32> {
        // 直接复用既有估算，确保与 compose 旧路径完全一致。
        unit_prefix_widths(units, font_size_px, font_size_px * 0.5)
    }
}

/// 宿主注入的共享度量句柄（`Arc` 便于在合成器 / 窗口 / 测试间共享）。
pub type SharedGlyphMetrics = Arc<dyn GlyphMetrics>;

/// 用默认估算构造共享句柄。
pub fn estimate_metrics() -> SharedGlyphMetrics {
    Arc::new(EstimateGlyphMetrics)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16s(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn estimate_ascii_half_and_cjk_full_widths() {
        let m = EstimateGlyphMetrics;
        // "A中" @24px：A=12，中=24；前缀 [0,12,36]。
        let p = m.prefix_widths(&u16s("A中"), 24.0);
        assert_eq!(p, vec![0.0, 12.0, 36.0]);
        assert_eq!(m.text_advance(&u16s("A中"), 24.0), 36.0);
        // 空串只有起点 0。
        assert_eq!(m.prefix_widths(&[], 24.0), vec![0.0]);
        assert_eq!(m.text_advance(&[], 24.0), 0.0);
    }

    #[test]
    fn estimate_prefixes_match_legacy_unit_prefix_widths() {
        let m = EstimateGlyphMetrics;
        for s in ["", "abc", "漢字", "A漢B", "ｶﾀｶﾅ", "line\nbreak", "😀x"] {
            let units = u16s(s);
            let via_trait = m.prefix_widths(&units, 20.0);
            let via_legacy = unit_prefix_widths(&units, 20.0, 10.0);
            assert_eq!(via_trait, via_legacy, "mismatch for {s:?}");
        }
    }

    #[test]
    fn custom_measurer_overrides_advances() {
        #[derive(Debug)]
        struct FixedTen;
        impl GlyphMetrics for FixedTen {
            fn char_advance(&self, _cp: char, _font_size_px: f32) -> f32 {
                10.0
            }
        }
        let m = FixedTen;
        let p = m.prefix_widths(&u16s("AB"), 24.0);
        assert_eq!(p, vec![0.0, 10.0, 20.0]);
        assert_eq!(m.text_advance(&u16s("AB"), 24.0), 20.0);
    }

    #[test]
    fn shared_handle_is_clone_and_usable() {
        let m: SharedGlyphMetrics = estimate_metrics();
        let m2 = Arc::clone(&m);
        assert_eq!(m2.text_advance(&u16s("中"), 16.0), 16.0);
    }

    #[test]
    fn composer_metrics_injection_roundtrip() {
        use crate::compose::{ComposerConfig, ConsoleFrameComposer};
        let mut c = ConsoleFrameComposer::new(ComposerConfig::new(320, 240));
        assert!(c.glyph_metrics().is_none());
        c.set_glyph_metrics(Some(estimate_metrics()));
        assert!(c.glyph_metrics().is_some());
        c.set_glyph_metrics(None);
        assert!(c.glyph_metrics().is_none());
    }
}
