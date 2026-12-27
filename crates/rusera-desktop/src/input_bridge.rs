//! winit `WindowEvent` → `rusera-vm-input` 归一事件 → `PumpSession` 输入队列的桥。
//!
//! 分工（与 `rusera-vm-input::event` 模块注释一致）：
//! - 键码：winit `KeyCode` 1:1 镜像成 `rusera_vm_input::KeyCode`；JIS 的 `IntlRo`
//!   归一到同 OEM_102 语义的 `IntlBackslash`，`IntlYen` 归一到同 OEM_5 语义的
//!   `Backslash`，并原样保留按键文本（ろ / 円），不再整键丢弃。
//! - 修饰键：winit `ModifiersState` 的 Shift/Control/Alt → `rusera_vm_input::Modifiers` 三位
//!   （Super/Logo 不进 `Keys.Modifiers` 口径，丢弃）。
//! - 文本：winit `KeyEvent.text` 原样带过，归一化转 UTF-16 由 `InputEvent::from_key` 完成。
//! - IME：只认 `Ime::Commit`（`Ime::Preedit` 是组合中态，不是提交）。
//! - 合成事件（`is_synthetic`）是 winit 补发的非用户输入（如焦点切换产生的按键），丢弃。
//! - 窗口焦点 `Focused(bool)` 归一为 `InputEvent::Focused(bool)` 入队。
//!
//! 桥本身不做等待态判断：入队后由会话在下一拍 `pump_flush_inputs` 排空、按当前等待相位
//! 翻译（开屏菜单数字 → `Choice`；`WAIT_INPUT` 行缓冲 → `Line` / `Cancel`）。
//!
//! headless 测试可直接构造 [`RawInputEvent`] 调 [`InputBridge::push_raw`] 注入同一条链路。

use rusera_vm_input::{
    ElementState, InputEvent, KeyCode as VmKeyCode, Modifiers, MouseButton as VmMouseButton,
    PhysicalKey as VmPhysicalKey, RawInputEvent, RawKeyEvent, RawWheelDelta,
};
use winit::event::{
    ElementState as WinitElementState, Ime, MouseButton as WinitMouseButton, MouseScrollDelta,
    TouchPhase as WinitTouchPhase, WindowEvent,
};
use winit::keyboard::{KeyCode as WinitKeyCode, ModifiersState, PhysicalKey as WinitPhysicalKey};

use crate::pipeline::PumpSession;

/// winit `KeyCode` → `rusera_vm_input::KeyCode`（同名镜像）。
///
/// JIS `IntlRo` 与 `IntlYen` 复用现有同虚拟键语义的 `KeyCode`（OEM_102 / OEM_5），
/// 文本由后续 `RawKeyEvent.text` 保留。`vm-input` 尚无独立 JIS 变体；需要区分物理
/// 键位时再扩展，不影响当前输入字符与 VK 可达性。真正未建模的键落 `Unidentified`。
pub fn keycode_from_winit(code: WinitKeyCode) -> VmKeyCode {
    use VmKeyCode as V;
    use WinitKeyCode as W;
    match code {
        W::KeyA => V::KeyA,
        W::KeyB => V::KeyB,
        W::KeyC => V::KeyC,
        W::KeyD => V::KeyD,
        W::KeyE => V::KeyE,
        W::KeyF => V::KeyF,
        W::KeyG => V::KeyG,
        W::KeyH => V::KeyH,
        W::KeyI => V::KeyI,
        W::KeyJ => V::KeyJ,
        W::KeyK => V::KeyK,
        W::KeyL => V::KeyL,
        W::KeyM => V::KeyM,
        W::KeyN => V::KeyN,
        W::KeyO => V::KeyO,
        W::KeyP => V::KeyP,
        W::KeyQ => V::KeyQ,
        W::KeyR => V::KeyR,
        W::KeyS => V::KeyS,
        W::KeyT => V::KeyT,
        W::KeyU => V::KeyU,
        W::KeyV => V::KeyV,
        W::KeyW => V::KeyW,
        W::KeyX => V::KeyX,
        W::KeyY => V::KeyY,
        W::KeyZ => V::KeyZ,
        W::Digit0 => V::Digit0,
        W::Digit1 => V::Digit1,
        W::Digit2 => V::Digit2,
        W::Digit3 => V::Digit3,
        W::Digit4 => V::Digit4,
        W::Digit5 => V::Digit5,
        W::Digit6 => V::Digit6,
        W::Digit7 => V::Digit7,
        W::Digit8 => V::Digit8,
        W::Digit9 => V::Digit9,
        W::Numpad0 => V::Numpad0,
        W::Numpad1 => V::Numpad1,
        W::Numpad2 => V::Numpad2,
        W::Numpad3 => V::Numpad3,
        W::Numpad4 => V::Numpad4,
        W::Numpad5 => V::Numpad5,
        W::Numpad6 => V::Numpad6,
        W::Numpad7 => V::Numpad7,
        W::Numpad8 => V::Numpad8,
        W::Numpad9 => V::Numpad9,
        W::F1 => V::F1,
        W::F2 => V::F2,
        W::F3 => V::F3,
        W::F4 => V::F4,
        W::F5 => V::F5,
        W::F6 => V::F6,
        W::F7 => V::F7,
        W::F8 => V::F8,
        W::F9 => V::F9,
        W::F10 => V::F10,
        W::F11 => V::F11,
        W::F12 => V::F12,
        W::F13 => V::F13,
        W::F14 => V::F14,
        W::F15 => V::F15,
        W::F16 => V::F16,
        W::F17 => V::F17,
        W::F18 => V::F18,
        W::F19 => V::F19,
        W::F20 => V::F20,
        W::F21 => V::F21,
        W::F22 => V::F22,
        W::F23 => V::F23,
        W::F24 => V::F24,
        W::ArrowUp => V::ArrowUp,
        W::ArrowDown => V::ArrowDown,
        W::ArrowLeft => V::ArrowLeft,
        W::ArrowRight => V::ArrowRight,
        W::Enter => V::Enter,
        W::NumpadEnter => V::NumpadEnter,
        W::Escape => V::Escape,
        W::Backspace => V::Backspace,
        W::Tab => V::Tab,
        W::Space => V::Space,
        W::Insert => V::Insert,
        W::Delete => V::Delete,
        W::Home => V::Home,
        W::End => V::End,
        W::PageUp => V::PageUp,
        W::PageDown => V::PageDown,
        W::ShiftLeft => V::ShiftLeft,
        W::ShiftRight => V::ShiftRight,
        W::ControlLeft => V::ControlLeft,
        W::ControlRight => V::ControlRight,
        W::AltLeft => V::AltLeft,
        W::AltRight => V::AltRight,
        W::CapsLock => V::CapsLock,
        W::NumLock => V::NumLock,
        W::ScrollLock => V::ScrollLock,
        W::PrintScreen => V::PrintScreen,
        W::Pause => V::Pause,
        W::SuperLeft => V::SuperLeft,
        W::SuperRight => V::SuperRight,
        W::ContextMenu => V::ContextMenu,
        W::NumpadAdd => V::NumpadAdd,
        W::NumpadSubtract => V::NumpadSubtract,
        W::NumpadMultiply => V::NumpadMultiply,
        W::NumpadDivide => V::NumpadDivide,
        W::NumpadDecimal => V::NumpadDecimal,
        W::NumpadEqual => V::NumpadEqual,
        W::NumpadComma => V::NumpadComma,
        W::Backquote => V::Backquote,
        W::Minus => V::Minus,
        W::Equal => V::Equal,
        W::BracketLeft => V::BracketLeft,
        W::BracketRight => V::BracketRight,
        W::Backslash => V::Backslash,
        W::Semicolon => V::Semicolon,
        W::Quote => V::Quote,
        W::Comma => V::Comma,
        W::Period => V::Period,
        W::Slash => V::Slash,
        W::IntlBackslash | W::IntlRo => V::IntlBackslash,
        W::IntlYen => V::Backslash,
        _ => V::Unidentified,
    }
}

/// winit 修饰键状态 → 三位 `Modifiers`（`Keys.Modifiers` 口径：Shift / Control / Alt）。
///
/// winit 0.30 的 `KeyEvent` 不自带修饰键快照：修饰键状态只经 `ModifiersChanged` 到达，
/// 故桥缓存最近一次状态（`InputBridge::set_modifiers` / `modifiers`），`raw_key` 与
/// `translate_window_event` 用它填充 `KeyEvent.modifiers`。
pub fn modifiers_from_winit(state: ModifiersState) -> Modifiers {
    Modifiers {
        shift: state.shift_key(),
        control: state.control_key(),
        alt: state.alt_key(),
    }
}

/// winit 鼠标按键 → `rusera_vm_input::MouseButton`。
pub fn mouse_button_from_winit(button: WinitMouseButton) -> VmMouseButton {
    match button {
        WinitMouseButton::Left => VmMouseButton::Left,
        WinitMouseButton::Right => VmMouseButton::Right,
        WinitMouseButton::Middle => VmMouseButton::Middle,
        WinitMouseButton::Back => VmMouseButton::Back,
        WinitMouseButton::Forward => VmMouseButton::Forward,
        WinitMouseButton::Other(n) => VmMouseButton::Other(n),
    }
}

/// 实体按键边沿 → `rusera_vm_input::ElementState`。
pub fn element_state_from_winit(state: WinitElementState) -> ElementState {
    match state {
        WinitElementState::Pressed => ElementState::Pressed,
        WinitElementState::Released => ElementState::Released,
    }
}

/// 拆开的 winit 键盘字段 → 原始键盘事件（测试可直接喂参数；生产由
/// [`translate_window_event`] 调）。
pub fn raw_key(
    physical_key: WinitPhysicalKey,
    state: WinitElementState,
    text: Option<&str>,
    repeat: bool,
    modifiers: ModifiersState,
) -> RawInputEvent {
    let physical_key = match physical_key {
        WinitPhysicalKey::Code(code) => VmPhysicalKey::Code(keycode_from_winit(code)),
        WinitPhysicalKey::Unidentified(_) => VmPhysicalKey::Unidentified(0),
    };
    RawInputEvent::KeyboardInput(RawKeyEvent {
        physical_key,
        state: element_state_from_winit(state),
        modifiers: modifiers_from_winit(modifiers),
        text: text.map(str::to_string),
        repeat,
    })
}

/// 全局「回标题」快捷键（F12）判定：仅物理 F12 的**按下**（非长按重复、非合成事件）命中。
///
/// winit 键语义收敛在输入桥层；命中后由 `WindowPump::push_window_event` 执行
/// [`PumpSession::pump_goto_title`]。F12 在进游戏输入队列之前拦截，避免快捷键泄漏成按键。
pub fn is_goto_title_hotkey(
    physical_key: WinitPhysicalKey,
    state: WinitElementState,
    repeat: bool,
) -> bool {
    matches!(
        (physical_key, state, repeat),
        (
            WinitPhysicalKey::Code(WinitKeyCode::F12),
            WinitElementState::Pressed,
            false
        )
    )
}

/// 单个 winit `WindowEvent` → 可归一的 [`RawInputEvent`]；不产生输入语义的窗口事件返回
/// `None`（`CloseRequested` / `RedrawRequested` / `ModifiersChanged` / `Ime::Preedit` 等由
/// 调用侧分别处理）。
///
/// `modifiers` 是桥缓存最近一次 `ModifiersChanged` 的修饰状态（winit 0.30 `KeyEvent`
/// 不带修饰快照）；键盘 / IME / 指针事件都用它填归一事件的修饰位。
pub fn translate_window_event(
    event: &WindowEvent,
    modifiers: ModifiersState,
) -> Option<RawInputEvent> {
    match event {
        WindowEvent::KeyboardInput {
            event,
            is_synthetic,
            ..
        } => {
            if *is_synthetic {
                return None;
            }
            Some(raw_key(
                event.physical_key,
                event.state,
                event.text.as_deref(),
                event.repeat,
                modifiers,
            ))
        }
        WindowEvent::Ime(Ime::Commit(text)) => Some(RawInputEvent::ImeCommit(text.clone())),
        WindowEvent::Ime(_) => None,
        WindowEvent::CursorMoved { position, .. } => Some(RawInputEvent::CursorMoved {
            x: position.x,
            y: position.y,
        }),
        WindowEvent::MouseInput { state, button, .. } => Some(RawInputEvent::MouseInput {
            state: element_state_from_winit(*state),
            button: mouse_button_from_winit(*button),
        }),
        WindowEvent::MouseWheel { delta, .. } => Some(RawInputEvent::MouseWheel {
            delta: match delta {
                MouseScrollDelta::LineDelta(x, y) => RawWheelDelta::LineDelta(*x, *y),
                MouseScrollDelta::PixelDelta(pos) => RawWheelDelta::PixelDelta(pos.x, pos.y),
            },
        }),
        WindowEvent::Resized(size) => Some(RawInputEvent::Resized {
            width: size.width,
            height: size.height,
        }),
        WindowEvent::Focused(focused) => Some(RawInputEvent::Focused(*focused)),
        WindowEvent::Touch(touch) => Some(RawInputEvent::Touch {
            phase: match touch.phase {
                WinitTouchPhase::Started => rusera_vm_input::TouchPhase::Started,
                WinitTouchPhase::Moved => rusera_vm_input::TouchPhase::Moved,
                WinitTouchPhase::Ended => rusera_vm_input::TouchPhase::Ended,
                WinitTouchPhase::Cancelled => rusera_vm_input::TouchPhase::Cancelled,
            },
            id: touch.id,
            x: touch.location.x,
            y: touch.location.y,
        }),
        _ => None,
    }
}

/// 窗口输入桥：保留修饰键缓存，把 winit 事件翻译并入会话输入队列，或供 headless 直接
/// 注入 [`RawInputEvent`]。
#[derive(Default)]
pub struct InputBridge {
    modifiers: ModifiersState,
}

impl InputBridge {
    pub fn new() -> Self {
        Self::default()
    }

    /// 最近一次 `ModifiersChanged` 缓存的修饰键状态。
    pub fn modifiers(&self) -> ModifiersState {
        self.modifiers
    }

    /// 更新修饰键缓存（winit `ModifiersChanged` 或测试注入）。
    pub fn set_modifiers(&mut self, state: ModifiersState) {
        self.modifiers = state;
    }

    /// 处理一个 winit `WindowEvent`：`ModifiersChanged` 只更新缓存；其余可归一的翻译为
    /// [`RawInputEvent`] → [`InputEvent`] 并入会话输入队列。返回归一后入队的 `InputEvent`
    /// （未翻译/不可归一返回 `None`）。
    pub fn push_window_event<S: PumpSession + ?Sized>(
        &mut self,
        session: &mut S,
        event: &WindowEvent,
    ) -> Option<InputEvent> {
        if let WindowEvent::ModifiersChanged(m) = event {
            self.modifiers = m.state();
            return None;
        }
        let raw = translate_window_event(event, self.modifiers)?;
        self.push_raw(session, raw)
    }

    /// 原始事件（headless / 测试直注）→ 归一 `InputEvent` → 会话输入队列。
    pub fn push_raw<S: PumpSession + ?Sized>(
        &self,
        session: &mut S,
        raw: RawInputEvent,
    ) -> Option<InputEvent> {
        let event = InputEvent::from_raw(raw)?;
        session.pump_enqueue_input(event.clone());
        Some(event)
    }

    /// 排空会话输入队列并翻译提交；返回提交条数。
    pub fn flush<S: PumpSession + ?Sized>(&self, session: &mut S) -> usize {
        session.pump_flush_inputs()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goto_title_hotkey_is_f12_press_only() {
        assert!(is_goto_title_hotkey(
            WinitPhysicalKey::Code(WinitKeyCode::F12),
            WinitElementState::Pressed,
            false
        ));
        assert!(!is_goto_title_hotkey(
            WinitPhysicalKey::Code(WinitKeyCode::F12),
            WinitElementState::Released,
            false
        ));
        assert!(!is_goto_title_hotkey(
            WinitPhysicalKey::Code(WinitKeyCode::F12),
            WinitElementState::Pressed,
            true
        ));
        assert!(!is_goto_title_hotkey(
            WinitPhysicalKey::Code(WinitKeyCode::F11),
            WinitElementState::Pressed,
            false
        ));
    }

    #[test]
    fn keycode_mirror_covers_emera_keys_and_unknowns_fall_to_unidentified() {
        // 字母/数字/小键盘/控制键/方向键/F1..F24/标点
        assert_eq!(keycode_from_winit(WinitKeyCode::KeyA), VmKeyCode::KeyA);
        assert_eq!(keycode_from_winit(WinitKeyCode::Digit1), VmKeyCode::Digit1);
        assert_eq!(keycode_from_winit(WinitKeyCode::Digit0), VmKeyCode::Digit0);
        assert_eq!(
            keycode_from_winit(WinitKeyCode::NumpadEnter),
            VmKeyCode::NumpadEnter
        );
        assert_eq!(
            keycode_from_winit(WinitKeyCode::ArrowUp),
            VmKeyCode::ArrowUp
        );
        assert_eq!(
            keycode_from_winit(WinitKeyCode::ArrowDown),
            VmKeyCode::ArrowDown
        );
        assert_eq!(
            keycode_from_winit(WinitKeyCode::ArrowLeft),
            VmKeyCode::ArrowLeft
        );
        assert_eq!(
            keycode_from_winit(WinitKeyCode::ArrowRight),
            VmKeyCode::ArrowRight
        );
        assert_eq!(keycode_from_winit(WinitKeyCode::Enter), VmKeyCode::Enter);
        assert_eq!(keycode_from_winit(WinitKeyCode::Escape), VmKeyCode::Escape);
        assert_eq!(keycode_from_winit(WinitKeyCode::PageUp), VmKeyCode::PageUp);
        assert_eq!(
            keycode_from_winit(WinitKeyCode::PageDown),
            VmKeyCode::PageDown
        );
        assert_eq!(keycode_from_winit(WinitKeyCode::Home), VmKeyCode::Home);
        assert_eq!(keycode_from_winit(WinitKeyCode::End), VmKeyCode::End);
        assert_eq!(
            keycode_from_winit(WinitKeyCode::Backspace),
            VmKeyCode::Backspace
        );
        assert_eq!(keycode_from_winit(WinitKeyCode::Tab), VmKeyCode::Tab);
        assert_eq!(keycode_from_winit(WinitKeyCode::Space), VmKeyCode::Space);
        assert_eq!(
            keycode_from_winit(WinitKeyCode::ShiftLeft),
            VmKeyCode::ShiftLeft
        );
        assert_eq!(
            keycode_from_winit(WinitKeyCode::ControlRight),
            VmKeyCode::ControlRight
        );
        assert_eq!(
            keycode_from_winit(WinitKeyCode::AltLeft),
            VmKeyCode::AltLeft
        );
        assert_eq!(keycode_from_winit(WinitKeyCode::F24), VmKeyCode::F24);
        assert_eq!(
            keycode_from_winit(WinitKeyCode::IntlBackslash),
            VmKeyCode::IntlBackslash
        );
        assert_eq!(keycode_from_winit(WinitKeyCode::Comma), VmKeyCode::Comma);
        assert_eq!(
            keycode_from_winit(WinitKeyCode::NumpadDecimal),
            VmKeyCode::NumpadDecimal
        );
        // JIS 円/ろ 保留为同 VK 语义的已建模键，不落 Unidentified。
        assert_eq!(
            keycode_from_winit(WinitKeyCode::IntlRo),
            VmKeyCode::IntlBackslash
        );
        assert_eq!(
            keycode_from_winit(WinitKeyCode::IntlYen),
            VmKeyCode::Backslash
        );
        // 真正未建模的 winit 键 → Unidentified。
        assert_eq!(
            keycode_from_winit(WinitKeyCode::Convert),
            VmKeyCode::Unidentified
        );
        assert_eq!(
            keycode_from_winit(WinitKeyCode::F35),
            VmKeyCode::Unidentified
        );
    }

    #[test]
    fn modifiers_from_winit_maps_three_bits_only() {
        assert_eq!(
            modifiers_from_winit(ModifiersState::empty()),
            Modifiers::NONE
        );
        assert_eq!(
            modifiers_from_winit(ModifiersState::SHIFT),
            Modifiers::SHIFT
        );
        assert_eq!(
            modifiers_from_winit(ModifiersState::CONTROL | ModifiersState::ALT),
            Modifiers {
                shift: false,
                control: true,
                alt: true
            }
        );
        // Super/Logo 不进 Keys.Modifiers 三位口径
        assert_eq!(
            modifiers_from_winit(ModifiersState::SUPER | ModifiersState::SHIFT),
            Modifiers::SHIFT
        );
    }

    #[test]
    fn raw_key_keeps_text_repeat_and_maps_unidentified() {
        let raw = raw_key(
            WinitPhysicalKey::Code(WinitKeyCode::KeyA),
            WinitElementState::Pressed,
            Some("a"),
            true,
            ModifiersState::SHIFT,
        );
        let RawInputEvent::KeyboardInput(k) = &raw else {
            panic!("expected KeyboardInput");
        };
        assert_eq!(k.physical_key, VmPhysicalKey::Code(VmKeyCode::KeyA));
        assert_eq!(k.state, ElementState::Pressed);
        assert_eq!(k.modifiers, Modifiers::SHIFT);
        assert_eq!(k.text.as_deref(), Some("a"));
        assert!(k.repeat);
        let ev = InputEvent::from_raw(raw).expect("A → VK 0x41");
        let InputEvent::Key(key) = ev else {
            panic!("expected Key");
        };
        assert_eq!(key.key, rusera_vm_input::VirtualKey::from_u8(0x41));
        assert_eq!(key.text, vec![0x61]);
        assert!(key.repeat);

        // Unidentified 物理键：不伪造 VK
        let raw = raw_key(
            WinitPhysicalKey::Unidentified(winit::keyboard::NativeKeyCode::Unidentified),
            WinitElementState::Pressed,
            Some("?"),
            false,
            ModifiersState::empty(),
        );
        assert!(InputEvent::from_raw(raw).is_none());
    }

    #[test]
    fn jis_yen_and_ro_preserve_keycode_and_text() {
        for (code, expected_vk, text) in [
            (WinitKeyCode::IntlRo, 0xE2u8, "ろ"),
            (WinitKeyCode::IntlYen, 0xDCu8, "¥"),
        ] {
            let raw = raw_key(
                WinitPhysicalKey::Code(code),
                WinitElementState::Pressed,
                Some(text),
                false,
                ModifiersState::empty(),
            );
            let event = InputEvent::from_raw(raw).expect("JIS key must normalize");
            let InputEvent::Key(key) = event else {
                panic!("expected key event");
            };
            assert_eq!(key.key.code(), expected_vk, "code={code:?}");
            assert_eq!(String::from_utf16_lossy(&key.text), text);
        }
    }

    #[test]
    fn window_events_translate_ime_pointer_buttons_wheel_resize_focus() {
        let none = ModifiersState::empty();
        // IME 提交 / 预编辑（预编辑丢弃）
        assert_eq!(
            translate_window_event(&WindowEvent::Ime(Ime::Commit("命".into())), none),
            Some(RawInputEvent::ImeCommit("命".into()))
        );
        assert_eq!(
            translate_window_event(
                &WindowEvent::Ime(Ime::Preedit("m".into(), Some((1, 1)))),
                none
            ),
            None
        );
        // 指针：f64 → 四舍五入 i32
        let moved = WindowEvent::CursorMoved {
            device_id: winit::event::DeviceId::dummy(),
            position: winit::dpi::PhysicalPosition::new(12.6, -3.5),
        };
        let raw = translate_window_event(&moved, none).expect("CursorMoved");
        assert_eq!(raw, RawInputEvent::CursorMoved { x: 12.6, y: -3.5 });
        assert_eq!(
            InputEvent::from_raw(raw),
            Some(InputEvent::PointerMoved { x: 13, y: -4 })
        );
        // 鼠标按键
        let press = WindowEvent::MouseInput {
            device_id: winit::event::DeviceId::dummy(),
            state: WinitElementState::Pressed,
            button: WinitMouseButton::Left,
        };
        assert_eq!(
            InputEvent::from_raw(translate_window_event(&press, none).unwrap()),
            Some(InputEvent::MouseInput {
                state: ElementState::Pressed,
                button: VmMouseButton::Left
            })
        );
        let back = WindowEvent::MouseInput {
            device_id: winit::event::DeviceId::dummy(),
            state: WinitElementState::Released,
            button: WinitMouseButton::Back,
        };
        assert_eq!(
            InputEvent::from_raw(translate_window_event(&back, none).unwrap()),
            Some(InputEvent::MouseInput {
                state: ElementState::Released,
                button: VmMouseButton::Back
            })
        );
        assert_eq!(
            mouse_button_from_winit(WinitMouseButton::Other(7)),
            VmMouseButton::Other(7)
        );
        // 滚轮：行 / 像素两种单位
        let line = WindowEvent::MouseWheel {
            device_id: winit::event::DeviceId::dummy(),
            delta: MouseScrollDelta::LineDelta(0.0, -1.0),
            phase: winit::event::TouchPhase::Moved,
        };
        assert_eq!(
            InputEvent::from_raw(translate_window_event(&line, none).unwrap()),
            Some(InputEvent::Wheel {
                delta_x: 0.0,
                delta_y: -1.0,
                unit: rusera_vm_input::WheelUnit::Line
            })
        );
        let px = WindowEvent::MouseWheel {
            device_id: winit::event::DeviceId::dummy(),
            delta: MouseScrollDelta::PixelDelta(winit::dpi::PhysicalPosition::new(0.0, 48.0)),
            phase: winit::event::TouchPhase::Moved,
        };
        assert_eq!(
            InputEvent::from_raw(translate_window_event(&px, none).unwrap()),
            Some(InputEvent::Wheel {
                delta_x: 0.0,
                delta_y: 48.0,
                unit: rusera_vm_input::WheelUnit::Pixel
            })
        );
        // 尺寸 / 焦点
        let resized = WindowEvent::Resized(winit::dpi::PhysicalSize::new(800, 600));
        assert_eq!(
            InputEvent::from_raw(translate_window_event(&resized, none).unwrap()),
            Some(InputEvent::Resized {
                width: 800,
                height: 600
            })
        );
        let focused = WindowEvent::Focused(true);
        assert_eq!(
            InputEvent::from_raw(translate_window_event(&focused, none).unwrap()),
            Some(InputEvent::Focused(true))
        );
        // 触摸：winit 阶段/触点 id/坐标归一
        let touch = WindowEvent::Touch(winit::event::Touch {
            device_id: winit::event::DeviceId::dummy(),
            phase: WinitTouchPhase::Started,
            location: winit::dpi::PhysicalPosition::new(100.4, 200.6),
            id: 42,
            force: None,
        });
        assert_eq!(
            InputEvent::from_raw(translate_window_event(&touch, none).unwrap()),
            Some(InputEvent::Touch {
                phase: rusera_vm_input::TouchPhase::Started,
                id: 42,
                x: 100,
                y: 201
            })
        );
        // 无关窗口事件不产生输入
        assert_eq!(
            translate_window_event(&WindowEvent::RedrawRequested, none),
            None
        );
    }
}
