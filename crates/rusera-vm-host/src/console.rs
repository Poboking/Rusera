//! 控制台端口（`ConsolePort`）：可注入显示行缓冲 / 文本框 / st_bar / HTML 打印队列。
//!
//! 语义锚：
//! - `Creator.Method.cs:9592-9625`（GETDISPLAYLINE）：`count==0 → ""`；`n>=0 && n>=count → ""`；
//!   `n<0` 且 `|n|>count → ""`，否则 `index = count + n`，取 `DisplayLineList[index]`；
//! - `Creator.Method.cs:6629-6645`（GETLINESTR）：空键报错在层内，命中返回 `Console.getStBar(key)`；
//! - `Creator.Method.cs:9529-9555`（GETTEXTBOX/SETTEXTBOX）；
//! - `Creator.Method.cs:6333-6345`（LINEISEMPTY → `Console.EmptyLine`）；
//! - `Creator.Method.cs:6856-6910`（HTML_GETPRINTEDSTR/HTML_POPPRINTINGSTR）：
//!   `GetDisplayLines(lineNo)` 为 null → `""`，否则 `DisplayLine2Html(lines, true)`；
//!   `PopDisplayingLines()` 为 null → `""`，否则 `DisplayLine2Html(lines, false)`；
//! - `Emuera.Print.cs:1034-1053`（GetDisplayLines）：从末尾向前按逻辑行数取到
//!   `lineNo+1` 行；超出 → null；
//! - `HtmlManager.cs:344-445`（DisplayLine2Html）：按行 `Escape` 后用 `<br>` 连接；
//!   `needPandN` 时加 `<p align='left'><nobr>…</nobr></p>`；
//! - `HtmlManager.cs:221-223,696-720`（Escape）：`&`→`&amp;`、`>`→`&gt;`、`<`→`&lt;`、
//!   `"`→`&quot;`、`'`→`&apos;`。
//!
//! 实现约定：
//! - 显示行唯一真相是富行缓冲 [`LineBufferConsole`]：`ConsoleDisplayLine` 可含颜色/字体/
//!   粗斜体等样式段、按钮命中表与 HTML 段；`HTML_POPPRINTINGSTR` 与 `HTML_GETPRINTEDSTR`
//!   共用 [`render_printing_line_html`] 输出样式标签与 `<button value='…'>`；
//! - `HTML_GETPRINTEDSTR` 取末尾 `lineNo+1` 条已提交逻辑行，逐行渲染后以 `<br>` 连接并套
//!   `<p align='left'><nobr>…</nobr></p>`；`HTML_POPPRINTINGSTR` 取当前 pending 行且只输出行体；
//! - `html_pop_printing_str` 显式注入队列仍优先：宿主可注入**已渲染好的 HTML 块**（对应 C# 每次
//!   `PopDisplayingLines` 返回的一批打印行经 `DisplayLine2Html(lines, false)` 的结果），
//!   先进先出弹出；队列为空 → `""`；
//! - `ErbStr` 中的孤立代理项在转 HTML 文本时经 `to_string()` 以 U+FFFD 替换。

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use rusera_vm_ports::host_state::{
    ConsolePort, ConsolePrintKind, ConsoleStyleSnapshot, DEFAULT_FONT_NAME, DEFAULT_FORE_COLOR,
};
use rusera_vm_types::ErbStr;

use crate::host_logic::console_model::{ButtonValue, LineAlign};
use crate::host_logic::console_sink::LineBufferConsole;
use crate::host_logic::console_text::ClearButtonScan;
use crate::host_logic::html_print::{project_html_line, HtmlLineProjection};
use crate::console_generation::GenerationInput;
use crate::chara_display::{CharaDataKind, CharaDisplayStore, CharaPalamEntry, CharaStatEntry};

/// 默认逻辑显示缓冲规格（Kotlin LineBufferConsoleSink 默认列宽/行上限）。
const DEFAULT_CONSOLE_WIDTH: i32 = 80;
const DEFAULT_CONSOLE_MAX_LINES: usize = 10_000;
/// 默认前景 `0x00RRGGBB`，由 ports 的 `DEFAULT_FORE_COLOR` 唯一派生。
const DEFAULT_FORE_RGB: i32 = ((DEFAULT_FORE_COLOR[0] as i32) << 16)
    | ((DEFAULT_FORE_COLOR[1] as i32) << 8)
    | (DEFAULT_FORE_COLOR[2] as i32);
/// 段样式位（与 CONFIG/FONTSTYLE 注册表一致）：粗体 1、斜体 2、删除线 4、下划线 8。
const STYLE_BOLD: i32 = 1;
const STYLE_ITALIC: i32 = 2;
const STYLE_STRIKE: i32 = 4;
const STYLE_UNDERLINE: i32 = 8;

/// 可注入的控制台/窗口状态。
///
/// W25-L4 C2 收敛：显示行的**唯一真相**是 [`LineBufferConsole`]（`sink`）；
/// 旧的 `Vec<ErbStr> lines` 已移除，`display_line*` / `html_get_printed_str` /
/// `push_line*` / `clear_lines` 全部委托 sink，避免两套互不相关的行状态。
/// `printing_queue`（HTML_POPPRINTINGSTR 已渲染块）、`text_box`、`line_is_empty`、
/// `st_bars` 是独立的查询/文本框通道，不属显示行缓冲。
#[derive(Clone, Debug)]
pub struct HostConsole {
    printing_queue: VecDeque<ErbStr>,
    text_box: ErbStr,
    line_is_empty: bool,
    st_bars: HashMap<ErbStr, ErbStr>,
    /// LineBufferConsoleSink 的 headless 行/选项/等待/样式状态机（显示行唯一真相）。
    sink: LineBufferConsole,
    /// W27-L2：HTML_PRINT_ISLAND 岛文本账本（Kotlin ConsoleSink.addHtmlIsland）。
    pub(crate) html_islands: Vec<ErbStr>,
    /// PrintCharaData 显示快照存储。session 与 host 必须共享唯一实例：
    /// 内核经 `SessionCharaAdapter` 写入这里，desktop/present 从这里读。
    chara_display: Arc<Mutex<CharaDisplayStore>>,
    /// HTML_PRINT 投影：最近一次逐行可见文本 / 按钮 / 图片 / 对齐（desktop 桥读取）。
    latest_html: Vec<HtmlLineProjection>,
    /// 待下一枚 Text 块消费的原始 HTML 行（`project_html_line_raw` 登记，`console_emit_chunk`
    /// 命中后以 `SegmentKind::Html` 入 sink，供 Kotlin `HtmlRunFlatten` 保留布局）。
    pending_html_raw: Option<(String, LineAlign)>,
    /// 为真表示 `pending_html_raw` 由 `project_html_line_raw_owned` 登记，紧随的 Text 块
    /// 即该原始 HTML 行（同一次同步 `emit_text`）；`console_emit_chunk_erb` 直接消费，无需比较。
    pending_html_trust: bool,
    /// `<clearbutton>` 跨行串级状态（`extractHtmlOptions` 入参）。
    html_clear: ClearButtonScan,
    /// 按钮源编号身份表（跨行重放时同一开标签归同号）。
    html_sources: Vec<(String, i32)>,
    /// HTML 按钮源编号发号器。
    html_next_group: i32,
    /// 生效配置的默认字体名（`Config.FontName`，本游戏 `黑体`）；回读 HTML 时
    /// 与段字体相等就省略 `face=`（`HtmlManager.cs:875`）。
    default_font_name: String,
}

impl Default for HostConsole {
    fn default() -> Self {
        Self {
            printing_queue: VecDeque::new(),
            text_box: ErbStr::empty(),
            line_is_empty: false,
            st_bars: HashMap::new(),
            sink: LineBufferConsole::new(DEFAULT_CONSOLE_WIDTH, DEFAULT_CONSOLE_MAX_LINES),
            html_islands: Vec::new(),
            chara_display: Arc::new(Mutex::new(CharaDisplayStore::default())),
            latest_html: Vec::new(),
            pending_html_raw: None,
            pending_html_trust: false,
            html_clear: ClearButtonScan::default(),
            html_sources: Vec::new(),
            html_next_group: 0,
            default_font_name: DEFAULT_FONT_NAME.to_string(),
        }
    }
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '>' => out.push_str("&gt;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// 段样式开标签（`HtmlManager.cs:864-915` / Kotlin `styleStartTag`）。
fn style_start_tag(seg: &crate::host_logic::console_model::ConsoleSegment, default_font: &str) -> String {
    // 空段字体是 sink 复位后的出厂态，语义即宿主默认字体；不得与已播种的基准相减成
    // `face=''`。只有段显式选了非默认字体才写 face 属性。
    let face_changed =
        !seg.font_name.is_empty() && seg.font_name.as_str() != default_font;
    let color_changed = (seg.fore_color & 0x00FF_FFFF) != DEFAULT_FORE_RGB;
    let bits = seg.style_mask;
    if !face_changed && !color_changed && bits == 0 {
        return String::new();
    }
    let mut out = String::new();
    if face_changed || color_changed {
        out.push_str("<font");
        if face_changed {
            out.push_str(&format!(" face='{}'", escape_html(&seg.font_name)));
        }
        if color_changed {
            out.push_str(&format!(" color='#{:06X}'", seg.fore_color & 0x00FF_FFFF));
        }
        out.push('>');
    }
    if bits & STYLE_STRIKE != 0 {
        out.push_str("<s>");
    }
    if bits & STYLE_UNDERLINE != 0 {
        out.push_str("<u>");
    }
    if bits & STYLE_ITALIC != 0 {
        out.push_str("<i>");
    }
    if bits & STYLE_BOLD != 0 {
        out.push_str("<b>");
    }
    out
}

/// 段样式闭标签（`HtmlManager.cs:917-940` / Kotlin `styleEndTag`）。
fn style_end_tag(seg: &crate::host_logic::console_model::ConsoleSegment, default_font: &str) -> String {
    let face_changed =
        !seg.font_name.is_empty() && seg.font_name.as_str() != default_font;
    let color_changed = (seg.fore_color & 0x00FF_FFFF) != DEFAULT_FORE_RGB;
    let bits = seg.style_mask;
    if !face_changed && !color_changed && bits == 0 {
        return String::new();
    }
    let mut out = String::new();
    if bits & STYLE_BOLD != 0 {
        out.push_str("</b>");
    }
    if bits & STYLE_ITALIC != 0 {
        out.push_str("</i>");
    }
    if bits & STYLE_UNDERLINE != 0 {
        out.push_str("</u>");
    }
    if bits & STYLE_STRIKE != 0 {
        out.push_str("</s>");
    }
    if face_changed || color_changed {
        out.push_str("</font>");
    }
    out
}

/// `ConsoleDisplayLine` → `DisplayLine2Html(lines, false)` 的行体
/// （`HtmlManager.cs:403-466` / Kotlin `consolePrintedLine` 的非 HTML 段路径）。
fn render_printing_line_html(
    line: &crate::host_logic::console_model::ConsoleDisplayLine,
    default_font: &str,
) -> String {
    use crate::host_logic::console_layout::segment_width;
    use crate::host_logic::console_model::{ButtonValue, SegmentKind};
    let mut out = String::new();
    let mut col = 0i32;
    for seg in &line.segments {
        let width = segment_width(seg);
        let start = col;
        let end = col + width;
        col = end;
        if seg.kind == SegmentKind::Html {
            out.push_str(&seg.text);
            continue;
        }
        let open = style_start_tag(seg, default_font);
        let close = style_end_tag(seg, default_font);
        if seg.kind == SegmentKind::Button {
            let button = line
                .buttons
                .iter()
                .find(|b| b.start_col == start && b.end_col == end);
            if let Some(button) = button {
                let value = match &button.value {
                    ButtonValue::Int(v) => v.to_string(),
                    ButtonValue::Str(s) => s.clone(),
                };
                out.push_str("<button value='");
                out.push_str(&escape_html(&value));
                out.push_str("'>");
                out.push_str(&open);
                out.push_str(&escape_html(&seg.text));
                out.push_str(&close);
                out.push_str("</button>");
                continue;
            }
        }
        out.push_str(&open);
        out.push_str(&escape_html(&seg.text));
        out.push_str(&close);
    }
    out
}

impl HostConsole {
    pub fn new() -> Self {
        Self::default()
    }

    /// W25-L4 批次 C：富行缓冲状态机（世代/选项/等待/样式/按钮）。
    pub fn line_sink(&self) -> &LineBufferConsole {
        &self.sink
    }

    pub fn line_sink_mut(&mut self) -> &mut LineBufferConsole {
        &mut self.sink
    }

    /// W28-L2：REUSELASTLINE 临时行（委托 sink 真实消费路径）。
    pub fn print_temporary_line(&mut self, text: &str) {
        self.sink.print_temporary_line(text);
    }

    /// W28-L2：ECHO-INPUT 抑制档记一笔虚拟回显。
    pub fn note_suppressed_echo_line(&mut self) {
        self.sink.note_suppressed_echo_line();
    }

    /// W28-L2：帧发布门 hold/publish（C3）。
    pub fn hold_frame(&mut self) {
        self.sink.hold_frame();
    }

    pub fn publish_frame_gated(&mut self) -> crate::console_generation::FrameFlush {
        self.sink.publish_frame_gated()
    }

    /// 输入/限时等待边界的强制整帧发布（解冻并抓取当前行表到 `published`）。
    pub fn publish_frame_now(&mut self) {
        self.sink.publish_frame_now();
    }

    /// `REDRAW` 语句驱动帧门（bit0 关/开闸；抓快照定格，防 CLEARLINE 重印段外发半页）。
    pub fn apply_redraw_gate(&mut self, mode: i64) {
        self.sink.apply_redraw_gate(mode);
    }

    /// W28-L2：按钮世代推进/盖戳/当前世代校验（C3）。
    pub fn new_button_generation(&mut self, input: crate::console_generation::GenerationInput) {
        self.sink.new_button_generation(input);
    }

    pub fn stamp_button_generation(&mut self) -> i64 {
        self.sink.stamp_button_generation()
    }

    // ── W28-L2：PrintCharaData host 显示存储（exec 发布 → host 存 → desktop/present 投影） ──

    pub fn chara_display_arc(&self) -> Arc<Mutex<CharaDisplayStore>> {
        Arc::clone(&self.chara_display)
    }

    pub fn chara_display(&self) -> MutexGuard<'_, CharaDisplayStore> {
        self.chara_display
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn chara_display_mut(&mut self) -> MutexGuard<'_, CharaDisplayStore> {
        self.chara_display
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn publish_chara_stat(
        &mut self,
        target: i64,
        kind: CharaDataKind,
        raw_line: String,
        stats: Vec<CharaStatEntry>,
    ) {
        self.chara_display
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .publish_stat(target, kind, raw_line, stats);
    }

    pub fn publish_chara_palam(
        &mut self,
        target: i64,
        raw_line: String,
        palam: Vec<CharaPalamEntry>,
    ) {
        self.chara_display
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .publish_palam(target, raw_line, palam);
    }

    /// 追加一条完整显示行（委托 sink 的独立成行纯文本段）。
    pub fn push_line(&mut self, line: ErbStr) {
        self.sink.print_plain_line(&line.to_string());
    }

    /// 追加一条显示行（&str 便捷形式）。
    pub fn push_line_str(&mut self, text: &str) {
        self.sink.print_plain_line(text);
    }

    /// 投影一条 HTML_PRINT 原始行：抽可见文本/按钮/图片/对齐，按钮落 sink 命中表，
    /// 投影结果留档供 desktop 桥读取。
    ///
    /// 语义锚：Kotlin `LineBufferConsoleSink.printHtml`（:2846-2904）+ `HtmlRunFlatten`
    /// 宽容展平；C# `EmueraConsole.cs:3203-3227`。
    /// 开始一次 HTML_PRINT：清空上一批留档投影。
    pub fn begin_html_print(&mut self) {
        self.latest_html.clear();
    }

    pub fn project_html_line(&mut self, raw: &str) -> HtmlLineProjection {
        let projection = project_html_line(
            raw,
            &mut self.html_clear,
            &mut self.html_sources,
            &mut self.html_next_group,
        );
        for opt in &projection.buttons {
            self.sink.push_html_option(opt);
        }
        self.sink.push_html_images(&projection.images);
        self.latest_html.push(projection.clone());
        projection
    }

    /// HTML_PRINT 直行：登记按钮/图片/对齐，并标记紧随的 Text 块按原始 HTML 段入 sink。
    pub fn project_html_line_raw(&mut self, raw: &str) -> HtmlLineProjection {
        let projection = self.project_html_line(raw);
        self.pending_html_raw = Some((raw.to_string(), projection.align));
        self.pending_html_trust = false;
        projection
    }

    /// 热路径版 [`Self::project_html_line_raw`]：投影直接移入 `latest_html`，不再整份克隆
    /// （可见文本/按钮/图片表逐行克隆在动画地图每帧数十行时是显著分配源）。
    pub fn project_html_line_raw_in_place(&mut self, raw: &str) -> LineAlign {
        let align = self.project_html_line_in_place(raw);
        self.pending_html_raw = Some((raw.to_string(), align));
        self.pending_html_trust = false;
        align
    }

    /// `project_html_line_raw_in_place` 的零复制版：调用方交出原始 HTML 行 `String`，
    /// 投影计算后所有权暂存在控制台，紧随的 Text 块（`console_emit_chunk_erb`）直接
    /// 移入 sink 段，省去第二次整行复制与后续比较。
    pub fn project_html_line_raw_owned(&mut self, raw: String) -> LineAlign {
        let align = self.project_html_line_in_place(&raw);
        self.pending_html_raw = Some((raw, align));
        self.pending_html_trust = true;
        align
    }

    fn project_html_line_in_place(&mut self, raw: &str) -> LineAlign {
        let projection = project_html_line(
            raw,
            &mut self.html_clear,
            &mut self.html_sources,
            &mut self.html_next_group,
        );
        for opt in &projection.buttons {
            self.sink.push_html_option(opt);
        }
        self.sink.push_html_images(&projection.images);
        let align = projection.align;
        self.latest_html.push(projection);
        align
    }

    /// 输入等待入口推进按钮世代（`new_button_generation`）。
    /// `script_line` 为本次等待点的语句身份（每次输入等待必须互异，`-1` 会让
    /// “本页没有新按钮”时无法前移 `last_generation`，旧页按钮残留在可点集合里）。
    pub fn advance_button_generation(&mut self, int_branch: bool, script_line: i64) {
        self.sink
            .new_button_generation(GenerationInput::new(script_line, int_branch));
    }

    /// 最近一次 HTML_PRINT 投影（可见文本 / 按钮 / 图片 / 对齐）。
    pub fn latest_html(&self) -> &[HtmlLineProjection] {
        &self.latest_html
    }

    /// 当前显示行数。
    pub fn line_count(&self) -> usize {
        self.sink.line_count()
    }

    /// 取走「本帧发生过行删除 / 整屏清空」事件（消费即复位；供桌面桥按需对齐显示行表）。
    pub fn take_clear_event(&mut self) -> bool {
        self.sink.take_clear_event()
    }

    /// `Config.FontName`（回读 HTML 的 `face=` 省略基准）。
    pub fn set_default_font_name(&mut self, name: &str) {
        self.default_font_name = if name.is_empty() {
            DEFAULT_FONT_NAME.to_string()
        } else {
            name.to_string()
        };
    }

    pub fn default_font_name(&self) -> &str {
        &self.default_font_name
    }

    /// 控制台显示宽度（半角格；`LineBufferConsoleSink.clientWidth`）。
    pub fn set_client_width(&mut self, width: i32) {
        self.sink.resize(width);
    }

    /// 当前控制台显示宽度（半角格；未设置时为 0）。
    pub fn client_width_cells(&self) -> i32 {
        self.sink.width()
    }

    /// 读取显示行纯文本（越界 → `None`；返回 owned，因真相在 sink 内）。
    pub fn line_at(&self, index: usize) -> Option<ErbStr> {
        let line = self.sink.lines_slice().get(index)?.clone();
        Some(ErbStr::from_str(&self.sink.text_of(&line)))
    }

    /// 清空显示行（委托 sink）。
    pub fn clear_lines(&mut self) {
        self.sink.clear_text();
    }

    /// 压入一段待 `HTML_POPPRINTINGSTR` 弹出的 HTML 块。
    pub fn push_printing_html(&mut self, html: ErbStr) {
        self.printing_queue.push_back(html);
    }

    /// 压入一段待弹出的 HTML 块（&str 便捷形式）。
    pub fn push_printing_html_str(&mut self, html: &str) {
        self.printing_queue.push_back(ErbStr::from_str(html));
    }

    /// 待弹出 HTML 块数量。
    pub fn printing_queue_len(&self) -> usize {
        self.printing_queue.len()
    }

    /// 清空待弹出队列。
    pub fn clear_printing_queue(&mut self) {
        self.printing_queue.clear();
    }

    /// 设置 `Console.EmptyLine`。
    pub fn set_empty_line(&mut self, empty: bool) {
        self.line_is_empty = empty;
    }

    /// 设置文本框内容。
    pub fn set_text_box(&mut self, text: &ErbStr) {
        self.text_box = text.clone();
    }

    /// 设置文本框内容（&str 便捷形式）。
    pub fn set_text_box_str(&mut self, text: &str) {
        self.text_box = ErbStr::from_str(text);
    }

    /// 写入一条 `st_bar` 键值。
    pub fn set_st_bar(&mut self, key: ErbStr, value: ErbStr) {
        self.st_bars.insert(key, value);
    }

    /// 写入一条 `st_bar` 键值（&str 便捷形式）。
    pub fn set_st_bar_str(&mut self, key: &str, value: &str) {
        self.set_st_bar(ErbStr::from_str(key), ErbStr::from_str(value));
    }

    /// 移除一条 `st_bar` 键值。
    pub fn remove_st_bar(&mut self, key: &ErbStr) -> Option<ErbStr> {
        self.st_bars.remove(key)
    }
}

impl ConsolePort for HostConsole {
    fn display_line_count(&mut self) -> usize {
        self.sink.line_count()
    }

    fn display_line(&mut self, index: usize) -> ErbStr {
        let Some(line) = self.sink.lines_slice().get(index).cloned() else {
            return ErbStr::empty();
        };
        ErbStr::from_str(&self.sink.text_of(&line))
    }

    fn empty_line(&mut self) -> bool {
        self.line_is_empty
    }

    fn st_bar(&mut self, key: &ErbStr) -> ErbStr {
        self.st_bars.get(key).cloned().unwrap_or_else(ErbStr::empty)
    }

    fn text_box(&mut self) -> ErbStr {
        self.text_box.clone()
    }

    fn set_text_box(&mut self, text: &ErbStr) {
        self.text_box = text.clone();
    }

    fn html_get_printed_str(&mut self, line_no: i64) -> ErbStr {
        // C# GetDisplayLines(lineNo)：lineNo < 0 或行数不足 → null → ""。
        if line_no < 0 {
            return ErbStr::empty();
        }
        let Ok(offset) = usize::try_from(line_no) else {
            return ErbStr::empty();
        };
        let default_font = self.default_font_name.clone();
        let lines = self.sink.lines_slice();
        let count = lines.len();
        if offset >= count {
            return ErbStr::empty();
        }
        // 取末尾 offset+1 条逻辑行（对应 GetDisplayLines 从末尾向前数）。
        let start = count - 1 - offset;
        let mut html = String::from("<p align='left'><nobr>");
        for (index, line) in lines[start..].iter().enumerate() {
            if index > 0 {
                html.push_str("<br>");
            }
            // 与 HTML_POPPRINTINGSTR 共用富文本行渲染器：保留样式标签/按钮，不再退化为纯文本。
            html.push_str(&render_printing_line_html(line, &default_font));
        }
        html.push_str("</nobr></p>");
        ErbStr::from_str(&html)
    }

    fn html_pop_printing_str(&mut self) -> ErbStr {
        // 先保留宿主显式注入的 HTML 块通道（测试/特殊装配）；生产 `GameSession`
        // 不向 queue 注入，改由 sink.pending（打印中缓冲）按 C# PopDisplayingLines 弹出。
        if let Some(queued) = self.printing_queue.pop_front() {
            return queued;
        }
        let Some(line) = self.sink.take_pending_line() else {
            return ErbStr::empty();
        };
        let default_font = self.default_font_name.clone();
        ErbStr::from_str(&render_printing_line_html(&line, &default_font))
    }

    fn console_emit_chunk(
        &mut self,
        kind: ConsolePrintKind,
        text: &str,
        fore: Option<[u8; 3]>,
        back: Option<[u8; 3]>,
        font_style: i32,
        font_face: &str,
        button_int: Option<i64>,
        button_str: &str,
    ) {
        // exec 每块冻结当时样式；headless 直接把绝对样式落到 sink 活状态。
        let rgb = |c: [u8; 3]| ((c[0] as i32) << 16) | ((c[1] as i32) << 8) | (c[2] as i32);
        self.sink.set_fore(fore.map(rgb));
        self.sink.set_back(back.map(rgb));
        self.sink.set_bold(font_style & 1 != 0);
        self.sink.set_italic(font_style & 2 != 0);
        self.sink.set_strike(font_style & 4 != 0);
        self.sink.set_underline(font_style & 8 != 0);
        // 绝对样式：块内字体名空串表示「回落当前默认字体（Config.FontName，未播种则出厂
        // ＭＳ ゴシック）」，不是保留上一块/上一次 SETFONT 的字体；与 console_apply_style
        // 的无条件写入统一，杜绝旧字体名粘到后续块。
        let effective_font = if font_face.is_empty() {
            if self.default_font_name.is_empty() {
                DEFAULT_FONT_NAME
            } else {
                self.default_font_name.as_str()
            }
        } else {
            font_face
        };
        self.sink.set_font_name(effective_font);
        match kind {
            ConsolePrintKind::Text => {
                if let Some((raw, align)) = self.pending_html_raw.take() {
                    if raw == text {
                        self.sink.print_html(text, align);
                    } else {
                        self.pending_html_raw = Some((raw, align));
                        self.sink.print(text);
                    }
                } else {
                    self.sink.print(text);
                }
            }
            ConsolePrintKind::Newline => self.sink.new_line(),
            ConsolePrintKind::Button => {
                let value = match button_int {
                    Some(v) => ButtonValue::Int(v),
                    None => ButtonValue::Str(if button_str.is_empty() {
                        text.to_string()
                    } else {
                        button_str.to_string()
                    }),
                };
                self.sink.print_button(text, value)
            }
            ConsolePrintKind::Error => self.sink.print_plain_line(text),
        }
    }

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
        let rgb = |c: [u8; 3]| ((c[0] as i32) << 16) | ((c[1] as i32) << 8) | (c[2] as i32);
        self.sink.set_fore(fore.map(rgb));
        self.sink.set_back(back.map(rgb));
        self.sink.set_bold(font_style & 1 != 0);
        self.sink.set_italic(font_style & 2 != 0);
        self.sink.set_strike(font_style & 4 != 0);
        self.sink.set_underline(font_style & 8 != 0);
        let face_owned = if font_face.is_empty() {
            None
        } else {
            Some(font_face.to_string())
        };
        let effective_font = match face_owned.as_deref() {
            Some(f) => f,
            None => {
                if self.default_font_name.is_empty() {
                    DEFAULT_FONT_NAME
                } else {
                    self.default_font_name.as_str()
                }
            }
        };
        self.sink.set_font_name(effective_font);
        match kind {
            ConsolePrintKind::Text => {
                if let Some((raw, align)) = self.pending_html_raw.take() {
                    if self.pending_html_trust {
                        self.pending_html_trust = false;
                        self.sink.print_html_owned(raw, align);
                        return;
                    }
                    let text_s = text.to_string();
                    if raw == text_s {
                        self.sink.print_html_owned(raw, align);
                    } else {
                        self.pending_html_raw = Some((raw, align));
                        self.sink.print(&text_s);
                    }
                } else {
                    self.sink.print(&text.to_string());
                }
            }
            ConsolePrintKind::Newline => self.sink.new_line(),
            ConsolePrintKind::Button => {
                let text_s = text.to_string();
                let value = match button_int {
                    Some(v) => ButtonValue::Int(v),
                    None => ButtonValue::Str(if button_str.is_empty() {
                        text_s.clone()
                    } else {
                        button_str.to_string()
                    }),
                };
                self.sink.print_button(&text_s, value);
            }
            ConsolePrintKind::Error => self.sink.print_plain_line(&text.to_string()),
        }
    }

    fn console_clear_text(&mut self) {
        self.sink.clear_text();
    }

    fn console_clear_lines(&mut self, count: i64) {
        if count > 0 {
            self.sink.remove_last_lines(count as usize);
        }
    }

    fn console_apply_style(&mut self, style: &ConsoleStyleSnapshot) {
        // exec 样式臂的绝对快照 → sink 活样式（与逐块冻结样式同一套字段映射）。
        let rgb = |c: [u8; 3]| ((c[0] as i32) << 16) | ((c[1] as i32) << 8) | (c[2] as i32);
        self.sink.set_fore(style.fore.map(rgb));
        self.sink.set_back(style.back.map(rgb));
        let mask = style.font_style_mask;
        self.sink.set_bold(mask & 1 != 0);
        self.sink.set_italic(mask & 2 != 0);
        self.sink.set_strike(mask & 4 != 0);
        self.sink.set_underline(mask & 8 != 0);
        self.sink.set_font_name(style.font_name.to_string());
        let align = match style.alignment {
            1 => LineAlign::Center,
            2 => LineAlign::Right,
            _ => LineAlign::Left,
        };
        self.sink.set_alignment(align);
        self.sink.set_redraw(style.redraw);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_empty() {
        let mut console = HostConsole::new();
        assert_eq!(console.display_line_count(), 0);
        assert_eq!(console.display_line(0), ErbStr::empty());
        assert!(!console.empty_line());
        assert_eq!(console.st_bar(&ErbStr::from_str("k")), ErbStr::empty());
        assert_eq!(console.text_box(), ErbStr::empty());
        assert_eq!(console.html_get_printed_str(0), ErbStr::empty());
        assert_eq!(console.html_pop_printing_str(), ErbStr::empty());
    }

    #[test]
    fn lines_buffer_feeds_display_and_html_getters() {
        let mut console = HostConsole::new();
        console.push_line_str("alpha");
        console.push_line(ErbStr::from_str("<b>&'\"x"));
        console.push_line_str("gamma");
        assert_eq!(console.display_line_count(), 3);
        assert_eq!(console.line_count(), 3);
        assert_eq!(console.display_line(1).to_string(), "<b>&'\"x");
        assert_eq!(console.display_line(3), ErbStr::empty());

        // 无参（line_no=0）：最后一行。
        assert_eq!(
            console.html_get_printed_str(0).to_string(),
            "<p align='left'><nobr>gamma</nobr></p>"
        );
        // line_no=1：末尾两行，逐行 Escape 后以 <br> 连接。
        assert_eq!(
            console.html_get_printed_str(1).to_string(),
            "<p align='left'><nobr>&lt;b&gt;&amp;&apos;&quot;x<br>gamma</nobr></p>"
        );
        // line_no=2：全部三行。
        assert_eq!(
            console.html_get_printed_str(2).to_string(),
            "<p align='left'><nobr>alpha<br>&lt;b&gt;&amp;&apos;&quot;x<br>gamma</nobr></p>"
        );
        // 超出 → ""；负数防御性 → ""。
        assert_eq!(console.html_get_printed_str(3), ErbStr::empty());
        assert_eq!(console.html_get_printed_str(-1), ErbStr::empty());
        assert_eq!(console.html_get_printed_str(i64::MAX), ErbStr::empty());
    }

    #[test]
    fn html_escape_matches_c_sharp_map() {
        assert_eq!(escape_html("&><\"'"), "&amp;&gt;&lt;&quot;&apos;");
        assert_eq!(escape_html("plain 漢字"), "plain 漢字");
        let mut console = HostConsole::new();
        console.push_line_str("&amp;");
        assert_eq!(
            console.html_get_printed_str(0).to_string(),
            "<p align='left'><nobr>&amp;amp;</nobr></p>"
        );
    }

    #[test]
    fn printing_queue_is_fifo_html_blocks() {
        let mut console = HostConsole::new();
        assert_eq!(console.printing_queue_len(), 0);
        console.push_printing_html_str("<p>one</p>");
        console.push_printing_html(ErbStr::from_str("<p>two</p>"));
        assert_eq!(console.printing_queue_len(), 2);
        assert_eq!(console.html_pop_printing_str().to_string(), "<p>one</p>");
        assert_eq!(console.html_pop_printing_str().to_string(), "<p>two</p>");
        assert_eq!(console.html_pop_printing_str(), ErbStr::empty());
        console.push_printing_html_str("x");
        console.clear_printing_queue();
        assert_eq!(console.printing_queue_len(), 0);
    }

    #[test]
    fn html_img_attaches_to_pending_line_without_text_leak() {
        let mut console = HostConsole::new();
        console.begin_html_print();
        // 可见文本段由 exec 侧 emit_text 单独落 chunk 通道；project_html_line 只拥有
        // 按钮/图像线索，因此这里断言图像记录挂到 pending 行、可见文本不泄漏标签。
        let proj = console.project_html_line("<img src='X' height=40 ypos=-10>x");
        let pending = console.line_sink().pending_line().expect("pending 行存在");
        assert_eq!(pending.images.len(), 1);
        let img = &pending.images[0];
        assert_eq!(img.src, "X");
        assert_eq!(img.h, 40);
        assert_eq!(img.y, -10);
        assert!(!img.h_is_px && !img.y_is_px && !img.w_is_px);
        assert_eq!(proj.visible, "x");
        assert!(!proj.visible.contains("<img"));
        assert!(!proj.visible.contains("src="));
    }

    #[test]
    fn text_box_empty_line_and_st_bar_are_injectable() {
        let mut console = HostConsole::new();
        console.set_text_box(&ErbStr::from_str("hello"));
        assert_eq!(console.text_box().to_string(), "hello");
        console.set_text_box_str("world");
        assert_eq!(console.text_box().to_string(), "world");

        console.set_empty_line(true);
        assert!(console.empty_line());
        console.set_empty_line(false);
        assert!(!console.empty_line());

        console.set_st_bar_str("hp", "100");
        assert_eq!(console.st_bar(&ErbStr::from_str("hp")).to_string(), "100");
        assert_eq!(console.st_bar(&ErbStr::from_str("mp")), ErbStr::empty());
        assert_eq!(
            console
                .remove_st_bar(&ErbStr::from_str("hp"))
                .map(|v| v.to_string()),
            Some("100".to_string())
        );
    }

    #[test]
    fn clear_lines_resets_html_windows() {
        let mut console = HostConsole::new();
        console.push_line_str("a");
        console.clear_lines();
        assert_eq!(console.display_line_count(), 0);
        assert_eq!(console.html_get_printed_str(0), ErbStr::empty());
    }

    #[test]
    fn console_port_emit_chunk_routes_into_sink_and_converges() {
        use rusera_vm_ports::host_state::ConsolePrintKind;
        let mut console = HostConsole::new();
        // Text + Newline 成一行；第二段 Text 未换行挂 pending。
        console.console_emit_chunk(
            ConsolePrintKind::Text,
            "abc",
            Some([255, 0, 0]),
            None,
            1,
            "",
            None,
            "",
        );
        console.console_emit_chunk(ConsolePrintKind::Newline, "", None, None, 0, "", None, "");
        console.console_emit_chunk(ConsolePrintKind::Text, "def", None, None, 0, "", None, "");
        assert_eq!(console.line_count(), 1, "换行后 abc 成一行，def 仍在 pending");
        console.console_emit_chunk(ConsolePrintKind::Newline, "", None, None, 0, "", None, "");
        assert_eq!(console.line_count(), 2);
        assert_eq!(console.display_line(0).to_string(), "abc");
        assert_eq!(console.display_line(1).to_string(), "def");
        // CLEARLINE 删尾行；CLEARTEXT 全清（sink 为唯一真相）。
        console.console_clear_lines(1);
        assert_eq!(console.display_line_count(), 1);
        console.console_clear_text();
        assert_eq!(console.display_line_count(), 0);
        assert_eq!(console.line_count(), 0);
    }

    #[test]
    fn console_apply_style_updates_sink_live_style() {
        use rusera_vm_ports::host_state::ConsoleStyleSnapshot;
        let mut console = HostConsole::new();
        let mut snap = ConsoleStyleSnapshot::default();
        snap.fore = Some([10, 20, 30]);
        snap.back = Some([1, 2, 3]);
        snap.font_style_mask = 0b1011; // 粗体+斜体+下划线（1+2+8），无删除线
        snap.font_name = ErbStr::from_str("TestFont");
        snap.alignment = 2;
        snap.redraw = 0;
        console.console_apply_style(&snap);

        let st = console.line_sink().style();
        assert_eq!(st.fore, Some((10 << 16) | (20 << 8) | 30));
        assert_eq!(st.back, Some((1 << 16) | (2 << 8) | 3));
        assert!(st.bold && st.italic && st.underline && !st.strike);
        assert_eq!(st.font_name, "TestFont");
        assert_eq!(
            st.alignment,
            crate::host_logic::console_model::LineAlign::Right
        );
        assert_eq!(st.redraw, 0);

        // RESET 快照：None 色 / mask 0 / 左对齐 → sink 活样式复位。
        let reset = ConsoleStyleSnapshot::default();
        console.console_apply_style(&reset);
        let st2 = console.line_sink().style();
        assert_eq!(st2.fore, None);
        assert_eq!(st2.back, None);
        assert!(!st2.bold && !st2.italic && !st2.underline && !st2.strike);
        assert_eq!(
            st2.alignment,
            crate::host_logic::console_model::LineAlign::Left
        );
    }
}

#[cfg(test)]
mod host_p4_console_constants_tests {
    use super::*;

    #[test]
    fn console_defaults_and_style_bits_are_named_and_match_protocol() {
        assert_eq!((DEFAULT_CONSOLE_WIDTH, DEFAULT_CONSOLE_MAX_LINES), (80, 10_000));
        assert_eq!(DEFAULT_FORE_RGB, 0x00C0_C0C0);
        assert_eq!(DEFAULT_FORE_RGB, ((DEFAULT_FORE_COLOR[0] as i32) << 16) | ((DEFAULT_FORE_COLOR[1] as i32) << 8) | DEFAULT_FORE_COLOR[2] as i32);
        assert_eq!([STYLE_BOLD, STYLE_ITALIC, STYLE_STRIKE, STYLE_UNDERLINE], [1, 2, 4, 8]);
    }
}

#[cfg(test)]
mod host_p3_chunk_font_reset_tests {
    use super::*;

    #[test]
    fn empty_chunk_font_resets_to_host_default_instead_of_sticking_previous_face() {
        let mut c = HostConsole::default();
        c.set_default_font_name("黑体");
        <HostConsole as ConsolePort>::console_emit_chunk(
            &mut c, ConsolePrintKind::Text, "A", None, None, 0, "宋体", None, "",
        );
        assert_eq!(c.sink.style().font_name, "宋体");
        <HostConsole as ConsolePort>::console_emit_chunk(
            &mut c, ConsolePrintKind::Text, "B", None, None, 0, "", None, "",
        );
        assert_eq!(c.sink.style().font_name, "黑体", "空 font_face 必须回落 Config.FontName 默认");
        // 未播种 Config 默认时回落出厂 DEFAULT_FONT_NAME，而非空串/旧字体。
        let mut bare = HostConsole::default();
        <HostConsole as ConsolePort>::console_emit_chunk(
            &mut bare, ConsolePrintKind::Text, "A", None, None, 0, "宋体", None, "",
        );
        <HostConsole as ConsolePort>::console_emit_chunk(
            &mut bare, ConsolePrintKind::Text, "B", None, None, 0, "", None, "",
        );
        assert_eq!(bare.sink.style().font_name, DEFAULT_FONT_NAME);
    }
}

#[cfg(test)]
mod host_p3_html_get_printed_rich_tests {
    use super::*;

    #[test]
    fn html_get_printed_str_uses_shared_rich_renderer_for_styles_and_buttons() {
        let mut c = HostConsole::new();
        c.line_sink_mut().set_fore(Some(0xFF0000));
        c.line_sink_mut().set_bold(true);
        c.line_sink_mut().print("Red");
        c.line_sink_mut().new_line();
        c.line_sink_mut().reset_style();
        c.line_sink_mut().print_button("Go", ButtonValue::Int(3));
        c.line_sink_mut().new_line();
        let html = c.html_get_printed_str(1).to_string();
        assert!(html.starts_with("<p align='left'><nobr>"), "{html}");
        assert!(html.contains("color='#FF0000'"), "style color lost: {html}");
        assert!(html.contains("<b>") && html.contains("Red</b>"), "bold lost: {html}");
        assert!(html.contains("<button value='3'>") && html.contains(">Go</button>"), "button degraded to text: {html}");
        assert!(html.contains("<br>"), "lines must be joined by <br>: {html}");
        let one = c.html_get_printed_str(0).to_string();
        assert!(one.contains("<button value='3'>"), "{one}");
        assert!(!one.contains("Red"), "line_no=0 must only render last line: {one}");
    }

    #[test]
    fn default_host_omits_face_for_factory_default_font() {
        let mut c = HostConsole::new();
        assert_eq!(c.default_font_name(), DEFAULT_FONT_NAME);
        c.console_emit_chunk(ConsolePrintKind::Text, "A", None, None, 0, "", None, "");
        c.console_emit_chunk(ConsolePrintKind::Newline, "", None, None, 0, "", None, "");
        assert_eq!(
            c.html_get_printed_str(0).to_string(),
            "<p align='left'><nobr>A</nobr></p>",
            "factory default font must not emit a redundant face attribute"
        );

        c.set_default_font_name("黑体");
        c.console_emit_chunk(ConsolePrintKind::Text, "B", None, None, 0, "", None, "");
        c.console_emit_chunk(ConsolePrintKind::Newline, "", None, None, 0, "", None, "");
        assert_eq!(
            c.html_get_printed_str(0).to_string(),
            "<p align='left'><nobr>B</nobr></p>"
        );
        c.console_emit_chunk(ConsolePrintKind::Text, "C", None, None, 0, "宋体", None, "");
        c.console_emit_chunk(ConsolePrintKind::Newline, "", None, None, 0, "", None, "");
        assert_eq!(
            c.html_get_printed_str(0).to_string(),
            "<p align='left'><nobr><font face='宋体'>C</font></nobr></p>"
        );

        c.set_default_font_name("");
        assert_eq!(c.default_font_name(), DEFAULT_FONT_NAME);
    }
}
