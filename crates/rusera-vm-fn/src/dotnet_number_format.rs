//! `TOSTR` / `MONEYSTR` 共用的 .NET 数字格式 **fn 服务门面**（`&str` 面）。
//!
//! 权威实现（标准 C/D/E/F/G/N/P/X 与自定义 `0`/`#` 占位、分节正负零、分组/千分缩放逗号、
//! `%`/`‰`、`0E+0` 指数、HALF_UP 舍入）在 [`rusera_vm_text::dotnet_format`]：
//! 它是 Kotlin `PureMethods.kt:95-798` 的逐函数 UTF-16 移植，由
//! `rusera-vm-text/tests/dotnet_format_audit.rs` 对拍 `fixtures/kernel-vectors/number-format/`
//! 下 ≥300 条 Kotlin/JVM 活代码向量（含全部自定义形态）。
//!
//! 本模块**不重复十进制核与渲染核**（铁律 11：一段语义只落一个文件），只做：
//! 1. `&str` ↔ UTF-16 code unit 编码适配；
//! 2. text 侧 [`rusera_vm_text::dotnet_format::DotNetFormatError`]（仅非法标准格式）→
//!    fn 侧 [`NumberFormatError`] 错误类型转换。
//!
//! 生产 builtins/exec 直接使用 text 的 UTF-16 面（可保留孤立代理项，与 Emuera 运行时同口径）；
//! 本 `&str` 门面供纯 Rust 调用方与 fn 服务包自测。`&str` 本身是合法 UTF-8，无法携带孤立代理项，
//! 故本门面不覆盖该边界（由 text 面承担）。

use rusera_vm_text::dotnet_format::{format_dotnet as text_format_dotnet, DotNetFormatError};
use std::fmt;

/// 数字格式失败。`fn_name` 用于照抄 Kotlin `codeEE(fn, "第 2 个参数的数字格式串 ... 非法")` 文案。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberFormatError {
    pub fn_name: String,
    pub format: String,
    pub kind: NumberFormatErrorKind,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumberFormatErrorKind {
    /// 标准说明符不在 C/D/E/F/G/N/P/X 集，或精度非数字/超限。
    /// 自定义格式（`0`/`#`/分节/指数等）在 text 权威核中忠实渲染、不抛错，故无独立错误变体。
    IllegalStandard,
}

impl fmt::Display for NumberFormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for NumberFormatError {}

/// 格式化整数（`&str` 门面，委托 [`rusera_vm_text::dotnet_format::format_dotnet`]）。
/// 空格式串返回 `value.to_string()`（`PureMethods.kt:107`）。
pub fn format_dotnet(value: i64, format: &str, fn_name: &str) -> Result<String, NumberFormatError> {
    let format_units: Vec<u16> = format.encode_utf16().collect();
    let fn_units: Vec<u16> = fn_name.encode_utf16().collect();
    match text_format_dotnet(value, &format_units, &fn_units) {
        Ok(units) => Ok(String::from_utf16_lossy(&units)),
        Err(err) => Err(map_error(fn_name, format, &err)),
    }
}

fn map_error(fn_name: &str, format: &str, err: &DotNetFormatError) -> NumberFormatError {
    NumberFormatError {
        fn_name: fn_name.to_owned(),
        format: format.to_owned(),
        kind: NumberFormatErrorKind::IllegalStandard,
        // text 核的 message_units 即 Kotlin CodeEE 原文（UTF-16）；fn 面转成 String。
        message: String::from_utf16_lossy(&err.message_units()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_formats_delegate_to_text_oracle() {
        assert_eq!(format_dotnet(42, "D3", "TOSTR").unwrap(), "042");
        assert_eq!(format_dotnet(-7, "D", "TOSTR").unwrap(), "-7");
        assert_eq!(format_dotnet(255, "X", "TOSTR").unwrap(), "FF");
        assert_eq!(format_dotnet(255, "x", "TOSTR").unwrap(), "ff");
        assert_eq!(format_dotnet(10, "X4", "TOSTR").unwrap(), "000A");
        assert_eq!(format_dotnet(42, "F2", "TOSTR").unwrap(), "42.00");
        assert_eq!(format_dotnet(-7, "F1", "TOSTR").unwrap(), "-7.0");
        assert_eq!(format_dotnet(1_234_567, "N2", "TOSTR").unwrap(), "1,234,567.00");
        assert_eq!(format_dotnet(1234, "C2", "TOSTR").unwrap(), "¤1,234.00");
        assert_eq!(format_dotnet(-1234, "C2", "TOSTR").unwrap(), "(¤1,234.00)");
        assert_eq!(format_dotnet(7, "P2", "TOSTR").unwrap(), "700.00 %");
        assert_eq!(format_dotnet(12345, "E2", "TOSTR").unwrap(), "1.23E+004");
        assert_eq!(format_dotnet(12345, "G3", "TOSTR").unwrap(), "1.23E+04");
        assert_eq!(format_dotnet(-42, "", "TOSTR").unwrap(), "-42");
    }

    #[test]
    fn custom_formats_render_via_text_core() {
        // 0/# 占位与小数。
        assert_eq!(format_dotnet(42, "0.00", "TOSTR").unwrap(), "42.00");
        assert_eq!(format_dotnet(7, "000", "TOSTR").unwrap(), "007");
        assert_eq!(format_dotnet(12345, "#,##0", "TOSTR").unwrap(), "12,345");
        assert_eq!(format_dotnet(-7, "0.00", "TOSTR").unwrap(), "-7.00");
        // 百分号缩放（×100）。
        assert_eq!(format_dotnet(7, "0%", "TOSTR").unwrap(), "700%");
        assert_eq!(format_dotnet(1, "0.0%", "TOSTR").unwrap(), "100.0%");
        // 千分缩放逗号（末尾逗号 ÷1000，HALF_UP 到小数位）。
        assert_eq!(format_dotnet(1234567, "0,,", "TOSTR").unwrap(), "1");
        // 分组逗号 + 小数。
        assert_eq!(format_dotnet(12345, "0,000.00", "TOSTR").unwrap(), "12,345.00");
        // 自定义指数段（显式 + 总输出符号，进位）。
        assert_eq!(format_dotnet(12345, "0E+0", "TOSTR").unwrap(), "1E+4");
        assert_eq!(format_dotnet(99, "0E+0", "TOSTR").unwrap(), "1E+2");
        assert_eq!(format_dotnet(7, "00E0", "TOSTR").unwrap(), "70E-1");
        // 三段分节：负值走第二段；零值在第三段时改走零段。
        assert_eq!(format_dotnet(-7, "0;(0)", "TOSTR").unwrap(), "(7)");
        assert_eq!(format_dotnet(0, "0;;zero", "TOSTR").unwrap(), "zero");
        // 非占位数字（'2'）在自定义 tokenizer 里是字面量，不再因「自定义不支持」报错。
        assert_eq!(format_dotnet(1, "C2X", "TOSTR").unwrap(), "C2X");
        // 字面量与引号/转义。
        assert_eq!(format_dotnet(5, "\"abc\"0", "TOSTR").unwrap(), "abc5");
    }

    #[test]
    fn illegal_standard_maps_to_illegal_standard_error() {
        let err = format_dotnet(1, "B", "TOSTR").unwrap_err();
        assert_eq!(err.kind, NumberFormatErrorKind::IllegalStandard);
        assert!(err.message.contains("TOSTR"));
        assert!(err.message.contains("非法"));
        // 标准判定：C2X 含非数字尾 → 自定义分支，委托后成功（见上一测试）。
        assert!(format_dotnet(1, "C2X", "TOSTR").is_ok());
    }

    #[test]
    fn min_value_does_not_overflow() {
        // i64::MIN 经 text 核 unsigned_abs 安全取绝对值，D 格式不 panic。
        assert_eq!(format_dotnet(i64::MIN, "D", "TOSTR").unwrap(), "-9223372036854775808");
    }
}
