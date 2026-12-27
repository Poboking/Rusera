//! 控制台文本框内存态（W28-L4，`ConsoleBuiltinHost.kt:425-458` `ConsoleTextBox`）。
//!
//! 原版 `Window.TextBox` 的 `ChangeTextBox` / `SetTextBoxPos` / `ResetTextBoxPos`
//! （`FunctionMethodCreator.cs:3079-3108`、`:8357-8371`）只改文本与位置三类状态；
//! 绘制归宿主，脚本语义只需可读写。
//!
//! 跨线程可见性：Kotlin 侧 `@Volatile`（UI 线程写、VM 线程读）；Rust 单线程
//! 会话内由 `Session` 串行驱动，跨线程投递由上层用 `Arc<Mutex<_>>` 包裹，
//! 本类型不内置锁（与 exec/session 其余状态一致）。
#![forbid(unsafe_code)]

/// 控制台文本框：文本 + 位置（x, y, width）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConsoleTextBox {
    text: String,
    x: i32,
    y: i32,
    width: i32,
}

impl ConsoleTextBox {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn x(&self) -> i32 {
        self.x
    }

    pub fn y(&self) -> i32 {
        self.y
    }

    pub fn width(&self) -> i32 {
        self.width
    }
}

/// 控制台文本框宿主能力位（Kotlin `core/fn/TextBoxHost.kt` 形状：
/// `setText` / `moveTextBox` / `resetTextBoxPos`）。
///
/// 注：`rusera-vm-fn` 尚未移植 `TextBoxHost` trait（2026-12-22 盘点全 crate 无此 trait），
/// 本 crate 先定义 session 侧 seam；待 fn crate 落地同名 trait 后，宿主装配可直接把
/// [`ConsoleTextBox`] 接入，无需改本类型。
pub trait TextBoxHost {
    fn set_text(&mut self, text: &str);
    fn move_text_box(&mut self, x: i32, y: i32, width: i32);
    fn reset_text_box_pos(&mut self);
}

/// 文本修改三方法的唯一实现（`ConsoleBuiltinHost.kt:443-457`）；不再在固有 impl 复制一份。
impl TextBoxHost for ConsoleTextBox {
    fn set_text(&mut self, text: &str) {
        self.text = text.to_string();
    }

    fn move_text_box(&mut self, x: i32, y: i32, width: i32) {
        self.x = x;
        self.y = y;
        self.width = width;
    }

    fn reset_text_box_pos(&mut self) {
        self.x = 0;
        self.y = 0;
        self.width = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_text_and_move_then_reset_keeps_text() {
        let mut tb = ConsoleTextBox::new();
        tb.set_text("hello");
        tb.move_text_box(12, 34, 560);
        assert_eq!(tb.text(), "hello");
        assert_eq!((tb.x(), tb.y(), tb.width()), (12, 34, 560));
        tb.reset_text_box_pos();
        assert_eq!((tb.x(), tb.y(), tb.width()), (0, 0, 0));
        assert_eq!(tb.text(), "hello");
    }

    #[test]
    fn default_is_empty_and_zeroed() {
        let tb = ConsoleTextBox::new();
        assert_eq!(tb.text(), "");
        assert_eq!((tb.x(), tb.y(), tb.width()), (0, 0, 0));
    }

    #[test]
    fn trait_dispatch_through_text_box_host() {
        let mut tb = ConsoleTextBox::new();
        {
            let host: &mut dyn TextBoxHost = &mut tb;
            host.set_text("via-trait");
            host.move_text_box(12, 34, 560);
        }
        assert_eq!(tb.text(), "via-trait");
        assert_eq!((tb.x(), tb.y(), tb.width()), (12, 34, 560));
        {
            let host: &mut dyn TextBoxHost = &mut tb;
            host.reset_text_box_pos();
        }
        assert_eq!((tb.x(), tb.y(), tb.width()), (0, 0, 0));
        assert_eq!(tb.text(), "via-trait");
    }
}
