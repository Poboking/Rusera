//! 流式输入标志与热键状态内建（`FLOWINPUT` / `FLOWINPUTS` / `HOTKEY_STATE` /
//! `HOTKEY_STATE_INIT`）。
//!
//! C# 锚（fork `Emuera/Runtime/Script/Statements/Function/Creator.Method.cs`）：
//! - `FlowInputMethod`（9646-9668）：`flowinputDef = arg0`；`Count>1 → flowinput = arg1 != 0`；
//!   `Count>2 → flowinputCanSkip = arg2 != 0`；`Count>3 → flowinputForceSkip = arg3 != 0`；
//!   返回 0。未给出的槽保持原值。
//! - `FlowInputsMethod`（9669-9687）：`flowinputString = arg0 != 0`；
//!   `Count>1 → flowinputDefString = arg1`；返回 0。
//! - `HotkeyStateMethod`（9845-9863）：`HotkeyStateSet(arg0, arg1)`；返回 0。
//! - `HotkeyStateInitMethod`（9865-9882）：`HotkeyStateInit(arg0)`；返回 0。

use crate::stateful::{
    int_value, missing_port, opt_int, req_int, req_str, StatefulContext,
};
use rusera_vm_types::{ErbError, Value};

pub(crate) fn invoke(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    match name {
        "FLOWINPUT" => {
            let def = req_int(args, 0, name)?;
            let input = opt_int(args, 1)?;
            let can_skip = opt_int(args, 2)?;
            let force_skip = opt_int(args, 3)?;
            let port = match ctx.hosts.process() {
                Some(port) => port,
                None => return Err(missing_port(name, "ProcessPort")),
            };
            let state = port.flow_input();
            state.def = def;
            if let Some(v) = input {
                state.input = v != 0;
            }
            if let Some(v) = can_skip {
                state.can_skip = v != 0;
            }
            if let Some(v) = force_skip {
                state.force_skip = v != 0;
            }
            Ok(int_value(0))
        }
        "FLOWINPUTS" => {
            let string_mode = req_int(args, 0, name)? != 0;
            let def_string = match args.get(1).and_then(|v| v.as_ref()) {
                Some(_) => Some(req_str(args, 1, name)?.clone()),
                None => None,
            };
            let port = match ctx.hosts.process() {
                Some(port) => port,
                None => return Err(missing_port(name, "ProcessPort")),
            };
            let state = port.flow_input();
            state.string_mode = string_mode;
            if let Some(s) = def_string {
                state.def_string = s;
            }
            Ok(int_value(0))
        }
        "HOTKEY_STATE" => {
            let key = req_int(args, 0, name)?;
            // C# 的实参表 OmitStart=1（第 2 参必填）；缺失槽按未给出第 2 参报错。
            let state = req_int(args, 1, name)?;
            let port = match ctx.hosts.process() {
                Some(port) => port,
                None => return Err(missing_port(name, "ProcessPort")),
            };
            port.hotkey_state_set(key, state)?;
            Ok(int_value(0))
        }
        "HOTKEY_STATE_INIT" => {
            let key = req_int(args, 0, name)?;
            let port = match ctx.hosts.process() {
                Some(port) => port,
                None => return Err(missing_port(name, "ProcessPort")),
            };
            port.hotkey_state_init(key)?;
            Ok(int_value(0))
        }
        other => Err(ErbError::Internal {
            at: "rusera-vm-builtins::stateful::flow::invoke",
            detail: format!("unexpected flow builtin {other}"),
        }),
    }
}
