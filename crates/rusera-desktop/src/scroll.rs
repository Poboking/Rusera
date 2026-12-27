//! 控制台滚轮滚动状态（契约 §2.2 第 1 项「滚轮滚动控制台」）。
//!
//! 纯逻辑、不依赖 winit：desktop 会话把归一 [`InputEvent::Wheel`]
//! （[`rusera_vm_input::InputEvent`]）翻译成期望的首行下标 / 尾部跟随标志，再由
//! `DisplayState::set_scroll` 喂给 present 合成器
//! （`ConsoleFrameComposer::visible_window`）。
//!
//! 口径：
//! - winit `MouseScrollDelta` 的 `LineDelta.y > 0` 表示滚轮向上（看更早的行），
//!   对应首行下标**减小**；`PixelDelta` 按默认行高折算成行。
//! - 用户上滚后 `follow_tail=false`，合成器固定从 `top_line` 起开窗；滚回最底
//!   （或内容不足一屏）自动恢复尾部跟随。
//! - 新控制台行到达且处于尾部跟随时贴底（`top_line=0`，由合成器按容量取尾窗）。
//!
//! 滚轮行数口径见 [`LINES_PER_NOTCH`]（C# 锚 + 残余配置/真机阻塞）；PixelDelta 折算
//! 行高已由会话在 `set_canvas_size` 时按 composer 行高注入（见 [`PIXELS_PER_LINE`]）。

use rusera_present::ScrollState;
use rusera_vm_input::WheelUnit;

/// 滚轮每格（LineDelta 1.0）滚动的行数（desktop 保守手感默认 3 行/格）。
///
/// C# 权威口径（普通控制台、非等待态）：`MainWindow.cs:1262`
/// `num = -Sign(e.Delta) * vScrollBar.SmallChange * Config.ScrollHeight`，其中
/// `Config.ScrollHeight` 默认 1（`ConfigData.cs:74`，可在配置对话框改，`ConfigDialog.cs:767`），
/// `vScrollBar.SmallChange` 为 WinForms 滚动条小步长。desktop 尚未移植 `Config.ScrollHeight`
/// 与系统滚动条步长，故保留 3 行/格的保守常量；残余阻塞 = 配置项移植 + 真机滚轮手感校准，
/// 离线环境无法闭环，不臆造为 C# 同值。等待态滚轮在 C# 走 `EmueraConsole.cs:1290-1297`
/// `InputMouseKey(2, delta, …)` 喂脚本，不滚控制台，与本控制器是两条路。
pub const LINES_PER_NOTCH: i64 = 3;

/// PixelDelta 折算行高的兜底像素值（仅首帧/`set_canvas_size` 前使用）。
///
/// 真实值由 `NativeSession::set_canvas_size`（session.rs:1033-1035）按 composer 默认
/// 行高 28px 经 [`ScrollController::set_pixel_line_height`] 注入；此常量只作未注入兜底。
pub const PIXELS_PER_LINE: f64 = 16.0;

/// 控制台滚动控制器（会话持有；不直接碰 present 合成器）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollController {
    /// `true` = 尾部跟随（新行到达自动滚到底）；用户上滚后置 `false`。
    follow_tail: bool,
    /// 用户滚动期望的首行下标（`follow_tail=false` 时生效）。
    top_line: u32,
    /// 当前控制台总行数（`sync` 时更新，用于到底判定与夹取）。
    total_lines: u32,
    /// 可视区可容纳行数（canvas 高 / 行高；由 `set_viewport` 注入）。
    viewport_lines: usize,
    /// 行高（px，写入 [`ScrollState::line_height_px`]）。
    line_height_px: u32,
    /// PixelDelta 折算行高（px；默认 16，会话按合成器行高注入）。
    pixel_line_height: f64,
    /// 视口高（px，写入 [`ScrollState::viewport_height_px`]）。
    viewport_height_px: u32,
}

impl Default for ScrollController {
    fn default() -> Self {
        Self::new()
    }
}

impl ScrollController {
    /// 默认：尾部跟随；视口度量未知（0），由窗口 resize 经 `set_viewport` 注入真实值。
    /// 初始快照与 [`rusera_present::ScrollState::default`] 同形（度量 0），避免首帧无谓涨代次。
    pub fn new() -> Self {
        Self {
            follow_tail: true,
            top_line: 0,
            total_lines: 0,
            viewport_lines: 0,
            line_height_px: 0,
            viewport_height_px: 0,
            pixel_line_height: PIXELS_PER_LINE,
        }
    }

    /// 注入视口度量（窗口 resize / 合成器配置变化时调用）。
    pub fn set_viewport(
        &mut self,
        viewport_lines: usize,
        line_height_px: u32,
        viewport_height_px: u32,
    ) {
        self.viewport_lines = viewport_lines.max(1);
        if line_height_px > 0 {
            self.line_height_px = line_height_px;
        }
        if viewport_height_px > 0 {
            self.viewport_height_px = viewport_height_px;
        }
    }

    /// 注入 PixelDelta 折算行高（会话按 `ComposerConfig::line_height_px` 调用）。
    pub fn set_pixel_line_height(&mut self, px: f64) {
        if px > 0.0 {
            self.pixel_line_height = px;
        }
    }

    /// `sync` 时更新总行数；尾部跟随状态下保持贴底锚点 0。
    pub fn observe_total(&mut self, total_lines: u32) {
        self.total_lines = total_lines;
        if self.follow_tail {
            self.top_line = 0;
        } else {
            self.top_line = self.top_line.min(self.max_top());
        }
    }

    /// 可视窗首行的合法上界；视口未知时退化为单行容量（旧默认）。
    fn max_top(&self) -> u32 {
        self.total_lines
            .saturating_sub(self.viewport_lines.max(1) as u32)
    }

    /// 新控制台内容到达：尾部跟随时保持贴底。
    pub fn on_new_content(&mut self) {
        if self.follow_tail {
            self.top_line = 0;
        }
    }

    pub fn follow_tail(&self) -> bool {
        self.follow_tail
    }

    pub fn top_line(&self) -> u32 {
        self.top_line
    }

    /// 处理一次滚轮增量，返回应喂给 `DisplayState::set_scroll` 的状态。
    ///
    /// `delta_y` 与 winit 一致：正 = 向上（首行下标减小），负 = 向下。
    pub fn on_wheel(&mut self, delta_y: f64, unit: WheelUnit) -> ScrollState {
        let step_lines = match unit {
            WheelUnit::Line => (delta_y * LINES_PER_NOTCH as f64).round() as i64,
            WheelUnit::Pixel => (delta_y / self.pixel_line_height).round() as i64,
        };
        if step_lines != 0 {
            let max_top = self.max_top();
            let current = if self.follow_tail {
                max_top
            } else {
                self.top_line.min(max_top)
            };
            let next = (current as i64 - step_lines).clamp(0, max_top as i64) as u32;
            // 内容不足一屏：无需滚动，恒贴底。
            let content_fits = self.total_lines as usize <= self.viewport_lines;
            // 仅「向下滚到最底」才恢复尾部跟随；向上滚即使视口仍覆盖末行也保持
            // 历史查看态（与常见控制台一致，避免上滚 3 行被立即拉回底部）。
            let reached_bottom_on_down = step_lines < 0 && next >= max_top;
            if content_fits || reached_bottom_on_down {
                self.follow_tail = true;
                self.top_line = 0;
            } else if step_lines > 0 {
                self.follow_tail = false;
                self.top_line = next;
            } else {
                // 向下但未到底：保持历史态并下移首行。
                self.follow_tail = false;
                self.top_line = next;
            }
        }
        self.snapshot()
    }

    /// 当前滚动状态快照（喂 `DisplayState::set_scroll`）。
    pub fn snapshot(&self) -> ScrollState {
        ScrollState {
            top_line: if self.follow_tail { 0 } else { self.top_line },
            follow_tail: self.follow_tail,
            line_height_px: self.line_height_px,
            viewport_height_px: self.viewport_height_px,
            total_lines: self.total_lines,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_up_moves_top_toward_zero_and_disables_follow() {
        let mut s = ScrollController::new();
        s.observe_total(100);
        // 初始 follow=true，current=99（贴底）；向上滚 3 行 → 96。
        let st = s.on_wheel(1.0, WheelUnit::Line);
        assert!(!st.follow_tail);
        assert_eq!(st.top_line, 96);
        assert_eq!(s.top_line(), 96);
    }

    #[test]
    fn wheel_down_at_bottom_re_enables_follow() {
        let mut s = ScrollController::new();
        s.observe_total(100);
        s.on_wheel(1.0, WheelUnit::Line); // 96, follow=false
                                          // 向下滚回底部：96 + 3 = 99，99+20>=100 → 恢复跟随。
        let st = s.on_wheel(-1.0, WheelUnit::Line);
        assert!(st.follow_tail);
        assert_eq!(st.top_line, 0);
    }

    #[test]
    fn wheel_clamps_at_top_and_bottom() {
        let mut s = ScrollController::new();
        s.set_viewport(20, 28, 560);
        s.observe_total(10); // 不足一屏（viewport 20）→ 任何滚动都贴底跟随
        let st = s.on_wheel(5.0, WheelUnit::Line);
        assert!(st.follow_tail);
        assert_eq!(st.top_line, 0);

        let mut s = ScrollController::new();
        s.set_viewport(5, 28, 140);
        s.observe_total(100);
        // 连续向上滚到顶：clamp 0，且未到底故 follow=false。
        for _ in 0..50 {
            s.on_wheel(10.0, WheelUnit::Line);
        }
        assert!(!s.follow_tail);
        assert_eq!(s.top_line(), 0);
    }

    #[test]
    fn pixel_delta_converts_to_lines() {
        let mut s = ScrollController::new();
        s.observe_total(100);
        // 32px / 16 = 2 行；向上 → 99-2=97。
        let st = s.on_wheel(32.0, WheelUnit::Pixel);
        assert_eq!(st.top_line, 97);
    }

    #[test]
    fn injected_pixel_line_height_changes_pixel_conversion() {
        let mut s = ScrollController::new();
        s.observe_total(100);
        s.set_pixel_line_height(28.0);
        // 28px / 28px = 1 行；向上 → 99-1=98。
        let st = s.on_wheel(28.0, WheelUnit::Pixel);
        assert_eq!(st.top_line, 98);
        // 非法值不覆盖。
        s.set_pixel_line_height(0.0);
        assert_eq!(s.on_wheel(28.0, WheelUnit::Pixel).top_line, 97);
    }

    #[test]
    fn observe_total_keeps_follow_when_tail_following() {
        let mut s = ScrollController::new();
        s.observe_total(10);
        assert!(s.follow_tail());
        s.observe_total(11); // 新行到达，仍贴底
        assert!(s.follow_tail());
        assert_eq!(s.snapshot().top_line, 0);
    }

    #[test]
    fn wheel_up_uses_viewport_top_and_scrolls_down_back_to_tail() {
        let mut s = ScrollController::new();
        s.set_viewport(19, 28, 532);
        s.observe_total(100);
        let up = s.on_wheel(1.0, WheelUnit::Line);
        assert!(!up.follow_tail);
        assert_eq!(
            up.top_line, 78,
            "bottom window starts at 100-19=81; one notch up = 78"
        );
        let down = s.on_wheel(-1.0, WheelUnit::Line);
        assert!(
            down.follow_tail,
            "scrolling down to the bottom window restores tail follow"
        );
        assert_eq!(down.top_line, 0);
    }
}
