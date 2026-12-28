//! # rusera-desktop — Rust 原生桌面宿主
//!
//! 当前主链由 `session::NativeSession`（`rusera-vm-session::Session`）驱动，统一走
//! [`pipeline::PumpSession`] 泵抽象与 `rusera-present` 呈现层；模块与数据流：
//!
//! ```text
//! CLI / winit 事件循环（本 crate: bin / window）
//!   ├─ session::NativeSession       生产会话：VM 会话（rusera-vm-session::Session）
//!   │                             + DisplayState（rusera-present 累积器）
//!   │                             + InputQueue（rusera-vm-input 归一输入）
//!   ├─ rusera_present::ConsoleFrameComposer DisplaySnapshot → FrameIR v5 字节 + 屏幕脏行
//!   ├─ presenter::WgpuPresenter    FrameIR 字节 → canvas::Canvas（wgpu 管线）
//!   └─ window / pipeline           窗口事件、抓帧、多回合输入泵；CLI 见 cli / bin
//! ```
//!
//! ## 桌面壳接线
//!
//! - [`session::NativeSession`] 不再直连 `rusera-vm-runtime`：装载即由
//!   `rusera-vm-session::Session` 发起标题入口（默认 `SYSTEM_TITLE`，缺失走默认标题 +
//!   开屏菜单）；控制台/等待态经 `DisplayState` 累积为 `DisplaySnapshot`（generation /
//!   pending_present 语义与 `rusera-present` 模型一致）；宿主事件走 `SessionEvent`。
//! - 呈现裁决走 `rusera-present::GenerationTracker::plan`（首帧/强制/有可见变化才 present）。
//! - 输入：`rusera-vm-input::InputQueue` 归一事件 → 本层翻译成 `rusera-vm-session::InputEvent`
//!   （开屏菜单数字 Choice / `WAIT_INPUT` 行缓冲 Line、Esc Cancel）。
//!
//! ## C API 退场机制（`crates/rusera-kernel-ffi`）
//!
//! - `rusera-kernel-ffi` 的 C 导出面由 cargo feature `c-abi`（**默认开**）控制；关掉
//!   `--no-default-features` 后只剩句柄/分发等 Rust 侧代码（`handle`/`error`），不导出 `extern "C"`
//!   符号，不再编 `cdylib` 符号表。
//! - `include/rusera_kernel.h` 保留为对照桥（Android 薄壳、Kotlin 过渡壳、测试对照）。
//! - 生产路径（本 crate 的 [`pipeline`] / [`window`]）默认走 Rust 本进程会话，不依赖
//!   `rusera-kernel-ffi`（`rusera-kernel-ffi` 仅 dev-dependency，供双路对拍测试）。
//! - 退役三条件（与 [`rusera_present::RETIREMENT_GATES`] 同一份清单）：
//!   1. 夹具对拍：`tests/parity.rs` 以 C ABI 对照桥对 Kotlin golden（m0/m0-big，fixture 级）；
//!   2. Rust 桌面默认：本 crate 是桌面默认宿主；
//!   3. Android 薄壳切换：Android 侧尚未切换（需组长接线），故 `c-abi` 仍默认开、C ABI 未删。
#![forbid(unsafe_code)]

pub mod assets;
pub mod audio;
mod audio_device;
pub mod button_hits;
pub mod chara_view;
pub mod cli;
pub mod display;
pub mod fonts;
pub mod frame_bridge;
pub mod gfx;
pub mod glyph_mask_host;
pub mod glyph_metrics;
pub mod host_console_bridge;
pub mod image_decode;
pub mod input_bridge;
pub mod pipeline;
pub mod pngio;
pub mod presenter;
mod runtime_config;
pub mod script;
pub mod scroll;
pub mod session;
pub mod title_demo;
mod title_hooks;
pub mod window;

pub use assets::{
    decode_image, load_resource, resolve_image_src, resolve_resource, DecodedImage, SpriteIndex,
};
pub use audio_device::{forward_kernel_audio_command, RodioAudioOutput};
pub use audio::{
    default_title_demo_cues, mix_pcm_into, AudioChannelBank, AudioChannelDiagnostics, AudioConsumer, AudioOutput, AudioOutputDiagnostics, AudioSink,
    ChannelPlayback, DemoAudioChain, FsSoundResolver, NullAudioOutput, NullSink, PlaybackRequest,
    RecordingAudioOutput, RecordingSink, SoundResolver, SoundResource, TitleDemoCue,
};
pub use button_hits::{button_hit_regions, hit_region_for};
pub use chara_view::{palam_row, snapshot_to_panel};
pub use display::{
    apply_console_chunk, apply_console_chunks, ConsoleChunkLike, ConsoleChunkView, InputKind,
    SessionEvent, StyledConsoleChunk,
};
pub use rusera_present::{
    self as present, ComposedFrame, ConsoleFrameComposer, DisplaySnapshot, DisplaySource,
    DisplayState, GenerationTracker, PresentEvent, Presenter,
};
pub use fonts::{default_font_dir, load_font_assets, load_single_font, load_system_cjk_fallback, ttc_faces, BUNDLED_FONTS};
pub use frame_bridge::{append_panel_lines, snapshot_with_panel_lines};
pub use gfx::GfxBlobStore;
pub use glyph_mask_host::CanvasGlyphMaskHost;
pub use glyph_metrics::{install_from_font_dir, CanvasGlyphMetrics};
pub use host_console_bridge::{HostConsoleFrameConsumer, HostConsoleFrameReport};
pub use image_decode::{DesktopAnimatedDecoder, DesktopImageDecoderHost};
pub use input_bridge::InputBridge;
pub use pipeline::{
    pump, pump_turns, CaptureStatus, PumpError, PumpOptions, PumpReport, PumpSession, PumpStep,
    Terminal, Wake,
};
pub use presenter::WgpuPresenter;
pub use script::{parse_script, run_script, CountingPresenter, ScriptOp};
pub use scroll::ScrollController;
pub use session::{LoadInfo, NativeSession, SessionError};
pub use title_demo::{play_title_demo_offline, resolve_title_assets, TitleAssets};
pub use window::{run_window, Beat, FinishedReport, WindowConfig, WindowError, WindowPump};
