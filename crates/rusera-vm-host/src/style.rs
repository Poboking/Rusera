//! 控制台样式状态宿主实现（`StyleStatePort`，A4-R3）。
//!
//! 默认值与 Kotlin `LineBufferConsoleSink` 构造缺省一致：
//! - 当前 fore/back 未显式设置（`None`），回落 Config.ForeColor / BackColor；
//! - defFore 0xC0C0C0、defBack 0x000000、focus 0xFFFF00（ConfigData.cs:68-70）；
//! - 字体名 "ＭＳ ゴシック"（ConfigData.cs:65）、样式掩码 0、对齐 0=LEFT；
//! - redraw 1（`ConsoleRedraw.Normal`，LineBufferConsoleSink.kt:600）；
//! - PrintCPerLine 3、PrintCLength 25（ConfigData.cs:63-64）。
//!
//! 快照仍是唯一状态：内核侧写入由 exec `sync_host_style` 在样式语句
//! （SETCOLOR/RESETCOLOR/ALIGNMENT/REDRAW 等）之后经 `style_mut().snapshot_mut()` 完成；
//! 宿主/会话另会按 config 默认与 emuera.config `FONT NAME` 播种默认字体、调用
//! `set_print_c_*`，测试也可直接观测/设置快照，均写同一对象而非第二份状态。
//! `invoke` 文本派发已上移到 builtins，本类型不覆写它，沿用 `StyleStatePort` 默认错误实现。

use rusera_vm_ports::host_state::{
    ConsoleStyleSnapshot, StyleStatePort, DEFAULT_PRINT_C_LENGTH, DEFAULT_PRINT_C_PER_LINE,
};

/// 默认样式宿主状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostStyleState {
    snapshot: ConsoleStyleSnapshot,
    print_c_per_line: i64,
    print_c_length: i64,
}

impl Default for HostStyleState {
    fn default() -> Self {
        Self {
            snapshot: ConsoleStyleSnapshot::default(),
            print_c_per_line: DEFAULT_PRINT_C_PER_LINE,
            print_c_length: DEFAULT_PRINT_C_LENGTH,
        }
    }
}

impl HostStyleState {
    pub fn snapshot(&self) -> &ConsoleStyleSnapshot {
        &self.snapshot
    }

    pub fn snapshot_mut(&mut self) -> &mut ConsoleStyleSnapshot {
        &mut self.snapshot
    }

    pub fn print_c_per_line(&self) -> i64 {
        self.print_c_per_line
    }

    pub fn set_print_c_per_line(&mut self, v: i64) {
        self.print_c_per_line = v;
    }

    pub fn print_c_length(&self) -> i64 {
        self.print_c_length
    }

    pub fn set_print_c_length(&mut self, v: i64) {
        self.print_c_length = v;
    }
}

impl StyleStatePort for HostStyleState {
    fn console_style(&mut self) -> Option<ConsoleStyleSnapshot> {
        Some(self.snapshot.clone())
    }

    fn print_c_per_line(&mut self) -> i64 {
        self.print_c_per_line
    }

    fn print_c_length(&mut self) -> i64 {
        self.print_c_length
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HostBundle;
    use rusera_vm_types::{ErbStr, Value};

    fn int(r: Result<Value, rusera_vm_types::ErbError>) -> i64 {
        match r {
            Ok(Value::Int(v)) => v,
            other => panic!("expected Int, got {other:?}"),
        }
    }

    #[test]
    fn default_host_bundle_answers_style_family() {
        let mut bundle = HostBundle::new();
        assert_eq!(int(bundle.invoke_stateful_named("GETCOLOR", &[])), 0xC0C0C0);
        assert_eq!(int(bundle.invoke_stateful_named("GETDEFCOLOR", &[])), 0xC0C0C0);
        assert_eq!(int(bundle.invoke_stateful_named("GETBGCOLOR", &[])), 0);
        assert_eq!(int(bundle.invoke_stateful_named("GETDEFBGCOLOR", &[])), 0);
        assert_eq!(int(bundle.invoke_stateful_named("GETFOCUSCOLOR", &[])), 0xFFFF00);
        assert_eq!(int(bundle.invoke_stateful_named("GETSTYLE", &[])), 0);
        assert_eq!(
            bundle.invoke_stateful_named("GETFONT", &[]).unwrap(),
            Value::Str(ErbStr::from_str("ＭＳ ゴシック"))
        );
        assert_eq!(
            bundle.invoke_stateful_named("CURRENTALIGN", &[]).unwrap(),
            Value::Str(ErbStr::from_str("LEFT"))
        );
        assert_eq!(int(bundle.invoke_stateful_named("CURRENTREDRAW", &[])), 1);
        assert_eq!(int(bundle.invoke_stateful_named("PRINTCPERLINE", &[])), 3);
        assert_eq!(int(bundle.invoke_stateful_named("PRINTCLENGTH", &[])), 25);
    }

    #[test]
    fn injected_style_changes_are_observed_without_caching() {
        let mut bundle = HostBundle::new();
        bundle.style_mut().snapshot_mut().fore = Some([1, 2, 3]);
        bundle.style_mut().snapshot_mut().alignment = 1;
        bundle.style_mut().snapshot_mut().redraw = 0;
        bundle.style_mut().set_print_c_per_line(7);
        assert_eq!(int(bundle.invoke_stateful_named("GETCOLOR", &[])), 0x010203);
        assert_eq!(
            bundle.invoke_stateful_named("CURRENTALIGN", &[]).unwrap(),
            Value::Str(ErbStr::from_str("CENTER"))
        );
        assert_eq!(int(bundle.invoke_stateful_named("CURRENTREDRAW", &[])), 0);
        assert_eq!(int(bundle.invoke_stateful_named("PRINTCPERLINE", &[])), 7);
    }
}
