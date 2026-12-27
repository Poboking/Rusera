//! 会话期屏幕像素读数（LIVE-REFLOW，`proc/ScriptScreenState.kt`）。
//!
//! `CLIENTWIDTH()` / `CLIENTHEIGHT()` 的活数据源：写方是宿主 UI 线程的窗口尺寸回调，
//! 读方是 VM 线程的函数层。本模块只存**设备像素**与设备字号，脚本 px 由
//! [`ScriptPixels`] 按字尺反向折算（与渲染侧 `CellMetrics.scriptPixels` 互逆）。
//!
//! 线程可见性用原子量（对应 Kotlin `@Volatile`）；宽高两格不构成原子对，与原版同形
//! （`ClientWidth`/`ClientHeight` 是两个独立属性、两次独立函数调用），不上锁。
// 锚：proc/ScriptScreenState.kt:60

use std::sync::atomic::{AtomicI32, AtomicI64, Ordering};

/// 会话期屏幕状态（`proc/ScriptScreenState.kt:60`）。
pub struct ScriptScreenState {
    width_px: AtomicI64,
    height_px: AtomicI64,
    device_font_pixel_size: AtomicI32,
}

impl ScriptScreenState {
    /// 原版出厂窗口宽（`ConfigData.cs:56` WindowX=760，`ScriptScreenState.kt:61`）。
    pub const DEFAULT_CLIENT_WIDTH: i64 = 760;
    /// 原版出厂窗口高（`ConfigData.cs:57/67` WindowY - LineHeight = 461，`:62`）。
    pub const DEFAULT_CLIENT_HEIGHT: i64 = 461;

    pub fn new(width_px: i64, height_px: i64, device_font_pixel_size: i32) -> Self {
        Self {
            width_px: AtomicI64::new(width_px),
            height_px: AtomicI64::new(height_px),
            device_font_pixel_size: AtomicI32::new(device_font_pixel_size),
        }
    }

    pub fn width_px(&self) -> i64 {
        self.width_px.load(Ordering::Relaxed)
    }

    pub fn height_px(&self) -> i64 {
        self.height_px.load(Ordering::Relaxed)
    }

    pub fn device_font_pixel_size(&self) -> i32 {
        self.device_font_pixel_size.load(Ordering::Relaxed)
    }

    /// `CLIENTWIDTH()` 读数（脚本 px）：设备内容宽按字尺折回脚本坐标系（`:72-73`）。
    pub fn script_width_px(&self, script_font_pixel_size: i32) -> i64 {
        ScriptPixels::to_script_px(self.width_px(), self.device_font_pixel_size(), script_font_pixel_size)
    }

    /// `CLIENTHEIGHT()` 读数（脚本 px）。
    pub fn script_height_px(&self, script_font_pixel_size: i32) -> i64 {
        ScriptPixels::to_script_px(self.height_px(), self.device_font_pixel_size(), script_font_pixel_size)
    }

    /// 任一段设备像素（宽/高/指针坐标）→ 脚本 px（`:86-87`）。
    pub fn script_px(&self, device_px: i64, script_font_pixel_size: i32) -> i64 {
        ScriptPixels::to_script_px(device_px, self.device_font_pixel_size(), script_font_pixel_size)
    }

    /// 成对写入两条像素读数（先宽后高）；`device_font_pixel_size=None` 沿用现值（`:99-103`）。
    pub fn update(&self, width_px: i64, height_px: i64, device_font_pixel_size: Option<i32>) {
        self.width_px.store(width_px, Ordering::Relaxed);
        self.height_px.store(height_px, Ordering::Relaxed);
        if let Some(font) = device_font_pixel_size {
            self.device_font_pixel_size.store(font, Ordering::Relaxed);
        }
    }
}

impl Default for ScriptScreenState {
    fn default() -> Self {
        Self::new(Self::DEFAULT_CLIENT_WIDTH, Self::DEFAULT_CLIENT_HEIGHT, 0)
    }
}

impl std::fmt::Debug for ScriptScreenState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}x{}", self.width_px(), self.height_px())
    }
}

/// 设备像素 ↔ 脚本 px 的字尺折算（`proc/ScriptScreenState.kt:127`，唯一实现）。
pub struct ScriptPixels;

impl ScriptPixels {
    /// 设备 px → 脚本 px（`ScriptScreenState.kt:129-135`）。
    ///
    /// 任一字号 <= 0（未注入）或两者相等（headless / 1:1 版面）时恒等；否则按
    /// `devicePx * scriptFont / deviceFont` **向上取整**（恒朝 +∞，负数即向零），
    /// 与渲染侧 `CellMetrics.scriptPixels` 的向零截断互逆。
    pub fn to_script_px(device_px: i64, device_font_pixel_size: i32, script_font_pixel_size: i32) -> i64 {
        if device_font_pixel_size <= 0 || script_font_pixel_size <= 0 {
            return device_px;
        }
        if device_font_pixel_size == script_font_pixel_size {
            return device_px;
        }
        let numerator = device_px * i64::from(script_font_pixel_size);
        let denominator = i64::from(device_font_pixel_size);
        ceil_div(numerator, denominator)
    }
}

/// `ceil(num / den)`，`den > 0`，结果朝 +∞（对应 Kotlin `(num + den - 1).floorDiv(den)`）。
fn ceil_div(num: i64, den: i64) -> i64 {
    debug_assert!(den > 0);
    if num >= 0 {
        (num + den - 1) / den
    } else {
        -((-num) / den)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_pixels_identity_when_fonts_unknown_or_equal() {
        // 锚：proc/ScriptScreenState.kt:130-131
        assert_eq!(ScriptPixels::to_script_px(123, 0, 16), 123);
        assert_eq!(ScriptPixels::to_script_px(123, 16, 0), 123);
        assert_eq!(ScriptPixels::to_script_px(123, 16, 16), 123);
    }

    #[test]
    fn script_pixels_rounds_toward_positive_infinity() {
        // 锚：proc/ScriptScreenState.kt:132-134（向上取整，负数向零）
        assert_eq!(ScriptPixels::to_script_px(10, 2, 4), 20); // 整除
        assert_eq!(ScriptPixels::to_script_px(5, 2, 3), 8); // 15/2=7.5 → 8
        assert_eq!(ScriptPixels::to_script_px(-5, 2, 3), -7); // -15/2=-7.5 → -7（向零）
        assert_eq!(ScriptPixels::to_script_px(-4, 2, 3), -6); // -12/2=-6
    }

    #[test]
    fn screen_state_defaults_and_update() {
        let s = ScriptScreenState::default();
        assert_eq!(s.width_px(), ScriptScreenState::DEFAULT_CLIENT_WIDTH);
        assert_eq!(s.height_px(), ScriptScreenState::DEFAULT_CLIENT_HEIGHT);
        assert_eq!(s.device_font_pixel_size(), 0);
        // 字号未知 ⇒ 折算恒等。
        assert_eq!(s.script_width_px(16), ScriptScreenState::DEFAULT_CLIENT_WIDTH);
        s.update(800, 600, Some(20));
        assert_eq!(s.width_px(), 800);
        assert_eq!(s.height_px(), 600);
        assert_eq!(s.device_font_pixel_size(), 20);
        // 设备字号 20、脚本字号 10 ⇒ 800*10/20=400。
        assert_eq!(s.script_width_px(10), 400);
        // None 不覆盖字号。
        s.update(810, 610, None);
        assert_eq!(s.device_font_pixel_size(), 20);
        assert_eq!(s.width_px(), 810);
    }
}
