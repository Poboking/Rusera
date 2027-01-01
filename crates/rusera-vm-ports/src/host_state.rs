//! M3c 有状态/宿主内建端口（lane K6）。
//!
//! `rusera-vm-builtins::stateful` 只依赖本模块的抽象：时钟、随机数、音频、输入、
//! 进程流式输入状态、配置、调试/日志、控制台查询与 RESULT 写回。端口全为 trait，
//! 宿主（exec/runtime 装配面）在调用点注入实现；空实现/缺省值不落在这里。
//!
//! 每个方法旁的 C# 锚指向 `reference/emuera-skia-4.981/Emuera/Runtime/...`
//! 的语义来源（见 builtins 侧 `stateful/` 各文件与交付报告）。

use std::cell::RefCell;

use rusera_vm_types::{CodeErrorKind, ErbError, ErbStr, Value};

// 仅记录「默认 invoke 正在分发到同名 port」的瞬时栈，RAII 退出即清空；
// 不保存业务状态，也不跨 VM 调用存活。用于打破默认 invoke ↔ 默认具名方法的互调递归，
// 同时兼容只覆写 invoke 或只覆写具名方法的两种宿主。
thread_local! {
    static DEFAULT_DISPATCH_STACK: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
}

fn default_dispatch_active(port: &'static str) -> bool {
    DEFAULT_DISPATCH_STACK.with(|stack| stack.borrow().last().copied() == Some(port))
}

struct DefaultDispatchGuard;

impl DefaultDispatchGuard {
    fn enter(port: &'static str) -> Self {
        DEFAULT_DISPATCH_STACK.with(|stack| stack.borrow_mut().push(port));
        Self
    }
}

impl Drop for DefaultDispatchGuard {
    fn drop(&mut self) {
        DEFAULT_DISPATCH_STACK.with(|stack| {
            stack.borrow_mut().pop();
        });
    }
}

// ───────────────────────────── 时钟 ─────────────────────────────

/// 本地时间快照（对应 .NET `DateTime.Now`）。
///
/// `ticks` 是 C# `DateTime.Ticks`：自公元 0001-01-01 00:00:00（本地）起的
/// 100 纳秒计数。`GETMILLISECOND = ticks / 10000`、`GETSECOND = ticks / 10^7`
/// （Creator.Method.cs:3760-3789）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostDateTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub millisecond: u32,
    pub ticks: i64,
}

impl HostDateTime {
    /// `GETTIME`：`yyyymmddhhmmssmmm`（Creator.Method.cs:3725-3744）。
    pub fn compact(&self) -> i64 {
        let mut d = self.year as i64;
        d = d * 100 + self.month as i64;
        d = d * 100 + self.day as i64;
        d = d * 100 + self.hour as i64;
        d = d * 100 + self.minute as i64;
        d = d * 100 + self.second as i64;
        d * 1000 + self.millisecond as i64
    }

    /// `GETTIMES`：`yyyy/MM/dd HH:mm:ss`（Creator.Method.cs:3746-3758）。
    pub fn formatted(&self) -> ErbStr {
        ErbStr::from_str(&format!(
            "{:04}/{:02}/{:02} {:02}:{:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        ))
    }

    /// `GETMILLISECOND`（Creator.Method.cs:3760-3773）。
    pub fn elapsed_millis(&self) -> i64 {
        self.ticks / 10_000
    }

    /// `GETSECOND`（Creator.Method.cs:3775-3789）。
    pub fn elapsed_seconds(&self) -> i64 {
        self.ticks / 10_000_000
    }
}

/// 时钟端口：返回宿主本地当前时间。`GETTIME` 系每次调用各取一次 `DateTime.Now`
/// （C# 逐字段读而是同一个 Now 引用语义；一次调用内一致性由宿主保证）。
pub trait ClockPort {
    fn now_local(&mut self) -> HostDateTime;
}

// ───────────────────────────── 随机数 ─────────────────────────────

/// 随机数端口，对应 `ExpressionMediator.GetNextRand`/`GetNextRandDouble`。
pub trait RngPort {
    /// `[0, bound)`，`bound > 0`（`RAND` 调 `GetNextRand(max - min)`）。
    fn next_rand(&mut self, bound: i64) -> i64;
    /// `[0, 1)`（浮点 RAND 分支，Creator.Method.cs:3831-3853）。
    fn next_real(&mut self) -> f64;
}

// ───────────────────────────── 音频 ─────────────────────────────

/// 音频通道：`Bgm` 对应 `GlobalStatic.Bgm`，`Sound(i)` 对应 `GlobalStatic.Sound[i]`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AudioChannel {
    Bgm,
    Sound(usize),
}

/// 归一化后的音频控制命令（层内先按 C# 规则校验 op/参数，再交给宿主执行）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioCommand {
    Pause,
    Resume,
    Stop,
    /// `speed_percent` 为原始整数百分比（C# `arg / 100.0f`）；
    /// `preserve_pitch == true` 对应 C# `SetPreservePitch(true)`（第 4/3 参为 0 或缺省）。
    SetSpeed {
        speed_percent: i64,
        preserve_pitch: bool,
    },
    /// PLAYSOUND/PLAYBGM：在声道上播放 `file`；`repeat` 为重复次数
    /// （PLAYSOUND 缺省 1，C# Instraction.Child.cs:2795；PLAYBGM 恒 -1 无限循环，:2864）。
    Play {
        file: ErbStr,
        repeat: i64,
    },
    /// SETSOUNDVOLUME/SETBGMVOLUME：音量 0..=100（C# `Math.Clamp(vol,0,100)`，
    /// Sound.NAudio.cs:487）；宿主实现负责夹取与落状态。
    SetVolume {
        volume: i64,
    },
}

/// `GETSOUNDORBGMINFO` 的 5 项查询结果（Creator.Method.cs:9913-9980）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SoundInfo {
    /// 总长度（毫秒）
    pub total_ms: i64,
    /// 当前进度（毫秒）
    pub current_ms: i64,
    /// 是否播放中
    pub playing: bool,
    /// 通道音量 0-100
    pub volume: i64,
    /// 播放速度百分比（`(long)(speed * 100)`）
    pub speed_percent: i64,
}

/// 音频监听端口。
///
/// 约定（对齐 fork Creator.Method.cs:9913-10172）：
/// - `is_playing(Sound(ch))` 不初始化空通道（C# `Sound[ch] != null && isPlaying()`）；
/// - `info` 对 `Sound(ch)`（ch 已在声道数内）若槽为空先 `Sound.Factory()` 再读；
///   对 `Bgm` 为空时返回 `None`（C# `targetSound == null → return 0`，不初始化）；
/// - `apply` 到达时通道已通过校验；空槽按 C# 先 `Sound.Factory()`/`Bgm = Sound.Factory()`；
/// - `sound_exists` 语义 = C# `Program.FileExists(Program.MusicDir + file)`。
pub trait AudioPort {
    /// `GlobalStatic.Sound.Length`
    fn sound_channel_count(&mut self) -> usize;
    fn is_playing(&mut self, channel: AudioChannel) -> bool;
    fn info(&mut self, channel: AudioChannel) -> Option<SoundInfo>;
    fn apply(&mut self, channel: AudioChannel, command: AudioCommand);
    fn sound_exists(&mut self, file: &ErbStr) -> bool;

    /// PLAYSOUND/PLAYBGM：在指定声道播放文件（`repeat` 语义见 [`AudioCommand::Play`]）。
    /// 默认经 [`AudioPort::apply`] 落命令队列；真实音频后端可覆盖以直接出声。
    fn play(&mut self, channel: AudioChannel, file: ErbStr, repeat: i64) {
        self.apply(channel, AudioCommand::Play { file, repeat });
    }

    /// SETSOUNDVOLUME/SETBGMVOLUME：设置声道音量（0..=100，夹取由宿主实现负责）。
    /// 默认经 [`AudioPort::apply`] 落 [`AudioCommand::SetVolume`]。
    fn set_volume(&mut self, channel: AudioChannel, volume: i64) {
        self.apply(channel, AudioCommand::SetVolume { volume });
    }
}

// ───────────────────────────── 输入 ─────────────────────────────

/// `WinInput.GetKeyState` 的最小快照：`down` 为高位（s<0），`low_bit` 为 `s & 1`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct KeyInput {
    pub down: bool,
    pub low_bit: bool,
}

/// 输入端口（fork Creator.Method.cs:8960-9053, 3352-3391）。
pub trait InputPort {
    /// 主窗口是否激活（`Console.IsActive`）。
    fn is_active(&mut self) -> bool;
    /// 键状态快照；调用方保证 `0 <= key_code <= 255`。
    fn key_state(&mut self, key_code: i64) -> KeyInput;
    /// `WinInput.ConsumeKeyLatch(keycode) != 0`（仅 GETKEYTRIGGERED 调用）。
    fn consume_key_latch(&mut self, key_code: i64) -> bool;
    /// `Console.GetMousePosition().X`
    fn mouse_x(&mut self) -> i64;
    /// `Console.GetMousePosition().Y`
    fn mouse_y(&mut self) -> i64;
    /// `MOUSEB`：当前指向按钮的值串；非按钮/无指向返回空串（含 IsInteger
    /// 按钮取 `Input` 的字符串化，由宿主产出最终字符串）。
    fn mouse_button(&mut self) -> ErbStr;
    /// `ISKKIP` 同源：`Process.SkipPrint`。
    fn is_skip_print(&mut self) -> bool;
    /// `MESSKIP`/`MOUSESKIP`：`Console.MesSkip`（两者同源，仅弃用告警不同）。
    fn mes_skip(&mut self) -> bool;
    /// 输入宏解析开关（DISABLE_INPUT_MACRO=false / ENABLE_INPUT_MACRO=true）。
    /// C# 锚：Creator.Method.cs:9717-9721 / :9732-9736；Kotlin StatementExecutor.kt:4284-4298。
    fn set_input_macro_enabled(&mut self, enabled: bool);
    /// 当前输入宏开关（默认 true）。
    fn input_macro_enabled(&mut self) -> bool;
    /// 写入 SEQUENCEINPUT 待消费序列（C# Creator.Method.cs:9699-9704）。
    fn set_sequence_input(&mut self, text: ErbStr);
    /// 取走并清空待消费序列（一次性；下一次文本输入等待首部消费）。
    fn take_sequence_input(&mut self) -> Option<ErbStr>;
}

// ───────────────────────────── 流式输入 / 热键 ─────────────────────────────

/// `Process.flowinput*` 一组进程标志（Creator.Method.cs:9646-9687）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlowInputState {
    pub def: i64,
    pub input: bool,
    pub can_skip: bool,
    pub force_skip: bool,
    pub string_mode: bool,
    pub def_string: ErbStr,
}

impl Default for FlowInputState {
    fn default() -> Self {
        Self {
            def: 0,
            input: false,
            can_skip: false,
            force_skip: false,
            string_mode: false,
            def_string: ErbStr::empty(),
        }
    }
}

/// 进程内建状态端口：流式输入标志 + 热键状态（HotkeyState）。
pub trait ProcessPort {
    fn flow_input(&mut self) -> &mut FlowInputState;
    /// `hotkeyState.HotkeyStateSet(key, state)`（Creator.Method.cs:9845-9863）。
    /// 未初始化/越界返回 `CodeEE`（C# 抛 `"use HOTKEY_STATE_INIT before using HOTKEY_STATE"`）。
    fn hotkey_state_set(&mut self, key: i64, state: i64) -> Result<(), ErbError>;
    /// `hotkeyState.HotkeyStateInit(key)`（Creator.Method.cs:9865-9882）。
    /// 负槽数或超过宿主上限返回 `CodeEE`，不静默忽略。
    fn hotkey_state_init(&mut self, key: i64) -> Result<(), ErbError>;
}

// ───────────────────────────── 配置 ─────────────────────────────

/// `ConfigData.GetConfigValueInERB` 的返回值形态（SingleLongTerm / SingleStrTerm）。
#[derive(Clone, Debug, PartialEq)]
pub enum ConfigTerm {
    Int(i64),
    Str(ErbStr),
}

/// 配置端口：未知配置名返回 `None`；层内生成 C# `InvalidConfigName` 文案。
pub trait ConfigPort {
    fn config_term(&mut self, key: &ErbStr) -> Option<ConfigTerm>;

    /// 运行期**有效字号**（像素，恒为正）：与 `GETCONFIG("FONTSIZE")` 完全同源，经同一
    /// [`Self::config_term`] 路径（固定表优先、未命中走可变回调）。只读查询，不写配置。
    ///
    /// 缺省 18 px（`ConfigData.cs:66` / `ConfigSpec.kt` FontSize=18）；非正数或不可解析值
    /// 回落到 [`DEFAULT_CONFIG_FONT_SIZE_PX`]，保证 HTML 字宽换算不除零。
    fn effective_font_size(&mut self) -> i64 {
        match self.config_term(&ErbStr::from_str("FONTSIZE")) {
            Some(ConfigTerm::Int(n)) if n > 0 => n,
            Some(ConfigTerm::Int(_)) => DEFAULT_CONFIG_FONT_SIZE_PX,
            Some(ConfigTerm::Str(s)) => {
                let text = String::from_utf16_lossy(s.units());
                match text.trim().parse::<i64>() {
                    Ok(n) if n > 0 => n,
                    _ => DEFAULT_CONFIG_FONT_SIZE_PX,
                }
            }
            None => DEFAULT_CONFIG_FONT_SIZE_PX,
        }
    }
}

/// 运行期有效字号缺省值（px），与 `ConfigData.cs` `FontSize=18` 一致。
pub const DEFAULT_CONFIG_FONT_SIZE_PX: i64 = 18;

/// 带样式的文本段量宽请求（移植 `core-vm/.../fn/Builtins.kt` `TextMeasureRequest`）。
///
/// `HtmlStrictParser` 在每个文本段收口时按当前样式快照组装本结构，交给宿主真实字体量宽。
/// 与纯文本 `HtmlTextMeasure::measure_html` 的分工：本请求只量**一个已解析的文本段**
/// （标签/实体/行切分由调用方处理），返回该段像素宽；`None` 表示宿主未接线。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextMeasureRequest {
    /// 兼容投影：由 [`Self::text_units`] 经 `String::from_utf16_lossy` 得到（不含 HTML 标签）。
    /// 含孤立代理的文本段在此会出现 U+FFFD；量宽实现必须读 [`Self::text_units`] 才能无损。
    pub text: String,
    /// 权威载荷：已还原实体的文本段 UTF-16 code units（合法代理对与孤立代理均原样保留）。
    /// 与 `text` 的关系恒为 `text == String::from_utf16_lossy(&text_units)`；宿主量宽以本字段为准。
    pub text_units: Vec<u16>,
    /// 段字体名；空串 = 原版缺省族（`Config.FontName`，`StringStyle.cs:26-31`）。
    pub font_name: String,
    /// 字号（像素，原版 `GraphicsUnit.Pixel`，即 [`ConfigPort::effective_font_size`] 的结果）。
    pub font_size_px: i64,
    /// 脚本样式位掩码：1=粗体、2=斜体、4=删除线、8=下划线（与 `ConsoleStyledString` 同源）。
    pub style_mask: i32,
    /// 每码位附加像素（`<font>` 字距等）；0 = 不附加。
    pub char_space: i64,
}

impl TextMeasureRequest {
    /// 从权威 UTF-16 units 构造请求，并同步兼容投影 `text`（孤立代理仅在投影中替换为 U+FFFD）。
    pub fn from_units(
        text_units: Vec<u16>,
        font_name: String,
        font_size_px: i64,
        style_mask: i32,
        char_space: i64,
    ) -> Self {
        let text = String::from_utf16_lossy(&text_units);
        Self {
            text,
            text_units,
            font_name,
            font_size_px,
            style_mask,
            char_space,
        }
    }
}

/// 真实字体文本段像素量宽端口（对应 Kotlin `BuiltinHost.measureTextRun(request): Long?`）。
///
/// 宿主侧通过 `HostBundle::set_font_measure_port` / `set_font_measure_callback` 注入字体引擎
/// 实现（Android/桌面 Canvas 量宽）；`None` 是能力缺席，调用方回落等宽近似，不得当 0 宽。
/// 方法取 `&mut self` 以允许带缓存的 `FnMut` 实现；内核单线程，不需要 `Sync`。
pub trait FontMeasurePort {
    /// 返回 `request.text_units` 在当前样式下的像素宽；未接线/无法度量返回 `None`。
    /// `request.text` 只是兼容投影，含孤立代理时不得以它代替 `text_units`。
    fn measure_text_run(&mut self, request: &TextMeasureRequest) -> Option<i64>;
}

/// 最近一次读档上下文（`LASTLOADVERSION` / `LASTLOADNO` / `LASTLOADTEXT` 的只读来源）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastLoadInfo {
    pub version: i64,
    pub number: i64,
    /// 读档文本（UTF-16 无损）。
    pub text: ErbStr,
}

/// 脚本调试查询上下文（`DEBUGLINE` / `DEBUGFILE` / `DEBUGFUNCTION` 的只读来源）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugContext {
    /// 当前脚本源行；无调试上下文时宿主返回 `None`。
    pub line: i64,
    pub file: ErbStr,
    pub function: ErbStr,
}

/// 宿主运行期只读查询端口：字体可用性、客户区脚本像素、读档/超时/调试与版本信息。
///
/// 设计约束：
/// - 全为 `&self`，实现可用原子快照或不可变配置，不要求 `&mut`/锁，适合表达式热路径；
/// - 宿主提供本端口时，返回值即权威：字体返回 `false` 表示字体不可用，`None` 表示该域
///   没有运行期值（由 exec 使用文档化的 headless 兼容缺省）；
/// - 宿主完全未注入本端口时，exec 统一走兼容缺省，旧合成镜像行为不变。
pub trait HostQueryPort {
    /// 指定字体名当前是否实际注册/可用；大小写由宿主按平台约定处理，exec 原样传脚本名。
    fn font_available(&self, _name: &str) -> bool {
        false
    }

    /// 客户区脚本像素 `(width, height)`；`None` = 无窗口/尺寸未配置，由 exec 回落兼容缺省。
    fn client_pixel_size(&self) -> Option<(i64, i64)> {
        None
    }

    /// 最近读档上下文；`None` = 当前无读档记录，exec 回落历史缺省 `(-1, -1, "")`。
    fn last_load_info(&self) -> Option<LastLoadInfo> {
        None
    }

    /// `ISTIMEOUT` 等超时标志；`None` = 宿主无运行期值，exec 回落 `false`。
    fn is_timeout(&self) -> Option<bool> {
        None
    }

    /// 调试位置；`None` = 非调试/无上下文，exec 回落 `line=0` 与空文件/函数名。
    fn debug_context(&self) -> Option<DebugContext> {
        None
    }

    /// 模拟器兼容版本字符串（所有权返回，允许 session 等内部可变快照适配器安全更新）；
    /// `None` = 未配置，exec 回落兼容目标 `"1.824.0.0"`。版本查询低频，克隆可接受。
    fn emuera_version(&self) -> Option<String> {
        None
    }
}

// ───────────────────────────── 调试 / 日志 ─────────────────────────────

/// 调试端口（Creator.Method.cs:9495-9526, 9628-9643, 9884-9909）。
pub trait DebugPort {
    /// `Process.GetScaningLine().ParentLabelLine.LabelName`；空闲/系统等待返回空串。
    fn doing_function(&mut self) -> ErbStr;
    /// `Process.WorkingSet64`；异常口径由宿主折算为 `None`（层内返回 0）。
    fn memory_usage(&mut self) -> Option<i64>;
    /// `CLEARMEMORY`：GC 前后工作集差值；异常口径 `None`（层内返回 0）。
    fn clear_memory(&mut self) -> Option<i64>;
    /// `Console.OutputLog(filename, hideInfo)`；返回后层内固定返回 1。
    fn output_log(&mut self, filename: &ErbStr, hide_info: bool);
}

// ───────────────────────────── 控制台查询 ─────────────────────────────

/// exec 打印漏斗转发的片段种类（与 rusera-vm-exec `PrintKind` 对齐；ports 不依赖 exec）。
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsolePrintKind {
    /// 文本片段（PRINT/PRINTLINE/PRINTBUTTON 文本体；换行另发 `Newline`）。
    Text = 0,
    /// 换行片段（PRINTLINE / WAIT 等）。
    Newline = 1,
    /// 按钮片段（PRINTBUTTON；当前 exec 以 Text 承载，预留）。
    Button = 2,
    /// 错误/系统消息片段（预留）。
    Error = 3,
}

/// 块流两值种类：权威定义在零依赖 `rusera-vm-types`，ports/exec/wire 共用同一类型。
pub use rusera_vm_types::ConsoleChunkKind;

impl From<ConsoleChunkKind> for ConsolePrintKind {
    fn from(kind: ConsoleChunkKind) -> Self {
        match kind {
            ConsoleChunkKind::Text => Self::Text,
            ConsoleChunkKind::Newline => Self::Newline,
        }
    }
}

impl ConsolePrintKind {
    /// 稳定线值：`Text=0 / Newline=1` 与 kernel-wire `PRINT_KIND_*` 同序；
    /// `Button=2 / Error=3` 为端口扩展值，不进入现有两值线协议。
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Text),
            1 => Some(Self::Newline),
            2 => Some(Self::Button),
            3 => Some(Self::Error),
            _ => None,
        }
    }

    /// 发射种类唯一派生：按钮参数优先标 Button，其余直接复用块流两值转换。
    pub fn for_chunk(kind: ConsoleChunkKind, has_button: bool) -> Self {
        if has_button {
            Self::Button
        } else {
            kind.into()
        }
    }
}

/// 控制台/窗口状态查询端口。
pub trait ConsolePort {
    /// `Console.DisplayLineList.Count`
    fn display_line_count(&mut self) -> usize;
    /// `Console.DisplayLineList[index].ToString()`；`index` 已由层内校验。
    fn display_line(&mut self, index: usize) -> ErbStr;
    /// `Console.EmptyLine`（LINEISEMPTY）。
    fn empty_line(&mut self) -> bool;
    /// `Console.getStBar(key)`（GETLINESTR；空串校验在层内）。
    fn st_bar(&mut self, key: &ErbStr) -> ErbStr;
    /// `TextBox.Text`（GETTEXTBOX）。
    fn text_box(&mut self) -> ErbStr;
    /// `ChangeTextBox(text)`（SETTEXTBOX）。
    fn set_text_box(&mut self, text: &ErbStr);
    /// `GetDisplayLines(lineNo)` 为 null → ""，否则 `DisplayLine2Html(lines, true)`。
    fn html_get_printed_str(&mut self, line_no: i64) -> ErbStr;
    /// `PopDisplayingLines()` 为 null → ""，否则 `DisplayLine2Html(lines, false)`。
    fn html_pop_printing_str(&mut self) -> ErbStr;

    /// exec 打印漏斗：一条输出片段（文本/换行/按钮）。默认 no-op；
    /// `HostConsole` 覆盖后写入 W25-L4 `LineBufferConsole` 状态机，使 PRINT 族走真实执行路径。
    ///
    /// `fore`/`back` 为该片段冻结的 RGB（`None`=默认色）；`font_style` 位掩码
    /// （1=粗体 2=斜体 4=删除线 8=下划线）；`font_face` 为空串表示宿主默认字体。
    fn console_emit_chunk(
        &mut self,
        _kind: ConsolePrintKind,
        _text: &str,
        _fore: Option<[u8; 3]>,
        _back: Option<[u8; 3]>,
        _font_style: i32,
        _font_face: &str,
        _button_int: Option<i64>,
        _button_str: &str,
    ) {
    }

    /// 与 [`Self::console_emit_chunk`] 同语义的 ErbStr 直传版：默认实现对 `text`/`font_face`
    /// 转 UTF-8 后委托旧方法；宿主覆写后可避免每块 UTF-16→UTF-8 临时 `String` 与二次复制
    /// （HTML_PRINT 逐行热路径每帧数十块）。
    #[allow(clippy::too_many_arguments)]
    fn console_emit_chunk_erb(
        &mut self,
        kind: ConsolePrintKind,
        text: &ErbStr,
        fore: Option<[u8; 3]>,
        back: Option<[u8; 3]>,
        font_style: i32,
        font_face: &ErbStr,
        button_int: Option<i64>,
        button_str: &str,
    ) {
        self.console_emit_chunk(
            kind,
            &text.to_string(),
            fore,
            back,
            font_style,
            &font_face.to_string(),
            button_int,
            button_str,
        );
    }

    /// CLEARTEXT：清空整个显示缓冲（默认 no-op）。
    fn console_clear_text(&mut self) {}

    /// CLEARLINE：从尾部删除最近 `count` 个逻辑行（`count<=0` 无操作；默认 no-op）。
    fn console_clear_lines(&mut self, _count: i64) {}

    /// 样式变更（SETCOLOR/SETBGCOLOR/SETFONT/FONTSTYLE/ALIGNMENT/REDRAW/RESET*）：
    /// exec 把已冻结的 `ConsoleStyleSnapshot` 即时同步到控制台打印状态机（默认 no-op）。
    /// 与 `console_emit_chunk` 的逐块冻结样式互补：本方法保证「SETCOLOR 后、下一条 PRINT 前」
    /// 宿主侧样式查询/按钮着色也已更新。`HostConsole` 覆盖后写入 `LineBufferConsole`。
    fn console_apply_style(&mut self, _style: &ConsoleStyleSnapshot) {}
}

// ───────────────────────────── RESULT 写回 ─────────────────────────────

/// `RESULT`（整数单值变量）写回端口：`MAP_FINDKEY` 同时写匹配条数。
pub trait ResultPort {
    fn set_result_int(&mut self, value: i64);

    /// 字符串型 RESULT 写回（`RESULTS` / 字符串形态 `RESULT`）。
    ///
    /// 未覆写的实现者走 fail-closed：返回 `Unsupported`，不静默假装写回成功。
    fn set_result_str(&mut self, _value: &ErbStr) -> Result<(), ErbError> {
        Err(port_unsupported("set_result_str", "ResultPort"))
    }

    /// `RESULT:index = int`（1-D 整数 RESULT 数组）写回；默认空实现。
    fn set_result_int1d(&mut self, _index: i64, _value: i64) -> Result<(), ErbError> {
        Err(port_unsupported("set_result_int1d", "ResultPort"))
    }

    /// `RESULTS:index = "..."`（1-D 字符串 RESULT 数组）写回；默认空实现。
    fn set_result_str1d(&mut self, _index: i64, _value: &ErbStr) -> Result<(), ErbError> {
        Err(port_unsupported("set_result_str1d", "ResultPort"))
    }

    /// `RESULTS`（字符串一维数组）当前长度；默认 0（未接线时不写，避免越界）。
    /// `CHKDATA` / `CHKCHARADATA` / `FIND_CHARADATA` 以 `getLength("RESULTS") > 0`
    /// 为写回守卫（VariableEvaluator.cs:2159-2229；FunctionMethodCreator.cs:3557、3592）。
    fn results_str_len(&mut self) -> Result<usize, ErbError> {
        Err(port_unsupported("results_str_len", "ResultPort"))
    }
}

// ───────────────────────── 领域宿主端口（w2-builtins2 追加骨架） ─────────────────────────
//
// 7 个新领域端口先落 trait 契约 + 默认实现（未注入 → 缺端口 Unsupported）。
// 语义实现按域后续接线：宿主实现对应 trait 并注入 `Hosts::<field>` 即可接管；
// 默认方法只报“未注入”，不会假成功。逐名清单与 C#/Kotlin 锚见契约 §23 与
// `rusera-vm-builtins/src/stateful/inventory.rs`。

/// 领域内逐名方法 trait 生成器：每个内建一个具名方法。
/// `invoke(name, args)` 默认按注册名分派到具名方法，具名默认值再回调 `invoke`，
/// 因而只覆写任一侧的宿主都能被两条入口命中；两者均为默认时由瞬时派发栈截断递归并报
/// [`port_unsupported`]。
///
/// 宿主扩展点：覆写需要的具名方法即可同时接管两条调用路径。`invoke` 仍可整体覆写
/// 以接管未知名字（但此时原有具名默认实现是 Unsupported，需同时覆写或转发）。
macro_rules! domain_methods {
    ($trait:ident, $port:literal, { $($m:ident => $label:literal),* $(,)? }) => {
        /// 领域宿主端口（逐名方法；默认缺端口 Unsupported）。
        pub trait $trait {
            fn invoke(
                &mut self,
                name: &str,
                args: &[Option<Value>],
            ) -> Result<Value, ErbError> {
                if default_dispatch_active($port) {
                    return Err(port_unsupported(name, $port));
                }
                let _guard = DefaultDispatchGuard::enter($port);
                match name {
                    $($label => self.$m(args),)*
                    _ => Err(port_unsupported(name, $port)),
                }
            }
            $(
                #[doc = concat!("内建 `", $label, "` 的宿主端口方法（参数已过 arity 校验）。")]
                fn $m(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
                    if default_dispatch_active($port) {
                        Err(port_unsupported($label, $port))
                    } else {
                        self.invoke($label, args)
                    }
                }
            )*
        }
    };
}

fn port_unsupported(name: &str, port: &str) -> ErbError {
    ErbError::Code {
        kind: CodeErrorKind::Unsupported,
        message: ErbStr::from_str(&format!("有状态内建 {name}：宿主端口 {port} 未注入")),
        line: 0,
    }
}

/// 控制台样式快照（对齐 Kotlin `ConsoleStyleSnapshot`，Builtins.kt:667-671）。
///
/// 颜色分量是 RGB 三元组；`fore` / `back` 为 `None` 表示未显式设置
/// （RESETCOLOR / RESETBGCOLOR 之后），查询时回落 `def_fore` / `def_back`
/// （FunctionMethodCreator.cs:3648-3697）。`alignment`：0=LEFT、1=CENTER、
/// 其余=RIGHT（CURRENTALIGN，:3770-3791）；`redraw != 0` → CURRENTREDRAW=1
/// （:3793-3806）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleStyleSnapshot {
    pub fore: Option<[u8; 3]>,
    pub back: Option<[u8; 3]>,
    pub def_fore: [u8; 3],
    pub def_back: [u8; 3],
    pub focus: [u8; 3],
    pub font_style_mask: i64,
    pub font_name: ErbStr,
    pub alignment: i64,
    pub redraw: i64,
}

/// ConfigData.cs:68 出厂默认色 192,192,192。
pub const DEFAULT_FORE_COLOR: [u8; 3] = [0xC0, 0xC0, 0xC0];
/// ConfigData.cs:69 出厂默认 0,0,0。
pub const DEFAULT_BACK_COLOR: [u8; 3] = [0x00, 0x00, 0x00];
/// ConfigData.cs:70 出厂默认 255,255,0。
pub const DEFAULT_FOCUS_COLOR: [u8; 3] = [0xFF, 0xFF, 0x00];
/// ConfigData.cs:65 出厂字体名（全角ＭＳ + 半角空格 + ゴシック）。
pub const DEFAULT_FONT_NAME: &str = "ＭＳ ゴシック";
/// ConfigData.cs:63 出厂 PrintCPerLine。
pub const DEFAULT_PRINT_C_PER_LINE: i64 = 3;
/// ConfigData.cs:64 出厂 PrintCLength。
pub const DEFAULT_PRINT_C_LENGTH: i64 = 25;

impl Default for ConsoleStyleSnapshot {
    fn default() -> Self {
        Self {
            fore: None,
            back: None,
            def_fore: DEFAULT_FORE_COLOR,
            def_back: DEFAULT_BACK_COLOR,
            focus: DEFAULT_FOCUS_COLOR,
            font_style_mask: 0,
            font_name: ErbStr::from_str(DEFAULT_FONT_NAME),
            alignment: 0,
            redraw: 1,
        }
    }
}

/// 样式状态端口（GETCOLOR 家族等 11 名）。
///
/// `console_style` 返回 `None` 表示宿主未接线控制台样式：层内抛 CodeEE
/// （与 Kotlin `BuiltinContext.style` 同口径）。`print_c_per_line` /
/// `print_c_length` 不经 `console_style`，默认回落 ConfigData.cs:63/64 的 3/25。
pub trait StyleStatePort {
    fn invoke(&mut self, name: &str, _args: &[Option<Value>]) -> Result<Value, ErbError> {
        Err(port_unsupported(name, "StyleStatePort"))
    }

    fn console_style(&mut self) -> Option<ConsoleStyleSnapshot> {
        None
    }

    fn print_c_per_line(&mut self) -> i64 {
        DEFAULT_PRINT_C_PER_LINE
    }

    fn print_c_length(&mut self) -> i64 {
        DEFAULT_PRINT_C_LENGTH
    }
}
domain_methods!(SqlPort, "SqlPort", {
        sql_connect => "SQL_CONNECT",
        sql_connection_open => "SQL_CONNECTION_OPEN",
        sql_disconnect => "SQL_DISCONNECT",
        sql_execute_nonquery => "SQL_EXECUTE_NONQUERY",
        sql_execute_reader => "SQL_EXECUTE_READER",
        sql_execute_scalar_float => "SQL_EXECUTE_SCALAR_FLOAT",
        sql_execute_scalar_long => "SQL_EXECUTE_SCALAR_LONG",
        sql_execute_scalar_string => "SQL_EXECUTE_SCALAR_STRING",
        sql_export_dt_xml => "SQL_EXPORT_DT_XML",
        sql_export_map_xml => "SQL_EXPORT_MAP_XML",
        sql_import_dt_xml => "SQL_IMPORT_DT_XML",
        sql_import_map_xml => "SQL_IMPORT_MAP_XML",
        sql_import_xml_custom => "SQL_IMPORT_XML_CUSTOM",
        sql_p_execute_nonquery => "SQL_P_EXECUTE_NONQUERY",
        sql_p_execute_reader => "SQL_P_EXECUTE_READER",
        sql_p_execute_scalar_float => "SQL_P_EXECUTE_SCALAR_FLOAT",
        sql_p_execute_scalar_long => "SQL_P_EXECUTE_SCALAR_LONG",
        sql_p_execute_scalar_string => "SQL_P_EXECUTE_SCALAR_STRING",
        sql_reader_close => "SQL_READER_CLOSE",
        sql_reader_get_float => "SQL_READER_GET_FLOAT",
        sql_reader_get_long => "SQL_READER_GET_LONG",
        sql_reader_get_string => "SQL_READER_GET_STRING",
        sql_reader_isnull => "SQL_READER_ISNULL",
        sql_reader_read => "SQL_READER_READ",
});
/// 存档文案探测结果：`state` 对齐 `EraDataState` 枚举（0 OK / 1 FILENOTFOUND /
/// 2 GAME_ERROR / 3 VIRSION_ERROR / 4 ETC_ERROR），`message` 为 `DataMes`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveCheck {
    pub state: i64,
    pub message: ErbStr,
}

/// `SAVETEXT` / `LOADTEXT` 的路径目标：整数存档序号或显式路径串。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveFileTarget {
    Index(i64),
    Path(ErbStr),
}

/// 存档/文本文件端口（SaveFile 域）。
///
/// 宿主实现 `FileOps` / `SaveDataProbe` / `SaveWiring` 对应能力；默认全部
/// `Unsupported`（`有状态内建 <name>：宿主端口 SaveFilePort 未注入`），不假成功。
/// C# 锚：`FunctionMethodCreator.cs:3512-3539`（CHKDATA）、`:3541-3560`
/// （CHKCHARADATA）、`:3562-3604`（FIND_CHARADATA）、`:3952-3966`（SAVENOS）、
/// `:7952-8016`（SAVETEXT）、`:8041-8088`（LOADTEXT）、`:1905-1923`（EXISTFILE）。
pub trait SaveFilePort {
    fn invoke(&mut self, name: &str, _args: &[Option<Value>]) -> Result<Value, ErbError> {
        Err(port_unsupported(name, "SaveFilePort"))
    }

    /// `EXISTFILE(path)`：路径有效且为**普通文件**（目录不算，File.Exists 口径）。
    fn exist_file(&mut self, _path: &ErbStr) -> Result<bool, ErbError> {
        Err(port_unsupported("EXISTFILE", "SaveFilePort"))
    }

    /// `SAVETEXT(text, target, force)`：成功 1 / 失败 0；落盘 UTF-8 BOM + 正文。
    fn save_text(
        &mut self,
        _text: &ErbStr,
        _target: SaveFileTarget,
        _force: bool,
    ) -> Result<bool, ErbError> {
        Err(port_unsupported("SAVETEXT", "SaveFilePort"))
    }

    /// `LOADTEXT(target, force)`：读不到/解码失败返回空串；剥前导 BOM、去全部 `\r`。
    fn load_text(&mut self, _target: SaveFileTarget, _force: bool) -> Result<ErbStr, ErbError> {
        Err(port_unsupported("LOADTEXT", "SaveFilePort"))
    }

    /// `CHKDATA(no)`：探测普通存档槽，返回状态码与描述文案。
    fn check_save_data(&mut self, _slot: i64) -> Result<SaveCheck, ErbError> {
        Err(port_unsupported("CHKDATA", "SaveFilePort"))
    }

    /// `SAVENOS()`：`Config.SaveDataNos`（20..80 夹取后的生效值）。
    fn save_nos(&mut self) -> Result<i64, ErbError> {
        Err(port_unsupported("SAVENOS", "SaveFilePort"))
    }

    /// `FIND_CHARADATA(pattern)`：按 `chara_{pattern}.dat` 枚举，返回去掉 `chara_`
    /// 与 `.dat` 后的名字表（保持文件系统枚举顺序）。
    fn find_chara_data(&mut self, _pattern: &ErbStr) -> Result<Vec<ErbStr>, ErbError> {
        Err(port_unsupported("FIND_CHARADATA", "SaveFilePort"))
    }

    /// `CHKCHARADATA(name)`：探测角色存档 `chara_{name}.dat`。
    fn check_chara_data(&mut self, _name: &ErbStr) -> Result<SaveCheck, ErbError> {
        Err(port_unsupported("CHKCHARADATA", "SaveFilePort"))
    }
}

/// 角色 CSV 字符串列（CSVNAME/CSVCALLNAME/CSVNICKNAME/CSVMASTERNAME）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharCsvStrField {
    Name,
    CallName,
    Nickname,
    MasterName,
}

/// 角色 CSV 整数列（CSVBASE/CSVABL/CSVMARK/CSVEXP/CSVRELATION/CSVTALENT/
/// CSVCFLAG/CSVEQUIP/CSVJUEL）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharCsvIntField {
    Base,
    Abl,
    Mark,
    Exp,
    Relation,
    Talent,
    CFlag,
    Equip,
    Juel,
}

/// 角色 CSV 模板整行快照（ADDCHARA 热路径批量读取用）。
///
/// 仅包含模板显式给出的项：整数列缺省为 0、CSTR 缺省为空串、名字缺省为空串，
/// 与 `csv_str`/`csv_cstr`/`csv_int` 逐项查询的语义一致（默认值由调用方零初始化槽保证）。
#[derive(Clone, Debug, Default)]
pub struct CharaCsvSnapshot {
    pub name: Option<ErbStr>,
    pub callname: Option<ErbStr>,
    pub nickname: Option<ErbStr>,
    pub mastername: Option<ErbStr>,
    /// (列, 下标, 值) 仅含模板显式条目；顺序不保证，缺省条目等价于 0。
    pub int_vals: Vec<(CharCsvIntField, i64, i64)>,
    /// (下标, 值) 仅含模板显式条目；缺省条目等价于空串。
    pub cstr: Vec<(i64, ErbStr)>,
}

/// 角色模板 / 变量状态ポート（Character 域 19 名）。
///
/// C# 锚：`FunctionMethodCreator.cs:3110-3419`（GETCHARA/GETSPCHARA/CSV*/EXISTCSV/
/// FINDCHARA）；Kotlin 参考 `VarMethods.kt:76-192`。模板不存在、下标越界、SP 门控
/// 的 CodeEE 在 handler 层判定；端口只提供模板读取与变量表查询，默认 Unsupported。
pub trait CharacterPort {
    fn invoke(&mut self, name: &str, _args: &[Option<Value>]) -> Result<Value, ErbError> {
        Err(port_unsupported(name, "CharacterPort"))
    }

    /// `Config.CompatiSPChara`（默认 false）。
    fn sp_chara_enabled(&mut self) -> bool {
        false
    }

    /// `GETCHARA(no [, isSp])`：返回角色索引或 -1；`want_sp` 为第二实参（仅 SP 开启时使用）。
    fn get_chara(&mut self, _no: i64, _want_sp: i64) -> Result<i64, ErbError> {
        Err(port_unsupported("GETCHARA", "CharacterPort"))
    }

    /// `GETSPCHARA(no)`：仅 SP 角色中按 NO 查找（SP 关闭由 handler 先抛错）。
    fn get_spchara(&mut self, _no: i64) -> Result<i64, ErbError> {
        Err(port_unsupported("GETSPCHARA", "CharacterPort"))
    }

    /// `EXISTCSV(no)`：角色模板是否存在。
    fn exist_csv(&mut self, _no: i64, _is_sp: i64) -> Result<bool, ErbError> {
        Err(port_unsupported("EXISTCSV", "CharacterPort"))
    }

    /// CSV 字符串列；模板不存在由端口返回 `Err(CodeEE)` 或 `Ok(None)` 由 handler 统一报错。
    fn csv_str(
        &mut self,
        _field: CharCsvStrField,
        _no: i64,
        _is_sp: i64,
    ) -> Result<Option<ErbStr>, ErbError> {
        Err(port_unsupported("CSVNAME", "CharacterPort"))
    }

    /// `CSVCSTR(no, idx [, isSp])`；模板不存在/越界由端口返回 `Err(CodeEE)`。
    fn csv_cstr(&mut self, _no: i64, _idx: i64, _is_sp: i64) -> Result<ErbStr, ErbError> {
        Err(port_unsupported("CSVCSTR", "CharacterPort"))
    }

    /// CSV 整数列；模板不存在/越界/负下标由端口返回 `Err(CodeEE)`（handler 已做 SP 门控）。
    fn csv_int(
        &mut self,
        _field: CharCsvIntField,
        _no: i64,
        _idx: i64,
        _is_sp: i64,
    ) -> Result<i64, ErbError> {
        Err(port_unsupported("CSVBASE", "CharacterPort"))
    }

    /// 批量导出角色模板显式条目（ADDCHARA 热路径）：`Ok(None)` 表示端口未实现该
    /// 快路径，调用方回落到逐项 `csv_str`/`csv_int`/`csv_cstr` 查询。
    fn csv_snapshot(&mut self, _no: i64, _is_sp: i64) -> Result<Option<CharaCsvSnapshot>, ErbError> {
        Ok(None)
    }

    /// `FINDCHARA` / `FINDLASTCHARA` 的宿主端口扩展点（值实参形态）。
    ///
    /// 生产路径的首参是**角色变量引用**（不是求值后的值），由 exec ref-aware 分派
    /// （`rusera-vm-exec/src/find_chara.rs`）经 `rusera-vm-store` 角色表扫描完成，与
    /// `GETCHARA` 同构（`FsCharacterPort` 只持 CSV 模板、不持运行期角色表）。
    /// 本方法保留给宿主侧值形态扩展；默认 fail-closed `Unsupported`，绝不假成功。
    fn find_chara(&mut self, _args: &[Option<Value>]) -> Result<Value, ErbError> {
        Err(port_unsupported("FINDCHARA", "CharacterPort"))
    }
}

domain_methods!(EntityPort, "EntityPort", {
        chara_to_entity => "CHARA_TO_ENTITY",
        entity_add_rel => "ENTITY_ADD_REL",
        entity_create => "ENTITY_CREATE",
        entity_del_rel => "ENTITY_DEL_REL",
        entity_destroy => "ENTITY_DESTROY",
        entity_exists => "ENTITY_EXISTS",
        entity_get_int => "ENTITY_GET_INT",
        entity_get_state => "ENTITY_GET_STATE",
        entity_get_str => "ENTITY_GET_STR",
        entity_has_rel => "ENTITY_HAS_REL",
        entity_project_chara => "ENTITY_PROJECT_CHARA",
        entity_query_count => "ENTITY_QUERY_COUNT",
        entity_query_fill => "ENTITY_QUERY_FILL",
        entity_query_rel_count => "ENTITY_QUERY_REL_COUNT",
        entity_query_rel_fill => "ENTITY_QUERY_REL_FILL",
        entity_rand => "ENTITY_RAND",
        entity_set_int => "ENTITY_SET_INT",
        entity_set_state => "ENTITY_SET_STATE",
        entity_set_str => "ENTITY_SET_STR",
        entity_to_chara => "ENTITY_TO_CHARA",
        entity_unproject_chara => "ENTITY_UNPROJECT_CHARA",
        has_super => "HAS_SUPER",
        mod_is_active => "MOD_IS_ACTIVE",
        roster_generation => "ROSTER_GENERATION",
});
domain_methods!(SpritePort, "SpritePort", {
        spriteanimeaddframe => "SPRITEANIMEADDFRAME",
        spriteanimecreate => "SPRITEANIMECREATE",
        spriteanimeframe => "SPRITEANIMEFRAME",
        spritecreate => "SPRITECREATE",
        spritecreated => "SPRITECREATED",
        spritedispose => "SPRITEDISPOSE",
        spritedisposeall => "SPRITEDISPOSEALL",
        spritegetcolor => "SPRITEGETCOLOR",
        spriteheight => "SPRITEHEIGHT",
        spritemove => "SPRITEMOVE",
        spriteposx => "SPRITEPOSX",
        spriteposy => "SPRITEPOSY",
        spritesetpos => "SPRITESETPOS",
        spritewidth => "SPRITEWIDTH",
});
domain_methods!(GraphicsPort, "GraphicsPort", {
        bitmap_cache_enable => "BITMAP_CACHE_ENABLE",
        cbgclear => "CBGCLEAR",
        cbgclearbutton => "CBGCLEARBUTTON",
        cbgremovebmap => "CBGREMOVEBMAP",
        cbgremoverange => "CBGREMOVERANGE",
        cbgsetbmapg => "CBGSETBMAPG",
        cbgsetbuttonsprite => "CBGSETBUTTONSPRITE",
        cbgsetg => "CBGSETG",
        cbgsetsprite => "CBGSETSPRITE",
        chkfont => "CHKFONT",
        clientheight => "CLIENTHEIGHT",
        clientwidth => "CLIENTWIDTH",
        color_fromname => "COLOR_FROMNAME",
        gclear => "GCLEAR",
        gcreate => "GCREATE",
        gcreated => "GCREATED",
        gcreatefromfile => "GCREATEFROMFILE",
        gdashstyle => "GDASHSTYLE",
        gdispose => "GDISPOSE",
        gdrawg => "GDRAWG",
        gdrawgwithmask => "GDRAWGWITHMASK",
        gdrawgwithrotate => "GDRAWGWITHROTATE",
        gdrawline => "GDRAWLINE",
        gdrawsprite => "GDRAWSPRITE",
        gdrawtext => "GDRAWTEXT",
        getanimetimer => "GETANIMETIMER",
        gfillrectangle => "GFILLRECTANGLE",
        ggetbrush => "GGETBRUSH",
        ggetcolor => "GGETCOLOR",
        ggetfont => "GGETFONT",
        ggetfontsize => "GGETFONTSIZE",
        ggetfontstyle => "GGETFONTSTYLE",
        ggetpen => "GGETPEN",
        ggetpenwidth => "GGETPENWIDTH",
        ggettextsize => "GGETTEXTSIZE",
        gheight => "GHEIGHT",
        gsetbrush => "GSETBRUSH",
        gsetcolor => "GSETCOLOR",
        gsetfont => "GSETFONT",
        gsetpen => "GSETPEN",
        gwidth => "GWIDTH",
        movetextbox => "MOVETEXTBOX",
        resumetextbox => "RESUMETEXTBOX",
    setanimetimer => "SETANIMETIMER",
});

#[cfg(test)]
mod host_query_port_tests {
    use super::*;

    struct DefaultQueries;
    impl HostQueryPort for DefaultQueries {}

    #[test]
    fn host_query_default_methods_are_explicitly_unavailable() {
        let q = DefaultQueries;
        assert!(!q.font_available("黑体"));
        assert_eq!(q.client_pixel_size(), None);
        assert_eq!(q.last_load_info(), None);
        assert_eq!(q.is_timeout(), None);
        assert_eq!(q.debug_context(), None);
        assert_eq!(q.emuera_version(), None);
    }
}
