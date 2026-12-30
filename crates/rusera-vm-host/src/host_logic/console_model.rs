//! `core/host/LineBufferConsoleSink.kt` 数据模型（:316-527）的 headless 等价结构。
//!
//! 只落控制台**显示/选项快照**所需的不可变数据：段、按钮、HTML 选项、显示行、定位视图、
//! 选项快照与输入等待最小请求。完整 `ConsoleOption`（ConsoleOptions.kt）与 `InputRequest`
//! （输入端口，L3 面）不在本 crate 伪造；这里的 [`ConsoleWaitRequest`] 仅承载 console 侧
//! 世代/选项/提示，供 `HostConsole` 快照与测试，不造输入引擎桩。
//!
//! 锚：`LineBufferConsoleSink.kt:316`（Kind）、`:331`（Segment）、`:358`（Button）、
//! `:425`（HtmlOption）、`:489`（DisplayLine）、`:519`（PlacedSegment）、`:527`（PlacedButton）。

use crate::host_logic::console_options::OptionOrigin;

/// 段种类（`LineBufferConsoleSink.kt:316`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SegmentKind {
    #[default]
    Text,
    Button,
    Plain,
    Html,
    Error,
}

/// 行对齐快照（`ALIGNMENT`；0=左、1=中、其余=右，`LineBufferConsoleSink.kt:495`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// 按钮/选项值：原版 `Any` 只分派 Long 或 String（`LineBufferConsoleSink.kt:1558-1559`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ButtonValue {
    Int(i64),
    Str(String),
}

impl ButtonValue {
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            ButtonValue::Int(v) => Some(*v),
            ButtonValue::Str(_) => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            ButtonValue::Str(s) => Some(s.as_str()),
            ButtonValue::Int(_) => None,
        }
    }
}

/// 文本段（`LineBufferConsoleSink.kt:331`）：样式入缓冲时快照。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleSegment {
    pub text: String,
    /// `0xRRGGBB`，已按「当前值 ?: 默认值」解析。
    pub fore_color: i32,
    /// 1=粗体 2=斜体 4=删除线 8=下划线。
    pub style_mask: i32,
    pub font_name: String,
    pub kind: SegmentKind,
    /// HTML_PRINT 的 toPrintBuffer 标志（仅 Html 段有意义）。
    pub html_option: bool,
}

impl ConsoleSegment {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            fore_color: 0,
            style_mask: 0,
            font_name: String::new(),
            kind: SegmentKind::Text,
            html_option: false,
        }
    }

    pub fn html(text: impl Into<String>) -> Self {
        let mut s = Self::text(text);
        s.kind = SegmentKind::Html;
        s
    }
}

/// 行内可点击区间（`LineBufferConsoleSink.kt:358`），半开 `[start_col,end_col)`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleButton {
    pub start_col: i32,
    pub end_col: i32,
    pub value: ButtonValue,
    pub origin: OptionOrigin,
    pub label: String,
    pub generation: i64,
    /// 源按钮编号（折行后跨行按钮同号；-1=身份未知）。
    pub group_id: i32,
    pub color_rgb: Option<i32>,
    /// 按钮可见文本在本行可见文本（按序拼接 `segments[].text`）中的起始 UTF-16 下标（含）。
    /// `-1` = 未知（HTML 抽取器近似按钮；消费端回退旧定位）。
    pub text_start: i32,
    /// 按钮可见文本结束 UTF-16 下标（不含）；`-1` = 未知。半开 `[text_start, text_end)`。
    pub text_end: i32,
}

/// 一行 HTML 内联的 `<img>` 记录（C# `ConsoleImagePart.cs:37-93`；Kotlin
/// `HtmlRunFlatten.Mixed`）。
///
/// 字段口径对齐 C#：
/// - `src` 主资源名；`src_b`/`src_m` 为按钮副态/映射图（`srcb`/`srcm`），缺省 `None`；
/// - `x` 为像素 x 偏移（`<img>` 标签 C# 不解析 xpos，x 接当前列；保留字段供 `<div xpos>` 挂载）；
/// - `y` 相对行顶的像素 y 偏移（`ypos`，缺省 0）；
/// - `w`/`h` 像素宽高；`0` = 缺省（宽按 sprite 纵横比、高按行高，渲染层解析）；
/// - `z` 层序（文本层节点，缺省 0）。
///
/// 三个 `*_is_px` 标记对应 C# `MixedNum.isPx` / Kotlin `Mixed.isPx`：
/// `true` = 数值带 `px` 后缀（直接像素）；`false` = 百分比形态（`FontSize/LineHeight * num / 100`，
/// 各维分母见 `ConsoleImagePart.cs:66-81`）。数值到物理像素的换算归渲染层，本层只登记
/// 原始解析值与单位标记，不接 `Config.FontSize` / `Config.LineHeight`。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConsoleImageRef {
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
    /// 缺图回落文本（重建 `<img …>` 标签；C# `ConsoleImagePart.AltText`，:46-58）。
    /// 解析不到精灵时由投影侧当普通文本画，不画空白。
    pub alt: String,
}

/// 一行 HTML 里的 `<button>`（`LineBufferConsoleSink.kt:425`），只给选项快照用。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlOption {
    pub value: ButtonValue,
    pub label: String,
    pub generation: i64,
    pub start_col: i32,
    pub end_col: i32,
    pub group_id: i32,
    pub color_rgb: Option<i32>,
}

/// 一条显示行（`LineBufferConsoleSink.kt:489`）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConsoleDisplayLine {
    pub is_line_end: bool,
    pub segments: Vec<ConsoleSegment>,
    pub buttons: Vec<ConsoleButton>,
    pub is_logical_line: bool,
    pub is_temporary: bool,
    pub alignment: LineAlign,
    pub back_color: Option<i32>,
    pub no_break: bool,
    /// 单调序号（appendGroup 落列表时分配，不随删除复用）。
    pub serial: i64,
    pub html_options: Vec<HtmlOption>,
    /// 本行内联 `<img>` 记录（顺序 = 出现顺序；不占正文段）。
    pub images: Vec<ConsoleImageRef>,
}

impl ConsoleDisplayLine {
    pub fn text_of(&self) -> String {
        self.segments.iter().map(|s| s.text.as_str()).collect()
    }
}

/// 段定位视图（`LineBufferConsoleSink.kt:519`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlacedSegment {
    pub start_col: i32,
    pub width_cells: i32,
    pub segment: ConsoleSegment,
}

/// 按钮表的一行（`LineBufferConsoleSink.kt:527`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlacedButton {
    pub line_index: usize,
    pub start_col: i32,
    pub end_col: i32,
    pub value: ButtonValue,
}

/// 右侧选项栏快照（`currentOptions`；Kotlin `ConsoleOption` 的 sink 侧最小投影）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleOptionSnapshot {
    pub label: String,
    pub value: ButtonValue,
    pub generation: i64,
    pub group_id: i32,
    pub color_rgb: Option<i32>,
    pub origin: OptionOrigin,
    pub line_serial: i64,
}

/// 等待类型（console 侧最小枚举；完整输入等待状态机归 L3 输入端口）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WaitKind {
    #[default]
    AnyKey,
    Select,
    Input,
    YesNo,
}

/// 输入等待请求最小快照（`currentWait`，`LineBufferConsoleSink.kt:975`）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConsoleWaitRequest {
    pub generation: i64,
    pub kind: WaitKind,
    pub prompt: String,
    pub options: Vec<ConsoleOptionSnapshot>,
}
