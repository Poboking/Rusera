//! W25-L4 Kotlin→Rust 批量移植：`core/host` 纯逻辑工具族。
//!
//! 本目录只放**无 Android/协程/Bitmap 依赖、可在 headless 内核编译并单测**的等价实现；
//! 依赖宿主渲染/异步运行时的大文件（GraphicsBuffer / LineBufferConsoleSink / async/*）
//! 见交付报告「剩余未移植清单」。每个文件头保留 Kotlin 源 `文件:行号` 锚。

pub mod begin_after_preflight;
pub mod busy_indicator;
pub mod button_string;
pub mod console_options;
// W25-L4 批次 C：LineBufferConsoleSink 可映射面（数据模型 / HTML 纯函数 / 行布局 / headless 状态机）。
pub mod console_model;
pub mod console_text;
pub mod console_layout;
pub mod console_sink;
pub mod decode_gate;
pub mod demote_admission;
pub mod heap_reserve;
pub mod host_event;
pub mod html_print;
pub mod image_decoder_host;
pub mod memory_budget;
pub mod memory_governor;
pub mod memory_snapshot;
pub mod memory_tier;
pub mod sound_paths;
// W25-L4 批次 B1：GraphicsBuffer 预算公式 / 缓冲级操作 / LRU 逐出与 PNG 降级控制器。
pub mod graphics_budget;
pub mod graphics_buffer_ops;
pub mod graphics_pool;
// W25-L4 批次 B2a：弱类型 aux 槽 / 读存档交接 / 异步取消与派发状态机 / 命令邮箱 / 装配门面。
pub mod async_cancellation;
pub mod async_dispatcher;
pub mod async_slots;
pub mod game_async_wiring;
pub mod runtime_aux;
pub mod save_load_handoff;
pub mod vm_command;

pub use begin_after_preflight::{BeginAfterPreflight, BeginError};
pub use busy_indicator::BusyIndicator;
pub use button_string::{split_button, ButtonPrimitive};
pub use console_options::{
    is_color_block_label, palette_swatch_mask, prefer_same_origin, OptionOrigin, OptionVisual,
    SwatchOption, PALETTE_MIN_SWATCH_RUN,
};
pub use console_model::{
    ButtonValue, ConsoleButton, ConsoleDisplayLine, ConsoleImageRef, ConsoleOptionSnapshot,
    ConsoleSegment, ConsoleWaitRequest, LineAlign, PlacedButton, PlacedSegment, SegmentKind, WaitKind,
};
pub use console_text::{
    cleared_ranges, color_rgb_of, enclosing_font_colors, extract_html_options, find_tag_end,
    html_attribute, html_display_text, html_option_color_rgb, html_unescape_entities,
    html_visible_text,
    is_tag_boundary, take_html_button_source, ClearButtonScan, EnclosingFontColors,
};
pub use console_layout::{
    bar_string, display_cells_str, line_width, merge_rows, pad_c, segments_of, text_of,
    trim_to_max_lines,
};
pub use console_sink::{ConsoleStyleState, LineBufferConsole};
#[cfg(test)]
pub use decode_gate::{acquire, settle};
pub use decode_gate::{estimate_peak, ImageLoadFailure, DEFAULT_COPY_FACTOR, MAX_SHED_ROUNDS};
pub use demote_admission::DemoteAdmission;
pub use heap_reserve::{admit, reserve_bytes, spendable_bytes, RESERVE_MAX_BYTES, RESERVE_MIN_BYTES};
pub use host_event::{HostEvent, HostEventCodec, HostEventFormatError, HostEventRing};
pub use html_print::HtmlLineProjection;
pub use image_decoder_host::{DecodedImage, ImageDecoderHost, IMAGE_DECODER_SLOT};
pub use memory_budget::{
    Caps, Grant, HeapLimit, Limits, MemoryBudget, MemoryLedger, Overrides, Pressure, Reading, BudgetClass,
    Protection, CRITICAL_INDEX, NATIVE_SCALE_CRITICAL, NATIVE_SCALE_FULL, NATIVE_SCALE_LEAN,
    NATIVE_SCALE_TIGHT, NATIVE_SCALE_LOOSER_FLOOR, NATIVE_CACHE_CONSERVATIVE_BYTES,
    NATIVE_CACHE_GENEROUS_BYTES, NATIVE_PIXEL_CAP_CEILING, NATIVE_PIXEL_CAP_DIVISOR,
    PIXEL_CAP_DIVISOR, SCRATCH_SHARE_DIVISOR, TIGHT_INDEX,
};
pub use memory_governor::MemoryGovernor;
pub use memory_snapshot::{MemorySnapshot, MemorySnapshotLog};
pub use memory_tier::{is_generous, GENEROUS_FROM_SDK_INT, GENEROUS_MIN_MAX_MEM_MIB};
pub use sound_paths::{SoundFs, SoundResourcePaths, StdSoundFs};
pub use graphics_budget::{
    default_native_pixel_budget_bytes, default_pixel_budget_bytes, heap_headroom_pixel_budget,
    heap_safety_line_bytes, shared_native_pixel_budget_bytes, shared_pixel_budget_bytes,
    ByteLimit, NativePixelQuota, HEAP_SAFETY_PERCENT, NATIVE_PIXEL_BUDGET_OVERRIDE_PROPERTY,
    PIXEL_BUDGET_OVERRIDE_PROPERTY,
};
pub use graphics_buffer_ops::{
    decode_png_rgba, encode_png_demote, native_pixel_bytes, pixel_bytes, retained_bytes, stroke_rect,
    PngDemoteError,
    BYTES_PER_PIXEL,
};
pub use graphics_pool::{DemoteError, EvictReport, GraphicsEvictionController, ReleaseResult};
pub use async_cancellation::{
    AsyncCancelled, CancelSubscription, CancellationToken, NeverCancelled, SessionCancellationToken,
};
pub use async_dispatcher::{
    async_dispatcher, install_async_dispatcher, AsyncCallContext, AsyncDispatcher, AsyncEvent,
    AsyncEventSink, AsyncStreamSink, EventQueue, NoopAsyncDispatcher, NoopStreamSink,
};
pub use async_slots::{
    AsyncCancelRegistry, CancelRegistration, ASYNC_CANCEL_REGISTRY_SLOT, ASYNC_DISPATCHER_SLOT,
};
pub use game_async_wiring::{GameAsyncWiring, GenerationBoundDispatcher, GenerationCounter};
pub use runtime_aux::{AuxTypeError, RuntimeAux};
pub use save_load_handoff::{
    SaveLoadHandoff, SystemStateCode, AUX_SLOT as SAVE_LOAD_AUX_SLOT, LOAD_DATA_DATA_LOADED,
    LOAD_GAME_BEGIN, SAVE_GAME_BEGIN,
};
pub use vm_command::{NoopVmCommandSink, VmApplyContext, VmCommand, VmCommandSink, VmMailbox};
