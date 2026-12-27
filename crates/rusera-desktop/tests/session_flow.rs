//! `tests/session_flow.rs` — 桌面接线定向用例（不依赖 GPU / 窗口）。
//!
//! 覆盖：
//! - 新链 `NativeSession` = `rusera-vm-session::Session`（真实标题流程）+ `DisplayState`
//!   （新 `DisplaySnapshot`）+ `InputQueue`（`rusera-vm-input`）；fixture erbc 标题/入口
//!   → 首屏行 / 事件 / 快照代次 / pending_present；
//! - 预算续跑（`set_budget(7)` + `tick`）与大预算等价；
//! - 默认标题（`SYSTEM_TITLE` 缺失 → 默认标题 + 开屏菜单）与归一输入队列翻译
//!   （开屏菜单数字键 → `Choice`；`WAIT_INPUT` 行缓冲 → `Line` / `Cancel`）；
//! - `pipeline::pump` + fake `Presenter` + `GenerationTracker` 全链（含抓帧 / 截停 / 呈现错误）。

use std::path::PathBuf;

use rusera_desktop::{
    pump, ConsoleFrameComposer, DisplaySource, GenerationTracker, NativeSession, PresentEvent,
    PumpOptions, PumpSession, SessionError, SessionEvent, Terminal,
};
use rusera_present::{
    CapturedImage, ComposedFrame, ComposerConfig, PresentError, PresentOutcome, PresentStats,
    Presenter, WaitState,
};
use rusera_vm_input::{ElementState, InputEvent as QueueInput, KeyEvent, Modifiers, VirtualKey};
use rusera_vm_session::{SessionState, WaitKind};

fn fixture(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(rel)
}

fn composer(w: u32, h: u32) -> ConsoleFrameComposer {
    ConsoleFrameComposer::new(ComposerConfig::new(w, h))
}

/// 新链：新建会话、设预算后以 `entry` 装载并启动（`start_title` 立即发起顶层调用）。
fn w2_session_with_entry(entry: Option<&str>, budget: u64) -> NativeSession {
    let mut session = NativeSession::new();
    session.set_budget(budget);
    session
        .load_dir_with_entry(&fixture("kernel-m0/erbc-out"), entry)
        .expect("load erbc-out");
    session
}

fn line_texts(lines: &[rusera_present::TextLine]) -> Vec<String> {
    lines.iter().map(|l| l.text()).collect()
}

fn key(code: &str, text: &str) -> QueueInput {
    let vk = match code {
        "RETURN" => VirtualKey::RETURN,
        "BACK" => VirtualKey::BACK,
        "ESCAPE" => VirtualKey::ESCAPE,
        "DIGIT_0" => VirtualKey::DIGIT_0,
        "DIGIT_1" => VirtualKey::from_u8(b'1'),
        "A" => VirtualKey::from_u8(b'A'),
        other => panic!("unknown test key {other}"),
    };
    QueueInput::Key(KeyEvent {
        key: vk,
        modifiers: Modifiers::default(),
        state: ElementState::Pressed,
        text: text.encode_utf16().collect(),
        repeat: false,
    })
}

const M0_LINES: [&str; 6] = ["m0-flow", "6", "sum=18", "high", "tail=40:\"done\"", ""];

#[test]
fn w2_session_load_entry_returns_40_through_display_state() {
    let mut session = NativeSession::new();
    session.set_budget(1_000_000_000);
    let info = session
        .load_dir_with_entry(&fixture("kernel-m0/erbc-out"), Some("MAIN"))
        .expect("load erbc-out + start MAIN");
    assert_eq!(info.kind, "erbc");
    assert_eq!(info.entry_name, "MAIN");
    assert!(info.flat_statements > 0, "flat statements must be adapted");

    // Session 在装载时发起 MAIN（入口非 SYSTEM_TITLE），大预算一次跑完 → Finished。
    assert_eq!(session.state(), Some(SessionState::Finished));
    assert_eq!(session.waiting(), None);
    assert_eq!(session.entry_name(), Some("MAIN"));
    assert!(session.is_loaded());

    // 真实标题流程：SYSTEM_TITLE 缺失也被正确处理（这里入口显式 MAIN，故不属于缺标题）。
    let lines = line_texts(session.lines());
    assert_eq!(lines, M0_LINES);
    assert_eq!(
        session.lines()[5].len_units(),
        0,
        "tail newline leaves an empty line"
    );

    let snapshot = session.snapshot();
    assert!(
        snapshot.generation >= 1,
        "display state bumps generation on mutation"
    );
    assert!(
        snapshot.pending_present,
        "returned frame must be pending present"
    );
    assert_eq!(snapshot.console.wait_state, WaitState::Returned);
    assert_eq!(snapshot.console.lines.len(), 6);
    assert!(
        snapshot.gfx.is_empty(),
        "console-only snapshot carries no gfx buffers"
    );
    assert_eq!(snapshot.console.cursor.line, 5);
    assert_eq!(snapshot.console.cursor.column, 0);
    assert_eq!(snapshot.console.input, None);
    assert!(snapshot.console.buttons.is_empty());
    assert_eq!(DisplaySource::generation(&session), snapshot.generation);
    assert!(
        snapshot.needs_present(),
        "generation > presented_generation initially"
    );

    // 宿主事件：控制台块 + Present(urgent) + ScriptFinished{40}。
    let events = session.take_events();
    assert!(events
        .iter()
        .any(|e| matches!(e, SessionEvent::ConsoleUpdated { .. })));
    assert!(events
        .iter()
        .any(|e| matches!(e, SessionEvent::Present { urgent: true, .. })));
    assert!(events.iter().any(|e| matches!(
        e,
        SessionEvent::ScriptFinished {
            has_value: true,
            int: 40
        }
    )));

    // pump 抽象：终态幂等（已 Finished → pump_begin / pump_step 直接回报）。
    let step = session.pump_begin("MAIN", 1, 0).expect("pump_begin");
    assert_eq!(step.terminal, Some(Terminal::Returned { int: Some(40) }));
    assert_eq!(step.events_delta, 0);
    let step2 = session.pump_step(1, 1).expect("pump_step");
    assert_eq!(step2.terminal, Some(Terminal::Returned { int: Some(40) }));
    assert_eq!(step2.executed_total, session.total_executed());

    // 呈现回报后 pending_present 清除。
    let gen = snapshot.generation;
    session.mark_presented(gen);
    let after = session.snapshot();
    assert!(!after.pending_present);
    assert!(!after.needs_present());
}

#[test]
fn w2_session_small_budget_chunks_match_single_big_budget() {
    // 大预算参照。
    let full = w2_session_with_entry(Some("MAIN"), 1_000_000_000);
    let full_lines = line_texts(full.lines());
    let full_total = full.total_executed();
    assert_eq!(full.state(), Some(SessionState::Finished));

    // 小预算：装载发起 MAIN 即耗尽预算（state = Running），随后 tick 续跑。
    let mut chunked = w2_session_with_entry(Some("MAIN"), 7);
    assert_eq!(
        chunked.state(),
        Some(SessionState::Running),
        "budget 7 exhausts during start"
    );
    assert_eq!(chunked.wait_state(), WaitState::Running);
    let mut ticks = 0u32;
    let mut now = 0u64;
    while chunked.state() == Some(SessionState::Running) {
        ticks += 1;
        assert!(ticks < 100_000, "possible livelock under budget=7");
        now += 1;
        let report = chunked
            .tick(now)
            .expect("tick under budget=7 must not error");
        assert!(report.state == SessionState::Running || report.state == SessionState::Finished);
    }
    assert!(ticks > 0, "budget=7 must resume at least once");
    assert_eq!(chunked.state(), Some(SessionState::Finished));
    assert_eq!(line_texts(chunked.lines()), full_lines);
    assert_eq!(
        chunked.total_executed(),
        full_total,
        "executed steps must match"
    );
    assert_eq!(chunked.wait_state(), WaitState::Returned);
    // 快照时钟跟随最后一次 tick。
    assert_eq!(chunked.snapshot().now_ms, now);
    assert!(chunked.take_events().iter().any(|e| matches!(
        e,
        SessionEvent::ScriptFinished {
            has_value: true,
            int: 40
        }
    )));
}

#[test]
fn w2_session_default_title_waits_opening_menu_and_queue_input_translates_choice() {
    // 默认入口 SYSTEM_TITLE：fixture 没有该函数 → 默认标题 + 开屏菜单等待（不是错误）。
    let mut session = NativeSession::new();
    session.set_budget(1_000_000);
    let info = session
        .load_dir(&fixture("kernel-m0/erbc-out"))
        .expect("default title path");
    assert_eq!(info.entry_name, "SYSTEM_TITLE");
    assert_eq!(session.state(), Some(SessionState::WaitInput));
    assert_eq!(session.waiting(), Some(WaitKind::OpeningMenu));
    assert_eq!(session.wait_state(), WaitState::AwaitingInput);
    assert!(
        line_texts(session.lines()).is_empty(),
        "default title draws no console lines yet"
    );
    let events = session.take_events();
    assert!(events
        .iter()
        .any(|e| matches!(e, SessionEvent::InputRequested { .. })));
    assert!(events.iter().any(|e| matches!(
        e,
        SessionEvent::Present {
            generation,
            urgent: true
        } if *generation >= 1
    )));

    // 归一队列：数字键 1 → Choice(1) → 读档请求，仍停在开屏菜单。
    assert_eq!(
        session.enqueue_input(key("DIGIT_1", "")),
        rusera_vm_input::Enqueue::Enqueued
    );
    assert_eq!(session.queue_len(), 1);
    assert_eq!(
        session.pump_inputs(),
        1,
        "digit in opening menu translates to Choice"
    );
    assert_eq!(session.queue_len(), 0);
    session.tick(1).expect("tick consumes Choice(1)");
    assert_eq!(session.waiting(), Some(WaitKind::OpeningMenu));
    assert_eq!(session.wait_state(), WaitState::AwaitingInput);

    // 数字键 0 → Choice(0) → 新游戏 → Initialize；下一 tick 派发 EVENTFIRST
    // （fixture 无 EVENTFIRST → Fault；这是 fixture 的非标题入口测试桩边界，照实断言）。
    assert_eq!(
        session.enqueue_input(key("DIGIT_0", "")),
        rusera_vm_input::Enqueue::Enqueued
    );
    assert_eq!(session.pump_inputs(), 1);
    session.tick(2).expect("tick consumes Choice(0)");
    assert_eq!(session.state(), Some(SessionState::Initialize));
    assert_eq!(session.waiting(), None);
    assert_eq!(session.wait_state(), WaitState::Running);

    let err = session.tick(3).unwrap_err();
    assert!(
        matches!(err, SessionError::Script(_)),
        "unexpected: {err:?}"
    );
    assert_eq!(session.state(), Some(SessionState::Fault));
    assert_eq!(session.wait_state(), WaitState::Idle);
    assert!(session.fault().is_some());
    assert!(session
        .take_events()
        .iter()
        .any(|e| matches!(e, SessionEvent::Log { message } if message.starts_with("fault:"))));
}

#[test]
fn w2_queue_event_translation_line_buffer_and_cancel() {
    let mut buf = String::new();
    // 非开屏菜单：字符进本地缓冲（IME + 键文本），不上交会话；Enter 提交 Line；Esc → Cancel。
    assert_eq!(
        rusera_desktop::session::translate_queue_event(
            &QueueInput::ImeCommit {
                text: "命".encode_utf16().collect()
            },
            false,
            &mut buf
        ),
        None
    );
    assert_eq!(
        rusera_desktop::session::translate_queue_event(&key("A", "a"), false, &mut buf),
        None
    );
    assert_eq!(buf, "命a");
    // 抬起事件不算输入。
    let release = QueueInput::Key(KeyEvent {
        key: VirtualKey::RETURN,
        modifiers: Modifiers::default(),
        state: ElementState::Released,
        text: Vec::new(),
        repeat: false,
    });
    assert_eq!(
        rusera_desktop::session::translate_queue_event(&release, false, &mut buf),
        None
    );
    // Backspace 删一个字符。
    assert_eq!(
        rusera_desktop::session::translate_queue_event(&key("BACK", ""), false, &mut buf),
        None
    );
    assert_eq!(buf, "命");
    let out = rusera_desktop::session::translate_queue_event(&key("RETURN", ""), false, &mut buf);
    assert_eq!(out, Some(rusera_vm_session::InputEvent::Line("命".into())));
    assert!(buf.is_empty());
    // Esc → 清缓冲并 Cancel。
    buf.push_str("x");
    assert_eq!(
        rusera_desktop::session::translate_queue_event(&key("ESCAPE", ""), false, &mut buf),
        Some(rusera_vm_session::InputEvent::Cancel)
    );
    assert!(buf.is_empty());
    // 开屏菜单：数字键 → Choice(n)；非数字 / 抬起 / 指针事件 → None。
    assert_eq!(
        rusera_desktop::session::translate_queue_event(&key("DIGIT_0", ""), true, &mut buf),
        Some(rusera_vm_session::InputEvent::Choice(0))
    );
    assert_eq!(
        rusera_desktop::session::translate_queue_event(&key("RETURN", ""), true, &mut buf),
        None
    );
    assert_eq!(
        rusera_desktop::session::translate_queue_event(&release, true, &mut buf),
        None
    );
    assert_eq!(
        rusera_desktop::session::translate_queue_event(
            &QueueInput::PointerMoved { x: 1, y: 2 },
            true,
            &mut buf
        ),
        None
    );
    // 开屏菜单相位不喂行缓冲。
    assert!(buf.is_empty());
}

#[test]
fn w2_session_errors_are_typed_and_map_to_abi_status_codes() {
    let mut session = NativeSession::new();
    let e = session.tick(0).unwrap_err();
    assert!(matches!(e, SessionError::NotOpen(_)));
    assert_eq!(e.status_code(), 5);
    assert_eq!(e.status_name(), "not_open");
    let e = session.call_function("MAIN", 0).unwrap_err();
    assert!(matches!(e, SessionError::NotOpen(_)));

    session
        .load_dir_with_entry(&fixture("kernel-m0/erbc-out"), Some("MAIN"))
        .unwrap();
    let e = session
        .load_dir_with_entry(&fixture("kernel-m0/erbc-out"), Some("MAIN"))
        .unwrap_err();
    assert!(matches!(e, SessionError::AlreadyLoaded));
    assert_eq!(e.status_code(), 1);

    // Finished 状态下可重入：不存在的函数 → Script 错误（文案含 no such function）。
    let e = session.call_function("NO_SUCH_FUNC", 0).unwrap_err();
    match &e {
        SessionError::Script(msg) => assert!(msg.contains("no such function"), "unexpected: {msg}"),
        other => panic!("expected Script, got {other:?}"),
    }
    assert_eq!(e.status_code(), 7);
    assert_eq!(e.status_name(), "script_error");
    // 新会话在调用错误后锁存 Fault（再调 → Busy/InvalidArg，不静默恢复）。
    assert_eq!(session.state(), Some(SessionState::Fault));
}

#[test]
fn w2_session_load_artifact_and_flat_bytes_round_trip() {
    let dir = fixture("kernel-m0/erbc-out");
    let mut s = NativeSession::new();
    s.set_budget(1_000_000_000);
    let info = s
        .load_artifact_with_entry(
            &dir.join("program.erbc"),
            &dir.join("program.meta"),
            &dir.join("program.stmt.idx"),
            Some("MAIN"),
        )
        .expect("load_artifact_with_entry");
    assert_eq!(info.kind, "erbc");
    assert_eq!(line_texts(s.lines()), M0_LINES);
    assert_eq!(s.program_id(), Some(1));

    // 缺失 meta / stmt 路径在装载前报错（不破坏空会话）。
    let mut empty = NativeSession::new();
    let err = empty.load_artifact(
        &dir.join("program.erbc"),
        PathBuf::new().as_path(),
        PathBuf::new().as_path(),
    );
    assert!(
        matches!(
            err,
            Err(SessionError::Load(_)) | Err(SessionError::InvalidArg(_))
        ),
        "got {err:?}"
    );
}

#[test]
#[ignore = "no fixtures/kernel-m0/erim fixture in the tree (erim backend path is wired but uncovered)"]
fn w2_session_flat_erim_fixture_still_runs() {
    // 扁平 ERIM（旧 NativeSession 同名装载入口仍可用；新链按 erim 后端运行）。
    let erim_dir = fixture("kernel-m0/erim");
    let mut candidates: Vec<PathBuf> = Vec::new();
    if erim_dir.is_dir() {
        if let Ok(rd) = std::fs::read_dir(&erim_dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().map(|x| x == "erim").unwrap_or(false) {
                    candidates.push(p);
                }
            }
        }
    }
    let Some(erim) = candidates.into_iter().next() else {
        // fixture 目录布局不同（无独立 erim 文件）：本用例不伪造结果，直接跳过该断言分支。
        return;
    };
    let bytes = std::fs::read(&erim).expect("read erim");
    let mut s = NativeSession::new();
    s.set_budget(1_000_000_000);
    // 扁平镜像入口由镜像决定；缺省 SYSTEM_TITLE 不存在 → 默认标题等待，不报错。
    let info = s.load_flat_bytes(&bytes).expect("load flat erim");
    assert_eq!(info.kind, "erim");
    assert!(s.is_loaded());
}

struct FakePresenter {
    frames: Vec<(u64, bool, usize, usize)>, // generation, capture, dirty, text_runs
    captures: u32,
    fail: bool,
}

impl FakePresenter {
    fn new() -> Self {
        FakePresenter {
            frames: Vec::new(),
            captures: 0,
            fail: false,
        }
    }
}

impl Presenter for FakePresenter {
    fn name(&self) -> &str {
        "fake-presenter"
    }

    fn present(
        &mut self,
        frame: &ComposedFrame,
        capture: bool,
    ) -> Result<PresentOutcome, PresentError> {
        let decoded = frame_ir::Frame::decode(&frame.bytes)
            .map_err(|e| PresentError::FrameDecode(e.to_string()))?;
        assert_eq!(decoded.header.generation, frame.generation);
        if self.fail {
            return Err(PresentError::Backend("fake failure".into()));
        }
        self.frames.push((
            frame.generation,
            capture,
            frame.dirty.len(),
            frame.text_runs,
        ));
        let cap = if capture {
            self.captures += 1;
            Some(CapturedImage {
                width: 2,
                height: 2,
                rgba: vec![0u8; 16],
            })
        } else {
            None
        };
        Ok(PresentOutcome {
            stats: PresentStats {
                generation: frame.generation,
                draw_calls: 0,
                instances: 0,
                text_runs: frame.text_runs as u32,
                lines: frame.text_runs as u32,
                dirty: frame.dirty.len() as u32,
                submitted: true,
            },
            capture: cap,
        })
    }
}

#[test]
fn pump_drives_full_loop_for_w2_session_through_fake_presenter() {
    let mut session = w2_session_with_entry(Some("MAIN"), 1_000_000_000);
    session.take_events();
    let mut comp = composer(640, 360);
    let mut fake = FakePresenter::new();
    let opts = PumpOptions {
        entry: Some("MAIN".into()),
        budget_per_step: 1_000_000,
        max_frames: 0,
        max_steps: 100,
        capture_final: true,
        now_start_ms: 0,
    };
    let report = pump(&mut session, &mut comp, &mut fake, &opts).expect("pump");
    assert_eq!(report.terminal, "returned");
    assert_eq!(report.return_int, Some(40));
    assert_eq!(report.entry, "MAIN");
    assert_eq!(report.presenter, "fake-presenter");
    assert!(report.frames_presented >= 1);
    assert!(fake.captures >= 1, "capture_final must request one capture");
    let cap = report
        .capture
        .as_ref()
        .expect("capture is returned through Presenter");
    assert_eq!((cap.width, cap.height, cap.rgba.len()), (2, 2, 16));
    assert!(report.last_frame_hash.is_some());
    assert!(
        report.last_dirty > 0,
        "first frame marks all visible lines dirty"
    );
    assert_eq!(report.last_text_runs, 6);
    assert!(report
        .line()
        .starts_with("RESULT=OK entry=MAIN terminal=returned return_int=40"));
    let gens: Vec<u64> = fake.frames.iter().map(|f| f.0).collect();
    assert!(!gens.is_empty());
    assert!(
        gens.windows(2).all(|w| w[0] < w[1]),
        "generations must advance: {gens:?}"
    );
    assert_eq!(session.generation(), *gens.last().unwrap());
    assert!(!session.snapshot().pending_present);
}

#[test]
fn pump_w2_session_budget_chunked_advances_and_stops_on_max_frames() {
    let mut session = w2_session_with_entry(Some("MAIN"), 7);
    session.take_events();
    let mut comp = composer(640, 360);
    let mut fake = FakePresenter::new();
    let opts = PumpOptions {
        entry: Some("MAIN".into()),
        budget_per_step: 7,
        max_frames: 1,
        max_steps: 100_000,
        capture_final: true,
        now_start_ms: 0,
    };
    let report = pump(&mut session, &mut comp, &mut fake, &opts).expect("pump");
    assert_eq!(report.terminal, "max_frames");
    assert_eq!(report.return_int, None);
    assert!(report.capture.is_some());
    assert!(fake.captures >= 1);
    assert!(
        session.total_executed() > 0,
        "pump must actually drive the session"
    );
}

#[test]
fn pump_w2_session_budget_chunked_runs_to_returned() {
    let mut session = w2_session_with_entry(Some("MAIN"), 7);
    session.take_events();
    let mut comp = composer(640, 360);
    let mut fake = FakePresenter::new();
    let opts = PumpOptions {
        entry: Some("MAIN".into()),
        budget_per_step: 7,
        max_frames: 0,
        max_steps: 100_000,
        capture_final: false,
        now_start_ms: 0,
    };
    let report = pump(&mut session, &mut comp, &mut fake, &opts).expect("pump");
    assert_eq!(report.terminal, "returned");
    assert_eq!(report.return_int, Some(40));
    assert!(report.pump_calls > 1, "budget 7 takes multiple pump steps");
    assert_eq!(line_texts(session.lines()), M0_LINES);
}

#[test]
fn pump_reports_presenter_errors_for_w2_session() {
    let mut session = w2_session_with_entry(Some("MAIN"), 1_000_000);
    let mut comp = composer(640, 360);
    let mut fake = FakePresenter::new();
    fake.fail = true;
    let opts = PumpOptions {
        entry: Some("MAIN".into()),
        budget_per_step: 1_000_000,
        max_frames: 0,
        max_steps: 10,
        capture_final: false,
        now_start_ms: 0,
    };
    let err = pump(&mut session, &mut comp, &mut fake, &opts).unwrap_err();
    assert!(matches!(
        err,
        rusera_desktop::PumpError::Present(PresentError::Backend(_))
    ));
    assert!(err.to_string().contains("fake failure"));
}

#[test]
fn composer_and_tracker_skip_unchanged_frames() {
    let session = w2_session_with_entry(Some("MAIN"), 1_000_000);
    let mut comp = composer(640, 360);
    let snap1 = session.snapshot();
    let f1 = comp.compose(&snap1);
    let snap2 = session.snapshot();
    let f2 = comp.compose(&snap2);
    assert_eq!(snap1.generation, snap2.generation);
    assert_eq!(f1.generation, f2.generation);
    assert_eq!(f1.content_hash(), f2.content_hash());
    assert!(f1.dirty.len() > 0);
    assert!(
        f2.dirty.is_empty(),
        "second compose of same snapshot has no dirty lines"
    );

    let mut tracker = GenerationTracker::new();
    assert_eq!(
        tracker.plan(&f1),
        PresentEvent::Present {
            generation: f1.generation,
            dirty: f1.dirty.len() as u32,
            regions: f1.dirty_regions.len() as u32,
        }
    );
    assert!(
        tracker.plan(&f2).is_present() == false,
        "same generation must be skipped"
    );
    assert_eq!(tracker.presented_generation(), Some(f1.generation));
    // 请求强制 present 一次（首帧后截图/暴露场景）。
    tracker.request_present();
    assert!(tracker.plan(&f2).is_present());
}
