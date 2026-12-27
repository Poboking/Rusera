//! 输入端口（`InputPort`）最小实现：可注入按键表/锁存、鼠标与跳过旗标。
//!
//! 语义锚：
//! - `WinInput.cs`（fork 4.981）：`_keyState`/`_keyLatch` 固定 256 槽；`SetKeyPressed`
//!   置 `_keyState = 0x8000`（高位 = 按下，低位 = 0）且 `_keyLatch = 1`；
//!   `SetKeyReleased` 置 `_keyState = 0`（不改 latch）；`ConsumeKeyLatch` 原子取走并清零；
//!   `ClearLatches` 清零全部 latch。
//! - `Creator.Method.cs:8954-8988`（GETKEY/GETKEYTRIGGERED）：无激活窗口/键码越界 → 0；
//!   toggle 表在内建 `StatefulState`，这里只提供快照与锁存消费。
//! - `Creator.Method.cs:8990-9038`（MOUSEX/MOUSEY/MOUSEB）、`9041-9053`（ISACTIVE）、
//!   `3352-3364`（ISSKIP ← `Process.SkipPrint`）、`3366-3391`（MESSKIP/MOUSESKIP
//!   ← `Console.MesSkip`）。
//!
//! 约定：键码超出 `0..=255` 的注入被忽略；`consume_key_latch` 对越界键码返回 `false`。

use rusera_vm_ports::host_state::{InputPort, KeyInput};
use rusera_vm_types::ErbStr;

/// 键位槽数（`WinInput` 的 256 槽表）。
pub const KEY_SLOT_COUNT: usize = 256;

fn slot_index(key_code: i64) -> Option<usize> {
    usize::try_from(key_code)
        .ok()
        .filter(|index| *index < KEY_SLOT_COUNT)
}

/// 可注入的输入状态桥。
#[derive(Clone, Debug)]
pub struct HostInput {
    active: bool,
    keys: [KeyInput; KEY_SLOT_COUNT],
    latches: [bool; KEY_SLOT_COUNT],
    mouse_x: i64,
    mouse_y: i64,
    mouse_button: ErbStr,
    skip_print: bool,
    mes_skip: bool,
    /// `Process.inputMacroEnabled`（C# Creator.Method.cs:9719/9734；默认 true，
    /// 见 :9723 注释「恢复宏解析（默认行为）」）。DISABLE_INPUT_MACRO 置 false、
    /// ENABLE_INPUT_MACRO 置 true；下一次输入等待随请求下发（Kotlin
    /// StatementExecutor.kt:4284-4298 `base.copy(macroEnabled=...)`）。
    input_macro_enabled: bool,
    /// `Process.sequenceInputValue` + `hasSequenceInput`（C# Creator.Method.cs:9701-9702）。
    /// SEQUENCEINPUT 写入；下一次文本输入等待首部一次性消费（C# EmueraConsole.cs:699-790
    /// 序列→PressEnterKey 预填）。`None` = 无待消费序列。
    sequence_input: Option<ErbStr>,
}

impl Default for HostInput {
    fn default() -> Self {
        Self {
            active: true,
            keys: [KeyInput::default(); KEY_SLOT_COUNT],
            latches: [false; KEY_SLOT_COUNT],
            mouse_x: 0,
            mouse_y: 0,
            mouse_button: ErbStr::empty(),
            skip_print: false,
            mes_skip: false,
            input_macro_enabled: true,
            sequence_input: None,
        }
    }
}

impl HostInput {
    pub fn new() -> Self {
        Self::default()
    }

    /// 设置主窗口是否激活。
    pub fn set_active(&mut self, active: bool) {
        self.active = active;
    }

    /// 模拟 `WinInput.SetKeyPressed` / `SetKeyReleased`：
    /// - `down == true`：`KeyInput { down: true, low_bit: false }`，并置位 latch；
    /// - `down == false`：`KeyInput { down: false, low_bit: false }`，latch 保持不变。
    pub fn set_key(&mut self, key_code: i64, down: bool) {
        let Some(index) = slot_index(key_code) else {
            return;
        };
        if down {
            self.keys[index] = KeyInput {
                down: true,
                low_bit: false,
            };
            self.latches[index] = true;
        } else {
            self.keys[index] = KeyInput {
                down: false,
                low_bit: false,
            };
        }
    }

    /// 直接注入键状态快照（含 `low_bit`，对应 Windows `GetKeyState` 的低位翻转标志）；
    /// 不改 latch。
    pub fn set_key_state(&mut self, key_code: i64, state: KeyInput) {
        if let Some(index) = slot_index(key_code) {
            self.keys[index] = state;
        }
    }

    /// 设置/清除指定键的 latch。
    pub fn set_key_latch(&mut self, key_code: i64, latched: bool) {
        if let Some(index) = slot_index(key_code) {
            self.latches[index] = latched;
        }
    }

    /// 清零全部键的 latch（`WinInput.ClearLatches`）。
    pub fn clear_key_latches(&mut self) {
        self.latches = [false; KEY_SLOT_COUNT];
    }

    /// 注入鼠标坐标。
    pub fn set_mouse_pos(&mut self, x: i64, y: i64) {
        self.mouse_x = x;
        self.mouse_y = y;
    }

    /// 注入 `MOUSEB` 指向按钮的值串（如 `"L"`/`"R"`/`"M"` 或按钮输入文本；非按钮用空串）。
    pub fn set_mouse_button(&mut self, text: &str) {
        self.mouse_button = ErbStr::from_str(text);
    }

    /// 注入 `Process.SkipPrint`（ISSKIP 源）。
    pub fn set_skip_print(&mut self, skip: bool) {
        self.skip_print = skip;
    }

    /// 注入 `Console.MesSkip`（MESSKIP/MOUSESKIP 源）。
    pub fn set_mes_skip(&mut self, skip: bool) {
        self.mes_skip = skip;
    }

    /// 置输入宏解析开关（DISABLE_INPUT_MACRO=false / ENABLE_INPUT_MACRO=true）。
    /// C# 锚：Creator.Method.cs:9717-9721 / :9732-9736。
    pub fn set_input_macro_enabled(&mut self, enabled: bool) {
        self.input_macro_enabled = enabled;
    }

    /// 当前输入宏开关（默认 true）。
    pub fn input_macro_enabled(&self) -> bool {
        self.input_macro_enabled
    }

    /// 写入 SEQUENCEINPUT 待消费序列（C# Creator.Method.cs:9699-9704）。
    pub fn set_sequence_input(&mut self, text: ErbStr) {
        self.sequence_input = Some(text);
    }

    /// 取走并清空待消费序列（一次性；下一次文本输入等待首部消费）。
    pub fn take_sequence_input(&mut self) -> Option<ErbStr> {
        self.sequence_input.take()
    }

    /// 是否有待消费序列（观测/测试用）。
    pub fn has_sequence_input(&self) -> bool {
        self.sequence_input.is_some()
    }

    /// 当前鼠标坐标（观测/测试用）。
    pub fn mouse_position(&self) -> (i64, i64) {
        (self.mouse_x, self.mouse_y)
    }

    /// 指定键当前是否被锁存（观测/测试用）。
    pub fn latched(&self, key_code: i64) -> bool {
        slot_index(key_code)
            .map(|index| self.latches[index])
            .unwrap_or(false)
    }
}

impl InputPort for HostInput {
    fn is_active(&mut self) -> bool {
        self.active
    }

    fn key_state(&mut self, key_code: i64) -> KeyInput {
        slot_index(key_code)
            .map(|index| self.keys[index])
            .unwrap_or_default()
    }

    fn consume_key_latch(&mut self, key_code: i64) -> bool {
        match slot_index(key_code) {
            Some(index) => std::mem::replace(&mut self.latches[index], false),
            None => false,
        }
    }

    fn mouse_x(&mut self) -> i64 {
        self.mouse_x
    }

    fn mouse_y(&mut self) -> i64 {
        self.mouse_y
    }

    fn mouse_button(&mut self) -> ErbStr {
        self.mouse_button.clone()
    }

    fn is_skip_print(&mut self) -> bool {
        self.skip_print
    }

    fn mes_skip(&mut self) -> bool {
        self.mes_skip
    }

    fn set_input_macro_enabled(&mut self, enabled: bool) {
        HostInput::set_input_macro_enabled(self, enabled);
    }

    fn input_macro_enabled(&mut self) -> bool {
        HostInput::input_macro_enabled(self)
    }

    fn set_sequence_input(&mut self, text: ErbStr) {
        HostInput::set_sequence_input(self, text);
    }

    fn take_sequence_input(&mut self) -> Option<ErbStr> {
        HostInput::take_sequence_input(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_idle() {
        let mut input = HostInput::new();
        assert!(input.is_active());
        assert_eq!(input.key_state(65), KeyInput::default());
        assert!(!input.consume_key_latch(65));
        assert_eq!((input.mouse_x(), input.mouse_y()), (0, 0));
        assert!(input.mouse_button().is_empty());
        assert!(!input.is_skip_print());
        assert!(!input.mes_skip());
        assert!(!input.latched(65));
    }

    #[test]
    fn set_key_press_sets_down_and_latch_release_keeps_latch_state() {
        let mut input = HostInput::new();
        input.set_key(65, true);
        assert_eq!(
            input.key_state(65),
            KeyInput {
                down: true,
                low_bit: false,
            }
        );
        assert!(input.latched(65));
        assert!(input.consume_key_latch(65));
        assert!(!input.consume_key_latch(65));
        assert!(!input.latched(65));

        input.set_key(65, true);
        input.set_key(65, false);
        assert_eq!(input.key_state(65), KeyInput::default());
        // 释放不动 latch：未消费的锁存仍在。
        assert!(input.latched(65));
        assert!(input.consume_key_latch(65));
    }

    #[test]
    fn explicit_key_state_can_carry_low_bit_without_touching_latch() {
        let mut input = HostInput::new();
        let toggled = KeyInput {
            down: false,
            low_bit: true,
        };
        input.set_key_state(20, toggled);
        assert_eq!(input.key_state(20), toggled);
        assert!(!input.latched(20));
        input.set_key_latch(20, true);
        assert!(input.latched(20));
        input.set_key_latch(20, false);
        assert!(!input.latched(20));
    }

    #[test]
    fn clear_latches_and_out_of_range_codes() {
        let mut input = HostInput::new();
        input.set_key(0, true);
        input.set_key(255, true);
        assert!(input.latched(0));
        assert!(input.latched(255));
        input.clear_key_latches();
        assert!(!input.latched(0));
        assert!(!input.latched(255));

        input.set_key(-1, true);
        input.set_key(256, true);
        assert_eq!(input.key_state(-1), KeyInput::default());
        assert_eq!(input.key_state(256), KeyInput::default());
        assert!(!input.consume_key_latch(-1));
        assert!(!input.consume_key_latch(256));
        input.set_key_state(
            256,
            KeyInput {
                down: true,
                low_bit: true,
            },
        );
        assert_eq!(input.key_state(256), KeyInput::default());
        input.set_key_latch(-1, true);
        assert!(!input.latched(-1));
    }

    #[test]
    fn flags_and_mouse_are_injectable() {
        let mut input = HostInput::new();
        input.set_active(false);
        input.set_mouse_pos(123, -45);
        input.set_mouse_button("L");
        input.set_skip_print(true);
        input.set_mes_skip(true);
        assert!(!input.is_active());
        assert_eq!((input.mouse_x(), input.mouse_y()), (123, -45));
        assert_eq!((input.mouse_position()), (123, -45));
        assert_eq!(input.mouse_button().to_string(), "L");
        assert!(input.is_skip_print());
        assert!(input.mes_skip());
        input.set_mouse_button("");
        assert!(input.mouse_button().is_empty());
    }
}
