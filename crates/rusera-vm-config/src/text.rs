//! UTF-16 文本小工具：把 Kotlin 的 `String.trim()` / `toUpperCase(Locale.ROOT)` 通过
//! `rusera-vm-text` 的 JDK17 导出表落到 Rust `String`。
//!
//! 配置语义对空白与大小写敏感（键名/标签比较、值 trim、英语标签大写键），因此不能
//! 用 Rust 自己的 Unicode 版本；统一走这里，保证与 Kotlin JVM 结果一致。

/// Kotlin `String.trim()`（Character.isWhitespace || Character.isSpaceChar）。
pub(crate) fn trim_kotlin(s: &str) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    let trimmed = rusera_vm_text::trim_units(&units);
    String::from_utf16_lossy(trimmed)
}

/// Kotlin `String.toUpperCase(Locale.ROOT)`。
pub(crate) fn upper_kotlin(s: &str) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    let upper = rusera_vm_text::upper_units(&units);
    String::from_utf16_lossy(&upper)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_matches_kotlin_whitespace() {
        assert_eq!(trim_kotlin("  abc  "), "abc");
        assert_eq!(trim_kotlin("\u{3000}前\u{3000}"), "前");
        assert_eq!(trim_kotlin("\t\n abc \r\n"), "abc");
        assert_eq!(trim_kotlin(" "), "");
    }

    #[test]
    fn upper_matches_jdk17() {
        assert_eq!(upper_kotlin("abc"), "ABC");
        assert_eq!(upper_kotlin("前"), "前");
        assert_eq!(upper_kotlin("ß"), "SS");
    }
}
