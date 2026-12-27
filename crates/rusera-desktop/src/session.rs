//! Rust 原生会话：`NativeSession` = `rusera-vm-session::Session`（真实标题流程：
//! 打开即发起 `SYSTEM_TITLE`；缺失 → 默认标题 + 开屏菜单）+ `rusera-present::DisplayState`
//! 显示累积模型 + `rusera-vm-input::InputQueue` 输入归一队列。
//!
//! 会话经 [`crate::pipeline::PumpSession`] 抽象驱动，`PumpReport` 口径与离屏泵一致。
//!
//! ## 输入 seam（当前接到的粒度）
//! - `enqueue_input` / `pump_inputs`：`rusera-vm-input` 归一事件（键/IME）进队列，由本层
//!   翻译成 `rusera-vm-session::InputEvent` 后 `submit_input`：开屏菜单数字键→`Choice(n)`；
//!   `WAIT_INPUT` 下字符进本地行缓冲，Enter→`Line(buf)`、Backspace 删字符、Esc→`Cancel`。
//! - 文本/数值解析、按键等待（`WaitMachine`）与图形按键命中尚未接到内核输入值供给；
//!   事件队列溢出策略（`OverflowPolicy`）沿用 `InputQueue::new` 默认。

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::path::Path;

use rusera_present::{
    button_hit_areas, color, ComposerConfig, ConsoleButton, ConsoleFrameComposer, ConsoleImage,
    Cursor, DisplaySnapshot, DisplaySource, DisplayState, GfxBufferRef, InputForm,
    InputKind as PresentInputKind, InputRequest, ScrollState, TextLine, WaitState,
};
use rusera_vm_exec::{
    CallError, ConsoleDelta, FlatImage, GlobalSave, OomReport, PrintKind, ProgramBuilder, WaitSpec,
};
use rusera_vm_host::AudioCmd;
use rusera_vm_input::{
    ElementState, Enqueue, InputEvent as QueueInput, InputQueue, MouseButton, TouchPhase,
    VirtualKey,
};
use rusera_vm_ir::LoadOptions;
use rusera_vm_ports::host_state::AudioCommand;
use rusera_vm_runtime::AdaptedImage;
use rusera_vm_save::fs_global::FsGlobalSave;
use rusera_vm_session::{
    InputEvent as SessionInput, Session, SessionError as VmSessionError,
    SessionEvent as VmSessionEvent, SessionOptions, SessionState, TickReport, WaitKind,
};
use rusera_vm_types::{ErbError, ErbStr, ExecErrorKind};

use crate::assets;
use crate::audio::{
    AudioChannelBank, AudioConsumer, AudioOutput, AudioSink, PlaybackRequest, SoundResolver,
    SoundResource, TitleDemoCue,
};
use crate::display::{ConsoleChunkView, InputKind, SessionEvent};
use crate::gfx::GfxBlobStore;
use crate::pipeline::{PumpSession, PumpStep, Terminal, Wake};
use crate::scroll::ScrollController;
use crate::title_hooks::{DesktopGotoTitleHooks, TitleClearBus};

/// 无法确定游戏根（`game_root=None`）时传给 [`rusera_vm_runtime::RuntimeBoot::open`] 的哨兵路径。
///
/// boot 的 CSV/关键字 bundle 对缺失目录 infallible 回默认（等价旧链 `None` 分支的空
/// `VariableSizes`/`KeywordTables`）；真实钩子与 host 端口仍由调用方按 `Option<PathBuf>` 门控。
/// 哨兵仅用于让 `RuntimeBoot::open` 的 `game_root: &Path` 入参在「无根」时也能完成 IR 装载。
pub(crate) const NO_GAME_ROOT: &str = "__rusera-desktop-no-game-root__";

/// 音频命令环上界（观测用；防失控增长）。
const AUDIO_RING_CAP: usize = 4096;
/// 控制台块观测环上限（对拍/调试用，长会话不得线性吃内存）。
const CONSOLE_CHUNK_RING_CAP: usize = 4096;
/// 未显式注入文本度量时与合成器默认字号一致，避免 `<img>` 折算落到 1px。
const DEFAULT_FONT_SIZE_PX: u32 = 24;
const DEFAULT_LINE_HEIGHT_PX: u32 = 28;
/// 滚动视口为底部状态区域保留的逻辑像素。
const SCROLL_VIEWPORT_GUTTER_PX: usize = 16;

/// 会话错误（对照桥状态码的强类型版本；不携带 wire 编码）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionError {
    /// 未装载。
    NotOpen(String),
    /// 重复装载（一个会话只装一个程序）。
    AlreadyLoaded,
    /// 装载失败（读盘/容器/解码/适配）。
    Load(String),
    /// 会话已 poison，只允许 stats / set_heap_limit。
    Poisoned,
    /// 参数/状态非法（重复调用、未在调用中、空路径）。
    InvalidArg(String),
    /// 脚本语义错误（含 no such function 等带上下文文案）。
    Script(String),
    /// 堆预算超限（文案与 FFI `last_error` 同源：`class=… requested=… committed=… limit=…`）。
    OutOfMemory(String),
    /// 被 abort 标志中止。
    Aborted,
}

impl SessionError {
    /// 对应 C ABI 状态码名（对照/报告用）。
    pub fn status_name(&self) -> &'static str {
        match self {
            SessionError::NotOpen(_) => "not_open",
            SessionError::AlreadyLoaded => "invalid_arg",
            SessionError::Load(_) => "load_error",
            SessionError::Poisoned => "poisoned",
            SessionError::InvalidArg(_) => "invalid_arg",
            SessionError::Script(_) => "script_error",
            SessionError::OutOfMemory(_) => "oom",
            SessionError::Aborted => "aborted",
        }
    }

    /// 对照桥状态码（0..=11，数值与 `rusera_kernel.h` 的 `RUSERA_STATUS_*` 一致）。
    pub fn status_code(&self) -> i32 {
        match self {
            SessionError::NotOpen(_) => 5,
            SessionError::AlreadyLoaded | SessionError::InvalidArg(_) => 1,
            SessionError::Load(_) => 6,
            SessionError::Poisoned => 9,
            SessionError::Script(_) => 7,
            SessionError::OutOfMemory(_) => 8,
            SessionError::Aborted => 10,
        }
    }

    /// 与 FFI `last_error` 同源的文案。
    pub fn message(&self) -> &str {
        match self {
            SessionError::NotOpen(m)
            | SessionError::Load(m)
            | SessionError::InvalidArg(m)
            | SessionError::Script(m)
            | SessionError::OutOfMemory(m) => m,
            SessionError::AlreadyLoaded => "load: program already loaded",
            SessionError::Poisoned => "session is poisoned",
            SessionError::Aborted => "aborted",
        }
    }
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message())
    }
}

impl std::error::Error for SessionError {}

/// 装载结果信息（`entry_name` = 会话标题入口名，如 `SYSTEM_TITLE` / `--entry` 覆盖值）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadInfo {
    pub program_id: u64,
    pub entry_name: String,
    /// 入口类别：`"erbc"`（真实 erbc.v1，经 AdaptedImage）或 `"erim"`（扁平测试镜像）。
    pub kind: &'static str,
    /// 装载后适配镜像的当前扁平语句数。lazy boot 下为入口函数体的 boot 子集，
    /// 运行期随 `prepare_function` 按需增长；eager/ERIM 路径为全量。
    pub flat_statements: usize,
}

/// erbc 后端的会话题型（`FlatStmtSource = AdaptedImage`）。
pub type ErbcSession = Session<AdaptedImage>;
/// erim 后端的会话题型（`FlatStmtSource = FlatImage`）。
pub type ErimSession = Session<FlatImage>;

enum Backend {
    Erbc(ErbcSession),
    Erim(ErimSession),
}

/// 两种 `Session<B>` 后端共享同一实现面；把分支收敛在一个宏里，避免逐方法手抄两份。
macro_rules! dispatch_backend {
    ($backend:expr, |$session:ident| $body:expr) => {
        match $backend {
            Backend::Erbc($session) => $body,
            Backend::Erim($session) => $body,
        }
    };
}

impl Backend {
    fn tick(&mut self, now_ms: u64) -> Result<TickReport, VmSessionError> {
        dispatch_backend!(self, |s| s.tick(now_ms))
    }
    fn call_function(&mut self, name: &str, now_ms: u64) -> Result<TickReport, VmSessionError> {
        dispatch_backend!(self, |s| s.call_function(name, now_ms))
    }
    fn take_console_delta(&mut self) -> ConsoleDelta {
        dispatch_backend!(self, |s| s.take_console_delta())
    }
    fn console_cursor(&self) -> u64 {
        dispatch_backend!(self, |s| s.console_cursor())
    }
    fn take_events(&mut self) -> Vec<VmSessionEvent> {
        dispatch_backend!(self, |s| s.take_events())
    }
    fn submit_input(&mut self, event: SessionInput) {
        dispatch_backend!(self, |s| s.submit_input(event))
    }
    fn state(&self) -> SessionState {
        dispatch_backend!(self, |s| s.state())
    }
    fn waiting(&self) -> Option<WaitKind> {
        dispatch_backend!(self, |s| s.waiting())
    }
    fn fault(&self) -> Option<&VmSessionError> {
        dispatch_backend!(self, |s| s.fault())
    }
    fn finished_value(&self) -> Option<i64> {
        dispatch_backend!(self, |s| s.finished_value())
    }
    fn call_depth(&self) -> usize {
        dispatch_backend!(self, |s| s.kernel().call_depth())
    }
    fn total_executed(&self) -> u64 {
        dispatch_backend!(self, |s| s.total_executed())
    }
    fn console_seq(&self) -> u64 {
        dispatch_backend!(self, |s| s.kernel().console_seq())
    }
    fn oom_report(&self) -> Option<OomReport> {
        dispatch_backend!(self, |s| s.kernel().oom_report())
    }
    fn set_heap_limit(&mut self, bytes: u64) {
        dispatch_backend!(self, |s| s.kernel_mut().set_heap_limit(bytes))
    }
    fn request_abort(&self) {
        dispatch_backend!(self, |s| s.request_abort())
    }
    /// 当前等待规格（`Click` / `WaitKey` 等经 `wait.rs` 状态机的等待需要原始指针/按键事件）。
    fn wait_spec(&self) -> Option<&WaitSpec> {
        dispatch_backend!(self, |s| s.wait_spec())
    }
    /// 直接把归一事件喂给内核等待状态机（`Session::feed_vm_event`）。
    fn feed_vm_event(
        &mut self,
        event: &QueueInput,
        now_ms: u64,
    ) -> Result<TickReport, VmSessionError> {
        dispatch_backend!(self, |s| s.feed_vm_event(event, now_ms))
    }
    /// 取走宿主音频端口记录的命令（`HostAudio::take_commands`）。
    fn take_audio_commands(&mut self) -> Vec<AudioCmd> {
        dispatch_backend!(self, |s| s.host_mut().take_audio_commands())
    }
    /// 当前前景色（`None` = 默认）。
    fn console_fore(&self) -> Option<(u8, u8, u8)> {
        dispatch_backend!(self, |s| s.kernel().console_fore_color())
    }
    /// 当前背景色（`None` = 默认）。
    fn console_back(&self) -> Option<(u8, u8, u8)> {
        dispatch_backend!(self, |s| s.kernel().console_back_color())
    }
    /// 可变宿主（注入/观测音频、输入等端口状态）。
    fn host_mut(&mut self) -> &mut rusera_vm_host::HostBundle {
        dispatch_backend!(self, |s| s.host_mut())
    }
    /// 驱动 session 回标题（`Session::goto_title`：清 console、调 hooks、复位变量、置 Title）。
    fn goto_title(&mut self) -> Result<(), VmSessionError> {
        dispatch_backend!(self, |s| s.goto_title())
    }
    /// 注入 desktop 回标题清场 hooks（erbc/erim 同型；trait 由 session 根导出）。
    fn install_title_hooks(&mut self, bus: TitleClearBus) {
        dispatch_backend!(self, |s| s.set_goto_title_hooks(Some(Box::new(
            DesktopGotoTitleHooks::new(bus.clone())
        ))))
    }
    /// 只读宿主（会话级 chara/console 投影用）。
    fn host(&self) -> &rusera_vm_host::HostBundle {
        dispatch_backend!(self, |s| s.host())
    }
}

struct Loaded {
    backend: Backend,
    program_id: u64,
    entry_name: String,
    kind: &'static str,
    flat_statements: usize,
}

/// 保留的会话事件环上界（累积日志；`take_events` 取走清空）。
const EVENT_RING_CAP: usize = 16_384;

/// 原生会话：`rusera-vm-session::Session` + 显示累积 + 输入归一队列。
///
/// 单线程使用（同 `KernelExec` 约束）；`request_abort` 可跨线程。
pub struct NativeSession {
    loaded: Option<Loaded>,
    next_program_id: u64,
    heap_limit: Option<u64>,
    budget: u64,
    display: DisplayState,
    /// 图形像素来源：宿主资源/测试侧登记的 RGBA8 blob（`DisplayState.put_gfx` 引用）。
    gfx: GfxBlobStore,
    /// 音频命令消费者（默认空设备降级；可换记录型 sink）。
    audio: AudioConsumer,
    /// 最近一批宿主音频命令（观测环；上限 [`AUDIO_RING_CAP`]）。
    audio_commands: Vec<AudioCmd>,
    queue: InputQueue,
    line_buf: String,
    events: VecDeque<SessionEvent>,
    console_seq: u64,
    console_chunks: Vec<ConsoleChunkView>,
    aborted: bool,
    probe_enabled: bool,
    begin_bridge: bool,
    last_wait: WaitState,
    /// 控制台滚轮滚动控制器（用户上滚/回底跟随）。
    scroll: ScrollController,
    /// 最近一次窗口画布尺寸（hover 命中几何 / 滚动视口用）。
    canvas_size: (u32, u32),
    /// 控制台行高（逻辑像素；随 `emuera.config` 的 `LINE HEIGHT` 生效值走）。
    ///
    /// 与合成器同一口径：命中盒、滚轮折算、视口行数全用它，不许各自硬编码。
    line_height_px: u32,
    /// 宿主装配的控制台按钮（行列模型；hover 时更新 `pressed`）。
    buttons: Vec<ConsoleButton>,
    /// 宿主注入的光标状态（内核光标投影待内核接线）。
    cursor: Cursor,
    /// 游戏资源根（`<game-dir>`；`load_game_resource` 定位 `resources/`）。
    resource_root: Option<std::path::PathBuf>,
    /// 游戏根（`emuera.config` / `sav/global.sav`）；erbc 装载时据此注入
    /// 真实 [`FsGlobalSave`]。与 `resource_root` 同源（CLI `--game-dir`），单独留字段
    /// 以便只设存档根时不影响资源解析。
    game_root: Option<std::path::PathBuf>,
    /// 最近一次 erbc 装载实际安装的 `global.sav` 路径（诊断/探针；未装钩子为 `None`）。
    global_save_path: Option<std::path::PathBuf>,
    /// 音频通道状态机（消费 `take_audio_commands`，循环/停止/音量/通道）。
    audio_bank: AudioChannelBank,
    /// 声音资源定位器（title DEMO / PLAYSOUND 相对路径解析；None = 不解析）。
    sound_resolver: Option<Box<dyn SoundResolver>>,
    /// 设备写入后端（Null/Recording/RodioAudioOutput；None = 不转发设备）。
    audio_output: Option<Box<dyn AudioOutput>>,
    /// 设备命令失败（如输出设备丢失/解码错误），保留近期上下文供诊断。
    audio_output_errors: VecDeque<String>,
    /// hover 命中几何用的合成器（与窗口呈现合成器分离，避免脏记忆互相干扰）。
    hover_composer: ConsoleFrameComposer,
    /// host sink 帧边界增量消费游标（C3/临时行/ECHO → DisplayState）。
    host_frame_consumer: crate::host_console_bridge::HostConsoleFrameConsumer,
    /// 最近注入的 canvas 字形度量（load 早于 set 时在 host 装配闭包补注入）。
    glyph_metrics: Option<std::sync::Arc<crate::glyph_metrics::CanvasGlyphMetrics>>,
    /// `emuera.config` 生效的字号/行高（逻辑像素）；只保留游戏渲染所需配置，不建自定义设置 UI。
    config_text_metrics: Option<(f32, f32)>,
    /// session 回标题清场总线（hooks 写、[`NativeSession::goto_title`] 消费）。
    title_clear: TitleClearBus,
    /// 最近一次指针位置（屏幕坐标；点击命中按钮用，窗口与 `--script` 共用）。
    pointer: (i32, i32),
    /// HTML `<img>` 精灵名 → 文件索引（懒装载；None = 尚未解析过任何图像记录）。
    sprite_index: Option<std::sync::Arc<assets::SpriteIndex>>,
    /// 当前生效字号（逻辑像素；非 px 尺寸/百分比 ypos 的折算基尺）。
    font_size_px: u32,
    /// `<img>` src → 已解码 blob + 缓冲宽高（避免同帧/跨帧重复解码同一精灵）。
    image_cache: HashMap<String, ImageCacheEntry>,
    /// 当前帧上屏的内联 gfx id 集合（下帧先清空，避免切屏后残留旧图 quad）。
    inline_gfx_ids: Vec<u32>,
    /// 下一枚内联图像 blob / gfx id 计数器。
    next_image_blob: u64,
    next_image_gfx: u32,
    /// 解析/解码失败（缺图）的图像记录计数（诊断；不静默吞）。
    img_missed: u32,
}

const IMAGE_CACHE_CAP: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ImageCacheEntry {
    blob: rusera_present::BlobId,
    width: u32,
    height: u32,
    file_len: u64,
    mtime_ns: u128,
}

fn image_file_stamp(path: &Path) -> std::io::Result<(u64, u128)> {
    let meta = std::fs::metadata(path)?;
    let ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Ok((meta.len(), ns))
}

impl Default for NativeSession {
    fn default() -> Self {
        Self::new()
    }
}

fn record(events: &mut VecDeque<SessionEvent>, event: SessionEvent) {
    if events.len() >= EVENT_RING_CAP {
        // 终态/输入请求/定时/诊断是关键宿主边沿，不能被 ConsoleUpdated 等高频事件挤掉；
        // 容量满时只逐出最旧的非关键事件。全是关键事件时允许临时越界，绝不静默丢边沿。
        let evict = events.iter().position(|queued| {
            !matches!(
                queued,
                SessionEvent::ScriptFinished { .. }
                    | SessionEvent::InputRequested { .. }
                    | SessionEvent::AwaitingTime { .. }
                    | SessionEvent::Log { .. }
            )
        });
        if let Some(index) = evict {
            events.remove(index);
        }
    }
    events.push_back(event);
}

impl NativeSession {
    pub fn new() -> Self {
        let runtime_config = crate::runtime_config::get();
        NativeSession {
            loaded: None,
            next_program_id: 1,
            heap_limit: None,
            budget: 1_000_000,
            display: DisplayState::new(),
            gfx: GfxBlobStore::new(),
            audio: AudioConsumer::default(),
            audio_commands: Vec::new(),
            queue: InputQueue::new(64),
            line_buf: String::new(),
            events: VecDeque::new(),
            console_seq: 0,
            console_chunks: Vec::new(),
            aborted: false,
            probe_enabled: runtime_config.probe_enabled,
            begin_bridge: runtime_config.begin_bridge,
            last_wait: WaitState::Idle,
            scroll: ScrollController::new(),
            canvas_size: (800, 600),
            line_height_px: DEFAULT_LINE_HEIGHT_PX,
            buttons: Vec::new(),
            cursor: Cursor::default(),
            resource_root: None,
            game_root: None,
            global_save_path: None,
            audio_bank: AudioChannelBank::new(),
            sound_resolver: None,
            audio_output: None,
            audio_output_errors: VecDeque::new(),
            hover_composer: ConsoleFrameComposer::new(ComposerConfig::new(800, 600)),
            host_frame_consumer: crate::host_console_bridge::HostConsoleFrameConsumer::new(),
            glyph_metrics: None,
            config_text_metrics: None,
            title_clear: TitleClearBus::default(),
            pointer: (0, 0),
            sprite_index: None,
            font_size_px: DEFAULT_FONT_SIZE_PX,
            image_cache: HashMap::new(),
            inline_gfx_ids: Vec::new(),
            next_image_blob: 1,
            next_image_gfx: 1,
            img_missed: 0,
        }
    }

    /// 从字体目录装载 canvas 真实度量并注入 hover 合成器，
    /// 使 hover 命中几何（`button_hit_areas`）与主合成器同尺；无可用字体返回 `None`。
    pub fn load_hover_font_metrics(
        &mut self,
        dir: &std::path::Path,
    ) -> Option<std::sync::Arc<crate::glyph_metrics::CanvasGlyphMetrics>> {
        let metrics = crate::glyph_metrics::install_from_font_dir(dir)?;
        self.set_hover_glyph_metrics(metrics.clone());
        Some(metrics)
    }

    /// 直接注入已装载的字形度量（性能：主合成器与 hover 合成器共享同一
    /// `Arc<CanvasGlyphMetrics>` 及其 per-char advance 缓存，避免同字体重复整形/建表）。
    pub fn set_hover_glyph_metrics(
        &mut self,
        metrics: std::sync::Arc<crate::glyph_metrics::CanvasGlyphMetrics>,
    ) {
        self.glyph_metrics = Some(metrics.clone());
        self.hover_composer.set_glyph_metrics(Some(metrics.clone()));
        // 同一 canvas 字体引擎同时作为 host GlyphMaskHost 提供者接入装配
        // （GDRAWTEXT 真字形掩码通道；exec/builtins 消费点未接线，无 provider 时回落推进盒）。
        if let Some(host) = self.host_mut() {
            host.set_glyph_mask_host(Some(Box::new(
                crate::glyph_mask_host::CanvasGlyphMaskHost::new(metrics),
            )));
        }
    }

    /// 单次 `tick` / 启动调用的指令预算（写入 `SessionOptions::max_instructions`；
    /// 建会话后不可改——`rusera-vm-session` 不提供在线改预算入口）。
    pub fn set_budget(&mut self, max_instructions: u64) {
        self.budget = max_instructions.max(1);
    }

    pub fn budget(&self) -> u64 {
        self.budget
    }

    fn session_options(&self, entry: Option<&str>) -> SessionOptions {
        SessionOptions {
            max_instructions: self.budget.max(1),
            entry: entry.unwrap_or("SYSTEM_TITLE").to_string(),
            ..SessionOptions::default()
        }
    }

    /// 装载四件套（`program.erbc` + `program.meta` + `program.stmt.idx`）；魔数 `ERBC` →
    /// `ProgramImage` → `AdaptedImage` → `Session::from_image`；否则按 ERIM 扁平镜像解码。
    /// 装载即由 `Session` 发起标题入口调用（默认 `SYSTEM_TITLE`）。
    pub fn load_artifact(
        &mut self,
        erbc: &Path,
        meta: &Path,
        stmt_idx: &Path,
    ) -> Result<LoadInfo, SessionError> {
        self.load_artifact_with_entry(erbc, meta, stmt_idx, None)
    }

    /// 同 [`Self::load_artifact`]，可指定标题入口名（`--entry`）。
    pub fn load_artifact_with_entry(
        &mut self,
        erbc: &Path,
        meta: &Path,
        stmt_idx: &Path,
        entry: Option<&str>,
    ) -> Result<LoadInfo, SessionError> {
        self.load_artifact_with_entry_and_root(erbc, meta, stmt_idx, entry, None)
    }

    /// 同 [`Self::load_artifact_with_entry`]，并显式指定游戏根（GlobalSave 落盘根）。
    ///
    /// `game_root=None` 时回退到 [`Self::set_game_root`] 已设根，再按 erbc 路径推导
    /// （erbc 目录或其父目录带 `emuera.config`/`resources/`/`sav/` 标记）；仍无法确定
    /// 则不装 GlobalSave 钩子（保持 行为，不伪造内存 no-op 钩子）。
    /// erbc 路径在 `start_title` 之前经 `Session::from_image_with_global_save` 注入
    /// 真实 [`FsGlobalSave`]（真实 erbc 的 `SYSTEM_TITLE` 首条 `SAVEGLOBAL`/`LOADGLOBAL`
    /// 即需要钩子就位）。ERIM 合成镜像不走存档钩子。
    pub fn load_artifact_with_entry_and_root(
        &mut self,
        erbc: &Path,
        meta: &Path,
        stmt_idx: &Path,
        entry: Option<&str>,
        game_root: Option<&Path>,
    ) -> Result<LoadInfo, SessionError> {
        if self.loaded.is_some() {
            return Err(SessionError::AlreadyLoaded);
        }
        if erbc.as_os_str().is_empty() {
            return Err(SessionError::InvalidArg("load: empty erbc path".into()));
        }
        let mut file = std::fs::File::open(erbc).map_err(|e| {
            SessionError::Load(format!("load: cannot read {}: {e}", erbc.display()))
        })?;
        let (is_erbc, bytes) = read_artifact_head(&mut file).map_err(|e| {
            SessionError::Load(format!("load: cannot read {}: {e}", erbc.display()))
        })?;
        let options = self.session_options(entry);
        let mut options = options;
        let entry_name = options.entry.clone();
        let mut save_path: Option<std::path::PathBuf> = None;
        let mut loaded_text_metrics = None;
        let (backend, kind, flat) = if is_erbc {
            if meta.as_os_str().is_empty() || stmt_idx.as_os_str().is_empty() {
                return Err(SessionError::Load(
                    "load: erbc requires program.meta and program.stmt.idx paths".into(),
                ));
            }
            validate_explicit_erbc_paths(erbc, meta, stmt_idx).map_err(SessionError::InvalidArg)?;
            // 主链切 runtime 一次性 boot（IR 打开 + lazy 适配 + global plan
            // + sizes/GameBase/关键字 bundle），替代旧链手工 ProgramImage/AdaptedImage/load_* 五步。
            // 游戏根前移：boot 的 CSV/关键字 bundle 与下方钩子/host 端口按同一 root 装配。
            let root = game_root
                .map(Path::to_path_buf)
                .or_else(|| self.game_root.clone())
                .or_else(|| derive_game_root(erbc));
            let use_erd = root
                .as_ref()
                .map(|r| rusera_vm_runtime::read_use_erd_config(r))
                .unwrap_or(false);
            // root=None 时传哨兵路径：bundle 对缺失目录 infallible 回默认（等价旧链 None 分支的
            // 空 sizes/keywords）；真实钩子与 host 端口仍由下方 `if let Some(root)` 门控。
            let boot_root: &Path = root.as_deref().unwrap_or_else(|| Path::new(NO_GAME_ROOT));
            let erbc_dir = erbc.parent().unwrap_or_else(|| Path::new("."));
            let boot = rusera_vm_runtime::RuntimeBoot::open(
                erbc_dir,
                boot_root,
                use_erd,
                LoadOptions::default(),
            )
            .map_err(|e| match e {
                rusera_vm_runtime::RuntimeBootError::Load(e) => {
                    SessionError::Load(format!("load: erbc: {e}"))
                }
                rusera_vm_runtime::RuntimeBootError::Adapt(e) => {
                    SessionError::Load(format!("load: adapter: {e}"))
                }
            })?;
            // `flat` 如实报 lazy boot 后当前扁平语句数（入口体），不伪造全量数；运行期
            // `KernelExec::prepare_function` 会按需追加降级函数窗口。
            let flat = boot.adapted.flat().stmt_count_u() as usize;
            for w in boot.warnings() {
                eprintln!("[desktop-native] keyword: {w}");
            }
            // 只读取原版游戏运行所需的生效配置（GETCONFIG/字号行高/CompatiSPChara）；
            // 桌面端不建我们自加的设置页/设置视图模型，原版游戏内菜单照常走 ERA 脚本。
            let compati_sp = match &root {
                Some(root) => {
                    let path = root.join("emuera.config");
                    match std::fs::read(&path) {
                        Ok(bytes) => {
                            let loaded =
                                rusera_vm_config::EffectiveConfig::load_emuera_config_bytes(&bytes);
                            if !loaded.errors.is_empty() {
                                return Err(SessionError::Load(format!(
                                    "读取 emuera.config 失败（{}）：{}",
                                    path.display(),
                                    loaded.errors.join("；")
                                )));
                            }
                            for warning in &loaded.warnings {
                                log::warn!("desktop: emuera.config parse warning: {warning:?}");
                            }
                            let eff = loaded.effective;
                            let flag = eff.bool(rusera_vm_config::ConfigKey::CompatiSPChara);
                            loaded_text_metrics =
                                Some((eff.font_size as f32, eff.line_height as f32));
                            options.effective_config = Some(eff);
                            flag
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                        Err(e) => {
                            return Err(SessionError::Load(format!(
                                "读取 {} 失败：{e}",
                                path.display()
                            )));
                        }
                    }
                }
                None => false,
            };
            // boot 产物取出：adapted 移入 Session；tables/sizes 先 clone 进 options，原物移入 host 闭包。
            let adapted = boot.adapted;
            let tables = boot.game_data.keywords;
            let sizes = boot.game_data.sizes;
            options.keyword_tables = Some(tables.clone());
            options.variable_sizes = Some(sizes.clone());
            let hook: Option<Box<dyn GlobalSave>> = match &root {
                Some(root) => {
                    let fs = FsGlobalSave::new(root);
                    save_path = Some(fs.path().to_path_buf());
                    Some(Box::new(fs))
                }
                None => None,
            };
            // desktop 同步注入存档/读档钩子（SAVEDATA/LOADDATA/DELDATA/SAVECHARA/
            // LOADCHARA/SAVEVAR/LOADVAR/RESETGLOBAL）；槽位走 slot_service 门控/备份，
            // chara/var 落 dat/。与 FsGlobalSave 同根、在 start_title 前就位。
            let game_hook: Option<Box<dyn rusera_vm_exec::GameSave>> = match &root {
                Some(root) => Some(Box::new(rusera_vm_save::FsGameSave::new(root))),
                None => None,
            };
            // 若字形度量在 load 之前注入，先存一份，host 装配闭包内补注入。
            let pending_glyph = self.glyph_metrics.clone();
            // desktop 宿主装配真实 SQLite 端口（复用 rusera-vm-sql 公开 API，
            // 不改其它 crate）；qol 插件 SYSTEM_TITLE 期直接 SQL_CONNECT，必须在 start_title 前就位。
            let session = Session::from_image_with_global_game_save_and_host(
                adapted,
                options,
                hook,
                game_hook,
                move |host| {
                    // load 早于 set_hover_glyph_metrics 时，补注入 canvas 掩码 provider。
                    if let Some(metrics) = pending_glyph {
                        host.set_glyph_mask_host(Some(Box::new(
                            crate::glyph_mask_host::CanvasGlyphMaskHost::new(metrics),
                        )));
                    }
                    if let Some(root) = root {
                        host.set_sql_port(Some(Box::new(
                            rusera_vm_sql::RustSqlitePort::from_game_root(&root),
                        )));
                        // 真实 SaveFilePort（CHKDATA/SAVENOS/SAVETEXT/LOADTEXT/
                        // EXISTFILE），与 FsGlobalSave/SQL 同路在 start_title 前就位；
                        // 槽位候选路径与状态码由 rusera-vm-save::probe 按 emuera.config 口径探测。
                        host.set_save_file_port(Some(Box::new(
                            rusera_vm_save::FsSaveFilePort::new(&root),
                        )));
                        // 真实 CharacterPort（EXISTCSV/CSV*；CSV 模板装载与关键字
                        // 翻译在端口内），CompatiSPChara 开关随 emuera.config 注入。
                        host.set_character_port(Some(Box::new(
                            rusera_vm_save::FsCharacterPort::new(&root, &tables, &sizes)
                                .with_sp_enabled(compati_sp),
                        )));
                        // desktop 真实图片解码端口（GIF/WebP/PNG；HostBundle 内建 png 之外的宿主口）。
                        host.set_image_decoder_host(Some(Box::new(
                            crate::image_decode::DesktopImageDecoderHost,
                        )));
                        // 声音资源根（PLAYSOUND/PLAYBGM 经 SoundResourcePaths 解析）。
                        host.set_sound_asset_root(root.clone());
                    }
                },
            )
            .map_err(|e| map_vm_error(e, None))?;
            (Backend::Erbc(session), "erbc", flat)
        } else {
            let image = ProgramBuilder::decode(&bytes)
                .map_err(|msg| SessionError::Load(format!("load: {msg}")))?;
            let flat = image.stmt_count_u() as usize;
            let session = Session::from_image(image, options).map_err(|e| map_vm_error(e, None))?;
            (Backend::Erim(session), "erim", flat)
        };
        self.global_save_path = save_path;
        let info = self.finish_load(backend, entry_name, kind, flat)?;
        // 只有会话、配置与端口装配全部成功后才提交字体度量。
        self.config_text_metrics = loaded_text_metrics;
        Ok(info)
    }

    /// 便捷入口：目录下 `program.erbc` / `program.meta` / `program.stmt.idx`。
    pub fn load_dir(&mut self, dir: &Path) -> Result<LoadInfo, SessionError> {
        self.load_dir_with_entry(dir, None)
    }

    /// 同 [`Self::load_dir`]，可指定标题入口名（`--entry`；缺省 `SYSTEM_TITLE`）。
    pub fn load_dir_with_entry(
        &mut self,
        dir: &Path,
        entry: Option<&str>,
    ) -> Result<LoadInfo, SessionError> {
        self.load_dir_with_entry_and_root(dir, entry, None)
    }

    /// 同 [`Self::load_dir_with_entry`]，并显式指定游戏根（GlobalSave 落盘根）。
    pub fn load_dir_with_entry_and_root(
        &mut self,
        dir: &Path,
        entry: Option<&str>,
        game_root: Option<&Path>,
    ) -> Result<LoadInfo, SessionError> {
        self.load_artifact_with_entry_and_root(
            &dir.join("program.erbc"),
            &dir.join("program.meta"),
            &dir.join("program.stmt.idx"),
            entry,
            game_root,
        )
    }

    /// 装载 ERIM 扁平镜像字节（测试/合成程序）；默认入口 `SYSTEM_TITLE`。
    pub fn load_flat_bytes(&mut self, bytes: &[u8]) -> Result<LoadInfo, SessionError> {
        self.load_flat_bytes_with_entry(bytes, None)
    }

    /// 同 [`Self::load_flat_bytes`]，可指定标题入口名。
    pub fn load_flat_bytes_with_entry(
        &mut self,
        bytes: &[u8],
        entry: Option<&str>,
    ) -> Result<LoadInfo, SessionError> {
        if self.loaded.is_some() {
            return Err(SessionError::AlreadyLoaded);
        }
        let options = self.session_options(entry);
        let entry_name = options.entry.clone();
        let image = ProgramBuilder::decode(bytes)
            .map_err(|msg| SessionError::Load(format!("load: {msg}")))?;
        let flat = image.stmt_count_u() as usize;
        let session = Session::from_image(image, options).map_err(|e| map_vm_error(e, None))?;
        self.finish_load(Backend::Erim(session), entry_name, "erim", flat)
    }

    fn finish_load(
        &mut self,
        mut backend: Backend,
        entry_name: String,
        kind: &'static str,
        flat_statements: usize,
    ) -> Result<LoadInfo, SessionError> {
        if let Some(limit) = self.heap_limit {
            backend.set_heap_limit(limit);
        }
        let program_id = self.next_program_id.max(1);
        self.next_program_id = program_id.wrapping_add(1);
        // 装载汇合点统一注入回标题清场 hooks（erbc/erim 同型）。
        backend.install_title_hooks(self.title_clear.clone());
        self.loaded = Some(Loaded {
            backend,
            program_id,
            entry_name: entry_name.clone(),
            kind,
            flat_statements,
        });
        self.reset_desktop_projection();
        self.events.clear();
        self.console_seq = 0;
        // 装载即发起标题调用：把标题相位的控制台/等待态摄入显示模型。
        self.sync(0);
        Ok(LoadInfo {
            program_id,
            entry_name,
            kind,
            flat_statements,
        })
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded.is_some()
    }

    pub fn program_id(&self) -> Option<u64> {
        self.loaded.as_ref().map(|l| l.program_id)
    }

    /// 装载时使用的标题入口名（`SYSTEM_TITLE` 或 `--entry` 覆盖值）。
    pub fn entry_name(&self) -> Option<&str> {
        self.loaded.as_ref().map(|l| l.entry_name.as_str())
    }

    pub fn load_kind(&self) -> Option<&'static str> {
        self.loaded.as_ref().map(|l| l.kind)
    }

    pub fn flat_statements(&self) -> Option<usize> {
        self.loaded.as_ref().map(|l| l.flat_statements)
    }

    pub fn state(&self) -> Option<SessionState> {
        self.loaded.as_ref().map(|l| l.backend.state())
    }

    pub fn waiting(&self) -> Option<WaitKind> {
        self.loaded.as_ref().and_then(|l| l.backend.waiting())
    }

    /// 已锁存的错误文案（`Fault` 后）。
    pub fn fault(&self) -> Option<String> {
        self.loaded
            .as_ref()
            .and_then(|l| l.backend.fault())
            .map(|e| e.to_string())
    }

    pub fn total_executed(&self) -> u64 {
        self.loaded
            .as_ref()
            .map(|l| l.backend.total_executed())
            .unwrap_or(0)
    }

    /// 内核控制台累计序号。
    pub fn console_seq(&self) -> u64 {
        self.loaded
            .as_ref()
            .map(|l| l.backend.console_seq())
            .unwrap_or(0)
    }

    pub fn set_heap_limit(&mut self, bytes: u64) {
        self.heap_limit = Some(bytes);
        if let Some(l) = self.loaded.as_mut() {
            l.backend.set_heap_limit(bytes);
        }
    }

    /// 请求中止当前调用（只写内核原子标志；可跨线程，与 C ABI `rusera_kernel_abort` 同约束）。
    pub fn request_abort(&self) {
        if let Some(l) = self.loaded.as_ref() {
            l.backend.request_abort();
        }
    }

    // ------------------------------------------------------------------
    // 输入：归一队列 → 会话 InputEvent
    // ------------------------------------------------------------------

    /// 入归一输入队列（键/IME 等）。
    pub fn enqueue_input(&mut self, event: QueueInput) -> Enqueue {
        self.queue.push(event)
    }

    pub fn queue_len(&self) -> usize {
        self.queue.len()
    }

    /// 排空归一队列并按当前等待相位翻译后 `submit_input`；返回提交给会话的事件数。
    pub fn pump_inputs(&mut self) -> usize {
        let now_ms = self.display.snapshot().now_ms;
        self.pump_inputs_at(now_ms)
    }

    /// 同 [`NativeSession::pump_inputs`]，显式给等待状态机的时间基准。
    ///
    /// 路由按当前等待相位：
    /// - 开屏菜单 → 数字键 `Choice(n)`（`translate_queue_event`）；
    /// - `WaitInput(Input)` 且等待规格是 `Click{..}` / `WaitKey` → **原生派**：事件逐个
    ///   `Session::feed_vm_event`（指针位置/鼠标键/键盘键码直喂 `WaitMachine`，命中区 id /
    ///   键码由内核写回 `RESULT:0`，满足即续跑）；
    /// - 其余 `WaitInput(Input)`（文本/数值/任意键）→ **行编辑派**：字符进本地行缓冲，
    ///   Enter → `Line(buf)`、Backspace 删字符、Esc → `Cancel`。
    pub fn pump_inputs_at(&mut self, now_ms: u64) -> usize {
        let route = match self.loaded.as_ref() {
            None => InputRoute::None,
            Some(l) => input_route_for(
                l.backend.state(),
                l.backend.waiting(),
                l.backend.wait_spec(),
            ),
        };
        //  owned 规格供事件级分流（drain 后 `self` 可变借用，不能再借 wait_spec）。
        let spec = self
            .loaded
            .as_ref()
            .and_then(|l| l.backend.wait_spec())
            .cloned();
        let drained = self.queue.drain();
        if drained.is_empty() {
            return 0;
        }
        if self.probe_enabled {
            eprintln!(
                "[desk-probe] inputs route={route:?} spec={spec:?} n={} kinds={:?}",
                drained.len(),
                drained
                    .iter()
                    .map(|e| format!("{e:?}").chars().take(40).collect::<String>())
                    .collect::<Vec<_>>()
            );
        }
        // 滚轮 / 指针悬停在任何路由下都先作用于控制台滚动与按钮高亮（不经过等待状态机）。
        for ev in &drained {
            match ev {
                QueueInput::Wheel { delta_y, unit, .. } => {
                    let st = self.scroll.on_wheel(*delta_y, *unit);
                    let _ = self.display.set_scroll(st);
                }
                QueueInput::PointerMoved { x, y } => {
                    self.pointer = (*x, *y);
                    self.update_pointer_hover(*x, *y);
                }
                QueueInput::Touch { phase, x, y, .. }
                    if matches!(
                        phase,
                        rusera_vm_input::TouchPhase::Started | rusera_vm_input::TouchPhase::Moved
                    ) =>
                {
                    self.pointer = (*x, *y);
                    self.update_pointer_hover(*x, *y);
                }
                _ => {}
            }
        }
        let mut delivered = 0usize;
        match route {
            InputRoute::None => {}
            InputRoute::LineOpening => {
                for ev in &drained {
                    // 按钮点按 = 直接选该按钮的值（Emuera 开屏菜单：点按钮等同于键入编号）。
                    if let Some(out) = self.click_to_input(ev, true) {
                        if let Some(l) = self.loaded.as_mut() {
                            l.backend.submit_input(out);
                        }
                        delivered += 1;
                        continue;
                    }
                    if let Some(out) = translate_queue_event(ev, true, &mut self.line_buf) {
                        if let Some(l) = self.loaded.as_mut() {
                            l.backend.submit_input(out);
                        }
                        delivered += 1;
                    }
                }
            }
            InputRoute::LineInput => {
                for ev in &drained {
                    // 点中按钮：把按钮值当作本次输入提交（`INPUT`/`INPUTS` 都能吃到）。
                    // 口径 = C# `EmueraConsole` 的按钮点击：命中按钮即以其值结束本次输入等待。
                    if let Some(out) = self.click_to_input(ev, false) {
                        if let Some(l) = self.loaded.as_mut() {
                            l.backend.submit_input(out);
                        }
                        delivered += 1;
                        continue;
                    }
                    // AnyKey 相位的鼠标左键/右键、触摸点按直喂 WaitMachine 确认
                    // （键盘/IME 仍走桌面行缓冲，Enter 提交，保持标题等待既有语义）。
                    if pointer_confirm_for_anykey(ev, spec.as_ref()) {
                        let Some(l) = self.loaded.as_mut() else {
                            break;
                        };
                        match l.backend.feed_vm_event(ev, now_ms) {
                            Ok(_) => {
                                delivered += 1;
                                self.sync(now_ms);
                            }
                            Err(e) => {
                                self.sync(now_ms);
                                let message = format!("input: {e}");
                                record(&mut self.events, SessionEvent::Log { message });
                                break;
                            }
                        }
                        continue;
                    }
                    if let Some(out) = translate_queue_event(ev, false, &mut self.line_buf) {
                        if let Some(l) = self.loaded.as_mut() {
                            l.backend.submit_input(out);
                        }
                        delivered += 1;
                    }
                }
            }
            InputRoute::Native => {
                for ev in &drained {
                    let Some(l) = self.loaded.as_mut() else {
                        break;
                    };
                    match l.backend.feed_vm_event(ev, now_ms) {
                        Ok(_) => {
                            delivered += 1;
                            self.sync(now_ms);
                        }
                        Err(e) => {
                            self.sync(now_ms);
                            let message = format!("input: {e}");
                            record(&mut self.events, SessionEvent::Log { message });
                            break;
                        }
                    }
                }
            }
        }
        self.refresh_input_projection();
        delivered
    }

    /// 当前等待规格（原始指针/按键等待的判定依据；非等待态为 `None`）。
    pub fn wait_spec(&self) -> Option<&WaitSpec> {
        self.loaded.as_ref().and_then(|l| l.backend.wait_spec())
    }

    /// 当前等待规格的稳定名（日志/报告用）。
    pub fn wait_spec_name(&self) -> &'static str {
        self.wait_spec().map_or("none", wait_spec_label)
    }

    /// 直接提交一个会话输入事件（`Choice` / `Line` / `Cancel`）。
    pub fn submit_input(&mut self, event: SessionInput) {
        if let Some(l) = self.loaded.as_mut() {
            l.backend.submit_input(event);
        }
    }

    pub fn submit_choice(&mut self, choice: i64) {
        self.submit_input(SessionInput::Choice(choice));
    }

    pub fn submit_line(&mut self, text: &str) {
        self.submit_input(SessionInput::Line(text.to_string()));
    }

    pub fn submit_cancel(&mut self) {
        self.submit_input(SessionInput::Cancel);
    }

    // ------------------------------------------------------------------
    // 驱动
    // ------------------------------------------------------------------

    /// 时间片推进（`rusera-vm-session::Session::tick`）+ 摄入显示增量。
    pub fn tick(&mut self, now_ms: u64) -> Result<TickReport, SessionError> {
        if self.loaded.is_none() {
            return Err(SessionError::NotOpen(
                "tick: not open (load an artifact first)".into(),
            ));
        }
        let res = self
            .loaded
            .as_mut()
            .expect("loaded checked above")
            .backend
            .tick(now_ms);
        match res {
            Ok(report) => {
                self.sync(now_ms);
                Ok(report)
            }
            Err(e) => {
                let oom = self.loaded.as_ref().and_then(|l| l.backend.oom_report());
                self.sync(now_ms);
                Err(map_vm_error(e, oom))
            }
        }
    }

    /// 宿主发起重入顶层调用（仅 `Title` / `Finished` 状态可用；见 `rusera-vm-session`）。
    pub fn call_function(&mut self, name: &str, now_ms: u64) -> Result<TickReport, SessionError> {
        if self.loaded.is_none() {
            return Err(SessionError::NotOpen(
                "call: not open (load an artifact first)".into(),
            ));
        }
        let res = self
            .loaded
            .as_mut()
            .expect("loaded checked above")
            .backend
            .call_function(name, now_ms);
        match res {
            Ok(report) => {
                self.sync(now_ms);
                Ok(report)
            }
            Err(e) => {
                let oom = self.loaded.as_ref().and_then(|l| l.backend.oom_report());
                self.sync(now_ms);
                Err(map_vm_error(e, oom))
            }
        }
    }

    // ------------------------------------------------------------------
    // 显示 / 事件读出
    // ------------------------------------------------------------------

    pub fn generation(&self) -> u64 {
        self.display.snapshot().generation
    }

    /// 呈现侧读快照（克隆 `DisplayState`）。
    pub fn snapshot(&self) -> DisplaySnapshot {
        self.display.snapshot().clone()
    }

    pub fn wait_state(&self) -> WaitState {
        self.display.snapshot().console.wait_state
    }

    /// 当前显示快照（借用）。
    pub fn display(&self) -> &DisplaySnapshot {
        self.display.snapshot()
    }

    /// 借用当前完整显示快照（零 clone 的显式 API；供呈现热路径/宿主诊断读取）。
    pub fn snapshot_ref(&self) -> &DisplaySnapshot {
        self.display.snapshot()
    }

    /// 当前控制台行（借用）。
    pub fn lines(&self) -> &[TextLine] {
        &self.display.snapshot().console.lines
    }

    pub fn mark_presented(&mut self, generation: u64) {
        self.display.mark_presented(generation);
    }

    // ------------------------------------------------------------------
    // 宿主装配 seam（契约 §2.2：按钮 / 光标 / 滚动 / 资源 / 音频通道 / hover）
    // ------------------------------------------------------------------

    /// 注入画布尺寸（窗口 resize）：同步滚动视口与 hover 命中合成器配置。
    pub fn set_canvas_size(&mut self, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        self.canvas_size = (w, h);
        // PixelDelta 与视口度量同源于画布高与合成器行高。
        self.sync_scroll_viewport();
        self.hover_composer.set_canvas_size(w, h);
    }

    /// 文本度量（字号/行高，逻辑像素）：合成器、hover 命中几何、滚动视口一次对齐。
    ///
    /// 权威值来自 `emuera.config` 的 `FONT SIZE` / `LINE HEIGHT` 生效值
    /// （`ConfigData.cs:66-67`；夹取规则见 `rusera_vm_config::effective`），
    /// 由 [`NativeSession::config_text_metrics`] 读出后经宿主装配注入。
    pub fn set_text_metrics(&mut self, font_size_px: f32, line_height_px: f32) {
        let size = font_size_px.max(1.0);
        let line = line_height_px.max(size);
        self.font_size_px = size.round().max(1.0) as u32;
        self.line_height_px = line.round().max(1.0) as u32;
        self.hover_composer.set_text_metrics(size, line);
        let (w, h) = self.canvas_size;
        self.set_canvas_size(w, h);
    }

    /// `emuera.config` 生效的字号/行高（已夹取）；未装载或配置文件缺失时为 `None`。
    pub fn config_text_metrics(&self) -> Option<(f32, f32)> {
        self.config_text_metrics
    }

    /// 宿主注入控制台按钮（行列模型）；同步进 `DisplayState` 供合成器绘制/高亮。
    pub fn set_console_buttons(&mut self, buttons: Vec<ConsoleButton>) {
        if self.buttons != buttons {
            self.buttons = buttons;
            let _ = self.display.set_buttons(self.buttons.clone());
        }
    }

    /// 注入光标状态（内核光标投影待内核接线；宿主可先设外部/默认光标）。
    pub fn set_cursor(&mut self, cursor: Cursor) {
        self.cursor = cursor;
        let _ = self.display.set_cursor(self.cursor);
    }

    /// 设置游戏资源根（`<game-dir>`），供 [`Self::load_game_resource`] 定位 `resources/`。
    pub fn set_resource_root(&mut self, root: std::path::PathBuf) {
        if self.resource_root.as_ref() != Some(&root) {
            // 换根后同名 src 指向另一文件；旧索引/像素缓存必须整体失效。
            self.image_cache.clear();
            self.sprite_index = None;
        }
        self.resource_root = Some(root);
    }

    /// 显式设置游戏根（`emuera.config` / `sav/global.sav` / `resources/` 的根）。
    ///
    /// erbc 装载时据此注入真实 [`FsGlobalSave`]（`LOADGLOBAL`/`SAVEGLOBAL` 落盘）；
    /// 同时把它作为资源根（与 [`Self::set_resource_root`] 同源，CLI `--game-dir` 一次设置）。
    /// 必须在 [`Self::load_dir_with_entry`] / [`Self::load_artifact_with_entry`] 之前调用。
    pub fn set_game_root(&mut self, root: std::path::PathBuf) {
        self.resource_root = Some(root.clone());
        self.game_root = Some(root);
    }

    /// 最近一次 erbc 装载实际安装的 `global.sav` 完整路径（诊断/探针用；未装钩子为 `None`）。
    pub fn global_save_path(&self) -> Option<&Path> {
        self.global_save_path.as_deref()
    }

    /// 从资源根解码一张位图，登记为 gfx blob 并 `DisplayState.put_gfx`。
    ///
    /// `blob_id` 为宿主分配的像素句柄（`GfxBlobStore` 键）；`gfx_id` 为内核图形缓冲
    /// id（同 id 覆盖）。解码失败 / 未设资源根返回 [`SessionError::InvalidArg`]。
    pub fn load_game_resource(
        &mut self,
        rel: &std::path::Path,
        blob_id: rusera_present::BlobId,
        gfx_id: u32,
        x: i32,
        y: i32,
    ) -> Result<(), SessionError> {
        let root = self.resource_root.clone().ok_or_else(|| {
            SessionError::InvalidArg("load_game_resource: resource root not set".into())
        })?;
        let img = assets::load_resource(&root, rel).map_err(SessionError::InvalidArg)?;
        self.gfx.insert_decoded(blob_id, &img);
        let buf = GfxBufferRef {
            id: gfx_id,
            w: img.width,
            h: img.height,
            fmt: rusera_present::gfx_format::RGBA8,
            blob: Some(blob_id),
            generation: 1,
            x,
            y,
            z: 0,
            kind: rusera_present::GfxComponentKind::Unknown,
            parent_line: None,
            visible: true,
            alpha: 255,
            dw: 0,
            dh: 0,
            src_rect: [0, 0, 0, 0],
            clip: [0, 0, 0, 0],
            blend: 0,
        };
        let _ = self.display.put_gfx(buf);
        Ok(())
    }

    /// 把 HTML `<img>` 记录投影成 gfx quad 上屏（每帧 bridge 后调用）。
    ///
    /// 口径对齐 C# `ConsoleImagePart.cs:66-81`：`h` 缺省=行高、非 px 按字号折、px 原值；
    /// `w` 缺省按精灵纵横比；`ypos` 相对行顶、非 px 按行高折。解析/解码失败的记录不画空白，
    /// AltText 回落到该行正文，并累加 [`Self::img_miss_count`] 诊断计数。
    fn sync_html_images(&mut self, images: Vec<(u32, ConsoleImage)>) {
        let records = images.len();
        // 上一帧的内联 gfx 先清空，避免切屏/换内容后旧 quad 残留。
        for id in self.inline_gfx_ids.drain(..) {
            let _ = self.display.remove_gfx(id);
        }
        if images.is_empty() {
            return;
        }

        let Some(root) = self.resource_root.clone() else {
            self.img_missed += images.len() as u32;
            return;
        };
        if self.sprite_index.is_none() {
            self.sprite_index = Some(std::sync::Arc::new(assets::SpriteIndex::load(&root)));
        }
        // Arc 克隆只加引用计数，不复制整张索引表。
        let index = std::sync::Arc::clone(self.sprite_index.as_ref().expect("just loaded"));

        // 阶段一：解析精灵名 → 相对路径（Miss 记回落文本），不碰可变状态。
        enum Plan {
            Hit {
                line: u32,
                img: ConsoleImage,
                rel: std::path::PathBuf,
            },
            Miss {
                line: u32,
                alt: String,
            },
        }
        let mut plan: Vec<Plan> = Vec::with_capacity(images.len());
        for (line, img) in images {
            match assets::resolve_image_src(&root, &index, &img.src) {
                Some(rel) => plan.push(Plan::Hit { line, img, rel }),
                None => plan.push(Plan::Miss { line, alt: img.alt }),
            }
        }

        let font_size = self.font_size_px.max(1) as i64;
        let line_h = self.line_height_px.max(1) as i64;
        let mut next_ids = Vec::with_capacity(plan.len());
        let mut blob_id = self.next_image_blob;
        let mut gfx_id = self.next_image_gfx;
        let mut used_blobs: std::collections::HashSet<rusera_present::BlobId> =
            std::collections::HashSet::new();

        // 阶段二：解码/挂 quad / 回落文本，统一走可变状态。
        for entry in plan {
            let (line, img, rel) = match entry {
                Plan::Hit { line, img, rel } => (line, img, rel),
                Plan::Miss { line, alt } => {
                    self.img_missed += 1;
                    self.append_alt_text(line, &alt);
                    continue;
                }
            };
            let Ok((file_len, mtime_ns)) = image_file_stamp(&rel) else {
                self.img_missed += 1;
                self.append_alt_text(line, &img.alt);
                continue;
            };
            let cached = self.image_cache.get(&img.src).copied();
            let decoded = match cached {
                Some(e) if e.file_len == file_len && e.mtime_ns == mtime_ns => {
                    used_blobs.insert(e.blob);
                    (e.blob, e.width, e.height)
                }
                stale => {
                    if let Some(old) = stale {
                        if !used_blobs.contains(&old.blob) {
                            self.image_cache.remove(&img.src);
                            self.gfx.remove(old.blob);
                        }
                    }
                    let Ok(bytes) = std::fs::read(&rel) else {
                        self.img_missed += 1;
                        self.append_alt_text(line, &img.alt);
                        continue;
                    };
                    let Ok(decoded) = assets::decode_image(&bytes) else {
                        self.img_missed += 1;
                        self.append_alt_text(line, &img.alt);
                        continue;
                    };
                    if self.image_cache.len() >= IMAGE_CACHE_CAP {
                        let victim = self
                            .image_cache
                            .iter()
                            .filter(|(_, e)| !used_blobs.contains(&e.blob))
                            .map(|(k, _)| k.clone())
                            .min();
                        if let Some(key) = victim {
                            if let Some(old) = self.image_cache.remove(&key) {
                                self.gfx.remove(old.blob);
                            }
                        }
                    }
                    let bid = blob_id;
                    blob_id += 1;
                    self.gfx.insert(bid, decoded.rgba8);
                    self.image_cache.insert(
                        img.src.clone(),
                        ImageCacheEntry {
                            blob: bid,
                            width: decoded.width,
                            height: decoded.height,
                            file_len,
                            mtime_ns,
                        },
                    );
                    used_blobs.insert(bid);
                    (bid, decoded.width, decoded.height)
                }
            };
            let (blob, decoded_w, decoded_h) = decoded;
            if decoded_w == 0 || decoded_h == 0 {
                self.img_missed += 1;
                self.append_alt_text(line, &img.alt);
                continue;
            }

            let Some((phys_w, phys_h, dy)) =
                html_image_geometry(decoded_w, decoded_h, &img, font_size, line_h, line as i64)
            else {
                self.img_missed += 1;
                self.append_alt_text(line, &img.alt);
                continue;
            };
            let buf = GfxBufferRef {
                id: gfx_id,
                w: decoded_w,
                h: decoded_h,
                fmt: rusera_present::gfx_format::RGBA8,
                blob: Some(blob),
                generation: 1,
                x: img.x,
                y: dy,
                z: line as i16,
                kind: rusera_present::GfxComponentKind::ImageLayer,
                parent_line: Some(line),
                visible: true,
                alpha: 255,
                dw: phys_w,
                dh: phys_h,
                src_rect: [0, 0, 0, 0],
                clip: [0, 0, 0, 0],
                blend: 0,
            };
            let _ = self.display.put_gfx(buf);
            next_ids.push(gfx_id);
            gfx_id += 1;
        }
        self.inline_gfx_ids = next_ids;
        self.next_image_blob = blob_id;
        self.next_image_gfx = gfx_id;
        if self.probe_enabled {
            let gfx = &self.display.snapshot().gfx;
            let cache: Vec<String> = self
                .image_cache
                .iter()
                .map(|(src, e)| format!("{src}={}x{}", e.width, e.height))
                .collect();
            let detail: Vec<String> = gfx
                .iter()
                .map(|g| {
                    format!(
                        "id={} line={:?} xy={},{} dw={},dh={} blob={}",
                        g.id,
                        g.parent_line,
                        g.x,
                        g.y,
                        g.dw,
                        g.dh,
                        g.blob.is_some()
                    )
                })
                .collect();
            println!(
                "[desk-probe] html-img records={} gfx={} miss={} cache=[{}] quad=[{}]",
                records,
                gfx.len(),
                self.img_missed,
                cache.join(" | "),
                detail.join(" | ")
            );
        }
    }

    /// 缺图回落：把重建的 `<img …>` AltText 追加到所属行正文（C# `ConsoleImagePart.cs:60-65`）。
    fn append_alt_text(&mut self, line: u32, alt: &str) {
        if alt.is_empty() {
            return;
        }
        let idx = line as usize;
        // 借用更新：直接在 DisplayState 的行槽上追加 AltText，不再 clone 整行再 replace。
        let _ = self.display.edit_line(idx, |slot| slot.push_str(alt));
    }

    /// 缺图（解析/解码失败）计数（诊断观测）。
    pub fn img_miss_count(&self) -> u32 {
        self.img_missed
    }

    /// 音频通道状态机只读访问（观测 / 测试）。
    pub fn audio_bank(&self) -> &AudioChannelBank {
        &self.audio_bank
    }

    /// 当前滚动控制器快照（测试 / 窗口读）。
    pub fn scroll_state(&self) -> ScrollState {
        self.scroll.snapshot()
    }

    /// 指针移动 / 触摸点按 → 合成当前帧按钮几何 → 命中测试 → 置 `pressed` 高亮并回写
    /// `DisplayState`。
    ///
    /// 点击的 `WaitValue::Click(id)` 回传由 `Route::Native` 经 `WaitMachine` 完成
    /// （见 [`Self::pump_inputs_at`]）；本方法只负责悬停/按下视觉态，不直接提交点击。
    pub fn update_pointer_hover(&mut self, x: i32, y: i32) {
        let snapshot = self.display.snapshot();
        let frame = self.hover_composer.compose(snapshot);
        let areas = button_hit_areas(
            &snapshot.console,
            &frame.lines,
            self.hover_composer.config(),
            self.hover_composer.glyph_metrics().map(|m| m.as_ref()),
        );
        let hit = rusera_present::hit_test_button(&areas, x, y).map(|a| a.button_index);
        if self.probe_enabled {
            eprintln!(
                "[desk-probe] hover x={x} y={y} buttons={} areas={:?} hit={hit:?} btns={:?} lines={}",
                self.buttons.len(),
                areas.iter().take(4).collect::<Vec<_>>(),
                self.buttons
                    .iter()
                    .take(3)
                    .map(|b| (b.line, b.start_col, b.end_col))
                    .collect::<Vec<_>>(),
                snapshot.console.lines.len()
            );
        }
        let mut changed = false;
        for (i, btn) in self.buttons.iter_mut().enumerate() {
            let pressed = hit == Some(i);
            if btn.pressed != pressed {
                btn.pressed = pressed;
                changed = true;
            }
        }
        if changed {
            let _ = self.display.set_buttons(self.buttons.clone());
        }
    }

    /// 指针位置 `(x, y)` 命中的按钮值（按当前显示快照 + hover 合成器几何算）。
    ///
    /// 命中判定与 [`Self::update_pointer_hover`] 同源（同一合成器/度量），
    /// 保证「看到的高亮」与「点中的按钮」是同一个矩形。
    pub fn hit_button_value(&mut self, x: i32, y: i32) -> Option<rusera_present::ButtonValue> {
        let snapshot = self.display.snapshot();
        let frame = self.hover_composer.compose(snapshot);
        let areas = button_hit_areas(
            &snapshot.console,
            &frame.lines,
            self.hover_composer.config(),
            self.hover_composer.glyph_metrics().map(|m| m.as_ref()),
        );
        let idx = rusera_present::hit_test_button(&areas, x, y).map(|a| a.button_index)?;
        self.buttons.get(idx).map(|b| b.value.clone())
    }

    /// 鼠标左键按下（或触摸开始）落在按钮上时，折算成本次输入事件。
    ///
    /// C# `EmueraConsole`：按钮点按 = 用按钮值结束当前输入等待（数值等待取 Int，
    /// 文本等待取标签/字符串值；开屏菜单取 Int 编号）。其余事件返回 `None`，
    /// 交回原有翻译路径。
    pub(crate) fn click_to_input(
        &mut self,
        ev: &QueueInput,
        opening_menu: bool,
    ) -> Option<rusera_vm_session::InputEvent> {
        let pressed = match ev {
            QueueInput::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
            } => true,
            QueueInput::Touch {
                phase: rusera_vm_input::TouchPhase::Started,
                ..
            } => true,
            _ => false,
        };
        if !pressed {
            return None;
        }
        let (x, y) = self.pointer;
        let value = self.hit_button_value(x, y)?;
        match value {
            rusera_present::ButtonValue::Int(n) => {
                if opening_menu {
                    Some(rusera_vm_session::InputEvent::Choice(n))
                } else {
                    Some(rusera_vm_session::InputEvent::Line(n.to_string()))
                }
            }
            rusera_present::ButtonValue::Str(s) => Some(rusera_vm_session::InputEvent::Line(s)),
        }
    }

    /// 取走累积事件（最多保留 `EVENT_RING_CAP` 条；超出丢最旧）。
    pub fn take_events(&mut self) -> Vec<SessionEvent> {
        self.events.drain(..).collect()
    }

    /// 自最近一次装载以来被 `sync` 摄入的归一控制台块（原样保留 `seq` / 换行 / UTF-16
    /// 单元）。`sync` 仍把这些块喂给显示状态；这里只读回放给对拍/调试，不改变会话演进。
    pub fn console_chunks(&self) -> &[ConsoleChunkView] {
        &self.console_chunks
    }

    /// 当前内核调用栈深度（`KernelExec::call_depth`；仅供对拍/诊断读取）。
    pub fn call_depth(&self) -> Option<usize> {
        self.loaded.as_ref().map(|l| l.backend.call_depth())
    }

    /// 顶层调用已返回时的整数值（未返回或非整数返回为 `None`；对拍/诊断读取）。
    pub fn finished_value(&self) -> Option<i64> {
        self.loaded
            .as_ref()
            .and_then(|l| l.backend.finished_value())
    }

    /// 图形像素存储（只读；合成器经 `GfxBlobSource` 解析 `blob` 句柄）。
    pub fn gfx_blobs(&self) -> &GfxBlobStore {
        &self.gfx
    }

    /// 图形像素存储（可写；宿主资源/测试侧登记 RGBA8 blob）。
    pub fn gfx_blobs_mut(&mut self) -> &mut GfxBlobStore {
        &mut self.gfx
    }

    /// 替换音频 sink（默认空设备降级；传入记录型 sink 观测命令序列）。
    pub fn set_audio_sink(&mut self, sink: Box<dyn AudioSink>) {
        self.audio = AudioConsumer::new(sink);
    }

    /// 注入/卸下声音资源定位器（title DEMO 与内核 Play 命令的相对路径解析）。
    pub fn set_sound_resolver(&mut self, resolver: Option<Box<dyn SoundResolver>>) {
        self.sound_resolver = resolver;
    }

    /// 注入设备写入后端（title DEMO / PLAY 命令成功后转发）。
    pub fn set_audio_output(&mut self, output: Option<Box<dyn AudioOutput>>) {
        self.audio_output = output;
    }

    /// 最近的真实音频设备诊断（位置来自输出回调实际消费的样本）。
    pub fn audio_output_diagnostics(&self) -> crate::audio::AudioOutputDiagnostics {
        self.audio_output.as_ref().map(|o| o.diagnostics()).unwrap_or_default()
    }

    /// 近期设备命令/解码失败摘要（成功不写；用于实机验收）。
    pub fn audio_output_errors(&self) -> Vec<String> {
        self.audio_output_errors.iter().cloned().collect()
    }

    /// 当前声音资源定位器（观测用）。
    pub fn sound_resolver(&self) -> Option<&dyn SoundResolver> {
        self.sound_resolver.as_deref()
    }

    /// 按 cue 表播放 title DEMO（SoundResolver → AudioChannelBank → AudioConsumer）。
    /// 未注入 resolver 时逐条返回 Err；单条缺文件不中断其余 cue。
    pub fn play_title_demo(&mut self, cues: &[TitleDemoCue]) -> Vec<Result<SoundResource, String>> {
        let Some(resolver) = self.sound_resolver.as_ref() else {
            return cues
                .iter()
                .map(|c| Err(format!("no sound resolver for {}", c.rel)))
                .collect();
        };
        let loaded: Vec<Result<SoundResource, String>> =
            cues.iter().map(|c| resolver.load(&c.rel)).collect();
        let mut out = Vec::with_capacity(cues.len());
        for (cue, loaded) in cues.iter().zip(loaded) {
            match loaded {
                Ok(resource) => {
                    let path = resource.path.to_string_lossy().into_owned();
                    self.audio_bank.play(
                        cue.channel,
                        Some(path.clone()),
                        cue.loop_play,
                        cue.volume,
                    );
                    let cmd = AudioCmd {
                        channel: cue.channel,
                        command: AudioCommand::Play {
                            file: ErbStr::from_str(&path),
                            repeat: if cue.loop_play { -1 } else { 0 },
                        },
                    };
                    self.audio.apply(&cmd);
                    if let Some(output) = self.audio_output.as_mut() {
                        let request = PlaybackRequest {
                            channel: cue.channel,
                            path: resource.path.clone(),
                            loop_play: cue.loop_play,
                            volume: cue.volume,
                            sample_rate: 0,
                            channels: 0,
                            pcm: None,
                        };
                        let _ = output.play(&request);
                    }
                    out.push(Ok(resource));
                }
                Err(e) => out.push(Err(e)),
            }
        }
        out
    }

    /// 最近一批宿主音频命令（观测环）。
    pub fn audio_commands(&self) -> &[AudioCmd] {
        &self.audio_commands
    }

    /// 可变宿主端口（测试/调试 seam；观测音频命令、注入端口状态用）。
    pub fn host_mut(&mut self) -> Option<&mut rusera_vm_host::HostBundle> {
        self.loaded.as_mut().map(|l| l.backend.host_mut())
    }

    /// 回标题壳层入口（内核触发源接入前的生产预置；WindowPump/CLI/app 可直接调）。
    ///
    /// 先驱动 session 执行 [`Session::goto_title`]（内部清 console、经注入的
    /// [`DesktopGotoTitleHooks`] 写清场总线、复位变量并置 Title 态），再在壳层 `&mut self`
    /// 上下文消费总线：经同一 [`rusera_vm_host::HostBundle`] 按序执行 host 清场兜底，
    /// 并清空 desktop 侧显示投影（像素 blob/控制台块/按钮/行缓冲/显示累积）。
    pub fn goto_title(&mut self) -> Result<(), SessionError> {
        {
            let Some(loaded) = self.loaded.as_mut() else {
                return Ok(());
            };
            loaded
                .backend
                .goto_title()
                .map_err(|e| map_vm_error(e, None))?;
        }
        let flags = self.title_clear.take();
        if let Some(host) = self.host_mut() {
            if flags.clear_display {
                host.goto_title_clear_display();
            }
            if flags.unload_graphic_list {
                host.goto_title_unload_graphic_list();
            }
            if flags.set_redraw_normal {
                host.goto_title_set_redraw_normal();
            }
            if flags.reset_style {
                host.goto_title_reset_style();
            }
        }
        // 所有 desktop 派生投影在此统一失效；下一 tick 从新 Title 屏重建。
        self.reset_desktop_projection();
        Ok(())
    }

    /// 统一复位 desktop 侧派生投影与交互缓存，避免装载/回标题两处字段清单漂移。
    fn reset_desktop_projection(&mut self) {
        self.display = DisplayState::new();
        self.gfx.clear();
        self.image_cache.clear();
        self.sprite_index = None;
        self.inline_gfx_ids.clear();
        self.console_chunks.clear();
        self.buttons.clear();
        self.line_buf.clear();
        self.queue = InputQueue::new(64);
        self.aborted = false;
        self.last_wait = WaitState::Idle;
        self.scroll = ScrollController::new();
        self.sync_scroll_viewport();
        self.host_frame_consumer = crate::host_console_bridge::HostConsoleFrameConsumer::new();
    }

    fn sync_scroll_viewport(&mut self) {
        let (_, h) = self.canvas_size;
        let line_height = self.line_height_px.max(1);
        self.scroll.set_pixel_line_height(line_height as f64);
        let viewport_lines =
            (h as usize).saturating_sub(SCROLL_VIEWPORT_GUTTER_PX) / line_height as usize;
        self.scroll
            .set_viewport(viewport_lines.max(1), line_height, h);
    }

    /// 会话级 PrintCharaData 面板投影（HostConsole 内嵌 CharaDisplayStore → present 模型）。
    pub fn chara_panels(&self) -> Vec<rusera_present::CharaPanelData> {
        let Some(loaded) = self.loaded.as_ref() else {
            return Vec::new();
        };
        crate::chara_view::panels_from_console(loaded.backend.host().console())
    }

    /// 投影并渲染为 present 文本行（headless/script 模式可直接上屏；wgpu 绘制留 presenter lane）。
    pub fn render_chara_panel_lines(&self) -> Vec<rusera_present::TextLine> {
        let Some(loaded) = self.loaded.as_ref() else {
            return Vec::new();
        };
        crate::chara_view::render_panels_from_console(loaded.backend.host().console())
    }

    /// Console C3 帧门一次性发布（泵循环帧末调用；返回是否抓到脏帧）。
    pub fn console_frame_flush(&mut self) -> Option<bool> {
        let loaded = self.loaded.as_mut()?;
        Some(
            loaded
                .backend
                .host_mut()
                .console_mut()
                .publish_frame_gated()
                .frame_published,
        )
    }

    /// 关闸 holdFrame（一屏一帧；闸关期间写侧只记脏，不抓帧）。
    pub fn console_hold_frame(&mut self) {
        if let Some(loaded) = self.loaded.as_mut() {
            loaded.backend.host_mut().console_mut().hold_frame();
        }
    }

    /// 登记/替换一条图形缓冲到显示状态（像素在 [`Self::gfx_blobs_mut`]）。
    pub fn put_gfx(&mut self, buf: rusera_present::GfxBufferRef) {
        self.display.put_gfx(buf);
    }

    // ------------------------------------------------------------------
    // 内部：控制台增量 / 会话事件 / 等待态 → 显示模型 + 宿主事件
    // ------------------------------------------------------------------

    /// 拉取内核控制台增量与会话事件、更新显示模型；返回本次新产生的宿主事件数。
    fn sync(&mut self, now_ms: u64) -> usize {
        let Some(loaded) = self.loaded.as_mut() else {
            return 0;
        };
        self.display.set_now(now_ms);
        let gen_before = self.display.snapshot().generation;
        let mut produced = 0usize;

        // take_console_delta 会推进 session 游标；先取读前游标，用 seq_base > since 判定
        // exec 保留窗口是否已把旧起点淘汰（内核返回新的全屏窗口，而非连续增量）。
        let since = loaded.backend.console_cursor();
        let delta = loaded.backend.take_console_delta();
        if delta.seq_base > since {
            // 旧显示态含已不可回溯的前缀：丢旧投影，用本次返回的窗口块当新全屏基线重建。
            // 并清空宿主按键缓存，下一拍 bridge_host_frame 会按 sink 重新投影按钮。
            self.display.clear_console();
            self.console_chunks.clear();
            self.buttons.clear();
            self.inline_gfx_ids.clear();
        }
        for chunk in &delta.chunks {
            push_console_chunk_ring(
                &mut self.console_chunks,
                ConsoleChunkView {
                    seq: chunk.seq,
                    newline: chunk.kind == PrintKind::Newline,
                    units: match chunk.kind {
                        PrintKind::Text => chunk.text.units().to_vec(),
                        PrintKind::Newline => Vec::new(),
                    },
                    fore: crate::display::pack_rgb(chunk.fore),
                    back: crate::display::pack_rgb(chunk.back),
                    alignment: chunk.alignment,
                },
            );
            record(
                &mut self.events,
                SessionEvent::ConsoleUpdated { seq: chunk.seq },
            );
            produced += 1;
            self.console_seq = self.console_seq.max(chunk.seq.saturating_add(1));
            // 生产、FFI/golden 回放与样式测试统一写同一个 DisplayState 累加器。
            crate::display::apply_console_chunk(&mut self.display, chunk);
        }

        // 默认色（整行/控制台背景）取最近一次内核快照；`UNSET` 由合成器配置兜底。
        let def_fore = loaded
            .backend
            .console_fore()
            .map(|(r, g, b)| color::from_rgb(r, g, b));
        let def_back = loaded
            .backend
            .console_back()
            .map(|(r, g, b)| color::from_rgb(r, g, b));
        let _ = self.display.set_default_colors(
            def_fore.unwrap_or(color::UNSET),
            def_back.unwrap_or(color::UNSET),
        );

        // 输入请求详情：由等待规格映射形态/类型；行编辑缓冲即时投影为默认文本/数值。
        let input_request = loaded
            .backend
            .wait_spec()
            .and_then(|spec| input_request_for(spec, &self.line_buf));
        let requested_kind = input_request
            .as_ref()
            .map(|request| InputKind::from(request.kind))
            .unwrap_or(InputKind::Generic);
        let _ = self.display.set_input(input_request);

        // 滚动状态：会话滚轮控制器持有用户上滚/回底跟随；总行数按快照时刻投影。
        let total_lines = self.display.snapshot().console.lines.len() as u32;
        self.scroll.observe_total(total_lines);
        self.scroll.on_new_content();
        let _ = self.display.set_scroll(self.scroll.snapshot());

        // 按钮：宿主装配的行列按钮投影进 DisplayState（空集与默认相等，不涨代次）。
        // 光标不在此用宿主缓存覆盖：DisplayState 随控制台换行/文本维护真实光标；
        // 内核光标投影（ConsoleChunk 携带 cursor）待内核接线，宿主显式 set_cursor 仍即时生效。
        // sync 每 tick 兜底同步；按钮仅在 set_console_buttons / 悬停高亮时变化，先借用比较，
        // 未变则跳过含 String 按钮的 clone（DisplayState::set_buttons 内部亦按相等去重）。
        if self.display.snapshot().console.buttons != self.buttons {
            let _ = self.display.set_buttons(self.buttons.clone());
        }

        // 音频命令搬运：先更新可观察 bank，再把真实控制交设备后端。
        let audio = loaded.backend.take_audio_commands();
        for cmd in &audio {
            self.audio.apply(cmd);
            self.audio_bank.apply(cmd);
            let mut resolved_play = None;
            // Play 命令的相对资源名经 resolver 补全为绝对路径回填通道状态。
            if let AudioCommand::Play { file, .. } = &cmd.command {
                if let Some(resolver) = self.sound_resolver.as_ref() {
                    if let Some(path) = resolver.locate(&file.to_string()) {
                        if let Some(slot) = self.audio_bank.get_mut(cmd.channel) {
                            slot.resource = Some(path.to_string_lossy().into_owned());
                        }
                        resolved_play = Some(path);
                    }
                }
            }
            let volume = self.audio_bank.get(cmd.channel).map(|s| s.volume).unwrap_or(100);
            if resolved_play.is_none() && matches!(&cmd.command, AudioCommand::Play { .. }) {
                if self.audio_output_errors.len() >= 64 { self.audio_output_errors.pop_front(); }
                self.audio_output_errors.push_back(format!("{:?}: PLAY resource unresolved", cmd.channel));
            }
            if let Some(output) = self.audio_output.as_mut() {
                if let Err(err) = crate::audio_device::forward_kernel_audio_command(
                    output.as_mut(), cmd, resolved_play.as_deref(), volume,
                ) {
                    if self.audio_output_errors.len() >= 64 {
                        self.audio_output_errors.pop_front();
                    }
                    self.audio_output_errors.push_back(format!("{:?}: {err}", cmd.channel));
                }
            }
        }
        self.audio_commands.extend(audio);
        if self.audio_commands.len() > AUDIO_RING_CAP {
            let drain = self.audio_commands.len() - AUDIO_RING_CAP;
            self.audio_commands.drain(..drain);
        }

        let session_events = loaded.backend.take_events();
        let mut consumed_any = false;
        for ev in &session_events {
            match ev {
                VmSessionEvent::Aborted => {
                    self.aborted = true;
                }
                VmSessionEvent::InputConsumed(_) => {
                    consumed_any = true;
                }
                _ => {}
            }
        }

        let state = loaded.backend.state();
        let waiting = loaded.backend.waiting();
        let finished_value = loaded.backend.finished_value();
        let fault_text = loaded.backend.fault().map(|e| e.to_string());
        let wait = wait_state_of(state, waiting, self.aborted);
        let _ = self.display.set_wait_state(wait);

        if self.display.snapshot().generation > gen_before {
            let generation = self.display.snapshot().generation;
            record(
                &mut self.events,
                SessionEvent::Present {
                    generation,
                    urgent: matches!(wait, WaitState::Returned | WaitState::AwaitingInput),
                },
            );
            produced += 1;
        }

        let new_wait = wait != self.last_wait || consumed_any;
        self.last_wait = wait;
        if new_wait {
            match wait {
                WaitState::Returned => {
                    record(
                        &mut self.events,
                        SessionEvent::ScriptFinished {
                            has_value: finished_value.is_some(),
                            int: finished_value.unwrap_or(0),
                        },
                    );
                    produced += 1;
                }
                WaitState::AwaitingInput => {
                    record(
                        &mut self.events,
                        SessionEvent::InputRequested {
                            kind: requested_kind,
                        },
                    );
                    produced += 1;
                }
                WaitState::AwaitingTime { until_ms } => {
                    record(&mut self.events, SessionEvent::AwaitingTime { until_ms });
                    produced += 1;
                }
                WaitState::Idle => {
                    if state == SessionState::Fault {
                        record(
                            &mut self.events,
                            SessionEvent::Log {
                                message: format!("fault: {}", fault_text.unwrap_or_default()),
                            },
                        );
                        produced += 1;
                    } else if state == SessionState::Finished && self.aborted {
                        record(
                            &mut self.events,
                            SessionEvent::Log {
                                message: "aborted".into(),
                            },
                        );
                        produced += 1;
                    }
                }
                WaitState::Running => {}
                // 会话只产生 Running/Returned/AwaitingInput/AwaitingTime；其余等待形态
                // （AnyKey/Text/Number/Button）尚未接入 rusera-vm-session，按无事件处理。
                _ => {}
            }
        }

        self.console_seq = loaded.backend.console_seq();
        produced
    }

    /// 行编辑后立即刷新 DisplayState 的输入投影；不等待下一次 tick。
    fn refresh_input_projection(&mut self) -> bool {
        let Some(loaded) = self.loaded.as_ref() else {
            return false;
        };
        let request = loaded
            .backend
            .wait_spec()
            .and_then(|spec| input_request_for(spec, &self.line_buf));
        self.display.set_input(request)
    }

    fn terminal(&self) -> Option<Terminal> {
        let loaded = self.loaded.as_ref()?;
        match loaded.backend.state() {
            SessionState::Finished => {
                if self.aborted {
                    Some(Terminal::Aborted)
                } else {
                    Some(Terminal::Returned {
                        int: loaded.backend.finished_value(),
                    })
                }
            }
            SessionState::WaitInput => match loaded.backend.waiting() {
                Some(WaitKind::Input) | Some(WaitKind::OpeningMenu) => {
                    Some(Terminal::AwaitingInput)
                }
                Some(WaitKind::Time { .. }) => Some(Terminal::AwaitingTime),
                None => None,
            },
            _ => None,
        }
    }

    fn summary(&self, events_delta: usize) -> PumpStep {
        let loaded = self.loaded.as_ref();
        PumpStep {
            terminal: self.terminal(),
            console_seq: loaded.map(|l| l.backend.console_seq()).unwrap_or(0),
            executed_total: loaded.map(|l| l.backend.total_executed()).unwrap_or(0),
            events_delta,
        }
    }
}

/// ERBC 生产装载走 `RuntimeBoot::open(erbc.parent())`，其内部固定读取目录下标准三件套
/// `program.erbc/program.meta/program.stmt.idx`。显式传入其它文件名或其它目录的
/// meta/stmt_idx 若不拦截就会被静默忽略；这里先做词法 SDK 布局校验并明确拒绝。
fn validate_explicit_erbc_paths(erbc: &Path, meta: &Path, stmt_idx: &Path) -> Result<(), String> {
    let dir = erbc.parent().unwrap_or_else(|| Path::new("."));
    let expected = [
        ("erbc", erbc, dir.join("program.erbc")),
        ("meta", meta, dir.join("program.meta")),
        ("stmt_idx", stmt_idx, dir.join("program.stmt.idx")),
    ];
    for (label, given, canonical) in expected {
        let given_abs = std::fs::canonicalize(given).map_err(|e| {
            format!(
                "load: cannot resolve explicit {label} path {}: {e}",
                given.display()
            )
        })?;
        let canonical_abs = std::fs::canonicalize(&canonical).map_err(|_| {
            format!(
                "load: explicit {label} path {} differs from RuntimeBoot layout {}; only standard SDK filenames in the erbc directory are supported (explicit custom paths are not silently ignored)",
                given.display(), canonical.display()
            )
        })?;
        if given_abs != canonical_abs {
            return Err(format!(
                "load: explicit {label} path {} is ignored by RuntimeBoot; expected {}",
                given.display(),
                canonical.display()
            ));
        }
    }
    Ok(())
}

impl NativeSession {
    /// 帧边界宿主桥：把 host sink 的增量落进 `DisplayState`，再刷新按钮命中表。
    ///
    /// 顺序不可换：按钮命中盒的行号/列号由已发布行段回查，drain 之后按钮坐标才与
    /// 同帧可见行一致。泵的每一拍（含首帧 `pump_begin`）都必须过一次，否则窗口在
    /// 用户事件到达前拿不到命中表（`buttons=0`，标题屏点不动）。
    fn bridge_host_frame(&mut self) {
        let (buttons, image_list) = match self.loaded.as_mut() {
            Some(loaded) => {
                let host = loaded.backend.host_mut();
                let _report = self
                    .host_frame_consumer
                    .drain(host.console_mut(), &mut self.display);
                // HTML_PRINT 的 `<button>` / 选项按钮由宿主 sink 持有：桥进会话按钮表后
                // DisplayState 才拿得到像素命中区（点击 → value 的唯一上行链路）。
                let buttons = crate::host_console_bridge::host_buttons_to_present(
                    host.console(),
                    &self.display,
                );
                // HTML `<img>` 记录先在宿主借用期内回查行表。
                let image_list = crate::host_console_bridge::html_images_to_display(
                    host.console(),
                    &self.display,
                );
                (buttons, image_list)
            }
            None => return,
        };
        let mut buttons = buttons;
        preserve_button_interaction(&self.buttons, &mut buttons);
        if buttons != self.buttons {
            self.buttons = buttons;
            let _ = self.display.set_buttons(self.buttons.clone());
        }
        // 落 self 借用期：`<img>` 记录投影成 gfx quad（行级挂接，随行走）。
        self.sync_html_images(image_list);
    }
}

/// host sink 每帧只重述按钮定义；指针悬停/焦点是会话交互态。按稳定身份把旧
/// `pressed`/`focused` 叠回新表，避免刷新帧把高亮重置成 false。
fn preserve_button_interaction(previous: &[ConsoleButton], fresh: &mut [ConsoleButton]) {
    for button in fresh {
        if let Some(old) = previous.iter().find(|old| {
            old.line == button.line
                && old.start_col == button.start_col
                && old.end_col == button.end_col
                && old.value == button.value
                && old.label == button.label
        }) {
            button.pressed = old.pressed;
            button.focused = old.focused;
        }
    }
}

impl PumpSession for NativeSession {
    fn pump_entry_name(&self) -> Option<String> {
        self.entry_name().map(|s| s.to_string())
    }

    fn pump_begin(
        &mut self,
        _entry: &str,
        _budget: u64,
        now_ms: u64,
    ) -> Result<PumpStep, SessionError> {
        if self.loaded.is_none() {
            return Err(SessionError::NotOpen(
                "pump: not open (load an artifact first)".into(),
            ));
        }
        let produced = self.sync(now_ms);
        // 首帧（装载后进入等待的第一拍）同样要过帧边界桥：否则窗口泵在用户事件到达前
        // 一直拿不到按钮命中表（实测 hover `buttons=0`），标题屏看似可见却点不动。
        if self.begin_bridge {
            self.bridge_host_frame();
        }
        Ok(self.summary(produced))
    }

    fn pump_step(&mut self, _budget: u64, now_ms: u64) -> Result<PumpStep, SessionError> {
        if self.loaded.is_none() {
            return Err(SessionError::NotOpen(
                "pump: not open (load an artifact first)".into(),
            ));
        }
        if matches!(
            self.terminal(),
            Some(Terminal::Returned { .. } | Terminal::Aborted)
        ) {
            // 顶层调用已结束（返回/中止）：不再 tick，原样回报（幂等）。
            // 等待输入/时间不是终局：仍须 tick，才能消费宿主提交的输入或推进定时器
            // （`--live` 窗口保持在 `AwaitingInput`，输入入队后靠下一拍 tick 续跑）。
            return Ok(self.summary(0));
        }
        let res = self
            .loaded
            .as_mut()
            .expect("loaded checked above")
            .backend
            .tick(now_ms);
        match res {
            Ok(_) => {
                let produced = self.sync(now_ms);
                self.bridge_host_frame();
                Ok(self.summary(produced))
            }
            Err(e) => {
                let oom = self.loaded.as_ref().and_then(|l| l.backend.oom_report());
                self.sync(now_ms);
                Err(map_vm_error(e, oom))
            }
        }
    }

    fn pump_generation(&self) -> u64 {
        self.generation()
    }

    fn pump_snapshot(&self) -> DisplaySnapshot {
        // CharaPanel 改由 composer 专属右栏分区布局（pump_chara_panels →
        // ConsoleFrameComposer::set_chara_panels），不再追加进控制台尾行。
        self.snapshot()
    }

    fn pump_snapshot_cow(&self) -> std::borrow::Cow<'_, DisplaySnapshot> {
        // 生产热路径零整屏克隆：直接借用 DisplayState 内部唯一的 DisplaySnapshot。
        std::borrow::Cow::Borrowed(self.display.snapshot())
    }

    fn pump_chara_panels(&self) -> Vec<rusera_present::CharaPanelData> {
        self.chara_panels()
    }

    fn pump_mark_presented(&mut self, generation: u64) {
        self.mark_presented(generation);
    }

    fn pump_gfx_source(&self) -> Option<&dyn rusera_present::GfxBlobSource> {
        Some(&self.gfx)
    }

    fn pump_gfx_store(&self) -> Option<&GfxBlobStore> {
        Some(&self.gfx)
    }

    fn pump_gfx_store_mut(&mut self) -> Option<&mut GfxBlobStore> {
        Some(&mut self.gfx)
    }

    fn pump_drain_events(&mut self) -> Vec<SessionEvent> {
        self.take_events()
    }

    fn pump_set_canvas_size(&mut self, width: u32, height: u32) {
        self.set_canvas_size(width, height);
    }

    fn pump_console_seq(&self) -> u64 {
        self.console_seq()
    }

    fn pump_queue_len(&self) -> usize {
        self.queue_len()
    }

    fn pump_enqueue_input(&mut self, event: rusera_vm_input::InputEvent) {
        let _ = self.enqueue_input(event);
    }

    fn pump_flush_inputs(&mut self) -> usize {
        self.pump_inputs()
    }

    fn pump_flush_inputs_at(&mut self, now_ms: u64) -> usize {
        self.pump_inputs_at(now_ms)
    }

    fn pump_submit_input(&mut self, input: &SessionInput) -> Result<bool, SessionError> {
        if self.loaded.is_none() {
            return Err(SessionError::NotOpen(
                "pump_submit_input: not open (load an artifact first)".into(),
            ));
        }
        self.submit_input(input.clone());
        Ok(true)
    }

    fn pump_goto_title(&mut self) -> Result<bool, SessionError> {
        if self.loaded.is_none() {
            return Err(SessionError::NotOpen(
                "pump_goto_title: not open (load an artifact first)".into(),
            ));
        }
        // 壳层入口：驱动 Session::goto_title → 消费清场总线 → host/desktop 投影清场。
        self.goto_title()?;
        Ok(true)
    }

    fn pump_wake(&self) -> Wake {
        let Some(l) = self.loaded.as_ref() else {
            return Wake::Input;
        };
        if self.aborted {
            return Wake::Input;
        }
        match (l.backend.state(), l.backend.waiting()) {
            (SessionState::WaitInput, Some(WaitKind::Input))
            | (SessionState::WaitInput, Some(WaitKind::OpeningMenu)) => Wake::Input,
            (SessionState::WaitInput, Some(WaitKind::Time { until_ms })) => Wake::At(until_ms),
            (SessionState::Finished, _)
            | (SessionState::Fault, _)
            | (SessionState::WaitInput, None) => Wake::Input,
            _ => Wake::Now,
        }
    }
}

impl DisplaySource for NativeSession {
    fn generation(&self) -> u64 {
        self.display.snapshot().generation
    }

    fn snapshot(&self) -> DisplaySnapshot {
        self.display.snapshot().clone()
    }

    fn now_ms(&self) -> u64 {
        self.display.snapshot().now_ms
    }
}

/// 等待规格 → 输入请求详情（形态/类型/超时）；无规格返回 `None`。
/// 缺口：`WaitSpec` 尚未携带默认值、宏开关、单行模式、脚本行号等字段，对应
/// `InputRequest` 字段保持缺省；需 runtime/exec lane 在规格里补这些字段。
fn wait_spec_label(spec: &WaitSpec) -> &'static str {
    match spec {
        WaitSpec::AnyKey => "any_key",
        WaitSpec::EnterKey { .. } => "enter_key",
        WaitSpec::Text { .. } => "text",
        WaitSpec::Number { .. } => "number",
        WaitSpec::WaitKey => "wait_key",
        WaitSpec::Click { .. } => "click",
        WaitSpec::TimedAnyKey { .. } => "timed_any_key",
        WaitSpec::Void { .. } => "void",
        WaitSpec::TimedWaitKey { .. } => "timed_wait_key",
    }
}

fn input_request_for(spec: &WaitSpec, draft: &str) -> Option<InputRequest> {
    let mut req = InputRequest::default();
    match spec {
        WaitSpec::AnyKey => req.form = InputForm::AnyKey,
        WaitSpec::EnterKey { .. } => req.form = InputForm::EnterKey,
        WaitSpec::Text { timeout_ms, .. } => {
            req.form = InputForm::Value;
            req.kind = PresentInputKind::Str;
            req.default_str = draft.to_string();
            req.has_default = !draft.is_empty();
            // max_len 是长度上限而非「单字符输入」；InputRequest 尚无 max_len 字段，
            // 与 Number 的 min/max 一样保留缺口，one_input 只由真实来源置真。
            req.one_input = false;
            req.time_limit_ms = (*timeout_ms > 0).then_some(*timeout_ms);
        }
        WaitSpec::Number {
            min: _,
            max: _,
            timeout_ms,
        } => {
            req.form = InputForm::Value;
            req.kind = PresentInputKind::Int;
            req.default_str = draft.to_string();
            if let Ok(value) = draft.trim().parse::<i64>() {
                req.default_int = value;
                req.has_default = !draft.trim().is_empty();
            }
            // 取值范围 min/max 不属于 `InputRequest` 默认值；默认值/单行模式/脚本行号
            // 待 runtime/exec lane 在等待规格里补字段后再投影（见缺口说明）。
            req.time_limit_ms = (*timeout_ms > 0).then_some(*timeout_ms);
        }
        WaitSpec::WaitKey => req.form = InputForm::EnterKey,
        // TWAIT EnterKey 形态（提交即走/超时照走）与限时等键。
        WaitSpec::TimedAnyKey { timeout_ms } | WaitSpec::TimedWaitKey { timeout_ms } => {
            req.form = InputForm::EnterKey;
            req.time_limit_ms = (*timeout_ms > 0).then_some(*timeout_ms);
        }
        // TWAIT Void 形态忽略提交，仅超时推进（桌面壳不呈现可提交控件，仅计时）。
        WaitSpec::Void { timeout_ms } => {
            req.form = InputForm::AnyKey;
            req.time_limit_ms = (*timeout_ms > 0).then_some(*timeout_ms);
        }
        WaitSpec::Click { .. } => req.form = InputForm::Button,
    }
    Some(req)
}

fn wait_state_of(state: SessionState, waiting: Option<WaitKind>, aborted: bool) -> WaitState {
    match state {
        SessionState::Finished => {
            if aborted {
                WaitState::Idle
            } else {
                WaitState::Returned
            }
        }
        SessionState::Fault => WaitState::Idle,
        SessionState::WaitInput => match waiting {
            Some(WaitKind::Input) | Some(WaitKind::OpeningMenu) => WaitState::AwaitingInput,
            Some(WaitKind::Time { until_ms }) => WaitState::AwaitingTime { until_ms },
            None => WaitState::Running,
        },
        SessionState::Title => WaitState::Idle,
        SessionState::Initialize | SessionState::Running => WaitState::Running,
    }
}

fn map_vm_error(e: VmSessionError, oom: Option<OomReport>) -> SessionError {
    match e {
        VmSessionError::Adapter(a) => SessionError::Load(format!("load: adapter: {a}")),
        VmSessionError::Call(c) => map_call_error(c, oom),
        VmSessionError::Erb(erb) => map_erb_error(erb, oom),
        VmSessionError::Busy(state) => {
            SessionError::InvalidArg(format!("session busy in state {state:?}"))
        }
    }
}

fn map_call_error(e: CallError, oom: Option<OomReport>) -> SessionError {
    match e {
        CallError::Erb(erb) => map_erb_error(erb, oom),
        CallError::NoSuchFunction(name) => {
            SessionError::Script(format!("script: no such function: {name}"))
        }
        CallError::InCall => SessionError::InvalidArg("call: already in call".into()),
        CallError::NotInCall => SessionError::InvalidArg("call: not in call".into()),
    }
}

fn map_erb_error(erb: ErbError, oom: Option<OomReport>) -> SessionError {
    match &erb {
        ErbError::Aborted => SessionError::Aborted,
        ErbError::Exec { kind, .. } if matches!(kind, ExecErrorKind::OutOfMemory) => match oom {
            Some(r) => SessionError::OutOfMemory(format!(
                "class={} requested={} committed={} limit={}",
                r.class, r.requested, r.committed, r.limit
            )),
            None => SessionError::Script(erb.display_text()),
        },
        _ => SessionError::Script(erb.display_text()),
    }
}

/// 输入事件路由（`pump_inputs_at` 按当前等待相位选择）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InputRoute {
    /// 非等待态：不投递。
    None,
    /// 开屏菜单：数字键 → `Choice(n)`。
    LineOpening,
    /// 文本/数值等待：本地行缓冲 → `Line(buf)` / `Cancel`。
    LineInput,
    /// 原生等待状态机（Click / WaitKey）：事件直喂 `WaitMachine`。
    Native,
}

/// 按内核会话状态 / 等待相位 / 等待规格决定输入路由（纯函数，便于单测）。
///
/// 口径（契约 §2.2 第 1/2 项）：
/// - 开屏菜单 → [`InputRoute::LineOpening`]；
/// - `WaitInput(Input)` 下 `Click` / `WaitKey` → [`InputRoute::Native`]（整相位直喂
///   `WaitMachine`，按钮命中区点击回传 `WaitValue::Click(id)`）；
/// - 其余（含 `AnyKey` / `Text` / `Number` / `None`）→ [`InputRoute::LineInput`]：
///   键盘/IME 走桌面行缓冲（Enter 提交、Backspace 删一个 Unicode 标量、Esc 取消），与标题等待
///   既有集成契约一致；`AnyKey` 的鼠标左键/触摸点按在 [`pump_inputs_at`] 内按事件级
///   分流直喂 `WaitMachine`（见 [`pointer_confirm_for_anykey`]），不改变键盘语义；
/// - 其他状态 → [`InputRoute::None`]。
pub(crate) fn input_route_for(
    state: SessionState,
    waiting: Option<WaitKind>,
    spec: Option<&WaitSpec>,
) -> InputRoute {
    match (state, waiting) {
        (SessionState::WaitInput, Some(WaitKind::OpeningMenu)) => InputRoute::LineOpening,
        (SessionState::WaitInput, Some(WaitKind::Input)) => match spec {
            Some(WaitSpec::Click { .. }) | Some(WaitSpec::WaitKey) => InputRoute::Native,
            _ => InputRoute::LineInput,
        },
        _ => InputRoute::None,
    }
}

/// `AnyKey` 相位下应直喂 `WaitMachine` 的指针确认事件：鼠标左/右键按下、触摸点按。
///
/// 键盘/IME 事件不在此列（走桌面行缓冲）；`Click` 相位整相位走 [`InputRoute::Native`]，
/// 不会进入本判定；`Text`/`Number` 不接受指针确认（返回 `false`，由行翻译丢弃）。
/// 与 `rusera-vm-input::wait::WaitMachine` 的 `AnyKey` 臂同口径（Left/Right 按下、
/// Touch Started；Middle/抬起/移动不确认）。
pub(crate) fn pointer_confirm_for_anykey(event: &QueueInput, spec: Option<&WaitSpec>) -> bool {
    if !matches!(spec, Some(WaitSpec::AnyKey)) {
        return false;
    }
    matches!(
        event,
        QueueInput::MouseInput {
            state: ElementState::Pressed,
            button: MouseButton::Left | MouseButton::Right,
        } | QueueInput::Touch {
            phase: TouchPhase::Started,
            ..
        }
    )
}

/// `rusera-vm-input` 归一事件 → 会话输入事件（桌面输入翻译 seam）。
///
/// - 开屏菜单相位：数字键 / 小键盘数字键 → `Choice(n)`（`Process.cs:2169-2198` 的开屏选择）；
/// - 其他相位：字符进行缓冲，Enter 提交 `Line(buf)`，Backspace 删字符，Esc 清缓冲并 `Cancel`；
/// - 指针/滚轮/尺寸等事件当前不映射（返回 `None`）。
pub fn translate_queue_event(
    event: &QueueInput,
    opening_menu: bool,
    line_buf: &mut String,
) -> Option<SessionInput> {
    match event {
        QueueInput::ImeCommit { text } => {
            if !opening_menu {
                line_buf.push_str(&String::from_utf16_lossy(text));
            }
            None
        }
        QueueInput::Key(k) => {
            if k.state != ElementState::Pressed {
                return None;
            }
            let vk = k.key.code();
            if opening_menu {
                let digit = if (VirtualKey::DIGIT_0.code()..=VirtualKey::DIGIT_9.code())
                    .contains(&vk)
                {
                    Some((vk - VirtualKey::DIGIT_0.code()) as i64)
                } else if (VirtualKey::NUMPAD_0.code()..=VirtualKey::NUMPAD_9.code()).contains(&vk)
                {
                    Some((vk - VirtualKey::NUMPAD_0.code()) as i64)
                } else {
                    None
                };
                return digit.map(SessionInput::Choice);
            }
            if vk == VirtualKey::RETURN.code() {
                let line = std::mem::take(line_buf);
                return Some(SessionInput::Line(line));
            }
            if vk == VirtualKey::BACK.code() {
                line_buf.pop();
                return None;
            }
            if vk == VirtualKey::ESCAPE.code() {
                line_buf.clear();
                return Some(SessionInput::Cancel);
            }
            if !k.text.is_empty() {
                line_buf.push_str(&String::from_utf16_lossy(&k.text));
            }
            None
        }
        _ => None,
    }
}

/// 从 erbc 产物文件路径推导游戏根：erbc 所在目录自身或其父目录带
/// `emuera.config` / `resources/` / `sav/` 任一游戏根标记时采用；否则返回 `None`。
///
/// 不做无条件父级上溯（避免把 erbc 构建输出目录 `erbc-out/erbc.v1` 误当游戏根、
/// 向构建树写 `global.sav`）；显式根（[`NativeSession::set_game_root`] 或装载参数）
/// 永远优先。legacy 旧链共用本推导。
pub(crate) fn derive_game_root(erbc_file: &Path) -> Option<std::path::PathBuf> {
    let dir = erbc_file.parent()?;
    if is_game_root_marker(dir) {
        return Some(dir.to_path_buf());
    }
    if let Some(parent) = dir.parent() {
        if is_game_root_marker(parent) {
            return Some(parent.to_path_buf());
        }
    }
    None
}

fn is_game_root_marker(dir: &Path) -> bool {
    dir.join("emuera.config").is_file()
        || dir.join("resources").is_dir()
        || dir.join("sav").is_dir()
}

/// 装载入口的魔数预读：最多读 4 字节；命中 `ERBC` 时不把 402 MB 容器再读进本层
/// （随后由 `RuntimeBoot::open` 打开镜像）。非 ERBC 则把已读前缀和余下字节拼成完整
/// 扁平镜像交给 `ProgramBuilder::decode`，保持旧行为。短于 4 字节的文件按非 ERBC 处理。
pub(crate) fn read_artifact_head<R: std::io::Read>(
    reader: &mut R,
) -> std::io::Result<(bool, Vec<u8>)> {
    let mut prefix = [0u8; 4];
    let mut n = 0usize;
    while n < prefix.len() {
        match reader.read(&mut prefix[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    if n == prefix.len() && prefix == *b"ERBC" {
        return Ok((true, Vec::new()));
    }
    let mut bytes = Vec::with_capacity(n);
    bytes.extend_from_slice(&prefix[..n]);
    reader.read_to_end(&mut bytes)?;
    Ok((false, bytes))
}

#[cfg(test)]
mod artifact_head_tests {
    use super::read_artifact_head;
    use std::io::{self, Cursor, Read};

    struct CountingReader<R> {
        inner: R,
        bytes_read: usize,
    }

    impl<R: Read> Read for CountingReader<R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.bytes_read += n;
            Ok(n)
        }
    }

    #[test]
    fn erbc_probe_reads_only_four_bytes() {
        let payload = b"ERBC\x89\x50\x4e\x47trailing-container-bytes";
        let mut reader = CountingReader {
            inner: Cursor::new(payload),
            bytes_read: 0,
        };
        let (is_erbc, bytes) = read_artifact_head(&mut reader).expect("probe");
        assert!(is_erbc);
        assert!(bytes.is_empty());
        assert_eq!(
            reader.bytes_read, 4,
            "ERBC branch must not pre-read the full container"
        );
    }

    #[test]
    fn non_erbc_preserves_prefix_and_full_payload() {
        let payload = b"ERIM\0\0\x01\x02payload";
        let mut reader = CountingReader {
            inner: Cursor::new(payload),
            bytes_read: 0,
        };
        let (is_erbc, bytes) = read_artifact_head(&mut reader).expect("probe");
        assert!(!is_erbc);
        assert_eq!(bytes, payload);
        assert_eq!(reader.bytes_read, payload.len());
    }

    #[test]
    fn short_non_erbc_is_not_misclassified() {
        let payload = b"ERB";
        let mut reader = CountingReader {
            inner: Cursor::new(payload),
            bytes_read: 0,
        };
        let (is_erbc, bytes) = read_artifact_head(&mut reader).expect("probe");
        assert!(!is_erbc);
        assert_eq!(bytes, payload);
    }
}

#[cfg(test)]
mod w15_display_wiring_tests {
    use super::*;
    use rusera_vm_ports::host_state::{AudioChannel, AudioCommand};
    use std::path::Path;

    #[test]
    fn route_click_waitkey_native_anykey_text_number_line() {
        use SessionState::*;
        use WaitKind::*;
        let input = Some(WaitKind::Input);
        // AnyKey 键盘/IME 走行缓冲（标题等待集成契约）；鼠标确认在事件级分流。
        assert_eq!(
            input_route_for(WaitInput, input, Some(&WaitSpec::AnyKey)),
            InputRoute::LineInput
        );
        assert_eq!(
            input_route_for(WaitInput, input, Some(&WaitSpec::Click { regions: vec![] })),
            InputRoute::Native
        );
        assert_eq!(
            input_route_for(WaitInput, input, Some(&WaitSpec::WaitKey)),
            InputRoute::Native
        );
        assert_eq!(
            input_route_for(
                WaitInput,
                input,
                Some(&WaitSpec::Text {
                    max_len: 10,
                    timeout_ms: 0
                })
            ),
            InputRoute::LineInput
        );
        assert_eq!(
            input_route_for(
                WaitInput,
                input,
                Some(&WaitSpec::Number {
                    min: 0,
                    max: 9,
                    timeout_ms: 0
                })
            ),
            InputRoute::LineInput
        );
        assert_eq!(
            input_route_for(WaitInput, Some(OpeningMenu), None),
            InputRoute::LineOpening
        );
        assert_eq!(input_route_for(Running, input, None), InputRoute::None);
        assert_eq!(input_route_for(WaitInput, None, None), InputRoute::None);
    }

    #[test]
    fn enter_key_wait_projects_to_enter_key_form_with_stable_label() {
        let spec = WaitSpec::EnterKey {
            stop_mes_skip: true,
        };
        let req = input_request_for(&spec, "").expect("EnterKey must produce an input request");
        assert_eq!(req.form, InputForm::EnterKey);
        assert_eq!(req.time_limit_ms, None);
        assert_eq!(wait_spec_label(&spec), "enter_key");
        assert_eq!(
            input_route_for(SessionState::WaitInput, Some(WaitKind::Input), Some(&spec)),
            InputRoute::LineInput
        );
    }

    #[test]
    fn reset_desktop_projection_clears_every_derived_cache_and_navigation_state() {
        let mut s = NativeSession::new();
        s.set_canvas_size(800, 600);
        s.scroll.observe_total(100);
        s.scroll.on_wheel(1.0, rusera_vm_input::WheelUnit::Line);
        assert!(!s.scroll.follow_tail());
        s.gfx.insert(1, vec![0; 4]);
        s.image_cache.insert(
            "HERO".into(),
            ImageCacheEntry {
                blob: 1,
                width: 1,
                height: 1,
                file_len: 4,
                mtime_ns: 0,
            },
        );
        s.inline_gfx_ids.push(1);
        s.console_chunks.push(ConsoleChunkView {
            seq: 1,
            newline: false,
            units: vec![65],
            fore: 0,
            back: 0,
            alignment: 0,
        });
        s.buttons.push(ConsoleButton {
            value: rusera_present::ButtonValue::Int(0),
            label: "OK".into(),
            line: 0,
            start_col: 0,
            end_col: 2,
            group_id: -1,
            color: 0,
            focused: false,
            pressed: false,
            ..Default::default()
        });
        s.line_buf.push_str("draft");
        s.aborted = true;
        s.last_wait = WaitState::AwaitingAnyKey;

        s.reset_desktop_projection();

        assert!(s.gfx.is_empty());
        assert!(s.image_cache.is_empty());
        assert!(s.inline_gfx_ids.is_empty());
        assert!(s.console_chunks.is_empty());
        assert!(s.buttons.is_empty());
        assert!(s.line_buf.is_empty());
        assert!(!s.aborted);
        assert_eq!(s.last_wait, WaitState::Idle);
        assert!(s.scroll.follow_tail());
        assert_eq!(s.scroll.top_line(), 0);
    }

    #[test]
    fn pointer_confirm_only_anykey_left_right_touch_start() {
        let any = Some(WaitSpec::AnyKey);
        let click = Some(WaitSpec::Click { regions: vec![] });
        let text = Some(WaitSpec::Text {
            max_len: 4,
            timeout_ms: 0,
        });
        let left = QueueInput::MouseInput {
            state: ElementState::Pressed,
            button: MouseButton::Left,
        };
        let right = QueueInput::MouseInput {
            state: ElementState::Pressed,
            button: MouseButton::Right,
        };
        let middle = QueueInput::MouseInput {
            state: ElementState::Pressed,
            button: MouseButton::Middle,
        };
        let release = QueueInput::MouseInput {
            state: ElementState::Released,
            button: MouseButton::Left,
        };
        let touch = QueueInput::Touch {
            phase: TouchPhase::Started,
            id: 0,
            x: 1,
            y: 2,
        };
        let moved = QueueInput::PointerMoved { x: 1, y: 2 };

        assert!(pointer_confirm_for_anykey(&left, any.as_ref()));
        assert!(pointer_confirm_for_anykey(&right, any.as_ref()));
        assert!(pointer_confirm_for_anykey(&touch, any.as_ref()));
        assert!(!pointer_confirm_for_anykey(&middle, any.as_ref()));
        assert!(!pointer_confirm_for_anykey(&release, any.as_ref()));
        assert!(!pointer_confirm_for_anykey(&moved, any.as_ref()));
        // Click 整相位走 Native；Text 不接受指针；无规格不处理。
        assert!(!pointer_confirm_for_anykey(&left, click.as_ref()));
        assert!(!pointer_confirm_for_anykey(&left, text.as_ref()));
        assert!(!pointer_confirm_for_anykey(&left, None));
    }

    #[test]
    fn pointer_hover_marks_matching_button_pressed_and_clears_outside() {
        let mut s = NativeSession::new();
        s.set_canvas_size(800, 600);
        s.display.push_units(&['O' as u16, 'K' as u16]);
        let btn = ConsoleButton {
            value: rusera_present::ButtonValue::Int(0),
            label: "OK".into(),
            line: 0,
            start_col: 0,
            end_col: 2,
            group_id: -1,
            color: 0,
            focused: false,
            pressed: false,
            image_box: None,
            image_blob: None,
        };
        s.set_console_buttons(vec![btn]);
        // 按钮几何约在 x[8,32] y[8,36]（24px 半角估算）；(20,20) 命中。
        s.update_pointer_hover(20, 20);
        assert!(s.buttons[0].pressed, "按钮矩形内悬停应置 pressed");
        s.update_pointer_hover(700, 500);
        assert!(!s.buttons[0].pressed, "按钮外悬停应清除 pressed");
    }

    #[test]
    fn unloaded_session_buttons_cursor_audio_and_resource_seams() {
        let mut s = NativeSession::new();
        s.set_console_buttons(vec![ConsoleButton::default()]);
        assert_eq!(s.display.snapshot().console.buttons.len(), 1);

        s.set_cursor(Cursor { line: 3, column: 2 });
        assert_eq!(
            s.display.snapshot().console.cursor,
            Cursor { line: 3, column: 2 }
        );

        s.audio_bank
            .play(AudioChannel::Bgm, Some("bgm/title.ogg".into()), true, 80);
        s.audio_bank.apply(&AudioCmd {
            channel: AudioChannel::Bgm,
            command: AudioCommand::Pause,
        });
        assert!(!s.audio_bank.is_playing(AudioChannel::Bgm));
        s.audio_bank.apply(&AudioCmd {
            channel: AudioChannel::Bgm,
            command: AudioCommand::Resume,
        });
        assert!(s.audio_bank.is_playing(AudioChannel::Bgm));

        // 未设资源根时加载资源明确报错（不静默）。
        assert!(s
            .load_game_resource(Path::new("x.png"), 1, 1, 0, 0)
            .is_err());
        assert!(s.scroll_state().follow_tail);
    }

    fn encoded_png(width: u32, height: u32) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut buf, width, height);
            enc.set_color(png::ColorType::Rgba);
            let mut writer = enc.write_header().unwrap();
            writer
                .write_image_data(&vec![0u8; (width * height * 4) as usize])
                .unwrap();
        }
        buf
    }

    #[test]
    fn html_img_hit_resolves_to_quad_with_line_geometry() {
        let mut s = NativeSession::new();
        s.set_text_metrics(16.0, 20.0);
        let root = std::env::temp_dir().join(format!(
            "rusera-img-hit-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let res_dir = root.join("resources").join("MISC");
        std::fs::create_dir_all(&res_dir).unwrap();
        std::fs::write(res_dir.join("a.png"), encoded_png(4, 2)).unwrap();
        std::fs::write(res_dir.join("list.csv"), "TEST_IMG,a.png,0,0,4,2").unwrap();
        s.set_resource_root(root.clone());

        let img = ConsoleImage {
            src: "TEST_IMG".into(),
            src_b: None,
            src_m: None,
            x: 0,
            y: 0,
            w: 0, // 缺省宽：按精灵纵横比
            h: 0, // 缺省高：行高
            z: 0,
            h_is_px: false,
            w_is_px: false,
            y_is_px: false,
            alt: "<img src='TEST_IMG'>".into(),
        };
        s.sync_html_images(vec![(2, img)]);

        assert_eq!(s.img_miss_count(), 0, "命中精灵不应计缺图");
        let gfx = s.display.snapshot().gfx.clone();
        assert_eq!(gfx.len(), 1, "命中记录应上屏一条 quad");
        let quad = &gfx[0];
        assert_eq!(quad.parent_line, Some(2));
        assert_eq!(quad.kind, rusera_present::GfxComponentKind::ImageLayer);
        assert!(quad.blob.is_some(), "解码字节应入 blob 库");
        // 缺省高=行高 20；缺省宽=纵横比 4/2 → 40；y=行2*20=40。
        assert_eq!((quad.dw, quad.dh), (40, 20));
        assert_eq!(quad.y, 40);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn html_img_missing_falls_back_to_alt_text_and_counts() {
        let mut s = NativeSession::new();
        s.set_text_metrics(16.0, 20.0);
        let root = std::env::temp_dir().join(format!(
            "rusera-img-miss-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&root.join("resources")).unwrap();
        s.set_resource_root(root);
        // 先放一行正文，作为 AltText 回落目标。
        s.display.push_units(&['x' as u16]);

        let img = ConsoleImage {
            src: "NO_SUCH_SPRITE".into(),
            src_b: None,
            src_m: None,
            x: 0,
            y: 0,
            w: 0,
            h: 0,
            z: 0,
            h_is_px: false,
            w_is_px: false,
            y_is_px: false,
            alt: "<img src='NO_SUCH_SPRITE'>".into(),
        };
        s.sync_html_images(vec![(0, img)]);

        assert_eq!(s.img_miss_count(), 1, "缺图应累加诊断计数");
        assert!(s.display.snapshot().gfx.is_empty(), "缺图不应产生 quad");
        let text = s.display.snapshot().console.lines[0].text();
        assert!(
            text.contains("NO_SUCH_SPRITE"),
            "AltText 回落到正文：{text}"
        );
    }
}

/// HTML 内联图的像素几何：所有宽高/纵坐标都用饱和整数算术，缺失尺寸按原图比例，
/// 最终宽高夹到 `1..=i32::MAX`；原图解码尺寸为 0 时返回 `None` 走 alt 文本。
fn html_image_geometry(
    decoded_w: u32,
    decoded_h: u32,
    img: &rusera_present::ConsoleImage,
    font_size: i64,
    line_h: i64,
    line: i64,
) -> Option<(u32, u32, i32)> {
    if decoded_w == 0 || decoded_h == 0 {
        return None;
    }
    let phys_h = if img.h == 0 {
        line_h
    } else if img.h_is_px {
        i64::from(img.h)
    } else {
        font_size.saturating_mul(i64::from(img.h)) / 100
    };
    let phys_w = if img.w == 0 {
        i64::from(decoded_w).saturating_mul(phys_h) / i64::from(decoded_h)
    } else if img.w_is_px {
        i64::from(img.w)
    } else {
        font_size.saturating_mul(i64::from(img.w)) / 100
    };
    let phys_h = phys_h.clamp(1, i64::from(i32::MAX));
    let phys_w = phys_w.clamp(1, i64::from(i32::MAX));
    let phys_y = if img.y == 0 {
        0
    } else if img.y_is_px {
        i64::from(img.y)
    } else {
        line_h.saturating_mul(i64::from(img.y)) / 100
    };
    let dy = line
        .saturating_mul(line_h)
        .saturating_add(phys_y)
        .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    Some((phys_w as u32, phys_h as u32, dy))
}

fn push_console_chunk_ring(ring: &mut Vec<ConsoleChunkView>, item: ConsoleChunkView) {
    ring.push(item);
    if ring.len() > CONSOLE_CHUNK_RING_CAP {
        let drop = ring.len() - CONSOLE_CHUNK_RING_CAP;
        ring.drain(..drop);
    }
}

#[cfg(test)]
mod shell_ui_interaction_tests {
    use super::*;

    #[test]
    fn bridge_refresh_preserves_pressed_and_focused_button_state() {
        let old = ConsoleButton {
            value: rusera_present::ButtonValue::Int(7),
            label: "OK".into(),
            line: 1,
            start_col: 2,
            end_col: 4,
            pressed: true,
            focused: true,
            ..ConsoleButton::default()
        };
        let mut fresh = vec![
            old.clone(),
            ConsoleButton {
                value: rusera_present::ButtonValue::Str("other".into()),
                label: "X".into(),
                line: 3,
                start_col: 0,
                end_col: 1,
                pressed: false,
                focused: false,
                ..ConsoleButton::default()
            },
        ];
        fresh[0].pressed = false;
        fresh[0].focused = false;
        preserve_button_interaction(std::slice::from_ref(&old), &mut fresh);
        assert!(fresh[0].pressed && fresh[0].focused);
        assert!(!fresh[1].pressed && !fresh[1].focused);

        // 同一坐标但按钮值已换：不得继承旧交互态。
        let mut replaced = vec![ConsoleButton {
            value: rusera_present::ButtonValue::Int(8),
            ..old.clone()
        }];
        replaced[0].pressed = false;
        preserve_button_interaction(std::slice::from_ref(&old), &mut replaced);
        assert!(!replaced[0].pressed);
    }

    #[test]
    fn positive_max_len_is_not_single_char_input() {
        let req = input_request_for(
            &WaitSpec::Text {
                max_len: 8,
                timeout_ms: 1500,
            },
            "",
        )
        .unwrap();
        assert!(
            !req.one_input,
            "max_len is a length ceiling, not one-character mode"
        );
        assert_eq!(req.time_limit_ms, Some(1500));
        assert_eq!(req.form, rusera_present::InputForm::Value);
    }

    #[test]
    fn console_chunk_ring_drops_oldest_and_keeps_latest_window() {
        let mut ring = Vec::new();
        for seq in 0..(CONSOLE_CHUNK_RING_CAP as u64 + 7) {
            push_console_chunk_ring(
                &mut ring,
                ConsoleChunkView {
                    seq,
                    newline: false,
                    units: vec![65],
                    fore: 0,
                    back: 0,
                    alignment: 0,
                },
            );
        }
        assert_eq!(ring.len(), CONSOLE_CHUNK_RING_CAP);
        assert_eq!(ring.first().unwrap().seq, 7);
        assert_eq!(ring.last().unwrap().seq, CONSOLE_CHUNK_RING_CAP as u64 + 6);
    }

    #[test]
    fn image_cache_invalidates_on_root_change_and_file_stamp_change() {
        let mut s = NativeSession::new();
        let entry = ImageCacheEntry {
            blob: 7,
            width: 2,
            height: 3,
            file_len: 4,
            mtime_ns: 123,
        };
        s.set_resource_root(std::path::PathBuf::from("root-A"));
        s.image_cache.insert("HERO".into(), entry);
        s.set_resource_root(std::path::PathBuf::from("root-A"));
        assert!(s.image_cache.contains_key("HERO"), "same root keeps cache");
        s.set_resource_root(std::path::PathBuf::from("root-B"));
        assert!(
            s.image_cache.is_empty(),
            "different root must invalidate same-name pixels"
        );

        let path = std::env::temp_dir().join(format!("rusera-image-stamp-{}", std::process::id()));
        std::fs::write(&path, b"1234").unwrap();
        let first = image_file_stamp(&path).unwrap();
        assert_eq!(first.0, 4);
        std::fs::write(&path, b"12345").unwrap();
        let second = image_file_stamp(&path).unwrap();
        assert_ne!(first, second, "length change must invalidate cached image");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn html_image_geometry_handles_zero_ratio_and_extreme_values_without_overflow() {
        let img = |w, h, w_px, h_px, y, y_px| rusera_present::ConsoleImage {
            src: "x".into(),
            src_b: None,
            src_m: None,
            x: 0,
            y,
            w,
            h,
            z: 0,
            h_is_px: h_px,
            w_is_px: w_px,
            y_is_px: y_px,
            alt: String::new(),
        };
        assert!(
            html_image_geometry(0, 10, &img(0, 0, false, false, 0, false), 16, 20, 0).is_none()
        );
        assert!(
            html_image_geometry(10, 0, &img(0, 0, false, false, 0, false), 16, 20, 0).is_none()
        );
        // 未给宽高：高=行高 20，宽按原图 100:50 比例 => 40。
        assert_eq!(
            html_image_geometry(100, 50, &img(0, 0, false, false, 0, false), 16, 20, 0),
            Some((40, 20, 0))
        );
        // 像素显式值原样保留；行 2、行高 14、y=30px => dy=58。
        assert_eq!(
            html_image_geometry(100, 50, &img(12, 20, true, true, 30, true), 16, 14, 2),
            Some((12, 20, 58))
        );
        // 极端字号/负百分比不得乘溢出或除零，宽高夹到 1..=i32::MAX，dy 饱和到 i32。
        let huge = html_image_geometry(
            100,
            50,
            &img(100, 100, false, false, i32::MAX, true),
            i64::MAX,
            i64::MAX,
            i64::MAX,
        )
        .unwrap();
        assert_eq!(
            (huge.0, huge.1, huge.2),
            (i32::MAX as u32, i32::MAX as u32, i32::MAX)
        );
        let tiny = html_image_geometry(
            100,
            50,
            &img(i32::MIN, i32::MIN, false, false, i32::MIN, true),
            i64::MAX,
            20,
            i64::MIN,
        )
        .unwrap();
        assert_eq!((tiny.0, tiny.1), (1, 1));
        assert_eq!(tiny.2, i32::MIN);
    }

    #[cfg(windows)]
    #[test]
    fn artifact_open_uses_native_os_path_not_lossy_string() {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let dir =
            std::env::temp_dir().join(format!("rusera-nonunicode-erbc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut wide: Vec<u16> = dir.as_os_str().encode_wide().collect();
        wide.push(b'\\' as u16);
        wide.extend([
            0xD800,
            b'.' as u16,
            b'e' as u16,
            b'r' as u16,
            b'b' as u16,
            b'c' as u16,
        ]);
        let path = std::path::PathBuf::from(std::ffi::OsString::from_wide(&wide));
        if std::fs::write(&path, b"ERBC").is_err() {
            let _ = std::fs::remove_dir_all(&dir);
            return; // 文件系统不接受未配对代理做文件名时不在本机强测
        }
        let mut s = NativeSession::new();
        let err = s
            .load_artifact_with_entry_and_root(
                &path,
                &dir.join("x.meta"),
                &dir.join("x.idx"),
                None,
                None,
            )
            .expect_err("4-byte ERBC header alone is not a complete artifact")
            .to_string();
        assert!(
            !err.contains("cannot read"),
            "native path must be opened successfully, not replaced by U+FFFD: {err}"
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod shell_ui_artifact_path_tests {
    use super::validate_explicit_erbc_paths;
    use std::fs;

    #[test]
    fn explicit_erbc_sidecar_paths_are_validated_not_silently_ignored() {
        let dir = std::env::temp_dir().join(format!(
            "rusera-desktop-artifact-paths-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let erbc = dir.join("program.erbc");
        let meta = dir.join("program.meta");
        let idx = dir.join("program.stmt.idx");
        for p in [&erbc, &meta, &idx] {
            fs::write(p, b"probe").unwrap();
        }
        validate_explicit_erbc_paths(&erbc, &meta, &idx)
            .expect("canonical SDK triple must be accepted");

        let custom_erbc = dir.join("copy.erbc");
        let custom_meta = dir.join("copy.meta");
        let custom_idx = dir.join("copy.stmt.idx");
        for p in [&custom_erbc, &custom_meta, &custom_idx] {
            fs::write(p, b"probe").unwrap();
        }
        // RuntimeBoot 只读固定文件名；任何显式异名/异目录路径必须报错，不能静默改读别的文件。
        let e1 = validate_explicit_erbc_paths(&custom_erbc, &meta, &idx).unwrap_err();
        assert!(
            e1.contains("explicit erbc") && e1.contains("copy.erbc"),
            "{e1}"
        );
        let e2 = validate_explicit_erbc_paths(&erbc, &custom_meta, &idx).unwrap_err();
        assert!(
            e2.contains("explicit meta") && e2.contains("copy.meta"),
            "{e2}"
        );
        let e3 = validate_explicit_erbc_paths(&erbc, &meta, &custom_idx).unwrap_err();
        assert!(
            e3.contains("explicit stmt_idx") && e3.contains("copy.stmt.idx"),
            "{e3}"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod event_ring_and_input_projection_tests {
    use super::*;

    #[test]
    fn critical_events_survive_flood_and_critical_only_ring_grows() {
        let mut ring = VecDeque::new();
        for seq in 0..EVENT_RING_CAP as u64 {
            record(&mut ring, SessionEvent::ConsoleUpdated { seq });
        }
        record(
            &mut ring,
            SessionEvent::InputRequested {
                kind: InputKind::Str,
            },
        );
        record(
            &mut ring,
            SessionEvent::ScriptFinished {
                has_value: true,
                int: 7,
            },
        );
        record(
            &mut ring,
            SessionEvent::Log {
                message: "fault: synthetic".into(),
            },
        );
        for seq in 0..100u64 {
            record(
                &mut ring,
                SessionEvent::Present {
                    generation: seq,
                    urgent: false,
                },
            );
        }
        assert!(ring.iter().any(|e| matches!(
            e,
            SessionEvent::InputRequested {
                kind: InputKind::Str
            }
        )));
        assert!(ring.iter().any(|e| matches!(
            e,
            SessionEvent::ScriptFinished {
                has_value: true,
                int: 7
            }
        )));
        assert!(ring
            .iter()
            .any(|e| matches!(e, SessionEvent::Log { message } if message.starts_with("fault:"))));
        assert_eq!(ring.len(), EVENT_RING_CAP);

        let mut all_critical = VecDeque::new();
        for n in 0..(EVENT_RING_CAP + 3) {
            record(
                &mut all_critical,
                SessionEvent::ScriptFinished {
                    has_value: false,
                    int: n as i64,
                },
            );
        }
        assert!(
            all_critical.len() > EVENT_RING_CAP,
            "critical edges are never evicted"
        );
    }

    #[test]
    fn input_projection_tracks_kind_and_draft_without_waiting_for_tick() {
        let text = input_request_for(
            &WaitSpec::Text {
                max_len: 40,
                timeout_ms: 0,
            },
            "編集中",
        )
        .unwrap();
        assert_eq!(text.kind, PresentInputKind::Str);
        assert_eq!(text.form, InputForm::Value);
        assert_eq!(text.default_str, "編集中");
        assert!(text.has_default);
        assert_eq!(InputKind::from(text.kind), InputKind::Str);

        let number = input_request_for(
            &WaitSpec::Number {
                min: 0,
                max: 99,
                timeout_ms: 500,
            },
            "42",
        )
        .unwrap();
        assert_eq!(number.kind, PresentInputKind::Int);
        assert_eq!(number.default_int, 42);
        assert!(number.has_default);
        assert_eq!(number.time_limit_ms, Some(500));
        assert_eq!(InputKind::from(number.kind), InputKind::Int);

        let empty = input_request_for(
            &WaitSpec::Text {
                max_len: 0,
                timeout_ms: 0,
            },
            "",
        )
        .unwrap();
        assert!(!empty.has_default);
        assert!(empty.default_str.is_empty());
    }

    #[test]
    fn native_session_exposes_borrowed_snapshot_without_clone() {
        let mut s = NativeSession::new();
        s.display.push_text("借用行");
        let base = s.display() as *const DisplaySnapshot;
        assert!(std::ptr::eq(s.snapshot_ref(), s.display()));
        match crate::pipeline::PumpSession::pump_snapshot_cow(&s) {
            std::borrow::Cow::Borrowed(view) => {
                assert!(std::ptr::eq(view as *const DisplaySnapshot, base));
                assert_eq!(view.console.lines[0].text(), "借用行");
            }
            std::borrow::Cow::Owned(_) => {
                panic!("NativeSession must expose Cow::Borrowed for frame hot path")
            }
        }
    }
}
