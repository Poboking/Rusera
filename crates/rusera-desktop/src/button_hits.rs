//! 按钮命中区宿主适配：`rusera-present` 的纯像素矩形 [`ButtonHitArea`] →
//! `rusera-vm-input` 的 [`HitRegion`]（等待态 `WaitState::Click { regions }` 的输入侧
//! 类型）。本模块只做类型转换，不碰 runtime/exec；runtime lane 可用
//! [`button_hit_regions`] 的结果调 `set_buttons` / `set_wait_spec`。
//!
//! 口径：`HitRegion::id = ButtonHitArea::button_index`（`ConsoleView::buttons` 下标），
//! 顺序 = 按钮表顺序（= `hit_test` 优先级）；命中后按下标回查 `buttons[id]` 取
//! `ButtonValue`。

use rusera_present::{button_hit_areas, ButtonHitArea, ComposerConfig, ConsoleView, LineLayout};
use rusera_vm_input::HitRegion;

/// 单个逻辑按钮矩形 → `HitRegion`（`id` 取 `button_index`）。
pub fn hit_region_for(area: &ButtonHitArea) -> HitRegion {
    HitRegion::new(area.button_index as u32, area.x, area.y, area.w, area.h)
}

/// 本帧可见按钮的 `HitRegion` 列表（与 `button_hit_areas` 同序）。
pub fn button_hit_regions(
    console: &ConsoleView,
    layout: &[LineLayout],
    cfg: &ComposerConfig,
) -> Vec<HitRegion> {
    button_hit_areas(console, layout, cfg, None)
        .iter()
        .map(hit_region_for)
        .collect()
}
