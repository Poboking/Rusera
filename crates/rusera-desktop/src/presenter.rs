//! wgpu 呈现后端：实现 `rusera_present::Presenter`，底层复用 `crates/canvas`
//! （现有 wgpu 管线：`ComposedFrame::frame()` 零解析借用已编码段 → `Canvas::submit`）。
//!
//! 本模块不碰内核类型：只收 `ComposedFrame`。

use std::sync::Arc;

use canvas::{Canvas, CanvasConfig};
use rusera_present::{
    CapturedImage, ComposedFrame, PresentError, PresentOutcome, PresentStats, Presenter,
};
use winit::window::Window;

/// 基于 `canvas::Canvas` 的呈现后端（离屏 headless 或 winit 窗口 surface）。
pub struct WgpuPresenter {
    canvas: Canvas,
    offscreen: bool,
    name: &'static str,
    presented: PresentedFrameCache,
    /// 最近一次真实提交里 canvas 报告「独立纹理已不在显存」的 id（LRU 淘汰 / 存储清空）。
    /// 由 [`Presenter::take_missing_texture_ids`] 取走并回灌合成器；缓存命中未提交时保持空。
    last_missing_texture_ids: Vec<u64>,
}

/// 最近一次提交的帧与结果缓存。已提交帧的“结构化”部分由 [`ComposedFrame`] 在合成时
/// 捕获的 `FrameMeta` 持有：新帧用 `ComposedFrame::frame()` 零解析借出 `Frame`，
/// 同字节/同长的重复帧则直接复用本缓存的结果，二者都不再走 `Frame::decode`。
/// 改为缓存已提交结果：重复 present 同字节且已有可用抓图时直接短路，省掉 decode/GPU 提交。
#[derive(Clone, Copy, PartialEq, Eq)]
struct FrameKey {
    hash: u64,
    len: usize,
}

struct PresentedFrameCache {
    last_key: Option<FrameKey>,
    last_outcome: Option<PresentOutcome>,
}

impl Default for PresentedFrameCache {
    fn default() -> Self {
        Self {
            last_key: None,
            last_outcome: None,
        }
    }
}

impl PresentedFrameCache {
    fn key(frame: &ComposedFrame) -> FrameKey {
        FrameKey {
            hash: frame.content_hash(),
            len: frame.bytes.len(),
        }
    }

    fn reusable(&self, key: FrameKey, capture: bool) -> Option<PresentOutcome> {
        if self.last_key != Some(key) {
            return None;
        }
        let cached = self.last_outcome.as_ref()?;
        if capture && cached.capture.is_none() {
            return None;
        }
        let mut out = cached.clone();
        out.stats.submitted = false;
        out.capture = if capture {
            cached.capture.clone()
        } else {
            None
        };
        Some(out)
    }

    fn remember(&mut self, key: FrameKey, outcome: &PresentOutcome) {
        self.last_key = Some(key);
        self.last_outcome = Some(outcome.clone());
    }

    /// 设备/纹理存储重建时丢弃提交缓存，避免同字节帧命中旧结果而绕过 canvas 回执。
    fn clear(&mut self) {
        self.last_key = None;
        self.last_outcome = None;
    }
}

impl WgpuPresenter {
    /// 离屏呈现器（`Canvas::headless`；`submit_and_wait` 后调用方可用 `capture` 回读）。
    pub fn headless(
        width: u32,
        height: u32,
        fonts: Vec<(String, Vec<u8>)>,
    ) -> Result<Self, PresentError> {
        let mut canvas = Canvas::headless(CanvasConfig::new(width.max(1), height.max(1)))
            .map_err(PresentError::Backend)?;
        register_fonts(&mut canvas, fonts);
        Ok(WgpuPresenter {
            canvas,
            offscreen: true,
            name: "wgpu-offscreen",
            presented: PresentedFrameCache::default(),
            last_missing_texture_ids: Vec::new(),
        })
    }

    /// 窗口呈现器（surface 来自 winit 窗口）。
    pub fn from_window(
        window: Arc<Window>,
        width: u32,
        height: u32,
        fonts: Vec<(String, Vec<u8>)>,
    ) -> Result<Self, PresentError> {
        let mut canvas = Canvas::from_window(
            CanvasConfig::new(width.max(1), height.max(1)),
            window.into(),
        )
        .map_err(PresentError::Backend)?;
        register_fonts(&mut canvas, fonts);
        Ok(WgpuPresenter {
            canvas,
            offscreen: false,
            name: "wgpu-window",
            presented: PresentedFrameCache::default(),
            last_missing_texture_ids: Vec::new(),
        })
    }

    /// 注册单一字体族。
    pub fn register_font(&mut self, family: &str, bytes: Vec<u8>) {
        self.canvas.register_font(family, bytes);
    }

    /// 窗口尺寸变化时同步 surface。
    pub fn resize_surface(&mut self, width: u32, height: u32) {
        self.canvas.resize_surface(width.max(1), height.max(1));
    }

    /// 已选 GPU 适配器摘要（报告用）。
    pub fn adapter_summary(&self) -> String {
        self.canvas.adapter_summary()
    }

    /// 设备是否已注册该族名字体。
    pub fn has_font_family(&self, family: &str) -> bool {
        self.canvas.has_font(frame_ir::font_id(family))
    }

    pub fn canvas(&self) -> &Canvas {
        &self.canvas
    }

    pub fn canvas_mut(&mut self) -> &mut Canvas {
        &mut self.canvas
    }

    /// 回读当前场景帧（不触发新提交）。窗口走持久场景源纹理，与离屏 `--shot` 同一条
    /// `read_texture` 归一化路径；返回的就是刚画进场景、即将上屏那一帧的像素副本。
    pub fn capture_now(&mut self) -> Option<CapturedImage> {
        let c = self.canvas.capture_scene()?;
        Some(CapturedImage {
            width: c.width,
            height: c.height,
            rgba: c.rgba,
        })
    }
}

fn register_fonts(canvas: &mut Canvas, fonts: impl IntoIterator<Item = (String, Vec<u8>)>) {
    for (family, bytes) in fonts {
        canvas.register_font(&family, bytes);
    }
}

impl Presenter for WgpuPresenter {
    fn name(&self) -> &str {
        self.name
    }

    fn present(
        &mut self,
        frame: &ComposedFrame,
        capture: bool,
    ) -> Result<PresentOutcome, PresentError> {
        let key = PresentedFrameCache::key(frame);
        if let Some(out) = self.presented.reusable(key, capture) {
            return Ok(out);
        }
        // L13-P4-7：合成器已随 bytes 产出段范围/头（FrameMeta）；这里零解析借用同一
        // 字节缓冲交给 Canvas，不再 encode→decode 重扫，也不复制像素/实例字节。
        let decoded = frame.frame();
        if capture {
            self.canvas.request_capture();
        }
        let fs = if self.offscreen {
            self.canvas.submit_and_wait(&decoded)
        } else {
            self.canvas.submit(&decoded)
        };
        // 显存驻留回执：canvas 的 LRU touch 失误/补丁 Miss 写入 FrameStats；交给宿主回灌
        // `ConsoleFrameComposer::note_missing_textures`，下一帧自动整幅重传缺图。
        self.last_missing_texture_ids = fs.missing_texture_ids.clone();
        let cap = if capture {
            self.canvas.take_capture()
        } else {
            None
        };
        if capture && cap.is_none() {
            return Err(PresentError::CaptureUnavailable(
                "canvas returned no capture (surface 无 COPY_SRC 或未就绪; 无显示环境用离屏模式)"
                    .into(),
            ));
        }
        let capture_img = cap.map(|c| CapturedImage {
            width: c.width,
            height: c.height,
            rgba: c.rgba,
        });
        let outcome = PresentOutcome {
            stats: PresentStats {
                generation: frame.generation,
                draw_calls: fs.draw_calls,
                instances: fs.instances,
                text_runs: frame.text_runs as u32,
                lines: frame.text_runs as u32,
                dirty: frame.dirty.len() as u32,
                submitted: true,
            },
            capture: capture_img,
        };
        self.presented.remember(key, &outcome);
        Ok(outcome)
    }

    fn take_missing_texture_ids(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.last_missing_texture_ids)
    }

    fn clear_image_store(&mut self) {
        self.canvas.clear_images();
        self.presented.clear();
        self.last_missing_texture_ids.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusera_present::{ComposerConfig, ConsoleFrameComposer, DisplaySnapshot};

    #[test]
    fn presented_frame_cache_reuses_matching_results_without_fake_capture() {
        let mut composer = ConsoleFrameComposer::new(ComposerConfig::new(32, 24));
        let frame = composer.compose(&DisplaySnapshot::default());
        let key = PresentedFrameCache::key(&frame);
        let mut cache = PresentedFrameCache::default();
        let outcome = PresentOutcome {
            stats: PresentStats {
                submitted: true,
                draw_calls: 3,
                ..Default::default()
            },
            capture: None,
        };
        cache.remember(key, &outcome);

        let reused = cache.reusable(key, false).expect("same frame reusable");
        assert!(!reused.stats.submitted);
        assert_eq!(reused.stats.draw_calls, 3);
        assert!(
            cache.reusable(key, true).is_none(),
            "uncaptured frame must decode/submit"
        );

        let image = CapturedImage {
            width: 1,
            height: 1,
            rgba: vec![1, 2, 3, 255],
        };
        let captured = PresentOutcome {
            capture: Some(image.clone()),
            ..outcome
        };
        cache.remember(key, &captured);
        let reused_capture = cache.reusable(key, true).expect("captured frame reusable");
        assert_eq!(reused_capture.capture, Some(image));

        // ComposedFrame 的段元数据与 bytes 同源成对（元数据私有）；仅验证不同内容键时
        // 克隆后改 bytes 即可，不重新构造不合法元数据。
        let mut other_frame = frame.clone();
        other_frame.bytes = vec![9];
        let other = PresentedFrameCache::key(&other_frame);
        assert!(
            cache.reusable(other, false).is_none(),
            "different bytes must not reuse"
        );
    }
}
