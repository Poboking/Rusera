//! W19-L1（console/skip）exec 侧处理器：SKIPDISP / NOSKIP / ENDNOSKIP 状态机。
//!
//! 语义权威：
//! - Kotlin `core-vm/.../sem/StatementExecutor.kt:1043-1060`
//!   （SKIPDISP 置 `skipPrint` 并写 `RESULT:0=1/0`；NOSKIP 保存后清零；ENDNOSKIP 恢复）。
//! - C# `reference/emuera-cs/MinorShift.Emuera.GameProc/Process.cs:1587-1613`
//!   （`SkipPrint`/`saveSkip` 单槽；`Process.cs:1035-1044` 执行循环对 `IsPrint()` 语句整体跳过）。
//!
//! 门控落点：所有控制台文本/换行块经 [`crate::flow::KernelExec::emit_text`] 漏斗，
//! `skip_print == true` 时直接丢弃（不发 ConsoleChunk、不耗预算）；错误行走独立通道。
//!
//! ISSKIP 内建（`rusera-vm-builtins/src/stateful/input.rs:58`）读宿主输入端口
//! `is_skip_print`；本模块在每次状态迁移后把内核 `skip_print` 同步进 `HostBundle`，
//! 使 ISSKIP 与 C# `IsSkipMethod`（`FunctionMethodCreator.cs:3613` → `Process.SkipPrint`）一致。
//! MESSKIP/MOUSESKIP 读 `Console.MesSkip`（`FunctionMethodCreator.cs:3644`），属 L2 输入域，本 lane 不动。

#![forbid(unsafe_code)]

use rusera_vm_types::{ErbError, ExecErrorKind, Value};

use crate::dispatch::Action;
use crate::source::{FlatStmtSource, Site, StmtIdx, VarRef};
use crate::vm::KernelExec;

/// 把内核 skipPrint 状态同步到宿主输入端口（ISSKIP 源）。无宿主时静默跳过
/// （纯 JVM/无宿主镜像仍可跑 skip 门控，只是 ISSKIP 内建不可用）。
fn sync_host_skip<S: FlatStmtSource>(e: &mut KernelExec<S>) {
    let skip = e.skip_print;
    if let Some(host) = e.host_mut() {
        host.set_skip_print(skip);
    }
}

/// SKIPDISP x（Kotlin `StatementExecutor.kt:1043-1048`；C# `Process.cs:1587-1594`）：
/// `skipPrint = (x != 0)`，并写 `RESULT:0 = skipPrint ? 1 : 0`。
///
/// Rust 内核 `RESULT:0` 经 runtime lowering 映射为保留全局槽 `VarRef::GlobalInt(0)`
/// （`rusera-vm-runtime/src/lower_expr.rs:484-485`；写回路径同 `vm.rs:1210` 输入结果）。
pub(crate) fn h_skip_disp<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let Site::SkipDisp { expr } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "skipdisp site mismatch"));
    };
    let x = e.eval_int(expr)?;
    let skip = x != 0;
    e.skip_print = skip;
    e.write_int_var(VarRef::GlobalInt(0), i64::from(skip))?;
    sync_host_skip(e);
    Ok(Action::Next)
}

/// NOSKIP（Kotlin `StatementExecutor.kt:1049-1053`；C# `Process.cs:1595-1602`）：
/// `saveSkip = skipPrint`，随后 `skipPrint = false`。
///
/// 单槽语义（非栈）：嵌套 NOSKIP 时内层保存覆盖外层，ENDNOSKIP 按最后一次保存恢复，
/// 与 Kotlin/C# 完全一致；游戏语料若需栈式嵌套应由脚本自身配对保证。
pub(crate) fn h_no_skip<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    if !matches!(e.image().site(pc), Site::NoSkip) {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "noskip site mismatch"));
    }
    e.save_skip = e.skip_print;
    e.skip_print = false;
    sync_host_skip(e);
    Ok(Action::Next)
}

/// ENDNOSKIP（Kotlin `StatementExecutor.kt:1054-1057`；C# `Process.cs:1603-1613`）：
/// `if (saveSkip) skipPrint = true`。C# 不复位 `saveSkip`，此处忠实保留。
pub(crate) fn h_end_no_skip<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    if !matches!(e.image().site(pc), Site::EndNoSkip) {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "endnoskip site mismatch"));
    }
    if e.save_skip {
        e.skip_print = true;
    }
    sync_host_skip(e);
    Ok(Action::Next)
}

/// PRINTPLAIN / PRINTPLAINFORM（Kotlin `StatementExecutor.kt:398-407`）：
/// 求值字符串后以无样式纯文本输出，不换行。Kotlin 先 `setUseUserStyle(true)` /
/// `setUseSetColorStyle(true)` 复位残留 D 系窗口（`Process.cs:1149-1150`）；Rust 每个 chunk
/// 冻结当前控制台样式、无独立样式开关，故该复位为语义等价 no-op（样式随块快照）。
/// skipPrint 门控由 [`KernelExec::emit_text`] 漏斗统一处理（Kotlin `if (!ctx.skipPrint)`）。
pub(crate) fn h_print_plain<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let Site::PrintPlain { expr } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "printplain site mismatch"));
    };
    let v = e.eval_value(expr)?;
    e.emit_value_text(&v, false)?;
    e.counters.prints += 1;
    Ok(Action::Next)
}

/// REUSELASTLINE（Kotlin `StatementExecutor.kt:459-462`；C# `FunctionIdentifier.cs:668-681`）：
/// 求值字符串作为可被下一次正常输出替换的临时行。内核尚无临时行通道，非 skip 时显式报
/// `UnsupportedStatement`，不再把临时行伪装成永久普通文本；SKIPDISP 下按 IsPrint 整句跳过
/// （C# `Process.cs:1035-1044`），不求值、不产生副作用。
pub(crate) fn h_reuse_last_line<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let Site::ReuseLastLine { .. } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "reuselastline site mismatch"));
    };
    if e.skip_print {
        return Ok(Action::Next);
    }
    Err(e.exec_error(
        ExecErrorKind::UnsupportedStatement,
        "REUSELASTLINE requires a temporary-line console channel",
    ))
}

/// PRINTFORMS / PRINTFORMSL / PRINTFORMSW（Kotlin `StatementExecutor.kt:3099-3101`；
/// C# `FunctionIdentifier.cs:203-209`）：外层字符串求值后，原版再做一次 FORM 解析
/// （CheckEscape + AnalyseFormattedString，内嵌 `{expr}`/`%expr%` 经当前函数作用域重求值）。
/// Rust 内核尚无运行期源码表达式重入端口：非 skip 时显式 `UnsupportedStatement`，不再把
/// 含占位符的 FORM 源码当普通文本打印；SKIPDISP 下按 IsPrint 整句跳过且不求值。
pub(crate) fn h_print_forms<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let Site::PrintForms { .. } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "printforms site mismatch"));
    };
    if e.skip_print {
        return Ok(Action::Next);
    }
    Err(e.exec_error(
        ExecErrorKind::UnsupportedStatement,
        "PRINTFORMS requires a runtime FORM evaluator",
    ))
}

/// SETCOLORBYNAME（Kotlin `StatementExecutor.kt:485-488`；C# `Process.cs:1440-1454`）：
/// 求值颜色名，经与 `COLOR_FROMNAME` 同源的生成色表解析为 `0xRRGGBB`，再设控制台前景色。
/// 复用 `rusera-vm-builtins` 的公开 `invoke_named("COLOR_FROMNAME")`（色表唯一来源
/// `rusera-vm-builtins/src/pure/color_names.rs`，由 core-vm ColorNames.kt 生成），不在 exec 手抄。
/// 未知色名返回 -1（`strings.rs:101`），此处按 CodeEE 报错（与 Kotlin `colorByName` 未命中路径对齐，
/// 具体异常文案 `TODO(verify)` 对拍 C# `Process.cs:1440-1454`）。
pub(crate) fn h_set_color_by_name<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let Site::SetColorByName { expr } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "setcolorbyname site mismatch"));
    };
    let name = e.eval_value(expr)?;
    let rgb = match rusera_vm_builtins::invoke_named("COLOR_FROMNAME", &[Some(name)])? {
        Value::Int(v) => v,
        _ => {
            return Err(e.code_error("SETCOLORBYNAME 颜色名解析未返回整数"));
        }
    };
    if rgb < 0 {
        return Err(e.code_error("SETCOLORBYNAME 指定了无法识别的颜色名"));
    }
    let rgb = (
        ((rgb & 0xFF_0000) >> 16) as u8,
        ((rgb & 0xFF00) >> 8) as u8,
        (rgb & 0xFF) as u8,
    );
    e.set_console_color(false, rgb);
    crate::dispatch::sync_host_style(e);
    Ok(Action::Next)
}

impl<S: FlatStmtSource> KernelExec<S> {
    /// W19-L1：当前 skipPrint 状态（定向单测/上层适配器只读观测用）。
    pub fn skip_print_state(&self) -> bool {
        self.skip_print
    }

    /// W19-L1：NOSKIP 保存槽当前值（定向单测观测嵌套保存语义）。
    pub fn save_skip_state(&self) -> bool {
        self.save_skip
    }
}
