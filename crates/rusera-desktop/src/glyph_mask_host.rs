//! desktop 侧 [`rusera_vm_host::GlyphMaskHost`] 实现——把 canvas 文本引擎
//! 产出的单字 R8 覆盖度掩码接入 host `HostBundle` 装配（GDRAWTEXT 真字形通道）。
//!
//! 与 [`crate::image_decode::DesktopImageDecoderHost`] 同构：薄适配器，掩码合成、原点系与
//! 自洽检查等领域语义在 `rusera-vm-host` 纯核；本文件只做 canvas 字形 → host `GlyphMask`
//! 的转换。exec/builtins 的 GDRAWTEXT 消费点未接线（禁改面）；本 provider 经
//! `NativeSession::set_hover_glyph_metrics`（共享 `Arc<CanvasGlyphMetrics>`）注入 host。

use std::sync::Arc;

use rusera_vm_host::{GlyphMask, GlyphMaskHost, GlyphRequest};

use crate::glyph_metrics::CanvasGlyphMetrics;

/// 用共享 canvas 字形度量实例提供掩码的 host 通道。
pub struct CanvasGlyphMaskHost {
    metrics: Arc<CanvasGlyphMetrics>,
}

impl CanvasGlyphMaskHost {
    pub fn new(metrics: Arc<CanvasGlyphMetrics>) -> Self {
        Self { metrics }
    }
}

impl GlyphMaskHost for CanvasGlyphMaskHost {
    fn glyph_mask(&self, cp: u32, req: &GlyphRequest) -> Option<GlyphMask> {
        let ch = char::from_u32(cp)?;
        // font_name 当前不参与选择：desktop 只装单一字体（见 `CanvasGlyphMetrics` 文档）。
        let _ = &req.font_name;
        self.metrics.glyph_mask(ch, req.size_px, req.style_mask)
    }
}
