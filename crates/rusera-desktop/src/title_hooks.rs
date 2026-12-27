//! `GotoTitleHostHooks` 的 desktop 生产实现（跨面接缝）。
//!
//! `rusera-vm-session` 定义 trait 并持有 `Box<dyn GotoTitleHostHooks: Send>`；但 session 内
//! `HostBundle` 含 `Rc<RefCell<_>>`（`!Send`），hooks 无法直接持有其引用。故 hooks 只把
//! session 回标题时的四个清场动作写入 [`TitleClearBus`]（`Send`），由
//! [`crate::session::NativeSession::goto_title`] 在壳层 `&mut self` 上下文消费：经
//! `NativeSession::host_mut()` 调 host 真实清理，并清 desktop 侧显示投影。
//!
//! 调用顺序对齐 Kotlin `ProcessRuntime.kt:6725-6738`：clearDisplay → unloadGraphicList →
//! setRedraw(REDRAW_NORMAL) → resetStyle。

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use rusera_vm_session::GotoTitleHostHooks;

const CLEAR_DISPLAY: u8 = 1 << 0;
const UNLOAD_GRAPHIC_LIST: u8 = 1 << 1;
const SET_REDRAW_NORMAL: u8 = 1 << 2;
const RESET_STYLE: u8 = 1 << 3;

/// session → desktop 壳的回标题清场请求（一次性四动作快照）。
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct TitleClearFlags {
    pub clear_display: bool,
    pub unload_graphic_list: bool,
    pub set_redraw_normal: bool,
    pub reset_style: bool,
}

/// 无锁回标题请求总线：单线程壳层只做位标记与 `swap(0)`，多个 hook 乱序到达仍不丢标志。
#[derive(Clone, Default, Debug)]
pub struct TitleClearBus {
    pending: Arc<AtomicU8>,
}

impl TitleClearBus {
    /// 取走并复位全部标志（壳层消费侧）。
    pub fn take(&self) -> TitleClearFlags {
        let bits = self.pending.swap(0, Ordering::AcqRel);
        TitleClearFlags {
            clear_display: bits & CLEAR_DISPLAY != 0,
            unload_graphic_list: bits & UNLOAD_GRAPHIC_LIST != 0,
            set_redraw_normal: bits & SET_REDRAW_NORMAL != 0,
            reset_style: bits & RESET_STYLE != 0,
        }
    }

    fn mark(&self, bit: u8) {
        self.pending.fetch_or(bit, Ordering::AcqRel);
    }
}

/// 注入 session 的 desktop hooks：仅写总线，不碰 `!Send` 的 `HostBundle`。
pub struct DesktopGotoTitleHooks {
    bus: TitleClearBus,
}

impl DesktopGotoTitleHooks {
    pub fn new(bus: TitleClearBus) -> Self {
        Self { bus }
    }
}

impl GotoTitleHostHooks for DesktopGotoTitleHooks {
    fn clear_display(&mut self) {
        self.bus.mark(CLEAR_DISPLAY);
    }

    fn unload_graphic_list(&mut self) {
        self.bus.mark(UNLOAD_GRAPHIC_LIST);
    }

    fn set_redraw_normal(&mut self) {
        self.bus.mark(SET_REDRAW_NORMAL);
    }

    fn reset_style(&mut self) {
        self.bus.mark(RESET_STYLE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_title_hooks_accumulate_and_take_is_one_shot() {
        let bus = TitleClearBus::default();
        let mut hooks = DesktopGotoTitleHooks::new(bus.clone());
        hooks.clear_display();
        hooks.unload_graphic_list();
        hooks.set_redraw_normal();
        hooks.reset_style();
        hooks.clear_display();
        let flags = bus.take();
        assert_eq!(
            flags,
            TitleClearFlags {
                clear_display: true,
                unload_graphic_list: true,
                set_redraw_normal: true,
                reset_style: true,
            }
        );
        assert_eq!(bus.take(), TitleClearFlags::default());
    }
}
