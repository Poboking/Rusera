//! 采集脚本与输入选择（W17-L2：按 w2-wire `WaitSpec` 对齐 golden 采集泵）。
//!
//! 口径权威：`tools/kernel-oracle/desktop-capture/RealTurnCapture.kt:291-340`
//! （Kotlin `ScriptPump`/`ScriptedInputSink` 采集时的逐屏决策），与两 golden
//! `state.json` 的 `wait_kind`/`auto`/`script_step`/`submit` 逐行一致：
//!
//! - **any_key 等待**（`WaitSpec::AnyKey`/`WaitKey`，对应 golden `req=null` 或
//!   `form=ANY_KEY/ENTER_KEY`）：仅当脚本下一行是空白/`Enter` 推进步时才消费它
//!   （`auto=false`、`script_step=新计数`）；否则**不消费脚本**，自动放行
//!   （`auto=true`、`script_step=null`，提交元数据 `submit="0"/via=int`，
//!   实际喂一个 Return 按下事件给 `WaitMachine`）。
//! - **value 等待**（`WaitSpec::Number`/`Text`，golden `form=VALUE`）：有脚本行就消费；
//!   空白/`Enter` → `0`（int）；非数字 → 字符串；数字配方落在 STR 等待 → 字符串；
//!   数字落在 INT 等待 → 整数。脚本耗尽后 `auto=true`、`script_step=null`：
//!   INT → `0`，STR → 空串（不做中性 0 假推进，值由等待规格决定）。
//! - **Click 等待**：不消费行脚本；有命中区时把指针移到首个区域中心并左键按下，
//!   无区域则 fail-closed（事件为空，由 driver 记 BLOCKED 接线缺口）。
//! - `OpeningMenu` → `Choice(解析下一行，缺省 0)`；`Time` 不消费脚本（driver 时间分支处理）。

use rusera_vm_exec::WaitSpec;
use rusera_vm_session::rusera_vm_input::event::{
    ElementState, InputEvent as VmInputEvent, KeyEvent, MouseButton,
};
use rusera_vm_session::rusera_vm_input::keymap::{Modifiers, VirtualKey};
use rusera_vm_session::rusera_vm_input::wait::HitRegion;
use rusera_vm_session::{InputEvent, WaitKind};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Script {
    pub lines: Vec<String>,
}

/// 按行解析脚本文本；保留中间空行，去掉末尾换行造成的伪空行，去 CRLF 的 `\r`。
pub fn parse_script(text: &str) -> Script {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).to_string())
        .collect();
    if text.ends_with('\n') {
        lines.pop();
    }
    if text.is_empty() {
        lines.clear();
    }
    Script { lines }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Submission {
    /// state.json 的 `wait_kind`：`value` / `any_key` / `wait_key` / `click` / `opening_menu` / `time`。
    pub wait_kind: &'static str,
    /// state.json 的 `submit` 字段（golden 口径的提交值元数据）。
    pub submit: String,
    /// int / str / choice / click / none。
    pub submit_via: &'static str,
    /// 实际提交给 Session 的主事件（driver 先提交它，再按序提交 [`Self::extra_events`]）。
    pub event: InputEvent,
    /// 主事件之后追加的有序事件（Click 的指针移动先于鼠标按下）。
    pub extra_events: Vec<InputEvent>,
    /// 提交后已消费脚本行数（= golden 的 `script_step`）；`None` 表示 auto 屏（golden JSON null）。
    pub script_step: Option<usize>,
    /// 本次是否消费了脚本行。
    pub consumed: bool,
    /// 是否为自动放行（未消费脚本 / 脚本耗尽后的默认提交）。
    pub auto: bool,
}

/// golden `isEnterStep`：trim 后为空或大小写不敏感的 `Enter`。
fn is_enter_step(raw: &str) -> bool {
    let t = raw.trim();
    t.is_empty() || t.eq_ignore_ascii_case("Enter")
}

/// 构造一个真实的 Return 按下事件（Text 空草稿提交；文本为空）。
fn return_press() -> InputEvent {
    InputEvent::Vm(VmInputEvent::Key(KeyEvent {
        key: VirtualKey::RETURN,
        modifiers: Modifiers::NONE,
        state: ElementState::Pressed,
        text: Vec::new(),
        repeat: false,
    }))
}

/// any_key 等待的推进事件：`PassAnyKey -> submitInt(0)`（`RealTurnCapture.kt:310-311`），
/// 提交文本 "0" 随键事件携带 → AnyKey 等待回传 `AckText("0")` → 引擎回显一行 "0"
/// （Kotlin `echoTextFor` 的 ANY_KEY/ENTER_KEY 行取交付原文；golden step4 line13）。
fn pass_any_key() -> InputEvent {
    InputEvent::Vm(VmInputEvent::Key(KeyEvent {
        key: VirtualKey::RETURN,
        modifiers: Modifiers::NONE,
        state: ElementState::Pressed,
        text: vec![u16::from(b'0')],
        repeat: false,
    }))
}

fn next_raw<'a>(script: &'a [String], consumed: &mut usize) -> Option<&'a str> {
    if *consumed < script.len() {
        let raw = script[*consumed].as_str();
        *consumed += 1;
        Some(raw)
    } else {
        None
    }
}

fn value_submission(
    submit: String,
    via: &'static str,
    event: InputEvent,
    step: Option<usize>,
    consumed: bool,
    auto: bool,
) -> Submission {
    Submission {
        wait_kind: "value",
        submit,
        submit_via: via,
        event,
        extra_events: Vec::new(),
        script_step: step,
        consumed,
        auto,
    }
}

/// Click 等待：不消费脚本；有区域则移动到首个区域中心并左键按下（WaitMachine 命中测试）。
fn click_submission(regions: &[HitRegion]) -> Submission {
    let Some(r) = regions.first() else {
        // 无命中区：fail-closed，不伪造点击；driver 见空事件记 BLOCKED 接线缺口。
        return Submission {
            wait_kind: "click",
            submit: "0".to_string(),
            submit_via: "click",
            event: InputEvent::Cancel,
            extra_events: Vec::new(),
            script_step: None,
            consumed: false,
            auto: true,
        };
    };
    let cx = r.x + r.w.max(1) / 2;
    let cy = r.y + r.h.max(1) / 2;
    let move_ev = InputEvent::Vm(VmInputEvent::PointerMoved { x: cx, y: cy });
    let press = InputEvent::Vm(VmInputEvent::MouseInput {
        state: ElementState::Pressed,
        button: MouseButton::Left,
    });
    Submission {
        wait_kind: "click",
        submit: r.id.to_string(),
        submit_via: "click",
        event: move_ev,
        extra_events: vec![press],
        script_step: None,
        consumed: false,
        auto: true,
    }
}

/// 为一次将提交的等待选择输入。`consumed` 跨调用累计（= golden script_idx）。
///
/// `spec` 为当前 `Session::wait_spec()`；`None` 时按 exec 兜底口径视为 AnyKey。
pub fn next_submission(
    wait: WaitKind,
    spec: Option<&WaitSpec>,
    script: &[String],
    consumed: &mut usize,
) -> Submission {
    match wait {
        WaitKind::OpeningMenu => {
            let took = *consumed < script.len();
            let raw = next_raw(script, consumed).unwrap_or("");
            let choice = raw.trim().parse::<i64>().unwrap_or(0);
            Submission {
                wait_kind: "opening_menu",
                submit: choice.to_string(),
                submit_via: "choice",
                event: InputEvent::Choice(choice),
                extra_events: Vec::new(),
                script_step: if took { Some(*consumed) } else { None },
                consumed: took,
                auto: !took,
            }
        }
        WaitKind::Input => {
            // Click 独立分支（不消费行脚本）。
            if let Some(WaitSpec::Click { regions }) = spec {
                return click_submission(regions);
            }

            let is_text = matches!(spec, Some(WaitSpec::Text { .. }));
            let any_key = match spec {
                Some(WaitSpec::AnyKey)
                | Some(WaitSpec::EnterKey { .. })
                | Some(WaitSpec::WaitKey)
                | Some(WaitSpec::TimedAnyKey { .. })
                | Some(WaitSpec::TimedWaitKey { .. }) => true,
                Some(WaitSpec::Number { .. }) | Some(WaitSpec::Text { .. }) => false,
                // W19-L2：Void 形态忽略一切提交，仅超时/时钟推进（不消费脚本行）。
                Some(WaitSpec::Void { .. }) => false,
                // exec 在 Site::WaitInput 无 per-pc spec 时兜底 AnyKey（vm.rs:1624-1626）。
                None => true,
                Some(WaitSpec::Click { .. }) => unreachable!("handled above"),
            };

            if any_key {
                // golden RealTurnCapture.kt:304-311：仅空白/Enter 步在 any_key 上被消费。
                if let Some(raw) = script.get(*consumed) {
                    if is_enter_step(raw) {
                        *consumed += 1;
                        return Submission {
                            wait_kind: "any_key",
                            submit: "0".to_string(),
                            submit_via: "int",
                            event: pass_any_key(),
                            extra_events: Vec::new(),
                            script_step: Some(*consumed),
                            consumed: true,
                            auto: false,
                        };
                    }
                }
                // 非空待消费行（如 "9999"）在 any_key 等待上不消费：自动放行。
                return Submission {
                    wait_kind: "any_key",
                    submit: "0".to_string(),
                    submit_via: "int",
                    event: pass_any_key(),
                    extra_events: Vec::new(),
                    script_step: None,
                    consumed: false,
                    auto: true,
                };
            }

            // value 等待（Number/Text）。
            if let Some(raw) = next_raw(script, consumed) {
                let t = raw.trim();
                let n = t.parse::<i64>().ok();
                if is_enter_step(raw) {
                    // 空白/Enter 在 value 等待上 → FeedInt(0)（RealTurnCapture.kt:318-320）。
                    return value_submission(
                        "0".to_string(),
                        "int",
                        InputEvent::Line("0".to_string()),
                        Some(*consumed),
                        true,
                        false,
                    );
                }
                if n.is_none() {
                    // 非数字 → FeedStr(trimmed)。
                    return value_submission(
                        t.to_string(),
                        "str",
                        InputEvent::Line(t.to_string()),
                        Some(*consumed),
                        true,
                        false,
                    );
                }
                let n = n.expect("numeric checked");
                if is_text {
                    // 数字配方落在 STR 等待 → FeedStr(raw)（RealTurnCapture.kt:324-326）。
                    return value_submission(
                        t.to_string(),
                        "str",
                        InputEvent::Line(t.to_string()),
                        Some(*consumed),
                        true,
                        false,
                    );
                }
                // INT 等待 → FeedInt(n)。
                return value_submission(
                    n.to_string(),
                    "int",
                    InputEvent::Line(n.to_string()),
                    Some(*consumed),
                    true,
                    false,
                );
            }

            // 脚本耗尽：auto 提交（golden RealTurnCapture.kt:331-339）。
            if is_text {
                // STR 耗尽 → 空串；用空草稿 Return 直喂 WaitMachine，
                // 绕过 session 对空 Line 的默认串替换（耗尽口径是 ""，不是 def）。
                return value_submission(
                    String::new(),
                    "str",
                    return_press(),
                    None,
                    false,
                    true,
                );
            }
            // INT 耗尽 → 0。
            value_submission(
                "0".to_string(),
                "int",
                InputEvent::Line("0".to_string()),
                None,
                false,
                true,
            )
        }
        WaitKind::Time { .. } => Submission {
            wait_kind: "time",
            submit: String::new(),
            submit_via: "none",
            event: InputEvent::Cancel,
            extra_events: Vec::new(),
            script_step: None,
            consumed: false,
            auto: true,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec_number() -> Option<WaitSpec> {
        Some(WaitSpec::Number {
            min: i64::MIN,
            max: i64::MAX,
            timeout_ms: 0,
        })
    }
    fn spec_text() -> Option<WaitSpec> {
        Some(WaitSpec::Text {
            max_len: 0,
            timeout_ms: 333,
        })
    }
    fn spec_any() -> Option<WaitSpec> {
        Some(WaitSpec::AnyKey)
    }

    #[test]
    fn parse_script_preserves_inner_blanks_and_strips_crlf() {
        let s = parse_script("\"\r\n0\r\n\r\n1\r\n");
        assert_eq!(s.lines, vec!["\"", "0", "", "1"]);
        let s2 = parse_script("\r\n0\r\n999\r\n");
        assert_eq!(s2.lines, vec!["", "0", "999"]);
        assert!(parse_script("").lines.is_empty());
        assert_eq!(parse_script("a").lines, vec!["a"]);
    }

    #[test]
    fn opening_menu_consumes_and_parses_choice() {
        let script = vec!["".to_string(), "0".to_string()];
        let mut consumed = 0;
        let sub = next_submission(WaitKind::OpeningMenu, None, &script, &mut consumed);
        assert_eq!(sub.event, InputEvent::Choice(0));
        assert_eq!(sub.submit, "0");
        assert_eq!(sub.submit_via, "choice");
        assert_eq!(sub.script_step, Some(1));
        assert!(!sub.auto);
        assert_eq!(consumed, 1);
    }

    #[test]
    fn anykey_auto_passes_nonblank_pending_without_consuming() {
        // golden g3：any_key 等待时脚本下一行是 "9999"（非 Enter 步）→ 自动放行、不消费。
        let script = vec!["9999".to_string()];
        let mut consumed = 0;
        let sub = next_submission(WaitKind::Input, spec_any().as_ref(), &script, &mut consumed);
        assert_eq!(sub.wait_kind, "any_key");
        assert!(sub.auto);
        assert!(!sub.consumed);
        assert_eq!(sub.script_step, None);
        assert_eq!(sub.submit, "0");
        assert_eq!(sub.submit_via, "int");
        assert_eq!(consumed, 0);
        assert!(matches!(sub.event, InputEvent::Vm(_)));
    }

    #[test]
    fn anykey_consumes_blank_enter_step() {
        // golden g12：any_key 等待遇到索引 9 的空白脚本行 → 消费（auto=false, script_step=10）。
        let mut script: Vec<String> = (0..10).map(|i| format!("line{i}")).collect();
        script[9] = String::new();
        let mut consumed = 9;
        let sub = next_submission(WaitKind::Input, spec_any().as_ref(), &script, &mut consumed);
        assert_eq!(sub.wait_kind, "any_key");
        assert!(!sub.auto);
        assert!(sub.consumed);
        assert_eq!(sub.script_step, Some(10));
        assert_eq!(consumed, 10);
    }

    #[test]
    fn value_int_consumes_numeric_and_blank_as_zero() {
        let script = vec![" 12 ".to_string(), "".to_string(), "abc".to_string()];
        let mut consumed = 0;
        let num = next_submission(WaitKind::Input, spec_number().as_ref(), &script, &mut consumed);
        assert_eq!(num.wait_kind, "value");
        assert_eq!((num.submit.as_str(), num.submit_via), ("12", "int"));
        assert_eq!(num.script_step, Some(1));
        let blank = next_submission(WaitKind::Input, spec_number().as_ref(), &script, &mut consumed);
        assert_eq!((blank.submit.as_str(), blank.submit_via), ("0", "int"));
        assert_eq!(blank.script_step, Some(2));
        let nonnum = next_submission(WaitKind::Input, spec_number().as_ref(), &script, &mut consumed);
        assert_eq!((nonnum.submit.as_str(), nonnum.submit_via), ("abc", "str"));
        assert_eq!(nonnum.script_step, Some(3));
        assert_eq!(consumed, 3);
    }

    #[test]
    fn value_text_numeric_recipe_is_string() {
        // golden g8：STR 等待收到数字 "1999" → via=str 提交原文。
        let script = vec!["1999".to_string()];
        let mut consumed = 0;
        let sub = next_submission(WaitKind::Input, spec_text().as_ref(), &script, &mut consumed);
        assert_eq!(sub.wait_kind, "value");
        assert_eq!((sub.submit.as_str(), sub.submit_via), ("1999", "str"));
        assert_eq!(sub.script_step, Some(1));
    }

    #[test]
    fn exhausted_value_waits_are_auto_with_spec_default() {
        let script: Vec<String> = vec![];
        let mut consumed = 0;
        let int = next_submission(WaitKind::Input, spec_number().as_ref(), &script, &mut consumed);
        assert!(int.auto);
        assert_eq!(int.script_step, None);
        assert_eq!((int.submit.as_str(), int.submit_via), ("0", "int"));
        let text = next_submission(WaitKind::Input, spec_text().as_ref(), &script, &mut consumed);
        assert!(text.auto);
        assert_eq!(text.script_step, None);
        assert_eq!((text.submit.as_str(), text.submit_via), ("", "str"));
    }

    #[test]
    fn exhausted_anykey_still_auto_passes() {
        let script: Vec<String> = vec![];
        let mut consumed = 0;
        let sub = next_submission(WaitKind::Input, spec_any().as_ref(), &script, &mut consumed);
        assert!(sub.auto);
        assert_eq!(sub.script_step, None);
        assert_eq!(sub.wait_kind, "any_key");
    }
}
