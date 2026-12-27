//! CPU 交互脚本（CLI `--script`）：用 [`WindowPump`] + 无 GPU 的 [`CountingPresenter`]
//! 按虚拟时钟重放输入序列，逐拍打印「等待 → 注入 → 续跑」日志。
//!
//! 这条路径不需要窗口/GPU，驱动的是与 winit 窗口完全相同的 [`WindowPump`] 内核
//! （输入队列入队 → `pump_flush_inputs_at` 路由 → `pump_begin`/`pump_step` →
//! 代次变化才合成/呈现 → `pump_wake` 调度），因此可作窗口循环的可复现替身：
//! 遇到 `Wake::Input` 不推进、遇到 `Wake::At(until)` 到点拍一次、输入 op 入队后再拍。
//!
//! 语法（逗号分隔）：
//! - `wait:<ms>`：虚拟时钟前进 ms（`TWAIT` 到点由定时拍处理）
//! - `digit:<0-9>`：数字键（开屏菜单 `Choice(n)` / 行缓冲文本）
//! - `enter` / `back` / `esc` / `tab` / `space` / `up` / `down` / `left` / `right`
//! - `char:<c>`：单字符 IME 提交（`WAIT_INPUT` 行缓冲）
//! - `text:<字符串>`：多字符 IME 提交
//! - `move:<x>:<y>`：指针移动（`WaitSpec::Click` 命中判定用）
//! - `click:<x>:<y>`：指针移动 + 左键按下 + 左键抬起
//! - `goto_title`：触发会话回标题（经 WindowPump → PumpSession，仅 native 链执行）

use rusera_present::{
    ComposedFrame, PresentError, PresentOutcome, PresentStats, Presenter, WaitState,
};
use rusera_vm_input::{ElementState, InputEvent, KeyEvent, Modifiers, MouseButton, VirtualKey};

use crate::pipeline::{PumpReport, PumpSession, Wake};
use crate::window::WindowPump;

/// 脚本一步。
#[derive(Clone, Debug)]
pub enum ScriptOp {
    /// 虚拟时钟前进。
    Wait(u64),
    /// 往输入队列注入一条归一事件。
    Input { label: String, event: InputEvent },
    /// 触发会话回标题（经 WindowPump → [`PumpSession::pump_goto_title`]）。
    GotoTitle,
}

fn key_press(vk: VirtualKey, text: &str) -> InputEvent {
    InputEvent::Key(KeyEvent {
        key: vk,
        modifiers: Modifiers::NONE,
        state: ElementState::Pressed,
        text: text.encode_utf16().collect(),
        repeat: false,
    })
}

fn parse_coord(arg: Option<&str>, token: &str) -> Result<(i32, i32), String> {
    let s = arg.ok_or_else(|| format!("script: {token} needs x:y"))?;
    let (x, y) = s
        .split_once(':')
        .ok_or_else(|| format!("script: {token} expects x:y, got {s:?}"))?;
    let x: i32 = x.parse().map_err(|e| format!("script: {token} x: {e}"))?;
    let y: i32 = y.parse().map_err(|e| format!("script: {token} y: {e}"))?;
    Ok((x, y))
}

/// 解析 `--script` 表达式（逗号或分号分隔）。
pub fn parse_script(spec: &str) -> Result<Vec<ScriptOp>, String> {
    let mut ops = Vec::new();
    for raw in spec.split([',', ';']) {
        let tok = raw.trim();
        if tok.is_empty() {
            continue;
        }
        let (name, arg) = match tok.split_once(':') {
            Some((n, a)) => (n.trim(), Some(a)),
            None => (tok, None),
        };
        match name {
            "wait" => {
                let ms: u64 = arg
                    .ok_or_else(|| "script: wait needs ms".to_string())?
                    .parse()
                    .map_err(|e| format!("script: wait: {e}"))?;
                ops.push(ScriptOp::Wait(ms));
            }
            "digit" => {
                let d: u8 = arg
                    .ok_or_else(|| "script: digit needs 0-9".to_string())?
                    .parse()
                    .map_err(|e| format!("script: digit: {e}"))?;
                if d > 9 {
                    return Err(format!("script: digit out of range: {d}"));
                }
                let ch = (b'0' + d) as char;
                ops.push(ScriptOp::Input {
                    label: format!("digit:{d}"),
                    event: key_press(VirtualKey::from_u8(0x30 + d), &ch.to_string()),
                });
            }
            "enter" => ops.push(ScriptOp::Input {
                label: "enter".into(),
                event: key_press(VirtualKey::RETURN, ""),
            }),
            "back" => ops.push(ScriptOp::Input {
                label: "back".into(),
                event: key_press(VirtualKey::BACK, ""),
            }),
            "esc" => ops.push(ScriptOp::Input {
                label: "esc".into(),
                event: key_press(VirtualKey::ESCAPE, ""),
            }),
            "tab" => ops.push(ScriptOp::Input {
                label: "tab".into(),
                event: key_press(VirtualKey::TAB, ""),
            }),
            "space" => ops.push(ScriptOp::Input {
                label: "space".into(),
                event: key_press(VirtualKey::SPACE, " "),
            }),
            "up" => ops.push(ScriptOp::Input {
                label: "up".into(),
                event: key_press(VirtualKey::UP, ""),
            }),
            "down" => ops.push(ScriptOp::Input {
                label: "down".into(),
                event: key_press(VirtualKey::DOWN, ""),
            }),
            "left" => ops.push(ScriptOp::Input {
                label: "left".into(),
                event: key_press(VirtualKey::LEFT, ""),
            }),
            "right" => ops.push(ScriptOp::Input {
                label: "right".into(),
                event: key_press(VirtualKey::RIGHT, ""),
            }),
            "char" => {
                let text = arg.ok_or_else(|| "script: char needs <c>".to_string())?;
                let mut it = text.chars();
                let c = it
                    .next()
                    .ok_or_else(|| "script: char needs one character".to_string())?;
                if it.next().is_some() {
                    return Err(format!("script: char expects one char, got {text:?}"));
                }
                ops.push(ScriptOp::Input {
                    label: format!("char:{c}"),
                    event: InputEvent::from_ime_commit(&c.to_string()),
                });
            }
            "text" => {
                let text = arg.ok_or_else(|| "script: text needs <string>".to_string())?;
                ops.push(ScriptOp::Input {
                    label: format!("text:{text}"),
                    event: InputEvent::from_ime_commit(text),
                });
            }
            "move" => {
                let (x, y) = parse_coord(arg, "move")?;
                ops.push(ScriptOp::Input {
                    label: format!("move:{x}:{y}"),
                    event: InputEvent::PointerMoved { x, y },
                });
            }
            "click" => {
                let (x, y) = parse_coord(arg, "click")?;
                ops.push(ScriptOp::Input {
                    label: format!("click.move:{x}:{y}"),
                    event: InputEvent::PointerMoved { x, y },
                });
                ops.push(ScriptOp::Input {
                    label: "click.down".into(),
                    event: InputEvent::from_mouse_input(ElementState::Pressed, MouseButton::Left),
                });
                ops.push(ScriptOp::Input {
                    label: "click.up".into(),
                    event: InputEvent::from_mouse_input(ElementState::Released, MouseButton::Left),
                });
            }
            "goto_title" | "title" => {
                if arg.is_some() {
                    return Err(format!("script: {name} takes no arguments, got {arg:?}"));
                }
                ops.push(ScriptOp::GotoTitle);
            }
            other => return Err(format!("script: unknown op {other:?} in {tok:?}")),
        }
    }
    Ok(ops)
}

/// 无 GPU 的呈现器：只记账（帧数 / 最近代次 / 文本段数），供 `--script` CPU 跑通整链。
#[derive(Default, Debug)]
pub struct CountingPresenter {
    pub frames: u32,
    pub last_generation: u64,
    pub last_text_runs: u32,
    pub last_presented: Option<u32>,
}

impl Presenter for CountingPresenter {
    fn name(&self) -> &str {
        "cpu-count"
    }

    fn present(
        &mut self,
        frame: &ComposedFrame,
        capture: bool,
    ) -> Result<PresentOutcome, PresentError> {
        self.frames = self.frames.saturating_add(1);
        self.last_generation = frame.generation;
        self.last_text_runs = frame.text_runs as u32;
        if capture {
            self.last_presented = Some(self.frames);
        }
        Ok(PresentOutcome {
            stats: PresentStats {
                generation: frame.generation,
                draw_calls: 0,
                instances: 0,
                text_runs: frame.text_runs as u32,
                lines: frame.lines.len() as u32,
                dirty: frame.dirty.len() as u32,
                submitted: false,
            },
            capture: None,
        })
    }
}

fn wait_tag(wait: WaitState) -> String {
    match wait {
        WaitState::AwaitingTime { until_ms } => format!("AwaitingTime({until_ms})"),
        other => other.tag().to_string(),
    }
}

fn wake_tag(wake: Wake) -> String {
    match wake {
        Wake::Now => "now".into(),
        Wake::Input => "input".into(),
        Wake::At(until) => format!("at:{until}"),
    }
}

/// 跑一拍并记一条 `TICK` 日志。
fn beat_log<S: PumpSession>(
    pump: &mut WindowPump<S>,
    presenter: &mut CountingPresenter,
    log: &mut Vec<String>,
    now_ms: u64,
    op: &str,
) -> Result<Option<crate::window::FinishedReport>, String> {
    let beat = pump.beat(now_ms, presenter).map_err(|e| e.to_string())?;
    let snapshot = pump.session().pump_snapshot();
    log.push(format!(
        "TICK now_ms={now_ms} op={op} terminal={} wake={} wait={} lines={} gen={} frames={} presented={} finished={}",
        beat.terminal.map(|t| t.tag()).unwrap_or("-"),
        wake_tag(beat.wake),
        wait_tag(pump.wait_state()),
        snapshot.console.lines.len(),
        pump.session().pump_generation(),
        pump.frames(),
        beat.presented,
        beat.finished.is_some(),
    ));
    Ok(beat.finished.clone())
}

/// 按脚本驱动 [`WindowPump`]，返回收尾读数与逐拍日志。
///
/// 调度语义与 winit 窗口循环一致：
/// - `Wake::Now`：立即再拍（循环直到非 `Now`，受 `ops`/`max_ticks` 防死循环）；
/// - `Wake::Input`：不拍，等下一个输入 op；
/// - `Wake::At(until)`：时钟到 `until` 时在 `until` 拍一次（到点续跑）。
pub fn run_script<S: PumpSession>(
    pump: &mut WindowPump<S>,
    presenter: &mut CountingPresenter,
    ops: &[ScriptOp],
    max_ticks: u32,
) -> Result<(PumpReport, Vec<String>), String> {
    let mut log: Vec<String> = Vec::new();
    let mut now_ms: u64 = 0;
    let mut ticks: u32 = 0;
    let mut finished: Option<crate::window::FinishedReport> = None;

    // 初拍（+ 连续 Wake::Now 续拍）。
    let mut next_op = String::from("init");
    loop {
        ticks = ticks.saturating_add(1);
        if max_ticks > 0 && ticks > max_ticks {
            return Err(format!("script: exceeded max_ticks={max_ticks}"));
        }
        let fin = beat_log(pump, presenter, &mut log, now_ms, &next_op)?;
        if fin.is_some() {
            finished = fin;
            break;
        }
        match pump.schedule() {
            Wake::Now => {
                next_op = "auto".into();
                continue;
            }
            Wake::At(until) if until <= now_ms => {
                next_op = "timer".into();
                continue;
            }
            _ => break,
        }
    }

    if finished.is_none() {
        for op in ops {
            match op {
                ScriptOp::Wait(ms) => {
                    now_ms = now_ms.saturating_add(*ms);
                }
                ScriptOp::Input { label, event } => {
                    pump.push_input(event.clone());
                    log.push(format!(
                        "INPUT {label} gen={} queue_len={}",
                        pump.session().pump_generation(),
                        pump.session().pump_queue_len()
                    ));
                }
                ScriptOp::GotoTitle => {
                    let done = pump
                        .goto_title()
                        .map_err(|e| format!("script: goto_title: {e}"))?;
                    log.push(format!(
                        "GOTO_TITLE executed={done} gen={}",
                        pump.session().pump_generation()
                    ));
                }
            }
            // 定时唤醒（ControlFlow::WaitUntil 等价）：到点的 `At(until)` 先在 `until` 拍。
            if let Wake::At(until) = pump.schedule() {
                if until <= now_ms {
                    ticks = ticks.saturating_add(1);
                    let fin = beat_log(pump, presenter, &mut log, until, "timer")?;
                    if fin.is_some() {
                        finished = fin;
                        break;
                    }
                }
            }
            ticks = ticks.saturating_add(1);
            if max_ticks > 0 && ticks > max_ticks {
                return Err(format!("script: exceeded max_ticks={max_ticks}"));
            }
            let op_label = match op {
                ScriptOp::Wait(ms) => format!("wait:{ms}"),
                ScriptOp::Input { label, .. } => label.clone(),
                ScriptOp::GotoTitle => "goto_title".to_string(),
            };
            let fin = beat_log(pump, presenter, &mut log, now_ms, &op_label)?;
            if fin.is_some() {
                finished = fin;
                break;
            }
            if matches!(pump.schedule(), Wake::Now) {
                // 输入提交后仍在 Running / 预算耗尽：立即续拍直到稳定。
                // 达上限说明会话没有收敛到 Wait/终止，必须报错给调用方，不静默跳出伪装成功。
                let mut guard = 0u32;
                loop {
                    guard = guard.saturating_add(1);
                    if auto_continue_limit_exceeded(guard) {
                        return Err(format!(
                            "script: auto-continue exceeded MAX_AUTO_CONTINUE_TICKS={MAX_AUTO_CONTINUE_TICKS} without reaching a stable wait"
                        ));
                    }
                    ticks = ticks.saturating_add(1);
                    let fin = beat_log(pump, presenter, &mut log, now_ms, "auto")?;
                    if fin.is_some() {
                        finished = Some(fin.unwrap());
                        break;
                    }
                    if !matches!(pump.schedule(), Wake::Now) {
                        break;
                    }
                }
                if finished.is_some() {
                    break;
                }
            }
        }
    }

    let name = presenter.name().to_string();
    let report = match finished {
        Some(_) => pump
            .report(0, &name)
            .ok_or_else(|| "script: finished without report".to_string())?,
        None => pump.snapshot_report(pump.terminal_tag(), 0, &name),
    };
    Ok((report, log))
}

/// 单次操作后自动续拍的硬上限；正常会话在预算耗尽后会落到 AwaitingInput/AwaitingTime。
const MAX_AUTO_CONTINUE_TICKS: u32 = 1024;

fn auto_continue_limit_exceeded(guard: u32) -> bool {
    guard > MAX_AUTO_CONTINUE_TICKS
}

#[cfg(test)]
mod auto_continue_guard_tests {
    use super::{auto_continue_limit_exceeded, MAX_AUTO_CONTINUE_TICKS};

    #[test]
    fn auto_continue_guard_reports_limit_instead_of_silently_breaking() {
        assert!(!auto_continue_limit_exceeded(MAX_AUTO_CONTINUE_TICKS - 1));
        assert!(!auto_continue_limit_exceeded(MAX_AUTO_CONTINUE_TICKS));
        assert!(auto_continue_limit_exceeded(MAX_AUTO_CONTINUE_TICKS + 1));
        assert!(auto_continue_limit_exceeded(u32::MAX));
    }
}
