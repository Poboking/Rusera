//! 呈现侧数据模型（与内核类型零耦合：本模块不依赖任何 `rusera-vm-*` crate）。
//!
//! 字段口径对齐 `docs/agent/CONTRACT-RUST-KERNEL.md` §2.6.2 的 `DisplaySnapshot`
//! 面（Rust 侧形态）：内核只负责产状态与 `generation` 单调号；呈现层只消费本模块
//! 的快照，不回头摸 `KernelExec` / `KernelExec<AdaptedImage>`。
//!
//! ## 与 Emuera/Kotlin 控制台模型的对齐（B2）
//!
//! - **颜色**统一走 [`color`]：32 位 `0xAARRGGBB`，低 24 位 RGB 与 Emuera
//!   `SETCOLOR` / `SETBGCOLOR` / `SETCOLORBYNAME` 的 `0xRRGGBB` 或 `(r,g,b)` 三分量
//!   一一对应。合成器落笔经 [`color::resolve`]：显式 alpha（含 `0x7f` 半透明）原样保留，
//!   旧 24 位 RGB（alpha=0）补 `0xFF`；`0` = 未设（[`color::UNSET`]）表示「继承上层默认」。
//!   Emuera 的「32 色」不是枚举表，而是真彩 32 位 ARGB（低 24 位 RGB + alpha）：
//!   控制台 `SETCOLOR` 族只走 RGB 三分量（`EngineProfileData.kt:608-609` 登记），
//!   宿主位图即 `PixelFormat.Format32bppArgb`（`GraphicsBuffer.kt:541` 引 C#
//!   `new Bitmap(x,y,Format32bppArgb)`）；调色板索引只存在于 PNG 图片解码
//!   （`PngDecoderTest.kt` palette 分支），不进控制台颜色路径，故无需索引映射。
//! - **样式**：旧接口 [`StyleRun`] 的 `{ at, kind, color, extra }` 保留不动；
//!   B2 在尾部追加 `len`（0 = 到下一个 run / 行尾）、`bg`、`style_mask`
//!   （见 [`style_mask`]，位定义对齐 Kotlin `Grid` 的样式位：1=BOLD、2=ITALIC、
//!   4=STRIKE、8=UNDERLINE；注意 GDI+ `FontStyle` 位不同，映射必须显式）与
//!   `font_id`。
//! - **等待态**：[`WaitState`] 覆盖「等按键 / 等文本 / 等时间 / 等按钮」四类挂起
//!   （`AwaitingInput` 对应 `INPUT` 族等待；按钮等待是 `AwaitingButton`，配
//!   [`ConsoleView::buttons`] 集合）。
//! - **图形**：[`GfxBufferRef`] 只给尺寸/格式/`BlobId` 句柄/代次与摆位；像素归宿主。

/// 零拷贝大块（画面/大文本）的句柄。内核侧 `BlobId` 语义见契约 §2.5.2；
/// 呈现侧只透传，不解释。
pub type BlobId = u64;

/// 颜色编码（32 位 ARGB，`0xAARRGGBB`）。
///
/// 口径：
/// - `0x0000_0000` = **未设**（[`UNSET`](color::UNSET)）：行/片段/快照字段缺省时
///   继承上层默认（样式片段 → 行背景 → 快照默认色 → 合成器配置色）；`Default`
///   零初始化天然就是未设。
/// - 合成器落笔统一走 [`resolve`](color::resolve)：显式 alpha（含 `0x7f` 半透明，
///   如 `TEXT_BGC` 透明度换算）原样保留；旧 24 位 `0xRRGGBB`（alpha=0）按 Emuera
///   `SETCOLOR` 三分量口径补 `0xFF`。[`opaque`](color::opaque) 仍保留给「强制不透明」
///   的显式场景（会丢弃原 alpha）。
/// - present 自身**不做像素混合**：ARGB 原样写进 FrameIR 命令颜色位，由 canvas/后端
///   按 alpha 字节做 premultiplied alpha 混合（`canvas/src/lib.rs` `push_inst`）。
/// - [`DEFAULT_FORE`](color::DEFAULT_FORE) = Emuera `Config.ForeColor` 默认
///   `192,192,192`；[`DEFAULT_BACK`](color::DEFAULT_BACK) 默认黑。
pub mod color {
    /// 未设哨兵（alpha=0 的透明黑，正常不透明色永远不会等于它）。
    pub const UNSET: u32 = 0x0000_0000;
    /// Emuera `Config.ForeColor` 出厂值 `Color.FromArgb(192,192,192)`。
    pub const DEFAULT_FORE: u32 = 0xFFC0_C0C0;
    /// 默认背景（黑）。
    pub const DEFAULT_BACK: u32 = 0xFF00_0000;
    /// 不透明 alpha 字节。
    pub const OPAQUE: u32 = 0xFF00_0000;

    /// 给 `0xRRGGBB` 或 `0xAARRGGBB` 强制补不透明 alpha（低 24 位 RGB 原样，丢弃原 alpha）。
    pub const fn opaque(rgb: u32) -> u32 {
        OPAQUE | (rgb & 0x00FF_FFFF)
    }

    /// 合成器落笔口径：**保留显式 alpha**，旧 24 位 RGB 按不透明补 `0xFF`。
    ///
    /// - [`UNSET`]（`0x0000_0000`）原样返回（调用方通常先经 [`is_set`] 守卫）；
    /// - alpha 字节非 0（含 `0x7f` 半透明、`0xFF` 不透明）→ 原样保留，不强制 255；
    /// - alpha 字节为 0 但 RGB 非 0（`0x00RRGGBB`，Emuera `SETCOLOR` 三分量旧口径）
    ///   → 补 `0xFF` 成不透明 ARGB，保持既有不透明用例行为。
    ///
    /// 注意：`0x00RRGGBB` 无法区分「旧 24 位 RGB」与「显式 alpha=0 全透明」；需要全透明
    /// 时生产者应给 [`UNSET`]（不发矩形/文本），而非 `0x00RRGGBB`。present 不 blend，
    /// alpha 原样进入 FrameIR；canvas 侧取 `a = (color>>24)/255 * group_alpha` 并以
    /// `PREMULTIPLIED_ALPHA_BLENDING` 混合。
    #[must_use]
    pub const fn resolve(c: u32) -> u32 {
        if c == UNSET || (c >> 24) != 0 {
            c
        } else {
            OPAQUE | (c & 0x00FF_FFFF)
        }
    }

    /// 三分量 `(r,g,b)` 组装不透明 ARGB（Emuera `SETCOLOR` 三分量形）。
    pub const fn from_rgb(r: u8, g: u8, b: u8) -> u32 {
        OPAQUE | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
    }

    /// 是否已设（非 [`UNSET`]）。
    pub const fn is_set(c: u32) -> bool {
        c != UNSET
    }

    /// 取低 24 位 RGB。
    pub const fn rgb24(c: u32) -> u32 {
        c & 0x00FF_FFFF
    }

    /// 取 alpha 字节。
    pub const fn alpha(c: u32) -> u8 {
        (c >> 24) as u8
    }

    /// 是否完全不透明。
    pub const fn is_opaque(c: u32) -> bool {
        (c >> 24) == 0xFF
    }
}

/// `StyleRun::kind` 的标签表。
///
/// `COLOR` = 通用颜色/样式片段（新代码一律用它，字段都生效）；`BOLD` /
/// `ITALIC` / `UNDERLINE` 是旧单属性 kind，仍可识别并折算进 [`style_mask`]。
pub mod style_kind {
    pub const COLOR: u8 = 1;
    pub const BOLD: u8 = 2;
    pub const ITALIC: u8 = 3;
    pub const UNDERLINE: u8 = 4;
    /// 完整样式快照：`color`/`bg`/`style_mask`/`font_id` 全部为绝对值，
    /// 即使为 `UNSET`/`0` 也覆盖此前状态（用于关闭粗体、恢复默认色等）。
    pub const EXPLICIT: u8 = 5;
}

/// `StyleRun::style_mask` 位定义（对齐 Kotlin `Grid` 样式位）。
pub mod style_mask {
    pub const BOLD: u8 = 1;
    pub const ITALIC: u8 = 2;
    pub const STRIKE: u8 = 4;
    pub const UNDERLINE: u8 = 8;
}

/// 一行 HTML 内联 `<img>` 的透传记录（vm-host `ConsoleImageRef` 的 present 侧副本；
/// present 与内核零耦合，不引用 vm-host 类型）。
///
/// 尺寸/偏移为脚本原始解析值；`*_is_px` 标记对应 C# `MixedNum.isPx`：`true` = px 像素态，
/// `false` = 百分比态。数值到物理像素的换算（缺省高=行高、缺省宽按纵横比、非 px 按字号/行高
/// 折）归 session/compose，本结构只透传线索，不解释像素口径。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConsoleImage {
    pub src: String,
    pub src_b: Option<String>,
    pub src_m: Option<String>,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub z: i32,
    pub h_is_px: bool,
    pub w_is_px: bool,
    pub y_is_px: bool,
    /// 缺图回落文本（重建 `<img …>`；vm-host `ConsoleImageRef.alt` 透传）。
    pub alt: String,
}

/// 一行文本的样式片段。
///
/// 字段语义：
/// - `at`：本片段起点，该行 **UTF-16 code unit** 偏移（越界 = 无效片段）。
/// - `len`：片段覆盖的 UTF-16 code unit 数；`0` = 尾部片段（一直到下一个
///   同起点之后的 run 或行尾），兼容旧数据只填 `at` 的写法。
/// - `color`：前景 ARGB；[`color::UNSET`] = 继承默认前景。
/// - `bg`：背景 ARGB；[`color::UNSET`] = 继承行背景（[`TextLine::background`]）
///   / 快照默认背景。
/// - `style_mask`：粗体/斜体/删除线/下划线位组合（见 [`style_mask`]）。
/// - `font_id`：字体句柄，`0` = 合成器配置的 `font_family` 派生 id。
/// - `extra`：保留位（旧字段，原样透传）。
/// - `kind`：旧标签，见 [`style_kind`]。
///
/// 区间求值见 `rusera-present::compose::resolve_line_spans`：按 `(at, 原序)`
/// 排序，区间覆盖「最后一个 `at <= 区间起点 < 片段终点` 的 run」。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StyleRun {
    pub at: u32,
    pub kind: u8,
    pub color: u32,
    pub extra: u32,
    pub len: u32,
    pub bg: u32,
    pub style_mask: u8,
    pub font_id: u32,
}

impl StyleRun {
    /// 旧构造器：从 `at` 到下一个 run / 行尾的前景颜色片段。
    pub const fn color(at: u32, color: u32) -> Self {
        StyleRun {
            at,
            kind: style_kind::COLOR,
            color,
            extra: 0,
            len: 0,
            bg: color::UNSET,
            style_mask: 0,
            font_id: 0,
        }
    }

    /// 显式区间构造器：`[at, at+len)`，`fg/bg` 可为 [`color::UNSET`] 继承。
    pub const fn span(at: u32, len: u32, fg: u32, bg: u32, mask: u8, font_id: u32) -> Self {
        StyleRun {
            at,
            kind: style_kind::COLOR,
            color: fg,
            extra: 0,
            len,
            bg,
            style_mask: mask,
            font_id,
        }
    }

    /// 显式完整样式快照：未设颜色/`mask=0`/`font_id=0` 表示「显式回到默认」，
    /// 不继承前一段。适用于内核逐块给出的完整当前样式。
    pub const fn explicit(at: u32, len: u32, fg: u32, bg: u32, mask: u8, font_id: u32) -> Self {
        StyleRun {
            at,
            kind: style_kind::EXPLICIT,
            color: fg,
            extra: 0,
            len,
            bg,
            style_mask: mask,
            font_id,
        }
    }

    pub const fn with_bg(mut self, bg: u32) -> Self {
        self.bg = bg;
        self
    }

    pub const fn with_mask(mut self, mask: u8) -> Self {
        self.style_mask = mask;
        self
    }

    pub const fn with_font(mut self, font_id: u32) -> Self {
        self.font_id = font_id;
        self
    }

    /// 片段终点（UTF-16 偏移）；尾部片段（`len == 0`）返回 `None`。
    pub const fn end(&self) -> Option<u32> {
        if self.len == 0 {
            None
        } else {
            Some(self.at.saturating_add(self.len))
        }
    }
}

/// 一行控制台文本：`units` 为 UTF-16 code unit 序列 + 样式片段表。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextLine {
    pub units: Vec<u16>,
    pub style_runs: Vec<StyleRun>,
    /// 整行背景色（`TEXT_BGC` / 行底色）；[`color::UNSET`] = 无行底色。
    pub background: u32,
    /// 行对齐：`0`=左（缺省）、`1`=居中、`2`=靠右。仅作用于本行文本段的水平偏移；
    /// 面板行与按钮命中盒不消费此字段。
    pub alignment: u8,
    /// 本行内联 `<img>` 透传记录（顺序 = 出现顺序；不占正文段）。
    pub images: Vec<ConsoleImage>,
}

impl TextLine {
    /// 空行。
    pub fn new() -> Self {
        Self::default()
    }

    /// 从 Rust 字符串构造一行（UTF-16 编码）。
    pub fn from_str(text: &str) -> Self {
        TextLine {
            units: text.encode_utf16().collect(),
            style_runs: Vec::new(),
            background: color::UNSET,
            alignment: 0,
            images: Vec::new(),
        }
    }

    /// 无损转回 Rust 字符串（孤立代理项折成 U+FFFD）。
    pub fn text(&self) -> String {
        String::from_utf16_lossy(&self.units)
    }

    /// UTF-16 code unit 数。
    pub fn len_units(&self) -> usize {
        self.units.len()
    }

    pub fn is_empty(&self) -> bool {
        self.units.is_empty() && self.style_runs.is_empty()
    }

    /// 追加一段 UTF-16 文本（Text 块语义：同一行内续写）。
    pub fn push_units(&mut self, units: &[u16]) {
        self.units.extend_from_slice(units);
    }

    /// 追加一段 UTF-8 文本（直接编码为 UTF-16 code unit 续写，不分配临时 `Vec<u16>`）。
    pub fn push_str(&mut self, text: &str) {
        self.units.extend(text.encode_utf16());
    }

    /// 设整行背景色（链式；`color::UNSET` 清除）。
    pub fn with_background(mut self, bg: u32) -> Self {
        self.background = bg;
        self
    }

    /// 追加一段带样式的文本：自动在末尾 `push_units` 并登记一条 `StyleRun`
    /// （`len == 0` 时补成该段 UTF-16 长度；`at` 强制为写入点）。
    pub fn push_styled(&mut self, text: &str, style: StyleRun) {
        let units: Vec<u16> = text.encode_utf16().collect();
        self.push_styled_units(&units, style);
    }

    /// 追加 UTF-16 code unit（保留孤立代理），不经过有损字符串往返。
    pub fn push_styled_units(&mut self, units: &[u16], style: StyleRun) {
        let at = self.units.len() as u32;
        let n = units.len() as u32;
        let mut s = style;
        s.at = at;
        if s.len == 0 {
            s.len = n;
        }
        self.units.extend_from_slice(&units);
        self.style_runs.push(s);
    }
}

/// 内核等待态（契约 §2.5.3 / §2.6.2 `wait_state`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitState {
    /// 尚未调用或上一调用已返回后空闲（无挂起）。
    Idle,
    /// 正在执行（有步进预算但未结束）。
    Running,
    /// 等待输入（`Awaiting::Input`；`INPUT` 通用输入）。
    AwaitingInput,
    /// 等待时间点（`Awaiting::Time { until_ms }`）。
    AwaitingTime { until_ms: u64 },
    /// 已返回（脚本结束或 `RETURN`）。
    Returned,
    /// 等任意键（Emuera `WAITANYKEY` / `WAIT` 的按键形）。
    AwaitingAnyKey,
    /// 等文本输入（`INPUTS` / 带超时的文本输入）。
    AwaitingText { max_len: u32, timeout_ms: u64 },
    /// 等数值输入（`INPUT` 数值形，`min..=max`；`timeout_ms == 0` = 无超时）。
    AwaitingNumber { min: i64, max: i64, timeout_ms: u64 },
    /// 等按钮（`BINPUT`/`BINPUTS`/`ONEBINPUT`/`ONEBINPUTS` 按钮族挂起；按钮表见
    /// [`ConsoleView::buttons`]。4.981 无 `WAITBUTTON` 语句，按钮等待走 BINPUT 族）。
    AwaitingButton,
}

impl Default for WaitState {
    fn default() -> Self {
        WaitState::Idle
    }
}

impl WaitState {
    /// 是否处于任意一种「等玩家/等时间」挂起。
    pub fn is_waiting(self) -> bool {
        matches!(
            self,
            WaitState::AwaitingInput
                | WaitState::AwaitingTime { .. }
                | WaitState::AwaitingAnyKey
                | WaitState::AwaitingText { .. }
                | WaitState::AwaitingNumber { .. }
                | WaitState::AwaitingButton
        )
    }

    /// 是否在等输入（任意按键/文本/数值/按钮，不含等时间）。
    pub fn is_awaiting_input(self) -> bool {
        matches!(
            self,
            WaitState::AwaitingInput
                | WaitState::AwaitingAnyKey
                | WaitState::AwaitingText { .. }
                | WaitState::AwaitingNumber { .. }
                | WaitState::AwaitingButton
        )
    }

    /// 超时时刻（若该等待态带超时；`timeout_ms == 0` 视作无超时）。
    /// 绝对截止时刻（仅 `AwaitingTime`）：返回 `until_ms`（同一时间轴，毫秒）。
    pub fn deadline_ms(self) -> Option<u64> {
        match self {
            WaitState::AwaitingTime { until_ms } => Some(until_ms),
            _ => None,
        }
    }

    /// 相对剩余时长上限（仅 `AwaitingText` / `AwaitingNumber`）：`timeout_ms == 0` = 无超时。
    /// 与 [`Self::deadline_ms`] 分开：一个是绝对时刻，一个是相对时长，量纲不再混在同一方法。
    pub fn limit_ms(self) -> Option<u64> {
        match self {
            WaitState::AwaitingText { timeout_ms, .. }
            | WaitState::AwaitingNumber { timeout_ms, .. } => {
                if timeout_ms > 0 {
                    Some(timeout_ms)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// 稳定标签（报告/对拍用）。
    pub fn tag(self) -> &'static str {
        match self {
            WaitState::Idle => "Idle",
            WaitState::Running => "Running",
            WaitState::AwaitingInput => "AwaitingInput",
            WaitState::AwaitingTime { .. } => "AwaitingTime",
            WaitState::Returned => "Returned",
            WaitState::AwaitingAnyKey => "AwaitingAnyKey",
            WaitState::AwaitingText { .. } => "AwaitingText",
            WaitState::AwaitingNumber { .. } => "AwaitingNumber",
            WaitState::AwaitingButton => "AwaitingButton",
        }
    }
}

/// 输入类型（对齐 Kotlin `InputRequest.InputType`：`Generic / Int / Str`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InputKind {
    #[default]
    Generic,
    Int,
    Str,
}

/// 输入形态（对齐 Kotlin `InputRequest.InputForm`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InputForm {
    /// 普通输入框（`INPUT` / `INPUTS`）。
    #[default]
    Value,
    /// 单键回车式（`INPUT` 1 字/回车结束）。
    EnterKey,
    /// 任意键（`TINPUT` 系）。
    AnyKey,
    /// 弃权/空输入。
    Void,
    /// 任意值。
    AnyValue,
    /// 原始鼠标键。
    PrimitiveMouseKey,
    /// 按钮选择。
    Button,
}

/// 一次输入请求详情（对齐 Kotlin `InputRequest`）。
///
/// 缺省值对齐「普通文本输入」：`kind = Generic`、`form = Value`、
/// `macro_enabled = true`（Kotlin oracle 缺省：`InputSink.kt:86` `macroEnabled: Boolean = true`、
/// `ExecContext.kt:371` `inputMacroEnabled = true`；ENABLE/DISABLE_INPUT_MACRO 经
/// `StatementExecutor.kt:631` 随请求覆盖，desktop 投影接线时由 runtime 实测值下发）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputRequest {
    pub kind: InputKind,
    pub form: InputForm,
    pub one_input: bool,
    pub has_default: bool,
    pub default_int: i64,
    pub default_str: String,
    /// 限时（毫秒，`None` = 不限时）；原版 `TimeLimit` 秒数 ×1000。
    pub time_limit_ms: Option<u64>,
    pub display_time: bool,
    pub time_up_message: String,
    pub mouse_input: bool,
    pub script_line: Option<u64>,
    pub macro_enabled: bool,
    pub no_focus: bool,
}

impl Default for InputRequest {
    fn default() -> Self {
        InputRequest {
            kind: InputKind::Generic,
            form: InputForm::Value,
            one_input: false,
            has_default: false,
            default_int: 0,
            default_str: String::new(),
            time_limit_ms: None,
            display_time: false,
            time_up_message: String::new(),
            mouse_input: false,
            script_line: None,
            macro_enabled: true,
            no_focus: false,
        }
    }
}

impl InputRequest {
    /// 行式输入草稿是否可编辑（`INPUT`/`INPUTS`/`INPUTANY` 的 Value 形态）。
    /// EnterKey/AnyKey/Button/PrimitiveMouseKey/Void 不产生控制台草稿行，保持原画面。
    pub fn accepts_draft(&self) -> bool {
        matches!(self.form, InputForm::Value | InputForm::AnyValue)
    }

    /// 控制台输入草稿的可见正文（**不含**尾随 `_` 光标）；不可编辑形态返回 `None`。
    ///
    /// 口径与 desktop host 行缓冲一致（`translate_queue_event` 的 `line_buf` +
    /// `input_request_for` 投影）：
    /// - `Generic` / `Str`（文本/字符串）：直接显示 `default_str`（原始行缓冲，保留键入的
    ///   前导零/符号/未完成组合，不做解析或裁剪）；`has_default=false` 即空草稿；
    /// - `Int`（数字行）：优先显示原始 `default_str`（用户可能正在输入 `"-"`/`"04"`）；
    ///   原始缓冲为空但 `has_default=true` 时回落 `default_int` 的十进制文本（程序给默认值）；
    /// - 空草稿也返回 `Some("")`，由合成器绘制独立的光标 `_`，确认仍在等待输入。
    pub fn draft_display_text(&self) -> Option<String> {
        if !self.accepts_draft() {
            return None;
        }
        let mut out = String::new();
        match self.kind {
            InputKind::Int => {
                if !self.default_str.is_empty() {
                    out.push_str(&self.default_str);
                } else if self.has_default {
                    out.push_str(&self.default_int.to_string());
                }
            }
            InputKind::Generic | InputKind::Str => {
                if self.has_default || !self.default_str.is_empty() {
                    out.push_str(&self.default_str);
                }
            }
        }
        Some(out)
    }
}

/// 按钮取值（`ConsoleButton` 的 `value`；对齐 Kotlin 的 Int/String 两形）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ButtonValue {
    Int(i64),
    Str(String),
}

impl Default for ButtonValue {
    fn default() -> Self {
        ButtonValue::Int(0)
    }
}

/// 控制台按钮（`PRINTBUTTON`/`PRINTBUTTONC` 定义；`BINPUT` 族等待命中）。
///
/// `line` = `ConsoleView::lines` 下标；`start_col` / `end_col` = 该行 UTF-16
/// code unit 列区间 `[start, end)`；`group_id` = 单选组（`< 0` = 不分组）。
///
/// 焦点/按下两态来自控制台侧的选中与指针命中（C# `ConsoleButtonString.cs:319-320`：
/// `isFocus = ButtonIsSelected`、`isSelecting = ButtonIsPointing`），快照本身不持有
/// 指针状态；宿主装配时按当前选中/指向按钮回填这两个标志。默认 `false` = 普通文字态
/// （原版按钮非按下不铺底色，锚 `render/.../view/RunChrome.kt:45`）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConsoleButton {
    pub value: ButtonValue,
    pub label: String,
    pub line: u32,
    pub start_col: u32,
    pub end_col: u32,
    pub group_id: i32,
    /// 按钮文字颜色（焦点态字色，`0` = 继承所在行；对齐 Kotlin `TextRun.focusFore` /
    /// 原版 `StringStyle.ButtonColor`，`KernelModels.kt:306-311`）。
    pub color: u32,
    /// 选中（焦点）态：原版 `ButtonIsSelected` 命中时此按钮字色切到 [`color`](Self::color)。
    pub focused: bool,
    /// 指向/按下态：原版 `ButtonIsPointing` 命中时铺半透明白底色（锚
    /// `RunChrome.kt:33` 的 `PRESSED_BACK = 0x66FFFFFF`）。
    pub pressed: bool,
    /// 内嵌图片按钮的图段像素盒（画布坐标 `[x,y,w,h]`；`None` = 整行带可点，
    /// 文本按钮默认口径；C# 图钮对应 `CBG_SetButtonImage` 的 x/y/图段，
    /// `EmueraConsole.cs:666`）。
    pub image_box: Option<[i32; 4]>,
    /// 图段图形缓冲句柄（宿主 blob；命中几何不解析像素，仅随快照透传/观测）。
    pub image_blob: Option<BlobId>,
}

impl ConsoleButton {
    /// 带内嵌图片段的按钮：命中盒改用图段像素矩形（画布坐标），而非整行带。
    pub fn with_image_box(mut self, image_box: [i32; 4], image_blob: BlobId) -> Self {
        self.image_box = Some(image_box);
        self.image_blob = Some(image_blob);
        self
    }
}

/// 文本光标：`line` 为 `ConsoleView::lines` 的下标，`column` 为 UTF-16 偏移。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    pub line: u32,
    pub column: u32,
}

/// 滚动状态。
///
/// - `top_line`：可视区首行下标（`follow_tail == false` 时的锚点）。
/// - `follow_tail`：默认 `true` = 尾部跟随（能放多少行就显示最近多少行，
///   与旧合成器行为一致）；`false` = 从 `top_line` 开始固定窗口。
/// - `line_height_px` / `viewport_height_px`：渲染侧量出的行高/视口高
///   （`0` = 未量，由合成器配置兜底）。
/// - `total_lines`：已滚过的总行数（快照时刻的 `lines.len()`，仅作观测）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollState {
    pub top_line: u32,
    pub follow_tail: bool,
    pub line_height_px: u32,
    pub viewport_height_px: u32,
    pub total_lines: u32,
}

impl Default for ScrollState {
    fn default() -> Self {
        ScrollState {
            top_line: 0,
            follow_tail: true,
            line_height_px: 0,
            viewport_height_px: 0,
            total_lines: 0,
        }
    }
}

/// 控制台视图（B2 补齐：光标、等待态、滚动、输入请求、按钮集合、默认色）。
///
/// `default_fore` / `default_back`：`color::UNSET` = 用合成器配置色
/// （[`ComposerConfig`](crate::compose::ComposerConfig)）；内核投影时应填
/// Emuera 现状值（前景默认 `Config.ForeColor` = [`color::DEFAULT_FORE`]，
/// 背景默认 [`color::DEFAULT_BACK`]）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleView {
    pub lines: Vec<TextLine>,
    pub cursor: Cursor,
    pub wait_state: WaitState,
    pub scroll_state: ScrollState,
    /// 当前挂起的输入请求详情（`None` = 无）。
    pub input: Option<InputRequest>,
    /// 当前按钮集合（按钮等待时供命中/绘制）。
    pub buttons: Vec<ConsoleButton>,
    /// 默认前景色；`color::UNSET` = 用合成器配置色。
    pub default_fore: u32,
    /// 默认背景色；`color::UNSET` = 用合成器配置色。
    pub default_back: u32,
}

impl Default for ConsoleView {
    fn default() -> Self {
        ConsoleView {
            lines: Vec::new(),
            cursor: Cursor::default(),
            wait_state: WaitState::default(),
            scroll_state: ScrollState::default(),
            input: None,
            buttons: Vec::new(),
            default_fore: color::UNSET,
            default_back: color::UNSET,
        }
    }
}

/// 图形缓冲像素格式编码（本端口 blob 线格式的**本地稳定标签**，非上游数值枚举：
/// Kotlin 宿主侧用 `PixelFormat.Format32bppArgb` 与 BGRA 字节布局表达，没有与
/// 0/1/2 对应的 `fmt` 整数枚举；BGRA 字节序锚 `GraphicsBuffer.kt:1616/1750`）。
pub mod gfx_format {
    pub const RGBA8: u8 = 0;
    pub const BGRA8: u8 = 1;
    pub const R8: u8 = 2;
    /// 单像素字节数（未知格式按 4 字节算，`blob` 长度校验仍以 `w*h*4` 为准）。
    pub const fn bytes_per_pixel(fmt: u8) -> usize {
        match fmt {
            R8 => 1,
            _ => 4,
        }
    }
}

/// 图形部件类别（present 侧分类标签；C# 可核验对应物为 CBG 背景部件
/// `ClientBackGroundImage.zdepth`，`EmueraConsole.cs:45` 与 `:623-669`；
/// ImageLayer/OutOfBounds 为桌面投影预留分类，生产者未填前保持 Unknown）。
///
/// 默认 [`GfxComponentKind::Unknown`] = 旧快照无分类，合成器保持「文本先发射、
/// gfx 后发射」的旧画笔序；生产者补齐类别/父行/深度后，合成器按
/// `(z, parent_line, kind, id)` 稳定排序。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GfxComponentKind {
    /// 未分类（旧快照/纯纹理 quad）。
    #[default]
    Unknown,
    /// 普通图片层（ImageLayer）。
    ImageLayer,
    /// 背景部件（CBG）。
    Cbg,
    /// 越界/裁切部件。
    OutOfBounds,
}

/// 图形缓冲引用（契约 §2.6.2 `GfxBufferRef`，B2 补摆位/可见/透明度）。
///
/// 像素本体不由本结构携带：`blob` 是宿主/Kotlin 侧的大块句柄（如 GDI 位图
/// 缓存/`GraphicBuffer` 像素数组），由 [`GfxBlobSource`](crate::compose::GfxBlobSource)
/// 解析成 RGBA8 字节。`generation` 递增表示同一 `id` 的内容换了代。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GfxBufferRef {
    pub id: u32,
    pub w: u32,
    pub h: u32,
    /// 像素格式，见 [`gfx_format`]。
    pub fmt: u8,
    /// 像素载荷句柄（`None` = 纯色/空缓冲，不画）。
    pub blob: Option<BlobId>,
    /// 内容代次（同一 `id` 换内容时递增）。
    pub generation: u64,
    /// 目标左上角（逻辑画布像素，相对画布原点）。
    pub x: i32,
    pub y: i32,
    /// 层序/深度（大在上；合成器只透传给 `QuadInst.z`，并作为排序主键）。
    pub z: i16,
    /// 部件类别（默认 Unknown；见 [`GfxComponentKind`]）。
    pub kind: GfxComponentKind,
    /// 父行下标（部件绑定的控制台行；`None` = 无父行/独立图层）。
    pub parent_line: Option<u32>,
    pub visible: bool,
    /// 不透明度（0..=255；255 = 全不透明）。透传到 quad 颜色高字节。
    pub alpha: u8,
    /// 目标绘制尺寸（像素；`0` = 用 `w` / `h` 原尺寸）。
    ///
    /// 对齐 C# `GDRAWG`：目标矩形宽高独立于源矩形（`GraphicsImage.cs:522-534`，
    /// `destRect` 与 `srcRect` 分开传入 `DrawBitmap`）。
    pub dw: u32,
    pub dh: u32,
    /// 源子矩形 `[x, y, w, h]`（像素，相对缓冲左上角；全 0 = 整张）。
    ///
    /// 对齐 C# `GDRAWG` 的 `srcRect`（`GraphicsImage.cs:525-534`）。子矩形越出
    /// 缓冲范围（`x + w > 缓冲宽` 等）时该缓冲不画（不越界读像素）。
    pub src_rect: [u32; 4],
    /// 画布空间裁剪矩形 `[x0, y0, x1, y1]`（像素；`x1 <= x0 || y1 <= y0` = 不裁剪）。
    ///
    /// 对齐 C# `GDRAWG` 可选裁剪参数转成的 `srcRect`/`destRect` 求交
    /// （`GraphicsImage.cs:539-560` 带 CM 版）；透传到 `QuadInst.clip`。
    pub clip: [i32; 4],
    /// 混合模式字节（透传到 `QuadInst.blend`）。
    ///
    /// FrameIR 契约里这个字节是**渐变终点 alpha**（Kotlin `FrameIr.kt:692`：
    /// “blend 字节 = 终点 alpha（0..255）—— v1 四边形布局里的预留字节，渐变之外恒 0”）；
    /// 独立纹理/图集 quad 不消费它。本端口目前没有 normal/add/sub 逐 quad 混合枚举
    /// （canvas 管线唯一混合方程是 premultiplied alpha，加色只走组标志，见
    /// `canvas/src/shader.wgsl:180-194`）；非 0 落在此字段是未定义态，交由 canvas 记账。
    pub blend: u8,
}

impl Default for GfxBufferRef {
    fn default() -> Self {
        GfxBufferRef {
            id: 0,
            w: 0,
            h: 0,
            fmt: gfx_format::RGBA8,
            blob: None,
            generation: 0,
            x: 0,
            y: 0,
            z: 0,
            kind: GfxComponentKind::Unknown,
            parent_line: None,
            visible: false,
            alpha: 255,
            dw: 0,
            dh: 0,
            src_rect: [0, 0, 0, 0],
            clip: [0, 0, 0, 0],
            blend: 0,
        }
    }
}

/// 内核显示快照（契约 §2.6.2 `DisplaySnapshot`，B2 补齐）。
///
/// - `generation`：内容代次，**只在可见内容变化时单调递增**（由 [`DisplayState`]
///   或内核侧会话泵保证）；`0` = 空/初始。
/// - `pending_present`：内核认为需要重画；`needs_present() = pending_present &&
///   generation > presented_generation`（`pending_present` 为真但代次已呈现过
///   则不重复画）。
/// - `presented_generation`：宿主最近一次接受呈现的代次（0 = 未呈现过）。
/// - `now_ms`：快照时刻的单调时钟（毫秒；光标闪烁/动画由它驱动，确定性）。
/// - `canvas_width` / `canvas_height`：逻辑画布尺寸（0 = 用合成器配置）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplaySnapshot {
    pub generation: u64,
    pub console: ConsoleView,
    pub gfx: Vec<GfxBufferRef>,
    pub pending_present: bool,
    pub presented_generation: u64,
    pub now_ms: u64,
    pub canvas_width: u32,
    pub canvas_height: u32,
}

impl DisplaySnapshot {
    /// 空快照（generation = 0）。
    pub fn empty() -> Self {
        Self::default()
    }

    /// 是否应触发一次呈现：内核置了 `pending_present` 且代次领先于已呈现代次。
    pub fn needs_present(&self) -> bool {
        self.pending_present && self.generation > self.presented_generation
    }

    /// 覆写快照时钟（链式）。
    pub fn with_now(mut self, now_ms: u64) -> Self {
        self.now_ms = now_ms;
        self
    }

    /// 标记录入代次已呈现：`presented_generation` 取较大值；若追平
    /// `generation` 则清 `pending_present`。返回是否发生了变化。
    pub fn mark_presented_in(&mut self, generation: u64) -> bool {
        let mut changed = false;
        if generation > self.presented_generation {
            self.presented_generation = generation;
            changed = true;
        }
        if self.pending_present && self.presented_generation >= self.generation {
            self.pending_present = false;
            changed = true;
        }
        changed
    }
}

/// 呈现数据源：实现者（通常是会话泵）把内核状态投影成本快照；
/// 呈现后端（wgpu 等）只认这个 trait，不认内核。
pub trait DisplaySource {
    /// 当前显示代次（单调递增）。
    fn generation(&self) -> u64;
    /// 取一份完整快照。泵所有者线程调用；渲染线程不得直接调用内核。
    fn snapshot(&self) -> DisplaySnapshot;

    /// 取带指定确定性时钟的快照：默认把 `snapshot().now_ms` 覆成 `now_ms`。
    /// 需要按时刻推演光标闪烁/动画的宿主走这一口。
    fn snapshot_at(&self, now_ms: u64) -> DisplaySnapshot {
        let mut s = self.snapshot();
        s.now_ms = now_ms;
        s
    }

    /// 数据源侧当前时钟（毫秒；无时钟源返回 `0`）。
    fn now_ms(&self) -> u64 {
        0
    }
}

/// 快照累加器（B2 状态机）：内核/会话泵把控制台动作累积成一份
/// [`DisplaySnapshot`]，**只在可见内容变化时**递增 `generation` 并置
/// `pending_present`。
///
/// 规则：
/// - 任一 mutator 实际改了内容 ⇒ `generation = generation.saturating_add(1)`
///   （首次从 0 → 1）且 `pending_present = true`；
/// - 同值写入不算变化、不涨代次；
/// - 时钟（`set_now`）与 `mark_presented` 不改可见内容 ⇒ **不涨代次**；
///   `mark_presented(gen)` 追平 `generation` 时清 `pending_present`。
///
/// 这是给 `w2-session` 内核投影层与桌面 fake 的直接落点：内核 `rusera-vm-runtime`
/// 的 `DisplaySnapshot` 若已自带同名字段，可直接按本结构逐项对齐（见交付「需组长接线」）。
#[derive(Clone, Debug, Default)]
pub struct DisplayState {
    snapshot: DisplaySnapshot,
}

impl DisplayState {
    pub fn new() -> Self {
        Self::default()
    }

    /// 只读快照。
    pub fn snapshot(&self) -> &DisplaySnapshot {
        &self.snapshot
    }

    /// 取一份快照副本（`DisplaySource::snapshot` 的返回形）。
    pub fn snapshot_owned(&self) -> DisplaySnapshot {
        self.snapshot.clone()
    }

    fn bump(&mut self) {
        // 换代：wrapping + 跳过 0（0 保留给「从未呈现」的初始态；饱和加在 u64::MAX 会卡死）。
        let g = self.snapshot.generation.wrapping_add(1);
        self.snapshot.generation = if g == 0 { 1 } else { g };
        self.snapshot.pending_present = true;
    }

    /// 追加一整行（空行也给）。
    pub fn push_line(&mut self, line: TextLine) -> bool {
        self.snapshot.console.lines.push(line);
        self.bump();
        true
    }

    /// 在末行续写 UTF-16 文本（无行时先建空行）；空串不算变化。
    pub fn push_units(&mut self, units: &[u16]) -> bool {
        self.push_units_aligned(units, 0)
    }

    /// 在末行续写 UTF-16 文本，并在首块把该行填出时冻结行对齐
    /// （0=左 / 1=中 / 2=右，超出域钳到 0..=2）。后续续写块即使对齐回落 0 也不回覆，
    /// 避免同一逻辑行后半段把居中/靠右折回左对齐；对齐语义归本模型层，调用点只带块快照。
    pub fn push_units_aligned(&mut self, units: &[u16], align: i32) -> bool {
        if units.is_empty() {
            return false;
        }
        if self.snapshot.console.lines.is_empty() {
            self.snapshot.console.lines.push(TextLine::new());
        }
        let last = self
            .snapshot
            .console
            .lines
            .last_mut()
            .expect("just ensured");
        if last.is_empty() {
            last.alignment = align.clamp(0, 2) as u8;
        }
        let n = last.units.len() as u32;
        last.push_units(units);
        self.snapshot.console.cursor = Cursor {
            line: (self.snapshot.console.lines.len() - 1) as u32,
            column: n + units.len() as u32,
        };
        self.bump();
        true
    }

    /// 在末行续写一段文本（UTF-16 存储）。
    pub fn push_text(&mut self, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        let units: Vec<u16> = text.encode_utf16().collect();
        self.push_units(&units)
    }

    /// 在末行追加带样式片段的一段文本（自动建行、自动 `push_styled`）。
    pub fn push_styled(&mut self, text: &str, style: StyleRun) -> bool {
        self.push_styled_aligned(text, style, 0)
    }

    /// 在末行追加带样式片段的一段文本，并在首块冻结行对齐（口径见 [`push_units_aligned`]）。
    pub fn push_styled_aligned(&mut self, text: &str, style: StyleRun, align: i32) -> bool {
        let units: Vec<u16> = text.encode_utf16().collect();
        self.push_styled_units_aligned(&units, style, align)
    }

    /// 以 UTF-16 units 追加带样式文本；无 &str 往返，孤立代理原样保留。
    pub fn push_styled_units_aligned(
        &mut self,
        units: &[u16],
        style: StyleRun,
        align: i32,
    ) -> bool {
        if units.is_empty() {
            return false;
        }
        if self.snapshot.console.lines.is_empty() {
            self.snapshot.console.lines.push(TextLine::new());
        }
        let last = self
            .snapshot
            .console
            .lines
            .last_mut()
            .expect("just ensured");
        if last.is_empty() {
            last.alignment = align.clamp(0, 2) as u8;
        }
        last.push_styled_units(units, style);
        let column = last.units.len() as u32;
        self.snapshot.console.cursor = Cursor {
            line: (self.snapshot.console.lines.len() - 1) as u32,
            column,
        };
        self.bump();
        true
    }

    /// 换行（追加一个空行；`LineBufferConsoleSink::newline` 的模型化）。
    pub fn newline(&mut self) -> bool {
        self.snapshot.console.lines.push(TextLine::new());
        self.snapshot.console.cursor = Cursor {
            line: (self.snapshot.console.lines.len() - 1) as u32,
            column: 0,
        };
        self.bump();
        true
    }

    /// 清屏（清行/按钮/光标；默认色保留）。
    pub fn clear_console(&mut self) -> bool {
        let c = &mut self.snapshot.console;
        if c.lines.is_empty() && c.buttons.is_empty() && c.cursor == Cursor::default() {
            return false;
        }
        c.lines.clear();
        c.buttons.clear();
        c.cursor = Cursor::default();
        self.bump();
        true
    }

    /// 从尾部删除最多 `n` 条显示行（CLEARLINE 镜像；删除 0 行不算变化）。
    /// 删除后光标回落到新末行首列。
    pub fn remove_last_lines(&mut self, n: usize) -> bool {
        let c = &mut self.snapshot.console;
        if n == 0 || c.lines.is_empty() {
            return false;
        }
        let keep = c.lines.len().saturating_sub(n);
        c.lines.truncate(keep);
        // 删空后控制台无行：光标回到初始 (0,0)；非空时落到最后保留行行首。
        c.cursor = if keep == 0 {
            Cursor::default()
        } else {
            Cursor {
                line: (keep - 1) as u32,
                column: 0,
            }
        };
        self.bump();
        true
    }

    /// 就地替换第 `index` 行（重绘/逐行镜像；越界 = no-op）。
    pub fn replace_line(&mut self, index: usize, line: TextLine) -> bool {
        let Some(slot) = self.snapshot.console.lines.get_mut(index) else {
            return false;
        };
        if *slot == line {
            return false;
        }
        *slot = line;
        self.bump();
        true
    }

    /// 借用式就地更新第 `index` 行（如缺图 AltText 追加）：把行对象的可变借用交给闭包，
    /// 不存在整行 clone / 替身构造；存在即换代（闭包须产生实际修改，调用方按此约束使用）。
    /// 越界返回 `false` 且绝不换代；成功修改返回 `true`。
    pub fn edit_line<F: FnOnce(&mut TextLine)>(&mut self, index: usize, edit: F) -> bool {
        let Some(slot) = self.snapshot.console.lines.get_mut(index) else {
            return false;
        };
        edit(slot);
        self.bump();
        true
    }

    pub fn set_cursor(&mut self, cursor: Cursor) -> bool {
        if self.snapshot.console.cursor == cursor {
            return false;
        }
        self.snapshot.console.cursor = cursor;
        self.bump();
        true
    }

    pub fn set_wait_state(&mut self, wait: WaitState) -> bool {
        if self.snapshot.console.wait_state == wait {
            return false;
        }
        self.snapshot.console.wait_state = wait;
        self.bump();
        true
    }

    pub fn set_input(&mut self, input: Option<InputRequest>) -> bool {
        if self.snapshot.console.input == input {
            return false;
        }
        self.snapshot.console.input = input;
        self.bump();
        true
    }

    pub fn set_buttons(&mut self, buttons: Vec<ConsoleButton>) -> bool {
        if self.snapshot.console.buttons == buttons {
            return false;
        }
        self.snapshot.console.buttons = buttons;
        self.bump();
        true
    }

    pub fn set_scroll(&mut self, scroll: ScrollState) -> bool {
        if self.snapshot.console.scroll_state == scroll {
            return false;
        }
        self.snapshot.console.scroll_state = scroll;
        self.bump();
        true
    }

    pub fn set_default_colors(&mut self, fore: u32, back: u32) -> bool {
        let c = &mut self.snapshot.console;
        if c.default_fore == fore && c.default_back == back {
            return false;
        }
        c.default_fore = fore;
        c.default_back = back;
        self.bump();
        true
    }

    pub fn set_canvas_size(&mut self, w: u32, h: u32) -> bool {
        let s = &mut self.snapshot;
        if s.canvas_width == w && s.canvas_height == h {
            return false;
        }
        s.canvas_width = w;
        s.canvas_height = h;
        self.bump();
        true
    }

    /// 插入/替换一条图形缓冲（同 `id` 覆盖）；同内容不涨代次。
    pub fn put_gfx(&mut self, buf: GfxBufferRef) -> bool {
        let gfx = &mut self.snapshot.gfx;
        if let Some(slot) = gfx.iter_mut().find(|b| b.id == buf.id) {
            if *slot == buf {
                return false;
            }
            *slot = buf;
        } else {
            gfx.push(buf);
        }
        self.bump();
        true
    }

    /// 移除一条图形缓冲。
    pub fn remove_gfx(&mut self, id: u32) -> bool {
        let gfx = &mut self.snapshot.gfx;
        let before = gfx.len();
        gfx.retain(|b| b.id != id);
        if gfx.len() == before {
            return false;
        }
        self.bump();
        true
    }

    /// 推进/覆写快照时钟（**不涨代次**：时钟不改可见内容）。
    pub fn set_now(&mut self, now_ms: u64) {
        self.snapshot.now_ms = now_ms;
    }

    /// 宿主回报 `generation` 已呈现（不涨代次；追平时清 `pending_present`）。
    pub fn mark_presented(&mut self, generation: u64) -> bool {
        self.snapshot.mark_presented_in(generation)
    }

    /// 当前是否待呈现。
    pub fn pending_present(&self) -> bool {
        self.snapshot.needs_present()
    }
}

impl DisplaySource for DisplayState {
    fn generation(&self) -> u64 {
        self.snapshot.generation
    }

    fn snapshot(&self) -> DisplaySnapshot {
        self.snapshot.clone()
    }

    fn now_ms(&self) -> u64 {
        self.snapshot.now_ms
    }
}

impl DisplaySource for DisplaySnapshot {
    fn generation(&self) -> u64 {
        self.generation
    }

    fn snapshot(&self) -> DisplaySnapshot {
        self.clone()
    }

    fn now_ms(&self) -> u64 {
        self.now_ms
    }
}

#[cfg(test)]
mod image_carrier_tests {
    use super::*;

    #[test]
    fn text_line_carries_console_image_records() {
        let mut line = TextLine::from_str("x");
        let img = ConsoleImage {
            src: "A".into(),
            alt: "<img src='A'>".into(),
            ..ConsoleImage::default()
        };
        line.images.push(img.clone());
        assert_eq!(line.images.len(), 1);
        assert_eq!(line.images[0], img);
        // 透传记录不占正文段：行文本保持不变。
        assert_eq!(line.text(), "x");
    }
}
