//! host 投影 → present 绘制输入的 desktop 侧转接。
//!
//! 边界：`rusera-vm-host` 的 `CharaDisplayStore`/`HostConsole` 与 `rusera-present` 的
//! `CharaPanelData`/`TextLine` 互不认识；本模块只做「已投影文本行并入
//! `DisplaySnapshot.console.lines`」这一步纯转接，随后由既有
//! `ConsoleFrameComposer → WgpuPresenter → canvas` 链产出真实绘制输入。
//!
//! 不碰 exec/session crate；C3 帧门 / ButtonGeneration 的 exec 侧世代推进由对应层负责。

#![forbid(unsafe_code)]

use rusera_present::{DisplaySnapshot, TextLine};

/// 把面板文本行追加到快照控制台行尾；控制台已有正文时先插一个空行避免粘连。
///
/// 返回追加的面板行数（`lines.len()`，**不含**与既有正文之间自动插入的分隔空行）；
/// 输入为空时不改快照。快照由 `NativeSession::pump_snapshot` 每次泵拍从 `DisplayState`
/// 克隆，故这里的追加不回写会话累积模型。
pub fn append_panel_lines(snapshot: &mut DisplaySnapshot, lines: Vec<TextLine>) -> usize {
    if lines.is_empty() {
        return 0;
    }
    if !snapshot.console.lines.is_empty() {
        snapshot.console.lines.push(TextLine::new());
    }
    let added = lines.len();
    snapshot.console.lines.extend(lines);
    added
}

/// 便捷：消费快照并返回追加后的快照（函数式管线用）。
pub fn snapshot_with_panel_lines(
    mut snapshot: DisplaySnapshot,
    lines: Vec<TextLine>,
) -> DisplaySnapshot {
    append_panel_lines(&mut snapshot, lines);
    snapshot
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> TextLine {
        let mut l = TextLine::new();
        l.push_units(&text.encode_utf16().collect::<Vec<_>>());
        l
    }

    #[test]
    fn appends_panel_lines_with_separator_after_console() {
        let mut snap = DisplaySnapshot::default();
        snap.console.lines.push(line("console"));
        let added = append_panel_lines(&mut snap, vec![line("HP 10"), line("MP 5")]);
        assert_eq!(added, 2);
        assert_eq!(snap.console.lines.len(), 4, "console + 分隔空行 + 2 面板行");
        assert_eq!(snap.console.lines[0].text(), "console");
        assert!(snap.console.lines[1].is_empty(), "分隔行为空行");
        assert_eq!(snap.console.lines[2].text(), "HP 10");
        assert_eq!(snap.console.lines[3].text(), "MP 5");
    }

    #[test]
    fn empty_input_is_noop_and_first_panel_needs_no_separator() {
        let mut snap = DisplaySnapshot::default();
        assert_eq!(append_panel_lines(&mut snap, Vec::new()), 0);
        assert!(snap.console.lines.is_empty());
        assert_eq!(append_panel_lines(&mut snap, vec![line("only")]), 1);
        assert_eq!(snap.console.lines.len(), 1, "首行前不插分隔");
    }

    #[test]
    fn preserves_renderer_blank_spacing_lines() {
        let mut snap = DisplaySnapshot::default();
        let added = append_panel_lines(&mut snap, vec![TextLine::new(), line("x")]);
        assert_eq!(added, 2, "渲染器自带的空行间距原样保留");
        assert_eq!(snap.console.lines.len(), 2);
        assert!(snap.console.lines[0].is_empty());
        assert_eq!(snap.console.lines[1].text(), "x");
    }
}
