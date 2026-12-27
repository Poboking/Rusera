//! Emuera 键语义的键码真值表与修饰键掩码。
//!
//! ## 语义锚
//! - `GETKEY` / `GETKEYTRIGGERED` 收 0..255 的 Win32 虚拟键码，原样交 user32 的
//!   `GetKeyState`：`core-vm/.../core/fn/InputMethods.kt:112-120`（GETKEY 有效域 0..255）、
//!   `MinorShift.Emuera.Runtime.Utils/WinInput.cs:7-9`、`FunctionMethodCreator.cs:7805-7839`。
//! - 全仓 specs 与语料没有 ERB `KEY_*` 常量（specs 检索 0 条；`GETKEY` / `GETKEYTRIGGERED`
//!   语义见 `specs/builtin-functions.yaml:1921-1934`），键码数值以 Win32 VK 为准。
//!   `TODO(verify)`：若后续从语料挖出 `KEY_*` 表，再对照本表补别名。
//! - Android `KeyEvent.keyCode` → Win32 虚拟键码：`core-vm/.../core/host/AndroidKeyCodes.kt:25-44`
//!   （ENTER/NUMPAD_ENTER/DPAD_CENTER→RETURN、DEL→BACK、DPAD→方向键、HOME/END/PAGE/TAB/ESC、
//!   0..9→0x30..0x39、A..Z→0x41..0x5A）；`platform-android/.../input/AndroidInputAdapter.kt:153-161`
//!   另映射 F1..F12（131..142→112..123）与 NUMPAD_0..9（144..153→96..105）。
//! - 桌面壳 `KeyCode`（winit 0.30 命名，见 `crates/rusera-desktop`）→ VK 的映射是本 crate
//!   自有的归一表（WinForms `Keys` 与 Win32 `VK_*` 同值；winit 的物理键对应 VK 的语义由桌面壳
//!   在 `InputEvent::from_key` 之前完成）。该表逐条为 Win32 公开常量，`TODO(verify)`：桌面壳接入后
//!   用 winit 真机事件对拍一遍。
//! - 修饰键三位（Shift / Control / Alt）：WinForms `Keys.Modifiers` 只含这三位，Emuera 用
//!   `keyData & Keys.Modifiers` 判修饰（`MainWindow.cs:397`），Android 适配层也按整集合口径只认
//!   三位（`AndroidInputAdapter.kt:41-44`、`:164-174`）。

/// Win32 虚拟键码（GETKEY 语义域 0..=255）。
///
/// 取值与 WinForms `Keys.KeyCode` 同值（如 `Keys.Return == 13`，`MainWindow.cs:1407`；
/// `Keys.Escape == 27`，`MainWindow.cs:1415`；`Keys.Back == 8`，`MainWindow.cs:1424`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct VirtualKey(u8);

impl VirtualKey {
    /// `GETKEY` / `GETKEYTRIGGERED` 有效域上界（`InputMethods.kt:112-120`）。
    pub const MAX_GETKEY: i32 = 255;

    /// 域校验构造：0..=255 → `Some`；域外 → `None`（不伪造键码）。
    pub const fn new(code: i32) -> Option<Self> {
        // GETKEY 域 0..=255（InputMethods.kt:120）。
        if code >= 0 && code <= Self::MAX_GETKEY {
            Some(Self(code as u8))
        } else {
            None
        }
    }

    /// 直接按 u8 构造（u8 恒在 GETKEY 域内）。
    pub const fn from_u8(code: u8) -> Self {
        Self(code)
    }

    /// 原始键码值（0..=255）。
    pub const fn code(self) -> u8 {
        self.0
    }

    /// 原始键码值（i64 口径，对齐 Emuera 整型读数）。
    pub const fn code_i64(self) -> i64 {
        self.0 as i64
    }

    pub const LBUTTON: Self = Self(0x01);
    pub const RBUTTON: Self = Self(0x02);
    pub const MBUTTON: Self = Self(0x04);
    pub const BACK: Self = Self(0x08);
    pub const TAB: Self = Self(0x09);
    pub const RETURN: Self = Self(0x0D);
    /// `Keys.ShiftKey`（WinForms 对左右 Shift 都给 16）。
    pub const SHIFT: Self = Self(0x10);
    /// `Keys.ControlKey`。
    pub const CONTROL: Self = Self(0x11);
    /// `Keys.Menu`（Alt）。
    pub const MENU: Self = Self(0x12);
    pub const PAUSE: Self = Self(0x13);
    pub const CAPITAL: Self = Self(0x14);
    pub const ESCAPE: Self = Self(0x1B);
    pub const SPACE: Self = Self(0x20);
    /// PageUp（WinForms `Keys.Prior`）。
    pub const PRIOR: Self = Self(0x21);
    /// PageDown（WinForms `Keys.Next`）。
    pub const NEXT: Self = Self(0x22);
    pub const END: Self = Self(0x23);
    pub const HOME: Self = Self(0x24);
    pub const LEFT: Self = Self(0x25);
    pub const UP: Self = Self(0x26);
    pub const RIGHT: Self = Self(0x27);
    pub const DOWN: Self = Self(0x28);
    pub const SNAPSHOT: Self = Self(0x2C);
    pub const INSERT: Self = Self(0x2D);
    pub const DELETE: Self = Self(0x2E);
    pub const DIGIT_0: Self = Self(0x30);
    pub const DIGIT_9: Self = Self(0x39);
    pub const LETTER_A: Self = Self(0x41);
    pub const LETTER_Z: Self = Self(0x5A);
    pub const LWIN: Self = Self(0x5B);
    pub const RWIN: Self = Self(0x5C);
    pub const APPS: Self = Self(0x5D);
    pub const NUMPAD_0: Self = Self(0x60);
    pub const NUMPAD_9: Self = Self(0x69);
    pub const F1: Self = Self(0x70);
    pub const F12: Self = Self(0x7B);
    pub const F24: Self = Self(0x87);
    pub const NUMLOCK: Self = Self(0x90);
    pub const SCROLL: Self = Self(0x91);
    pub const OEM_1: Self = Self(0xBA);
    pub const OEM_2: Self = Self(0xBF);
    pub const OEM_3: Self = Self(0xC0);
    pub const OEM_4: Self = Self(0xDB);
    pub const OEM_5: Self = Self(0xDC);
    pub const OEM_6: Self = Self(0xDD);
    pub const OEM_7: Self = Self(0xDE);
    pub const OEM_102: Self = Self(0xE2);
}

/// 修饰键三位（对齐 WinForms `Keys.Modifiers`；Emuera `RESULT:2` 掩码同值）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
}

impl Modifiers {
    pub const NONE: Self = Self {
        shift: false,
        control: false,
        alt: false,
    };
    pub const SHIFT: Self = Self {
        shift: true,
        control: false,
        alt: false,
    };
    pub const CONTROL: Self = Self {
        shift: false,
        control: true,
        alt: false,
    };
    pub const ALT: Self = Self {
        shift: false,
        control: false,
        alt: true,
    };

    pub const fn is_empty(self) -> bool {
        !self.shift && !self.control && !self.alt
    }

    /// WinForms `Keys` 修饰位 / Emuera `RESULT:2` 口径：
    /// Shift = 1<<16、Control = 1<<17、Alt = 1<<18（`MainWindow.cs:868-887` 逐位累加）。
    pub const fn to_emuera_mask(self) -> i64 {
        let mut m: i64 = 0;
        if self.shift {
            m |= 1 << 16;
        }
        if self.control {
            m |= 1 << 17;
        }
        if self.alt {
            m |= 1 << 18;
        }
        m
    }

    /// 从 Emuera `RESULT:2` / WinForms `Keys.Modifiers` 掩码读取三位；其余位忽略。
    pub const fn from_emuera_mask(mask: i64) -> Self {
        Self {
            shift: mask & (1 << 16) != 0,
            control: mask & (1 << 17) != 0,
            alt: mask & (1 << 18) != 0,
        }
    }
}

/// winit 0.30 `KeyCode` 命名的物理键（本 crate 自有定义，不引 winit）。
///
/// 只收录有 VK 语义的键；其余键落 [`KeyCode::Unidentified`]，归一为「不建模」。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum KeyCode {
    KeyA,
    KeyB,
    KeyC,
    KeyD,
    KeyE,
    KeyF,
    KeyG,
    KeyH,
    KeyI,
    KeyJ,
    KeyK,
    KeyL,
    KeyM,
    KeyN,
    KeyO,
    KeyP,
    KeyQ,
    KeyR,
    KeyS,
    KeyT,
    KeyU,
    KeyV,
    KeyW,
    KeyX,
    KeyY,
    KeyZ,
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    Numpad0,
    Numpad1,
    Numpad2,
    Numpad3,
    Numpad4,
    Numpad5,
    Numpad6,
    Numpad7,
    Numpad8,
    Numpad9,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    F13,
    F14,
    F15,
    F16,
    F17,
    F18,
    F19,
    F20,
    F21,
    F22,
    F23,
    F24,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Enter,
    NumpadEnter,
    Escape,
    Backspace,
    Tab,
    Space,
    Insert,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    ShiftLeft,
    ShiftRight,
    ControlLeft,
    ControlRight,
    AltLeft,
    AltRight,
    CapsLock,
    NumLock,
    ScrollLock,
    PrintScreen,
    Pause,
    SuperLeft,
    SuperRight,
    ContextMenu,
    NumpadAdd,
    NumpadSubtract,
    NumpadMultiply,
    NumpadDivide,
    NumpadDecimal,
    NumpadEqual,
    NumpadComma,
    Backquote,
    Minus,
    Equal,
    BracketLeft,
    BracketRight,
    Backslash,
    Semicolon,
    Quote,
    Comma,
    Period,
    Slash,
    IntlBackslash,
    /// winit 未识别或本移植未建模的键（无 VK 语义）。
    Unidentified,
}

/// 桌面壳 `KeyCode` → Win32 VK 真值表（唯一来源；[`keycode_to_vk`] 查表，不另写 match）。
///
/// 未列出的键（`Unidentified`、`NumpadEqual`、`NumpadComma`）返回 `None`。
pub const KEYCODE_VK_TABLE: &[(KeyCode, u8)] = &[
    // 字母 0x41..0x5A
    (KeyCode::KeyA, 0x41),
    (KeyCode::KeyB, 0x42),
    (KeyCode::KeyC, 0x43),
    (KeyCode::KeyD, 0x44),
    (KeyCode::KeyE, 0x45),
    (KeyCode::KeyF, 0x46),
    (KeyCode::KeyG, 0x47),
    (KeyCode::KeyH, 0x48),
    (KeyCode::KeyI, 0x49),
    (KeyCode::KeyJ, 0x4A),
    (KeyCode::KeyK, 0x4B),
    (KeyCode::KeyL, 0x4C),
    (KeyCode::KeyM, 0x4D),
    (KeyCode::KeyN, 0x4E),
    (KeyCode::KeyO, 0x4F),
    (KeyCode::KeyP, 0x50),
    (KeyCode::KeyQ, 0x51),
    (KeyCode::KeyR, 0x52),
    (KeyCode::KeyS, 0x53),
    (KeyCode::KeyT, 0x54),
    (KeyCode::KeyU, 0x55),
    (KeyCode::KeyV, 0x56),
    (KeyCode::KeyW, 0x57),
    (KeyCode::KeyX, 0x58),
    (KeyCode::KeyY, 0x59),
    (KeyCode::KeyZ, 0x5A),
    // 主键盘数字 0x30..0x39
    (KeyCode::Digit0, 0x30),
    (KeyCode::Digit1, 0x31),
    (KeyCode::Digit2, 0x32),
    (KeyCode::Digit3, 0x33),
    (KeyCode::Digit4, 0x34),
    (KeyCode::Digit5, 0x35),
    (KeyCode::Digit6, 0x36),
    (KeyCode::Digit7, 0x37),
    (KeyCode::Digit8, 0x38),
    (KeyCode::Digit9, 0x39),
    // 小键盘数字 0x60..0x69
    (KeyCode::Numpad0, 0x60),
    (KeyCode::Numpad1, 0x61),
    (KeyCode::Numpad2, 0x62),
    (KeyCode::Numpad3, 0x63),
    (KeyCode::Numpad4, 0x64),
    (KeyCode::Numpad5, 0x65),
    (KeyCode::Numpad6, 0x66),
    (KeyCode::Numpad7, 0x67),
    (KeyCode::Numpad8, 0x68),
    (KeyCode::Numpad9, 0x69),
    // 功能键 0x70..0x87（F1=0x70、F12=0x7B、F24=0x87）
    (KeyCode::F1, 0x70),
    (KeyCode::F2, 0x71),
    (KeyCode::F3, 0x72),
    (KeyCode::F4, 0x73),
    (KeyCode::F5, 0x74),
    (KeyCode::F6, 0x75),
    (KeyCode::F7, 0x76),
    (KeyCode::F8, 0x77),
    (KeyCode::F9, 0x78),
    (KeyCode::F10, 0x79),
    (KeyCode::F11, 0x7A),
    (KeyCode::F12, 0x7B),
    (KeyCode::F13, 0x7C),
    (KeyCode::F14, 0x7D),
    (KeyCode::F15, 0x7E),
    (KeyCode::F16, 0x7F),
    (KeyCode::F17, 0x80),
    (KeyCode::F18, 0x81),
    (KeyCode::F19, 0x82),
    (KeyCode::F20, 0x83),
    (KeyCode::F21, 0x84),
    (KeyCode::F22, 0x85),
    (KeyCode::F23, 0x86),
    (KeyCode::F24, 0x87),
    // 方向与编辑键
    (KeyCode::ArrowUp, 0x26),
    (KeyCode::ArrowDown, 0x28),
    (KeyCode::ArrowLeft, 0x25),
    (KeyCode::ArrowRight, 0x27),
    (KeyCode::Enter, 0x0D),
    // 小键盘 Enter 在 WinForms 里同为 Keys.Return = 13（AndroidKeyCodes.kt:29）。
    (KeyCode::NumpadEnter, 0x0D),
    (KeyCode::Escape, 0x1B),
    (KeyCode::Backspace, 0x08),
    (KeyCode::Tab, 0x09),
    (KeyCode::Space, 0x20),
    (KeyCode::Insert, 0x2D),
    (KeyCode::Delete, 0x2E),
    (KeyCode::Home, 0x24),
    (KeyCode::End, 0x23),
    (KeyCode::PageUp, 0x21),
    (KeyCode::PageDown, 0x22),
    // 修饰键与锁定键：WinForms 对左右修饰键都给 Keys.ShiftKey/ControlKey/Menu。
    (KeyCode::ShiftLeft, 0x10),
    (KeyCode::ShiftRight, 0x10),
    (KeyCode::ControlLeft, 0x11),
    (KeyCode::ControlRight, 0x11),
    (KeyCode::AltLeft, 0x12),
    (KeyCode::AltRight, 0x12),
    (KeyCode::CapsLock, 0x14),
    (KeyCode::NumLock, 0x90),
    (KeyCode::ScrollLock, 0x91),
    (KeyCode::PrintScreen, 0x2C),
    (KeyCode::Pause, 0x13),
    (KeyCode::SuperLeft, 0x5B),
    (KeyCode::SuperRight, 0x5C),
    (KeyCode::ContextMenu, 0x5D),
    // 小键盘运算符（VK_MULTIPLY/ADD/SUBTRACT/DECIMAL/DIVIDE）。
    (KeyCode::NumpadAdd, 0x6B),
    (KeyCode::NumpadSubtract, 0x6D),
    (KeyCode::NumpadMultiply, 0x6A),
    (KeyCode::NumpadDivide, 0x6F),
    (KeyCode::NumpadDecimal, 0x6E),
    // OEM 标点（VK_OEM_*）。
    (KeyCode::Backquote, 0xC0),
    (KeyCode::Minus, 0xBD),
    (KeyCode::Equal, 0xBB),
    (KeyCode::BracketLeft, 0xDB),
    (KeyCode::BracketRight, 0xDD),
    (KeyCode::Backslash, 0xDC),
    (KeyCode::Semicolon, 0xBA),
    (KeyCode::Quote, 0xDE),
    (KeyCode::Comma, 0xBC),
    (KeyCode::Period, 0xBE),
    (KeyCode::Slash, 0xBF),
    (KeyCode::IntlBackslash, 0xE2),
];

/// `KeyCode` → Win32 VK；表外返回 `None`（不伪造读数）。
pub fn keycode_to_vk(code: KeyCode) -> Option<VirtualKey> {
    KEYCODE_VK_TABLE
        .iter()
        .find(|(c, _)| *c == code)
        .map(|(_, vk)| VirtualKey(*vk))
}

impl KeyCode {
    /// 同 [`keycode_to_vk`]。
    pub fn to_virtual_key(self) -> Option<VirtualKey> {
        keycode_to_vk(self)
    }
}

/// Android `KeyEvent.keyCode` → Win32 VK 真值表（唯一来源）。
///
/// 并集口径：
/// - `AndroidKeyCodes.toWinVirtualKey`（`AndroidKeyCodes.kt:25-44`）：ENTER=66 / NUMPAD_ENTER=160 /
///   DPAD_CENTER=23 → 13；SPACE=62 → 32；DEL=67 → 8；DPAD 19..22 → 38/40/37/39；
///   HOME=3 → 36；END=123 → 35；PAGE_UP=92 → 33；PAGE_DOWN=93 → 34；TAB=61 → 9；ESCAPE=111 → 27；
///   7..16 → 48..57；29..54 → 65..90。
/// - `AndroidInputAdapter.virtualKeyOf`（`AndroidInputAdapter.kt:153-161`）：F1..F12
///   （131..142）→ 112..123；NUMPAD_0..9（144..153）→ 96..105；0..9（7..16）→ 48..57。
///
/// 表外返回 `None`（音量/媒体等系统键与宏层不认的键，Kotlin 两处均返回 null）。
pub const ANDROID_KEYCODE_VK_TABLE: &[(i32, u8)] = &[
    // AndroidKeyCodes 部分
    (3, 0x24), // KEYCODE_HOME → VK_HOME
    (7, 0x30), // KEYCODE_0 → '0'
    (8, 0x31),
    (9, 0x32),
    (10, 0x33),
    (11, 0x34),
    (12, 0x35),
    (13, 0x36),
    (14, 0x37),
    (15, 0x38),
    (16, 0x39), // KEYCODE_9 → '9'
    (19, 0x26), // DPAD_UP → VK_UP
    (20, 0x28), // DPAD_DOWN → VK_DOWN
    (21, 0x25), // DPAD_LEFT → VK_LEFT
    (22, 0x27), // DPAD_RIGHT → VK_RIGHT
    (23, 0x0D), // DPAD_CENTER → VK_RETURN
    (29, 0x41), // KEYCODE_A
    (30, 0x42),
    (31, 0x43),
    (32, 0x44),
    (33, 0x45),
    (34, 0x46),
    (35, 0x47),
    (36, 0x48),
    (37, 0x49),
    (38, 0x4A),
    (39, 0x4B),
    (40, 0x4C),
    (41, 0x4D),
    (42, 0x4E),
    (43, 0x4F),
    (44, 0x50),
    (45, 0x51),
    (46, 0x52),
    (47, 0x53),
    (48, 0x54),
    (49, 0x55),
    (50, 0x56),
    (51, 0x57),
    (52, 0x58),
    (53, 0x59),
    (54, 0x5A),  // KEYCODE_Z
    (61, 0x09),  // TAB → VK_TAB
    (62, 0x20),  // SPACE → VK_SPACE
    (66, 0x0D),  // ENTER → VK_RETURN
    (67, 0x08),  // DEL → VK_BACK
    (92, 0x21),  // PAGE_UP → VK_PRIOR
    (93, 0x22),  // PAGE_DOWN → VK_NEXT
    (111, 0x1B), // ESCAPE → VK_ESCAPE
    (123, 0x23), // END → VK_END
    // AndroidInputAdapter 部分
    (131, 0x70), // KEYCODE_F1 → VK_F1
    (132, 0x71),
    (133, 0x72),
    (134, 0x73),
    (135, 0x74),
    (136, 0x75),
    (137, 0x76),
    (138, 0x77),
    (139, 0x78),
    (140, 0x79),
    (141, 0x7A),
    (142, 0x7B), // KEYCODE_F12 → VK_F12
    (144, 0x60), // KEYCODE_NUMPAD_0 → VK_NUMPAD0
    (145, 0x61),
    (146, 0x62),
    (147, 0x63),
    (148, 0x64),
    (149, 0x65),
    (150, 0x66),
    (151, 0x67),
    (152, 0x68),
    (153, 0x69), // KEYCODE_NUMPAD_9 → VK_NUMPAD9
    (160, 0x0D), // NUMPAD_ENTER → VK_RETURN
];

/// Android 键码 → Win32 VK；表外返回 `None`。
pub fn android_keycode_to_vk(android_keycode: i32) -> Option<VirtualKey> {
    ANDROID_KEYCODE_VK_TABLE
        .iter()
        .find(|(k, _)| *k == android_keycode)
        .map(|(_, vk)| VirtualKey(*vk))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn keycode_table_matches_every_entry_and_is_unique() {
        let mut seen = HashSet::new();
        for (code, vk) in KEYCODE_VK_TABLE {
            assert!(
                seen.insert(*code),
                "KeyCode {code:?} 在 KEYCODE_VK_TABLE 重复"
            );
            assert_eq!(keycode_to_vk(*code), Some(VirtualKey(*vk)));
        }
        // 26 字母 + 10 主键盘数字 + 10 小键盘数字 + 24 功能键 + 16 方向/编辑
        // + 14 修饰/锁定 + 5 小键盘运算 + 12 OEM 标点
        assert_eq!(KEYCODE_VK_TABLE.len(), 26 + 10 + 10 + 24 + 16 + 14 + 5 + 12);
    }

    #[test]
    fn keycode_table_spot_checks() {
        let cases: &[(KeyCode, i64)] = &[
            (KeyCode::KeyA, 0x41),
            (KeyCode::KeyZ, 0x5A),
            (KeyCode::Digit0, 0x30),
            (KeyCode::Digit9, 0x39),
            (KeyCode::Numpad0, 0x60),
            (KeyCode::Numpad9, 0x69),
            (KeyCode::F1, 0x70),
            (KeyCode::F12, 0x7B),
            (KeyCode::F24, 0x87),
            (KeyCode::Enter, 0x0D),
            (KeyCode::NumpadEnter, 0x0D),
            (KeyCode::Escape, 0x1B),
            (KeyCode::Backspace, 0x08),
            (KeyCode::Tab, 0x09),
            (KeyCode::Space, 0x20),
            (KeyCode::ArrowUp, 0x26),
            (KeyCode::ArrowDown, 0x28),
            (KeyCode::ArrowLeft, 0x25),
            (KeyCode::ArrowRight, 0x27),
            (KeyCode::ShiftLeft, 0x10),
            (KeyCode::ShiftRight, 0x10),
            (KeyCode::ControlLeft, 0x11),
            (KeyCode::ControlRight, 0x11),
            (KeyCode::AltLeft, 0x12),
            (KeyCode::AltRight, 0x12),
            (KeyCode::PageUp, 0x21),
            (KeyCode::PageDown, 0x22),
            (KeyCode::Home, 0x24),
            (KeyCode::End, 0x23),
            (KeyCode::Insert, 0x2D),
            (KeyCode::Delete, 0x2E),
            (KeyCode::NumpadAdd, 0x6B),
            (KeyCode::NumpadSubtract, 0x6D),
            (KeyCode::NumpadMultiply, 0x6A),
            (KeyCode::NumpadDivide, 0x6F),
            (KeyCode::NumpadDecimal, 0x6E),
            (KeyCode::Semicolon, 0xBA),
            (KeyCode::Slash, 0xBF),
            (KeyCode::Backquote, 0xC0),
            (KeyCode::BracketLeft, 0xDB),
            (KeyCode::BracketRight, 0xDD),
            (KeyCode::Backslash, 0xDC),
            (KeyCode::Quote, 0xDE),
            (KeyCode::Comma, 0xBC),
            (KeyCode::Period, 0xBE),
            (KeyCode::Minus, 0xBD),
            (KeyCode::Equal, 0xBB),
            (KeyCode::IntlBackslash, 0xE2),
        ];
        for (code, vk) in cases {
            assert_eq!(
                code.to_virtual_key().map(VirtualKey::code_i64),
                Some(*vk),
                "{code:?}"
            );
        }
    }

    #[test]
    fn keycode_unmapped_returns_none() {
        for code in [
            KeyCode::Unidentified,
            KeyCode::NumpadEqual,
            KeyCode::NumpadComma,
        ] {
            assert_eq!(keycode_to_vk(code), None, "{code:?}");
        }
    }

    #[test]
    fn android_table_matches_kotlin_sources() {
        let mut seen = HashSet::new();
        for (android, vk) in ANDROID_KEYCODE_VK_TABLE {
            assert!(seen.insert(*android), "Android keycode {android} 重复");
            assert_eq!(android_keycode_to_vk(*android), Some(VirtualKey(*vk)));
        }
        // AndroidKeyCodes.kt:29-41、:62-65 的逐项锚
        let cases: &[(i32, i64)] = &[
            (3, 0x24),
            (7, 0x30),
            (16, 0x39),
            (19, 0x26),
            (20, 0x28),
            (21, 0x25),
            (22, 0x27),
            (23, 0x0D),
            (29, 0x41),
            (54, 0x5A),
            (61, 0x09),
            (62, 0x20),
            (66, 0x0D),
            (67, 0x08),
            (92, 0x21),
            (93, 0x22),
            (111, 0x1B),
            (123, 0x23),
            (160, 0x0D),
            // AndroidInputAdapter.kt:154-159
            (131, 0x70),
            (142, 0x7B),
            (144, 0x60),
            (153, 0x69),
        ];
        for (android, vk) in cases {
            assert_eq!(
                android_keycode_to_vk(*android).map(VirtualKey::code_i64),
                Some(*vk),
                "android keycode {android}"
            );
        }
        // 表外键：音量/媒体/未知等不得伪造读数（AndroidKeyCodes.kt:42 的 else -> null）
        for android in [
            0, 1, 2, 4, 5, 17, 18, 24, 57, 58, 59, 60, 68, 84, 130, 143, 154, 255, -1,
        ] {
            assert_eq!(
                android_keycode_to_vk(android),
                None,
                "android keycode {android}"
            );
        }
    }

    #[test]
    fn virtual_key_getkey_domain_is_0_to_255() {
        assert_eq!(VirtualKey::new(-1), None);
        assert_eq!(VirtualKey::new(256), None);
        assert_eq!(VirtualKey::new(0).map(VirtualKey::code), Some(0));
        assert_eq!(VirtualKey::new(255).map(VirtualKey::code), Some(255));
        assert_eq!(VirtualKey::MAX_GETKEY, 255);
    }

    #[test]
    fn modifiers_mask_matches_winforms_bits() {
        let cases: &[(Modifiers, i64)] = &[
            (Modifiers::NONE, 0),
            (Modifiers::SHIFT, 1 << 16),
            (Modifiers::CONTROL, 1 << 17),
            (Modifiers::ALT, 1 << 18),
            (
                Modifiers {
                    shift: true,
                    control: true,
                    alt: true,
                },
                0x70000,
            ),
        ];
        for (m, mask) in cases {
            assert_eq!(m.to_emuera_mask(), *mask);
            assert_eq!(Modifiers::from_emuera_mask(*mask), *m);
        }
        // 其它位（如 WinForms Keys.KeyCode 低位、未建模位）不计入三旗标
        assert_eq!(Modifiers::from_emuera_mask(0x0D), Modifiers::NONE);
        assert_eq!(
            Modifiers::from_emuera_mask(-1),
            Modifiers {
                shift: true,
                control: true,
                alt: true
            }
        );
        assert!(Modifiers::NONE.is_empty());
        assert!(!Modifiers::SHIFT.is_empty());
    }
}
