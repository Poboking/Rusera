//! 调试/日志内建（`GETDOINGFUNCTION` / `GETMEMORYUSAGE` / `CLEARMEMORY` / `OUTPUTLOG`）。
//!
//! C# 锚（fork `Emuera/Runtime/Script/Statements/Function/Creator.Method.cs`）：
//! - `GetDoingFunctionMethod`（9628-9643）：当前扫描行 ParentLabelLine.LabelName；
//!   无正在执行的用户函数（系统等待/调试）→ `""`。
//! - `GetMemoryUsageMethod`（9479-9499）：`WorkingSet64`；异常 catch → 0。
//! - `ClearMemoryMethod`（9502-9526）：记录 `WorkingSet64`，`GC.Collect()`，
//!   返回前后差值；异常 catch → 0。
//! - `OutputlogMethod`（9884-9909）：`filename` 缺省 `""`；`hideInfo` 仅在
//!   `Count>1 && arg1 == 1` 时 true（等于 1，不是 !=0）；调 `Console.OutputLog`，
//!   固定返回 1。

use crate::stateful::{int_value, missing_port, opt_int, opt_str, str_value, StatefulContext};
use rusera_vm_types::{ErbError, Value};

pub(crate) fn invoke(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    let debug = match ctx.hosts.debug() {
        Some(port) => port,
        None => return Err(missing_port(name, "DebugPort")),
    };
    match name {
        "GETDOINGFUNCTION" => Ok(str_value(debug.doing_function())),
        "GETMEMORYUSAGE" => Ok(int_value(debug.memory_usage().unwrap_or(0))),
        "CLEARMEMORY" => Ok(int_value(debug.clear_memory().unwrap_or(0))),
        "OUTPUTLOG" => {
            let filename = opt_str(args, 0)?.cloned().unwrap_or_else(rusera_vm_types::ErbStr::empty);
            let hide_info = opt_int(args, 1)? == Some(1);
            debug.output_log(&filename, hide_info);
            Ok(int_value(1))
        }
        other => Err(ErbError::Internal {
            at: "rusera-vm-builtins::stateful::debug::invoke",
            detail: format!("unexpected debug builtin {other}"),
        }),
    }
}
