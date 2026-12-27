//! W28-L2：PrintCharaData 的 present 渲染投影（纯数据 → [`TextLine`]）。
//!
//! 分层边界：`rusera-present` 仅依赖最低公共端口层 `rusera-vm-ports` 的语义枚举
//! [`CharaDataKind`]（本模块以兼容别名 [`CharaPanelFamily`] 导出），**不依赖 `rusera-vm-host`**，
//! 因此不存在 present ↔ host 循环。host 侧 `CharaDisplayStore`（`rusera-vm-host`）持有
//! exec 核产出的快照，desktop 适配层（`rusera-desktop/src/chara_view.rs`）把 host 快照搬运成
//! 本模块的 [`CharaPanelData`]（家族为同一权威类型，零映射），再由本模块做行布局/样式。
//! exec 侧字符串化算法仍在 `rusera-vm-exec`，本模块只负责「渲染面」：标题行 + 标签/数值/
//! PALAM 进度条行。
//!
//! 语义锚（Kotlin `core-vm/.../sem/PrintCharaData.kt`）：
//! - 五家族 ABL/TALENT/MARK/EXP/PALAM 的展示骨架：`:43-81`；
//! - PALAM 10 格进度条 + 右对齐数值：`:105-137`。

#![forbid(unsafe_code)]

use crate::model::{StyleRun, TextLine};
use std::borrow::Cow;

/// 兼容别名：present 的面板家族与 host `CharaDataKind` 是**同一个**权威类型
/// [`rusera_vm_ports::CharaDataKind`]（定义唯一，此处 re-export）；原变体名
/// `Abl/Talent/Mark/Exp/Palam` 与 `default_title()`（随类型定义在 ports）全部保持。
pub use rusera_vm_ports::CharaDataKind as CharaPanelFamily;

/// 一条 PALAM 进度条的结构化输入（filled/total 格数 + 填充字符）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CharaBar {
    pub filled: u8,
    pub total: u8,
    pub mark: char,
}

/// 面板一行：标签 + 可选进度条 + 数值文本。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CharaPanelRow {
    pub label: String,
    pub value: String,
    pub bar: Option<CharaBar>,
}

/// 一个角色某一族的渲染投影（desktop 适配器从 host 快照填充）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CharaPanelData {
    /// 宿主角色目标编号（desktop `CharaDisplaySnapshot.target` → 此处原样透传）。
    ///
    /// **有意保留为宿主元数据，不参与画面文本生成**：它标识这份面板属于哪个角色目标，
    /// 供宿主多目标路由/对账；present 只用它做两件事——随 `Clone`/`PartialEq` 透传，
    /// 并让 `ConsoleFrameComposer::set_chara_panels` 的相等比较把「目标换了」也判为面板变化
    /// （宁多脏一次也不把旧目标的行留在屏上）。渲染行内容只来自 `family`/`title`/`rows`，
    /// 不从 `target` 推导或伪造任何可见文字。
    pub target: i64,
    pub family: Option<CharaPanelFamily>,
    pub title: String,
    pub rows: Vec<CharaPanelRow>,
}

/// 渲染 PALAM 进度条文本：`[mark×filled, '-'×(total-filled)]`（`PrintCharaData.kt:105-137`）。
/// `total=0` 防御性按 1 格；`filled>total` 夹到 total。
pub fn palam_bar_text(filled: usize, total: usize, mark: char) -> String {
    let total = total.max(1);
    let filled = filled.min(total);
    let mut out = String::with_capacity(total + 2);
    out.push('[');
    for i in 0..total {
        out.push(if i < filled { mark } else { '-' });
    }
    out.push(']');
    out
}

fn styled(color: u32, bold: bool) -> StyleRun {
    StyleRun::explicit(0, 0, color, 0, if bold { 1 } else { 0 }, 0)
}

/// 把角色面板投影成带样式的 [`TextLine`] 列表（标题行 + 每数据行）。
///
/// 颜色口径：`0xAARRGGBB`（不透明）；标签暖金、进度条冷蓝、数值浅灰。
pub fn render_chara_panel(data: &CharaPanelData) -> Vec<TextLine> {
    let mut out = Vec::with_capacity(data.rows.len() + 1);
    let title_str = if !data.title.is_empty() {
        Cow::Borrowed(data.title.as_str())
    } else if let Some(family) = data.family {
        Cow::Borrowed(family.default_title())
    } else {
        Cow::Borrowed("")
    };
    if !title_str.is_empty() {
        let mut title = TextLine::new();
        title.push_styled(title_str.as_ref(), styled(0xFFFFE8C8, true));
        out.push(title);
    }
    for row in &data.rows {
        let mut line = TextLine::new();
        line.push_styled(&row.label, styled(0xFFFFD0A0, true));
        if let Some(bar) = row.bar {
            let bar_text = palam_bar_text(bar.filled as usize, bar.total as usize, bar.mark);
            line.push_styled(" ", styled(0xFF000000, false));
            line.push_styled(&bar_text, styled(0xFF80C0FF, false));
        }
        if !row.value.is_empty() {
            line.push_styled(" ", styled(0xFF000000, false));
            line.push_styled(&row.value, styled(0xFFE0E0E0, false));
        }
        out.push(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palam_bar_clamps_and_renders_cells() {
        assert_eq!(palam_bar_text(5, 10, '*'), "[*****-----]");
        assert_eq!(palam_bar_text(99, 4, '='), "[====]");
        assert_eq!(palam_bar_text(0, 0, 'o'), "[-]");
    }

    #[test]
    fn render_panel_title_label_bar_value() {
        let data = CharaPanelData {
            target: 0,
            family: Some(CharaPanelFamily::Palam),
            title: "体力".to_string(),
            rows: vec![CharaPanelRow {
                label: "体力".to_string(),
                value: "     5".to_string(),
                bar: Some(CharaBar {
                    filled: 5,
                    total: 10,
                    mark: '*',
                }),
            }],
        };
        let lines = render_chara_panel(&data);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text(), "体力");
        // 整行精确字符串：标签 + 空格 + 10 格条 + 空格 + 值（含前导空格）。
        assert_eq!(lines[1].text(), "体力 [*****-----]      5");
        // 样式段已登记（标签 + 分隔空格 + 条 + 分隔空格 + 值 = 5 段）。
        assert_eq!(lines[1].style_runs.len(), 5);
    }

    #[test]
    fn empty_panel_renders_no_lines() {
        assert!(render_chara_panel(&CharaPanelData::default()).is_empty());
    }

    #[test]
    fn empty_title_falls_back_to_family_label() {
        let data = CharaPanelData {
            target: 0,
            family: Some(CharaPanelFamily::Talent),
            title: String::new(),
            rows: Vec::new(),
        };
        let lines = render_chara_panel(&data);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text(), CharaPanelFamily::Talent.default_title());
    }

    #[test]
    fn family_is_the_single_ports_authority_and_all_default_titles_unchanged() {
        let expected = [
            (CharaPanelFamily::Abl, "能力"),
            (CharaPanelFamily::Talent, "才能"),
            (CharaPanelFamily::Mark, "刻印"),
            (CharaPanelFamily::Exp, "经验"),
            (CharaPanelFamily::Palam, "参数"),
        ];
        for (family, title) in expected {
            // present 兼容名与 ports/host 权威类型是同一类型（无映射表/无第二枚举）。
            let authority: rusera_vm_ports::CharaDataKind = family;
            assert_eq!(authority, family);
            assert_eq!(family.default_title(), title);
            let data = CharaPanelData {
                target: 0,
                family: Some(family),
                title: String::new(),
                rows: Vec::new(),
            };
            let lines = render_chara_panel(&data);
            assert_eq!(lines.len(), 1);
            assert_eq!(lines[0].text(), title);
        }
        assert_eq!(CharaPanelFamily::ALL.len(), expected.len());
    }
}
