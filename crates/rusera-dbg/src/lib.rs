//! rusera-dbg —— rusera Rust 虚拟机内核的调试工具链（V5）。
//!
//! 提供：
//! - [`trace`]：`FlatStmtSource` 追踪包装（旁路记录语句级 op 序列，不改变执行）；
//! - [`session`]：断点式单步 / 真实调用栈 / trace 环形缓冲（`DebugSession`）；
//! - [`sweep`]：函数清扫（经 Rust 内核 `KernelExec` 逐函数执行，产出 `sweep.jsonl` + `summary.md`）；
//! - [`ledger`]：台账指纹 / 归一化 / diff；
//! - [`cli`]：命令行入口（`call`/`trace`/`sweep`/`ledger`/`compare`/`step`）。

pub mod cli;
pub mod cli_args;
pub mod jsonl;
pub mod ledger;
pub mod noise;
pub mod program;
pub mod session;
pub mod sha256;
pub mod sweep;
pub mod trace;
pub mod trace_support;

pub use cli::parse_call_args;
pub use jsonl::{escape as jsonl_escape, parse_flat as parse_jsonl_flat};
pub use ledger::{diff, fingerprint, load_terminal, normalize_message, render_diff, SweptRecord};
pub use noise::is_known_noise;
pub use program::{DbgError, DbgFunction, Program};
pub use session::{DebugSession, RunReport, StackFrameInfo, StopReason, TraceEvent};
pub use sha256::sha256_hex;
pub use sweep::{parse_shard_arg, run_sweep, SweepOptions, SweepOutcome};
pub use trace::{OpEvent, TracingImage};
