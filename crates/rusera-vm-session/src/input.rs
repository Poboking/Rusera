//! 输入提交 seam（A5 会话侧；等待 `w2-input`/`w2-core` 接线）。
//! 本模块只定义队列与事件形状，不猜输入映射语义：Openning 菜单、`WAIT_INPUT` 的
//! 数值/字符串解析、按键等待等由后续输入状态机把事件转换为对应内核供给。
#![forbid(unsafe_code)]

use std::collections::VecDeque;

use rusera_vm_input::event::InputEvent as VmInputEvent;

/// CBG/指针点击的 WinForms 左键缺省位（`MouseButtons.Left`，写入 `RESULT:1`）。
///
/// 与 Kotlin `QueueInputSink.MOUSE_BUTTON_LEFT_BITS`、wire
/// `INPUT_MOUSE_BUTTON_LEFT_BITS` 同值；`0x100000` 是按钮位，不是左键编号。
pub const CBG_MOUSE_BUTTON_LEFT_BITS: i64 = 0x10_0000;

/// 会话最近一次被接受的指针现场（坐标顶左原点、按钮位与取色值保持调用方原值）。
///
/// 只是 session 单线程所有权下的普通字段，不加锁、不跨线程共享；由带 pointer 的提交入口
/// 在等待匹配后写入，并在同一调用内传给 exec 产生 `RESULT:0..5`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointerInputState {
    /// 客户区 X（像素，可负）。
    pub client_x: i32,
    /// 客户区从顶部原点的 Y（像素，可负）；exec 负责减客户区高度换算底左原点。
    pub client_y_from_top: i32,
    /// 客户区像素高度（非负）。
    pub client_height_px: u32,
    /// WinForms `MouseButtons` 位值；FFI 缺省左键 `0x100000`，右键 `0x200000`。
    pub mouse_button_bits: i64,
    /// CBG 取色命中值（`0xRRGGBB`，可带高位），落 `RESULT:4`。
    pub color_value: i64,
}

/// 一次宿主输入事件（最小形状）。
#[derive(Clone, Debug, PartialEq)]
pub enum InputEvent {
    /// 文本/数值行输入（`WAIT_INPUT` 的输入值）。
    Line(String),
    /// 菜单/指令选择。`Choice(0)` = 开屏菜单「新游戏」；`Choice(1)` = 「读档」
    ///（`Process.cs:2169-2190`，开屏 systemResult 语义）。
    Choice(i64),
    /// 取消本次等待：不供给输入，等待点保持等待。
    Cancel,
    /// W2-wire：直接携带归一输入事件（Key/Mouse/Pointer/Touch/Ime），
    /// 供 `WaitKey`/`Click`/`AnyKey` 直喂 [`rusera_vm_input::wait::WaitMachine`]，
    /// 不经 `Line` → ImeCommit+Return 的折叠（`legacy_to_vm_events` 原样透传）。
    Vm(VmInputEvent),
}

// 注：`VmInputEvent` 含 f64（Wheel/Pointer 坐标），不实现 `Eq`，故本枚举只派生 `PartialEq`。

/// VM 语句输入队列（FIFO）：宿主经 `Session::submit_input` 注入，`tick` 在等待态消费
/// 队首事件并交 `WaitMachine` 归一；`Cancel` 不供给输入、等待点保持。
#[derive(Clone, Debug, Default)]
pub struct InputQueue {
    events: VecDeque<InputEvent>,
}

impl InputQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, event: InputEvent) {
        self.events.push_back(event);
    }

    /// 队首插入一批行事件，保持给定顺序（首段最先被 `pop`）。
    /// SEQUENCEINPUT 序列在等待进入时入队首：C# `WaitInput` 先查 `hasSequenceInput`
    /// （`EmueraConsole.cs:718-723`），序列段优先于外部已排队提交。
    pub fn push_front_lines(&mut self, lines: Vec<String>) {
        for line in lines.into_iter().rev() {
            self.events.push_front(InputEvent::Line(line));
        }
    }

    pub fn pop(&mut self) -> Option<InputEvent> {
        self.events.pop_front()
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn clear(&mut self) {
        self.events.clear();
    }
}
