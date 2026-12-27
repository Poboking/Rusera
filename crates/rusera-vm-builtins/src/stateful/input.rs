//! 输入状态查询内建（`GETKEY` / `GETKEYTRIGGERED` / `MOUSEX` / `MOUSEY` / `MOUSEB` /
//! `ISACTIVE` / `ISSKIP` / `MESSKIP` / `MOUSESKIP`）。
//!
//! C# 锚（fork `Emuera/Runtime/Script/Statements/Function/Creator.Method.cs`）：
//! - `GetKeyStateMethod`（8954-8988）：`keytoggle = new short[256]`；
//!   `if (!Console.IsActive) return 0;`（先于 keycode 校验与 toggle 更新）；
//!   `keycode<0 || keycode>255 → 0`；
//!   `toggle = keytoggle[keycode]; keytoggle[keycode] = (s & 1) + 1;`
//!   `GETKEY → (s < 0) ? 1 : 0`；
//!   `GETKEYTRIGGERED → ConsumeKeyLatch(keycode) != 0 ? 1 : ((s < 0) && toggle != keytoggle[keycode]) ? 1 : 0`
//!   （latch 判断在 toggle 更新之后）。
//! - `MousePosMethod`（8990-9007）：`MOUSEX/MOUSEY` 直接取 `Console.GetMousePosition()`。
//! - `MouseButtonMethod`（9008-9038）：指向按钮 → 整数值字符串或输入串；否则 `""`。
//! - `IsActiveMethod`（9041-9053）：`Console.IsActive ? 1 : 0`。
//! - `IsSkipMethod`（3352-3364）：`Process.SkipPrint ? 1 : 0`。
//! - `MesSkipMethod`（3366-3391）：`Console.MesSkip ? 1 : 0`；`MESSKIP` 与弃用别名
//!   `MOUSESKIP` 运行时同源。

use crate::stateful::{int_value, missing_port, req_int, req_str, str_value, StatefulContext};
use rusera_vm_types::{ErbError, Value};

pub(crate) fn invoke(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    let input = match ctx.hosts.input() {
        Some(port) => port,
        None => return Err(missing_port(name, "InputPort")),
    };
    match name {
        "GETKEY" | "GETKEYTRIGGERED" => {
            // 主窗口未激活：直接 0，不看键状态也不动 toggle（8965-8966）。
            if !input.is_active() {
                return Ok(int_value(0));
            }
            let key_code = req_int(args, 0, name)?;
            if !(0..=255).contains(&key_code) {
                return Ok(int_value(0));
            }
            let st = input.key_state(key_code);
            let idx = key_code as usize;
            let old_toggle = ctx.state.key_toggle[idx];
            let new_toggle = i64::from(st.low_bit) + 1;
            ctx.state.key_toggle[idx] = new_toggle;
            if name == "GETKEY" {
                return Ok(int_value(i64::from(st.down)));
            }
            if input.consume_key_latch(key_code) {
                return Ok(int_value(1));
            }
            Ok(int_value(i64::from(st.down && old_toggle != new_toggle)))
        }
        "MOUSEX" => Ok(int_value(input.mouse_x())),
        "MOUSEY" => Ok(int_value(input.mouse_y())),
        "MOUSEB" => Ok(str_value(input.mouse_button())),
        "ISACTIVE" => Ok(int_value(i64::from(input.is_active()))),
        "ISSKIP" => Ok(int_value(i64::from(input.is_skip_print()))),
        "MESSKIP" | "MOUSESKIP" => Ok(int_value(i64::from(input.mes_skip()))),
        // W22-L4 语句面（C# Creator.Method.cs:9699-9736；经 W21L4 kind9-11 派发）。
        // DISABLE/ENABLE 的 C# argumentTypeArray=[]，忽略 exec 侧占位 Int(0/1)。
        "DISABLE_INPUT_MACRO" => {
            // C# :9717-9721 inputMacroEnabled=false；Kotlin StatementExecutor.kt:627-633。
            input.set_input_macro_enabled(false);
            Ok(int_value(0))
        }
        "ENABLE_INPUT_MACRO" => {
            // C# :9732-9736 inputMacroEnabled=true。
            input.set_input_macro_enabled(true);
            Ok(int_value(0))
        }
        "SEQUENCEINPUT" => {
            // C# :9699-9704 sequenceInputValue=arg0.GetStrValue()、hasSequenceInput=true；
            // 下一次文本输入等待首部由 HostInput::take_sequence_input 一次性消费。
            let text = req_str(args, 0, name)?;
            input.set_sequence_input(text.clone());
            Ok(int_value(0))
        }
        other => Err(ErbError::Internal {
            at: "rusera-vm-builtins::stateful::input::invoke",
            detail: format!("unexpected input builtin {other}"),
        }),
    }
}
