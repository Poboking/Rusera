//! `trace` 文本渲染（对齐 Kotlin `Trace.kt` 的版式：header + 每事件一行）。
//!
//! 与 Kotlin 的差异（有意保留的最小编码）：`brief` 用 `op<编号> pc=<pc>`；
//! `elapsedNs` 显示占位 `0ns`（尚无内核侧逐事件时间戳）。ERROR 后缀只在终态为错误时
//! 附在最后一条事件上。

use crate::session::{StopReason, TraceEvent};

pub fn render_trace_lines(events: &[TraceEvent], dropped: u64, stop: &StopReason) -> Vec<String> {
    let mut out = Vec::with_capacity(events.len() + 1);
    out.push(format!(
        "--- trace ({} entries, dropped-oldest {}) ---",
        events.len(),
        dropped
    ));
    let err_suffix: Option<String> = match stop {
        StopReason::Error(m) => Some(format!(" ERROR=Error: {m}")),
        StopReason::Aborted => Some(" ERROR=Aborted: aborted".to_string()),
        StopReason::StepLimit => Some(" ERROR=StepLimitExceeded: step limit reached".to_string()),
        StopReason::AwaitingInput => Some(" ERROR=AwaitingInput: awaiting input".to_string()),
        StopReason::AwaitingTime { .. } => Some(" ERROR=AwaitingTime: awaiting time".to_string()),
        _ => None,
    };
    let last = events.len().saturating_sub(1);
    for (i, ev) in events.iter().enumerate() {
        let mut line = format!(
            "{} {} op{} pc={} 0ns",
            ev.fn_key, ev.line, ev.op, ev.pc
        );
        if ev.hit_breakpoint {
            line.push_str(" HIT_BREAKPOINT");
        }
        if i == last {
            if let Some(s) = &err_suffix {
                line.push_str(s);
            }
        }
        out.push(line);
    }
    out
}
