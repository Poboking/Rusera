//! 控制台显示行模型：把 `KernelExec` 的 console chunk 折叠成 golden 的
//! `DisplayLine` 语义（一行 = 若干 Text chunk + 可选 Newline），再按采集轮次
//! 展开成 print/newline 事件。文本按 UTF-16 code unit 保留（不做折行、不改写
//! 富文本标签）；普通打印文本内嵌的 `\n` 按 Kotlin sink 口径拆成独立显示行，
//! 空段补空格（见 [`DisplayModel::feed_text`]）。

use rusera_vm_exec::{ConsoleDelta, PrintKind};
use rusera_vm_host::host_logic::button_string::split_button;
use rusera_vm_session::Session;
use rusera_vm_text::width::display_code_point;

/// golden 采集时的默认控制台宽度（格；`emuera.config` 的 800×480 / 18px 字号口径）。
const DEFAULT_CONSOLE_WIDTH: usize = 199;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayLine {
    pub units: Vec<u16>,
    /// 以 `PrintKind::Newline` 结束；否则是等待时尚未换行的尾行。
    pub ended: bool,
}

#[derive(Clone, Debug, Default)]
pub struct DisplayModel {
    lines: Vec<DisplayLine>,
    current: Vec<u16>,
    /// 当前逻辑行的原始打印块边界（每个 `PrintKind::Text` 一块；Kotlin 的 TextSpan）。
    /// 自动按钮折行时，跨块的按钮段要按这些边界拆成多个 ButtonSpan。
    current_segments: Vec<Vec<u16>>,
    /// 自上一条 Newline 以来是否收到过 Text 块（含空 Text，如 `PRINTL`）。
    /// 用于区分「打印文本内 `\n`/打印收尾换行产生的空行」（golden 记为 `' '` print）
    /// 与「连续裸 Newline 语句」（golden 只发 newline 事件，共 29 例）。
    saw_text_since_newline: bool,
    /// 引号感知标签扫描：当前是否位于 `<...>` 标签内（跨 chunk 保持）。
    tag_open: bool,
    /// 标签内当前引号（`'`=0x27 / `"`=0x22）；`None` 表示标签属性间隙。
    tag_quote: Option<u16>,
}

/// 把一行普通文本按 Kotlin `LineBufferConsoleSink` 的显示路径切成若干显示行：
/// 1. `splitAutoButtons` → `ButtonStringCreator.splitButton` 产出可选/不可选段；
/// 2. `splitTextRun` 把每个切分结果按原始 TextSpan 边界重映射成多个 ButtonSpan
///    （跨块的可选段在每块边界拆开，后续 layout 各自整段换行——golden 8569 即此形）；
/// 3. 可选段是 `ButtonSpan`：若当前行 `col + 段宽 > width` 则整段换到新行；
/// 4. 之后逐字符按 `CellWidth.displayCodePoint` 累计，超宽则断行。
fn layout_plain_segments(segments: &[Vec<u16>], width: usize) -> Vec<Vec<u16>> {
    let texts: Vec<String> = segments
        .iter()
        .map(|s| encode_lossless_utf16(s))
        .collect();
    let joined: String = texts.concat();
    let pieces = split_button(&joined);
    // 原 TextSpan 在 joined 中的字符边界。
    let mut bounds: Vec<usize> = Vec::with_capacity(texts.len() + 1);
    bounds.push(0);
    let mut acc = 0usize;
    for t in &texts {
        acc += t.chars().count();
        bounds.push(acc);
    }
    // splitButton 的结果按原 TextSpan 边界切分，得到 layout 看到的 ButtonSpan/TextSpan 序列。
    let mut mapped: Vec<(String, bool)> = Vec::new();
    let mut pos = 0usize;
    let mut seg_idx = 0usize;
    for piece in pieces {
        let mut remaining: Vec<char> = piece.text.chars().collect();
        while !remaining.is_empty() {
            while seg_idx + 1 < bounds.len() && bounds[seg_idx + 1] <= pos {
                seg_idx += 1;
            }
            let seg_end = bounds.get(seg_idx + 1).copied().unwrap_or(pos);
            let take = (seg_end.saturating_sub(pos)).min(remaining.len());
            if take == 0 {
                // 空前缀或越界保护：整段并入，避免死循环。
                mapped.push((remaining.iter().collect(), piece.can_select));
                pos += remaining.len();
                break;
            }
            let part: String = remaining.drain(..take).collect();
            mapped.push((part, piece.can_select));
            pos += take;
        }
    }
    let mut rows: Vec<Vec<u16>> = Vec::new();
    let mut cur: Vec<u16> = Vec::new();
    let mut col = 0usize;
    let new_row = |rows: &mut Vec<Vec<u16>>, cur: &mut Vec<u16>, col: &mut usize| {
        if !cur.is_empty() {
            rows.push(std::mem::take(cur));
            *col = 0;
        }
    };
    for (text, can_select) in mapped {
        if text.is_empty() {
            continue;
        }
        if can_select {
            let pw: usize = layout_tokens(&text).iter().map(|(w, _)| *w).sum();
            if col > 0 && col + pw > width {
                new_row(&mut rows, &mut cur, &mut col);
            }
        }
        for (cells, units) in layout_tokens(&text) {
            if col > 0 && col + cells > width {
                new_row(&mut rows, &mut cur, &mut col);
            }
            cur.extend_from_slice(&units);
            col += cells;
        }
    }
    new_row(&mut rows, &mut cur, &mut col);
    if rows.is_empty() {
        rows.push(Vec::new());
    }
    rows
}

// String 不能保存未配对代理项。布局前把每个孤立代理项编码成私有区双码元，
// 输出行再还原成原始 u16；原本就在私有区的 U+E000 以双写自转义。
const LONE_MARK: char = '\u{E000}';
const LONE_BASE: u32 = 0xE001;

fn encode_lossless_utf16(units: &[u16]) -> String {
    let mut out = String::new();
    for item in char::decode_utf16(units.iter().copied()) {
        match item {
            Ok(ch) if ch == LONE_MARK => {
                out.push(LONE_MARK);
                out.push(LONE_MARK);
            }
            Ok(ch) => out.push(ch),
            Err(err) => {
                let u = err.unpaired_surrogate();
                out.push(LONE_MARK);
                out.push(char::from_u32(LONE_BASE + u32::from(u - 0xD800)).expect("BMP PUA"));
            }
        }
    }
    out
}

/// 编码文本 → `(显示格宽, 原始 UTF-16 码元)`；孤立代理符按替换符的 1 格宽参与折行，
/// 但写回行内容时保留原码元，不走有损替换。
fn layout_tokens(text: &str) -> Vec<(usize, Vec<u16>)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == LONE_MARK && i + 1 < chars.len() {
            let next = chars[i + 1];
            if next == LONE_MARK {
                out.push((display_code_point(ch as i32), vec![0xE000]));
                i += 2;
                continue;
            }
            let code = next as u32;
            if (LONE_BASE..LONE_BASE + 0x800).contains(&code) {
                let lone = 0xD800u16 + (code - LONE_BASE) as u16;
                out.push((display_code_point(0xFFFD), vec![lone]));
                i += 2;
                continue;
            }
        }
        let mut units = Vec::new();
        let mut buf = [0u16; 2];
        units.extend_from_slice(ch.encode_utf16(&mut buf));
        out.push((display_code_point(ch as i32), units));
        i += 1;
    }
    out
}

impl DisplayModel {
    fn push_unit(&mut self, u: u16) {
        self.current.push(u);
        if self.current_segments.is_empty() {
            self.current_segments.push(Vec::new());
        }
        if let Some(seg) = self.current_segments.last_mut() {
            seg.push(u);
        }
    }
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, delta: ConsoleDelta) {
        for chunk in delta.chunks {
            match chunk.kind {
                PrintKind::Text => {
                    self.saw_text_since_newline = true;
                    let units = chunk.text.units();
                    if !units.is_empty() {
                        self.current_segments.push(Vec::new());
                    }
                    self.feed_text(units);
                }
                PrintKind::Newline => {
                    self.close_current_line();
                    self.saw_text_since_newline = false;
                }
            }
        }
    }

    /// 普通打印文本按 `\n` 分段，对齐 Kotlin `LineBufferConsoleSink.print(text, lineEnd)`
    /// （`LineBufferConsoleSink.kt:1979-2005`，spec `EmueraConsole.cs:3167-3189`）：
    /// 文本内每个 `\n` 关闭一行；空段补一个空格单元（golden 空行事件为 print `' '` + newline，
    /// 标题屏 `PRINTFORML %"\n"*34%` 即此形）。
    ///
    /// 引号/标签感知：HTML 标签属性内的 LF（golden 58 条 `<nonbutton title='...'>` 中
    /// `title='初始剧本\n内容量适中…'`）必须原样保留在同一显示行，不能二次切分。
    /// 规则参照 Kotlin `findTagEnd`（`LineBufferConsoleSink.kt:1750-1764`）：进入 `<` 后，
    /// 引号内的 `>`/LF 都不改变标签状态；标签内（含引号属性值）的 LF 作为普通单元保留，
    /// 仅在非标签上下文把 LF 当行分隔。exec 的 `split_html_display_lines` 已先按标签感知
    /// 把含属性内 LF 的整行作为单 chunk 发出，这里是 display 层的第二道保真。
    fn feed_text(&mut self, units: &[u16]) {
        for &u in units {
            if self.tag_open {
                match self.tag_quote {
                    Some(q) => {
                        if u == q {
                            self.tag_quote = None;
                        }
                        // 引号属性内：LF、`>`、`<` 均原样保留（不切行、不嵌套标签）。
                        self.push_unit(u);
                    }
                    None => {
                        if u == 0x27 || u == 0x22 {
                            self.tag_quote = Some(u);
                        } else if u == b'>' as u16 {
                            self.tag_open = false;
                        } else if u == '\n' as u16 {
                            // 未闭合 '<' 只是普通正文：换行不能被永久当成标签内容吞掉。
                            self.tag_open = false;
                            self.close_current_line();
                            continue;
                        }
                        // 标签属性间隙的 LF 同样保留（exec 已保证整标签为单 chunk）。
                        self.push_unit(u);
                    }
                }
            } else if u == b'<' as u16 {
                self.tag_open = true;
                self.push_unit(u);
            } else if u == '\n' as u16 {
                self.close_current_line();
            } else {
                self.push_unit(u);
            }
        }
    }

    fn close_current_line(&mut self) {
        // 真实行边界（非标签 LF 或 PrintKind::Newline）复位标签扫描，避免跨屏泄漏。
        self.tag_open = false;
        self.tag_quote = None;
        let units = std::mem::take(&mut self.current);
        let segments = std::mem::take(&mut self.current_segments);
        if units.is_empty() {
            if self.saw_text_since_newline {
                // 打印路径产生的空行：golden 以单个空格作为 print 载荷。
                self.lines.push(DisplayLine {
                    units: vec![0x20],
                    ended: true,
                });
            } else {
                // 连续裸换行：只发 newline 事件（render 对空 units 跳过 print）。
                self.lines.push(DisplayLine {
                    units: Vec::new(),
                    ended: true,
                });
            }
        } else if units.contains(&(b'<' as u16)) {
            self.lines.push(DisplayLine { units, ended: true });
        } else {
            // 普通文本行（无 HTML 标签）按 Kotlin `LineBufferConsoleSink` 的自动按钮切分
            // （`ButtonStringCreator.splitButton`）+ `layoutRows` 折行（宽度 199、按钮整段
            // 优先换行）产出显示行。带标签的行保留原样，由 HTML 段布局路径处理。
            let segs = if segments.is_empty() {
                vec![units]
            } else {
                segments
            };
            for row in layout_plain_segments(&segs, DEFAULT_CONSOLE_WIDTH) {
                self.lines.push(DisplayLine {
                    units: row,
                    ended: true,
                });
            }
        }
    }

    /// 当前完整显示面（golden 的 `console.lines()` 快照）。已结束的行全部保留；
    /// 尚未显式换行的非空尾行作为一条 `ended=true` 行保留——等待点采集时 C# 采集器按
    /// `PrintStringBuffer.isLastLineEnd`（最后一次 `Console.Print(str,lineEnd)` 的标记，
    /// `PrintStringBuffer.cs:66-68,183`）给末条 display line 写 newline 事件；普通 PRINT
    /// （无 L/W）不发显式 `Console.NewLine()`，但默认 `lineEnd=true`，故尾行在快照里收尾。
    /// 空且未换行的尾行不占行。
    pub fn snapshot(&self) -> Vec<DisplayLine> {
        let mut out = self.lines.clone();
        if !self.current.is_empty() {
            out.push(DisplayLine {
                units: self.current.clone(),
                ended: true,
            });
        }
        out
    }

    pub fn line_count(&self) -> usize {
        self.snapshot().len()
    }

    /// 取出当前等待点的完整显示面（已结束行 + 未结束尾行）并清空模型。
    ///
    /// driver 按屏增量写 events.jsonl：每个等待点只落本屏新累积的行，与 golden
    /// 采集器（RealTurnCapture.kt 每屏 `console.lines()` 增量记录）同口径；
    /// 下一轮 `feed` 从空模型重新累积。注意这与 [`Self::snapshot`] 不同——后者
    /// 只克隆不清空，用于只读检查（如 stop_on 文本检索）。
    pub fn drain_screen(&mut self) -> Vec<DisplayLine> {
        let mut out = std::mem::take(&mut self.lines);
        if !self.current.is_empty() {
            out.push(DisplayLine {
                units: std::mem::take(&mut self.current),
                ended: false,
            });
        }
        self.current_segments.clear();
        out
    }

    /// W21-L1：取当前等待点的**完整屏幕**显示行（golden 口径）。
    ///
    /// desktop 采集器 `RealTurnCapture.kt:343,364-375` 在每个等待点把
    /// `console.lines()` 当前完整屏幕逐行写 events.jsonl（step0=48 行、step1=6 行、
    /// step2=11 行，全屏非增量）；本方法从 `sess.console_snapshot_delta()` 取内核当前
    /// 存活控制台窗口（含 CLEARLINE 截断后的真实屏幕面；窗口淘汰后从保留的 `seq_base`
    /// 起，见 `ConsoleRetention`），用**全新模型**折叠重建当屏，
    /// 不使用 [`Self::drain_console`] 喂入 `self` 的增量状态，避免跨屏残留污染。
    ///
    /// `ended` 语义对齐 golden `DisplayLine.isLineEnd`（`LineBufferConsoleSink.kt:489-490`、
    /// `RealTurnCapture.kt:372-374`）：被 Newline/文本内 LF 收尾的行 `ended=true`，
    /// 等待时尚未换行的非空尾行 `ended=false`（render 只发 print 不发 newline）。
    /// 重建后清空 `self` 增量累积态（driver 只消费返回的 `Vec<DisplayLine>`）。
    pub fn take_screen(&mut self, sess: &mut Session) -> Vec<DisplayLine> {
        let delta = sess.console_snapshot_delta();
        let lines = Self::rebuild_from_delta(delta);
        self.reset();
        lines
    }

    /// 用一份控制台片段序列（通常是 seq 0 全量快照）重建完整显示面。
    ///
    /// 纯函数式关联方法：不依赖 `Session`，供 `tests/screen_shape.rs` 用 golden
    /// events/screen hex 回放；`take_screen` 是它的会话接线薄壳。
    pub fn rebuild_from_delta(delta: ConsoleDelta) -> Vec<DisplayLine> {
        let mut model = DisplayModel::new();
        model.feed(delta);
        model.snapshot()
    }

    /// 清空模型全部累积状态（`take_screen` 全屏重建后调用；增量 drain 路径不受影响）。
    fn reset(&mut self) {
        self.lines.clear();
        self.current.clear();
        self.current_segments.clear();
        self.saw_text_since_newline = false;
        self.tag_open = false;
        self.tag_quote = None;
    }
}

#[cfg(test)]
mod tag_tests {
    use super::*;

    fn units(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn unclosed_tag_does_not_swallow_newline() {
        let mut d = DisplayModel::default();
        d.feed_text(&units("<abc\nX"));
        let lines = d.snapshot();
        assert_eq!(lines.len(), 2, "newline must close the malformed tag and the line");
        assert_eq!(String::from_utf16(&lines[0].units).unwrap(), "<abc");
        assert_eq!(String::from_utf16(&lines[1].units).unwrap(), "X");
    }
}

/// 读出会话新增的控制台片段并喂给显示模型（W21 脚手架：从 driver.rs 迁入）。
pub fn drain_console(sess: &mut Session, model: &mut DisplayModel) -> bool {
    let mut changed = false;
    loop {
        let since = sess.console_cursor();
        let delta = sess.take_console_delta();
        if delta.chunks.is_empty() {
            break;
        }
        if delta.seq_base > since {
            // 游标起点已滚出 exec 保留窗口：本次是全屏窗口，不是连续增量；清空旧增量模型。
            model.reset();
        }
        changed = true;
        model.feed(delta);
    }
    changed
}

/// 小写 4 位十六进制/UTF-16 code unit，即 `utf16le_hex` 字段。
pub fn utf16le_hex(units: &[u16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(units.len() * 4);
    for &u in units {
        for b in u.to_le_bytes() {
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

/// 为一个等待点的完整显示面写事件，seq 全局 0 起递增。
/// print 记录带 `utf16le_hex`（非空文本），newline 记录不带（golden 形状）。
pub fn render_screen_events(
    step: usize,
    lines: &[DisplayLine],
    next_seq: &mut u64,
    out: &mut String,
) {
    use std::fmt::Write as _;
    for (line_no, line) in lines.iter().enumerate() {
        if !line.units.is_empty() {
            let _ = writeln!(
                out,
                "{{\"seq\":{},\"kind\":\"print\",\"utf16le_hex\":\"{}\",\"step\":{},\"line\":{}}}",
                *next_seq,
                utf16le_hex(&line.units),
                step,
                line_no
            );
            *next_seq += 1;
        }
        if line.ended {
            let _ = writeln!(
                out,
                "{{\"seq\":{},\"kind\":\"newline\",\"step\":{},\"line\":{}}}",
                *next_seq, step, line_no
            );
            *next_seq += 1;
        }
    }
}

/// 拼接显示面为可检索文本（用于 `--stop-on`）。
pub fn lines_plain_text(lines: &[DisplayLine]) -> String {
    let mut s = String::new();
    for line in lines {
        for chunk in line.units.chunks(4096) {
            s.push_str(&String::from_utf16_lossy(chunk));
        }
        if line.ended {
            s.push('\n');
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusera_vm_exec::ConsoleChunk;
    use rusera_vm_types::ErbStr;

    fn chunk(seq: u64, kind: PrintKind, text: &[u16]) -> ConsoleChunk {
        ConsoleChunk {
            seq,
            kind,
            text: ErbStr::from_units(text),
            fore: None,
            back: None,
            text_bg: None,
            font_style: 0,
            font_face: ErbStr::from_units(&[]),
            alignment: 0,
        }
    }

    #[test]
    fn utf16le_hex_keeps_code_units_little_endian() {
        assert_eq!(utf16le_hex(&[0x0061, 0x20ac]), "6100ac20");
        // 非 BMP：'𠀀' = U+20000 => D840 DC00
        assert_eq!(utf16le_hex(&[0xd840, 0xdc00]), "40d800dc");
        assert_eq!(utf16le_hex(&[]), "");
    }

    #[test]
    fn model_folds_text_then_newline_and_drops_empty_text() {
        let mut m = DisplayModel::new();
        m.feed(ConsoleDelta {
            seq_base: 0,
            chunks: vec![
                chunk(0, PrintKind::Text, &[]),
                chunk(1, PrintKind::Text, &[0x0041]),
                chunk(2, PrintKind::Text, &[0x0042]),
                chunk(3, PrintKind::Newline, &[]),
                chunk(4, PrintKind::Newline, &[]),
                chunk(5, PrintKind::Text, &[0x0043]),
            ],
        });
        let lines = m.snapshot();
        assert_eq!(
            lines,
            vec![
                DisplayLine {
                    units: vec![0x0041, 0x0042],
                    ended: true
                },
                DisplayLine {
                    units: vec![],
                    ended: true
                },
                DisplayLine {
                    units: vec![0x0043],
                    ended: true
                }
            ]
        );
        let mut out = String::new();
        let mut seq = 0;
        render_screen_events(3, &lines, &mut seq, &mut out);
        // 空行只有 newline；快照尾行按 IsLineEnd 标记收尾（print + newline）。
        assert_eq!(seq, 5);
        let recs: Vec<&str> = out.lines().collect();
        assert_eq!(recs.len(), 5);
        assert!(recs[0].contains("\"seq\":0,\"kind\":\"print\",\"utf16le_hex\":\"41004200\",\"step\":3,\"line\":0"));
        assert!(recs[1].contains("\"seq\":1,\"kind\":\"newline\",\"step\":3,\"line\":0"));
        assert!(recs[2].contains("\"seq\":2,\"kind\":\"newline\",\"step\":3,\"line\":1"));
        assert!(recs[3].contains("\"seq\":3,\"kind\":\"print\",\"utf16le_hex\":\"4300\",\"step\":3,\"line\":2"));
        assert!(recs[4].contains("\"seq\":4,\"kind\":\"newline\",\"step\":3,\"line\":2"));
    }

    #[test]
    fn drain_screen_returns_accumulated_lines_and_clears_model() {
        let mut m = DisplayModel::new();
        m.feed(ConsoleDelta {
            seq_base: 0,
            chunks: vec![
                chunk(0, PrintKind::Text, &[0x0041]),
                chunk(1, PrintKind::Newline, &[]),
                chunk(2, PrintKind::Text, &[0x0042]),
            ],
        });
        let first = m.drain_screen();
        assert_eq!(
            first,
            vec![
                DisplayLine { units: vec![0x0041], ended: true },
                DisplayLine { units: vec![0x0042], ended: false },
            ]
        );
        assert!(m.snapshot().is_empty());
        // 清空后下一轮只累积新行，不重复上一屏。
        m.feed(ConsoleDelta {
            seq_base: 0,
            chunks: vec![chunk(3, PrintKind::Text, &[0x0043])],
        });
        let second = m.drain_screen();
        assert_eq!(second, vec![DisplayLine { units: vec![0x0043], ended: false }]);

        let mut m = DisplayModel::new();
        m.feed(ConsoleDelta {
            seq_base: 0,
            chunks: vec![
                chunk(0, PrintKind::Text, &[0x004F, 0x004C, 0x0044]),
                chunk(1, PrintKind::Newline, &[]),
            ],
        });
        let _ = m.drain_screen();
        m.feed(ConsoleDelta {
            seq_base: 2,
            chunks: vec![chunk(2, PrintKind::Text, &[0x004E, 0x0045, 0x0057])],
        });
        assert_eq!(
            m.snapshot(),
            vec![DisplayLine { units: vec![0x004E, 0x0045, 0x0057], ended: true }],
            "stale segment state must not prefix new-screen text"
        );
    }

    #[test]
    fn rebuild_from_delta_uses_fresh_model_and_reset_clears_incremental_state() {
        // 模拟 drain_console 先把旧屏增量喂进 self（W20 路径）。
        let mut m = DisplayModel::new();
        m.feed(ConsoleDelta {
            seq_base: 0,
            chunks: vec![
                chunk(0, PrintKind::Text, &[0x0041]),
                chunk(1, PrintKind::Newline, &[]),
                chunk(2, PrintKind::Text, &[0x0042]),
            ],
        });
        assert_eq!(m.snapshot().len(), 2);

        // CLEARLINE 后 seq0 快照只剩新屏（B）；rebuild 必须只返回存活面，
        // 不得把 self 里的旧增量（A）拼回来。
        let survivors = ConsoleDelta {
            seq_base: 0,
            chunks: vec![
                chunk(10, PrintKind::Text, &[0x0043]),
                chunk(11, PrintKind::Newline, &[]),
            ],
        };
        let rebuilt = DisplayModel::rebuild_from_delta(survivors);
        assert_eq!(
            rebuilt,
            vec![DisplayLine {
                units: vec![0x0043],
                ended: true
            }]
        );

        // take_screen 重建后 reset：self 增量态清空，下一轮 drain 从空模型累积。
        m.reset();
        assert!(m.snapshot().is_empty());
        m.feed(ConsoleDelta {
            seq_base: 0,
            chunks: vec![chunk(3, PrintKind::Text, &[0x0044])],
        });
        assert_eq!(m.snapshot()[0].units, vec![0x0044]);
    }

    #[test]
    fn embedded_lf_splits_into_space_padded_lines_and_bare_newlines_stay_empty() {
        let mut m = DisplayModel::new();
        m.feed(ConsoleDelta {
            seq_base: 0,
            chunks: vec![
                // PRINTFORML %"\n"*3% 形态：3 个 LF 的 Text + 收尾 Newline。
                chunk(0, PrintKind::Text, &[0x000a, 0x000a, 0x000a]),
                chunk(1, PrintKind::Newline, &[]),
                // 普通打印 + 换行。
                chunk(2, PrintKind::Text, &[0x0041]),
                chunk(3, PrintKind::Newline, &[]),
                // 连续裸 Newline（无 Text）：golden 只发 newline 事件。
                chunk(4, PrintKind::Newline, &[]),
                chunk(5, PrintKind::Newline, &[]),
            ],
        });
        let lines = m.snapshot();
        assert_eq!(lines.len(), 7);
        assert_eq!(lines[0].units, vec![0x20]);
        assert_eq!(lines[1].units, vec![0x20]);
        assert_eq!(lines[2].units, vec![0x20]);
        // 收尾 Newline 仍属本次打印调用，补第 4 个空格行。
        assert_eq!(lines[3].units, vec![0x20]);
        assert_eq!(lines[4].units, vec![0x0041]);
        assert!(lines[5].units.is_empty(), "consecutive bare newline stays empty");
        assert!(lines[6].units.is_empty(), "consecutive bare newline stays empty");
        // 空行不产 print，只产 newline；空格行产 print ' '。
        let mut out = String::new();
        let mut seq = 0;
        render_screen_events(0, &lines, &mut seq, &mut out);
        assert_eq!(seq, 12); // 4 空格 print+nl + A print+nl + 2 裸 nl
    }

    #[test]
    fn empty_console_produces_no_events() {
        let mut m = DisplayModel::new();
        m.feed(ConsoleDelta {
            seq_base: 0,
            chunks: vec![],
        });
        let mut out = String::new();
        let mut seq = 0;
        render_screen_events(0, &m.snapshot(), &mut seq, &mut out);
        assert!(out.is_empty());
        assert_eq!(seq, 0);
    }

    #[test]
    fn lf_inside_tag_attribute_is_preserved_not_split() {
        // golden 58 条 <nonbutton title='...'>：属性内 LF 与内嵌 <br> 都不得切行/截断标签。
        let html = "<nonbutton title='初始剧本\n<br>内容量适中'>按钮</nonbutton>";
        let units: Vec<u16> = html.encode_utf16().collect();
        let mut m = DisplayModel::new();
        m.feed(ConsoleDelta {
            seq_base: 0,
            chunks: vec![chunk(0, PrintKind::Text, &units)],
        });
        let lines = m.snapshot();
        assert_eq!(lines.len(), 1, "属性内 LF 必须保留在同一显示行");
        assert!(lines[0].units.contains(&0x000A));
        assert_eq!(String::from_utf16_lossy(&lines[0].units), html);

        // 标签外普通 LF 仍按行切分（回归保护）。
        let mut m2 = DisplayModel::new();
        m2.feed(ConsoleDelta {
            seq_base: 0,
            chunks: vec![
                chunk(0, PrintKind::Text, &"a\nb".encode_utf16().collect::<Vec<_>>()),
                chunk(1, PrintKind::Newline, &[]),
            ],
        });
        let lines2 = m2.snapshot();
        assert_eq!(lines2.len(), 2);
        assert_eq!(String::from_utf16_lossy(&lines2[0].units), "a");
        assert_eq!(String::from_utf16_lossy(&lines2[1].units), "b");
    }

    #[test]
    fn w25_l2_step8_button_title_attribute_preserved_by_display_fold() {
        // W25-L2 字节证据：golden real-turn/title-newgame-firstscreen/events.jsonl seq=833
        // （step=8, line=67）地图行 step8 共 15 条差异（seq833..899），mask title 后 0 残留；
        // seq833 G 长 1627 / A 长 1618，差 9 个 CJK = 「先代巫女的小屋」7 + 「境内」2，
        // 即按钮 title 地名在 actual 为空。根因在装载相位 STR/Str.csv 未回填 GStr1
        // （跨 L1/L3，见交付 hunk），不在 display 行折叠层。本用例钉住 display 不得丢标签属性值。
        let html = "<font face='ＭＳ ゴシック'><font color = '#50A0DC'>◎</font><button value = '69' title = '先代巫女的小屋'>69</button></font>";
        let units: Vec<u16> = html.encode_utf16().collect();
        let mut m = DisplayModel::new();
        m.feed(ConsoleDelta {
            seq_base: 0,
            chunks: vec![chunk(0, PrintKind::Text, &units)],
        });
        let lines = m.snapshot();
        assert_eq!(lines.len(), 1);
        let out = String::from_utf16_lossy(&lines[0].units);
        assert_eq!(out, html);
        assert!(out.contains("title = '先代巫女的小屋'"));
    }

    #[test]
    fn plain_layout_preserves_unpaired_surrogates_and_private_use_marker() {
        let input = vec![
            b'a' as u16, 0xD800, b'b' as u16, 0xDC00, b'c' as u16, 0xE000, b'd' as u16,
            0xD83D, 0xDE00, b'e' as u16,
        ];
        let rows = layout_plain_segments(&[input.clone()], 199);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0], input, "lone surrogates, literal U+E000 and valid pair must round-trip");
        // 负向对照：实际孤立代理项不是 U+FFFD。
        assert_ne!(rows[0][1], 0xFFFD);
    }

    #[test]
    fn lossless_display_fold_round_trips_every_u16_unit_and_sentinel_range_mixture() {
        // 全 u16 单码元域：孤立高/低代理与全部合法 BMP 标量（含 PUA、哨兵基址附近）逐一往返。
        for unit in 0u16..=u16::MAX {
            let rows = layout_plain_segments(&[vec![unit]], 199);
            assert_eq!(rows, vec![vec![unit]], "single u16 {unit:#06x} must round-trip");
        }
        // 字面 U+E000..=U+E801 整段（含哨兵基址/末尾外一码）+ 连续孤立代理混合 + 合法代理对。
        // 若编码/解码依赖前缀或碰撞真实私用区字符，这里会先失真。
        let mut mixed: Vec<u16> = (0xE000u16..=0xE801).collect();
        mixed.extend([0xD800, 0xD800, 0xDC00, 0xD800, 0xE000, 0xE001, 0xE801, 0xE000]);
        mixed.extend([0xD83D, 0xDE00, 0xD800, 0xE000, 0xE001, 0xDC00, 0xD801, 0xD801]);
        assert!(mixed.len() < 4096, "must stay on one display row at width 8192");
        let rows = layout_plain_segments(&[mixed.clone()], 8192);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0], mixed, "entire sentinel range and adjacent lone surrogates must round-trip");
    }
}
