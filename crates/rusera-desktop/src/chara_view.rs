//! host [`CharaDisplaySnapshot`] → present [`CharaPanelData`] 适配。
//!
//! host 与 present 共用 `rusera-vm-ports::CharaDataKind` 权威枚举（host `CharaDataKind`
//! 与 present `CharaPanelFamily` 均为其 re-export/别名），故本适配器只需把
//! `snapshot.kind` 原样透传为 `family`，**不再维护手写家族映射表**。exec 侧字符串化
//! 算法仍在 `rusera-vm-exec`（禁改）；本适配器只做「已格式化显示数据 → 面板行模型」的搬运。

use rusera_present::{
    render_chara_panel, CharaBar, CharaPanelData, CharaPanelFamily, CharaPanelRow, TextLine,
};
use rusera_vm_host::{CharaDisplaySnapshot, CharaDisplayStore, HostConsole};

/// 把 host 角色显示快照映射为 present 面板数据。
///
/// PALAM 行的进度条文本已由 exec 核渲染成 `[-----.....]` 字符串；在 exec 适配器补
/// 结构化 filled/total 字段前，条文本与数值合并进 `value` 展示（`bar=None`）。
pub fn snapshot_to_panel(snapshot: &CharaDisplaySnapshot) -> CharaPanelData {
    // 单一权威类型：host snapshot.kind 就是 present CharaPanelFamily（同一类型，无映射）。
    let family: Option<CharaPanelFamily> = Some(snapshot.kind);
    let mut rows = Vec::with_capacity(snapshot.stats.len() + snapshot.palam.len());
    for stat in &snapshot.stats {
        rows.push(CharaPanelRow {
            label: stat.name.clone(),
            value: stat.display.clone(),
            bar: None,
        });
    }
    for palam in &snapshot.palam {
        rows.push(CharaPanelRow {
            label: palam.name.clone(),
            value: format!("{} {}", palam.bar, palam.value_text),
            bar: None,
        });
    }
    CharaPanelData {
        target: snapshot.target,
        family,
        title: String::new(),
        rows,
    }
}

/// 从 host 角色显示存储投影全部面板（会话级闭环：exec 发布 → HostConsole store → present）。
pub fn panels_from_store(store: &CharaDisplayStore) -> Vec<CharaPanelData> {
    store
        .all_snapshots()
        .iter()
        .map(|snapshot| snapshot_to_panel(snapshot))
        .collect()
}

/// 从 [`HostConsole`] 内嵌的 CharaDisplayStore 投影面板。
pub fn panels_from_console(console: &HostConsole) -> Vec<CharaPanelData> {
    let store = console.chara_display();
    panels_from_store(&store)
}

/// 投影并渲染为 present 文本行（headless/script 模式可直接上屏；wgpu 绘制留 presenter lane）。
pub fn render_panels_from_console(console: &HostConsole) -> Vec<TextLine> {
    panels_from_console(console)
        .iter()
        .flat_map(|panel| render_chara_panel(panel))
        .collect()
}

/// 结构化 PALAM 行构造辅助（exec 适配器后续可直接填 [`CharaBar`]）。
pub fn palam_row(
    label: impl Into<String>,
    filled: u8,
    total: u8,
    mark: char,
    value: impl Into<String>,
) -> CharaPanelRow {
    CharaPanelRow {
        label: label.into(),
        value: value.into(),
        bar: Some(CharaBar {
            filled,
            total,
            mark,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusera_vm_host::{CharaDataKind, CharaPalamEntry, CharaStatEntry};

    #[test]
    fn snapshot_maps_stats_and_palam_rows() {
        let snapshot = CharaDisplaySnapshot {
            target: 0,
            kind: CharaDataKind::Palam,
            raw_line: "体力[-----.....]     5".to_string(),
            stats: vec![CharaStatEntry {
                name: "力".to_string(),
                value: 10,
                display: "力LV10 ".to_string(),
            }],
            palam: vec![CharaPalamEntry {
                name: "体力".to_string(),
                bar: "[-----.....]".to_string(),
                value_text: "     5".to_string(),
            }],
            generation: 1,
        };
        let panel = snapshot_to_panel(&snapshot);
        assert_eq!(panel.target, 0);
        assert_eq!(panel.family, Some(CharaPanelFamily::Palam));
        assert_eq!(panel.rows.len(), 2);
        assert_eq!(panel.rows[0].label, "力");
        assert_eq!(panel.rows[0].value, "力LV10 ");
        assert_eq!(panel.rows[1].label, "体力");
        assert!(panel.rows[1].value.contains("[-----.....]"));
        assert!(panel.rows[1].value.contains('5'));
    }

    #[test]
    fn palam_row_keeps_structured_bar() {
        let row = palam_row("体力", 5, 10, '*', "5");
        assert_eq!(
            row.bar,
            Some(CharaBar {
                filled: 5,
                total: 10,
                mark: '*'
            })
        );
    }

    #[test]
    fn store_and_console_project_panels() {
        let mut store = CharaDisplayStore::new();
        store.publish_stat(
            0,
            CharaDataKind::Abl,
            "力LV10 ",
            vec![CharaStatEntry {
                name: "力".into(),
                value: 10,
                display: "力LV10 ".into(),
            }],
        );
        let panels = panels_from_store(&store);
        assert_eq!(panels.len(), 1);
        assert_eq!(panels[0].family, Some(CharaPanelFamily::Abl));
        let console = HostConsole::default();
        assert!(panels_from_console(&console).is_empty());
        assert!(render_panels_from_console(&console).is_empty());
    }

    #[test]
    fn all_authority_families_pass_through_identically_and_default_titles_unchanged() {
        let expected = [
            (CharaDataKind::Abl, CharaPanelFamily::Abl, "能力"),
            (CharaDataKind::Talent, CharaPanelFamily::Talent, "才能"),
            (CharaDataKind::Mark, CharaPanelFamily::Mark, "刻印"),
            (CharaDataKind::Exp, CharaPanelFamily::Exp, "经验"),
            (CharaDataKind::Palam, CharaPanelFamily::Palam, "参数"),
        ];
        assert_eq!(CharaDataKind::default(), CharaDataKind::Abl);
        assert_eq!(CharaDataKind::ALL.len(), expected.len());
        for (kind, family, title) in expected {
            // 同一权威类型（ports）经 host 路径与 present 别名导出：全变体逐一相等。
            assert_eq!(kind, family);
            assert_eq!(kind.default_title(), title);
            let snapshot = CharaDisplaySnapshot {
                kind,
                ..CharaDisplaySnapshot::default()
            };
            let panel = snapshot_to_panel(&snapshot);
            assert_eq!(panel.family, Some(family));
            // 默认渲染：空标题回落族名，行为与此前独立枚举时一致。
            let lines = render_chara_panel(&panel);
            assert_eq!(lines.len(), 1);
            assert_eq!(lines[0].text(), title);
        }
        // 编译期同型证明：host 公共 re-export 与 present 别名可直接互换，无运行时映射。
        fn same_type(_: rusera_vm_host::CharaDataKind, _: CharaPanelFamily) {}
        for kind in CharaDataKind::ALL {
            same_type(kind, kind);
        }
    }
}
