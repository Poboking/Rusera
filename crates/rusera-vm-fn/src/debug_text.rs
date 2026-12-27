//! GETLINESTR/DRAWLINESTR 的 bar 文本与等宽近似（源 `core/fn/DebugMiscMethods.kt:290-405`）。
//!
//! 宿主度量链（measureTextRun → measureText → 等宽近似）的前两段由 builtins/host 装配，
//! 本模块只落纯文本算法：绝对路径判定、`getStBar` 追加/裁剪循环、等宽像素近似。
//! 全角/半角唯一口径复用 `rusera_vm_text::width`（CP932 字节宽度表），不另立副本。

use rusera_vm_text::width::is_full_width;

/// 绝对路径判定（`DebugMiscMethods.kt:290-292`）：`/`、`\` 开头或 `X:` 盘符。
pub fn is_absolute_path(p: &str) -> bool {
    if p.starts_with('/') || p.starts_with('\\') {
        return true;
    }
    let mut chars = p.chars();
    matches!((chars.next(), chars.next()), (Some(drive), Some(':')) if drive.is_ascii_alphabetic())
}

/// EmueraConsole.getStBar（`EmueraConsole.cs:3420-3436`，`DebugMiscMethods.kt:320-339`）：
/// 先反复追加 `bar_str` 直到测量宽度 ≥ `drawable_width`，再逐字符删到 ≤ 宽度。
///
/// `measure` 由宿主注入（像素宽度）。零进度保护：测量值不再增长时返回 `Err`
/// （原版对零宽字符串会死循环；本实现显式失败，不静默）。
pub fn build_st_bar_text(
    bar_str: &str,
    drawable_width: i64,
    measure: &mut impl FnMut(&str) -> i64,
) -> Result<String, String> {
    let mut sb = String::from(bar_str);
    let mut width = 0i64;
    let mut previous = -1i64;
    while width < drawable_width {
        sb.push_str(bar_str);
        width = measure(&sb);
        if width <= previous {
            return Err(format!("字符串\"{bar_str}\"的显示宽度不随追加增长，无法确定长度"));
        }
        previous = width;
    }
    while width > drawable_width {
        if sb.is_empty() {
            return Ok(String::new());
        }
        sb.pop();
        width = measure(&sb);
    }
    Ok(sb)
}

/// 等宽近似（`DebugMiscMethods.kt:396-405`）：全角步进 = `font_size`、其余 `font_size/2`。
/// 与 HtmlMethods 的 `approxTextWidth` 同式；宽度表取自 [`rusera_vm_text::width::is_full_width`]。
pub fn approx_display_width(s: &str, font_size: i64) -> i64 {
    let mut width = 0i64;
    for cp in s.chars() {
        if is_full_width(cp as i32) {
            width += font_size;
        } else {
            width += font_size / 2;
        }
    }
    width
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_path() {
        assert!(is_absolute_path("/a"));
        assert!(is_absolute_path("\\a"));
        assert!(is_absolute_path("C:\\a"));
        // Kotlin 只看首两字符是否 `字母:`，故 `C:a` 也判 true（宽松口径，照抄）。
        assert!(is_absolute_path("C:a"));
        assert!(!is_absolute_path("a\\b"));
    }

    #[test]
    fn bar_pads_and_trims_to_width() {
        let mut measure = |s: &str| s.chars().count() as i64 * 2;
        let out = build_st_bar_text("─", 10, &mut measure).unwrap();
        assert_eq!(out.chars().count(), 5);
        assert!(out.chars().all(|c| c == '─'));
    }

    #[test]
    fn bar_zero_progress_errors() {
        let mut measure = |_: &str| 0i64;
        assert!(build_st_bar_text("x", 10, &mut measure).is_err());
    }

    #[test]
    fn approx_width_half_and_full() {
        assert_eq!(approx_display_width("A", 18), 9);
        assert_eq!(approx_display_width("Ａ", 18), 18);
        assert_eq!(approx_display_width("AＡ", 18), 27);
    }
}
