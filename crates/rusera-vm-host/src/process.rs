//! 进程状态端口（`ProcessPort`）：流式输入标志 + 热键状态表。
//!
//! 语义锚：
//! - `Creator.Method.cs:9646-9649`（FLOWINPUT 写 `flowinputDef` 等字段）；
//! - `Creator.Method.cs:9669-9687`（FLOWINPUTS 写 `flowinputString`/`flowinputDefString`）；
//! - `Creator.Method.cs:9845-9863`（HOTKEY_STATE → `HotkeyStateSet`）；
//! - `Creator.Method.cs:9865-9882`（HOTKEY_STATE_INIT → `HotkeyStateInit`）；
//! - `Emuera/UI/Game/HotkeyState.cs`：`HotkeyStateInit(size)` 重新分配零表；
//!   `HotkeyStateSet` 在未初始化时抛 `"use HOTKEY_STATE_INIT before using HOTKEY_STATE"`。
//!
//! 错误口径（`ProcessPort` 返回 `Result<(), ErbError>`）：
//! - `hotkey_state_set`：未初始化 → `CodeEE("use HOTKEY_STATE_INIT before using HOTKEY_STATE")`；
//!   负下标/越界 → `CodeEE`（下标与当前长度入文案），不静默成功；
//! - `hotkey_state_init`：负槽数或超过 `MAX_HOTKEY_SLOTS` → `CodeEE`（宿主防过量分配上限）；
//!   `0` 分配空表（已初始化，但任何 set 都越界报错）。

use rusera_vm_ports::host_state::{FlowInputState, ProcessPort};
use rusera_vm_types::{CodeErrorKind, ErbError, ErbStr};

fn hotkey_err(message: impl Into<String>) -> ErbError {
    ErbError::Code {
        kind: CodeErrorKind::Other,
        message: ErbStr::from_str(&message.into()),
        line: 0,
    }
}

/// 热键状态表容量上限（宿主防护；1M 槽 = 8 MiB）。
pub const MAX_HOTKEY_SLOTS: usize = 1 << 20;

/// 可注入的进程状态宿主端口。
#[derive(Clone, Debug, Default)]
pub struct HostProcess {
    flow: FlowInputState,
    hotkeys: Option<Vec<i64>>,
}

impl HostProcess {
    pub fn new() -> Self {
        Self::default()
    }

    /// 当前流式输入标志（只读观测）。
    pub fn flow_input_state(&self) -> &FlowInputState {
        &self.flow
    }

    /// 当前流式输入标志（可变注入）。
    pub fn flow_input_state_mut(&mut self) -> &mut FlowInputState {
        &mut self.flow
    }

    /// 热键状态表；`None` 表示尚未 `HOTKEY_STATE_INIT`。
    pub fn hotkey_states(&self) -> Option<&[i64]> {
        self.hotkeys.as_deref()
    }

    /// 读取指定热键槽（未初始化/越界 → `None`）。
    pub fn hotkey_state_at(&self, index: i64) -> Option<i64> {
        let index = usize::try_from(index).ok()?;
        self.hotkeys.as_ref()?.get(index).copied()
    }

    /// 释放热键状态表（回到未初始化态）。
    pub fn clear_hotkeys(&mut self) {
        self.hotkeys = None;
    }
}

impl ProcessPort for HostProcess {
    fn flow_input(&mut self) -> &mut FlowInputState {
        &mut self.flow
    }

    fn hotkey_state_set(&mut self, key: i64, state: i64) -> Result<(), ErbError> {
        let Some(table) = self.hotkeys.as_mut() else {
            return Err(hotkey_err("use HOTKEY_STATE_INIT before using HOTKEY_STATE"));
        };
        let len = table.len();
        let index = usize::try_from(key)
            .map_err(|_| hotkey_err(format!("HOTKEY_STATE: 下标 {key} 越界（表长 {len}）")))?;
        let Some(slot) = table.get_mut(index) else {
            return Err(hotkey_err(format!(
                "HOTKEY_STATE: 下标 {key} 越界（表长 {len}）"
            )));
        };
        *slot = state;
        Ok(())
    }

    fn hotkey_state_init(&mut self, key: i64) -> Result<(), ErbError> {
        let len = usize::try_from(key)
            .map_err(|_| hotkey_err(format!("HOTKEY_STATE_INIT: 槽数 {key} 非法")))?;
        if len > MAX_HOTKEY_SLOTS {
            return Err(hotkey_err(format!(
                "HOTKEY_STATE_INIT: 槽数 {len} 超过上限 {MAX_HOTKEY_SLOTS}"
            )));
        }
        self.hotkeys = Some(vec![0; len]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusera_vm_types::ErbStr;

    #[test]
    fn defaults_are_uninitialized() {
        let mut process = HostProcess::new();
        assert_eq!(process.flow_input_state(), &FlowInputState::default());
        assert_eq!(process.hotkey_states(), None);
        assert_eq!(process.hotkey_state_at(0), None);

        let err = process.hotkey_state_set(0, 5).unwrap_err();
        match err {
            ErbError::Code { message, .. } => assert!(
                message.to_string().contains("use HOTKEY_STATE_INIT before using HOTKEY_STATE"),
                "{message:?}"
            ),
            other => panic!("expected CodeEE, got {other:?}"),
        }
        assert_eq!(process.hotkey_states(), None);

        process.flow_input().def = 7;
        process.flow_input().input = true;
        assert_eq!(process.flow_input_state().def, 7);
        assert!(process.flow_input_state().input);

        process.flow_input_state_mut().def_string = ErbStr::from_str("abc");
        assert_eq!(process.flow_input_state().def_string.to_string(), "abc");
    }

    #[test]
    fn init_zeroes_table_and_set_writes_in_range() {
        let mut process = HostProcess::new();
        assert!(process.hotkey_state_set(2, 42).is_err(), "uninitialized set must error");
        process.hotkey_state_init(4).unwrap();
        assert_eq!(process.hotkey_states(), Some(&[0i64, 0, 0, 0][..]));

        process.hotkey_state_set(2, 99).unwrap();
        assert!(process.hotkey_state_set(4, 1).is_err(), "index == len is out of range");
        assert!(process.hotkey_state_set(-1, 1).is_err(), "negative index must error");
        assert_eq!(process.hotkey_state_at(2), Some(99));
        assert_eq!(process.hotkey_state_at(4), None);
        assert_eq!(process.hotkey_state_at(-1), None);
        assert_eq!(process.hotkey_states(), Some(&[0i64, 0, 99, 0][..]));

        process.hotkey_state_init(2).unwrap();
        assert_eq!(process.hotkey_states(), Some(&[0i64, 0][..]));
        assert_eq!(process.hotkey_state_at(2), None);
    }

    #[test]
    fn invalid_init_errors_and_zero_init_is_empty_but_initialized() {
        let mut process = HostProcess::new();
        process.hotkey_state_init(3).unwrap();
        process.hotkey_state_set(1, 8).unwrap();

        assert!(process.hotkey_state_init(-1).is_err());
        assert_eq!(process.hotkey_states(), Some(&[0i64, 8, 0][..]));

        assert!(process.hotkey_state_init(MAX_HOTKEY_SLOTS as i64 + 1).is_err());
        assert_eq!(process.hotkey_states(), Some(&[0i64, 8, 0][..]));

        process.hotkey_state_init(0).unwrap();
        assert_eq!(process.hotkey_states(), Some(&[][..]));
        assert!(process.hotkey_state_set(0, 1).is_err(), "empty table rejects any set");
        assert_eq!(process.hotkey_states(), Some(&[][..]));

        process.clear_hotkeys();
        assert_eq!(process.hotkey_states(), None);
    }
}
