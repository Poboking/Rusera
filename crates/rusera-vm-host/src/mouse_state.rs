//! W26-L4：`core/host/MouseState.kt` 等价移植（鼠标现场 + FLOWINPUT 标志组）。
//!
//! 语义锚（Kotlin 源 `host/MouseState.kt`，C# 权威在 `reference/emuera-cs/`）：
//! - 坐标口径：`host/MouseState.kt:20-41`；C# `EmueraConsole.cs:2257-2266`（PointToClient）、
//!   `:2263-2264`（Y 减 ClientHeight）、`:2259-2262`（窗口未创建 → (0,0)）、`FunctionMethodCreator.cs:7861,7857`。
//! - MOUSEB 刷新：`host/MouseState.kt:187-210`；C# `FunctionMethodCreator.cs:7876-7883`
//!   （先存 AlwaysRefresh 置 true，仅客户区内调 MoveMouse，finally 还原）。
//! - MOUSEB 返回串：`host/MouseState.kt:212-232`；C# `FunctionMethodCreator.cs:7884-7896`。
//! - 流式输入标志：`host/MouseState.kt:251-287`；C# `Process.cs:104-114,185,2052-2087`。
//!
//! Rust 侧 `HostInput`（`src/input.rs`）是「宿主直接注入 mouse_x/mouse_y/button」的无头桥；
//! 本模块补的是 Kotlin `MouseState` 那份**带窗口创建门、Y 位移、命中刷新与按钮值分支**的
//! 每 VM 活状态，经 `host_logic::RuntimeAux` 槽取用（`mouse_state_of`），与 Kotlin `mouseStateOf(aux)` 同入口。

use crate::host_logic::{AuxTypeError, RuntimeAux};

/// 指向态 —— 原版 `ConsoleButtonString` 中与 MOUSEB 相关的四字段。
/// 锚：`host/MouseState.kt:244-249`；C# `ConsoleButtonString.cs:13-140`。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConsoleButtonPointing {
    /// 是否按钮（纯文本段构造置 false；C# `ConsoleButtonString.cs:68-78`）。
    pub is_button: bool,
    /// 是否整型输入按钮（整型构造；C# `:80-95`）。
    pub is_integer: bool,
    /// 整型输入值（`Inputs = input.ToString()`；C# `:85`）。
    pub input: i64,
    /// 字符串输入值（C# `:97-110 / :126-140`）。
    pub inputs: String,
}

/// 鼠标现场状态（MOUSE 族数据源）——宿主可写、core 只读的每 VM 状态。
/// 锚：`host/MouseState.kt:61-233`。
///
/// 单线程 VM 宿主（`HostBundle` 非 `Sync`），故钩子用普通 `Box<dyn Fn>`；
/// desktop native 为 winit 事件 → `InputQueue` → VM 泵的单线程模型，鼠标现场同线程读写，
/// 无跨线程发布；若未来多线程 realturn 宿主再按 `Rc/RefCell` 桥复核可见性。
pub struct MouseState {
    /// 指针客户区原始 X（PointToClient 之后、位移之前；`EmueraConsole.cs:2263`）。
    pointer_x: i32,
    /// 指针客户区原始 Y（向下为正，未减 client_height；`EmueraConsole.cs:2263`）。
    pointer_y: i32,
    /// `MainPicBox.Width`（越界判定右边界；`EmueraConsole.cs:232`）。
    client_width: i32,
    /// `MainPicBox.Height`（MOUSEY 位移量 + 越界下边界；`EmueraConsole.cs:234`）。
    client_height: i32,
    /// 窗口是否已创建（`window != null && window.Created`；`EmueraConsole.cs:2259`）。
    pub window_created: bool,
    /// 当前指向的按钮串（`Console.PointingSring`；`EmueraConsole.cs:437`）；None = 无指向。
    pub pointing: Option<ConsoleButtonPointing>,
    /// 原版 `Console.AlwaysRefresh`（`EmueraConsole.cs:184`）；MOUSEB 调用期间临时置 true。
    pub always_refresh: bool,
    /// 命中测试钩子 = 原版 `Console.MoveMouse(point)`（`EmueraConsole.cs:2268` 起）的替身；
    /// None = 宿主无命中能力 → 指向态保持不变。
    pub hit_test: Option<Box<dyn Fn(i32, i32) -> Option<ConsoleButtonPointing>>>,
    /// 弃用警告记录钩子（MOUSESKIP 用；`FunctionMethodCreator.cs:3635-3638`）。
    pub warn_recorder: Option<Box<dyn FnMut(&str)>>,
    /// 指针坐标 → 脚本 px 折算（`mouse_x/mouse_y` 读数口径）；None = 恒等。
    pub pointer_to_script_px: Option<Box<dyn Fn(i64) -> i64>>,
}

impl Default for MouseState {
    fn default() -> Self {
        Self::new()
    }
}

impl MouseState {
    pub fn new() -> Self {
        Self {
            pointer_x: 0,
            pointer_y: 0,
            client_width: 0,
            client_height: 0,
            window_created: false,
            pointing: None,
            always_refresh: false,
            hit_test: None,
            warn_recorder: None,
            pointer_to_script_px: None,
        }
    }

    /// 一次写入鼠标现场（客户区原始坐标）——成对原子入口。锚：`host/MouseState.kt:147-149`。
    pub fn set_pointer_position(&mut self, x: i32, y: i32) {
        self.pointer_x = x;
        self.pointer_y = y;
    }

    /// 一次写入客户区尺寸（宿主 resize / 首帧）——成对原子入口。锚：`host/MouseState.kt:151-154`。
    pub fn set_client_size(&mut self, width: i32, height: i32) {
        self.client_width = width;
        self.client_height = height;
    }

    pub fn client_width(&self) -> i32 {
        self.client_width
    }
    pub fn set_client_width(&mut self, value: i32) {
        self.client_width = value;
    }
    pub fn client_height(&self) -> i32 {
        self.client_height
    }
    pub fn set_client_height(&mut self, value: i32) {
        self.client_height = value;
    }
    pub fn position_x(&self) -> i32 {
        self.pointer_x
    }
    pub fn set_position_x(&mut self, value: i32) {
        self.pointer_x = value;
    }
    pub fn position_y(&self) -> i32 {
        self.pointer_y
    }
    pub fn set_position_y(&mut self, value: i32) {
        self.pointer_y = value;
    }

    /// `MOUSEX` 读数（脚本 px）：窗口未创建 → 0（`EmueraConsole.cs:2259-2262`、
    /// `FunctionMethodCreator.cs:7861`）。锚：`host/MouseState.kt:160`。
    pub fn mouse_x(&self) -> i64 {
        if self.window_created {
            self.to_script_px(self.pointer_x as i64)
        } else {
            0
        }
    }

    /// `MOUSEY` 读数（脚本 px）：窗口未创建 → 0；否则原始 Y 减 client_height
    /// （`EmueraConsole.cs:2264`、`FunctionMethodCreator.cs:7857`）。可视区内恒为 ≤0 负值，
    /// 原版口径勿「顺手修正」。锚：`host/MouseState.kt:169`。
    pub fn mouse_y(&self) -> i64 {
        if self.window_created {
            self.to_script_px((self.pointer_y - self.client_height) as i64)
        } else {
            0
        }
    }

    fn to_script_px(&self, device_px: i64) -> i64 {
        match &self.pointer_to_script_px {
            Some(f) => f(device_px),
            None => device_px,
        }
    }

    /// 原始点是否落在 `MainPicBox.ClientRectangle` 内（WinForms 半开区间
    /// `[0,Width) × [0,Height)`；`FunctionMethodCreator.cs:7879`）。锚：`host/MouseState.kt:181-185`。
    pub fn is_pointer_in_client_area(&self) -> bool {
        self.pointer_x >= 0
            && self.pointer_x < self.client_width
            && self.pointer_y >= 0
            && self.pointer_y < self.client_height
    }

    /// MOUSEB 刷新动作（`FunctionMethodCreator.cs:7876-7883` 逐句复刻）：
    /// 存 AlwaysRefresh 置 true，仅窗口已创建且原始点在客户区内才调 hit_test，随后还原。
    /// 返回是否执行了刷新（false = 越界/窗口未创建/无钩子 → 指向态原样保留）。
    /// 锚：`host/MouseState.kt:196-210`。
    pub fn refresh_pointing_for_button(&mut self) -> bool {
        let saved = self.always_refresh;
        self.always_refresh = true;
        let done = self.refresh_inner();
        self.always_refresh = saved;
        done
    }

    fn refresh_inner(&mut self) -> bool {
        if !self.window_created {
            return false; // 原版此处 NRE（:7877 无防护）；移植侧视为不可用。
        }
        let (x, y, w, h) = (
            self.pointer_x,
            self.pointer_y,
            self.client_width,
            self.client_height,
        );
        if x < 0 || x >= w || y < 0 || y >= h {
            return false; // :7879 越界：不刷新指向态。
        }
        let hit = match self.hit_test.as_ref() {
            Some(f) => f,
            None => return false,
        };
        self.pointing = hit(x, y); // :7881 = MoveMouse(point)
        true
    }

    /// MOUSEB 返回串（`FunctionMethodCreator.cs:7884-7896` 逐分支）。
    /// 锚：`host/MouseState.kt:227-232`。
    pub fn button_value(&self) -> String {
        let p = match &self.pointing {
            Some(p) => p,
            None => return String::new(), // :7884 判空后 :7896 return ""
        };
        if !p.is_button {
            return String::new(); // 纯文本段 → ""（:7886-7889）
        }
        if p.is_integer {
            return p.input.to_string(); // 整型输入值十进制串（:7890-7892）
        }
        p.inputs.clone() // 字符串按钮 → Inputs（:7893-7894）
    }
}

/// 流式输入标志组（`FLOWINPUT` / `FLOWINPUTS` 写入目标）。
/// 锚：`host/MouseState.kt:269-287`；C# `Process.cs:104-114,185`。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FlowInputFlags {
    /// `Process.flowinputDef`（`Process.cs:104`；FLOWINPUT 第 1 参数原样存 long）。
    pub flowinput_def: i64,
    /// `Process.flowinput`（`:106`；第 2 参数非 0 → true；`:8488`。消费方 :2055 总闸）。
    pub flowinput: bool,
    /// `Process.flowinputCanSkip`（`:108`；第 3 参数；`:8492`。消费方 :2079 与 MesSkip 合取）。
    pub flowinput_can_skip: bool,
    /// `Process.flowinputForceSkip`（`:114`；第 4 参数；`:8496`。消费方 :2071 优先级高于 canSkip）。
    pub flowinput_force_skip: bool,
    /// `Process.flowinputString`（`:112`；FLOWINPUTS 第 1 参数；`:8524`。消费方 :2062 决定 InputType）。
    pub flowinput_string: bool,
    /// `Process.flowinputDefString`（`:110`；FLOWINPUTS 第 2 参数；`:8527`。消费方 :2060 受总闸门控）。
    pub flowinput_def_string: String,
}

/// aux 槽名：鼠标现场（`host/MouseState.kt:290`）。
pub const MOUSE_AUX_SLOT: &str = "mouse";
/// aux 槽名：流式输入标志（`host/MouseState.kt:293`）。
pub const FLOW_INPUT_AUX_SLOT: &str = "mouseflow";

/// 取（或建）本 VM 的鼠标现场。宿主与 fn 层都必须走这里，禁止各自另存一份。
/// 锚：`host/MouseState.kt:296`。
pub fn mouse_state_of(aux: &mut RuntimeAux) -> Result<&mut MouseState, AuxTypeError> {
    aux.slot(MOUSE_AUX_SLOT, MouseState::new)
}

/// 取（或建）本 VM 的流式输入标志。锚：`host/MouseState.kt:299`。
pub fn flow_input_flags_of(aux: &mut RuntimeAux) -> Result<&mut FlowInputFlags, AuxTypeError> {
    aux.slot(FLOW_INPUT_AUX_SLOT, FlowInputFlags::default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_y_is_raw_minus_client_height_and_gated_by_window() {
        let mut m = MouseState::new();
        m.set_client_size(800, 600);
        m.set_pointer_position(100, 599);
        // 窗口未创建：MOUSEX/MOUSEY 均 0（EmueraConsole.cs:2259-2262）。
        assert_eq!(m.mouse_x(), 0);
        assert_eq!(m.mouse_y(), 0);
        m.window_created = true;
        assert_eq!(m.mouse_x(), 100);
        // 599 - 600 = -1：可视区最后一行给出 -1，顶边 0-600=-600。
        assert_eq!(m.mouse_y(), -1);
        m.set_pointer_position(100, 0);
        assert_eq!(m.mouse_y(), -600);
    }

    #[test]
    fn script_px_hook_applies_after_displacement() {
        let mut m = MouseState::new();
        m.window_created = true;
        m.set_client_size(100, 100);
        m.set_pointer_position(10, 90); // 90-100=-10 设备 px
        m.pointer_to_script_px = Some(Box::new(|d| d * 2));
        // 位移先在设备像素做完，再整段折脚本 px（避免逐段折算放大差值）。
        assert_eq!(m.mouse_y(), -20);
        assert_eq!(m.mouse_x(), 20);
    }

    #[test]
    fn refresh_out_of_bounds_keeps_stale_pointing_and_restores_always_refresh() {
        let mut m = MouseState::new();
        m.window_created = true;
        m.set_client_size(100, 100);
        m.set_pointer_position(150, 50); // 越界（x >= width）
        m.pointing = Some(ConsoleButtonPointing {
            is_button: true,
            is_integer: false,
            inputs: "STALE".into(),
            ..Default::default()
        });
        m.hit_test = Some(Box::new(|_, _| {
            panic!("越界不应调用命中测试");
        }));
        assert!(!m.refresh_pointing_for_button());
        assert!(m.always_refresh == false); // finally 还原
        assert_eq!(m.pointing.as_ref().unwrap().inputs, "STALE");
        assert_eq!(m.button_value(), "STALE");
    }

    #[test]
    fn refresh_in_bounds_invokes_hit_test_and_button_value_branches() {
        let mut m = MouseState::new();
        m.window_created = true;
        m.set_client_size(100, 100);
        m.set_pointer_position(10, 20);
        m.hit_test = Some(Box::new(|x, y| {
            assert_eq!((x, y), (10, 20));
            Some(ConsoleButtonPointing {
                is_button: true,
                is_integer: true,
                input: 42,
                ..Default::default()
            })
        }));
        assert!(m.refresh_pointing_for_button());
        assert!(!m.always_refresh);
        assert_eq!(m.button_value(), "42");

        // 纯文本段（is_button=false）→ 空串。
        m.pointing = Some(ConsoleButtonPointing {
            is_button: false,
            inputs: "text".into(),
            ..Default::default()
        });
        assert_eq!(m.button_value(), "");

        // 字符串按钮 → inputs。
        m.pointing = Some(ConsoleButtonPointing {
            is_button: true,
            is_integer: false,
            inputs: "L".into(),
            ..Default::default()
        });
        assert_eq!(m.button_value(), "L");

        // 无指向 → 空串。
        m.pointing = None;
        assert_eq!(m.button_value(), "");
    }

    #[test]
    fn client_area_is_half_open_and_flow_flags_default() {
        let mut m = MouseState::new();
        m.set_client_size(10, 10);
        m.set_pointer_position(0, 0);
        assert!(m.is_pointer_in_client_area());
        m.set_pointer_position(9, 9);
        assert!(m.is_pointer_in_client_area());
        m.set_pointer_position(10, 0);
        assert!(!m.is_pointer_in_client_area());
        m.set_pointer_position(0, -1);
        assert!(!m.is_pointer_in_client_area());

        let f = FlowInputFlags::default();
        assert_eq!(f.flowinput_def, 0);
        assert!(!f.flowinput);
        assert!(!f.flowinput_can_skip);
        assert!(!f.flowinput_force_skip);
        assert!(!f.flowinput_string);
        assert_eq!(f.flowinput_def_string, "");
    }

    #[test]
    fn aux_slot_accessors_share_one_instance() {
        let mut aux = RuntimeAux::new();
        {
            let mouse = mouse_state_of(&mut aux).unwrap();
            mouse.window_created = true;
            mouse.set_pointer_position(3, 4);
        }
        let mouse2 = mouse_state_of(&mut aux).unwrap();
        assert!(mouse2.window_created);
        assert_eq!((mouse2.position_x(), mouse2.position_y()), (3, 4));

        let flags = flow_input_flags_of(&mut aux).unwrap();
        flags.flowinput = true;
        let flags2 = flow_input_flags_of(&mut aux).unwrap();
        assert!(flags2.flowinput);
    }
}
