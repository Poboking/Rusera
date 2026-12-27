//! 控制台选项快照的纯判据：色块标签识别、调色板连续游程掩码、同源候选偏好。
//!
//! 移植自 `core/host/ConsoleOptions.kt:14-216`。`ConsoleOption` 完整快照结构依赖
//! `LineBufferConsoleSink`（5.2k 行宿主渲染面，本波不整段移植），故这里只落**无宿主依赖**
//! 的三个纯函数与来源/视觉枚举；`accepts(request, option)` 依赖 `InputRequest`（输入等待面），
//! 留待输入端口接线时补。

/// 按钮创建来源（仅诊断/徽标，不参与可点性）。锚：ConsoleOptions.kt:14。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionOrigin {
    Explicit,
    Html,
    AutoText,
}

impl OptionOrigin {
    /// 同源候选合并时的来源优先级。锚：ConsoleOptions.kt:212-215。
    pub fn rank(self) -> u8 {
        match self {
            OptionOrigin::Explicit | OptionOrigin::Html => 2,
            OptionOrigin::AutoText => 1,
        }
    }
}

/// 选项在右栏的显式视觉类型。锚：ConsoleOptions.kt:25。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionVisual {
    Text,
    ColorSwatch,
}

/// 原版用来画色块的字符（布娃娃调色板用 `■`）。锚：ConsoleOptions.kt:112-114。
const COLOR_BLOCK_GLYPHS: &[char] = &[
    '■', '●', '◆', '▲', '▼', '★', '♥', '♦', '█', '▇', '◼', '⬛',
];

/// 字体/排版层可能插在色块旁的零宽字符。锚：ConsoleOptions.kt:117-119。
const COLOR_BLOCK_IGNORABLE: &[char] = &['\u{FE0E}', '\u{FE0F}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{2060}'];

/// 真正调色板至少要有这么多枚连续色块。锚：ConsoleOptions.kt:122。
pub const PALETTE_MIN_SWATCH_RUN: usize = 8;

/// 判定标签是不是纯色块字形（允许中间夹空白/零宽排版字符）。锚：ConsoleOptions.kt:102-110。
pub fn is_color_block_label(label: &str) -> bool {
    let mut saw_glyph = false;
    for ch in label.chars() {
        if ch.is_whitespace() || COLOR_BLOCK_IGNORABLE.contains(&ch) {
            continue;
        }
        if !COLOR_BLOCK_GLYPHS.contains(&ch) {
            return false;
        }
        saw_glyph = true;
    }
    saw_glyph
}

/// 调色板游程掩码所需的最小选项视图（行序号 + 是否色块）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwatchOption {
    pub line_serial: i64,
    pub is_swatch: bool,
}

/// 标出同一行上连续至少 `min_run` 枚色块的选项；返回与入参等长的布尔数组。
/// 锚：ConsoleOptions.kt:131-168。
pub fn palette_swatch_mask(options: &[SwatchOption], min_run: usize) -> Vec<bool> {
    let mut mask = vec![false; options.len()];
    if options.is_empty() || min_run == 0 {
        return mask;
    }
    let mut line_start = 0;
    while line_start < options.len() {
        let serial = options[line_start].line_serial;
        let mut line_end = line_start;
        while line_end < options.len() && options[line_end].line_serial == serial {
            line_end += 1;
        }
        mark_palette_runs(options, line_start, line_end, min_run, &mut mask);
        line_start = line_end;
    }
    mask
}

fn mark_palette_runs(
    options: &[SwatchOption],
    start: usize,
    end: usize,
    min_run: usize,
    mask: &mut [bool],
) {
    let mut i = start;
    while i < end {
        if !options[i].is_swatch {
            i += 1;
            continue;
        }
        let mut run_end = i + 1;
        while run_end < end && options[run_end].is_swatch {
            run_end += 1;
        }
        if run_end - i >= min_run {
            for k in i..run_end {
                mask[k] = true;
            }
        }
        i = run_end;
    }
}

/// 同**源**候选（同一 groupId 折行/跨 `<br>` 重放）留哪一条。
///
/// 来源优先级高者胜；同级时标签非空者胜（后出的分片标签为空则让位）。
/// 锚：ConsoleOptions.kt:205-210。
pub fn prefer_same_origin(
    existing_origin: OptionOrigin,
    existing_label_empty: bool,
    candidate_origin: OptionOrigin,
    candidate_label_empty: bool,
) -> bool {
    let existing_rank = existing_origin.rank();
    let candidate_rank = candidate_origin.rank();
    if candidate_rank != existing_rank {
        return candidate_rank > existing_rank;
    }
    existing_label_empty && !candidate_label_empty
}
