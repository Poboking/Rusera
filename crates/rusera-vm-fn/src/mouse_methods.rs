//! `MouseMethods.kt` 中**可离线纯逻辑化**的部分（W28-L5 轮3）。
//!
//! 其余 MOUSE 族函数已在运行时层落地，不在本 crate 重复：
//! - `mouseState(c)` / `mousePositionValue` / `mouseButtonValue` →
//!   [`rusera_vm_host::w26_l4_mouse_state::MouseState`]（`rusera-vm-host/src/w26_l4_mouse_state.rs:37`
//!   的 `mouse_x`/`mouse_y`/`refresh_pointing_for_button`/`button_value`），经 `InputPort` 取宿主现场；
//! - `registerMouseMethods` 注册闭包依赖 `BuiltinRegistry`/`BuiltinContext`/`Value` 与 exec 派发，
//!   且 `builtins/**`、`exec/dispatch.rs` 属本 lane 禁改面 → 写进交付「需接线」。
//!
//! 本模块只收解析期/求值期共用的弃用警告文案纯函数（`MouseMethods.kt:68-78`）。

/// `Lang.Error.FuncDeprecated` 模板原文（`MouseMethods.kt:68`，Lang.cs:3850）。
/// `{0}` = 被弃用的函数名，`{1}` = 推荐替代品名。
pub const FUNC_DEPRECATED_TEMPLATE: &str =
    "関数{0}()は推奨されません。代わりに関数{1}()を使用してください";

/// MOUSESKIP 的警告成品串（`MouseMethods.kt:74`，FMCreator :3637 第二实参硬编码 "MESSKIP"）。
pub const MOUSESKIP_WARNING_TEXT: &str =
    "関数MOUSESKIP()は推奨されません。代わりに関数MESSKIP()を使用してください";

/// 按原版格式生成弃用警告串（`MouseMethods.kt:77-78`）。
///
/// 模板替换是**顺序字面量替换**（Kotlin `String.replace` 替换全部出现）；`{0}`/`{1}` 各只出现一次。
pub fn func_deprecated_warning(name: &str, replacement: &str) -> String {
    FUNC_DEPRECATED_TEMPLATE
        .replace("{0}", name)
        .replace("{1}", replacement)
}

/// MOUSESKIP 专用：替代品固定为 MESSKIP（`MouseMethods.kt:77` 默认参数）。
pub fn mouseskip_warning() -> String {
    func_deprecated_warning("MOUSESKIP", "MESSKIP")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_substitutes_both_placeholders() {
        assert_eq!(
            func_deprecated_warning("MOUSESKIP", "MESSKIP"),
            MOUSESKIP_WARNING_TEXT
        );
        assert_eq!(
            func_deprecated_warning("OLD", "NEW"),
            "関数OLD()は推奨されません。代わりに関数NEW()を使用してください"
        );
    }

    #[test]
    fn mouseskip_helper_matches_constant() {
        assert_eq!(mouseskip_warning(), MOUSESKIP_WARNING_TEXT);
    }
}
