//! 会话泵管线（呈现后端无关）：`PumpSession`（主链 `NativeSession`）→ 推进 →
//! `rusera-present::ConsoleFrameComposer` → `GenerationTracker::plan` 裁决 → `Presenter`。
//!
//! 离屏 Runner（本文件）与窗口 Runner（`window.rs`）共用同一套「泵一步 →
//! 代次变化才合成 → 有可见变化才 present」语义；测试用 fake `Presenter` 即可
//! CPU-only 跑通整条链。

use std::borrow::Cow;
use std::fmt;
use std::time::Instant;

use rusera_present::{
    CapturedImage, ComposedFrame, ConsoleFrameComposer, DisplaySnapshot, GenerationTracker,
    GfxBlobSource, PresentError, Presenter,
};
use rusera_vm_session::InputEvent as SessionInput;

use crate::display::SessionEvent;
use crate::gfx::GfxBlobStore;
use crate::session::SessionError;

/// 泵参数。
#[derive(Clone, Debug)]
pub struct PumpOptions {
    /// 入口函数名；`None` = 用装载时的默认入口（新路径 = 标题入口，旧路径 =
    /// `entry_function_name()`）。
    pub entry: Option<String>,
    /// 单次 `call_function` / `step` 的指令预算（新路径建会话时写入
    /// `SessionOptions::max_instructions`）。
    pub budget_per_step: u64,
    /// 最多呈现多少帧（0 = 不限；到限即停）。
    pub max_frames: u32,
    /// 最多泵多少次（0 = 不限；防死循环）。
    pub max_steps: u32,
    /// 终止时抓一帧 RGBA（需要 `Presenter` 支持 capture）。
    pub capture_final: bool,
    /// 起始 `now_ms`（确定性时钟基准；每步 +1ms）。
    pub now_start_ms: u64,
}

impl Default for PumpOptions {
    fn default() -> Self {
        PumpOptions {
            entry: None,
            budget_per_step: 1_000_000,
            max_frames: 0,
            max_steps: 10_000,
            capture_final: false,
            now_start_ms: 0,
        }
    }
}

#[derive(Debug)]
pub enum PumpError {
    Session(SessionError),
    Present(PresentError),
}

impl fmt::Display for PumpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PumpError::Session(e) => write!(f, "session: {e}"),
            PumpError::Present(e) => write!(f, "present: {e}"),
        }
    }
}

impl std::error::Error for PumpError {}

impl From<SessionError> for PumpError {
    fn from(e: SessionError) -> Self {
        PumpError::Session(e)
    }
}

impl From<PresentError> for PumpError {
    fn from(e: PresentError) -> Self {
        PumpError::Present(e)
    }
}

/// 泵的终止态（一次 `PumpStep` 的读数）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Terminal {
    /// 顶层调用正常结束（`has_value` / `int` 来自会话返回值）。
    Returned { int: Option<i64> },
    /// 被 abort 标志中止（会话回到可再调用状态）。
    Aborted,
    /// 等待输入（`WaitInput`；新路径含开屏菜单 `OpeningMenu`）。
    AwaitingInput,
    /// 等待时间（`WaitInput` + `WaitKind::Time`）。
    AwaitingTime,
}

impl Terminal {
    /// 报告单行里的终止原因标签。
    pub fn tag(self) -> &'static str {
        match self {
            Terminal::Returned { .. } => "returned",
            Terminal::Aborted => "aborted",
            Terminal::AwaitingInput => "awaiting_input",
            Terminal::AwaitingTime => "awaiting_time",
        }
    }

    pub fn return_int(self) -> Option<i64> {
        match self {
            Terminal::Returned { int } => int,
            _ => None,
        }
    }

    pub fn is_returned(self) -> bool {
        matches!(self, Terminal::Returned { .. })
    }
}

/// 一次泵步的读数（与后端无关）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PumpStep {
    pub terminal: Option<Terminal>,
    pub console_seq: u64,
    pub executed_total: u64,
    /// 本步新产生的宿主事件条数（`SessionEvent`）。
    pub events_delta: usize,
}

/// 抓帧结果三态：未请求 / 已拿到真实图像 / 已请求但后端未交付。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaptureStatus {
    #[default]
    NotRequested,
    Captured,
    Unavailable,
}

/// 泵驱动面（`NativeSession` 实现）。
///
/// 约束：`pump_begin` 只同步当前状态（会话在装载时已发起标题调用，忽略 `entry`/`budget`，
/// 预算在建会话时固定）。
pub trait PumpSession {
    fn pump_entry_name(&self) -> Option<String>;
    fn pump_begin(
        &mut self,
        entry: &str,
        budget: u64,
        now_ms: u64,
    ) -> Result<PumpStep, SessionError>;
    fn pump_step(&mut self, budget: u64, now_ms: u64) -> Result<PumpStep, SessionError>;
    fn pump_generation(&self) -> u64;
    fn pump_snapshot(&self) -> DisplaySnapshot;
    /// 呈现热路径的借用快照：生产 `NativeSession` 覆盖为
    /// `Cow::Borrowed(display.snapshot())`，逐帧合成不再 clone 整屏行/按钮/图形。
    /// 默认把旧的 owned `pump_snapshot()` 包成 `Cow::Owned`，既有 fake 实现零迁移。
    fn pump_snapshot_cow(&self) -> Cow<'_, DisplaySnapshot> {
        Cow::Owned(self.pump_snapshot())
    }
    fn pump_mark_presented(&mut self, generation: u64);
    /// 最新控制台序号（窗口关闭等异步收尾读）。
    fn pump_console_seq(&self) -> u64;

    /// 归一输入队列当前长度（脚本/诊断日志用；缺省 0）。
    fn pump_queue_len(&self) -> usize {
        0
    }
    /// 把一条已归一的输入事件入会话输入队列（winit 事件桥 / headless 注入用）。
    ///
    /// 默认忽略：未接输入队列的会话保持原行为。
    fn pump_enqueue_input(&mut self, _event: rusera_vm_input::InputEvent) {}
    /// 排空输入队列并翻译/提交给当前会话等待相位；返回提交条数（默认 0）。
    fn pump_flush_inputs(&mut self) -> usize {
        0
    }
    /// 同 [`PumpSession::pump_flush_inputs`]，但带上窗口循环的单调时钟 `now_ms`
    /// （实时输入喂给等待状态机时用；默认退回无时钟版本）。
    fn pump_flush_inputs_at(&mut self, _now_ms: u64) -> usize {
        self.pump_flush_inputs()
    }
    /// 当前等待相位对应的唤醒调度（窗口循环按它设 `ControlFlow`，不再空转 tick）。
    ///
    /// 默认 `Now`：旧链等未接入调度的会话保持逐拍推进。
    fn pump_wake(&self) -> Wake {
        Wake::Now
    }
    /// 直接提交一条会话级输入给当前等待相位（`--turns/--input` 多回合按需喂给用）。
    ///
    /// 返回 `Ok(true)` 表示会话已收下（`NativeSession` 走 `submit_input` 入队）；
    /// 默认 `Ok(false)`：未接输入队列的会话保持不支持。
    fn pump_submit_input(&mut self, _input: &SessionInput) -> Result<bool, SessionError> {
        Ok(false)
    }

    /// 触发会话回标题（清场 + 宿主 hooks + 复位到 Title 态）。
    ///
    /// 返回 `Ok(true)` 表示会话已执行回标题；`Ok(false)` 表示未接回标题，
    /// 调用方按 false 记日志/忽略，不视为错误。默认 `Ok(false)`。
    fn pump_goto_title(&mut self) -> Result<bool, SessionError> {
        Ok(false)
    }

    /// 图形像素来源（blob 句柄 → RGBA8 字节）；`None` = 会话无图形缓冲，
    /// 合成时走无 blob 路径。
    fn pump_gfx_source(&self) -> Option<&dyn GfxBlobSource> {
        None
    }

    /// 单一图形像素仓库（主链必须返回会话自身 store，窗口不再维护会被遮蔽的副本）。
    fn pump_gfx_store(&self) -> Option<&GfxBlobStore> {
        None
    }

    fn pump_gfx_store_mut(&mut self) -> Option<&mut GfxBlobStore> {
        None
    }

    /// 取走上一拍累积的宿主边沿事件；窗口主链据此消费，避免只写不读。
    fn pump_drain_events(&mut self) -> Vec<SessionEvent> {
        Vec::new()
    }

    /// 角色面板结构化数据（composer 专属右栏分区）；默认空（旧链无面板）。
    fn pump_chara_panels(&self) -> Vec<rusera_present::CharaPanelData> {
        Vec::new()
    }

    /// 窗口画布尺寸变化（winit `Resized`）：会话据此更新滚动视口与 hover 命中几何。
    /// 默认忽略（无控制台几何的会话）。
    fn pump_set_canvas_size(&mut self, _width: u32, _height: u32) {}
}

/// 一次泵拍后的唤醒调度：窗口循环据此选择 `ControlFlow`（等输入 / 定时 / 立即再拍）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    /// 立即再泵一拍（仍在 `Running`、预算耗尽续跑，或本拍刚提交了输入）。
    Now,
    /// 等输入事件（`WaitInput(Input)` / 开屏菜单）：无定时器，仅输入/关窗唤醒。
    Input,
    /// 定时唤醒到会话时钟 `until`（`TWAIT` / `WAIT` 超时）：`now_ms >= until` 时续跑。
    At(u64),
}

/// 泵跑完后的读数。
#[derive(Clone, Debug)]
pub struct PumpReport {
    pub entry: String,
    /// 终止原因：`returned` / `aborted` / `awaiting_input` / `awaiting_time` /
    /// `max_frames` / `max_steps`。
    pub terminal: &'static str,
    pub return_int: Option<i64>,
    /// `pump_begin` + `pump_step` 调用次数。
    pub pump_calls: u32,
    /// 实际呈现次数（含为抓帧补的一次）。
    pub frames_presented: u32,
    pub generation: u64,
    pub executed_total: u64,
    pub console_seq: u64,
    pub events: usize,
    pub last_frame_hash: Option<u64>,
    pub last_dirty: usize,
    pub last_text_runs: usize,
    pub capture: Option<CapturedImage>,
    pub capture_status: CaptureStatus,
    pub presenter: String,
    pub elapsed_ms: u128,
    /// 请求回合数（`--turns`；默认 1）。
    pub turns_requested: u32,
    /// 实际进入的回合数（提前终止/停在输入等待时小于请求数）。
    pub turns_executed: u32,
}

/// 合成一帧：会话提供 blob 来源时走 `compose_with_blobs`，否则走无 blob 路径。
fn compose_frame(
    composer: &mut ConsoleFrameComposer,
    snapshot: &DisplaySnapshot,
    source: Option<&dyn GfxBlobSource>,
    panels: Vec<rusera_present::CharaPanelData>,
) -> ComposedFrame {
    composer.set_chara_panels(panels);
    match source {
        Some(src) => composer.compose_with_blobs(snapshot, snapshot.now_ms, src),
        None => composer.compose(snapshot),
    }
}

/// 多回合呈现游标：把跨拍可变的呈现状态收在一个对象里，避免散落的 `&mut` 参数。
struct PresentCursor {
    tracker: GenerationTracker,
    last_presented_gen: Option<u64>,
    last_frame: Option<ComposedFrame>,
    frames: u32,
    capture: Option<CapturedImage>,
    captured: bool,
    capture_status: CaptureStatus,
}

impl PresentCursor {
    fn new() -> Self {
        Self {
            tracker: GenerationTracker::new(),
            last_presented_gen: None,
            last_frame: None,
            frames: 0,
            capture: None,
            captured: false,
            capture_status: CaptureStatus::NotRequested,
        }
    }
}

/// 呈现一拍：代次变化才合成，`GenerationTracker::plan` 裁决是否 present（首帧/强制/有可见变化）。
fn present_step<S: PumpSession + ?Sized, P: Presenter>(
    session: &mut S,
    composer: &mut ConsoleFrameComposer,
    presenter: &mut P,
    cursor: &mut PresentCursor,
    terminal: Option<Terminal>,
    opts: &PumpOptions,
) -> Result<(), PumpError> {
    let generation = session.pump_generation();
    if cursor.last_presented_gen != Some(generation) {
        // 借作用域：NativeSession 的 Cow::Borrowed 在本块内完成合成，释放后再 mutate session。
        let frame = {
            let snapshot = session.pump_snapshot_cow();
            let panels = session.pump_chara_panels();
            compose_frame(
                composer,
                snapshot.as_ref(),
                session.pump_gfx_source(),
                panels,
            )
        };
        let capture_now = opts.capture_final && terminal.is_some();
        if capture_now {
            cursor.tracker.request_present();
        }
        let mut repair_next = false;
        if cursor.tracker.plan(&frame).is_present() {
            let out = presenter.present(&frame, capture_now)?;
            // 渲染侧回执闭环：canvas 报缺图的 gfx 立刻从驻留记忆移除，下一帧整幅重传。
            let missing = presenter.take_missing_texture_ids();
            if !missing.is_empty() {
                composer.note_missing_textures(&missing);
                // 同代次也要允许补一帧：清掉 last_presented_gen 并用 tracker.force 让下一拍
                // present_step 立即以整幅载荷重画，而不是等下一次 UI 代次变化。
                cursor.tracker.request_present();
                repair_next = true;
            }
            cursor.frames = cursor.frames.saturating_add(1);
            if capture_now {
                if let Some(c) = out.capture {
                    cursor.capture = Some(c);
                    cursor.captured = true;
                    cursor.capture_status = CaptureStatus::Captured;
                } else {
                    cursor.capture_status = CaptureStatus::Unavailable;
                }
            }
            session.pump_mark_presented(generation);
        }
        // 缺图修复帧：保留「未呈现」标记让下一拍即使同代次也重新合成；tracker 已被
        // request_present 置 force，下一拍必 present 整幅载荷。
        cursor.last_presented_gen = if repair_next { None } else { Some(generation) };
        cursor.last_frame = Some(frame);
    }
    Ok(())
}

/// 离屏泵：驱动会话直到终止，期间代次变化就经 `ConsoleFrameComposer`
/// 合成、`GenerationTracker::plan` 裁决（首帧 / 强制 / 有可见变化才 present），
/// 通过 `presenter` 呈现；`opts.capture_final` 时抓终帧。
///
/// 等价于 `pump_turns(..., 1, &[])`：单回合、无输入注入，与 前称现状逐拍一致。
pub fn pump<P: Presenter, S: PumpSession + ?Sized>(
    session: &mut S,
    composer: &mut ConsoleFrameComposer,
    presenter: &mut P,
    opts: &PumpOptions,
) -> Result<PumpReport, PumpError> {
    pump_turns(session, composer, presenter, opts, 1, &[])
}

/// 多回合泵（`--turns` / `--input`）：驱动会话最多 `turns` 个回合。
///
/// 回合语义：
/// - 装载后先拍一次（`pump_begin`），呈现首帧；
/// - 每个回合：若本回合带输入（`inputs.get(turn)`）且会话在 `AwaitingInput`，先
///   `pump_submit_input` 提交（不接受的输入直接报错，不静默丢弃）；然后 `pump_step`
///   直到本回合落到一个终止/等待读数（`terminal.is_some()`）或触到 `max_frames`/
///   `max_steps` 截停；
/// - 回合计数口径：`pump_begin` 产出的首个读数即第 1 回合；之后每进入一个
///   带输入/继续泵的回合 +1。会话进入 `Returned`/`Aborted` 即提前结束；
/// - 本回合没有输入且会话停在 `AwaitingInput`：停止（不再空转），
///   `PumpReport::turns_executed` 如实小于 `turns_requested`；
/// - 输入条数多于回合数时多余输入不消费（CLI 层另行校验报错）。
///
/// `turns <= 1` 且 `inputs` 为空时与旧 [`pump`] 逐字段等价（只是报告多了回合字段）。
pub fn pump_turns<P: Presenter, S: PumpSession + ?Sized>(
    session: &mut S,
    composer: &mut ConsoleFrameComposer,
    presenter: &mut P,
    opts: &PumpOptions,
    turns: u32,
    inputs: &[SessionInput],
) -> Result<PumpReport, PumpError> {
    let started = Instant::now();
    let entry = match &opts.entry {
        Some(e) => e.clone(),
        None => session
            .pump_entry_name()
            .ok_or_else(|| SessionError::NotOpen("no loaded program / no entry".into()))?,
    };
    let budget = opts.budget_per_step.max(1);
    let turns_requested = turns.max(1);

    let mut cursor = PresentCursor::new();
    let mut events = 0usize;
    let mut terminal: Option<Terminal> = None;
    let mut pump_calls = 0u32;
    let mut turns_executed = 0u32;

    let mut step = session.pump_begin(&entry, budget, opts.now_start_ms)?;
    pump_calls = pump_calls.saturating_add(1);
    events = events.saturating_add(step.events_delta);
    if let Some(t) = step.terminal {
        terminal = Some(t);
    }
    present_step(session, composer, presenter, &mut cursor, terminal, opts)?;

    'turns: for turn_index in 0..turns_requested {
        // 已终止：不再进入新回合。
        if matches!(
            terminal,
            Some(Terminal::Returned { .. } | Terminal::Aborted)
        ) {
            break 'turns;
        }
        // 帧/步上限截停（与旧 pump 同序：先 frames 后 steps）。
        if opts.max_frames > 0 && cursor.frames >= opts.max_frames {
            break 'turns;
        }
        if opts.max_steps > 0 && pump_calls >= opts.max_steps {
            break 'turns;
        }

        let want_input = inputs.get(turn_index as usize);

        // 本回合带输入但会话在定时等待：先推进到输入等待（或终止），不丢输入。
        if want_input.is_some() {
            // 首拍可能仍在 Running（预算刚耗尽）：继续泵到等待态再投输入。
            while terminal.is_none() {
                if opts.max_frames > 0 && cursor.frames >= opts.max_frames {
                    break 'turns;
                }
                if opts.max_steps > 0 && pump_calls >= opts.max_steps {
                    break 'turns;
                }
                let now_ms = opts.now_start_ms.saturating_add(pump_calls as u64);
                step = session.pump_step(budget, now_ms)?;
                pump_calls = pump_calls.saturating_add(1);
                events = events.saturating_add(step.events_delta);
                if let Some(t) = step.terminal {
                    terminal = Some(t);
                }
                present_step(session, composer, presenter, &mut cursor, terminal, opts)?;
            }
            while let Some(Terminal::AwaitingTime) = terminal {
                if opts.max_frames > 0 && cursor.frames >= opts.max_frames {
                    break 'turns;
                }
                if opts.max_steps > 0 && pump_calls >= opts.max_steps {
                    break 'turns;
                }
                let now_ms = opts.now_start_ms.saturating_add(pump_calls as u64);
                step = session.pump_step(budget, now_ms)?;
                pump_calls = pump_calls.saturating_add(1);
                events = events.saturating_add(step.events_delta);
                if let Some(t) = step.terminal {
                    terminal = Some(t);
                }
                present_step(session, composer, presenter, &mut cursor, terminal, opts)?;
            }
        }

        match (want_input, terminal) {
            (Some(input), Some(Terminal::AwaitingInput)) => {
                if !session.pump_submit_input(input)? {
                    return Err(PumpError::Session(SessionError::InvalidArg(format!(
                        "turn {}: input rejected: session does not accept injected input",
                        turn_index + 1
                    ))));
                }
            }
            (Some(_), Some(Terminal::AwaitingTime)) => {
                return Err(PumpError::Session(SessionError::InvalidArg(format!(
                    "turn {}: session still awaiting time; cannot submit input",
                    turn_index + 1
                ))));
            }
            (Some(_), Some(Terminal::Returned { .. } | Terminal::Aborted)) => {
                break 'turns;
            }
            (Some(_), None) => {
                return Err(PumpError::Session(SessionError::InvalidArg(format!(
                    "turn {}: session is still running (no terminal readout); cannot submit input",
                    turn_index + 1
                ))));
            }
            // 本回合不带输入，且会话停在输入等待：不会有任何进展，停止。
            (None, Some(Terminal::AwaitingInput)) => break 'turns,
            _ => {}
        }

        // 本回合确实有推进动作（提交了输入 / 运行中 / 定时等待续拍）才计入已执行回合。
        turns_executed = turns_executed.saturating_add(1);

        // 泵步：提交输入后、仍在运行、或定时等待时，推进到本回合终止/等待读数。
        loop {
            if opts.max_frames > 0 && cursor.frames >= opts.max_frames {
                // 本回合已进入但被帧上限截停；回合读数由报告截停标签如实标注。
                break 'turns;
            }
            if opts.max_steps > 0 && pump_calls >= opts.max_steps {
                break 'turns;
            }
            let now_ms = opts.now_start_ms.saturating_add(pump_calls as u64);
            step = session.pump_step(budget, now_ms)?;
            pump_calls = pump_calls.saturating_add(1);
            events = events.saturating_add(step.events_delta);
            if let Some(t) = step.terminal {
                terminal = Some(t);
            }
            present_step(session, composer, presenter, &mut cursor, terminal, opts)?;
            if terminal.is_some() {
                break;
            }
        }
    }
    if turns_executed == 0 {
        // 首回合在进入循环前就已有读数（立即 Returned/Aborted，或首拍即撞上限）：
        // pump_begin 的那一读数仍算第 1 回合，保证 `--turns 1` 的计数与旧 pump 一致。
        turns_executed = 1;
    }

    // 终帧抓图但循环里没抓（例如 max_frames / max_steps 截停 / 终止帧代次未变）。
    if opts.capture_final && !cursor.captured {
        let frame = {
            let snapshot = session.pump_snapshot_cow();
            let panels = session.pump_chara_panels();
            compose_frame(
                composer,
                snapshot.as_ref(),
                session.pump_gfx_source(),
                panels,
            )
        };
        cursor.tracker.request_present();
        let out = presenter.present(&frame, true)?;
        // 终帧抓图同样消费回执，避免丢图状态遗留到下一次泵。
        composer.note_missing_textures(&presenter.take_missing_texture_ids());
        if let Some(c) = out.capture {
            cursor.capture = Some(c);
            cursor.capture_status = CaptureStatus::Captured;
        } else {
            cursor.capture_status = CaptureStatus::Unavailable;
        }
        cursor.last_frame = Some(frame);
        cursor.frames = cursor.frames.saturating_add(1);
    }

    let (terminal_tag, return_int) = match terminal {
        Some(Terminal::Returned { int }) => ("returned", int),
        Some(Terminal::Aborted) => ("aborted", None),
        Some(Terminal::AwaitingInput) => ("awaiting_input", None),
        Some(Terminal::AwaitingTime) => ("awaiting_time", None),
        None => {
            if opts.max_frames > 0 && cursor.frames >= opts.max_frames {
                ("max_frames", None)
            } else {
                ("max_steps", None)
            }
        }
    };
    let (last_frame_hash, last_dirty, last_text_runs) = match &cursor.last_frame {
        Some(f) => (Some(f.content_hash()), f.dirty.len(), f.text_runs),
        None => (None, 0, 0),
    };
    Ok(PumpReport {
        entry,
        terminal: terminal_tag,
        return_int,
        pump_calls,
        frames_presented: cursor.frames,
        generation: session.pump_generation(),
        executed_total: step.executed_total,
        console_seq: session.pump_console_seq(),
        events,
        last_frame_hash,
        last_dirty,
        last_text_runs,
        capture: cursor.capture,
        capture_status: cursor.capture_status,
        presenter: presenter.name().to_string(),
        elapsed_ms: started.elapsed().as_millis(),
        turns_requested,
        turns_executed,
    })
}

impl PumpReport {
    /// 单行读数（CLI 输出；不含像素）。
    pub fn line(&self) -> String {
        format!(
            "RESULT=OK entry={} terminal={} return_int={} pump_calls={} frames={} generation={} executed_total={} console_seq={} events={} frame_hash={:016x} dirty={} text_runs={} presenter={} elapsed_ms={} captured={} turns_requested={} turns_executed={}",
            self.entry,
            self.terminal,
            self.return_int.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
            self.pump_calls,
            self.frames_presented,
            self.generation,
            self.executed_total,
            self.console_seq,
            self.events,
            self.last_frame_hash.unwrap_or(0),
            self.last_dirty,
            self.last_text_runs,
            self.presenter,
            self.elapsed_ms,
            self.capture.is_some(),
            self.turns_requested,
            self.turns_executed,
        )
    }
}
