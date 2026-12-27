//! 与 winit 无关的原始事件（[`RawInputEvent`]）与归一后的 [`InputEvent`]。
//!
//! 分工：桌面壳 / Android 壳负责把 winit `WindowEvent`、Android `KeyEvent`、IME 组合事件等
//! 转成这里的 [`RawInputEvent`]（命名对齐 winit 0.30：`PhysicalKey::Code(KeyCode)`、
//! `ElementState`、`MouseButton`、`MouseScrollDelta` 形状的 [`RawWheelDelta`]，
//! 但**不依赖 winit**）。本 crate 的 `from_*` 是归一入口：键码经 [`crate::keymap`] 的
//! 真值表换成 Win32 虚拟键码（Emuera `GETKEY` 语义），文本统一成 UTF-16 code unit 序列
//! （Emuera `ErbStr` 口径）。
//!
//! 归一的确定性约定：
//! - 物理键码查表失败（`Unidentified`、音量键等）返回 `None`：没有 Emuera 语义，不伪造事件。
//! - 指针坐标 f64 → i32：四舍五入（`.round()`，半值远离零），非有限值落 0，超出 i32 域夹到边界。
//!   桌面壳通常已有整数客户区坐标；winit `CursorMoved` 给 f64（逻辑或物理坐标由壳决定），
//!   取整口径 `TODO(verify)`：与原版 WinForms 整数 `PointToClient` 的差异在亚像素定位处无法对拍。
//! - 滚轮保留 winit 的两种单位（[`WheelUnit::Line`] / [`WheelUnit::Pixel`]），非有限分量落 0。
//!   WinForms `MouseEventArgs.Delta` 的整数换算（Line 单位 = 每格 1 行，WinForms 每格 120）由
//!   消费侧负责，本层不缩放，`TODO(verify)`。

use crate::keymap::{android_keycode_to_vk, keycode_to_vk, KeyCode, Modifiers, VirtualKey};

/// 按键边沿（winit `ElementState` 同名）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ElementState {
    Pressed,
    Released,
}

/// 鼠标按键（winit `MouseButton` 同名 + `Other`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
    Other(u16),
}

/// winit `PhysicalKey` 形状（winit 0.30：`Code(KeyCode)` / `Unidentified(NativeKeyCode)`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PhysicalKey {
    Code(KeyCode),
    Unidentified(u32),
}

/// winit `MouseScrollDelta` 形状的原始滚轮增量。
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum RawWheelDelta {
    /// 行/格增量 `(x, y)`（winit `LineDelta(f32, f32)`）。
    LineDelta(f32, f32),
    /// 像素增量 `(x, y)`（winit `PixelDelta`，物理像素）。
    PixelDelta(f64, f64),
}

/// 归一后的滚轮单位。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum WheelUnit {
    /// 行/格（来自 [`RawWheelDelta::LineDelta`]）。
    Line,
    /// 像素（来自 [`RawWheelDelta::PixelDelta`]）。
    Pixel,
}

/// 触摸阶段（winit `TouchPhase` 同名镜像；本 crate 不依赖 winit）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TouchPhase {
    /// 手指按下（触点开始）。
    Started,
    /// 手指移动（触点更新）。
    Moved,
    /// 手指抬起（触点正常结束）。
    Ended,
    /// 触摸被系统取消（来电 / 手势打断等）。
    Cancelled,
}

/// 原始键盘事件（winit `KeyEvent` 的字段子集 + `Modifiers`）。
///
/// - `physical_key`：物理键 → VK 的映射源（`KeyCode` 对照表见 [`crate::keymap::KEYCODE_VK_TABLE`]）。
/// - `text`：winit `KeyEvent.text` 的 UTF-8 文本（`Option<String>`），归一后转 UTF-16。
/// - `modifiers`：三位修饰键（Shift / Control / Alt）。
/// - `repeat`：按住重复（winit `KeyEvent.repeat`）；语义上与原版逐次 `KeyDown` 同（不吞重复，
///   见 `AndroidInputAdapter.kt:118` 注释）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawKeyEvent {
    pub physical_key: PhysicalKey,
    pub state: ElementState,
    pub modifiers: Modifiers,
    pub text: Option<String>,
    pub repeat: bool,
}

/// 桌面/Android 壳提交给本 crate 的原始事件（winit `WindowEvent` 命名镜像，无 winit 依赖）。
#[derive(Clone, Debug, PartialEq)]
pub enum RawInputEvent {
    /// 键盘输入（winit `WindowEvent::KeyboardInput`）。
    KeyboardInput(RawKeyEvent),
    /// 指针移动（winit `WindowEvent::CursorMoved`，客户区坐标）。
    CursorMoved { x: f64, y: f64 },
    /// 鼠标按键（winit `WindowEvent::MouseInput`）。
    MouseInput {
        state: ElementState,
        button: MouseButton,
    },
    /// 滚轮（winit `WindowEvent::MouseWheel`）。
    MouseWheel { delta: RawWheelDelta },
    /// 客户区尺寸（winit `WindowEvent::Resized`）。
    Resized { width: u32, height: u32 },
    /// IME 提交文本（winit `WindowEvent::Ime(Ime::Commit(text))`）；UTF-8。
    ImeCommit(String),
    /// 窗口焦点（winit `WindowEvent::Focused(bool)`）；`true` = 获得焦点。
    Focused(bool),
    /// 触摸触点（winit `WindowEvent::Touch`；`id` 为触点标识，坐标为客户区 f64 像素）。
    Touch {
        phase: TouchPhase,
        id: u64,
        x: f64,
        y: f64,
    },
}

/// 归一后的键盘事件。
///
/// `key` 是逻辑键位（Win32 VK）；`text` 为本次按键产生的 UTF-16 code units（无文本时为空）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    /// Win32 虚拟键码（GETKEY 语义，`InputMethods.kt:112-120`）。
    pub key: VirtualKey,
    /// 三位修饰键（`Keys.Modifiers` 口径，`MainWindow.cs:397`）。
    pub modifiers: Modifiers,
    /// 按下/抬起。
    pub state: ElementState,
    /// 本次按键产生的文本，UTF-16 code units；无文本时为 `vec![]`。
    pub text: Vec<u16>,
    /// 按住重复标志（与原版逐次 KeyDown 语义同，不吞）。
    pub repeat: bool,
}

/// 归一后的输入事件（内核可消费的确定性数据）。
#[derive(Clone, Debug, PartialEq)]
pub enum InputEvent {
    /// 键盘（逻辑键 + 修饰键 + UTF-16 文本）。
    Key(KeyEvent),
    /// 指针位置：客户端像素（左上原点，y 向下）；客户区尺寸变化后不自动换算。
    PointerMoved { x: i32, y: i32 },
    /// 鼠标按键按下/抬起。
    MouseInput {
        state: ElementState,
        button: MouseButton,
    },
    /// 滚轮：`delta_x`/`delta_y` 与 `unit`。
    Wheel {
        delta_x: f64,
        delta_y: f64,
        unit: WheelUnit,
    },
    /// 客户区尺寸变化（像素）。
    Resized { width: u32, height: u32 },
    /// IME 提交文本（UTF-16 code units）。
    ImeCommit { text: Vec<u16> },
    /// 窗口焦点（`true` = 获得焦点）；不改写指针/等待状态，仅入队供宿主与消费侧读取。
    Focused(bool),
    /// 触摸触点（坐标已四舍五入为客户端整数像素；`id` 区分多指）。
    Touch {
        phase: TouchPhase,
        id: u64,
        x: i32,
        y: i32,
    },
}

/// UTF-8 文本 → UTF-16 code units。
pub(crate) fn encode_utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn finite_or_zero(v: f64) -> f64 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

fn round_coord(v: f64) -> i32 {
    if !v.is_finite() {
        return 0;
    }
    // .round() 半值远离零；先夹域再转，避免饱和转换的未定义语义问题。
    v.round().clamp(i32::MIN as f64, i32::MAX as f64) as i32
}

impl InputEvent {
    /// 原始键盘事件 → 归一键盘事件；`physical_key` 查表失败 → `None`。
    pub fn from_key(raw: RawKeyEvent) -> Option<Self> {
        let code = match raw.physical_key {
            PhysicalKey::Code(code) => code,
            PhysicalKey::Unidentified(_) => return None,
        };
        let key = keycode_to_vk(code)?;
        Some(InputEvent::Key(KeyEvent {
            key,
            modifiers: raw.modifiers,
            state: raw.state,
            text: raw.text.as_deref().map(encode_utf16).unwrap_or_default(),
            repeat: raw.repeat,
        }))
    }

    /// Android `KeyEvent.keyCode` 入口（表见 [`crate::keymap::ANDROID_KEYCODE_VK_TABLE`]）。
    pub fn from_android_key(
        android_keycode: i32,
        state: ElementState,
        modifiers: Modifiers,
        text: Option<&str>,
        repeat: bool,
    ) -> Option<Self> {
        let key = android_keycode_to_vk(android_keycode)?;
        Some(InputEvent::Key(KeyEvent {
            key,
            modifiers,
            state,
            text: text.map(encode_utf16).unwrap_or_default(),
            repeat,
        }))
    }

    /// winit `CursorMoved` f64 坐标 → 客户端整数像素（四舍五入；非有限值落 0）。
    pub fn from_cursor_moved(x: f64, y: f64) -> Self {
        InputEvent::PointerMoved {
            x: round_coord(x),
            y: round_coord(y),
        }
    }

    pub fn from_mouse_input(state: ElementState, button: MouseButton) -> Self {
        InputEvent::MouseInput { state, button }
    }

    pub fn from_mouse_wheel(delta: RawWheelDelta) -> Self {
        match delta {
            RawWheelDelta::LineDelta(dx, dy) => InputEvent::Wheel {
                delta_x: finite_or_zero(dx as f64),
                delta_y: finite_or_zero(dy as f64),
                unit: WheelUnit::Line,
            },
            RawWheelDelta::PixelDelta(dx, dy) => InputEvent::Wheel {
                delta_x: finite_or_zero(dx),
                delta_y: finite_or_zero(dy),
                unit: WheelUnit::Pixel,
            },
        }
    }

    pub fn from_resized(width: u32, height: u32) -> Self {
        InputEvent::Resized { width, height }
    }

    /// IME 提交文本（UTF-8 → UTF-16）；空文本也保留为事件（由消费侧决定是否忽略）。
    pub fn from_ime_commit(text: &str) -> Self {
        InputEvent::ImeCommit {
            text: encode_utf16(text),
        }
    }

    /// 窗口焦点（winit `WindowEvent::Focused`）。
    pub fn from_focused(focused: bool) -> Self {
        InputEvent::Focused(focused)
    }

    /// 触摸事件归一：f64 坐标四舍五入（与指针同口径），`id` 原样保留。
    pub fn from_touch(phase: TouchPhase, id: u64, x: f64, y: f64) -> Self {
        InputEvent::Touch {
            phase,
            id,
            x: round_coord(x),
            y: round_coord(y),
        }
    }

    /// 原始事件总入口（壳只需调这一个）；不可归一的返回 `None`。
    pub fn from_raw(raw: RawInputEvent) -> Option<Self> {
        match raw {
            RawInputEvent::KeyboardInput(k) => InputEvent::from_key(k),
            RawInputEvent::CursorMoved { x, y } => Some(InputEvent::from_cursor_moved(x, y)),
            RawInputEvent::MouseInput { state, button } => {
                Some(InputEvent::from_mouse_input(state, button))
            }
            RawInputEvent::MouseWheel { delta } => Some(InputEvent::from_mouse_wheel(delta)),
            RawInputEvent::Resized { width, height } => {
                Some(InputEvent::from_resized(width, height))
            }
            RawInputEvent::ImeCommit(text) => Some(InputEvent::from_ime_commit(&text)),
            RawInputEvent::Focused(focused) => Some(InputEvent::from_focused(focused)),
            RawInputEvent::Touch { phase, id, x, y } => {
                Some(InputEvent::from_touch(phase, id, x, y))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_raw(code: KeyCode, state: ElementState, text: Option<&str>) -> RawInputEvent {
        RawInputEvent::KeyboardInput(RawKeyEvent {
            physical_key: PhysicalKey::Code(code),
            state,
            modifiers: Modifiers::SHIFT,
            text: text.map(str::to_owned),
            repeat: false,
        })
    }

    #[test]
    fn from_key_maps_keycode_modifiers_and_text() {
        let ev = InputEvent::from_raw(key_raw(KeyCode::KeyA, ElementState::Pressed, Some("A")))
            .expect("KeyA 可归一");
        assert_eq!(
            ev,
            InputEvent::Key(KeyEvent {
                key: VirtualKey::from_u8(0x41),
                modifiers: Modifiers::SHIFT,
                state: ElementState::Pressed,
                text: vec![0x41],
                repeat: false,
            })
        );
    }

    #[test]
    fn from_key_encodes_astral_text_as_utf16_surrogate_pair() {
        let ev = InputEvent::from_key(RawKeyEvent {
            physical_key: PhysicalKey::Code(KeyCode::KeyA),
            state: ElementState::Pressed,
            modifiers: Modifiers::NONE,
            text: Some("😀".to_owned()),
            repeat: true,
        })
        .expect("KeyA 可归一");
        match ev {
            InputEvent::Key(k) => {
                // U+1F600 → UTF-16 代理对 D83D DE00
                assert_eq!(k.text, vec![0xD83D, 0xDE00]);
                assert!(k.repeat);
                assert_eq!(k.modifiers, Modifiers::NONE);
            }
            other => panic!("期望 Key，实到 {other:?}"),
        }
    }

    #[test]
    fn from_key_rejects_unidentified_and_unmapped_codes() {
        for physical in [
            PhysicalKey::Unidentified(0),
            PhysicalKey::Code(KeyCode::Unidentified),
            PhysicalKey::Code(KeyCode::NumpadEqual),
            PhysicalKey::Code(KeyCode::NumpadComma),
        ] {
            let raw = RawKeyEvent {
                physical_key: physical,
                state: ElementState::Pressed,
                modifiers: Modifiers::NONE,
                text: None,
                repeat: false,
            };
            assert_eq!(InputEvent::from_key(raw), None, "{physical:?}");
        }
    }

    #[test]
    fn from_android_key_matches_keymap_and_carries_text() {
        let ev = InputEvent::from_android_key(
            66,
            ElementState::Pressed,
            Modifiers::NONE,
            Some("\r"),
            false,
        )
        .expect("ENTER 可归一");
        assert_eq!(
            ev,
            InputEvent::Key(KeyEvent {
                key: VirtualKey::RETURN,
                modifiers: Modifiers::NONE,
                state: ElementState::Pressed,
                text: vec![0x000D],
                repeat: false,
            })
        );
        let f1 =
            InputEvent::from_android_key(131, ElementState::Pressed, Modifiers::NONE, None, false)
                .expect("F1 可归一");
        assert_eq!(
            f1,
            InputEvent::Key(KeyEvent {
                key: VirtualKey::F1,
                modifiers: Modifiers::NONE,
                state: ElementState::Pressed,
                text: vec![],
                repeat: false,
            })
        );
        let numpad5 =
            InputEvent::from_android_key(149, ElementState::Pressed, Modifiers::NONE, None, true)
                .expect("NUMPAD_5 可归一");
        match numpad5 {
            InputEvent::Key(k) => {
                assert_eq!(k.key.code(), 0x65);
                assert!(k.repeat);
            }
            other => panic!("期望 Key，实到 {other:?}"),
        }
        // 表外（音量键 24）→ None
        assert_eq!(
            InputEvent::from_android_key(24, ElementState::Pressed, Modifiers::NONE, None, false),
            None
        );
    }

    #[test]
    fn from_cursor_moved_rounds_half_away_from_zero_and_sanitizes() {
        let cases: &[(f64, f64, i32, i32)] = &[
            (10.4, 9.5, 10, 10),
            (10.5, -10.5, 11, -11),
            (-0.5, 0.0, -1, 0),
            (f64::NAN, f64::INFINITY, 0, 0),
            (f64::NEG_INFINITY, 1e300, 0, i32::MAX),
            (-1e300, 0.0, i32::MIN, 0),
        ];
        for (rx, ry, ex, ey) in cases {
            assert_eq!(
                InputEvent::from_raw(RawInputEvent::CursorMoved { x: *rx, y: *ry }),
                Some(InputEvent::PointerMoved { x: *ex, y: *ey }),
                "({rx}, {ry})"
            );
        }
    }

    #[test]
    fn wheel_keeps_unit_and_sanitizes_non_finite() {
        assert_eq!(
            InputEvent::from_raw(RawInputEvent::MouseWheel {
                delta: RawWheelDelta::LineDelta(0.0, 1.5)
            }),
            Some(InputEvent::Wheel {
                delta_x: 0.0,
                delta_y: 1.5,
                unit: WheelUnit::Line
            })
        );
        assert_eq!(
            InputEvent::from_raw(RawInputEvent::MouseWheel {
                delta: RawWheelDelta::PixelDelta(3.0, f64::NAN)
            }),
            Some(InputEvent::Wheel {
                delta_x: 3.0,
                delta_y: 0.0,
                unit: WheelUnit::Pixel
            })
        );
    }

    #[test]
    fn ime_commit_is_utf16_code_units() {
        assert_eq!(
            InputEvent::from_raw(RawInputEvent::ImeCommit("あ😀".to_owned())),
            Some(InputEvent::ImeCommit {
                text: vec![0x3042, 0xD83D, 0xDE00]
            })
        );
        assert_eq!(
            InputEvent::from_ime_commit(""),
            InputEvent::ImeCommit { text: vec![] }
        );
    }

    #[test]
    fn mouse_input_and_resized_pass_through() {
        assert_eq!(
            InputEvent::from_raw(RawInputEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left
            }),
            Some(InputEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left
            })
        );
        assert_eq!(
            InputEvent::from_raw(RawInputEvent::Resized {
                width: 1280,
                height: 720
            }),
            Some(InputEvent::Resized {
                width: 1280,
                height: 720
            })
        );
        assert_eq!(
            InputEvent::from_mouse_input(ElementState::Released, MouseButton::Other(7)),
            InputEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Other(7)
            }
        );
    }

    #[test]
    fn focus_is_a_passthrough_event() {
        assert_eq!(
            InputEvent::from_raw(RawInputEvent::Focused(true)),
            Some(InputEvent::Focused(true))
        );
        assert_eq!(
            InputEvent::from_raw(RawInputEvent::Focused(false)),
            Some(InputEvent::Focused(false))
        );
        assert_eq!(InputEvent::from_focused(true), InputEvent::Focused(true));
    }

    #[test]
    fn touch_normalizes_phase_id_and_rounded_coords() {
        let ev = InputEvent::from_raw(RawInputEvent::Touch {
            phase: TouchPhase::Started,
            id: 7,
            x: 12.6,
            y: -3.5,
        })
        .expect("touch 可归一");
        assert_eq!(
            ev,
            InputEvent::Touch {
                phase: TouchPhase::Started,
                id: 7,
                x: 13,
                y: -4
            }
        );
        // 非有限坐标落 0，不产生 NaN/溢出坐标。
        let ev = InputEvent::from_touch(TouchPhase::Moved, 1, f64::NAN, f64::INFINITY);
        assert_eq!(
            ev,
            InputEvent::Touch {
                phase: TouchPhase::Moved,
                id: 1,
                x: 0,
                y: 0
            }
        );
        // 有限但超界的坐标夹到 i32 边界。
        let ev = InputEvent::from_touch(TouchPhase::Moved, 2, 1e300, -1e300);
        assert_eq!(
            ev,
            InputEvent::Touch {
                phase: TouchPhase::Moved,
                id: 2,
                x: i32::MAX,
                y: i32::MIN
            }
        );
    }
}
