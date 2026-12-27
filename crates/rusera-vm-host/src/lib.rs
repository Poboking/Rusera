//! `rusera-vm-host` —— 有状态/宿主内建的默认端口实现聚合（WAVE2 w2-hostwire）。
//!
//! `HostBundle` 把 `rusera-vm-ports` 的端口 trait 实现成可注入/可观测的具体服务：
//! 时钟（`HostClock`）、随机（`HostRng`，SFMT19937）、音频（`HostAudio`）、输入（`HostInput`）、
//! 进程流式输入/热键（`HostProcess`）、配置（`HostConfig`）、调试（`HostDebug`）、
//! 控制台（`HostConsole`）、RESULT 写回（`HostResult`），并持有内建自身状态
//! `StatefulState`。
//!
//! `HostBundle::invoke_stateful_named` 构造 `Hosts` + `StatefulContext` 后调用
//! `rusera_vm_builtins::stateful::invoke_stateful_named`；exec 在 `eval_func_call`
//! 命中有状态内建时只需先求值实参再调它（见交付报告「exec 接线最小说明」）。
//!
//! 语义锚（汇总；各端口文件头有逐条锚）：
//! - 时间：`Creator.Method.cs:3725-3789`（.NET `DateTime.Now` 的 17 位/格式化/ticks 换算）；
//! - 随机：Kotlin `Sfmt19937.kt`、C# `MTRandom.cs`（`rusera-vm-rng` 提供实现与向量夹具）；
//! - 音频：`GlobalStatic.cs:67-68`（10 声道 + Bgm）、`Sound.NAudio.cs:338,485-493`（默认音量 100）、
//!   `Creator.Method.cs:9913-10171`（查询/控制）；
//! - 输入：`WinInput.cs`（256 槽 `_keyState`/`_keyLatch`）、`Creator.Method.cs:8954-9053,3352-3391`；
//! - 流式输入/热键：`Creator.Method.cs:9646-9687,9845-9882`、`HotkeyState.cs`；
//! - 配置：`Creator.Method.cs:6800-6851`、`ConfigData.cs:427-430`（键名大写归一化）；
//! - 调试：`Creator.Method.cs:9479-9526,9628-9643,9884-9909`；
//! - 控制台：`Creator.Method.cs:6333-6345,6629-6645,6856-6910,9529-9625`、
//!   `Emuera.Print.cs:1034-1053`、`HtmlManager.cs:344-445`；
//! - RESULT：`rusera-vm-ports/src/host_state.rs` 的 `ResultPort`（既有方法 + 追加的默认方法）。

pub mod audio;
pub mod clock;
pub mod config;
/// 设置错误/诊断的宿主三语与旧 FFI/desktop 兼容文案边界。
pub mod settings_copy;
pub mod console;
pub mod debug;
pub mod entity;
pub mod graphics;
pub mod graphics_buffer;
pub mod input;
pub mod process;
/// 宿主只读运行期查询端口默认实现（字体/客户区/读档/超时/调试/版本）。
pub mod query;
pub mod result;
pub mod rng;
pub mod sprite;
pub mod style;
/// 宿主纯逻辑工具族：事件环、文本/控制台模型、异步邮箱与内存预算等。
pub mod host_logic;
/// 宿主鼠标现场与流式输入标志（`MouseState`）。
pub mod mouse_state;
pub use mouse_state::{
    flow_input_flags_of, mouse_state_of, ConsoleButtonPointing, FlowInputFlags, MouseState,
    FLOW_INPUT_AUX_SLOT, MOUSE_AUX_SLOT,
};
/// 资源内容纯函数核：路径闸、CSV 分列、换行、帧归一与取证行。
pub mod resource_contents;
pub use resource_contents::{
    census_line, census_unloaded_line, is_safe_resource_relative_path, normalized_frame,
    split_columns, split_resource_lines, CENSUS_LINE_PREFIX, NormalizedFrame, ResourceReport,
};
/// 控制台帧发布门与按钮选项世代状态机。
pub mod console_generation;
pub use console_generation::{
    is_current_generation, ButtonGeneration, FrameFlush, FrameGate, GenerationInput,
};
/// `REUSELASTLINE` 临时行决策与 `ECHO-INPUT` 抑制档账本。
pub mod reuse_line;
pub use reuse_line::{
    decide_temporary_line, SuppressedEchoLedger, TemporaryLineAction,
};
/// 显示渲染命令账本（HTML island、背景图、`PRINT_RECT`/`PRINT_SPACE`/`PRINT_IMG`）。
pub mod display_commands;
pub use display_commands::{
    BgImageCmd, BgImageOp, DisplayShapeCmd, DisplayShapeKind, PrintImageCmd,
};
/// PNG 载荷落盘缓存与有界异步车道。
pub mod png_payload;
pub use png_payload::{
    FilePngPayloadStore, PngPayload, PngPayloadStats, PngPayloadStore, DEFAULT_AWAIT_IDLE_MS,
    DEFAULT_MAX_LIVE_PAYLOADS, PNG_PAYLOAD_SLOT,
};
/// 异步等待点状态机、事件回投驱动与同步降级。
pub mod async_wait;
pub use async_wait::{
    run_async_wait, run_async_wait_with_config, AsyncWaitCore, AsyncWaitConfig, AsyncWaitOutcome,
    POLL_MS, PUMP_BUDGET_MS, TIMEOUT_DIAGNOSTIC_PREFIX,
};
/// `PRINT_ABL`/`PRINT_PALAM` 等角色面板数据的宿主显示缓存。
pub mod chara_display;
pub use chara_display::{
    CharaDataKind, CharaDisplaySnapshot, CharaDisplayStore, CharaPalamEntry, CharaStatEntry,
};
/// GIF/WebP 格式探测与动画解码端口缝。
pub mod image_formats;
pub use image_formats::{
    decode_any, decode_any_animation, decode_png, detect_format, probe_gif, AnimatedImageDecoder,
    DecodedAnimation, DecodedFrame, GifInfo, ImageFormat, UnsupportedAnimatedDecoder,
};
/// 宿主字形覆盖度掩码合成纯核与 provider 接缝。
pub mod glyph_mask;
pub use glyph_mask::{
    composite_glyph_mask, GlyphMask, GlyphMaskHost, GlyphMaskHostProvider, GlyphRequest,
};
pub use crate::host_logic::image_decoder_host::{DecodedImage, ImageDecoderHost};

// 旧波次命名兼容壳：仅转发到语义模块，禁止新代码继续按波次路径引用。
#[doc(hidden)]
pub mod w25_l4 { pub use crate::host_logic::*; }
#[doc(hidden)]
pub mod w26_l4_console_c3 { pub use crate::console_generation::*; }
#[doc(hidden)]
pub mod w26_l4_mouse_state { pub use crate::mouse_state::*; }
#[doc(hidden)]
pub mod w26_l4_resource_contents { pub use crate::resource_contents::*; }
#[doc(hidden)]
pub mod w26_l4_reuse_line { pub use crate::reuse_line::*; }
#[doc(hidden)]
pub mod w27_l2_display { pub use crate::display_commands::*; }
#[doc(hidden)]
pub mod w28_l1_async_wait { pub use crate::async_wait::*; }
#[doc(hidden)]
pub mod w28_l1_chara_display { pub use crate::chara_display::*; }
#[doc(hidden)]
pub mod w28_l1_glyph_mask { pub use crate::glyph_mask::*; }
#[doc(hidden)]
pub mod w28_l1_image_formats { pub use crate::image_formats::*; }
#[doc(hidden)]
pub mod w28_l1_png_payload { pub use crate::png_payload::*; }

#[cfg(test)]
mod tests;

pub use audio::{AudioCmd, ChannelState, HostAudio, DEFAULT_SOUND_CHANNELS};
pub use clock::{HostClock, DEFAULT_UTC_OFFSET_MINUTES, TICKS_PER_MILLISECOND, UNIX_EPOCH_TICKS};
pub use config::HostConfig;
pub use console::HostConsole;
pub use debug::{HostDebug, LogEntry};
pub use entity::HostEntity;
pub use graphics::{
    GfxLayerSnapshot, GraphicsFileReader, HostGraphicsState, StdGraphicsFileReader,
};
pub use graphics_buffer::{CbgImage, CbgLayer, CbgPool, GraphicsBuffer, GraphicsPool};
pub use input::{HostInput, KEY_SLOT_COUNT};
pub use process::{HostProcess, MAX_HOTKEY_SLOTS};
pub use query::HostQueryState;
pub use result::HostResult;
pub use rng::HostRng;
pub use sprite::HostSprite;
pub use style::HostStyleState;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rusera_vm_builtins::stateful::{Hosts, StatefulContext, StatefulState};
use rusera_vm_ports::host_state::{
    AudioChannel, CharacterPort, ConfigPort, ConfigTerm, FlowInputState, FontMeasurePort,
    HostQueryPort, KeyInput, SaveFilePort, SpritePort, SqlPort, TextMeasureRequest,
};
use rusera_vm_ports::sharp_call::SharpCallPort;
use rusera_vm_ports::system_ops::{TrainPort, UpdateCheckPort};
use rusera_vm_rng::{SfmtState, RANDDATA_LEN};
use rusera_vm_types::{CodeErrorKind, ErbError, ErbStr, Value};

use crate::graphics::{SharedDecoder, SharedGraphicsPool, SharedSpriteRegistry, SpriteEntry};

/// 宿主内建 CodeEE 的唯一构造入口（line=0：脚本行定位由 exec 帧补；文案进 kernel 语义错误）。
pub(crate) fn host_code_ee(msg: String) -> ErbError {
    ErbError::Code {
        kind: CodeErrorKind::Other,
        message: ErbStr::from_str(&msg),
        line: 0,
    }
}

/// 声音资源根无法无损解析为 UTF-8 时的显式错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SoundPathError {
    NonUtf8Root { lossy: String },
}

impl std::fmt::Display for SoundPathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NonUtf8Root { lossy } => {
                write!(f, "声音资源根含非 UTF-8 分量：{lossy}")
            }
        }
    }
}

impl std::error::Error for SoundPathError {}

/// 宿主派发边界的单点行号回填：缺失（`<= 0`）时补 exec 注入的源码行号；
/// 已有明确行号或调用方未提供上下文（`source_line <= 0`）时保持原值。
fn attach_source_line<T>(result: Result<T, ErbError>, source_line: i32) -> Result<T, ErbError> {
    if source_line <= 0 {
        return result;
    }
    match result {
        Err(ErbError::Code {
            kind,
            message,
            line,
        }) if line <= 0 => Err(ErbError::Code {
            kind,
            message,
            line: source_line,
        }),
        Err(ErbError::Exec {
            kind,
            message,
            line,
        }) if line <= 0 => Err(ErbError::Exec {
            kind,
            message,
            line: source_line,
        }),
        other => other,
    }
}

/// 生成 `HostBundle` 的同字段只读/可变访问器对，避免门面里重复手写几十个转发体。
macro_rules! bundle_accessors {
    ($($get:ident / $get_mut:ident -> $ty:ty : $head:ident $(.$tail:ident)*),* $(,)?) => {
        $(
            pub fn $get(&self) -> &$ty {
                &self.$head$(.$tail)*
            }

            pub fn $get_mut(&mut self) -> &mut $ty {
                &mut self.$head$(.$tail)*
            }
        )*
    };
}

/// 计时/RNG/热键进程状态域。
#[derive(Default)]
struct HostTimingDomain {
    clock: HostClock,
    rng: HostRng,
    process: HostProcess,
    debug: HostDebug,
}

/// 输入/音频/配置状态域。
#[derive(Default)]
struct HostIoDomain {
    audio: HostAudio,
    input: HostInput,
    config: HostConfig,
}

/// 控制台/结果/样式/实体/图形状态域（共享同一像素池/解码通道）。
struct HostDisplayDomain {
    console: HostConsole,
    result: HostResult,
    style: HostStyleState,
    entity: HostEntity,
    graphics: HostGraphicsState,
    image_decoder: SharedDecoder,
}

/// 宿主可注入的可选端口域（SQL/存档/角色/精灵/调试观测/扩展桥）。
#[derive(Default)]
struct HostInjectedPorts {
    sql: Option<Box<dyn SqlPort>>,
    save_file: Option<Box<dyn SaveFilePort>>,
    character: Option<Box<dyn CharacterPort>>,
    sprite: Option<Box<dyn SpritePort>>,
    sprite_csv_resources: crate::sprite::SharedCsvSpriteResources,
    sharp_call: Option<Box<dyn SharpCallPort>>,
    update_check: Option<Box<dyn UpdateCheckPort>>,
    train: Option<Box<dyn TrainPort>>,
    glyph_mask: Option<Box<dyn GlyphMaskHost>>,
    font_measure: Option<Box<dyn FontMeasurePort>>,
    host_query: Option<Box<dyn HostQueryPort>>,
}

/// 有状态/宿主内建的全部默认端口实现 + 内建自身状态。
///
/// 各端口字段私有，通过 `*_mut()` 访问器或 `HostBundle` 上的便捷方法注入状态，
/// 通过 `*()` 只读访问器观测效果。`stateful_state` 公开，便于 exec/测试直接观测
/// `key_toggle` 等内建自身状态。
pub struct HostBundle {
    /// 内建自身状态（`key_toggle`、`MAP_*` 映射表）。
    pub stateful_state: StatefulState,
    timing: HostTimingDomain,
    io: HostIoDomain,
    display: HostDisplayDomain,
    injected: HostInjectedPorts,
    /// W25-L4：结构化宿主事件有界环（core/host/HostEvent.kt 等价移植）。
    pub host_events: host_logic::HostEventRing,
    /// W25-L4：声音资源根（游戏根；PLAYSOUND/PLAYBGM 经 SoundResourcePaths 解析）。
    pub sound_asset_root: Option<PathBuf>,
    /// 声音根无法无损转成 UTF-8 时的显式诊断（绝不以 `None` 假装资源根未配置）。
    sound_path_diagnostic: Option<String>,
    /// W25-L4：统一内存账本 + 逐出钩子 + 三源观测（core/host/MemoryGovernor.kt 等价）。
    pub memory_governor: host_logic::MemoryGovernor,
    /// W25-L4：每 VM 弱类型 aux 槽（RuntimeAux.kt；SaveLoadHandoff/async dispatcher 挂载点）。
    pub runtime_aux: host_logic::RuntimeAux,
    /// W25-L4：玩家取消注册表（AsyncSlots.kt；横带点击取消活动异步调用）。
    pub async_cancel_registry: host_logic::AsyncCancelRegistry,
    /// W25-L4：异步运行时装配门面（GameAsyncWiring.kt；会话代际 + aux 槽安装）。
    pub game_async_wiring: host_logic::GameAsyncWiring,
}

impl Default for HostBundle {
    fn default() -> Self {
        Self::new()
    }
}

impl HostBundle {
    /// 全部端口的确定性默认值：
    /// - 时钟：`now_ms = 0`，UTC+8；
    /// - RNG：seed 0（SFMT19937）；
    /// - 音频：10 个音效声道 + 未初始化 Bgm；
    /// - 输入：窗口激活、无按键、鼠标 (0, 0)、空按钮串、无跳过；
    /// - 进程：流式输入默认值、热键未初始化；
    /// - 配置：空表、无回调；
    /// - 调试：`doing_function = ""`、内存/清理返回 `None`、日志空；
    /// - 控制台：空行缓冲、空文本框、空 st_bar、空打印队列；
    /// - RESULT：全 0 / 空串 / 空数组。
    pub fn new() -> Self {
        // W24-L4：Graphics 与 Sprite 端口共享同一图形缓冲池（对齐 C# 全局 gList，
        // SPRITECREATE 按 gId 取 GCREATE 父图、SPRITEGETCOLOR 读真实像素）。
        let gfx_pool: SharedGraphicsPool = Rc::new(RefCell::new(GraphicsPool::default()));
        let sprite_registry: SharedSpriteRegistry = Rc::new(RefCell::new(HashMap::new()));
        let sprite_csv_resources: crate::sprite::SharedCsvSpriteResources =
            Rc::new(RefCell::new(std::collections::BTreeMap::new()));
        let decoder: SharedDecoder = Rc::new(RefCell::new(None));
        let injected = HostInjectedPorts {
            sql: None,
            save_file: None,
            character: None,
            // W24-L4：默认精灵后端（8 纯状态名委托台账 + 真实像素/动画族，共享 gfx 池）。
            sprite: Some(Box::new(HostSprite::with_registry_and_csv(
                gfx_pool.clone(),
                sprite_registry.clone(),
                sprite_csv_resources.clone(),
            ))),
            sprite_csv_resources,
            sharp_call: None,
            update_check: None,
            train: None,
            glyph_mask: None,
            font_measure: None,
            host_query: Some(Box::new(HostQueryState::new())),
        };
        Self {
            stateful_state: StatefulState::new(),
            timing: HostTimingDomain {
                clock: HostClock::default(),
                rng: HostRng::default(),
                process: HostProcess::default(),
                debug: HostDebug::default(),
            },
            io: HostIoDomain {
                audio: HostAudio::default(),
                input: HostInput::default(),
                config: HostConfig::default(),
            },
            display: HostDisplayDomain {
                console: HostConsole::default(),
                result: HostResult::default(),
                style: HostStyleState::default(),
                entity: HostEntity,
                graphics: HostGraphicsState::with_shared(
                    gfx_pool.clone(),
                    sprite_registry.clone(),
                    decoder.clone(),
                ),
                image_decoder: decoder,
            },
            injected,
            host_events: host_logic::HostEventRing::new(host_logic::HostEventRing::DEFAULT_CAPACITY),
            sound_asset_root: None,
            sound_path_diagnostic: None,
            memory_governor: host_logic::MemoryGovernor::new(),
            runtime_aux: host_logic::RuntimeAux::new(),
            async_cancel_registry: host_logic::AsyncCancelRegistry::new(),
            game_async_wiring: host_logic::GameAsyncWiring::new(),
        }
    }

    /// W25-L4：每 VM 弱类型 aux 槽（`RuntimeAux.kt` 等价；SaveLoadHandoff/async dispatcher 挂此）。
    pub fn runtime_aux(&self) -> &host_logic::RuntimeAux {
        &self.runtime_aux
    }

    pub fn runtime_aux_mut(&mut self) -> &mut host_logic::RuntimeAux {
        &mut self.runtime_aux
    }

    /// W25-L4：玩家取消注册表（横带点击 → 活动令牌）。
    pub fn async_cancel_registry(&self) -> &host_logic::AsyncCancelRegistry {
        &self.async_cancel_registry
    }

    pub fn async_cancel_registry_mut(&mut self) -> &mut host_logic::AsyncCancelRegistry {
        &mut self.async_cancel_registry
    }

    /// W25-L4：异步运行时装配门面（代际计数 + aux 槽安装）。
    pub fn game_async_wiring(&self) -> &host_logic::GameAsyncWiring {
        &self.game_async_wiring
    }

    /// 派发一次有状态/宿主内建调用（名称解析、参数个数校验、按域分派全部委托给
    /// `rusera_vm_builtins::stateful::invoke_stateful_named`）。
    ///
    /// 调用方（exec）负责：
    /// 1. 按 `NO_EXPR` 约定把省略槽求值为 `None`（`args` 顺序与实参表一致）；
    /// 2. 只在 `rusera_vm_builtins::stateful::is_implemented(id)` / `handler_group(id).is_some()`
    ///    判定为有状态内建时走本方法；
    /// 3. 名称不是有状态内建时，层内返回 `CodeErrorKind::Unsupported`（未知函数名返回
    ///    「未定义的函数」代码错误）。
    pub fn invoke_stateful_named(
        &mut self,
        name: &str,
        args: &[Option<Value>],
    ) -> Result<Value, ErbError> {
        self.invoke_stateful_named_at(name, args, 0)
    }

    /// 带源码行号的宿主内建派发：把宿主 CodeEE/ExeEE 的缺省行号（`<= 0`）补成
    /// `source_line`。exec 只需在调用点传 `self.current_source_line()`，无需各内建自行记行号。
    pub fn invoke_stateful_named_at(
        &mut self,
        name: &str,
        args: &[Option<Value>],
        source_line: i32,
    ) -> Result<Value, ErbError> {
        let result = self.with_stateful_ctx(|ctx| {
            rusera_vm_builtins::stateful::invoke_stateful_named(name, args, ctx)
        });
        attach_source_line(result, source_line)
    }

    /// W22-L4：ERB 语句面宿主派发（DISABLE/ENABLE_INPUT_MACRO、SEQUENCEINPUT）。
    /// 这些是语句码（`FunctionCode`）而非 `BUILTINS` 函数，故绕过函数 id 解析，
    /// 直接进 stateful 语句分派（`rusera_vm_builtins::stateful::invoke_stateful_statement`）。
    pub fn invoke_stateful_statement(
        &mut self,
        name: &str,
        args: &[Option<Value>],
    ) -> Result<Value, ErbError> {
        self.invoke_stateful_statement_at(name, args, 0)
    }

    /// 带源码行号的语句派发（见 [`Self::invoke_stateful_named_at`]）。
    pub fn invoke_stateful_statement_at(
        &mut self,
        name: &str,
        args: &[Option<Value>],
        source_line: i32,
    ) -> Result<Value, ErbError> {
        let result = self.with_stateful_ctx(|ctx| {
            rusera_vm_builtins::stateful::invoke_stateful_statement(name, args, ctx)
        });
        attach_source_line(result, source_line)
    }

    /// W22-L4：DT_COLUMN_OPTIONS 专用通道。`Ok(Some(code))` 时 exec 写 RESULT
    /// （缺表 -1 / 缺列 0）；`Ok(None)` 表示成功且 C# 不写 RESULT
    /// （FunctionIdentifier.cs:2539-2578）。
    pub fn invoke_dt_column_options(
        &mut self,
        args: &[Option<Value>],
    ) -> Result<Option<i64>, ErbError> {
        self.invoke_dt_column_options_at(args, 0)
    }

    /// 带源码行号的 DT_COLUMN_OPTIONS 通道（见 [`Self::invoke_stateful_named_at`]）。
    pub fn invoke_dt_column_options_at(
        &mut self,
        args: &[Option<Value>],
        source_line: i32,
    ) -> Result<Option<i64>, ErbError> {
        let result = self.with_stateful_ctx(|ctx| {
            rusera_vm_builtins::stateful::invoke_dt_column_options(args, ctx)
        });
        attach_source_line(result, source_line)
    }

    /// 组装 stateful 上下文（各端口重借用 + 内建自身状态），在闭包内派发。
    fn with_stateful_ctx<R>(
        &mut self,
        f: impl FnOnce(&mut StatefulContext<'_>) -> R,
    ) -> R {
        // Box<dyn SqlPort> 的对象生命期是 'static；显式重借用把 `&mut dyn SqlPort` 的
        // 对象生命期收窄到本次调用的借用（`&mut` 对对象生命期不变，必须靠重借用引入）。
        let sql: Option<&mut dyn SqlPort> = match self.injected.sql.as_mut() {
            Some(port) => Some(&mut **port),
            None => None,
        };
        let save_file: Option<&mut dyn SaveFilePort> = match self.injected.save_file.as_mut() {
            Some(port) => Some(&mut **port),
            None => None,
        };
        let character: Option<&mut dyn CharacterPort> = match self.injected.character.as_mut() {
            Some(port) => Some(&mut **port),
            None => None,
        };
        let host_query: Option<&dyn HostQueryPort> = self.injected.host_query.as_deref();
        let sprite: Option<&mut dyn SpritePort> = match self.injected.sprite.as_mut() {
            Some(port) => Some(&mut **port),
            None => None,
        };
        let hosts = Hosts::builder()
            .clock(&mut self.timing.clock)
            .rng(&mut self.timing.rng)
            .audio(&mut self.io.audio)
            .input(&mut self.io.input)
            .process(&mut self.timing.process)
            .config(&mut self.io.config)
            .debug(&mut self.timing.debug)
            .console(&mut self.display.console)
            .result(&mut self.display.result)
            .style(&mut self.display.style)
            .entity(&mut self.display.entity)
            .graphics(&mut self.display.graphics)
            .sql_opt(sql)
            .save_file_opt(save_file)
            .character_opt(character)
            .host_query_opt(host_query)
            .sprite_opt(sprite)
            .build();
        let mut ctx = StatefulContext::new(hosts, &mut self.stateful_state);
        f(&mut ctx)
    }

    /// 内建自身状态（只读；`stateful_state` 公开字段已可直接访问）。
    pub fn stateful_state(&self) -> &StatefulState {
        &self.stateful_state
    }

    /// 注入/卸下 SQLite 驱动端口（`None` 恢复「宿主未接线」语义）。
    pub fn set_sql_port(&mut self, port: Option<Box<dyn SqlPort>>) {
        self.injected.sql = port;
    }

    /// 是否已注入 SQLite 驱动端口。
    pub fn has_sql_port(&self) -> bool {
        self.injected.sql.is_some()
    }

    /// 注入/卸下存档文件端口。
    pub fn set_save_file_port(&mut self, port: Option<Box<dyn SaveFilePort>>) {
        self.injected.save_file = port;
    }

    /// 注入/卸下角色 CSV 模板端口。
    pub fn set_character_port(&mut self, port: Option<Box<dyn CharacterPort>>) {
        self.injected.character = port;
    }

    /// 是否已注入角色 CSV 模板端口。
    pub fn has_character_port(&self) -> bool {
        self.injected.character.is_some()
    }

    /// 可变访问已注入的角色 CSV 模板端口（ADDCHARA 模板落值经 exec 派发取用）。
    pub fn character_port_mut(&mut self) -> Option<&mut dyn CharacterPort> {
        match self.injected.character.as_mut() {
            Some(port) => Some(&mut **port),
            None => None,
        }
    }

    /// 注入/卸下精灵渲染端口（`None` 恢复 builtins 台账回退：8 个纯状态名可用，
    /// 图像族走 trait 默认 fail-closed）。desktop/realturn 渲染宿主在此覆盖默认 headless 后端。
    pub fn set_sprite_port(&mut self, port: Option<Box<dyn SpritePort>>) {
        self.injected.sprite = port;
    }

    /// 是否已注入精灵端口（含默认 headless [`HostSprite`]）。
    pub fn has_sprite_port(&self) -> bool {
        self.injected.sprite.is_some()
    }

    /// 可变访问已注入的精灵端口（渲染宿主回填像素/状态用）。
    pub fn sprite_port_mut(&mut self) -> Option<&mut dyn SpritePort> {
        match self.injected.sprite.as_mut() {
            Some(port) => Some(&mut **port),
            None => None,
        }
    }

    /// 登记一条 CSV 资源精灵（名称按 sprite_key 归一：大写不 trim）。默认 headless
    /// HostSprite 的 `SPRITEDISPOSEALL(false)` 清完运行期精灵后按这份母本重建；
    /// `SPRITEDISPOSEALL(true)` 连带清空运行期里的资源副本但不改母本。
    pub fn register_csv_resource_sprite(&mut self, name: impl AsRef<str>, entry: SpriteEntry) {
        let key = crate::graphics::sprite_key(name.as_ref());
        self.injected.sprite_csv_resources.borrow_mut().insert(key, entry);
    }

    /// 当前已登记的 CSV 资源精灵母本条数（宿主/测试观测用）。
    pub fn csv_resource_sprite_count(&self) -> usize {
        self.injected.sprite_csv_resources.borrow().len()
    }

    // ── W28-L2：CALLSHARP / UPDATECHECK / TRAIN 端口 ────────────────

    /// 注入/卸下 CALLSHARP 宿主原生方法桥（`None` 恢复「未注册即静默跳过」语义）。
    pub fn set_sharp_call_port(&mut self, port: Option<Box<dyn SharpCallPort>>) {
        self.injected.sharp_call = port;
    }

    /// 是否已注入 CALLSHARP 端口。
    pub fn has_sharp_call_port(&self) -> bool {
        self.injected.sharp_call.is_some()
    }

    /// 只读访问 CALLSHARP 端口（exec 派发前 `has_method` 判定）。
    pub fn sharp_call_port(&self) -> Option<&dyn SharpCallPort> {
        self.injected.sharp_call.as_deref()
    }

    /// 可变访问 CALLSHARP 端口（exec 派发取用）。
    pub fn sharp_call_port_mut(&mut self) -> Option<&mut dyn SharpCallPort> {
        match self.injected.sharp_call.as_mut() {
            Some(port) => Some(&mut **port),
            None => None,
        }
    }

    /// 注入/卸下 UPDATECHECK 宿主更新检查端口（`None` 卸下即恢复 fail-closed CodeEE 口径）。
    pub fn set_update_check_port(&mut self, port: Option<Box<dyn UpdateCheckPort>>) {
        self.injected.update_check = port;
    }

    /// 可变访问 UPDATECHECK 端口；`None` 表示宿主尚未注入，exec 必须 fail-closed 报 CodeEE。
    pub fn update_check_port_mut(&mut self) -> Option<&mut dyn UpdateCheckPort> {
        match self.injected.update_check.as_mut() {
            Some(port) => Some(&mut **port),
            None => None,
        }
    }

    /// 注入/卸下 DOTRAIN/CALLTRAIN/STOPCALLTRAIN 训练宿主端口。
    pub fn set_train_port(&mut self, port: Option<Box<dyn TrainPort>>) {
        self.injected.train = port;
    }

    /// 可变访问训练端口。
    pub fn train_port_mut(&mut self) -> Option<&mut dyn TrainPort> {
        match self.injected.train.as_mut() {
            Some(port) => Some(&mut **port),
            None => None,
        }
    }

    // ── 子端口访问器 ────────────────────────────────────────────────

    bundle_accessors! {
        clock / clock_mut -> HostClock : timing.clock,
        rng / rng_mut -> HostRng : timing.rng,
        audio / audio_mut -> HostAudio : io.audio,
        input / input_mut -> HostInput : io.input,
        process / process_mut -> HostProcess : timing.process,
        config / config_mut -> HostConfig : io.config,
        debug / debug_mut -> HostDebug : timing.debug,
        console / console_mut -> HostConsole : display.console,
        result / result_mut -> HostResult : display.result,
        style / style_mut -> HostStyleState : display.style,
        entity / entity_mut -> HostEntity : display.entity,
        graphics / graphics_mut -> HostGraphicsState : display.graphics,
    }

    pub fn rng_shared(&self) -> rusera_vm_rng::SharedRng {
        self.timing.rng.shared()
    }

    // ── W25-L4：宿主事件环 / 声音资源根（core/host 移植） ────────────

    /// 宿主事件环只读访问（快照/尾查）。
    pub fn host_events(&self) -> &host_logic::HostEventRing {
        &self.host_events
    }

    /// 宿主事件环可变访问（emit/clear）。
    pub fn host_events_mut(&mut self) -> &mut host_logic::HostEventRing {
        &mut self.host_events
    }

    /// 设置声音资源根（游戏根；PLAYSOUND/PLAYBGM 解析 `sound/` 用）。
    pub fn set_sound_asset_root(&mut self, root: impl Into<PathBuf>) {
        let root = root.into();
        self.sound_path_diagnostic = root.to_str().is_none().then(|| {
            format!(
                "声音资源根含非 UTF-8 分量，拒绝静默回落：{}",
                root.to_string_lossy()
            )
        });
        self.sound_asset_root = Some(root);
    }

    /// 当前声音资源根。
    pub fn sound_asset_root(&self) -> Option<&Path> {
        self.sound_asset_root.as_deref()
    }

    /// 声音根编码诊断；`Some` 表示根无法无损转成 UTF-8，此时 [`Self::resolve_sound_path`]
    /// 保留旧 `None` 口径，但本诊断显式暴露原因，[`Self::try_resolve_sound_path`] 则返回错误。
    pub fn sound_path_diagnostic(&self) -> Option<&str> {
        self.sound_path_diagnostic.as_deref()
    }

    /// 可诊断版声音路径解析：根非 UTF-8 时返回显式错误，而不是伪装为「文件不存在」。
    pub fn try_resolve_sound_path(&self, name: &str) -> Result<Option<String>, SoundPathError> {
        let Some(root) = self.sound_asset_root.as_deref() else {
            return Ok(None);
        };
        let Some(root) = root.to_str() else {
            return Err(SoundPathError::NonUtf8Root {
                lossy: root.to_string_lossy().into_owned(),
            });
        };
        Ok(host_logic::SoundResourcePaths::resolve_in_game_root(
            root,
            name,
            &host_logic::StdSoundFs,
        ))
    }

    /// 按游戏根 `sound/` 解析声音文件名（大小写不敏感回落 + Win32 归一）。
    /// 旧 `Option` 面保留给 exec；非 UTF-8 根须同时暴露 [`Self::sound_path_diagnostic`]，
    /// 新调用方优先使用 [`Self::try_resolve_sound_path`] 获取显式错误。
    pub fn resolve_sound_path(&self, name: &str) -> Option<String> {
        self.try_resolve_sound_path(name).ok().flatten()
    }

    // ── W25-L4：内存预算 / 宿主图片解码（core/host 移植） ───────────

    /// 内存预算装配点只读访问（账本/三源/逐出钩子）。
    pub fn memory_governor(&self) -> &host_logic::MemoryGovernor {
        &self.memory_governor
    }

    /// 内存预算装配点可变访问（武装 ledger、注册 shed 钩子、记三源）。
    pub fn memory_governor_mut(&mut self) -> &mut host_logic::MemoryGovernor {
        &mut self.memory_governor
    }

    /// 注入/卸下宿主图片解码通道（`None` 恢复 core 自带 png 解码）。
    pub fn set_image_decoder_host(
        &mut self,
        decoder: Option<Box<dyn host_logic::ImageDecoderHost>>,
    ) {
        *self.display.image_decoder.borrow_mut() = decoder;
    }

    /// 注入/恢复 `GCREATEFROMFILE` 文件读取端口（`None` 恢复标准文件系统默认装配）。
    pub fn set_graphics_file_reader(&mut self, reader: Option<Rc<dyn GraphicsFileReader>>) {
        self.display.graphics.set_file_reader(reader);
    }

    /// 注入/卸下宿主字形掩码通道（`None` 恢复 GDRAWTEXT 推进盒回落）。
    pub fn set_glyph_mask_host(&mut self, host: Option<Box<dyn GlyphMaskHost>>) {
        self.injected.glyph_mask = host;
    }

    /// 已注入的宿主字形掩码通道。
    pub fn glyph_mask_host(&self) -> Option<&dyn GlyphMaskHost> {
        self.injected.glyph_mask.as_deref()
    }

    /// 是否已注入字形掩码通道。
    pub fn has_glyph_mask_host(&self) -> bool {
        self.injected.glyph_mask.is_some()
    }

    /// 运行期有效字号（px，恒为正）：经 [`ConfigPort::effective_font_size`] 走
    /// `GETCONFIG("FONTSIZE")` 同一查询路径（固定表优先，未命中调用可变回调），缺省 18。
    pub fn effective_font_size(&mut self) -> i64 {
        self.io.config.effective_font_size()
    }

    /// 注入/替换真实字体文本段量宽端口（`None` 卸下，调用方回落等宽近似）。
    pub fn set_font_measure_port(&mut self, port: Option<Box<dyn FontMeasurePort>>) {
        self.injected.font_measure = port;
    }

    /// 便捷注入闭包式量宽器；回调每次请求都可带内部可变状态（缓存、字体句柄等）。
    pub fn set_font_measure_callback<F>(&mut self, callback: F)
    where
        F: FnMut(&TextMeasureRequest) -> Option<i64> + Send + 'static,
    {
        struct CallbackMeasure<F>(F);
        impl<F> FontMeasurePort for CallbackMeasure<F>
        where
            F: FnMut(&TextMeasureRequest) -> Option<i64>,
        {
            fn measure_text_run(&mut self, request: &TextMeasureRequest) -> Option<i64> {
                (self.0)(request)
            }
        }
        self.injected.font_measure = Some(Box::new(CallbackMeasure(callback)));
    }

    /// 卸下真实字体量宽器。
    pub fn clear_font_measure(&mut self) {
        self.injected.font_measure = None;
    }

    /// 已注入的真实字体量宽端口（能力探测用）。
    pub fn font_measure_port(&mut self) -> Option<&mut (dyn FontMeasurePort + 'static)> {
        match self.injected.font_measure.as_mut() {
            Some(port) => Some(&mut **port),
            None => None,
        }
    }

    /// 是否已注入真实字体量宽器。
    pub fn has_font_measure_port(&self) -> bool {
        self.injected.font_measure.is_some()
    }

    /// 注入/替换/卸载只读运行期查询端口。`None` = 显式关闭查询能力，exec 用兼容缺省。
    pub fn set_host_query_port(&mut self, port: Option<Box<dyn HostQueryPort>>) {
        self.injected.host_query = port;
    }

    /// 以可配置快照替换宿主查询端口。
    pub fn set_host_query_state(&mut self, state: HostQueryState) {
        self.injected.host_query = Some(Box::new(state));
    }

    /// 当前只读查询端口；默认 `HostBundle::new()` 自带 `HostQueryState`，卸载后为 `None`。
    pub fn host_query_port(&self) -> Option<&(dyn HostQueryPort + 'static)> {
        self.injected.host_query.as_deref()
    }

    /// 以注入的字体引擎量一个文本段的像素宽；未接线返回 `None`（可观测的能力缺席）。
    pub fn measure_text_run(&mut self, request: &TextMeasureRequest) -> Option<i64> {
        self.injected.font_measure
            .as_deref_mut()
            .and_then(|port| port.measure_text_run(request))
    }

    /// DISABLE/ENABLE_INPUT_MACRO 转发（C# Creator.Method.cs:9717-9721 / :9732-9736）。
    pub fn set_input_macro_enabled(&mut self, enabled: bool) {
        self.io.input.set_input_macro_enabled(enabled);
    }

    /// 当前输入宏开关（默认 true）。
    pub fn input_macro_enabled(&self) -> bool {
        self.io.input.input_macro_enabled()
    }

    /// SEQUENCEINPUT 写入待消费序列（C# Creator.Method.cs:9699-9704）。
    pub fn set_sequence_input(&mut self, text: ErbStr) {
        self.io.input.set_sequence_input(text);
    }

    /// 取走并清空待消费序列（下一次文本输入等待首部一次性消费）。
    pub fn take_sequence_input(&mut self) -> Option<ErbStr> {
        self.io.input.take_sequence_input()
    }

    /// 本帧图形层全量快照（headless 出图接口；不持借用）。
    pub fn gfx_frame_snapshot(&self) -> Vec<GfxLayerSnapshot> {
        self.display.graphics.gfx_frame_snapshot()
    }

    // ── W28-L1 r17：gotoTitle 宿主清场（对齐 Kotlin ProcessRuntime.kt:6725-6738） ──
    //
    // 顺序：clearDisplay → unloadGraphicList → setRedraw(REDRAW_NORMAL) → resetStyle。
    // host 不能 impl session 的 GotoTitleHostHooks（session→host 依赖环）；这些固有方法
    // 由 desktop 壳在 hooks 回调写总线后、于 NativeSession::goto_title 的 &mut 上下文消费。

    /// ClearDisplay：清控制台显示行/待发段/按钮世代（`LineBufferConsole::clear_text`）。
    pub fn goto_title_clear_display(&mut self) {
        self.console_mut().line_sink_mut().clear_text();
    }

    /// UnloadGraphicList：释放 gList 普通图形像素（不碰 CBG、不整表卸 sprite），
    /// 并清空 PRINT_CHARA_DATA 角色显示投影。
    pub fn goto_title_unload_graphic_list(&mut self) {
        self.graphics_mut().unload_graphic_list();
        self.console_mut().chara_display_mut().clear();
    }

    /// setRedraw(REDRAW_NORMAL=1)（Kotlin 常量 `ProcessRuntime.kt:6968`，调用 :6731）。
    pub fn goto_title_set_redraw_normal(&mut self) {
        self.console_mut().line_sink_mut().set_redraw(1);
    }

    /// resetStyle：控制台样式复位为出厂默认。host 活样式即终态、无独立 user-style 粘滞
    /// 开关，故 Kotlin :6737-6738 的 setUseUserStyle(false)+resetStyle 在此等价于 reset_style。
    pub fn goto_title_reset_style(&mut self) {
        self.console_mut().line_sink_mut().reset_style();
    }

    /// 按 Kotlin 顺序执行完整 gotoTitle 宿主清场（desktop 壳消费 hooks 总线时调用）。
    pub fn goto_title_reset_for_title(&mut self) {
        self.goto_title_clear_display();
        self.goto_title_unload_graphic_list();
        self.goto_title_set_redraw_normal();
        self.goto_title_reset_style();
    }

    // ── 时钟便捷方法 ────────────────────────────────────────────────

    /// 设置注入的 UTC 毫秒时间戳（Unix epoch 起）。
    pub fn set_now(&mut self, now_ms: i64) {
        self.timing.clock.set_now(now_ms);
    }

    /// 推进时钟（毫秒，可负）。
    pub fn advance_ms(&mut self, delta_ms: i64) {
        self.timing.clock.advance_ms(delta_ms);
    }

    /// 当前注入的 UTC 毫秒时间戳。
    pub fn now_ms(&self) -> i64 {
        self.timing.clock.now_ms()
    }

    /// 设置本地时区偏移（分钟；默认 +480 = UTC+8）。
    pub fn set_utc_offset_minutes(&mut self, minutes: i32) {
        self.timing.clock.set_utc_offset_minutes(minutes);
    }

    /// 当前快照（不经 trait 对象的只读观测）。
    pub fn local_datetime(&self) -> rusera_vm_ports::host_state::HostDateTime {
        self.timing.clock.snapshot()
    }

    // ── RNG 便捷方法 ────────────────────────────────────────────────

    /// 重新播种 SFMT19937。
    pub fn seed_rng(&mut self, seed: u64) {
        self.timing.rng.reseed(seed);
    }

    /// 导出内部状态快照（存档用）。
    pub fn rng_state(&self) -> SfmtState {
        self.timing.rng.export_state()
    }

    /// 从内部状态快照恢复（读档用）。
    pub fn set_rng_state(&mut self, state: &SfmtState) {
        self.timing.rng.import_state(state);
    }

    /// 导出 625 槽外部状态字（`[624]` 为 idx 符号扩展）。
    pub fn rng_state_words(&self) -> [u64; RANDDATA_LEN] {
        self.timing.rng.state_words()
    }

    /// 从 625 槽外部状态字装载。
    pub fn load_rng_state_words(&mut self, words: &[u64; RANDDATA_LEN]) {
        self.timing.rng.load_state_words(words);
    }

    // ── 音频便捷方法 ────────────────────────────────────────────────

    /// 已记录、待宿主消费的音频命令。
    pub fn audio_commands(&self) -> &[AudioCmd] {
        self.io.audio.commands()
    }

    /// 取走全部已记录音频命令。
    pub fn take_audio_commands(&mut self) -> Vec<AudioCmd> {
        self.io.audio.take_commands()
    }

    /// 登记可用音效文件（`EXISTSOUND` 命中集合）。
    pub fn register_sound(&mut self, file: &str) {
        self.io.audio.register_sound(file);
    }

    /// 调整音效声道数（默认 10）。
    pub fn set_sound_channel_count(&mut self, count: usize) {
        self.io.audio.set_channel_count(count);
    }

    /// 注入声道状态（测试/宿主回填播放进度）；越界返回 `false`。
    pub fn set_channel_state(&mut self, channel: AudioChannel, state: ChannelState) -> bool {
        self.io.audio.set_channel_state(channel, state)
    }

    /// 读取已初始化的声道状态（不触发空槽初始化）。
    pub fn channel_state(&self, channel: AudioChannel) -> Option<ChannelState> {
        self.io.audio.channel_state(channel)
    }

    // ── 输入便捷方法 ────────────────────────────────────────────────

    /// 设置窗口是否激活（`Console.IsActive`）。
    pub fn set_active(&mut self, active: bool) {
        self.io.input.set_active(active);
    }

    /// 模拟按键按下/释放（`WinInput.SetKeyPressed`/`SetKeyReleased`，按下置 latch）。
    pub fn set_key(&mut self, key_code: i64, down: bool) {
        self.io.input.set_key(key_code, down);
    }

    /// 直接注入键状态快照（含 `low_bit`；不改 latch）。
    pub fn set_key_state(&mut self, key_code: i64, state: KeyInput) {
        self.io.input.set_key_state(key_code, state);
    }

    /// 设置/清除指定键 latch。
    pub fn set_key_latch(&mut self, key_code: i64, latched: bool) {
        self.io.input.set_key_latch(key_code, latched);
    }

    /// 清零全部键 latch。
    pub fn clear_key_latches(&mut self) {
        self.io.input.clear_key_latches();
    }

    /// 注入鼠标坐标。
    pub fn set_mouse_pos(&mut self, x: i64, y: i64) {
        self.io.input.set_mouse_pos(x, y);
    }

    /// 注入 `MOUSEB` 指向按钮的值串。
    pub fn set_mouse_button(&mut self, text: &str) {
        self.io.input.set_mouse_button(text);
    }

    /// 注入 `Process.SkipPrint`（ISSKIP 源）。
    pub fn set_skip_print(&mut self, skip: bool) {
        self.io.input.set_skip_print(skip);
    }

    /// 注入 `Console.MesSkip`（MESSKIP/MOUSESKIP 源）。
    pub fn set_mes_skip(&mut self, skip: bool) {
        self.io.input.set_mes_skip(skip);
    }

    // ── 进程状态便捷方法 ────────────────────────────────────────────

    /// 当前流式输入标志。
    pub fn flow_input_state(&self) -> &FlowInputState {
        self.timing.process.flow_input_state()
    }

    /// 当前热键状态表（`None` = 尚未 `HOTKEY_STATE_INIT`）。
    pub fn hotkey_states(&self) -> Option<&[i64]> {
        self.timing.process.hotkey_states()
    }

    // ── 配置便捷方法 ────────────────────────────────────────────────

    /// 写入固定表配置项（键名 ASCII 大写归一化）。
    pub fn set_config(&mut self, key: &str, term: ConfigTerm) {
        self.io.config.set(key, term);
    }

    /// 写入整数配置项（`GETCONFIG` 命中）。
    pub fn set_config_int(&mut self, key: &str, value: i64) {
        self.io.config.set_int(key, value);
    }

    /// 写入字符串配置项（`GETCONFIGS` 命中）。
    pub fn set_config_str(&mut self, key: &str, value: &str) {
        self.io.config.set_str(key, value);
    }

    /// 安装/替换配置回调（固定表未命中时调用；收到按固定表同口径 ASCII 大写归一的键）。
    pub fn set_config_callback<F>(&mut self, callback: F)
    where
        F: FnMut(&ErbStr) -> Option<ConfigTerm> + Send + 'static,
    {
        self.io.config.set_callback(callback);
    }

    // ── 调试便捷方法 ────────────────────────────────────────────────

    /// 注入 `GETDOINGFUNCTION` 返回串。
    pub fn set_doing_function(&mut self, name: &str) {
        self.timing.debug.set_doing_function(name);
    }

    /// 注入 `GETMEMORYUSAGE` 返回值（`None` → 层内 0）。
    pub fn set_memory_usage(&mut self, value: Option<i64>) {
        self.timing.debug.set_memory_usage(value);
    }

    /// 注入 `CLEARMEMORY` 返回值（`None` → 层内 0）。
    pub fn set_clear_memory(&mut self, value: Option<i64>) {
        self.timing.debug.set_clear_memory(value);
    }

    /// 已缓冲的 `OUTPUTLOG` 调用记录。
    pub fn logs(&self) -> &[LogEntry] {
        self.timing.debug.logs()
    }

    // ── 控制台便捷方法 ──────────────────────────────────────────────

    /// 追加一条显示行。
    pub fn push_line(&mut self, line: &str) {
        self.display.console.push_line_str(line);
    }

    /// 压入一段待 `HTML_POPPRINTINGSTR` 弹出的已渲染 HTML 块。
    pub fn push_printing_html(&mut self, html: &str) {
        self.display.console.push_printing_html_str(html);
    }

    /// 设置文本框内容（`SETTEXTBOX` 的目标）。
    pub fn set_text_box(&mut self, text: &str) {
        self.display.console.set_text_box_str(text);
    }

    /// 设置 `Console.EmptyLine`。
    pub fn set_empty_line(&mut self, empty: bool) {
        self.display.console.set_empty_line(empty);
    }

    /// 写入一条 `st_bar` 键值。
    pub fn set_st_bar(&mut self, key: &str, value: &str) {
        self.display.console.set_st_bar_str(key, value);
    }

    // ── RESULT 便捷方法 ─────────────────────────────────────────────

    /// 写整数标量 `RESULT`。
    pub fn set_result_int(&mut self, value: i64) {
        self.display.result.set_int(value);
    }

    /// 写字符串标量 `RESULTS`。
    pub fn set_result_str(&mut self, value: &str) {
        self.display.result.set_str_text(value);
    }

    /// 写 1-D 整数数组槽 `RESULT:index`。
    pub fn set_result_int1d(&mut self, index: i64, value: i64) {
        self.display.result.set_int1d(index, value);
    }

    /// 写 1-D 字符串数组槽 `RESULTS:index`。
    pub fn set_result_str1d(&mut self, index: i64, value: &str) {
        self.display.result.set_str1d_text(index, value);
    }
}

impl GlyphMaskHostProvider for HostBundle {
    fn glyph_mask_host(&self) -> Option<&dyn GlyphMaskHost> {
        self.injected.glyph_mask.as_deref()
    }
}

#[cfg(test)]
mod update_check_port_tests {
    use super::*;

    struct ProbeUpdate;
    impl UpdateCheckPort for ProbeUpdate {
        fn update_check(&mut self) -> Result<i64, String> {
            Ok(42)
        }
    }

    #[test]
    fn update_check_port_has_no_implicit_host_fallback_and_clears_explicitly() {
        // 默认未注入：宿主不持任何默认检查器，exec 据此 fail-closed 报 CodeEE。
        let mut host = HostBundle::new();
        assert!(host.update_check_port_mut().is_none());
        host.set_update_check_port(Some(Box::new(ProbeUpdate)));
        assert_eq!(host.update_check_port_mut().expect("injected port").update_check(), Ok(42));
        host.set_update_check_port(None);
        assert!(host.update_check_port_mut().is_none(), "卸下端口后恢复 fail-closed 能力缺席");
    }
}

#[cfg(test)]
mod csv_sprite_resource_tests {
    use super::*;
    use crate::graphics::{SpriteShape, StaticSpriteRecord};

    fn csv_entry() -> SpriteEntry {
        SpriteEntry {
            pos_x: 0,
            pos_y: 0,
            shape: SpriteShape::Static(StaticSpriteRecord {
                gid: 1,
                src_x: 0,
                src_y: 0,
                src_w: 1,
                src_h: 1,
                dest_w: 1,
                dest_h: 1,
            }),
        }
    }

    fn cbg_set(h: &mut HostBundle, name: &str) -> i64 {
        match h
            .invoke_stateful_named(
                "CBGSETSPRITE",
                &[Some(Value::Str(ErbStr::from_str(name)))],
            )
            .unwrap()
        {
            Value::Int(n) => n,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn spritedisposeall_false_restores_csv_resources_true_clears_them() {
        let mut h = HostBundle::new();
        h.register_csv_resource_sprite("csv_res", csv_entry());
        assert_eq!(h.csv_resource_sprite_count(), 1);
        // 资源母本尚未装载进运行期表。
        assert_eq!(cbg_set(&mut h, "CSV_RES"), 0);
        // false：清运行期后从母本重建，资源精灵重新可用；返回清前行数 0。
        let r = h
            .invoke_stateful_named("SPRITEDISPOSEALL", &[Some(Value::Int(0))])
            .unwrap();
        assert_eq!(r, Value::Int(0));
        assert_eq!(cbg_set(&mut h, "CSV_RES"), 1, "false must restore CSV resource table");
        // true：连同资源表一起清；母本保留，后续可再装载。
        let r = h
            .invoke_stateful_named("SPRITEDISPOSEALL", &[Some(Value::Int(1))])
            .unwrap();
        assert_eq!(r, Value::Int(1), "cleared count includes restored CSV sprite");
        assert_eq!(cbg_set(&mut h, "CSV_RES"), 0, "true must remove CSV resource from runtime");
        assert_eq!(h.csv_resource_sprite_count(), 1, "resource master itself remains registered");
    }
}

#[cfg(test)]
mod host_dispatch_line_tests {
    use super::*;

    fn code_line(err: ErbError) -> i32 {
        match err {
            ErbError::Code { line, .. } | ErbError::Exec { line, .. } => line,
            other => panic!("expected Code/Exec error, got {other:?}"),
        }
    }

    #[test]
    fn contextual_dispatch_fills_source_line_for_graphics_process_and_entity() {
        let mut host = HostBundle::new();
        let graphics = host
            .invoke_stateful_named_at("GCREATE", &[Some(Value::Int(0)), Some(Value::Int(0)), Some(Value::Int(1))], 41)
            .unwrap_err();
        assert_eq!(code_line(graphics), 41);
        let hotkey = host
            .invoke_stateful_named_at("HOTKEY_STATE", &[Some(Value::Int(0)), Some(Value::Int(5))], 52)
            .unwrap_err();
        assert_eq!(code_line(hotkey), 52);
        let entity = host.invoke_stateful_named_at("ENTITY_CREATE", &[], 63).unwrap_err();
        assert_eq!(code_line(entity), 63);
        let statement = host
            .invoke_stateful_statement_at("NO_SUCH_STATEMENT", &[], 74)
            .unwrap_err();
        assert_eq!(code_line(statement), 74);
        let dt = host
            .invoke_dt_column_options_at(&[], 85)
            .unwrap_err();
        assert_eq!(code_line(dt), 85);
    }

    #[test]
    fn context_is_per_call_and_never_sticks_or_overwrites_explicit_line() {
        let mut host = HostBundle::new();
        let _ = host
            .invoke_stateful_named_at("GCREATE", &[Some(Value::Int(0)), Some(Value::Int(0)), Some(Value::Int(1))], 41)
            .unwrap_err();
        let plain = host
            .invoke_stateful_named("GCREATE", &[Some(Value::Int(0)), Some(Value::Int(0)), Some(Value::Int(1))])
            .unwrap_err();
        assert_eq!(code_line(plain), 0, "previous call line must not leak into next call");
        let explicit = ErbError::Code {
            kind: CodeErrorKind::Other,
            message: ErbStr::from_str("explicit"),
            line: 9,
        };
        assert_eq!(code_line(attach_source_line::<()>(Err(explicit), 77).unwrap_err()), 9);
        assert_eq!(code_line(attach_source_line::<()>(Err(host_code_ee("zero".into())), 0).unwrap_err()), 0);
    }

    #[cfg(windows)]
    #[test]
    fn non_utf8_sound_root_is_diagnosed_not_silently_unconfigured() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;

        let mut host = HostBundle::new();
        assert!(host.try_resolve_sound_path("x").unwrap().is_none());
        assert!(host.sound_path_diagnostic().is_none());
        let root = PathBuf::from(OsString::from_wide(&[b'g' as u16, 0xD800]));
        host.set_sound_asset_root(root);
        assert!(host.sound_path_diagnostic().is_some_and(|d| d.contains("非 UTF-8")));
        assert!(matches!(
            host.try_resolve_sound_path("x"),
            Err(SoundPathError::NonUtf8Root { .. })
        ));
        assert!(host.resolve_sound_path("x").is_none());
    }
}
