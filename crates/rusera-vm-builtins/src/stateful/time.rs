//! 时间内建（`GETTIME` / `GETTIMES` / `GETMILLISECOND` / `GETSECOND`）。
//!
//! C# 锚（fork `Emuera/Runtime/Script/Statements/Function/Creator.Method.cs`）：
//! - `GETTIME` → `yyyymmddhhmmssmmm`（3725-3744）
//! - `GETTIMES` → `yyyy/MM/dd HH:mm:ss`（3746-3758）
//! - `GETMILLISECOND` → `DateTime.Now.Ticks / 10000`（3760-3773）
//! - `GETSECOND` → `DateTime.Now.Ticks / 10000000`（3775-3789）

use crate::stateful::{missing_port, str_value, int_value, StatefulContext};
use rusera_vm_types::{ErbError, Value};

pub(crate) fn invoke(
    name: &str,
    _args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    let now = match ctx.hosts.clock() {
        Some(clock) => clock.now_local(),
        None => return Err(missing_port(name, "ClockPort")),
    };
    Ok(match name {
        "GETTIME" => int_value(now.compact()),
        "GETTIMES" => str_value(now.formatted()),
        "GETMILLISECOND" => int_value(now.elapsed_millis()),
        "GETSECOND" => int_value(now.elapsed_seconds()),
        other => {
            return Err(ErbError::Internal {
                at: "rusera-vm-builtins::stateful::time::invoke",
                detail: format!("unexpected time builtin {other}"),
            })
        }
    })
}
