//! `HTML_PRINT` 族显示行数据模型（源 `core/fn/HtmlDisplay.kt`）。
//!
//! 把「一行里玩家能看到什么」压成三层（Doc/Row/Run），不复制渲染层 `TextRun`/`DisplayLine`。
//! 宿主接线时把 [`HtmlPrintRow`] 翻成既有 `DisplayLine` 即可；`kind`/`button`/`style`
//! 都有对应既有字段。对齐用本模块本地 [`HtmlAlign`]（Kotlin 用 `host.Alignment`，
//! 宿主装配时映射到 exec/ports 的对齐枚举，避免纯 fn 层反向依赖 exec）。
//!
//! C# 出处：`MinorShift.Emuera.UI.Game/HtmlManager.cs` 与 `EmueraConsole.PrintHtml`（:3203-3227）。

use rusera_vm_text::width::display_cells;

/// `FontStyle` 位值常量（`HtmlDisplay.kt:43-55`）。
/// 注意与 `LineBufferConsoleSink.Segment.styleMask` 不同：后者 4=Strikeout/8=Underline，
/// 本对象 4=Underline/8=Strikeout；接线换算 sink 掩码 = (b?1)|(i?2)|(s?4)|(u?8)。
pub mod html_style_bits {
    pub const BOLD: i32 = 1;
    pub const ITALIC: i32 = 2;
    pub const UNDERLINE: i32 = 4;
    pub const STRIKE: i32 = 8;
}

/// 行对齐（对应 `host.Alignment` 的三态；宿主映射）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HtmlAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// [`HtmlPrintRun`] 种类，对应原版四种 `AConsoleDisplayNode` 子类（`HtmlDisplay.kt:58-70`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HtmlRunKind {
    /// `ConsoleStyledString`：真正上屏的文本。
    #[default]
    Text,
    /// `ConsoleImagePart`：`ToString()` 回 AltText。
    Image,
    /// `ConsoleShapePart`：`ToString()` 回 AltText。
    Shape,
    /// `ConsoleDivPart`：自带一组子行。
    Div,
}

/// 一段文本的样式快照（`HtmlDisplay.kt:91-96`，原版 `StringStyle`）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HtmlPrintStyle {
    /// `None` = 未指定（回 Config.ForeColor）；`Some(0xRRGGBB)` = 指定过（即使等于缺省也非 None）。
    pub fore: Option<i32>,
    /// `None` = 值等于 Config.FocusColor（重建时整条省略）；否则 `0xRRGGBB`。
    pub button_color: Option<i32>,
    /// `None` = 未指定或显式空串（都回默认字体）；空串按原版归一，不保留 `""`。
    pub font_name: Option<String>,
    /// [`html_style_bits`] 的位或。
    pub style_bits: i32,
}

/// 行内一段所属按钮组（`HtmlDisplay.kt:112-119`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlPrintButton {
    pub is_button: bool,
    pub value: Option<String>,
    /// `value_is_int` = `long.TryParse` 结果；失败时 `value_int` 为 0，字符串形态仍留 `value`。
    pub value_is_int: bool,
    pub value_int: i64,
    pub title: Option<String>,
    pub pos: Option<i32>,
}

/// 行内一段（`HtmlDisplay.kt:135-141`，原版 `AConsoleDisplayNode`）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HtmlPrintRun {
    pub kind: HtmlRunKind,
    /// TEXT = Unescape 后可见文本（**UTF-16 code units**：数值实体产出的代理单元与合法/
    /// 孤立代理原样保留）；IMAGE/SHAPE = 重建 AltText 的 units；DIV = 空（子行在 `div_rows`）。
    pub text: Vec<u16>,
    pub style: HtmlPrintStyle,
    pub button: Option<HtmlPrintButton>,
    pub div_rows: Vec<HtmlPrintRow>,
}

/// 一条显示行（`HtmlDisplay.kt:158-203`，原版 `ConsoleDisplayLine`）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HtmlPrintRow {
    pub runs: Vec<HtmlPrintRun>,
    /// 整次 HTML 解析的终态对齐（同一次 HTML_PRINT 多行共享一个值）。
    pub align: HtmlAlign,
    /// 终态 `FlagNobr`。
    pub no_break: bool,
}

impl HtmlPrintRow {
    /// 原版 `ConsoleDisplayLine.ToString()` 近似：所有 run 的 text 顺序拼接（含 AltText 与
    /// DIV 子行），返回 UTF-16 units（无损）。
    pub fn plain_text_units(&self) -> Vec<u16> {
        let mut out = Vec::new();
        for run in &self.runs {
            match run.kind {
                HtmlRunKind::Div => {
                    for sub in &run.div_rows {
                        out.extend_from_slice(&sub.plain_text_units());
                    }
                }
                _ => out.extend_from_slice(&run.text),
            }
        }
        out
    }

    /// 原版 `ToString()` 的诊断/显示投影（UTF-16 → lossy String；孤立代理显示为 U+FFFD，
    /// 不用于语义比较）。
    pub fn plain_text(&self) -> String {
        String::from_utf16_lossy(&self.plain_text_units())
    }

    /// 玩家实际读到的字符：只取 TEXT 段，DIV 递归到子行可见文本，返回 UTF-16 units（无损）。
    pub fn visible_text_units(&self) -> Vec<u16> {
        let mut out = Vec::new();
        for run in &self.runs {
            match run.kind {
                HtmlRunKind::Text => out.extend_from_slice(&run.text),
                HtmlRunKind::Div => {
                    for sub in &run.div_rows {
                        out.extend_from_slice(&sub.visible_text_units());
                    }
                }
                HtmlRunKind::Image | HtmlRunKind::Shape => {}
            }
        }
        out
    }

    /// 可见文本的诊断/显示投影（lossy；语义路径用 [`Self::visible_text_units`]）。
    pub fn visible_text(&self) -> String {
        String::from_utf16_lossy(&self.visible_text_units())
    }

    /// 是否至少有一个可见字符（空行判定用）。
    pub fn has_visible_text(&self) -> bool {
        self.runs.iter().any(|run| match run.kind {
            HtmlRunKind::Text => !run.text.is_empty(),
            HtmlRunKind::Div => run.div_rows.iter().any(Self::has_visible_text),
            HtmlRunKind::Image | HtmlRunKind::Shape => false,
        })
    }

    /// 该行可见文本占的半角格数（全角=2、半角=1，口径 `rusera_vm_text::width`）。
    /// 不含折行语义（折行归宿主，它才知道窗口宽）。
    pub fn cells(&self) -> usize {
        display_cells(&self.visible_text_units())
    }
}

/// 一次 `HTML_PRINT` 的全部显示行（`HtmlDisplay.kt:219`，原版 `ConsoleDisplayLine[]`）。
///
/// 行数 = `<br>`/裸换行切出的段数（非 `<br>` 个数）：空输入 0 行；`"AB"` 1 行；
/// `"AB<br>"` 1 行（尾部 null 只收尾）；`"<br>AB"` 2 行；`"AB<br><br>CD"` 3 行。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HtmlPrintDoc {
    pub rows: Vec<HtmlPrintRow>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_run(t: &str) -> HtmlPrintRun {
        HtmlPrintRun {
            kind: HtmlRunKind::Text,
            text: t.encode_utf16().collect(),
            ..Default::default()
        }
    }

    #[test]
    fn plain_vs_visible_and_div_recursion() {
        let child = HtmlPrintRow {
            runs: vec![text_run("子"), HtmlPrintRun {
                kind: HtmlRunKind::Image,
                text: "[img]".encode_utf16().collect(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let row = HtmlPrintRow {
            runs: vec![
                text_run("AB"),
                HtmlPrintRun { kind: HtmlRunKind::Image, text: "[图]".encode_utf16().collect(), ..Default::default() },
                HtmlPrintRun { kind: HtmlRunKind::Div, text: Vec::new(), div_rows: vec![child], ..Default::default() },
            ],
            ..Default::default()
        };
        assert_eq!(row.plain_text(), "AB[图]子[img]");
        assert_eq!(row.visible_text(), "AB子");
        assert!(row.has_visible_text());
        let only_image = HtmlPrintRow {
            runs: vec![text_run(""),
                HtmlPrintRun {
                    kind: HtmlRunKind::Image,
                    text: "[img]".encode_utf16().collect(),
                    ..Default::default()
                }],
            ..Default::default()
        };
        assert!(!only_image.has_visible_text());
        let nested_empty = HtmlPrintRow {
            runs: vec![HtmlPrintRun {
                kind: HtmlRunKind::Div,
                div_rows: vec![only_image],
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(!nested_empty.has_visible_text());
    }

    #[test]
    fn cells_count_half_and_full() {
        let row = HtmlPrintRow { runs: vec![text_run("AＡ")], ..Default::default() };
        assert_eq!(row.cells(), 3); // 半角 A=1，全角 Ａ=2
        let empty = HtmlPrintRow::default();
        assert_eq!(empty.cells(), 0);
        assert!(!empty.has_visible_text());
    }
}
