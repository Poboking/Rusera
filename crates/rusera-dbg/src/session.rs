//! 调试会话：在 Rust 内核上做「断点式单步」+ 指令级 trace + 调用栈重建。
//!
//! 机制（不修改内核主体）：
//! - 把 `AdaptedImage` 包进 [`TracingImage`] 后交给 `KernelExec`，每执行一条 op，
//!   `TracingImage::op` 都会入队一条 `OpEvent`；本模块在 `step_ext(1, now)` 之后消费队列。
//! - `step_ext(1, _)` 每次恰好执行一条 op（预算 1），所以 `single_step()` = 执行一条语句/指令。
//! - 调用栈 = 影子帧栈（按 `pc -> 函数区间` 归属，CALL/CALLFORM 后的事件压帧、返回后回弹到
//!   调用方函数区间），与 `kernel.call_depth()` 对账；终态 `Returned` 后栈清空。
//! - 断点：pc 集合（`set_breakpoint_pc`）或函数入口（`set_breakpoint_fn`）。`run_until_break`
//!   在「命中断点的那条 op 执行之后」停下（停在断点 pc 上）。
//!
//! 已知限制（TODO(verify)）：
//! - 函数内 `CALLFORM` 动态调用与同步表达式子调用（`call_user_in_expr`）的<栈帧>由事件归属
//!   推导，若同一函数被递归/重入且 pc 落在同函数区间，压帧依靠「上一条 op 是否 CALL/CALLFORM」；
//!   表达式内子调用（一个外层 op 内部执行多条 op）的帧由「事件 owner 变化」推导，不能保证与
//!   内核真实 frame 向量逐步一致，只保证与 `kernel.call_depth()` 的总深度可对账。
//! - 真实 frame 向量（局部变量/实参值）未暴露给外部 crate，故不提供「按帧读局部变量」。

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use rusera_vm_exec::{
    ExecConfig, ExtendedYield, FlatStmtSource, KernelExec, YieldKind, OP_CALL, OP_CALLFORM,
    OP_RETURN, OP_RETURNF, OP_RETURNFORM,
};
use rusera_vm_types::{ErbStr, Value};

use crate::program::{DbgError, Program, SharedImage};
use crate::trace::{OpEvent, TracingImage};

/// 一条 trace 事件（指令级）。
#[derive(Clone, Debug)]
pub struct TraceEvent {
    pub seq: u64,
    pub pc: u32,
    pub op: u8,
    pub fid: i64,
    pub fn_key: Arc<str>,
    pub fn_name: Arc<str>,
    pub file: Arc<str>,
    pub line: i32,
    pub depth: usize,
    pub hit_breakpoint: bool,
}

/// 影子帧栈的一帧。
#[derive(Clone, Debug)]
pub struct StackFrameInfo {
    pub depth: usize,
    pub fid: i64,
    pub fn_key: String,
    pub fn_name: String,
    pub pc: u32,
    pub op: u8,
}

/// 运行停止原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopReason {
    /// 达到本次 `continue_run` 的步数上限（还能继续）。
    StepLimit,
    /// 命中断点（命中那条 op 已执行完，停在断点 pc）。
    Breakpoint,
    /// 顶层返回。
    Returned { has_value: bool, int: i64 },
    /// 等待输入（ERB INPUT/WAIT 族）。
    AwaitingInput,
    /// 等待时间。
    AwaitingTime { until_ms: u64 },
    /// 外部中止。
    Aborted,
    /// 执行出错。
    Error(String),
    /// 已完成（再次步进无意义）。
    Done,
}

impl StopReason {
    pub fn token(&self) -> &'static str {
        match self {
            StopReason::StepLimit => "STEP_LIMIT",
            StopReason::Breakpoint => "BREAKPOINT",
            StopReason::Returned { .. } => "RETURNED",
            StopReason::AwaitingInput => "AWAITING_INPUT",
            StopReason::AwaitingTime { .. } => "AWAITING_TIME",
            StopReason::Aborted => "ABORTED",
            StopReason::Error(_) => "ERROR",
            StopReason::Done => "DONE",
        }
    }
}

/// 一次 `continue_run` / `single_step` 的产物。
#[derive(Clone, Debug)]
pub struct RunReport {
    pub events: Vec<TraceEvent>,
    pub stop: StopReason,
    pub executed: u64,
    pub call_depth: usize,
}

struct ShadowFrame {
    fid: i64,
    pc: u32,
    op: u8,
}

/// 紧凑 trace 环记录：只存标量与 owner 下标，不在每条 op 上做 `Arc<str>` 原子克隆。
#[derive(Clone, Copy)]
struct TraceRecord {
    seq: u64,
    pc: u32,
    op: u8,
    owner: i32,
    depth: u32,
    hit_breakpoint: bool,
}

/// 连续执行批大小：无断点可停时一次推进多条 op，避免每条 op 一次 `step_ext` 调用。
const CONTINUE_STEP_BATCH: u64 = 65_536;

/// 函数静态展示信息；每条事件只克隆 `Arc`，不再为 key/name/file 分配堆内存。
struct TraceOwner {
    fid: i64,
    key: Arc<str>,
    name: Arc<str>,
    file: Arc<str>,
    line: i32,
}

pub struct DebugSession {
    pub prog: Program,
    kernel: KernelExec<TracingImage<SharedImage>>,
    /// pc -> functions[] 下标；-1 表示不属于任何已登记函数。
    owner: Vec<i32>,
    trace_owners: Vec<TraceOwner>,
    ring: VecDeque<TraceRecord>,
    ring_cap: usize,
    dropped: u64,
    seq: u64,
    shadow: Vec<ShadowFrame>,
    prev_op: Option<u8>,
    breakpoints_pc: BTreeSet<u32>,
    finished: bool,
    started_at: Instant,
    /// 复用的取指事件搬运缓冲，避免每步 drain 分配新 Vec。
    op_scratch: Vec<OpEvent>,
}

impl DebugSession {
    pub fn new(prog: Program, ring_cap: usize) -> Result<Self, DbgError> {
        let total = prog.stmt_total() as usize;
        let mut owner = vec![-1i32; total];
        for (i, f) in prog.functions.iter().enumerate() {
            if f.fid < 0 {
                continue;
            }
            let lo = (f.entry as usize).min(total);
            let hi = (f.end as usize).min(total);
            for slot in owner.iter_mut().take(hi).skip(lo) {
                *slot = i as i32;
            }
        }
        let trace_owners = prog
            .functions
            .iter()
            .map(|f| {
                let (file, line) = parse_position(&f.position);
                TraceOwner {
                    fid: f.fid,
                    key: Arc::from(f.key.as_str()),
                    name: Arc::from(f.name.as_str()),
                    file: Arc::from(file),
                    line,
                }
            })
            .collect();
        let image = TracingImage::new(SharedImage(prog.image.clone()));
        let kernel = KernelExec::new(image, ExecConfig::default());
        Ok(DebugSession {
            prog,
            kernel,
            owner,
            trace_owners,
            ring: VecDeque::new(),
            ring_cap: ring_cap.max(1),
            dropped: 0,
            seq: 0,
            shadow: Vec::new(),
            prev_op: None,
            breakpoints_pc: BTreeSet::new(),
            finished: false,
            started_at: Instant::now(),
            op_scratch: Vec::new(),
        })
    }

    /// 自会话创建以来的墙钟毫秒。
    pub fn elapsed_ms(&self) -> u64 {
        self.started_at.elapsed().as_millis() as u64
    }

    /// 开始一次顶层调用（不执行）。失败时返回错误文本。
    pub fn begin(&mut self, name: &str, args: &[Value], now_ms: u64) -> Result<(), String> {
        self.reset_runtime();
        // 先在未经 TracingImage 包装的映像上解析一次 fid，复用给 entry 与影子栈，避免重复解析。
        let shared = self.kernel.image().inner().shared().clone();
        let resolved = shared.resolve_function(name);
        let fid = resolved.map(|f| f as i64).unwrap_or(-1);
        let entry_pc = resolved
            .map(|f| FlatStmtSource::func(&*shared, f).entry)
            .unwrap_or(0);
        self.kernel
            .begin_call(name, args, now_ms)
            .map_err(|e| format!("{e:?}"))?;
        self.shadow.clear();
        self.shadow.push(ShadowFrame {
            fid,
            pc: entry_pc,
            op: 0,
        });
        self.prev_op = None;
        self.finished = false;
        // 丢弃 begin_call 之前的残留观测。
        let mut scratch = std::mem::take(&mut self.op_scratch);
        self.kernel.image().take_ops_into(&mut scratch);
        scratch.clear();
        self.op_scratch = scratch;
        Ok(())
    }

    fn reset_runtime(&mut self) {
        // 上一次可能停在 StepLimit/等待态；簿记复位后内核调用态也必须回到 Idle，
        // 否则 begin_call 会撞 InCall，无法重新下一条顶层调用。
        reset_kernel_for_begin(&mut self.kernel);
        self.ring.clear();
        self.dropped = 0;
        self.shadow.clear();
        self.prev_op = None;
        self.finished = false;
        let mut scratch = std::mem::take(&mut self.op_scratch);
        self.kernel.image().take_ops_into(&mut scratch);
        scratch.clear();
        self.op_scratch = scratch;
        self.started_at = Instant::now();
    }

    /// 断点：按语句 pc。
    pub fn set_breakpoint_pc(&mut self, pc: u32) {
        self.breakpoints_pc.insert(pc);
    }

    /// 断点：按函数入口（返回入口 pc）。
    pub fn set_breakpoint_fn(&mut self, key: &str) -> Result<u32, DbgError> {
        let f = self
            .prog
            .functions
            .iter()
            .find(|f| f.key == key || f.name == key)
            .ok_or_else(|| DbgError::Msg(format!("未找到函数 {key}")))?;
        self.breakpoints_pc.insert(f.entry);
        Ok(f.entry)
    }

    pub fn clear_breakpoints(&mut self) {
        self.breakpoints_pc.clear();
    }

    /// 当前断点 pc 列表。
    pub fn breakpoints(&self) -> Vec<u32> {
        self.breakpoints_pc.iter().copied().collect()
    }

    fn at_breakpoint(&self, pc: u32) -> bool {
        self.breakpoints_pc.contains(&pc)
    }

    /// 处理一条 OpEvent：更新影子栈、入紧凑环、判定断点；返回紧凑记录，不在此克隆 Arc 字符串。
    fn ingest_record(&mut self, ev: OpEvent, hit: &mut bool) -> TraceRecord {
        let owner = self
            .owner
            .get(ev.pc as usize)
            .copied()
            .unwrap_or(-1);
        let fid = if owner >= 0 {
            self.trace_owners
                .get(owner as usize)
                .map(|x| x.fid)
                .unwrap_or(-1)
        } else {
            -1
        };

        update_shadow_stack(&mut self.shadow, self.prev_op, fid, ev.pc, ev.op);
        self.prev_op = Some(ev.op);

        let depth = self.shadow.len() as u32;
        let hit_bp = self.at_breakpoint(ev.pc);
        if hit_bp {
            *hit = true;
        }
        self.seq += 1;
        let te = TraceRecord {
            seq: self.seq,
            pc: ev.pc,
            op: ev.op,
            owner,
            depth,
            hit_breakpoint: hit_bp,
        };
        if self.ring.len() >= self.ring_cap {
            self.ring.pop_front();
            self.dropped += 1;
        }
        self.ring.push_back(te);
        te
    }

    /// 将紧凑环记录按需展开成公开 `TraceEvent`（仅 `trace()`/收集模式才做）。
    fn materialize(&self, rec: TraceRecord) -> TraceEvent {
        if rec.owner >= 0 {
            if let Some(x) = self.trace_owners.get(rec.owner as usize) {
                return TraceEvent {
                    seq: rec.seq,
                    pc: rec.pc,
                    op: rec.op,
                    fid: x.fid,
                    fn_key: x.key.clone(),
                    fn_name: x.name.clone(),
                    file: x.file.clone(),
                    line: x.line,
                    depth: rec.depth as usize,
                    hit_breakpoint: rec.hit_breakpoint,
                };
            }
        }
        TraceEvent {
            seq: rec.seq,
            pc: rec.pc,
            op: rec.op,
            fid: -1,
            fn_key: Arc::from(""),
            fn_name: Arc::from(format!("<pc:{}>", rec.pc)),
            file: Arc::from("-"),
            line: -1,
            depth: rec.depth as usize,
            hit_breakpoint: rec.hit_breakpoint,
        }
    }

    /// 把内核取指队列搬进本会话；`out` 为 Some 时才展开 `TraceEvent`（旧 API 收集模式）。
    fn drain_events_into(&mut self, hit: &mut bool, out: Option<&mut Vec<TraceEvent>>) {
        let mut ops = std::mem::take(&mut self.op_scratch);
        self.kernel.image().take_ops_into(&mut ops);
        let mut out = out;
        for &ev in &ops {
            let rec = self.ingest_record(ev, hit);
            if let Some(v) = out.as_deref_mut() {
                let te = self.materialize(rec);
                v.push(te);
            }
        }
        ops.clear();
        self.op_scratch = ops;
    }

    fn drain_events(&mut self, hit: &mut bool) -> Vec<TraceEvent> {
        let mut out = Vec::new();
        self.drain_events_into(hit, Some(&mut out));
        out
    }

    /// 单步执行一条 op；返回的事件按旧 API 展开，供 `step`/交互调试使用。
    pub fn single_step(&mut self, now_ms: u64) -> Result<RunReport, String> {
        if self.finished {
            return Ok(RunReport {
                events: Vec::new(),
                stop: StopReason::Done,
                executed: 0,
                call_depth: self.kernel.call_depth(),
            });
        }
        let mut executed: u64 = 0;
        let yield_now = match self.kernel.step_ext(1, now_ms) {
            Ok(y) => y,
            Err(e) => {
                // 错误前可能已有事件入队。
                let events = self.drain_events(&mut false);
                self.finished = true;
                return Ok(RunReport {
                    events,
                    stop: StopReason::Error(format!("{e:?}")),
                    executed,
                    call_depth: self.kernel.call_depth(),
                });
            }
        };
        let mut hit = false;
        match yield_now {
            ExtendedYield::Yield(outcome) => {
                executed = outcome.executed;
                match outcome.kind {
                    YieldKind::Returned { has_value, int } => {
                        let events = self.drain_events(&mut hit);
                        self.on_terminal();
                        return Ok(RunReport {
                            events,
                            stop: StopReason::Returned { has_value, int },
                            executed,
                            call_depth: self.kernel.call_depth(),
                        });
                    }
                    YieldKind::Aborted => {
                        let events = self.drain_events(&mut hit);
                        self.finished = true;
                        return Ok(RunReport {
                            events,
                            stop: StopReason::Aborted,
                            executed,
                            call_depth: self.kernel.call_depth(),
                        });
                    }
                    YieldKind::BudgetExhausted { .. } => {}
                }
            }
            ExtendedYield::AwaitingInput { executed: e } => {
                executed = e;
                let events = self.drain_events(&mut hit);
                self.finished = true;
                return Ok(RunReport {
                    events,
                    stop: StopReason::AwaitingInput,
                    executed,
                    call_depth: self.kernel.call_depth(),
                });
            }
            ExtendedYield::AwaitingTime { executed: e, until_ms } => {
                executed = e;
                let events = self.drain_events(&mut hit);
                self.finished = true;
                return Ok(RunReport {
                    events,
                    stop: StopReason::AwaitingTime { until_ms },
                    executed,
                    call_depth: self.kernel.call_depth(),
                });
            }
        }
        let events = self.drain_events(&mut hit);
        let stop = if hit {
            StopReason::Breakpoint
        } else {
            StopReason::StepLimit
        };
        Ok(RunReport {
            events,
            stop,
            executed,
            call_depth: self.kernel.call_depth(),
        })
    }

    fn on_terminal(&mut self) {
        self.finished = true;
        self.shadow.clear();
        self.prev_op = None;
    }

    /// 连续执行：直到命中断点（`stop_on_breakpoint=true`）、达到 `max_steps` 条 op、
    /// 或到达内核终态（Returned/Awaiting/Aborted/Error）。
    pub fn continue_run(
        &mut self,
        max_steps: u64,
        now_ms: u64,
        stop_on_breakpoint: bool,
    ) -> RunReport {
        self.continue_run_impl(max_steps, now_ms, stop_on_breakpoint, true)
    }

    /// 同 [`Self::continue_run`]，但不在 `RunReport.events` 中展开全部事件（只保留 trace 环）。
    /// 供 `call` / `trace` 等只消费环或终态摘要的调用方使用，避免每 op 重复构造与克隆 `TraceEvent`。
    pub fn continue_run_silent(
        &mut self,
        max_steps: u64,
        now_ms: u64,
        stop_on_breakpoint: bool,
    ) -> RunReport {
        self.continue_run_impl(max_steps, now_ms, stop_on_breakpoint, false)
    }

    fn continue_run_impl(
        &mut self,
        max_steps: u64,
        now_ms: u64,
        stop_on_breakpoint: bool,
        collect_events: bool,
    ) -> RunReport {
        let mut all = Vec::new();
        let mut total_exec: u64 = 0;
        if self.finished {
            return RunReport {
                events: all,
                stop: StopReason::Done,
                executed: 0,
                call_depth: self.kernel.call_depth(),
            };
        }
        let mut remaining = max_steps;
        // 没有可命中的断点时不需要逐 op 步进：按批执行，大幅减少 step_ext/borrow 次数；
        // 有断点且要求断点停靠时仍逐 op，保证停在命中 op 执行之后。
        let batch_ok = !stop_on_breakpoint || self.breakpoints_pc.is_empty();
        while remaining > 0 {
            let budget = if batch_ok {
                remaining.min(CONTINUE_STEP_BATCH)
            } else {
                1
            };
            remaining -= budget;
            let mut hit = false;
            let yield_now = match self.kernel.step_ext(budget, now_ms) {
                Ok(y) => y,
                Err(e) => {
                    self.drain_events_into(
                        &mut hit,
                        if collect_events { Some(&mut all) } else { None },
                    );
                    self.finished = true;
                    return RunReport {
                        events: all,
                        stop: StopReason::Error(format!("{e:?}")),
                        executed: total_exec,
                        call_depth: self.kernel.call_depth(),
                    };
                }
            };
            let mut stop: Option<StopReason> = None;
            match yield_now {
                ExtendedYield::Yield(outcome) => {
                    accumulate_executed(&mut total_exec, outcome.executed);
                    match outcome.kind {
                        YieldKind::Returned { has_value, int } => {
                            stop = Some(StopReason::Returned { has_value, int });
                        }
                        YieldKind::Aborted => stop = Some(StopReason::Aborted),
                        YieldKind::BudgetExhausted { .. } => {}
                    }
                }
                ExtendedYield::AwaitingInput { executed } => {
                    accumulate_executed(&mut total_exec, executed);
                    stop = Some(StopReason::AwaitingInput);
                }
                ExtendedYield::AwaitingTime { executed, until_ms } => {
                    accumulate_executed(&mut total_exec, executed);
                    stop = Some(StopReason::AwaitingTime { until_ms });
                }
            }
            self.drain_events_into(
                &mut hit,
                if collect_events { Some(&mut all) } else { None },
            );
            if let Some(reason) = stop {
                let terminal = matches!(
                    reason,
                    StopReason::Returned { .. }
                        | StopReason::AwaitingInput
                        | StopReason::AwaitingTime { .. }
                        | StopReason::Aborted
                );
                if terminal {
                    self.on_terminal();
                }
                return RunReport {
                    events: all,
                    stop: reason,
                    executed: total_exec,
                    call_depth: self.kernel.call_depth(),
                };
            }
            if hit && stop_on_breakpoint {
                return RunReport {
                    events: all,
                    stop: StopReason::Breakpoint,
                    executed: total_exec,
                    call_depth: self.kernel.call_depth(),
                };
            }
        }
        RunReport {
            events: all,
            stop: StopReason::StepLimit,
            executed: total_exec,
            call_depth: self.kernel.call_depth(),
        }
    }

    /// 命中断点后继续：从当前 pc 执行到下一个断点（步数上限 `max_steps`）。
    pub fn run_until_break(&mut self, max_steps: u64, now_ms: u64) -> RunReport {
        self.continue_run(max_steps, now_ms, true)
    }

    /// 把断点 pc 临时移除，走完剩余部分。
    pub fn run_no_break(&mut self, max_steps: u64, now_ms: u64) -> RunReport {
        self.continue_run(max_steps, now_ms, false)
    }

    /// 同 [`Self::run_no_break`]，不展开 `RunReport.events`（供 call/trace 快路径）。
    pub fn run_no_break_silent(&mut self, max_steps: u64, now_ms: u64) -> RunReport {
        self.continue_run_silent(max_steps, now_ms, false)
    }

    /// 当前调用栈（影子帧 + 内核深度对账）。
    pub fn stack(&self) -> Vec<StackFrameInfo> {
        self.shadow
            .iter()
            .enumerate()
            .map(|(i, fr)| {
                let f = self.prog.find_by_fid(fr.fid);
                StackFrameInfo {
                    depth: i + 1,
                    fid: fr.fid,
                    fn_key: f.map(|x| x.key.clone()).unwrap_or_default(),
                    fn_name: f
                        .map(|x| x.name.clone())
                        .unwrap_or_else(|| format!("<pc:{}>", fr.pc)),
                    pc: fr.pc,
                    op: fr.op,
                }
            })
            .collect()
    }

    /// 内核报告的真实调用深度。
    pub fn kernel_depth(&self) -> usize {
        self.kernel.call_depth()
    }

    /// trace 环内容（最旧→最新）。
    pub fn trace(&self) -> Vec<TraceEvent> {
        self.ring
            .iter()
            .map(|rec| self.materialize(*rec))
            .collect()
    }

    pub fn trace_dropped(&self) -> u64 {
        self.dropped
    }

    pub fn last_trace_pc(&self) -> Option<u32> {
        self.ring.back().map(|e| e.pc)
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// 执行统计（步数/调用数等）。
    pub fn stats(&self) -> rusera_vm_exec::ExecStats {
        self.kernel.stats()
    }

    /// 解构取出内核（测试/高级用途）。
    pub fn kernel(&self) -> &KernelExec<TracingImage<SharedImage>> {
        &self.kernel
    }
    pub fn kernel_mut(&mut self) -> &mut KernelExec<TracingImage<SharedImage>> {
        &mut self.kernel
    }
}

/// 从 `file:line` 位置串取文件名与行号。
pub fn parse_position(pos: &str) -> (String, i32) {
    let p = pos.trim();
    if p.is_empty() || p == "·event-entry·" || p == "synthetic-event-entry" {
        return ("-".to_string(), -1);
    }
    if let Some(idx) = p.rfind(':') {
        let (file, rest) = p.split_at(idx);
        let line = rest[1..].trim().parse::<i32>().unwrap_or(-1);
        let name = file
            .rsplit(|c| c == '/' || c == '\\')
            .next()
            .unwrap_or(file);
        (name.to_string(), line)
    } else {
        (p.to_string(), -1)
    }
}

/// 便捷：Value::Str 构造。
pub fn str_value(s: &str) -> Value {
    Value::Str(ErbStr::from_str(s))
}

/// `continue_run` 每轮 `step_ext` 的 executed 是增量；累计必须相加而非取最后/最大值，
/// 并饱和避免长调试会话溢出。
fn accumulate_executed(total: &mut u64, executed: u64) {
    *total = total.saturating_add(executed);
}

/// `begin` 前必须复位内核调用态；抽成小 trait 让“重置接线”可脱离真实映像做回归。
trait DebugKernelReset {
    fn reset_before_begin(&mut self);
}

impl<S: FlatStmtSource> DebugKernelReset for KernelExec<S> {
    fn reset_before_begin(&mut self) {
        self.reset_call_state();
    }
}

fn reset_kernel_for_begin<K: DebugKernelReset>(kernel: &mut K) {
    kernel.reset_before_begin();
}

/// 影子栈唯一更新点：CALL/CALLFORM 后首事件压帧；RETURN 后首事件先弹被调帧（递归同 fid
/// 也必须弹），再回写到调用者帧；不匹配旧帧时按 fid 回弹或新压帧。
fn update_shadow_stack(
    shadow: &mut Vec<ShadowFrame>,
    prev_op: Option<u8>,
    fid: i64,
    pc: u32,
    op: u8,
) {
    let is_call_prev = matches!(prev_op, Some(OP_CALL) | Some(OP_CALLFORM));
    let returned_prev = matches!(
        prev_op,
        Some(OP_RETURN) | Some(OP_RETURNF) | Some(OP_RETURNFORM)
    );
    if is_call_prev {
        shadow.push(ShadowFrame { fid, pc, op });
    } else if returned_prev && shadow.len() > 1 {
        shadow.pop();
        if let Some(top) = shadow.last_mut() {
            top.pc = pc;
            top.op = op;
        }
    } else if let Some(top) = shadow.last_mut() {
        if top.fid == fid {
            top.pc = pc;
            top.op = op;
        } else if let Some(pos) = shadow.iter().rposition(|fr| fr.fid == fid) {
            shadow.truncate(pos + 1);
            let t = shadow.last_mut().unwrap();
            t.pc = pc;
            t.op = op;
        } else {
            shadow.push(ShadowFrame { fid, pc, op });
        }
    } else {
        shadow.push(ShadowFrame { fid, pc, op });
    }
}

#[cfg(test)]
mod shell_ui_session_tests {
    use super::{accumulate_executed, reset_kernel_for_begin, update_shadow_stack, DebugKernelReset, OP_CALL, OP_RETURN};

    struct ResetProbe(u32);
    impl DebugKernelReset for ResetProbe {
        fn reset_before_begin(&mut self) {
            self.0 += 1;
        }
    }

    #[test]
    fn continue_run_executed_accumulates_instead_of_overwriting() {
        let mut total = 0u64;
        for delta in [2, 3, 7] {
            accumulate_executed(&mut total, delta);
        }
        assert_eq!(total, 12, "must sum every step increment");
        accumulate_executed(&mut total, u64::MAX - 5);
        assert_eq!(total, u64::MAX, "long session must saturate, never wrap/panic");
    }

    #[test]
    fn recursive_return_pops_shadow_frame_like_kernel_depth() {
        let mut shadow = Vec::new();
        // 顶层进入 fid=1，下一事件普通语句。
        update_shadow_stack(&mut shadow, None, 1, 10, 1);
        update_shadow_stack(&mut shadow, Some(1), 1, 11, 1);
        assert_eq!(shadow.len(), 1);
        // 递归 CALL 后进入同一 fid：必须多一帧，不能因 fid 相同误当成旧帧。
        update_shadow_stack(&mut shadow, Some(OP_CALL), 1, 20, 1);
        assert_eq!(shadow.len(), 2);
        update_shadow_stack(&mut shadow, Some(1), 1, 21, 1);
        assert_eq!(shadow.len(), 2);
        // 返回 opcode 后事件仍报同一 fid（递归目标）：必须先弹回 1 帧，而不是只更新顶层。
        update_shadow_stack(&mut shadow, Some(OP_RETURN), 1, 12, 1);
        assert_eq!(shadow.len(), 1);
        assert_eq!(shadow[0].pc, 12);
    }

    #[test]
    fn begin_reset_path_always_resets_call_state_before_new_call() {
        let mut probe = ResetProbe(0);
        reset_kernel_for_begin(&mut probe);
        reset_kernel_for_begin(&mut probe);
        assert_eq!(probe.0, 2, "every begin/re-entry must reach KernelExec::reset_call_state");
    }
}
