//! 控制台/窗口查询内建（`GETDISPLAYLINE` / `GETLINESTR` / `GETTEXTBOX` /
//! `SETTEXTBOX` / `LINEISEMPTY` / `HTML_GETPRINTEDSTR` / `HTML_POPPRINTINGSTR`）。
//!
//! C# 锚（fork `Emuera/Runtime/Script/Statements/Function/Creator.Method.cs`）：
//! - `GetDisplayLineMethod`（9592-9625）：`count==0 → ""`；`num>=0` 且 `num>=count → ""`；
//!   `num<0`：`num==long.MinValue || -num > count → ""`；`index = count + num`；返回
//!   `DisplayLineList[index].ToString()`。
//! - `GetLineStrMethod`（6629-6645）：空键 → `CodeEE ArgIsEmptyString(Name, 1)`；否则
//!   `Console.getStBar(str)`。
//! - `GetTextBoxMethod`（9529-9541）：`TextBox.Text`。
//! - `ChangeTextBoxMethod`（9542-9555）：`ChangeTextBox(arg0)`，返回 1。
//! - `LineEmptyMethod`（6333-6345）：`Console.EmptyLine ? 1 : 0`。
//! - `GetDisplayLine` 系 HTML 查询（6856-6910 区段）：`lineNo<0 → CodeEE
//!   ArgIsNegative(Name, 1, lineNo)`；行不存在 → `""`；否则
//!   `DisplayLine2Html(lines, true)`；`HTML_POPPRINTINGSTR` → `PopDisplayingLines()`。

use crate::stateful::{
    int_value, lang_error, missing_port, opt_int, req_str, str_value, StatefulContext,
};
use rusera_vm_types::{ErbError, ErbStr, Value};
use rusera_vm_ports::host_state::ConsolePort;

/// 唯一取端口助手：缺 ConsolePort 统一报 missing_port。
fn port<'a>(
    ctx: &'a mut StatefulContext<'_>,
    name: &str,
) -> Result<&'a mut dyn ConsolePort, ErbError> {
    match ctx.hosts.console() {
        Some(p) => Ok(p),
        None => Err(missing_port(name, "ConsolePort")),
    }
}

pub(crate) fn invoke(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    // 先做不依赖宿主端口的参数校验（与 C# 取值顺序一致）。
    match name {
        "GETLINESTR" => {
            let key = req_str(args, 0, name)?;
            if key.is_empty() {
                return Err(lang_error("ArgIsEmptyString", name, &["1".to_string()]));
            }
            let key = key.clone();
            let console = port(ctx, name)?;
            return Ok(str_value(console.st_bar(&key)));
        }
        "GETDISPLAYLINE" => {
            let n = opt_int(args, 0)?.unwrap_or(0);
            let console = port(ctx, name)?;
            let count = console.display_line_count();
            if count == 0 {
                return Ok(str_value(ErbStr::empty()));
            }
            let index = if n >= 0 {
                if n as u64 >= count as u64 {
                    return Ok(str_value(ErbStr::empty()));
                }
                n as usize
            } else {
                // n<0：C# `num == long.MinValue || -num > count` → ""。
                if n == i64::MIN || n.unsigned_abs() > count as u64 {
                    return Ok(str_value(ErbStr::empty()));
                }
                (count as i64 + n) as usize
            };
            return Ok(str_value(console.display_line(index)));
        }
        "HTML_GETPRINTEDSTR" => {
            let line_no = opt_int(args, 0)?.unwrap_or(0);
            if line_no < 0 {
                return Err(lang_error(
                    "ArgIsNegative",
                    name,
                    &["1".to_string(), line_no.to_string()],
                ));
            }
            let console = port(ctx, name)?;
            return Ok(str_value(console.html_get_printed_str(line_no)));
        }
        _ => {}
    }

    let console = port(ctx, name)?;
    match name {
        "GETTEXTBOX" => Ok(str_value(console.text_box())),
        "SETTEXTBOX" => {
            let text = req_str(args, 0, name)?.clone();
            console.set_text_box(&text);
            Ok(int_value(1))
        }
        "LINEISEMPTY" => Ok(int_value(i64::from(console.empty_line()))),
        "HTML_POPPRINTINGSTR" => Ok(str_value(console.html_pop_printing_str())),
        other => Err(ErbError::Internal {
            at: "rusera-vm-builtins::stateful::console::invoke",
            detail: format!("unexpected console builtin {other}"),
        }),
    }
}
