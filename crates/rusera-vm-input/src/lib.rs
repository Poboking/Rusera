//! rusera-vm-input：输入事件归一化与输入队列（W2 清单 B1 数据面）。
//!
//! 把桌面/移动窗口层产生的键位 / 文本 / 鼠标 / 滚轮 / 尺寸事件归一为内核可消费的
//! [`event::InputEvent`]，并提供确定性输入队列（[`queue::InputQueue`]）与外部单调时钟驱动的
//! 等待输入状态机（[`wait::WaitMachine`] / [`wait::WaitState`]）。
//!
//! 模块：
//! - [`event`]：`InputEvent` 与原始输入事件的归一入口（含 winit 键位 [`keymap::KeyCode`] 与
//!   Android keycode 的适配，不在本 crate 里依赖 winit / Android）。
//! - [`keymap`]：键码映射真值表（对齐 WinForms `Keys` 数值与 `AndroidKeyCodes.toWinVirtualKey`）。
//! - [`queue`]：FIFO 输入队列（容量、溢出策略、丢弃计数、`next`/`drain`/`wait_for`）。
//! - [`wait`]：等待输入状态机（AnyKey / Text / Number / Click / WaitKey）与命中区测试。

pub mod event;
pub mod keymap;
pub mod queue;
pub mod wait;

pub use event::{
    ElementState, InputEvent, KeyEvent, MouseButton, PhysicalKey, RawInputEvent, RawKeyEvent,
    RawWheelDelta, TouchPhase, WheelUnit,
};
pub use keymap::{
    android_keycode_to_vk, keycode_to_vk, KeyCode, Modifiers, VirtualKey, ANDROID_KEYCODE_VK_TABLE,
    KEYCODE_VK_TABLE,
};
pub use queue::{Enqueue, InputQueue, OverflowPolicy};
pub use wait::{any_key_confirms, hit_test, HitRegion, WaitMachine, WaitOutcome, WaitState, WaitValue};
