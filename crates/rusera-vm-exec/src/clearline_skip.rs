//! W20-L3 exec 侧新 handler 集合。
//!
//! 注册纪律：dispatch.rs 非标记区归 L2 只读；本模块的 handler 在 `dispatch.rs` 的
//! `[W20-L3]` 派发标记块用 `slots[OP_..] = crate::clearline_skip::…;` 覆盖/新增槽位。
//!
//! 当前条目：
//! - [`h_clearline_skip_gated`]：覆盖 `OP_CLEARLINE`，补 skipPrint 门控。原 `h_clearline`
//!   （dispatch.rs 非标记区）直接调 `KernelExec::clear_console_lines`，未查 `skip_print`；
//!   C# 执行循环对 `IsPrint` 语句在 SkipPrint 期间整体跳过（`Process.cs:1035-1044`），
//!   与 PRINT 族经 `emit_text` 漏斗的门控保持一致。非 skip 时复用同一 KernelExec 领域方法。
#![forbid(unsafe_code)]

use rusera_vm_types::{ErbError, ExecErrorKind};

use crate::dispatch::Action;
use crate::source::{FlatStmtSource, Site, StmtIdx};
use crate::vm::KernelExec;

/// CLEARLINE 的 skipPrint 门控包装（Kotlin `StatementExecutor.kt:463-465`；
/// C# `EmueraConsole.cs:2999-3051` 删行 + `Process.cs:1035-1044` 中央跳过）。
pub(crate) fn h_clearline_skip_gated<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    if e.skip_print {
        return Ok(Action::Next);
    }
    let Site::ClearLine { lines } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "clearline site mismatch"));
    };
    let n = e.eval_int(lines)?;
    e.clear_console_lines(n);
    Ok(Action::Next)
}
