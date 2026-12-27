//! W27-L2 Display 渲染/样式/工具提示族 —— 宿主显示状态下沉。
//!
//! 本文件只放**可观测的命令账本**（headless 内核把语句语义落成宿主状态，供测试与未来
//! 渲染后端消费），不做像素绘制。语义锚：
//! - HTML_PRINT_ISLAND / _CLEAR：Kotlin `host/ConsoleSink.kt:468-469`
//!   `addHtmlIsland` / `clearHtmlIslands`；`StatementExecutor.kt:634-643`。
//! - SETBGIMAGE / REMOVEBGIMAGE / CLEARBGIMAGE：Kotlin `host/GraphicsBuffer.kt`
//!   `setBgImage` / `removeBgImage` / `clearBgImages`；`StatementExecutor.kt:664-686`。
//! - PRINT_RECT / PRINT_SPACE：Kotlin `host/GraphicsSink.kt` `printRect` / `printSpace`；
//!   `StatementExecutor.kt:648-663`（rect 取当前前景色，缺省 0xC0C0C0）。
//! - PRINT_IMG：Kotlin `GraphicsSink.printImage`；`StatementExecutor.kt:647,2762-2789`。
//!
//! 工具提示族（TOOLTIP_*）在本移植目标（Kotlin core-vm）中被显式降级为
//! `ExecResult.Normal // TODO(M4)`（`StatementExecutor.kt:1421-1424,4149-4152`），
//! 无宿主状态，故不在此建账；台账改判 compile_only。

#![forbid(unsafe_code)]

use rusera_vm_types::ErbStr;

use crate::console::HostConsole;
use crate::graphics::HostGraphicsState;

/// 显示命令账本上限：只保留最近这么多条观测记录，长会话不再线性吃内存。
pub const W27_LEDGER_MAX_ENTRIES: usize = 1024;

fn push_bounded<T>(ledger: &mut Vec<T>, entry: T) {
    if ledger.len() >= W27_LEDGER_MAX_ENTRIES {
        let overflow = ledger.len() + 1 - W27_LEDGER_MAX_ENTRIES;
        ledger.drain(..overflow);
    }
    ledger.push(entry);
}

// ===== HTML_PRINT_ISLAND =====

impl HostConsole {
    /// HTML_PRINT_ISLAND：追加一条岛文本（Kotlin `ConsoleSink.addHtmlIsland`）。
    pub fn add_html_island(&mut self, text: ErbStr) {
        self.html_islands.push(text);
    }

    /// HTML_PRINT_ISLAND_CLEAR：清空全部岛（Kotlin `clearHtmlIslands`）。
    pub fn clear_html_islands(&mut self) {
        self.html_islands.clear();
    }

    /// 当前岛文本快照（只读观测；顺序即执行顺序）。
    pub fn html_islands(&self) -> &[ErbStr] {
        &self.html_islands
    }
}

// ===== 背景图 / 显示图形 / 图片打印 =====

/// SETBGIMAGE / REMOVEBGIMAGE / CLEARBGIMAGE 三类背景图命令。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BgImageOp {
    /// SETBGIMAGE：设置（name, depth, opacity；后两者可缺省）。
    Set,
    /// REMOVEBGIMAGE：按名移除。
    Remove,
    /// CLEARBGIMAGE：清空全部。
    Clear,
}

/// 一条背景图命令账本记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BgImageCmd {
    pub op: BgImageOp,
    pub name: String,
    pub depth: Option<i64>,
    pub opacity: Option<i64>,
}

/// PRINT_RECT / PRINT_SPACE 显示图形种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayShapeKind {
    /// PRINT_RECT：矩形（带前景色）。
    Rect,
    /// PRINT_SPACE：空格块（无前景色）。
    Space,
}

/// 一条控制台显示图形命令（参数为 `(值, 是否像素单位)`，对齐 Kotlin `(num, isPx)`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayShapeCmd {
    pub kind: DisplayShapeKind,
    pub params: Vec<(i64, bool)>,
    /// PRINT_RECT 的前景色（RGB）；PRINT_SPACE 为 `None`。
    pub color: Option<(u8, u8, u8)>,
}

/// PRINT_IMG 图片打印命令（name / nameb / namem + 像素参数）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrintImageCmd {
    pub name: String,
    pub name_b: Option<String>,
    pub name_m: Option<String>,
    pub params: Vec<(i64, bool)>,
}

impl HostGraphicsState {
    /// SETBGIMAGE（Kotlin `StatementExecutor.kt:664-678`）。
    pub fn set_bg_image(
        &mut self,
        name: impl Into<String>,
        depth: Option<i64>,
        opacity: Option<i64>,
    ) {
        push_bounded(&mut self.bg_image_cmds, BgImageCmd {
            op: BgImageOp::Set,
            name: name.into(),
            depth,
            opacity,
        });
    }

    /// REMOVEBGIMAGE（`:679-683`）。
    pub fn remove_bg_image(&mut self, name: impl Into<String>) {
        push_bounded(&mut self.bg_image_cmds, BgImageCmd {
            op: BgImageOp::Remove,
            name: name.into(),
            depth: None,
            opacity: None,
        });
    }

    /// CLEARBGIMAGE（`:684-686`）。
    pub fn clear_bg_images(&mut self) {
        push_bounded(&mut self.bg_image_cmds, BgImageCmd {
            op: BgImageOp::Clear,
            name: String::new(),
            depth: None,
            opacity: None,
        });
    }

    /// 背景图命令账本（只读）。
    pub fn bg_image_cmds(&self) -> &[BgImageCmd] {
        &self.bg_image_cmds
    }

    /// PRINT_RECT（Kotlin `:656-657`，前景色由调用方按当前控制台色/缺省 0xC0C0C0 解析）。
    pub fn print_rect(&mut self, params: Vec<(i64, bool)>, color: (u8, u8, u8)) {
        push_bounded(&mut self.display_shapes, DisplayShapeCmd {
            kind: DisplayShapeKind::Rect,
            params,
            color: Some(color),
        });
    }

    /// PRINT_SPACE（Kotlin `:658-660`）。
    pub fn print_space(&mut self, params: Vec<(i64, bool)>) {
        push_bounded(&mut self.display_shapes, DisplayShapeCmd {
            kind: DisplayShapeKind::Space,
            params,
            color: None,
        });
    }

    /// 显示图形命令账本（只读）。
    pub fn display_shapes(&self) -> &[DisplayShapeCmd] {
        &self.display_shapes
    }

    /// PRINT_IMG（Kotlin `:2781-2786`）。
    pub fn print_image(
        &mut self,
        name: String,
        name_b: Option<String>,
        name_m: Option<String>,
        params: Vec<(i64, bool)>,
    ) {
        push_bounded(&mut self.print_images, PrintImageCmd {
            name,
            name_b,
            name_m,
            params,
        });
    }

    /// 图片打印命令账本（只读）。
    pub fn print_images(&self) -> &[PrintImageCmd] {
        &self.print_images
    }
}

// 兼容旧公开访问器名（保留一版）；新调用统一用无波次前缀的语义名。
impl HostConsole {
    #[doc(hidden)]
    pub fn w27_add_html_island(&mut self, text: ErbStr) {
        self.add_html_island(text);
    }
    #[doc(hidden)]
    pub fn w27_clear_html_islands(&mut self) {
        self.clear_html_islands();
    }
    #[doc(hidden)]
    pub fn w27_html_islands(&self) -> &[ErbStr] {
        self.html_islands()
    }
}

impl HostGraphicsState {
    #[doc(hidden)]
    pub fn w27_set_bg_image(
        &mut self,
        name: impl Into<String>,
        depth: Option<i64>,
        opacity: Option<i64>,
    ) {
        self.set_bg_image(name, depth, opacity);
    }
    #[doc(hidden)]
    pub fn w27_remove_bg_image(&mut self, name: impl Into<String>) {
        self.remove_bg_image(name);
    }
    #[doc(hidden)]
    pub fn w27_clear_bg_images(&mut self) {
        self.clear_bg_images();
    }
    #[doc(hidden)]
    pub fn w27_bg_image_cmds(&self) -> &[BgImageCmd] {
        self.bg_image_cmds()
    }
    #[doc(hidden)]
    pub fn w27_print_rect(&mut self, params: Vec<(i64, bool)>, color: (u8, u8, u8)) {
        self.print_rect(params, color);
    }
    #[doc(hidden)]
    pub fn w27_print_space(&mut self, params: Vec<(i64, bool)>) {
        self.print_space(params);
    }
    #[doc(hidden)]
    pub fn w27_display_shapes(&self) -> &[DisplayShapeCmd] {
        self.display_shapes()
    }
    #[doc(hidden)]
    pub fn w27_print_image(
        &mut self,
        name: String,
        name_b: Option<String>,
        name_m: Option<String>,
        params: Vec<(i64, bool)>,
    ) {
        self.print_image(name, name_b, name_m, params);
    }
    #[doc(hidden)]
    pub fn w27_print_images(&self) -> &[PrintImageCmd] {
        self.print_images()
    }
}

#[cfg(test)]
mod host_builtins_p2_ledger_tests {
    use super::*;

    #[test]
    fn display_command_ledgers_are_bounded_to_latest_entries() {
        let mut g = HostGraphicsState::default();
        let total = W27_LEDGER_MAX_ENTRIES + 3;
        for i in 0..total {
            g.set_bg_image(format!("bg{i}"), None, None);
            g.print_rect(vec![(i as i64, false)], (1, 2, 3));
            g.print_image(format!("img{i}"), None, None, vec![]);
        }
        let bg = g.bg_image_cmds();
        assert_eq!(bg.len(), W27_LEDGER_MAX_ENTRIES);
        assert_eq!(bg.first().unwrap().name, "bg3", "oldest three dropped, FIFO order kept");
        assert_eq!(bg.last().unwrap().name, format!("bg{}", total - 1));
        let shapes = g.display_shapes();
        assert_eq!(shapes.len(), W27_LEDGER_MAX_ENTRIES);
        assert_eq!(shapes.first().unwrap().params[0].0, 3);
        assert_eq!(shapes.last().unwrap().params[0].0, (total - 1) as i64);
        let imgs = g.print_images();
        assert_eq!(imgs.len(), W27_LEDGER_MAX_ENTRIES);
        assert_eq!(imgs.first().unwrap().name, "img3");
        assert_eq!(imgs.last().unwrap().name, format!("img{}", total - 1));
    }
}
