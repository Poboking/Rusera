//! W28-L4 第四批：`ConsoleBuiltinHost` 控制台委托的 session 侧可执行形态。
//!
//! 对齐 Kotlin `ConsoleBuiltinHost.kt:266-294`（consoleLines/popPrintingLines）、
//! `:357`（lineIsEmpty）、`:365`（textBox）、`:249`（consoleStyle）、`:377`（configOverrides 转发）。
//! host crate 本轮只读；`HostBundle` 已持有 `HostConsole`/`HostStyleState`，本模块以本地
//! trait 把这些读数收敛成 session 可调用的委托面（铁律 11：同一语义只落一处，不复制行缓冲）。
//!
//! 音频四件套（soundChannels/isPlayingSound/isPlayingBgm/audio）、SQL 驱动、字形掩码依赖
//! host/fn 未落地的跨 crate 接口；host 已有 `HostAudio`/`SqlPort` 端口，Session 经
//! `host_mut().audio_mut()` / `set_sql_port` 直接消费，不在此伪造平行 trait。
#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use rusera_vm_host::HostBundle;
use rusera_vm_ports::host_state::{ConsolePort, ConsoleStyleSnapshot};

/// 控制台宿主委托面（对齐 Kotlin `ConsoleBuiltinHost` 的自包含读数/写口）。
pub trait SessionConsoleDelegate {
    /// `consoleLines`：当前显示行纯文本快照（`ConsoleBuiltinHost.kt:266-271`）。
    fn console_display_lines(&self) -> Vec<String>;

    /// `popPrintingLines`：读取即消费待决 HTML 打印缓冲（`:289-294`；HostConsole FIFO 弹出）。
    fn console_pop_printing_html(&mut self) -> String;

    /// `lineIsEmpty`：待决打印缓冲是否为空（`:357`；HostConsole.empty_line，ConsolePort 为 `&mut`）。
    fn console_line_is_empty(&mut self) -> bool;

    /// `textBox`：控制台文本框内容（`:365`；ConsolePort 为 `&mut`）。
    fn console_text_box(&mut self) -> String;

    /// 写文本框（GETTEXTBOX/SETTEXTBOX 通道）。
    fn console_set_text_box(&mut self, text: &str);

    /// `consoleStyle`：当前宿主样式快照（`:249`；HostStyleState.snapshot）。
    fn console_style_snapshot(&self) -> ConsoleStyleSnapshot;
}

impl SessionConsoleDelegate for HostBundle {
    fn console_display_lines(&self) -> Vec<String> {
        let console = self.console();
        let count = console.line_count();
        (0..count)
            .map(|i| {
                console
                    .line_at(i)
                    .map(|s| s.to_string())
                    .unwrap_or_default()
            })
            .collect()
    }

    fn console_pop_printing_html(&mut self) -> String {
        self.console_mut().html_pop_printing_str().to_string()
    }

    fn console_line_is_empty(&mut self) -> bool {
        self.console_mut().empty_line()
    }

    fn console_text_box(&mut self) -> String {
        self.console_mut().text_box().to_string()
    }

    fn console_set_text_box(&mut self, text: &str) {
        self.console_mut().set_text_box_str(text);
    }

    fn console_style_snapshot(&self) -> ConsoleStyleSnapshot {
        self.style().snapshot().clone()
    }
}

/// `configOverrides` 委托投影（`ConsoleBuiltinHost.kt:377` 转发 `delegate.configOverrides`）。
///
/// Rust 侧配置真值在 Session 注入内核的 config_map（`EffectiveConfig` 大写键表，
/// `Session::config_map()`）；本函数只做键序归一的只读 BTreeMap 投影，不复制配置解析。
pub fn config_overrides_from_map(
    map: &std::collections::HashMap<String, String>,
) -> BTreeMap<String, String> {
    map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_lines_and_pop_fifo() {
        let mut host = HostBundle::new();
        host.console_mut().push_line_str("alpha");
        host.console_mut().push_line_str("beta");
        let lines = host.console_display_lines();
        assert_eq!(lines, vec!["alpha".to_string(), "beta".to_string()]);

        host.console_mut().push_printing_html_str("<p>one</p>");
        host.console_mut().push_printing_html_str("<p>two</p>");
        assert_eq!(host.console_pop_printing_html(), "<p>one</p>");
        assert_eq!(host.console_pop_printing_html(), "<p>two</p>");
        assert_eq!(host.console_pop_printing_html(), "");
    }

    #[test]
    fn text_box_and_empty_line_delegate() {
        let mut host = HostBundle::new();
        host.console_set_text_box("abc");
        assert_eq!(host.console_text_box(), "abc");
        assert!(!host.console_line_is_empty());
        host.console_mut().set_empty_line(true);
        assert!(host.console_line_is_empty());
    }

    #[test]
    fn style_snapshot_clones_live_state() {
        let host = HostBundle::new();
        let expected_font = host.style().snapshot().font_name.clone();
        let snap = host.console_style_snapshot();
        assert_eq!(snap.font_name, expected_font);
    }

    #[test]
    fn config_overrides_projection_sorted() {
        let mut map = std::collections::HashMap::new();
        map.insert("B".to_string(), "2".to_string());
        map.insert("A".to_string(), "1".to_string());
        let out = config_overrides_from_map(&map);
        assert_eq!(
            out.keys().collect::<Vec<_>>(),
            vec![&"A".to_string(), &"B".to_string()]
        );
    }
}
