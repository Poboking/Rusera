//! W19-L2：等待族 `TWAIT(198)` / `AWAIT(11)` 的 exec handler。
//!
//! 语义权威：
//! - `TWAIT`：C# `FunctionIdentifier.cs:808-824`（`ReadAnyKey` 仅置态即返回，真正等待是
//!   一次 `WaitInput`）；Kotlin `StatementExecutor.kt:727-764`。第 1 参 = 限时毫秒（先求值），
//!   第 2 参 = 形态（后求值）：`0` = EnterKey（提交即走/超时照走），非 `0` = Void（仅超时）；
//!   `WaitInput` 返回值原版丢弃 ⇒ 两种形态都不写 `RESULT`。Void 输入被忽略见
//!   `EmueraConsole.cs:1417-1420`。
//! - `AWAIT`：display 类帧让出/限时睡眠，C# `FunctionIdentifier.cs:2581-2606` →
//!   `EmueraConsole.cs:840-856`；Kotlin `StatementExecutor.kt:1236-1259`。可选毫秒参，
//!   缺省 C# 取 `-1`（`if (time > 0) Thread.Sleep` ⇒ 不睡只让出）；合法区间 `0..=10000`ms，
//!   负值 / 超 10 秒抛 `CodeEE`。
#![forbid(unsafe_code)]

use rusera_vm_types::{ErbError, ExecErrorKind};

use crate::dispatch::Action;
use crate::source::{FlatStmtSource, Site, StmtIdx, NO_EXPR};
use crate::vm::KernelExec;
use crate::wait::WaitSpec;

/// `TWAIT`：两参求值先于等待（顺序固定：time 然后 form），按形态挂限时输入等待。
pub(crate) fn h_twait<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let (time_expr, form_expr) = match e.image().site(pc) {
        Site::TWait { time, form } => (time, form),
        _ => {
            return Err(e.exec_error(ExecErrorKind::SiteMismatch, "twait site mismatch"));
        }
    };
    // 两参都要在等待之前求值，且顺序固定（RAND 等副作用；C# FunctionIdentifier.cs:812-813）。
    // NO_EXPR（合成夹具/缺参）按 0 兜底，不调 eval_int。
    let time_ms = if time_expr == NO_EXPR {
        0
    } else {
        e.eval_int(time_expr)?.max(0) as u64
    };
    let form = if form_expr == NO_EXPR {
        0
    } else {
        e.eval_int(form_expr)?
    };
    // 第2参 0=EnterKey（提交即走/超时照走）；非0=Void（键盘提交无效，仅超时推进）。
    // 两者都不写 RESULT：C# 丢弃 WaitInput 返回值（FunctionIdentifier.cs:823）。
    // TWAIT 带 IS_PRINT(0x2000)：SKIPDISP 期间跳过挂起等待（C# FunctionIdentifier.cs:35）。
    if e.skip_print {
        return Ok(Action::Next);
    }
    e.wait_spec = Some(if form != 0 {
        WaitSpec::Void { timeout_ms: time_ms }
    } else {
        WaitSpec::TimedAnyKey { timeout_ms: time_ms }
    });
    Ok(Action::AwaitInput)
}

/// `AWAIT`：可选毫秒参；缺省/0 只让出一帧（`AwaitTime{until=now}` 立即在下次 tick 续跑），
/// `>0` 睡到 deadline；非法值抛 `CodeEE`。
pub(crate) fn h_await<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let expr = match e.image().site(pc) {
        Site::Await { expr } => expr,
        _ => {
            return Err(e.exec_error(ExecErrorKind::SiteMismatch, "await site mismatch"));
        }
    };
    if expr == NO_EXPR {
        // 缺省：C# 取 -1，`if (time > 0) Thread.Sleep(time)` 不成立 ⇒ 不睡，仅让出一帧
        // （EmueraConsole.cs:840-856）。Rust 确定性内核用 until=now 强制一次 session tick。
        return Ok(Action::AwaitTime { until_ms: e.now_ms });
    }
    let ms = e.eval_int(expr)?;
    // 校验照抄 C# FunctionIdentifier.cs:2595-2602（负值 / >10000ms 抛 CodeEE；占位符为毫秒原值）。
    if ms < 0 {
        return Err(e.code_error(&format!("AWAIT命令:指定了一个负值({ms})")));
    }
    if ms > 10_000 {
        return Err(e.code_error(&format!("AWAIT命令:指定了一个超过10秒的值({ms}ms)")));
    }
    let until_ms = e.now_ms.saturating_add(ms as u64);
    Ok(Action::AwaitTime { until_ms })
}
