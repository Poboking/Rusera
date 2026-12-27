//! 呈现后端 trait：`Present` 只吃 [`ComposedFrame`]，与内核/wgpu 类型都无关。
//!
//! 实现者（`rusera-desktop` 的 `WgpuPresenter`）负责把帧字节交给 `canvas::Canvas`
//! 上屏/离屏并回报统计；测试里可换成记录型 fake。

use std::fmt;

use crate::compose::{ComposedFrame, DirtyLine};

/// 后端回读的 RGBA8 图像（行主序、未预乘 alpha）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapturedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// 一帧呈现的统计。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresentStats {
    pub generation: u64,
    pub draw_calls: u32,
    pub instances: u32,
    pub text_runs: u32,
    pub lines: u32,
    pub dirty: u32,
    /// 后端在这一次 `present` 里是否真的提交了绘制（例如 generation 未变时可短路）。
    pub submitted: bool,
}

/// 一次 `present` 的完整结果。
#[derive(Clone, Debug)]
pub struct PresentOutcome {
    pub stats: PresentStats,
    pub capture: Option<CapturedImage>,
}

/// 呈现后端错误（后端字符串 + 可选上下文）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresentError {
    /// wgpu/canvas 初始化或提交失败。
    Backend(String),
    /// 合成帧字节无法解码回 `frame_ir::Frame`（合成器/解码器不一致）。
    FrameDecode(String),
    /// 抓帧不可用（无显示环境 / surface 能力位不足）。
    CaptureUnavailable(String),
}

impl fmt::Display for PresentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PresentError::Backend(m) => write!(f, "backend: {m}"),
            PresentError::FrameDecode(m) => write!(f, "frame decode: {m}"),
            PresentError::CaptureUnavailable(m) => write!(f, "capture unavailable: {m}"),
        }
    }
}

impl std::error::Error for PresentError {}

/// 呈现后端：把合成帧送进 canvas/wgpu（或任何其他目标）。
///
/// 契约约束（§2.6.2(3)）：渲染线程不得直接调用内核；本 trait 只收
/// [`ComposedFrame`]（已经是脱离内核状态的值快照/字节）。
pub trait Presenter {
    /// 后端名字（报告用，如 `wgpu-offscreen` / `wgpu-window`）。
    fn name(&self) -> &str;

    /// 呈现一帧；`capture = true` 时由后端在呈现后回读 RGBA8。
    fn present(
        &mut self,
        frame: &ComposedFrame,
        capture: bool,
    ) -> Result<PresentOutcome, PresentError>;

    /// 可选渲染回执：交出后端在提交中观察到的「独立纹理已不在显存」的 id
    /// （`canvas::FrameStats::missing_texture_ids`：LRU 淘汰/纹理存储被清空等）。
    ///
    /// 默认返回空（不产生回执的测试桩/CPU 计数后端无需实现）。宿主在每次 `present`
    /// 之后把返回值喂给 [`crate::ConsoleFrameComposer::note_missing_textures`]，合成器
    /// 下一次才会把对应 gfx 由零字节 touch 改回整幅像素上传，闭环
    /// [`crate::ConsoleFrameComposer::set_gfx_residency_enabled`] 的驻留快路径。
    /// 回执只影响显存驻留提示，不改变任何帧的可见语义；未消费的回执在下一次提交时覆盖。
    fn take_missing_texture_ids(&mut self) -> Vec<u64> {
        Vec::new()
    }

    /// 可选：丢弃后端持有的独立纹理驻留（设备重建 / ImageStore 清空）。
    ///
    /// 默认不做任何事（测试桩/无显存后端）。真实 wgpu 后端清掉 Canvas 的 ImageStore
    /// 与已提交帧结果缓存，使下一帧不能命中旧提交；配合宿主调用
    /// `ConsoleFrameComposer::invalidate_gfx_textures()` 可避免重建后的首个引用帧
    /// 只带 touch 而有一帧空窗。
    fn clear_image_store(&mut self) {}
}

/// 一次「是否 present」的裁决结果（[`GenerationTracker::plan`] 返回）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentEvent {
    /// 提交这一帧：`dirty` = 行级脏数，`regions` = 非行级脏区数。
    Present {
        generation: u64,
        dirty: u32,
        regions: u32,
    },
    /// 跳过 present（快照/合成结果与上一帧无可见变化，或同代次已呈现）。
    Skipped { generation: u64 },
}

impl PresentEvent {
    pub fn is_present(self) -> bool {
        matches!(self, PresentEvent::Present { .. })
    }

    pub fn generation(self) -> u64 {
        match self {
            PresentEvent::Present { generation, .. } | PresentEvent::Skipped { generation } => {
                generation
            }
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            PresentEvent::Present { .. } => "Present",
            PresentEvent::Skipped { .. } => "Skipped",
        }
    }
}

/// 呈现代次跟踪器（宿主循环用来判「是否要重合成/重画」）。
///
/// 规则：`generation` 变了就必须重画；内核 `pending_present` 只作为提示，
/// 不单独触发（快照内容不变时重画得到同一帧字节）。
///
/// B3 起另给 [`plan`](Self::plan)：直接吃 [`ComposedFrame`]，无可见变化
/// （`needs_present() == false`）且非同代次强制时返回 [`PresentEvent::Skipped`]，
/// 宿主据此跳过 present 调用。
#[derive(Clone, Debug, Default)]
pub struct GenerationTracker {
    presented: Option<u64>,
    dirty: Vec<DirtyLine>,
    force: bool,
}

impl GenerationTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// 最近一次 [`Self::plan`] 接受呈现时的行级脏矩形（调试/对拍用）。
    pub fn dirty(&self) -> &[DirtyLine] {
        &self.dirty
    }

    pub fn presented_generation(&self) -> Option<u64> {
        self.presented
    }

    /// 请求下一帧强制 present 一次（即使无脏区；如窗口首次暴露/截图）。
    pub fn request_present(&mut self) {
        self.force = true;
    }

    /// 依据合成帧裁决 present / 跳过。
    ///
    /// - 首帧恒 `Present`（空控制台也要刷一次底色）；
    /// - `request_present()` 强制 `Present` 一次（消费后复位）；
    /// - 同代次已呈现 ⇒ `Skipped`；
    /// - `frame.needs_present() == false`（无行级脏也无光标/图形脏区）⇒ `Skipped`；
    /// - 否则记下代次与行级脏表并返回 `Present`。
    pub fn plan(&mut self, frame: &ComposedFrame) -> PresentEvent {
        let first = self.presented.is_none();
        let force = self.force;
        self.force = false;
        let same = self.presented == Some(frame.generation);
        if !first && !force && (same || !frame.needs_present()) {
            return PresentEvent::Skipped {
                generation: frame.generation,
            };
        }
        self.presented = Some(frame.generation);
        self.dirty = frame.dirty.clone();
        PresentEvent::Present {
            generation: frame.generation,
            dirty: frame.dirty.len() as u32,
            regions: frame.dirty_regions.len() as u32,
        }
    }
}
