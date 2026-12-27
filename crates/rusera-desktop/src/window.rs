//! 窗口泵模式（`--wgpu` / `--live`）：winit 0.30 事件循环 + `WgpuPresenter`（surface 呈现）。
//!
//! 语义与离屏 `pipeline::pump` 一致：代次变化才合成、`GenerationTracker::plan`
//! 裁决有可见变化才呈现；`ApplicationHandler::window_event` 的 `RedrawRequested`
//! 驱动一步泵（`PumpSession`：装载时已发起标题调用，`pump_begin` 只同步状态），
//! 终止即退出事件循环。
//!
//! ## 窗口循环调度
//! - 键盘 / IME / 鼠标 / 滚轮 / 尺寸 / 焦点事件经 [`crate::input_bridge::InputBridge`]
//!   归一为 `rusera-vm-input::InputEvent` 入 `PumpSession` 输入队列；每拍泵前
//!   `pump_flush_inputs_at(now_ms)` 排空提交（`WaitMachine` 等待走原生派，其余走行编辑派）。
//! - 一拍结束后按 `PumpSession::pump_wake()` 设置 `ControlFlow`：
//!   - `Wake::Now`：`Running` / 预算耗尽续跑 / 刚提交输入 → 立即重绘再泵一拍；
//!   - `Wake::Input`：`WaitInput(Input)` / 开屏菜单 / 已终止 → `ControlFlow::Wait`，
//!     不空转 tick，只有输入事件或关窗才唤醒；
//!   - `Wake::At(until)`：`TWAIT` / `WAIT` 超时 → `ControlFlow::WaitUntil(started_at +
//!     (until - now_ms))`，到点由 `about_to_wait` 补发重绘继续推进。
//! - 等待态（`AwaitingInput` / `AwaitingTime`）在 `DisplaySnapshot.console.wait_state` 里
//!   可由 `rusera-present` 模型读出（`WaitState::AwaitingInput` / `AwaitingTime{until_ms}`）。
//! - `WindowConfig::live = true`（`--wgpu` / `--live`）时等待相位（`AwaitingInput` /
//!   `AwaitingTime`）不退出事件循环，窗口继续收输入/定时跑，直到程序返回、中止或用户关窗；
//!   `live = false`（离屏式窗口 / 测试）按终态立即退出。
//!
//! [`WindowPump`] 是去掉 winit 外壳后的可测核心：测试在 CPU 上喂 `WindowEvent` /
//! `InputEvent`、假时钟 `now_ms` 驱动 `beat()` 即可验证整条「开屏 → 等输入 → 输入续跑」链。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusera_present::{CapturedImage, ConsoleFrameComposer, GenerationTracker, Presenter, WaitState};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

use crate::display::SessionEvent;
use crate::gfx::GfxBlobStore;
use crate::input_bridge::{is_goto_title_hotkey, InputBridge};
use crate::pipeline::{CaptureStatus, PumpOptions, PumpReport, PumpSession, Terminal, Wake};
use crate::presenter::WgpuPresenter;
use crate::session::SessionError;

/// 抓帧哨兵目录轮询间隔：仅调试抓帧开启时使用。
const CAPTURE_POLL_INTERVAL: Duration = Duration::from_millis(30);

/// 窗口泵/呈现链的强类型错误；`Display` 保持迁移前逐字文案。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowError {
    Present(String),
    Pump(String),
    Png(String),
    CaptureCleanup { path: PathBuf, reason: String },
    EventLoop(String),
    Application(String),
    App(String),
    MissingReport,
}

impl std::fmt::Display for WindowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WindowError::Present(reason) => write!(f, "present: {reason}"),
            WindowError::Pump(reason) => write!(f, "pump: {reason}"),
            WindowError::Png(reason) => f.write_str(reason),
            WindowError::CaptureCleanup { path, reason } => {
                write!(
                    f,
                    "capture request cleanup failed {}: {reason}",
                    path.display()
                )
            }
            WindowError::EventLoop(reason) => write!(f, "EventLoop::new failed: {reason}"),
            WindowError::Application(reason) => write!(f, "run_app failed: {reason}"),
            WindowError::App(reason) => f.write_str(reason),
            WindowError::MissingReport => f.write_str("window pump exited without report"),
        }
    }
}

impl std::error::Error for WindowError {}

/// 窗口泵参数。
#[derive(Clone, Debug)]
pub struct WindowConfig {
    pub title: String,
    pub width: u32,
    pub height: u32,
    /// 可选截图路径（终帧 `capture_final` 时写出 PNG；无 `COPY_SRC` 的 surface 会报错）。
    pub shot: Option<PathBuf>,
    /// `--wgpu` / `--live`：等待相位保持事件循环（收输入 / 定时 / 重绘），不按终态退出。
    pub live: bool,
}

/// `live` 门控：`live` 时等待相位（等输入或等定时）都留在事件循环；其余 terminal 立即收尾。
fn continues_live(live: bool, terminal: Option<Terminal>) -> bool {
    live && matches!(
        terminal,
        Some(Terminal::AwaitingInput) | Some(Terminal::AwaitingTime)
    )
}

/// 一次完整泵跑的收尾读数（提前退出窗口时的 `window_closed` 走
/// [`WindowPump::closed_report`]）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FinishedReport {
    /// `returned` / `aborted` / `max_frames` / `max_steps`。
    pub terminal: &'static str,
    pub return_int: Option<i64>,
    pub executed_total: u64,
    pub console_seq: u64,
}

/// 一拍 `WindowPump::beat` 的结果。
#[derive(Clone, Debug)]
pub struct Beat {
    /// 本拍会话读数里的终止态（`None` = 预算耗尽仍在 `Running`）。
    pub terminal: Option<Terminal>,
    /// 按 [`Wake`] 调度下一拍（窗口循环据此设 `ControlFlow`）。
    pub wake: Wake,
    /// `Some` 表示会话/截停已结束这一轮泵，窗口循环应收尾退出。
    pub finished: Option<FinishedReport>,
    /// 本拍是否真的呈现了一帧。
    pub presented: bool,
}

/// winit 无关的窗口泵核心：会话 + 合成器 + 帧代次追踪 + 输入桥 + 调度状态。
///
/// `S: PumpSession`：主链 `NativeSession`。
pub struct WindowPump<S: PumpSession> {
    session: S,
    composer: ConsoleFrameComposer,
    tracker: GenerationTracker,
    bridge: InputBridge,
    opts: PumpOptions,
    cfg: WindowConfig,
    started: bool,
    pump_calls: u32,
    frames: u32,
    events: usize,
    last_presented_gen: Option<u64>,
    last_hash: Option<u64>,
    last_dirty: usize,
    last_text_runs: usize,
    captured: bool,
    last_capture: Option<CapturedImage>,
    capture_status: CaptureStatus,
    /// 最近一拍的会话读数（`window_closed` 收尾与 `blit` 报告用）。
    executed_total: u64,
    console_seq: u64,
    terminal: Option<Terminal>,
    wake: Wake,
    finished: Option<FinishedReport>,
    probe_enabled: bool,
    /// 窗口主链已消费的关键宿主事件（诊断/测试可见，不丢 ScriptFinished/InputRequested）。
    host_events: Vec<SessionEvent>,
    /// 上一拍渲染回执报告了缺图（或显式存储失效）：即使代次未变也要再走一次
    /// `present_now` 重传整幅 gfx 像素并补帧，完成后清零。
    needs_gfx_repair: bool,
}

impl<S: PumpSession> WindowPump<S> {
    pub fn new(
        session: S,
        mut composer: ConsoleFrameComposer,
        opts: PumpOptions,
        cfg: WindowConfig,
    ) -> Self {
        // 真实窗口/脚本泵的呈现器（WgpuPresenter 或测试桩）都经本泵 present 后回灌缺失回执；
        // 在这里打开 gfx 零字节驻留快路径，未接线回执的裸 composer 仍保持默认 fail-open。
        composer.set_gfx_residency_enabled(true);
        WindowPump {
            session,
            composer,
            probe_enabled: crate::runtime_config::get().probe_enabled,
            tracker: GenerationTracker::new(),
            bridge: InputBridge::new(),
            opts,
            cfg,
            started: false,
            pump_calls: 0,
            frames: 0,
            events: 0,
            last_presented_gen: None,
            last_hash: None,
            last_dirty: 0,
            last_text_runs: 0,
            captured: false,
            last_capture: None,
            capture_status: CaptureStatus::NotRequested,
            needs_gfx_repair: false,
            executed_total: 0,
            console_seq: 0,
            terminal: None,
            wake: Wake::Input,
            finished: None,
            host_events: Vec::new(),
        }
    }

    /// 会话时钟：`now_start_ms + elapsed`（单调毫秒；窗口循环传 `Instant::elapsed`）。
    pub fn now_ms(&self, elapsed: Duration) -> u64 {
        self.opts
            .now_start_ms
            .saturating_add(elapsed.as_millis().min(u64::MAX as u128) as u64)
    }

    /// 合成并按 tracker 裁决呈现（需要时），返回是否真的呈现了。
    fn present_now<P: Presenter + ?Sized>(
        &mut self,
        capture: bool,
        presenter: &mut P,
    ) -> Result<bool, WindowError> {
        let generation = self.session.pump_generation();
        // 借用快照作用域：NativeSession 的 Cow::Borrowed 逐帧零 clone；合成结束后才允许
        // mutate session（mark_presented 等）。与 compose() 同时钟口径 snapshot.now_ms。
        let frame = {
            let snapshot = self.session.pump_snapshot_cow();
            // 窗口主链与离线泵同源：每帧前同步内核已发布的角色面板，右栏才会看到
            // PRINT_ABL/PALAM 更新；内容变化由合成器的脏跟踪纳入整屏重绘。
            let panels = self.session.pump_chara_panels();
            self.composer.set_chara_panels(panels);
            // 像素只认会话持有的一份仓库；没有像素源时走无 blob 合成。
            let now_ms = snapshot.now_ms;
            match self.session.pump_gfx_source() {
                Some(src) => self
                    .composer
                    .compose_with_blobs(snapshot.as_ref(), now_ms, src),
                None => match self.session.pump_gfx_store() {
                    Some(store) => {
                        self.composer
                            .compose_with_blobs(snapshot.as_ref(), now_ms, store)
                    }
                    None => self.composer.compose(snapshot.as_ref()),
                },
            }
        };
        if capture {
            self.tracker.request_present();
        }
        if !self.tracker.plan(&frame).is_present() {
            self.last_presented_gen = Some(generation);
            return Ok(false);
        }
        let out = presenter
            .present(&frame, capture)
            .map_err(|e| WindowError::Present(e.to_string()))?;
        // canvas 报缺图（LRU 淘汰/存储清空）→ 合成器忘掉该纹理驻留，下一帧整幅重传。
        let missing = presenter.take_missing_texture_ids();
        if !missing.is_empty() {
            self.composer.note_missing_textures(&missing);
            self.needs_gfx_repair = true;
            // 同代次内容未变时 tracker 默认跳过；缺图是必须自愈的显存状态变化，
            // 强制下一拍再 present 一次（届时帧字节已带整幅像素）。
            self.tracker.request_present();
        }
        self.frames = self.frames.saturating_add(1);
        self.last_presented_gen = Some(generation);
        self.last_hash = Some(frame.content_hash());
        self.last_dirty = frame.dirty.len();
        self.last_text_runs = frame.text_runs;
        if capture {
            if let Some(img) = out.capture {
                if let Some(shot) = &self.cfg.shot {
                    crate::pngio::write_png(shot, img.width, img.height, &img.rgba)
                        .map_err(WindowError::Png)?;
                }
                self.captured = true;
                self.last_capture = Some(img);
                self.capture_status = CaptureStatus::Captured;
            } else {
                self.capture_status = CaptureStatus::Unavailable;
            }
        }
        self.session.pump_mark_presented(generation);
        Ok(true)
    }

    /// 设备重建 / 显存 ImageStore 被清空时的统一失效入口：清渲染侧独立纹理与提交缓存，
    /// 并调用 [`ConsoleFrameComposer::invalidate_gfx_textures`] 丢弃 gfx 上传记忆，
    /// 强制下一次 `present` 不被跳过。之后首帧引用 gfx 时直接整幅上传，无触摸空窗。
    pub fn invalidate_gfx_storage<P: Presenter + ?Sized>(&mut self, presenter: &mut P) {
        presenter.clear_image_store();
        self.composer.invalidate_gfx_textures();
        self.tracker.request_present();
        self.needs_gfx_repair = true;
    }

    fn entry(&self) -> String {
        self.opts
            .entry
            .clone()
            .or_else(|| self.session.pump_entry_name())
            .unwrap_or_default()
    }

    /// 收尾：按需补抓终帧，记下 [`FinishedReport`]。
    fn finish<P: Presenter + ?Sized>(
        &mut self,
        terminal: &'static str,
        return_int: Option<i64>,
        presenter: &mut P,
    ) -> Result<FinishedReport, WindowError> {
        let want_capture = self.opts.capture_final && self.cfg.shot.is_some() && !self.captured;
        if want_capture {
            self.present_now(true, presenter)?;
        }
        let report = FinishedReport {
            terminal,
            return_int,
            executed_total: self.executed_total,
            console_seq: self.console_seq,
        };
        self.finished = Some(report);
        Ok(report)
    }

    /// 一拍：排空输入 → 泵一步（首拍 `pump_begin`，之后 `pump_step`）→ 代次变化才呈现 →
    /// 判定收尾/调度。`now_ms` 是会话单调时钟（实时窗口 = `now_ms(elapsed)`；测试可注入）。
    pub fn beat<P: Presenter + ?Sized>(
        &mut self,
        now_ms: u64,
        presenter: &mut P,
    ) -> Result<Beat, WindowError> {
        if let Some(f) = &self.finished {
            return Ok(Beat {
                terminal: self.terminal,
                wake: Wake::Input,
                finished: Some(*f),
                presented: false,
            });
        }
        // 每拍消费宿主事件：高频重绘事件不驻留，终态/输入/定时/日志边沿保留供观测。
        self.host_events.extend(
            self.session
                .pump_drain_events()
                .into_iter()
                .filter(|event| {
                    matches!(
                        event,
                        SessionEvent::ScriptFinished { .. }
                            | SessionEvent::InputRequested { .. }
                            | SessionEvent::AwaitingTime { .. }
                            | SessionEvent::Log { .. }
                    )
                }),
        );
        // 先把已入队的归一输入排空提交（行编辑派 → submit_input；Click/WaitKey → 直喂
        // WaitMachine 并可能当场续跑），再推进一拍。
        let _ = self.session.pump_flush_inputs_at(now_ms);
        let budget = self.opts.budget_per_step.max(1);
        let step = if !self.started {
            let entry = match &self.opts.entry {
                Some(e) => e.clone(),
                None => self
                    .session
                    .pump_entry_name()
                    .ok_or_else(|| WindowError::Pump("no loaded program / no entry".to_string()))?,
            };
            self.started = true;
            self.session.pump_begin(&entry, budget, now_ms)
        } else {
            self.session.pump_step(budget, now_ms)
        };
        let step = step.map_err(|e| WindowError::Pump(e.to_string()))?;
        self.pump_calls = self.pump_calls.saturating_add(1);
        self.events = self.events.saturating_add(step.events_delta);
        self.executed_total = step.executed_total;
        self.console_seq = step.console_seq;
        let terminal = step.terminal;

        // 代次变化才合成；plan 裁决是否呈现（与离屏泵同语义）。
        let generation = self.session.pump_generation();
        let mut presented = false;
        if self.last_presented_gen != Some(generation) || self.needs_gfx_repair {
            self.needs_gfx_repair = false;
            let capture_now =
                self.opts.capture_final && self.cfg.shot.is_some() && terminal.is_some();
            presented = self.present_now(capture_now, presenter)?;
        }

        let mut finished = None;
        if terminal.is_none() {
            if self.opts.max_frames > 0 && self.frames >= self.opts.max_frames {
                finished = Some(self.finish("max_frames", None, presenter)?);
            } else if self.opts.max_steps > 0 && self.pump_calls >= self.opts.max_steps {
                finished = Some(self.finish("max_steps", None, presenter)?);
            }
        } else if let Some(t) = terminal {
            if !continues_live(self.cfg.live, Some(t)) {
                finished = Some(self.finish(t.tag(), t.return_int(), presenter)?);
            }
        }
        let wake = if finished.is_some() {
            Wake::Input
        } else {
            self.session.pump_wake()
        };
        self.terminal = terminal;
        self.wake = wake;
        Ok(Beat {
            terminal,
            wake,
            finished,
            presented,
        })
    }

    /// 推一个 winit 窗口事件进输入桥（→ 归一事件入会话队列并立即 flush 一次）；返回是否被接受。
    ///
    /// 接受的事件会立刻进入会话输入队列（`InputBridge::push_window_event` 已调 flush），
    /// 窗口循环随后补发重绘让 `beat` 推进。
    ///
    /// F12 是全局回标题快捷键：在进游戏输入桥之前拦截并经 [`WindowPump::goto_title`] 触发
    /// （hooks 清场闭环），命中即消费、不泄漏成游戏按键；`Ok(false)`（会话未接回标题）
    /// 同样消费，避免 F12 误入输入队列。当拍错误（如未打开）走探针记录、不 panic；
    /// 后续 beat 的执行态错误由 `beat`/窗口 tick 既有路径处理。
    pub fn push_window_event(&mut self, event: &WindowEvent) -> bool {
        if let WindowEvent::KeyboardInput {
            event: key,
            is_synthetic,
            ..
        } = event
        {
            if !*is_synthetic && is_goto_title_hotkey(key.physical_key, key.state, key.repeat) {
                if let Err(e) = self.goto_title() {
                    probe_line(
                        self.probe_enabled,
                        &format!("window: goto_title hotkey failed: {e}"),
                    );
                }
                return true;
            }
        }
        self.bridge
            .push_window_event(&mut self.session, event)
            .is_some()
    }

    /// 直接把一个归一输入事件入队（脚本注入/测试用；不经过 winit）。
    pub fn push_input(&mut self, event: rusera_vm_input::InputEvent) {
        self.session.pump_enqueue_input(event);
    }

    /// 画布尺寸变化（窗口 `Resized`）：同步给合成器与会话（滚动视口 / hover 命中几何；
    /// 渲染 surface 由调用方另调）。
    pub fn resize_canvas(&mut self, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        self.composer.set_canvas_size(w, h);
        self.session.pump_set_canvas_size(w, h);
    }

    /// 经 [`PumpSession::pump_goto_title`] 触发回标题（CLI 脚本 / 窗口菜单共用主链入口）。
    ///
    /// `Ok(true)` = 会话已执行回标题；`Ok(false)` = 会话未接回标题。
    /// 窗口循环/脚本可据此记日志，不视为错误。
    pub fn goto_title(&mut self) -> Result<bool, SessionError> {
        self.session.pump_goto_title()
    }

    /// 下一拍调度（窗口循环设 `ControlFlow`）。
    pub fn schedule(&self) -> Wake {
        if self.finished.is_some() {
            Wake::Input
        } else {
            self.wake
        }
    }

    /// 按收尾读数拼 `PumpReport`（`finished` 为 `Some` 时有效）。
    pub fn report(&self, elapsed_ms: u128, presenter_name: &str) -> Option<PumpReport> {
        let f = self.finished.as_ref()?;
        Some(self.make_report(f.terminal, f.return_int, elapsed_ms, presenter_name))
    }

    /// 用户关窗/提前退出时的报告（`terminal = "window_closed"`，不抓图）。
    pub fn closed_report(&self, elapsed_ms: u128, presenter_name: &str) -> PumpReport {
        self.make_report("window_closed", None, elapsed_ms, presenter_name)
    }

    /// 当前终止态标签（脚本/诊断日志用；`None` → `"running"`）。
    pub fn terminal_tag(&self) -> &'static str {
        self.terminal.map(|t| t.tag()).unwrap_or("running")
    }

    /// 未收尾时的当前读数（脚本耗尽 / 诊断用；`terminal` 由调用方给标签）。
    pub fn snapshot_report(
        &self,
        terminal: &'static str,
        elapsed_ms: u128,
        presenter_name: &str,
    ) -> PumpReport {
        self.make_report(terminal, None, elapsed_ms, presenter_name)
    }

    fn make_report(
        &self,
        terminal: &'static str,
        return_int: Option<i64>,
        elapsed_ms: u128,
        presenter_name: &str,
    ) -> PumpReport {
        PumpReport {
            entry: self.entry(),
            terminal,
            return_int,
            pump_calls: self.pump_calls,
            frames_presented: self.frames,
            generation: self.session.pump_generation(),
            executed_total: self.executed_total,
            console_seq: self.console_seq,
            events: self.events,
            last_frame_hash: self.last_hash,
            last_dirty: self.last_dirty,
            last_text_runs: self.last_text_runs,
            capture: self.last_capture.clone(),
            capture_status: self.capture_status,
            presenter: presenter_name.to_string(),
            elapsed_ms,
            turns_requested: 1,
            turns_executed: 1,
        }
    }

    // ---- 读数（测试 / 日志用）----

    pub fn session(&self) -> &S {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut S {
        &mut self.session
    }

    pub fn composer(&self) -> &ConsoleFrameComposer {
        &self.composer
    }

    pub fn composer_mut(&mut self) -> &mut ConsoleFrameComposer {
        &mut self.composer
    }

    /// 会话持有的图形 blob 仓库（只读；单源，窗口不留副本）。
    pub fn gfx_blobs(&self) -> Option<&GfxBlobStore> {
        self.session.pump_gfx_store()
    }

    /// 会话持有的图形 blob 仓库（可写；写入即主链可见，不再被第二个 store 遮蔽）。
    pub fn gfx_blobs_mut(&mut self) -> Option<&mut GfxBlobStore> {
        self.session.pump_gfx_store_mut()
    }

    pub fn terminal(&self) -> Option<Terminal> {
        self.terminal
    }

    pub fn finished(&self) -> Option<&FinishedReport> {
        self.finished.as_ref()
    }

    pub fn frames(&self) -> u32 {
        self.frames
    }

    pub fn pump_calls(&self) -> u32 {
        self.pump_calls
    }

    pub fn events(&self) -> usize {
        self.events
    }

    pub fn captured(&self) -> bool {
        self.captured
    }

    /// 已被窗口主链取走的关键宿主事件。
    pub fn host_events(&self) -> &[SessionEvent] {
        &self.host_events
    }

    pub fn last_hash(&self) -> Option<u64> {
        self.last_hash
    }

    pub fn last_dirty(&self) -> usize {
        self.last_dirty
    }

    pub fn last_text_runs(&self) -> usize {
        self.last_text_runs
    }

    pub fn last_presented_generation(&self) -> Option<u64> {
        self.last_presented_gen
    }

    /// 当前等待态（显示模型口径；`AwaitingInput` / `AwaitingTime{until_ms}` 可观测）。
    pub fn wait_state(&self) -> WaitState {
        self.session.pump_snapshot_cow().console.wait_state
    }
}

struct App<S: PumpSession> {
    pump: WindowPump<S>,
    fonts: Vec<(String, Vec<u8>)>,
    presenter: Option<WgpuPresenter>,
    window: Option<Arc<Window>>,
    report: Option<PumpReport>,
    error: Option<String>,
    started_at: Instant,
    /// 按需抓帧目录（env `RUSERA_SHOT_DIR`）：检测到 `req-<n>.txt` 就回读场景帧写
    /// `cap-<n>.png`。与离屏 `--shot` 同一条回读路径，不经过桌面屏幕合成。
    shot_dir: Option<PathBuf>,
    probe_enabled: bool,
    cap_seq: u32,
}

impl<S: PumpSession> App<S> {
    fn fail(&mut self, el: &ActiveEventLoop, msg: String) {
        self.error = Some(msg);
        el.exit();
    }

    fn presenter_name(&self) -> String {
        self.presenter
            .as_ref()
            .map(|p| p.name().to_string())
            .unwrap_or_else(|| "wgpu-window".into())
    }

    fn elapsed(&self) -> Duration {
        self.started_at.elapsed()
    }

    /// 轮询按需抓帧请求：`req-<n>.txt` 出现即回读当前场景帧写 `cap-<n>.png`，
    /// 取帧走 presenter 持久场景源纹理（与离屏 `--shot` 同路径），不读桌面合成像素。
    fn poll_capture(&mut self) {
        let Some(dir) = self.shot_dir.as_ref() else {
            return;
        };
        let Some(presenter) = self.presenter.as_mut() else {
            return;
        };
        loop {
            let req = dir.join(format!("req-{}.txt", self.cap_seq));
            match req.try_exists() {
                Ok(false) => break,
                Ok(true) => {}
                Err(e) => {
                    probe_line(
                        self.probe_enabled,
                        &format!("capture request stat failed {}: {e}", req.display()),
                    );
                    break;
                }
            }
            match presenter.capture_now() {
                Some(img) => {
                    let out = dir.join(format!("cap-{}.png", self.cap_seq));
                    match crate::pngio::write_png(&out, img.width, img.height, &img.rgba) {
                        Ok(()) => probe_line(
                            self.probe_enabled,
                            &format!(
                                "capture cap-{} ({}x{})",
                                self.cap_seq, img.width, img.height
                            ),
                        ),
                        Err(e) => {
                            probe_line(self.probe_enabled, &format!("capture write failed: {e}"))
                        }
                    }
                    if let Err(e) = remove_capture_request(&req) {
                        probe_line(self.probe_enabled, &e.to_string());
                    }
                    self.cap_seq += 1;
                }
                None => {
                    probe_line(
                        self.probe_enabled,
                        "capture unavailable: scene source not ready",
                    );
                    break;
                }
            }
        }
    }

    /// 按 pump 的调度设 `ControlFlow`；`Now` / 到点的 `At` 补发一次重绘。
    fn schedule(&mut self, el: &ActiveEventLoop) {
        if self.report.is_some() || self.error.is_some() {
            return;
        }
        match self.pump.schedule() {
            Wake::Now => {
                el.set_control_flow(ControlFlow::Wait);
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            Wake::Input => {
                el.set_control_flow(ControlFlow::Wait);
            }
            Wake::At(until) => {
                let now = self.pump.now_ms(self.elapsed());
                if now >= until {
                    el.set_control_flow(ControlFlow::Wait);
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                } else {
                    let wait = Duration::from_millis(until.saturating_sub(now));
                    el.set_control_flow(schedule_control_flow(self.started_at, wait));
                }
            }
        }
        // 按需抓帧目录开启时保持 30ms 轮询：即便会话在等输入，也要及时看到 `req-<n>.txt`。
        if self.shot_dir.is_some() {
            el.set_control_flow(schedule_control_flow(
                self.started_at,
                CAPTURE_POLL_INTERVAL,
            ));
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    fn tick(&mut self, el: &ActiveEventLoop) {
        if self.report.is_some() || self.error.is_some() {
            return;
        }
        let now_ms = self.pump.now_ms(self.elapsed());
        let beat = {
            let Some(presenter) = self.presenter.as_mut() else {
                self.fail(el, "present: presenter not initialised".into());
                return;
            };
            self.pump.beat(now_ms, presenter)
        };
        match beat {
            Ok(beat) => {
                if self.probe_enabled {
                    probe_line(
                        true,
                        &format!(
                            "beat terminal={} wake={:?} presented={}",
                            self.pump.terminal_tag(),
                            beat.wake,
                            beat.presented
                        ),
                    );
                }
                if beat.finished.is_some() {
                    let elapsed_ms = self.elapsed().as_millis();
                    let name = self.presenter_name();
                    self.report = Some(
                        self.pump
                            .report(elapsed_ms, &name)
                            .unwrap_or_else(|| self.pump.closed_report(elapsed_ms, &name)),
                    );
                    el.exit();
                    return;
                }
                self.poll_capture();
                self.schedule(el);
            }
            Err(e) => self.fail(el, e.to_string()),
        }
    }
}

/// 抓帧请求是一次性哨兵；删除失败不能静默，否则同一请求会被反复消费/覆盖输出。
fn remove_capture_request(req: &std::path::Path) -> Result<(), WindowError> {
    std::fs::remove_file(req).map_err(|e| WindowError::CaptureCleanup {
        path: req.to_path_buf(),
        reason: e.to_string(),
    })
}

impl<S: PumpSession> ApplicationHandler<()> for App<S> {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let (w, h) = (self.pump.cfg.width.max(1), self.pump.cfg.height.max(1));
        let attrs = Window::default_attributes()
            .with_title(self.pump.cfg.title.clone())
            .with_inner_size(PhysicalSize::new(w, h));
        let window = match el.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                self.fail(el, format!("create_window failed: {e}"));
                return;
            }
        };
        // winit 0.30 在 Windows 上建窗时默认关 IME（`platform_impl/windows/window.rs:1161`
        // `ImeContext::set_ime_allowed(window, false)`）：不打开就没有日文 IME 的
        // `Ime::Commit`，文本输入会断。建窗后立即放行 IME。
        window.set_ime_allowed(true);
        // 高 DPI 下窗口物理尺寸可能与请求不同：以实际内尺寸为准。
        let size = window.inner_size();
        let (pw, ph) = (size.width.max(1), size.height.max(1));
        let fonts = std::mem::take(&mut self.fonts);
        let presenter = match WgpuPresenter::from_window(window.clone(), pw, ph, fonts) {
            Ok(p) => p,
            Err(e) => {
                self.fail(el, format!("presenter: {e}"));
                return;
            }
        };
        self.pump.resize_canvas(pw, ph);
        self.presenter = Some(presenter);
        self.window = Some(window);
        if self.probe_enabled {
            probe_line(
                true,
                &format!(
                    "window opened title={:?} size={pw}x{ph}",
                    self.pump.cfg.title
                ),
            );
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                probe_line(self.probe_enabled, "window close requested");
                if self.report.is_none() && self.error.is_none() {
                    // 关闭窗口不做终帧抓图。
                    let name = self.presenter_name();
                    self.report = Some(self.pump.closed_report(self.elapsed().as_millis(), &name));
                }
                el.exit();
            }
            WindowEvent::Resized(size) => {
                let (pw, ph) = (size.width.max(1), size.height.max(1));
                if let Some(p) = self.presenter.as_mut() {
                    p.resize_surface(pw, ph);
                }
                self.pump.resize_canvas(pw, ph);
                if self.report.is_none() && self.error.is_none() {
                    let _ = self.pump.push_window_event(&WindowEvent::Resized(size));
                }
            }
            WindowEvent::RedrawRequested => self.tick(el),
            other => {
                if self.report.is_some() || self.error.is_some() {
                    return;
                }
                let accepted = self.pump.push_window_event(&other);
                if accepted {
                    probe_line(self.probe_enabled, &format!("event accepted: {other:?}"));
                    // 输入已入队（并被 flush 一次）：立刻重绘让 `beat` 推进。
                    el.set_control_flow(ControlFlow::Wait);
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.poll_capture();
        self.schedule(el);
    }
}

/// 打一条探针行；开关来自启动期配置，调用方在热路径先判再格式化。
fn probe_line(enabled: bool, line: &str) {
    if enabled {
        println!("[desk-probe] {line}");
    }
}

/// 起一个窗口泵：返回 `(PumpReport, S)`（错误时返回带上下文的错误串）。
/// 主链传 `NativeSession`（`PumpSession` 唯一生产实现）。
pub fn run_window<S: PumpSession>(
    session: S,
    composer: ConsoleFrameComposer,
    opts: PumpOptions,
    cfg: WindowConfig,
    fonts: Vec<(String, Vec<u8>)>,
) -> Result<(PumpReport, S), WindowError> {
    let event_loop = EventLoop::<()>::with_user_event()
        .build()
        .map_err(|e| WindowError::EventLoop(e.to_string()))?;
    let started_at = Instant::now();
    let runtime_config = crate::runtime_config::get();
    let pump = WindowPump::new(session, composer, opts, cfg);
    let mut app = App {
        pump,
        fonts,
        presenter: None,
        window: None,
        report: None,
        error: None,
        started_at,
        shot_dir: runtime_config.shot_dir.clone(),
        probe_enabled: runtime_config.probe_enabled,
        cap_seq: 0,
    };
    event_loop
        .run_app(&mut app)
        .map_err(|e| WindowError::Application(e.to_string()))?;
    if let Some(e) = app.error {
        return Err(WindowError::App(e));
    }
    let report = app.report.ok_or(WindowError::MissingReport)?;
    Ok((report, app.pump.session))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_continues_on_wait_phases_only() {
        assert!(continues_live(true, Some(Terminal::AwaitingInput)));
        assert!(continues_live(true, Some(Terminal::AwaitingTime)));
        assert!(!continues_live(false, Some(Terminal::AwaitingInput)));
        assert!(!continues_live(false, Some(Terminal::AwaitingTime)));
        assert!(!continues_live(
            true,
            Some(Terminal::Returned { int: Some(7) })
        ));
        assert!(!continues_live(true, Some(Terminal::Aborted)));
        assert!(!continues_live(true, None));
    }

    // ---- GfxBlobStore 接 WindowPump（headless）----

    use rusera_present::{
        gfx_format, BlobId, ComposedFrame, ConsoleView, DisplaySnapshot, GfxBufferRef,
        PresentError, PresentOutcome, PresentStats, TextLine,
    };

    use crate::pipeline::PumpStep;
    use crate::session::SessionError;

    /// 固定快照的假会话：`pump_step` 不推进内容，只由测试手动换代次/快照。
    struct FakeSession {
        generation: u64,
        snapshot: DisplaySnapshot,
        panels: Vec<rusera_present::CharaPanelData>,
        gfx: GfxBlobStore,
        pending_events: Vec<SessionEvent>,
    }

    impl PumpSession for FakeSession {
        fn pump_entry_name(&self) -> Option<String> {
            Some("SYSTEM_TITLE".to_string())
        }

        fn pump_begin(
            &mut self,
            _entry: &str,
            _budget: u64,
            _now_ms: u64,
        ) -> Result<PumpStep, SessionError> {
            Ok(PumpStep {
                terminal: Some(Terminal::AwaitingInput),
                console_seq: 0,
                executed_total: 0,
                events_delta: 0,
            })
        }

        fn pump_step(&mut self, _budget: u64, _now_ms: u64) -> Result<PumpStep, SessionError> {
            Ok(PumpStep {
                terminal: Some(Terminal::AwaitingInput),
                console_seq: 0,
                executed_total: 0,
                events_delta: 0,
            })
        }

        fn pump_generation(&self) -> u64 {
            self.generation
        }

        fn pump_snapshot(&self) -> DisplaySnapshot {
            self.snapshot.clone()
        }

        fn pump_mark_presented(&mut self, _generation: u64) {}

        fn pump_chara_panels(&self) -> Vec<rusera_present::CharaPanelData> {
            self.panels.clone()
        }

        fn pump_console_seq(&self) -> u64 {
            0
        }

        fn pump_gfx_source(&self) -> Option<&dyn rusera_present::GfxBlobSource> {
            Some(&self.gfx)
        }

        fn pump_gfx_store(&self) -> Option<&GfxBlobStore> {
            Some(&self.gfx)
        }

        fn pump_gfx_store_mut(&mut self) -> Option<&mut GfxBlobStore> {
            Some(&mut self.gfx)
        }

        fn pump_drain_events(&mut self) -> Vec<SessionEvent> {
            std::mem::take(&mut self.pending_events)
        }
    }

    /// CPU 记录型 presenter：保存最后一帧 ComposedFrame（含 FrameIR 字节）供断言。
    #[derive(Default)]
    struct CapturingPresenter {
        last: Option<ComposedFrame>,
        capture: Option<CapturedImage>,
        /// 测试注入的「canvas 报告缺图」回执队列；由 trait take 取走。
        missing_feedback: Vec<u64>,
    }

    impl Presenter for CapturingPresenter {
        fn name(&self) -> &str {
            "capture-cpu"
        }

        fn present(
            &mut self,
            frame: &ComposedFrame,
            capture: bool,
        ) -> Result<PresentOutcome, PresentError> {
            self.last = Some(frame.clone());
            Ok(PresentOutcome {
                stats: PresentStats {
                    generation: frame.generation,
                    text_runs: frame.text_runs as u32,
                    lines: frame.lines.len() as u32,
                    dirty: frame.dirty.len() as u32,
                    ..Default::default()
                },
                capture: if capture { self.capture.clone() } else { None },
            })
        }

        fn take_missing_texture_ids(&mut self) -> Vec<u64> {
            std::mem::take(&mut self.missing_feedback)
        }

        fn clear_image_store(&mut self) {
            self.last = None;
            self.capture = None;
            self.missing_feedback.clear();
        }
    }

    fn gfx_pump(snapshot: DisplaySnapshot) -> (WindowPump<FakeSession>, CapturingPresenter) {
        let opts = PumpOptions {
            entry: None,
            budget_per_step: 1_000_000,
            max_frames: 0,
            max_steps: 100,
            capture_final: false,
            now_start_ms: 0,
        };
        let cfg = WindowConfig {
            title: "gfx-pump-test".to_string(),
            width: 320,
            height: 240,
            shot: None,
            live: true,
        };
        let pump = WindowPump::new(
            FakeSession {
                generation: snapshot.generation,
                snapshot,
                panels: Vec::new(),
                gfx: GfxBlobStore::default(),
                pending_events: Vec::new(),
            },
            ConsoleFrameComposer::new(rusera_present::ComposerConfig::new(320, 240)),
            opts,
            cfg,
        );
        (pump, CapturingPresenter::default())
    }

    #[test]
    fn present_now_composes_with_blob_store_and_keeps_empty_store_byte_identical() {
        let blob: BlobId = 5;
        let buf = GfxBufferRef {
            id: 9,
            w: 2,
            h: 2,
            fmt: gfx_format::RGBA8,
            blob: Some(blob),
            generation: 1,
            x: 10,
            y: 20,
            z: 0,
            visible: true,
            alpha: 255,
            ..GfxBufferRef::default()
        };
        let snapshot = DisplaySnapshot {
            generation: 1,
            console: ConsoleView {
                lines: vec![TextLine::from_str("hello")],
                ..ConsoleView::default()
            },
            gfx: vec![buf],
            ..DisplaySnapshot::default()
        };
        let mut fresh_composer =
            ConsoleFrameComposer::new(rusera_present::ComposerConfig::new(320, 240));
        let baseline = fresh_composer.compose(&snapshot);

        let (mut wp, mut presenter) = gfx_pump(snapshot.clone());

        // 1) blob 表为空：present_now 走 compose_with_blobs 但帧字节与 compose() 逐字节一致，
        //    没有 gfx upload/quad，文本照常。
        let b0 = wp.beat(0, &mut presenter).expect("beat 0");
        assert!(b0.presented);
        let f0 = presenter.last.take().expect("captured frame 0");
        assert_eq!(
            f0.bytes, baseline.bytes,
            "空 blob 表时 WindowPump 帧字节必须与 compose() 相同"
        );
        let d0 = frame_ir::Frame::decode(&f0.bytes).expect("decode frame 0");
        assert_eq!((d0.upload_count(), d0.quad_count()), (0, 0));
        assert!(f0.text_runs > 0, "控制台文本仍应合成");

        // 2) 登记 blob + 换代次：FrameIR 出现 upload + quad（id = 缓冲 id 9）。
        //    缓冲 generation 必须随像素换代递增（GfxDrawKey 不含 blob 内容，内容变化
        //    由 generation 体现 → 才会计脏区/触发 present）。
        let px: Vec<u8> = (1u8..=16).collect();
        wp.gfx_blobs_mut()
            .expect("session owns gfx store")
            .insert(blob, px.clone());
        wp.session_mut().generation = 2;
        wp.session_mut().snapshot.generation = 2;
        wp.session_mut().snapshot.gfx[0].generation = 2;
        let b1 = wp.beat(200, &mut presenter).expect("beat 200");
        assert!(b1.presented);
        let f1 = presenter.last.take().expect("captured frame 1");
        let d1 = frame_ir::Frame::decode(&f1.bytes).expect("decode frame 1");
        assert_eq!(d1.upload_count(), 1, "有 blob 应有 1 个纹理上传");
        assert_eq!(d1.quad_count(), 1, "有 blob 应有 1 个 quad");
        let u = d1.upload(0);
        assert_eq!((u.id, u.w, u.h), (9, 2, 2));
        assert_eq!(u.format, frame_ir::AtlasFormat::Rgba8);
        assert_eq!(d1.upload_pixels(&u), &px[..]);
        let q = d1.quad(0);
        assert_eq!((q.id, q.dx, q.dy, q.dw, q.dh), (9, 10.0, 20.0, 2.0, 2.0));

        // 3) 清空 blob 表 + 再换代次：quad 消失（回到无图形态）。
        wp.gfx_blobs_mut().expect("session owns gfx store").clear();
        wp.session_mut().generation = 3;
        wp.session_mut().snapshot.generation = 3;
        wp.session_mut().snapshot.gfx[0].generation = 3;
        let b2 = wp.beat(300, &mut presenter).expect("beat 300");
        assert!(b2.presented);
        let f2 = presenter.last.take().expect("captured frame 2");
        let d2 = frame_ir::Frame::decode(&f2.bytes).expect("decode frame 2");
        assert_eq!(d2.quad_count(), 0, "blob 清空后不应再画 quad");
    }

    /// desktop 级驻留闭环：WindowPump 默认打开 gfx 驻留快路径；同 id/代次/尺寸/格式的
    /// 热帧只发零字节 touch；模拟 canvas LRU 淘汰回执后，泵在同一次 present 后回灌
    /// `note_missing_textures`，下一帧整幅重传 heal；显式存储失效入口同样强制全量重传。
    #[test]
    fn gfx_residency_hot_frames_are_touch_only_and_lru_miss_heals_by_reupload() {
        let blob: BlobId = 5;
        let buf = GfxBufferRef {
            id: 9,
            w: 2,
            h: 2,
            fmt: gfx_format::RGBA8,
            blob: Some(blob),
            generation: 1,
            x: 10,
            y: 20,
            z: 0,
            visible: true,
            alpha: 255,
            ..GfxBufferRef::default()
        };
        let snapshot = DisplaySnapshot {
            generation: 1,
            console: ConsoleView {
                lines: vec![TextLine::from_str("gfx-0")],
                ..ConsoleView::default()
            },
            gfx: vec![buf],
            ..DisplaySnapshot::default()
        };
        let (mut wp, mut presenter) = gfx_pump(snapshot);
        assert!(
            wp.composer().gfx_residency_enabled(),
            "WindowPump::new must opt into gfx residency after feedback wiring"
        );
        let px: Vec<u8> = (1u8..=16).collect();
        wp.gfx_blobs_mut()
            .expect("session owns gfx store")
            .insert(blob, px.clone());

        // 1) 冷帧：整幅上传 + quad。
        let b1 = wp.beat(0, &mut presenter).expect("cold beat");
        assert!(b1.presented);
        let f1 = presenter.last.take().expect("cold frame");
        let d1 = frame_ir::Frame::decode(&f1.bytes).expect("decode cold");
        assert_eq!((d1.upload_count(), d1.quad_count()), (1, 1));
        assert_eq!(d1.upload(0).data_len, 16);
        assert_eq!(d1.upload_pixels(&d1.upload(0)), &px[..]);
        assert_eq!(wp.composer().resident_gfx_ids(), vec![9]);

        // 2) 热帧：改一行文字 + 代次强制重新合成/present，gfx stamp 不变 → 只发 touch。
        wp.session_mut().snapshot.console.lines = vec![TextLine::from_str("gfx-1")];
        wp.session_mut().generation = 2;
        wp.session_mut().snapshot.generation = 2;
        let b2 = wp.beat(100, &mut presenter).expect("hot beat");
        assert!(b2.presented);
        let f2 = presenter.last.take().expect("hot frame");
        let d2 = frame_ir::Frame::decode(&f2.bytes).expect("decode hot");
        assert_eq!(
            f2.uploads, 0,
            "resident gfx must not be re-uploaded on a hot frame"
        );
        assert_eq!(d2.upload_count(), 1);
        assert_eq!(
            d2.upload(0).data_len,
            0,
            "hot frame carries zero-byte touch only"
        );
        assert_ne!(d2.upload(0).flags & frame_ir::upload_flags::PERSISTENT, 0);
        assert_eq!(
            d2.quad_count(),
            1,
            "quad still draws against resident texture"
        );

        // 3) 模拟 canvas LRU 淘汰：本帧提交时 canvas 发现 touch 目标缺失并回执 id=9。
        //    宿主泵在 present 后立即回灌；本帧已是 touch-only（淘汰只能事后发现），
        //    但合成器记忆被清，下一帧必须整幅上传新像素。
        presenter.missing_feedback.push(9);
        wp.session_mut().snapshot.console.lines = vec![TextLine::from_str("gfx-2")];
        wp.session_mut().generation = 3;
        wp.session_mut().snapshot.generation = 3;
        let b3 = wp.beat(200, &mut presenter).expect("miss beat");
        assert!(b3.presented);
        let f3 = presenter.last.take().expect("miss frame");
        let d3 = frame_ir::Frame::decode(&f3.bytes).expect("decode miss");
        assert_eq!(d3.upload(0).data_len, 0);
        assert!(
            wp.composer().resident_gfx_ids().is_empty(),
            "WindowPump must feed missing ids back into the composer"
        );

        let b4 = wp.beat(300, &mut presenter).expect("heal beat");
        assert!(b4.presented);
        let f4 = presenter.last.take().expect("heal frame");
        let d4 = frame_ir::Frame::decode(&f4.bytes).expect("decode heal");
        assert_eq!(f4.uploads, 1, "healed frame uploads full pixels again");
        assert_eq!(d4.upload(0).data_len, 16);
        assert_eq!(d4.upload_pixels(&d4.upload(0)), &px[..]);
        assert_eq!(wp.composer().resident_gfx_ids(), vec![9]);

        // 4) 显式设备/ImageStore 重置入口：清渲染侧 + 合成器记忆并强制 present → 立即全量。
        wp.invalidate_gfx_storage(&mut presenter);
        assert!(wp.composer().resident_gfx_ids().is_empty());
        assert!(
            presenter.last.is_none(),
            "presenter clear_image_store dropped cached frame"
        );
        wp.session_mut().snapshot.console.lines = vec![TextLine::from_str("gfx-3")];
        wp.session_mut().generation = 4;
        wp.session_mut().snapshot.generation = 4;
        let b5 = wp.beat(400, &mut presenter).expect("post-reset beat");
        assert!(b5.presented);
        let f5 = presenter.last.take().expect("post-reset frame");
        let d5 = frame_ir::Frame::decode(&f5.bytes).expect("decode post-reset");
        assert_eq!(
            f5.uploads, 1,
            "first frame after storage reset must upload full pixels"
        );
        assert_eq!(d5.upload(0).data_len, 16);
        assert_eq!(d5.upload_pixels(&d5.upload(0)), &px[..]);
    }

    // ---- L14-P3-6：键入即时投影 → 同拍重合成含草稿帧 ----

    /// 仅模拟 NativeSession 的输入投影侧：`pump_flush_inputs_at` 把入队文本追加到
    /// 当前输入草稿并同步换代；`pump_step` 本身不产生任何画面/代次变化。
    struct DraftSession {
        generation: u64,
        snapshot: DisplaySnapshot,
        pending: Vec<u16>,
        presented: Option<u64>,
    }

    impl PumpSession for DraftSession {
        fn pump_entry_name(&self) -> Option<String> {
            Some("SYSTEM_TITLE".to_string())
        }

        fn pump_begin(
            &mut self,
            _entry: &str,
            _budget: u64,
            _now_ms: u64,
        ) -> Result<PumpStep, SessionError> {
            Ok(PumpStep {
                terminal: Some(Terminal::AwaitingInput),
                console_seq: 0,
                executed_total: 0,
                events_delta: 0,
            })
        }

        fn pump_step(&mut self, _budget: u64, _now_ms: u64) -> Result<PumpStep, SessionError> {
            Ok(PumpStep {
                terminal: Some(Terminal::AwaitingInput),
                console_seq: 0,
                executed_total: 0,
                events_delta: 0,
            })
        }

        fn pump_generation(&self) -> u64 {
            self.generation
        }

        fn pump_snapshot(&self) -> DisplaySnapshot {
            self.snapshot.clone()
        }

        fn pump_mark_presented(&mut self, generation: u64) {
            self.presented = Some(generation);
        }

        fn pump_console_seq(&self) -> u64 {
            0
        }

        fn pump_enqueue_input(&mut self, event: rusera_vm_input::InputEvent) {
            if let rusera_vm_input::InputEvent::ImeCommit { text } = event {
                self.pending.extend(text);
            }
        }

        fn pump_flush_inputs_at(&mut self, _now_ms: u64) -> usize {
            if self.pending.is_empty() {
                return 0;
            }
            use rusera_present::{InputForm, InputKind, InputRequest};
            let add = String::from_utf16_lossy(&self.pending);
            self.pending.clear();
            let mut req = self
                .snapshot
                .console
                .input
                .clone()
                .unwrap_or_else(|| InputRequest {
                    kind: InputKind::Str,
                    form: InputForm::Value,
                    ..InputRequest::default()
                });
            req.default_str.push_str(&add);
            req.has_default = !req.default_str.is_empty();
            self.snapshot.console.input = Some(req);
            self.generation = self.generation.wrapping_add(1).max(1);
            self.snapshot.generation = self.generation;
            1
        }
    }

    #[test]
    fn desktop_input_draft_recomposes_immediately_without_waiting_for_a_tick() {
        use rusera_present::{InputForm, InputKind, InputRequest};

        let snapshot = DisplaySnapshot {
            generation: 1,
            console: ConsoleView {
                lines: vec![TextLine::from_str("prompt")],
                input: Some(InputRequest {
                    kind: InputKind::Str,
                    form: InputForm::Value,
                    ..InputRequest::default()
                }),
                ..ConsoleView::default()
            },
            ..DisplaySnapshot::default()
        };
        let opts = PumpOptions {
            entry: None,
            budget_per_step: 1,
            max_frames: 0,
            max_steps: 100,
            capture_final: false,
            now_start_ms: 0,
        };
        let cfg = WindowConfig {
            title: "draft-pump-test".to_string(),
            width: 320,
            height: 160,
            shot: None,
            live: true,
        };
        let mut wp = WindowPump::new(
            DraftSession {
                generation: 1,
                snapshot,
                pending: Vec::new(),
                presented: None,
            },
            ConsoleFrameComposer::new(rusera_present::ComposerConfig::new(320, 160)),
            opts,
            cfg,
        );
        let mut presenter = CapturingPresenter::default();
        let frame_texts = |f: &ComposedFrame| -> Vec<String> {
            // desktop 级同时走 ComposedFrame::frame() 零解析借用（L13-P4-7）。
            let view = f.frame();
            (0..view.text_run_count())
                .map(|i| view.text_string(view.text_run(i)).to_string())
                .collect()
        };

        // 首拍：只有 prompt + 空草稿光标 `_`。
        let b0 = wp.beat(0, &mut presenter).expect("initial beat");
        assert!(b0.presented);
        let f0 = presenter.last.take().expect("initial frame");
        assert!(frame_texts(&f0).iter().any(|t| t == "_"));

        // 键入 'a'：只入队；同一 now_ms 的下一拍在 beat 内先 flush 投影换代，再当拍重合成/呈现。
        wp.push_input(rusera_vm_input::InputEvent::ImeCommit {
            text: "a".encode_utf16().collect(),
        });
        let b1 = wp.beat(0, &mut presenter).expect("input beat");
        assert!(
            b1.presented,
            "draft change must present on the very next beat"
        );
        let f1 = presenter.last.take().expect("input frame");
        assert_eq!(f1.generation, 2);
        let texts1 = frame_texts(&f1);
        assert!(
            texts1.iter().any(|t| t == "a_"),
            "draft run missing: {texts1:?}"
        );
        assert_eq!(
            wp.session().presented,
            Some(2),
            "session marked presented in same beat"
        );

        // 再键入 'b'（UTF-16 多码点）同样同拍更新，无需等计时/闪烁 tick。
        wp.push_input(rusera_vm_input::InputEvent::ImeCommit {
            text: "b編".encode_utf16().collect(),
        });
        let b2 = wp.beat(0, &mut presenter).expect("second input beat");
        assert!(b2.presented);
        let f2 = presenter.last.take().expect("second input frame");
        assert_eq!(f2.generation, 3);
        let texts2 = frame_texts(&f2);
        assert!(
            texts2.iter().any(|t| t == "ab編_"),
            "updated draft missing: {texts2:?}"
        );
        assert!(!texts2.iter().any(|t| t == "a_"));

        // 无输入、无 tick 内容变化的一拍：不重复呈现（不会空转）。
        let b3 = wp.beat(0, &mut presenter).expect("idle beat");
        assert!(!b3.presented, "no input/tick change must not present again");
    }

    #[test]
    fn window_beat_consumes_and_retains_critical_host_events() {
        let snapshot = DisplaySnapshot {
            generation: 1,
            ..DisplaySnapshot::default()
        };
        let (mut wp, mut presenter) = gfx_pump(snapshot);
        wp.session_mut().pending_events.extend([
            SessionEvent::ConsoleUpdated { seq: 7 },
            SessionEvent::InputRequested {
                kind: crate::display::InputKind::Str,
            },
            SessionEvent::ScriptFinished {
                has_value: true,
                int: 40,
            },
        ]);
        wp.beat(0, &mut presenter).expect("beat");
        let events = wp.host_events();
        assert_eq!(
            events.len(),
            2,
            "console churn is consumed but not retained"
        );
        assert!(matches!(events[0], SessionEvent::InputRequested { .. }));
        assert!(matches!(
            events[1],
            SessionEvent::ScriptFinished {
                has_value: true,
                int: 40
            }
        ));
        assert!(
            wp.session().pending_events.is_empty(),
            "window drained session ring"
        );
    }

    #[test]
    fn report_capture_has_three_truthful_states() {
        let snapshot = DisplaySnapshot {
            generation: 1,
            ..DisplaySnapshot::default()
        };
        let (mut wp, mut presenter) = gfx_pump(snapshot.clone());
        assert_eq!(
            wp.closed_report(0, "cpu").capture_status,
            CaptureStatus::NotRequested
        );
        assert!(wp.closed_report(0, "cpu").capture.is_none());

        let tag = format!("rusera-capture-state-{}", std::process::id());
        let shot = std::env::temp_dir().join(format!("{tag}.png"));
        wp.opts.capture_final = true;
        wp.cfg.shot = Some(shot.clone());
        wp.cfg.live = false;
        let image = CapturedImage {
            width: 1,
            height: 1,
            rgba: vec![1, 2, 3, 255],
        };
        presenter.capture = Some(image.clone());
        wp.beat(0, &mut presenter).expect("beat captured");
        let report = wp.report(0, "cpu").expect("finished report");
        assert_eq!(report.capture_status, CaptureStatus::Captured);
        assert_eq!(report.capture, Some(image));
        let _ = std::fs::remove_file(&shot);

        let (mut wp, mut presenter) = gfx_pump(snapshot);
        wp.opts.capture_final = true;
        wp.cfg.shot = Some(shot.clone());
        wp.cfg.live = false;
        presenter.capture = None;
        wp.beat(0, &mut presenter).expect("beat unavailable");
        let report = wp.report(0, "cpu").expect("finished report");
        assert_eq!(report.capture_status, CaptureStatus::Unavailable);
        assert!(report.capture.is_none());
        assert_eq!(
            report.capture.filter(|c| c.width == 0 || c.height == 0),
            None
        );
        let _ = std::fs::remove_file(&shot);
    }

    #[test]
    fn window_pump_feeds_chara_panels_to_composer() {
        use rusera_present::{CharaPanelData, CharaPanelRow};
        let snapshot = DisplaySnapshot {
            generation: 1,
            console: ConsoleView {
                lines: vec![TextLine::from_str("main")],
                ..ConsoleView::default()
            },
            ..DisplaySnapshot::default()
        };
        let (mut wp, mut presenter) = gfx_pump(snapshot);
        wp.session_mut().panels = vec![CharaPanelData {
            target: 1,
            title: "体力".into(),
            rows: vec![CharaPanelRow {
                label: "HP".into(),
                value: "10".into(),
                bar: None,
            }],
            ..CharaPanelData::default()
        }];
        let beat = wp.beat(0, &mut presenter).expect("beat");
        assert!(beat.presented);
        assert_eq!(wp.composer().chara_panels().len(), 1);
        let frame = presenter.last.expect("frame");
        assert!(
            frame.text_runs > 3,
            "main + panel title/row runs must be composed"
        );
        let decoded = frame_ir::Frame::decode(&frame.bytes).expect("decode");
        let texts: Vec<&str> = (0..decoded.text_run_count())
            .map(|i| decoded.text_string(decoded.text_run(i)))
            .collect();
        assert!(texts.iter().any(|t| t.contains("体力")));
        assert!(texts.iter().any(|t| *t == "HP"));
    }

    /// 首拍仍 Running（预算刚耗尽）的脚本会话：先拍到 AwaitingInput，收下输入后返回。
    struct RunningThenInput {
        steps: u32,
        submitted: u32,
    }

    impl PumpSession for RunningThenInput {
        fn pump_entry_name(&self) -> Option<String> {
            Some("SYSTEM_TITLE".to_string())
        }
        fn pump_begin(
            &mut self,
            _entry: &str,
            _budget: u64,
            _now_ms: u64,
        ) -> Result<PumpStep, SessionError> {
            Ok(PumpStep {
                terminal: None,
                console_seq: 0,
                executed_total: 0,
                events_delta: 0,
            })
        }
        fn pump_step(&mut self, _budget: u64, _now_ms: u64) -> Result<PumpStep, SessionError> {
            self.steps += 1;
            let terminal = if self.submitted == 0 {
                Terminal::AwaitingInput
            } else {
                Terminal::Returned { int: Some(1) }
            };
            Ok(PumpStep {
                terminal: Some(terminal),
                console_seq: 0,
                executed_total: 0,
                events_delta: 0,
            })
        }
        fn pump_generation(&self) -> u64 {
            1
        }
        fn pump_snapshot(&self) -> DisplaySnapshot {
            DisplaySnapshot::default()
        }
        fn pump_mark_presented(&mut self, _generation: u64) {}
        fn pump_console_seq(&self) -> u64 {
            0
        }
        fn pump_submit_input(
            &mut self,
            _input: &rusera_vm_session::InputEvent,
        ) -> Result<bool, SessionError> {
            self.submitted += 1;
            Ok(true)
        }
    }

    #[test]
    fn first_turn_input_pumps_running_begin_to_awaiting_input_before_submit() {
        let mut session = RunningThenInput {
            steps: 0,
            submitted: 0,
        };
        let mut composer = ConsoleFrameComposer::new(rusera_present::ComposerConfig::new(320, 240));
        let mut presenter = CapturingPresenter::default();
        let opts = PumpOptions {
            entry: Some("SYSTEM_TITLE".to_string()),
            budget_per_step: 1,
            max_frames: 0,
            max_steps: 10,
            capture_final: false,
            now_start_ms: 0,
        };
        let report = crate::pipeline::pump_turns(
            &mut session,
            &mut composer,
            &mut presenter,
            &opts,
            1,
            &[rusera_vm_session::InputEvent::Choice(0)],
        )
        .expect("首拍 Running 时必须继续泵到输入等待再提交，不得以 still running 拒绝输入");
        assert_eq!(session.steps, 2, "一拍到 AwaitingInput，提交后再一拍返回");
        assert_eq!(session.submitted, 1, "输入恰提交一次");
        assert_eq!(report.turns_executed, 1);
    }
}

/// 调度截止时刻用 checked_add；溢出退化为 Wait（下一事件或重绘唤醒），绝不 panic。
fn schedule_control_flow(base: Instant, wait: Duration) -> ControlFlow {
    base.checked_add(wait)
        .map_or(ControlFlow::Wait, ControlFlow::WaitUntil)
}

#[cfg(test)]
mod shell_ui_scheduler_tests {
    use super::*;

    #[test]
    fn overflowing_wait_falls_back_to_wait_without_panicking() {
        assert!(matches!(
            schedule_control_flow(Instant::now(), Duration::MAX),
            ControlFlow::Wait
        ));
        let now = Instant::now();
        let flow = schedule_control_flow(now, Duration::from_millis(30));
        assert!(matches!(flow, ControlFlow::WaitUntil(t) if t > now));
    }

    #[test]
    fn capture_request_cleanup_reports_missing_file_and_removes_existing() {
        let dir = std::env::temp_dir().join(format!("rusera-capture-req-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let req = dir.join("req-7.txt");
        // 已不存在的请求必须返回带路径的错误，而不是 let _ = 静默吞掉。
        let err =
            remove_capture_request(&req).expect_err("missing request must surface cleanup error");
        assert!(matches!(err, WindowError::CaptureCleanup { .. }), "{err}");
        assert!(err.to_string().contains("req-7.txt"), "{err}");
        std::fs::write(&req, b"capture").unwrap();
        remove_capture_request(&req).expect("existing one-shot request must be removed");
        assert!(!req.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn window_error_display_preserves_existing_messages() {
        assert_eq!(
            WindowError::Present("backend down".into()).to_string(),
            "present: backend down"
        );
        assert_eq!(
            WindowError::Pump("budget".into()).to_string(),
            "pump: budget"
        );
        assert_eq!(
            WindowError::Png("write_png: io".into()).to_string(),
            "write_png: io"
        );
        assert_eq!(
            WindowError::CaptureCleanup {
                path: PathBuf::from("req-7.txt"),
                reason: "missing".into(),
            }
            .to_string(),
            "capture request cleanup failed req-7.txt: missing"
        );
        assert_eq!(
            WindowError::EventLoop("thread".into()).to_string(),
            "EventLoop::new failed: thread"
        );
        assert_eq!(
            WindowError::Application("loop".into()).to_string(),
            "run_app failed: loop"
        );
        assert_eq!(WindowError::App("raw".into()).to_string(), "raw");
        assert_eq!(
            WindowError::MissingReport.to_string(),
            "window pump exited without report"
        );
    }
}
