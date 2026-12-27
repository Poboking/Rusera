//! 等待输入状态机（[`WaitState`] / [`WaitMachine`]）与命中区（[`HitRegion`]）。
//!
//! ## 对齐对象
//! 本模块是会话侧的「等待输入」数据面：exec 发出 `Action::AwaitInput` / `Action::AwaitTime`
//! （`rusera-vm-exec/src/dispatch.rs:393,400-403`）等壳层喂输入；壳层把归一后的
//! [`InputEvent`] 喂给本机，按 [`WaitOutcome`] 决定是否恢复执行并把 [`WaitValue`] 写回。
//! 时间一律由外部单调毫秒 `now_ms` 驱动（不吃墙钟，确定性）。
//!
//! ## 状态与 C# / Kotlin 锚
//! - [`WaitState::AnyKey`]：`WAIT` / `WAITANYKEY` 的粗略确认等待。
//!   - 键盘：`InputType.EnterKey` / `AnyKey` 的判定在 `EmueraConsole.cs:324-343`
//!     （非 AnyKey 只认 EnterKey）；`IsWaitAnyKey` `EmueraConsole.cs:346-357`；
//!     `ReadAnyKey` `EmueraConsole.cs:876-895`；`PressEnterKey` `EmueraConsole.cs:1371-1486`。
//!   - 文本：`TextChanged` 在 `IsWaitAnyKey` 时自动提交（`MainWindow.cs:1313-1332`）。
//!   - 键：Return / Escape 直接 `PressEnterKey`（`MainWindow.cs:1407-1423`）；其余不产生文本的键
//!     （方向键等）不触发提交。
//!   - 鼠标：`IsWaitingEnterKey && selectedString == null` 时只认 Left / Right 按下
//!     （Right → `mesSkip: true`，Left → `mesSkip: false`；`MainWindow.cs:806-823`），Middle
//!     不提交。`selectedString`（拖选文本）非空的条件本机不建模，`TODO(verify)`。
//! - [`WaitState::WaitKey`]：通用「等一个键盘键」状态（纯键盘、回传键码）。
//!   - 语义锚：`WAIT` 的 `WaitInput` / `InputType.EnterKey`（`EmueraConsole.cs:858-874`）与
//!     `MainWindow.cs:1400-1410`（Return 提交）。
//!   - 契约里的状态名 `WaitKey` 在 C# 参考与 Kotlin 里都没有同名符号（`WAITKEY` 语句 grep
//!     0 命中），按组长口径落成通用「等键（Enter/任意键）」状态；键码作为 [`WaitValue::Key`]
//!     回传由 exec 接线时选用。`TODO(verify)`：exec 接线后确认是否需要改成「等指定键」。
//! - [`WaitState::Text`]：`INPUTS`（`InputType.StrValue`，`InputType.cs:3-14`）；提交值见
//!   `doInputToEmueraProgram` `EmueraConsole.cs:1190-1204`（空串 → 默认值 /
//!   `process.InputString(str)`）。
//!   - 草稿累积：本机把键事件 `text` / IME 提交的 UTF-16 追加进草稿；Backspace 删一个 code point；
//!     Return 提交草稿。原版文本框的编辑由 WinForms `richTextBox1` / `textBox` 完成
//!     （`MainWindow.cs:1313-1332` 的 `TextChanged` 自动提交；`MainWindow.cs:1424-1431`
//!     吞掉行首 Left/Home/Back 与行尾 Right/End），逐键退格/光标移动的精确行号
//!     `TODO(verify)`；本机是会话层简化，不含选区/光标/历史。
//! - [`WaitState::Number`]：`INPUT`（`InputType.IntValue`，`InputType.cs:3-14`）。
//!   - 解析：`long.TryParse(str, out result)`（`EmueraConsole.cs:1125`）；空串且
//!     `HasDefValue && !IsRunningTimer` 走默认值（`:1120-1123`）；默认值与超时的最终取值由
//!     exec 接线时处理，本机只报 [`WaitOutcome::TimedOut`]。
//!   - 范围 `min..=max` 是会话层校验（原版 `INPUT` 无范围参数，`TODO(verify)`：本状态只做
//!     闭区间校验，超界视为未满足并保留草稿以便改输）。
//!   - 超时：`Timelimit > 0` 才计时（`EmueraConsole.cs:1009`），`ElapsedMilliseconds >= endTime`
//!     触发（`:1013`），`endTimer` 设 `isTimeout` 并 `RunEmueraProgram("")`（`:1040-1082`）。
//!     本机：`timeout_ms > 0` 且 `now_ms.saturating_sub(entered_at_ms) >= timeout_ms` → 超时。
//! - [`WaitState::Click`]：按钮/文本区点击等待。命中区由 present 合成器给定（客户端整数像素、
//!   左上原点、半开矩形 `[x, x+w) × [y, y+h)`；`MouseState.kt:181-185` 的 `inRect` 同为半开）。
//!   只认左键按下（`MainWindow.cs:862-864` 的 `MouseButtons.Left` 分支；鼠标按下统一走
//!   `MainWindow.cs:784-912` 的 `mainPicBox_MouseDown`）。列表顺序即优先级，先命中先得
//!   （由合成器按上层在前排好）。指针位置取最近一次 [`InputEvent::PointerMoved`] 或
//!   [`WaitMachine::set_pointer`]；从未有过位置时点击不命中。
//!   - 原版按钮/文本区点击在 `MainWindow.cs:851-890`：Left/Right/Middle 都可提交，分别把
//!     `RESULT:1` 写 1/2/3（`:862-873`），把 Shift/Ctrl/Alt 修饰写成 `RESULT:2` 位图
//!     （`:874-887`），并清 `inputReq.Timelimit`（`:888`）；命中判定用 `SelectingButton`
//!     + `GetMappedColor`（`:824-829`，命中区与按钮值由 present/session 映射）。
//!   - 本机只回传 `WaitValue::Click(区域 id)` 与 `Left` 门控（会话层简化）；
//!     `TODO(verify)`：是否需扩成三键 + 修饰键 + `RESULT:1`/`RESULT:2` 写回。
//!
//! ## 时间基准
//! `now_ms` 由调用方给（原版 `AndroidInputAdapter.kt:50` 取 `getEventTime()` 的单调毫秒；
//! Rust 壳同样应给单调时钟）。时钟回退（`now_ms < entered_at_ms`）按 0 计，不会立刻超时。
//! 超时判定先于事件处理：到点后的事件不再满足等待，直接 [`WaitOutcome::TimedOut`]。

use crate::event::{ElementState, InputEvent, MouseButton};
use crate::keymap::VirtualKey;

/// 命中区（按钮/可点击文本区），客户端整数像素，左上原点，半开矩形。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct HitRegion {
    /// 命中区 id（点击命中后作为 [`WaitValue::Click`] 回传，由 exec 映射为按钮值/文本）。
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl HitRegion {
    pub const fn new(id: u32, x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { id, x, y, w, h }
    }

    /// 半开矩形命中测试 `[x, x+w) × [y, y+h)`；宽高非正永不命中。
    ///
    /// 用 i64 算边界，避免 `x + w` 在 i32 边界溢出（半开区间与 `MouseState.kt:181-185` 同口径）。
    pub fn contains(&self, px: i32, py: i32) -> bool {
        if self.w <= 0 || self.h <= 0 {
            return false;
        }
        let left = self.x as i64;
        let top = self.y as i64;
        let px = px as i64;
        let py = py as i64;
        px >= left && px < left + self.w as i64 && py >= top && py < top + self.h as i64
    }
}

/// 在命中区列表里找第一个包含 `(px, py)` 的区域（列表顺序 = 优先级）。
pub fn hit_test(regions: &[HitRegion], px: i32, py: i32) -> Option<&HitRegion> {
    regions.iter().find(|r| r.contains(px, py))
}

/// 等待状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaitState {
    /// 任意确认：Return/Escape、产生文本的键、非空 IME 提交、或 Left/Right 按下。
    AnyKey,
    /// `WAIT` / `FORCEWAIT`（C# `InputType.EnterKey`）：只认 Return/Escape、
    /// Left/Right 鼠标按下或触摸；字母等产生文本的键不提交。
    EnterKey,
    /// 文本输入提交：累积 UTF-16 草稿，Return 成立。
    Text,
    /// 数值输入提交：累积草稿，Return 时按 `i64` 解析并校验闭区间 `min..=max`；
    /// `timeout_ms > 0` 时按 `now_ms` 超时。
    Number { min: i64, max: i64, timeout_ms: u64 },
    /// 通用等键：任意键盘键按下成立，回传键码。
    WaitKey,
    /// 命中区点击：左键按下且指针落在某个 [`HitRegion`] 内成立，回传区域 id。
    Click { regions: Vec<HitRegion> },
    /// 通用限时 AnyKey（保留旧状态名）；确认面同 [`WaitState::AnyKey`]。
    TimedAnyKey { timeout_ms: u64 },
    /// `TWAIT` EnterKey 形态（第2参=0）：确认面同 [`WaitState::EnterKey`]，
    /// `timeout_ms > 0` 时到点超时（C# `FunctionIdentifier.cs:814-821`）。
    TimedEnterKey { timeout_ms: u64 },
    /// `TWAIT` Void 形态（第2参!=0）：任何输入都不满足，仅 `timeout_ms` 到点超时
    /// （C# `EmueraConsole.cs:1417-1420` Void 分支直接 return）。
    Void { timeout_ms: u64 },
    /// 通用等键限时形态：确认面同 [`WaitState::WaitKey`]（回传键码），`timeout_ms > 0` 到点超时。
    TimedWaitKey { timeout_ms: u64 },
}

/// 等待成立时交给 exec 的值。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaitValue {
    /// AnyKey 的确认（无负载：空文本 Return/Escape、鼠标、触摸）。
    Ack,
    /// AnyKey 的带文本确认（键事件/IME 自带文本）：文本即键入回显原文
    /// （Kotlin `QueueInputSink.echoTextFor` 的 ANY_KEY/ENTER_KEY 行：取交付原文 `entry.text`）。
    AckText(Vec<u16>),
    /// WaitKey：满足等待的键码。
    Key(VirtualKey),
    /// Text：提交的 UTF-16 文本（可为空串）。
    Text(Vec<u16>),
    /// Number：解析后的整数。
    Number(i64),
    /// Click：命中的命中区 id。
    Click(u32),
}

/// 等待推进的结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaitOutcome {
    /// 仍在等（该事件未满足等待，或尚无等待）。
    Pending,
    /// 已满足并退出等待。
    Satisfied(WaitValue),
    /// `Number` 超时并退出等待。
    TimedOut,
}

#[derive(Clone, Debug)]
struct ActiveWait {
    state: WaitState,
    entered_at_ms: u64,
    draft: Vec<u16>,
}

/// 等待输入状态机（单等待槽）。
///
/// 生命周期：`enter(state, now_ms)` → 若干 `feed(event, now_ms)` / `poll(now_ms)` →
/// 某一刻返回 `Satisfied` / `TimedOut`（回到无等待）。无等待时 `feed` 返回 `Pending` 且只更新指针。
#[derive(Clone, Debug, Default)]
pub struct WaitMachine {
    current: Option<ActiveWait>,
    pointer: Option<(i32, i32)>,
}

impl WaitMachine {
    pub fn new() -> Self {
        Self::default()
    }

    /// 当前等待状态；无等待为 `None`。
    pub fn current(&self) -> Option<&WaitState> {
        self.current.as_ref().map(|a| &a.state)
    }

    pub fn is_waiting(&self) -> bool {
        self.current.is_some()
    }

    /// 最近一次已知指针位置（客户端像素）。
    pub fn pointer(&self) -> Option<(i32, i32)> {
        self.pointer
    }

    /// 壳层可直接同步指针位置（与 `PointerMoved` 事件等价，二者以先到者为准）。
    pub fn set_pointer(&mut self, x: i32, y: i32) {
        self.pointer = Some((x, y));
    }

    /// 进入等待；若已在等待则被新状态替换，草稿清零，指针保留。
    pub fn enter(&mut self, state: WaitState, now_ms: u64) {
        self.current = Some(ActiveWait {
            state,
            entered_at_ms: now_ms,
            draft: Vec::new(),
        });
    }

    /// 取消当前等待，返回被取消的状态（无等待 → `None`）。
    pub fn cancel(&mut self) -> Option<WaitState> {
        self.current.take().map(|a| a.state)
    }

    /// 喂一个归一事件并推进状态机。
    ///
    /// 指针位置总是先更新（即使当前无等待）。超时判定先于事件处理。
    pub fn feed(&mut self, event: &InputEvent, now_ms: u64) -> WaitOutcome {
        if let InputEvent::PointerMoved { x, y } = event {
            self.pointer = Some((*x, *y));
        } else if let InputEvent::Touch {
            phase: crate::event::TouchPhase::Started | crate::event::TouchPhase::Moved,
            x,
            y,
            ..
        } = event
        {
            // 触摸按下/移动等价于指针位置更新；抬起/取消不更新（保留最后位置供命中判定）。
            self.pointer = Some((*x, *y));
        }
        let pointer = self.pointer;
        let Some(active) = self.current.as_mut() else {
            return WaitOutcome::Pending;
        };
        if deadline_passed(&active.state, active.entered_at_ms, now_ms) {
            self.current = None;
            return WaitOutcome::TimedOut;
        }
        if let Some(value) = step(active, event, pointer) {
            self.current = None;
            return WaitOutcome::Satisfied(value);
        }
        WaitOutcome::Pending
    }

    /// 只推进时间（无事件）；`Number`/`TimedAnyKey`/`TimedWaitKey`/`Void` 带 `timeout_ms > 0` 会超时。
    pub fn poll(&mut self, now_ms: u64) -> WaitOutcome {
        let Some(active) = self.current.as_ref() else {
            return WaitOutcome::Pending;
        };
        if deadline_passed(&active.state, active.entered_at_ms, now_ms) {
            self.current = None;
            return WaitOutcome::TimedOut;
        }
        WaitOutcome::Pending
    }
}

/// 超时判据：`Number` / 限时确认态 / `TimedWaitKey` / `Void` 且 `timeout_ms > 0`；
/// `elapsed >= timeout_ms`（`EmueraConsole.cs:1009,1013`）。
fn deadline_passed(state: &WaitState, entered_at_ms: u64, now_ms: u64) -> bool {
    let timeout_ms = match state {
        WaitState::Number { timeout_ms, .. }
        | WaitState::TimedAnyKey { timeout_ms }
        | WaitState::TimedEnterKey { timeout_ms }
        | WaitState::TimedWaitKey { timeout_ms }
        | WaitState::Void { timeout_ms } => *timeout_ms,
        _ => 0,
    };
    timeout_ms > 0 && now_ms.saturating_sub(entered_at_ms) >= timeout_ms
}

/// 删掉 UTF-16 草稿末尾的一个 code point（低代理项连同其前的高代理项一起删）。
fn pop_last_code_point(draft: &mut Vec<u16>) {
    if let Some(last) = draft.pop() {
        if (0xDC00..=0xDFFF).contains(&last) {
            if let Some(&prev) = draft.last() {
                if (0xD800..=0xDBFF).contains(&prev) {
                    draft.pop();
                }
            }
        }
    }
}

/// 草稿 → 整数：UTF-16 解码 + 去首尾空白 + `i64` 解析（对齐 `long.TryParse` 的整数语法）。
fn parse_number(draft: &[u16]) -> Option<i64> {
    let s = String::from_utf16(draft).ok()?;
    s.trim().parse::<i64>().ok()
}

/// 状态机单步：返回 `Some(value)` 表示满足等待。
fn step(
    active: &mut ActiveWait,
    event: &InputEvent,
    pointer: Option<(i32, i32)>,
) -> Option<WaitValue> {
    match &active.state {
        WaitState::AnyKey | WaitState::TimedAnyKey { .. } => step_anykey(event),
        WaitState::EnterKey | WaitState::TimedEnterKey { .. } => step_enterkey(event),
        WaitState::WaitKey | WaitState::TimedWaitKey { .. } => step_waitkey(event),
        // TWAIT Void 形态：任何输入都不满足，只等 deadline（C# EmueraConsole.cs:1417-1420）。
        WaitState::Void { .. } => None,
        WaitState::Text => match event {
            InputEvent::Key(k) if k.state == ElementState::Pressed => {
                if k.key == VirtualKey::RETURN {
                    Some(WaitValue::Text(std::mem::take(&mut active.draft)))
                } else if k.key == VirtualKey::BACK {
                    pop_last_code_point(&mut active.draft);
                    None
                } else {
                    active.draft.extend_from_slice(&k.text);
                    None
                }
            }
            InputEvent::ImeCommit { text } => {
                active.draft.extend_from_slice(text);
                None
            }
            _ => None,
        },
        WaitState::Number { min, max, .. } => match event {
            InputEvent::Key(k) if k.state == ElementState::Pressed => {
                if k.key == VirtualKey::RETURN {
                    match parse_number(&active.draft) {
                        Some(v) if v >= *min && v <= *max => Some(WaitValue::Number(v)),
                        // 解析失败或越界：留在等待，保留草稿（不静默改写用户输入）。
                        _ => None,
                    }
                } else if k.key == VirtualKey::BACK {
                    pop_last_code_point(&mut active.draft);
                    None
                } else {
                    active.draft.extend_from_slice(&k.text);
                    None
                }
            }
            InputEvent::ImeCommit { text } => {
                active.draft.extend_from_slice(text);
                None
            }
            _ => None,
        },
        WaitState::Click { regions } => match event {
            InputEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
            } => {
                let (px, py) = pointer?;
                hit_test(regions, px, py).map(|r| WaitValue::Click(r.id))
            }
            // 触摸点按命中区域：与左键同口径，回传区域 id。
            InputEvent::Touch {
                phase: crate::event::TouchPhase::Started,
                ..
            } => {
                let (px, py) = pointer?;
                hit_test(regions, px, py).map(|r| WaitValue::Click(r.id))
            }
            _ => None,
        },
    }
}

/// AnyKey / TimedAnyKey 共用确认面：Return/Escape 作为无负载确认（忽略键盘布局
/// 附带的 `"\r"` 等文本）、其余产生文本的键/非空 IME 提交回传 `AckText`、
/// Left/Right 按下或触摸点按（`MainWindow.cs:1313-1332, :1400-1410`）。
fn step_anykey(event: &InputEvent) -> Option<WaitValue> {
    match event {
        InputEvent::Key(k) if k.state == ElementState::Pressed => {
            if k.key == VirtualKey::RETURN || k.key == VirtualKey::ESCAPE {
                Some(WaitValue::Ack)
            } else if !k.text.is_empty() {
                Some(WaitValue::AckText(k.text.clone()))
            } else {
                None
            }
        }
        InputEvent::ImeCommit { text } if !text.is_empty() => {
            Some(WaitValue::AckText(text.clone()))
        }
        InputEvent::MouseInput {
            state: ElementState::Pressed,
            button: MouseButton::Left | MouseButton::Right,
        } => Some(WaitValue::Ack),
        // 触摸按下（手指点按）等价于左键确认；抬起/移动不满足。
        InputEvent::Touch {
            phase: crate::event::TouchPhase::Started,
            ..
        } => Some(WaitValue::Ack),
        _ => None,
    }
}

/// 无状态 AnyKey 确认判定：直接复用 [`step_anykey`] 单一真值表，供会话层筛选确认事件，
/// 无需为一次纯函数判断构造/进入 `WaitMachine`。
pub fn any_key_confirms(event: &InputEvent) -> bool {
    step_anykey(event).is_some()
}

/// EnterKey / TimedEnterKey 共用确认面（C# `InputType.EnterKey`）：只认 Return/Escape、
/// Left/Right 鼠标或触摸；不消费字母键，不把按键文本带入 Ack。
fn step_enterkey(event: &InputEvent) -> Option<WaitValue> {
    match event {
        InputEvent::Key(k)
            if k.state == ElementState::Pressed
                && (k.key == VirtualKey::RETURN || k.key == VirtualKey::ESCAPE) =>
        {
            Some(WaitValue::Ack)
        }
        InputEvent::MouseInput {
            state: ElementState::Pressed,
            button: MouseButton::Left | MouseButton::Right,
        } => Some(WaitValue::Ack),
        InputEvent::Touch {
            phase: crate::event::TouchPhase::Started,
            ..
        } => Some(WaitValue::Ack),
        _ => None,
    }
}

/// WaitKey / TimedWaitKey 共用：任意键盘按下成立并回传键码。
fn step_waitkey(event: &InputEvent) -> Option<WaitValue> {
    match event {
        InputEvent::Key(k) if k.state == ElementState::Pressed => Some(WaitValue::Key(k.key)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::Modifiers;

    fn units(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn key(vk: u8, state: ElementState, text: &str) -> InputEvent {
        InputEvent::Key(crate::event::KeyEvent {
            key: VirtualKey::from_u8(vk),
            modifiers: Modifiers::NONE,
            state,
            text: units(text),
            repeat: false,
        })
    }

    fn press(vk: u8) -> InputEvent {
        key(vk, ElementState::Pressed, "")
    }

    fn press_text(vk: u8, text: &str) -> InputEvent {
        key(vk, ElementState::Pressed, text)
    }

    fn mouse(state: ElementState, button: MouseButton) -> InputEvent {
        InputEvent::MouseInput { state, button }
    }

    fn move_to(x: i32, y: i32) -> InputEvent {
        InputEvent::PointerMoved { x, y }
    }

    fn click_wait(regions: &[HitRegion]) -> WaitState {
        WaitState::Click {
            regions: regions.to_vec(),
        }
    }

    #[test]
    fn anykey_acceptance_table() {
        let ack = Some(WaitValue::Ack);
        let cases: Vec<(&str, InputEvent, Option<WaitValue>)> = vec![
            ("Return 按下（空文本）", press(0x0D), ack.clone()),
            ("Escape 按下", press(0x1B), ack.clone()),
            (
                "字母 A 带文本 a",
                press_text(0x41, "a"),
                Some(WaitValue::AckText(units("a"))),
            ),
            ("字母 A 无文本", press(0x41), None),
            ("Shift 按下（修饰键无文本）", press(0x10), None),
            (
                "Return 抬起",
                key(0x0D, ElementState::Released, "\r"),
                None,
            ),
            (
                "IME 提交非空",
                InputEvent::ImeCommit { text: vec![0x3042] },
                Some(WaitValue::AckText(vec![0x3042])),
            ),
            (
                "IME 提交空串",
                InputEvent::ImeCommit { text: vec![] },
                None,
            ),
            (
                "左键按下",
                mouse(ElementState::Pressed, MouseButton::Left),
                ack.clone(),
            ),
            (
                "右键按下",
                mouse(ElementState::Pressed, MouseButton::Right),
                ack.clone(),
            ),
            (
                "中键按下",
                mouse(ElementState::Pressed, MouseButton::Middle),
                None,
            ),
            (
                "Back 侧键按下",
                mouse(ElementState::Pressed, MouseButton::Back),
                None,
            ),
            (
                "Other 按键按下",
                mouse(ElementState::Pressed, MouseButton::Other(1)),
                None,
            ),
            (
                "左键抬起",
                mouse(ElementState::Released, MouseButton::Left),
                None,
            ),
            ("指针移动", move_to(3, 4), None),
            (
                "滚轮",
                InputEvent::Wheel {
                    delta_x: 0.0,
                    delta_y: 1.0,
                    unit: crate::event::WheelUnit::Line,
                },
                None,
            ),
            (
                "窗口尺寸",
                InputEvent::Resized {
                    width: 10,
                    height: 10,
                },
                None,
            ),
        ];
        for (name, ev, want) in cases {
            let mut m = WaitMachine::new();
            m.enter(WaitState::AnyKey, 0);
            let out = m.feed(&ev, 0);
            match want {
                Some(v) => {
                    assert_eq!(out, WaitOutcome::Satisfied(v), "{name}");
                    assert!(!m.is_waiting(), "{name}: 满足后应退出等待");
                }
                None => {
                    assert_eq!(out, WaitOutcome::Pending, "{name}");
                    assert!(m.is_waiting(), "{name}: 未满足应继续等待");
                }
            }
        }
    }

    #[test]
    fn waitkey_accepts_only_keyboard_presses() {
        // 任意键按下（含修饰键、无文本）→ 回传键码
        let mut m = WaitMachine::new();
        m.enter(WaitState::WaitKey, 0);
        assert_eq!(
            m.feed(&press(0x41), 0),
            WaitOutcome::Satisfied(WaitValue::Key(VirtualKey::from_u8(0x41)))
        );
        m.enter(WaitState::WaitKey, 10);
        assert_eq!(
            m.feed(&press(0x10), 10),
            WaitOutcome::Satisfied(WaitValue::Key(VirtualKey::from_u8(0x10)))
        );
        // 其余事件不满足
        let pending_cases: [(&str, InputEvent); 5] = [
            ("按键抬起", key(0x41, ElementState::Released, "a")),
            ("IME 提交", InputEvent::ImeCommit { text: vec![0x41] }),
            ("左键按下", mouse(ElementState::Pressed, MouseButton::Left)),
            ("指针移动", move_to(1, 1)),
            (
                "窗口尺寸",
                InputEvent::Resized {
                    width: 5,
                    height: 5,
                },
            ),
        ];
        for (name, ev) in pending_cases {
            m.enter(WaitState::WaitKey, 20);
            assert_eq!(m.feed(&ev, 20), WaitOutcome::Pending, "{name}");
            assert!(m.is_waiting(), "{name}");
        }
    }

    #[test]
    fn text_accumulates_and_return_submits_utf16() {
        let mut m = WaitMachine::new();
        m.enter(WaitState::Text, 0);
        assert_eq!(m.feed(&press_text(0x41, "A"), 0), WaitOutcome::Pending);
        assert_eq!(m.feed(&press_text(0x42, "b"), 0), WaitOutcome::Pending);
        assert_eq!(
            m.feed(&InputEvent::ImeCommit { text: units("あ") }, 0),
            WaitOutcome::Pending
        );
        // 退格删掉「あ」一个 code point
        assert_eq!(m.feed(&press(0x08), 0), WaitOutcome::Pending);
        assert_eq!(m.feed(&press_text(0x43, "C"), 0), WaitOutcome::Pending);
        // Return 事件自带 "\r" 文本也必须优先作为提交键，不能追加进草稿
        assert_eq!(
            m.feed(&press_text(0x0D, "\r"), 0),
            WaitOutcome::Satisfied(WaitValue::Text(units("AbC")))
        );
        assert!(!m.is_waiting());
    }

    #[test]
    fn text_backspace_removes_astral_as_one_code_point() {
        let mut m = WaitMachine::new();
        m.enter(WaitState::Text, 0);
        assert_eq!(
            m.feed(
                &InputEvent::ImeCommit {
                    text: units("😀")
                },
                0
            ),
            WaitOutcome::Pending
        );
        assert_eq!(m.feed(&press(0x08), 0), WaitOutcome::Pending);
        // 已空再退格不越界
        assert_eq!(m.feed(&press(0x08), 0), WaitOutcome::Pending);
        assert_eq!(m.feed(&press_text(0x41, "x"), 0), WaitOutcome::Pending);
        assert_eq!(
            m.feed(&press(0x0D), 0),
            WaitOutcome::Satisfied(WaitValue::Text(units("x")))
        );
    }

    #[test]
    fn text_empty_draft_submits_empty_text() {
        let mut m = WaitMachine::new();
        m.enter(WaitState::Text, 0);
        assert_eq!(
            m.feed(&press(0x0D), 0),
            WaitOutcome::Satisfied(WaitValue::Text(Vec::new()))
        );
        // 鼠标与滚轮不影响文本草稿
        m.enter(WaitState::Text, 0);
        assert_eq!(
            m.feed(&mouse(ElementState::Pressed, MouseButton::Left), 0),
            WaitOutcome::Pending
        );
        assert_eq!(
            m.feed(
                &InputEvent::Resized {
                    width: 1,
                    height: 1
                },
                0
            ),
            WaitOutcome::Pending
        );
        assert_eq!(m.feed(&press_text(0x41, "y"), 0), WaitOutcome::Pending);
        assert_eq!(
            m.feed(&press(0x0D), 0),
            WaitOutcome::Satisfied(WaitValue::Text(units("y")))
        );
    }

    #[test]
    fn number_submits_parsed_value_with_trim_and_sign() {
        // 缺省范围外不设限时用 i64 全域；这里给 0..=100
        let mut m = WaitMachine::new();
        m.enter(
            WaitState::Number {
                min: 0,
                max: 100,
                timeout_ms: 0,
            },
            0,
        );
        for ch in [" ", "1", "5", " "] {
            assert_eq!(m.feed(&press_text(0x31, ch), 0), WaitOutcome::Pending);
        }
        assert_eq!(
            m.feed(&press_text(0x0D, "\r"), 0),
            WaitOutcome::Satisfied(WaitValue::Number(15))
        );

        // 带正号
        m.enter(
            WaitState::Number {
                min: i64::MIN,
                max: i64::MAX,
                timeout_ms: 0,
            },
            0,
        );
        assert_eq!(m.feed(&press_text(0x30, "+"), 0), WaitOutcome::Pending);
        assert_eq!(m.feed(&press_text(0x31, "12"), 0), WaitOutcome::Pending);
        assert_eq!(
            m.feed(&press(0x0D), 0),
            WaitOutcome::Satisfied(WaitValue::Number(12))
        );

        // 负号
        m.enter(
            WaitState::Number {
                min: -100,
                max: 100,
                timeout_ms: 0,
            },
            0,
        );
        assert_eq!(m.feed(&press_text(0x30, "-"), 0), WaitOutcome::Pending);
        assert_eq!(m.feed(&press_text(0x35, "5"), 0), WaitOutcome::Pending);
        assert_eq!(
            m.feed(&press(0x0D), 0),
            WaitOutcome::Satisfied(WaitValue::Number(-5))
        );
    }

    #[test]
    fn number_rejects_out_of_range_and_unparsable_then_allows_edit() {
        // 低于下界：留在等待（不满足），退格改输后可成立
        let mut m = WaitMachine::new();
        m.enter(
            WaitState::Number {
                min: 10,
                max: 20,
                timeout_ms: 0,
            },
            0,
        );
        assert_eq!(m.feed(&press_text(0x39, "9"), 0), WaitOutcome::Pending);
        assert_eq!(m.feed(&press(0x0D), 0), WaitOutcome::Pending);
        assert!(m.is_waiting(), "越界提交不应满足");
        assert_eq!(m.feed(&press(0x08), 0), WaitOutcome::Pending);
        assert_eq!(m.feed(&press_text(0x31, "10"), 0), WaitOutcome::Pending);
        // 下界闭区间：10 成立
        assert_eq!(
            m.feed(&press(0x0D), 0),
            WaitOutcome::Satisfied(WaitValue::Number(10))
        );

        // 高于上界：21 不成立；退格后补 0 变 20 成立（上界闭区间）
        m.enter(
            WaitState::Number {
                min: 10,
                max: 20,
                timeout_ms: 0,
            },
            0,
        );
        assert_eq!(m.feed(&press_text(0x32, "2"), 0), WaitOutcome::Pending);
        assert_eq!(m.feed(&press_text(0x31, "1"), 0), WaitOutcome::Pending);
        assert_eq!(m.feed(&press(0x0D), 0), WaitOutcome::Pending);
        assert_eq!(m.feed(&press(0x08), 0), WaitOutcome::Pending);
        assert_eq!(m.feed(&press_text(0x30, "0"), 0), WaitOutcome::Pending);
        assert_eq!(
            m.feed(&press(0x0D), 0),
            WaitOutcome::Satisfied(WaitValue::Number(20))
        );

        // 不可解析：留在等待，草稿保留（退格清掉再输）
        m.enter(
            WaitState::Number {
                min: 10,
                max: 20,
                timeout_ms: 0,
            },
            0,
        );
        for ch in ["a", "b", "c"] {
            assert_eq!(m.feed(&press_text(0x41, ch), 0), WaitOutcome::Pending);
        }
        assert_eq!(m.feed(&press(0x0D), 0), WaitOutcome::Pending);
        for _ in 0..3 {
            assert_eq!(m.feed(&press(0x08), 0), WaitOutcome::Pending);
        }
        assert_eq!(m.feed(&press_text(0x31, "12"), 0), WaitOutcome::Pending);
        assert_eq!(
            m.feed(&press(0x0D), 0),
            WaitOutcome::Satisfied(WaitValue::Number(12))
        );
    }

    #[test]
    fn number_timeout_is_driven_by_now_ms() {
        let mut m = WaitMachine::new();
        m.enter(
            WaitState::Number {
                min: 0,
                max: 10,
                timeout_ms: 500,
            },
            1000,
        );
        assert_eq!(m.poll(1499), WaitOutcome::Pending);
        assert_eq!(m.feed(&press_text(0x35, "5"), 1499), WaitOutcome::Pending);
        assert_eq!(m.poll(1500), WaitOutcome::TimedOut);
        assert!(!m.is_waiting(), "超时后退出等待");
        // 超时后的事件不再能成立旧等待
        assert_eq!(m.feed(&press(0x0D), 1501), WaitOutcome::Pending);

        // 超时判定先于事件处理：到点那一拍到达的 Return 也按超时处理
        m.enter(
            WaitState::Number {
                min: 0,
                max: 10,
                timeout_ms: 500,
            },
            2000,
        );
        assert_eq!(m.feed(&press_text(0x35, "5"), 2000), WaitOutcome::Pending);
        assert_eq!(m.feed(&press(0x0D), 2500), WaitOutcome::TimedOut);
    }

    #[test]
    fn number_timeout_zero_never_times_out_and_clock_backwards_is_safe() {
        let mut m = WaitMachine::new();
        m.enter(
            WaitState::Number {
                min: 0,
                max: 10,
                timeout_ms: 0,
            },
            0,
        );
        assert_eq!(m.poll(1_000_000), WaitOutcome::Pending);
        assert_eq!(
            m.feed(&press_text(0x35, "5"), 1_000_001),
            WaitOutcome::Pending
        );
        assert_eq!(
            m.feed(&press(0x0D), 1_000_002),
            WaitOutcome::Satisfied(WaitValue::Number(5))
        );

        // now_ms 回退（< entered_at）按 0 计，不会误超时
        m.enter(
            WaitState::Number {
                min: 0,
                max: 10,
                timeout_ms: 100,
            },
            1000,
        );
        assert_eq!(m.poll(500), WaitOutcome::Pending);
        assert_eq!(m.poll(1099), WaitOutcome::Pending);
        assert_eq!(m.poll(1100), WaitOutcome::TimedOut);
    }

    #[test]
    fn non_number_states_never_time_out_on_poll() {
        for state in [
            WaitState::AnyKey,
            WaitState::Text,
            WaitState::WaitKey,
            click_wait(&[HitRegion::new(1, 0, 0, 10, 10)]),
        ] {
            let mut m = WaitMachine::new();
            m.enter(state.clone(), 0);
            assert_eq!(m.poll(u64::MAX), WaitOutcome::Pending, "{state:?}");
            assert_eq!(m.current(), Some(&state));
        }
    }

    #[test]
    fn click_hits_first_region_in_list_order() {
        let regions = vec![
            HitRegion::new(7, 0, 0, 10, 10),
            HitRegion::new(8, 10, 0, 10, 10),
            // 与 7 重叠：列表顺序在后者优先，但 7 在前所以先中 7
            HitRegion::new(9, 0, 0, 10, 10),
        ];
        let mut m = WaitMachine::new();
        m.enter(click_wait(&regions), 0);
        assert_eq!(m.feed(&move_to(0, 0), 0), WaitOutcome::Pending);
        assert_eq!(
            m.feed(&mouse(ElementState::Pressed, MouseButton::Left), 0),
            WaitOutcome::Satisfied(WaitValue::Click(7))
        );

        // 命中边界：区域 8 的左沿 x=10（区域 7 的半开右沿之外）
        m.enter(click_wait(&regions), 10);
        assert_eq!(m.feed(&move_to(10, 0), 10), WaitOutcome::Pending);
        assert_eq!(
            m.feed(&mouse(ElementState::Pressed, MouseButton::Left), 10),
            WaitOutcome::Satisfied(WaitValue::Click(8))
        );

        // 区域 8 右沿 x=20 不命中
        m.enter(click_wait(&regions), 20);
        assert_eq!(m.feed(&move_to(20, 0), 20), WaitOutcome::Pending);
        assert_eq!(
            m.feed(&mouse(ElementState::Pressed, MouseButton::Left), 20),
            WaitOutcome::Pending
        );
        assert!(m.is_waiting());
    }

    #[test]
    fn click_requires_known_pointer_left_button_and_press_edge() {
        let regions = vec![HitRegion::new(1, 0, 0, 10, 10)];
        // 从未有过指针位置：点击不命中
        let mut m = WaitMachine::new();
        m.enter(click_wait(&regions), 0);
        assert_eq!(
            m.feed(&mouse(ElementState::Pressed, MouseButton::Left), 0),
            WaitOutcome::Pending
        );
        assert_eq!(m.pointer(), None);

        // 指针位置设定后：非左键/抬起不满足，左键按下成立
        m.set_pointer(5, 5);
        assert_eq!(m.pointer(), Some((5, 5)));
        assert_eq!(
            m.feed(&mouse(ElementState::Pressed, MouseButton::Right), 0),
            WaitOutcome::Pending
        );
        assert_eq!(
            m.feed(&mouse(ElementState::Pressed, MouseButton::Middle), 0),
            WaitOutcome::Pending
        );
        assert_eq!(
            m.feed(&mouse(ElementState::Released, MouseButton::Left), 0),
            WaitOutcome::Pending
        );
        assert_eq!(
            m.feed(&mouse(ElementState::Pressed, MouseButton::Left), 0),
            WaitOutcome::Satisfied(WaitValue::Click(1))
        );

        // 指针跨等待保留：再次进入 Click 后不需要新的 PointerMoved
        m.enter(click_wait(&regions), 100);
        assert_eq!(m.pointer(), Some((5, 5)));
        assert_eq!(
            m.feed(&mouse(ElementState::Pressed, MouseButton::Left), 100),
            WaitOutcome::Satisfied(WaitValue::Click(1))
        );
    }

    #[test]
    fn click_outside_all_regions_stays_pending_until_pointer_moves_in() {
        let regions = vec![HitRegion::new(3, 10, 10, 5, 5)];
        let mut m = WaitMachine::new();
        m.enter(click_wait(&regions), 0);
        assert_eq!(m.feed(&move_to(0, 0), 0), WaitOutcome::Pending);
        assert_eq!(
            m.feed(&mouse(ElementState::Pressed, MouseButton::Left), 0),
            WaitOutcome::Pending
        );
        assert!(m.is_waiting());
        // 未按抬起前的移动仍更新指针；按下在区域外也不满足
        assert_eq!(m.feed(&move_to(12, 13), 0), WaitOutcome::Pending);
        assert_eq!(
            m.feed(&mouse(ElementState::Pressed, MouseButton::Left), 0),
            WaitOutcome::Satisfied(WaitValue::Click(3))
        );
    }

    #[test]
    fn hit_test_half_open_non_positive_and_overflow_safe() {
        let r = HitRegion::new(1, 0, 0, 10, 10);
        let cases: &[(i32, i32, bool)] = &[
            (0, 0, true),
            (9, 9, true),
            (10, 0, false),
            (0, 10, false),
            (-1, 0, false),
            (0, -1, false),
        ];
        for (x, y, ok) in cases {
            assert_eq!(r.contains(*x, *y), *ok, "({x},{y})");
        }
        // 负原点
        let neg = HitRegion::new(2, -5, -5, 5, 5);
        assert!(neg.contains(-5, -5));
        assert!(neg.contains(-1, -1));
        assert!(!neg.contains(0, -5));
        assert!(!neg.contains(-5, 0));
        // 非正宽高永不命中
        assert!(!HitRegion::new(3, 0, 0, 0, 10).contains(0, 0));
        assert!(!HitRegion::new(3, 0, 0, 10, 0).contains(0, 0));
        assert!(!HitRegion::new(3, 0, 0, -1, 10).contains(0, 0));
        assert!(!HitRegion::new(3, 0, 0, 10, -1).contains(0, 0));
        // i32 边界：x + w 溢出按 i64 计算，不被截断成负数
        let huge = HitRegion::new(4, i32::MAX - 5, 0, 10, 10);
        assert!(huge.contains(i32::MAX, 0));
        let min = HitRegion::new(5, i32::MIN, 0, 5, 5);
        assert!(min.contains(i32::MIN, 0));
        assert!(!min.contains(i32::MIN + 5, 0));
        // 列表命中：先到先得
        let list = vec![
            HitRegion::new(10, 0, 0, 5, 5),
            HitRegion::new(11, 0, 0, 5, 5),
        ];
        assert_eq!(hit_test(&list, 1, 1).map(|r| r.id), Some(10));
        assert_eq!(hit_test(&list, 9, 9), None);
    }

    #[test]
    fn enter_replaces_wait_and_resets_draft() {
        let mut m = WaitMachine::new();
        m.enter(WaitState::Text, 0);
        assert_eq!(m.feed(&press_text(0x39, "99"), 0), WaitOutcome::Pending);
        // 换状态：旧草稿清零、计时起点重置
        m.enter(
            WaitState::Number {
                min: 1,
                max: 5,
                timeout_ms: 0,
            },
            100,
        );
        assert_eq!(m.feed(&press_text(0x33, "3"), 100), WaitOutcome::Pending);
        assert_eq!(
            m.feed(&press(0x0D), 100),
            WaitOutcome::Satisfied(WaitValue::Number(3))
        );
    }

    #[test]
    fn cancel_and_feed_without_wait() {
        let mut m = WaitMachine::new();
        assert_eq!(m.feed(&press(0x0D), 0), WaitOutcome::Pending);
        assert_eq!(m.current(), None);
        assert_eq!(m.cancel(), None);

        m.enter(WaitState::AnyKey, 0);
        assert_eq!(m.cancel(), Some(WaitState::AnyKey));
        assert!(!m.is_waiting());
        assert_eq!(m.feed(&press(0x0D), 0), WaitOutcome::Pending);

        // 无等待时 PointerMoved 仍更新指针
        assert_eq!(m.feed(&move_to(7, 8), 0), WaitOutcome::Pending);
        assert_eq!(m.pointer(), Some((7, 8)));
    }

    #[test]
    fn touch_start_confirms_anykey_and_clicks_region() {
        use crate::event::TouchPhase;
        let touch = |phase: TouchPhase, x: i32, y: i32| InputEvent::Touch {
            phase,
            id: 0,
            x,
            y,
        };

        // AnyKey：触摸按下即 Ack；抬起/移动不满足。
        let mut m = WaitMachine::new();
        m.enter(WaitState::AnyKey, 0);
        assert_eq!(
            m.feed(&touch(TouchPhase::Started, 10, 10), 0),
            WaitOutcome::Satisfied(WaitValue::Ack)
        );
        m.enter(WaitState::AnyKey, 1);
        assert_eq!(m.feed(&touch(TouchPhase::Ended, 10, 10), 1), WaitOutcome::Pending);

        // Click：触摸点按命中区域回传 id；区域外不满足。
        let regions = vec![HitRegion::new(3, 0, 0, 10, 10)];
        let mut m = WaitMachine::new();
        m.enter(WaitState::Click { regions: regions.clone() }, 0);
        assert_eq!(
            m.feed(&touch(TouchPhase::Started, 5, 5), 0),
            WaitOutcome::Satisfied(WaitValue::Click(3))
        );

        let mut m = WaitMachine::new();
        m.enter(WaitState::Click { regions }, 0);
        assert_eq!(
            m.feed(&touch(TouchPhase::Started, 20, 20), 0),
            WaitOutcome::Pending
        );
    }

    // ---------- W19-L2：TWAIT 限时形态（TimedAnyKey / Void / TimedWaitKey） ----------

    #[test]
    fn w19_l2_timed_anykey_submits_and_times_out() {
        // EnterKey 形态：确认面同 AnyKey（Return 提交）。
        let mut m = WaitMachine::new();
        m.enter(WaitState::TimedAnyKey { timeout_ms: 100 }, 0);
        assert_eq!(m.feed(&press(0x0D), 10), WaitOutcome::Satisfied(WaitValue::Ack));
        assert!(!m.is_waiting());

        // 无事件到点超时。
        let mut m = WaitMachine::new();
        m.enter(WaitState::TimedAnyKey { timeout_ms: 100 }, 0);
        assert_eq!(m.poll(99), WaitOutcome::Pending);
        assert_eq!(m.poll(100), WaitOutcome::TimedOut);
        assert!(!m.is_waiting());
    }

    #[test]
    fn w19_l2_void_ignores_all_input_and_times_out() {
        let mut m = WaitMachine::new();
        m.enter(WaitState::Void { timeout_ms: 50 }, 0);
        // 键盘 / 鼠标 / 触摸均不满足。
        assert_eq!(m.feed(&press(0x0D), 10), WaitOutcome::Pending);
        assert_eq!(
            m.feed(&mouse(ElementState::Pressed, MouseButton::Left), 20),
            WaitOutcome::Pending
        );
        assert_eq!(m.poll(49), WaitOutcome::Pending);
        assert_eq!(m.poll(50), WaitOutcome::TimedOut);
    }

    #[test]
    fn w19_l2_timed_waitkey_returns_code_and_times_out() {
        let mut m = WaitMachine::new();
        m.enter(WaitState::TimedWaitKey { timeout_ms: 100 }, 0);
        assert_eq!(
            m.feed(&press(0x41), 10),
            WaitOutcome::Satisfied(WaitValue::Key(VirtualKey::LETTER_A))
        );

        let mut m = WaitMachine::new();
        m.enter(WaitState::TimedWaitKey { timeout_ms: 100 }, 0);
        assert_eq!(m.poll(100), WaitOutcome::TimedOut);
    }

    #[test]
    fn anykey_return_and_escape_ignore_carried_text() {
        for (vk, text) in [(0x0D, "\r"), (0x1B, "x")] {
            let mut m = WaitMachine::new();
            m.enter(WaitState::AnyKey, 0);
            assert_eq!(
                m.feed(&press_text(vk, text), 0),
                WaitOutcome::Satisfied(WaitValue::Ack),
                "confirm key must not echo its payload"
            );
        }
        let mut m = WaitMachine::new();
        m.enter(WaitState::AnyKey, 0);
        assert_eq!(
            m.feed(&press_text(0x41, "a"), 0),
            WaitOutcome::Satisfied(WaitValue::AckText(units("a")))
        );
    }

    #[test]
    fn enterkey_accepts_confirmation_only_while_anykey_accepts_text() {
        for (name, ev) in [
            ("letter with text", press_text(0x41, "a")),
            ("letter without text", press(0x41)),
            ("IME commit", InputEvent::ImeCommit { text: units("あ") }),
            ("middle mouse", mouse(ElementState::Pressed, MouseButton::Middle)),
        ] {
            let mut m = WaitMachine::new();
            m.enter(WaitState::EnterKey, 0);
            assert_eq!(m.feed(&ev, 0), WaitOutcome::Pending, "{name}");
            assert!(m.is_waiting(), "{name}");
        }
        for (name, ev) in [
            ("Return with carriage text", press_text(0x0D, "\r")),
            ("Escape", press_text(0x1B, "x")),
            ("left mouse", mouse(ElementState::Pressed, MouseButton::Left)),
            ("right mouse", mouse(ElementState::Pressed, MouseButton::Right)),
            (
                "touch",
                InputEvent::Touch {
                    phase: crate::event::TouchPhase::Started,
                    id: 1,
                    x: 0,
                    y: 0,
                },
            ),
        ] {
            let mut m = WaitMachine::new();
            m.enter(WaitState::EnterKey, 0);
            assert_eq!(
                m.feed(&ev, 0),
                WaitOutcome::Satisfied(WaitValue::Ack),
                "{name}"
            );
        }

        let mut m = WaitMachine::new();
        m.enter(WaitState::TimedEnterKey { timeout_ms: 100 }, 0);
        assert_eq!(m.feed(&press_text(0x41, "a"), 10), WaitOutcome::Pending);
        assert_eq!(m.poll(100), WaitOutcome::TimedOut);
    }

    #[test]
    fn any_key_confirms_is_stateless_same_predicate_as_wait_machine() {
        assert!(any_key_confirms(&press_text(0x41, "a")), "文本键确认");
        let touch = |phase| InputEvent::Touch { phase, id: 1, x: 1, y: 1 };
        assert!(any_key_confirms(&touch(crate::event::TouchPhase::Started)));
        assert!(!any_key_confirms(&touch(crate::event::TouchPhase::Ended)));
        assert!(!any_key_confirms(&InputEvent::ImeCommit { text: Vec::new() }));
    }
}
