//! `TOFLOAT` 字符串实参解析纯核（Kotlin `FloatConversion.kt` 1:1 移植，ROOT/Invariant 文化）。
//!
//! 权威锚点：`FloatConversion.kt:44-197`（`parseDoubleCurrentCulture` / `NumericScan` /
//! `trimAsciiWhite` / `specialValueOrNull`），等价 .NET `double.TryParse(str, NumberStyles.Float |
//! AllowThousands)`（`Creator.Method.cs:6161`）。
//!
//! 自包含口径：文化符号用 [`NumberCulture`] 显式注入，默认 [`NumberCulture::ROOT`]
//! （`.` 小数、`,` 分组、`-` 负号、`NaN`、`∞`）。Kotlin 侧的 `LangCodec.strlen` 码页长度门
//! （`FloatConversion.kt:147-155`）不属本 crate，由 [`to_float_of_string`] 的 `strlen` 闭包注入；
//! 无码页上下文时用 [`to_float_of_string_lenient`]（不做长度门）。
//!
//! 已知残差（TODO(verify)）：非 ROOT 文化（de-DE/fr-FR/ar-SA 等）的符号与 .NET
//! `NumberFormatInfo` 逐字段对拍未做；本模块只保证 ROOT 与可注入符号集的状态机同形。

/// 数字文化符号集（对应 Kotlin `host.NumberCulture`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NumberCulture {
    pub decimal_separator: char,
    pub grouping_separator: char,
    pub minus_sign: char,
    pub nan_symbol: &'static str,
    pub infinity_symbol: &'static str,
}

impl NumberCulture {
    /// .NET Invariant/ROOT：`.` 小数、`,` 分组、`-` 负号、`NaN`、`∞`（不认文本 `Infinity`）。
    pub const ROOT: Self = Self {
        decimal_separator: '.',
        grouping_separator: ',',
        minus_sign: '-',
        nan_symbol: "NaN",
        infinity_symbol: "∞",
    };
}

/// 解析成功给值；空串/非法形态给 `None`（调用方落 0.0，与 .NET TryParse 失败一致）。
pub fn parse_double_current_culture(s: &str, culture: NumberCulture) -> Option<f64> {
    let trimmed = trim_ascii_white(s);
    if trimmed.is_empty() {
        return None;
    }
    if let Some(v) = special_value_or_null(trimmed, culture) {
        return Some(v);
    }
    NumericScan::new(trimmed, culture).scan()?.parse::<f64>().ok()
}

/// ROOT 文化便捷入口。
pub fn parse_double(s: &str) -> Option<f64> {
    parse_double_current_culture(s, NumberCulture::ROOT)
}

/// `TOFLOAT` 字符串路径：码页长度门经 `strlen` 闭包注入（Kotlin `LangCodec.strlen`）。
///
/// 空串或 `s.encode_utf16().count() < strlen(s)` 时返回 0.0（`FloatConversion.kt:152-153`）；
/// 其余解析失败也落 0.0（`:154`）。
pub fn to_float_of_string<F>(s: &str, strlen: F, culture: NumberCulture) -> f64
where
    F: Fn(&str) -> usize,
{
    if s.is_empty() {
        return 0.0;
    }
    if s.encode_utf16().count() < strlen(s) {
        return 0.0;
    }
    parse_double_current_culture(s, culture).unwrap_or(0.0)
}

/// 无码页长度门的宽松入口（纯测试/无 `LangCodec` 的服务面用）：仅空串与解析失败落 0.0。
pub fn to_float_of_string_lenient(s: &str) -> f64 {
    if s.is_empty() {
        return 0.0;
    }
    parse_double(s).unwrap_or(0.0)
}

/// .NET `IsWhite` 口径：只认 ASCII 六个空白（U+3000 / U+00A0 不算）。
fn trim_ascii_white(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut start = 0;
    let mut end = bytes.len();
    while start < end && is_ascii_white(bytes[start] as char) {
        start += 1;
    }
    while end > start && is_ascii_white(bytes[end - 1] as char) {
        end -= 1;
    }
    // 仅在 ASCII 空白上移动，边界必为 char 边界。
    &s[start..end]
}

fn is_ascii_white(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r')
}

/// NaN / ±∞ 符号识别（`FloatConversion.kt:173-197`）：可选前导符号，NaN 大小写不敏感，
/// 无穷只认文化符号（ROOT 为 `∞`），不认文本 `Infinity`。
fn special_value_or_null(t: &str, sym: NumberCulture) -> Option<f64> {
    let first = t.chars().next()?;
    let (negative, body) = if first == '-' || first == sym.minus_sign {
        (true, &t[first.len_utf8()..])
    } else if first == '+' {
        (false, &t[1..])
    } else {
        (false, t)
    };
    if body.is_empty() {
        return None;
    }
    if body.eq_ignore_ascii_case(sym.nan_symbol) {
        return Some(f64::NAN);
    }
    if body == sym.infinity_symbol {
        return Some(if negative { f64::NEG_INFINITY } else { f64::INFINITY });
    }
    None
}

/// 数字正文状态机：吃前导符号与逐字符，产出可直接 `parse::<f64>()` 的规范化串
/// （整数/小数/指数，指数统一大写 `E` + 可选 `-`）；非法字符、重复小数点、指数缺数字返回 `None`。
struct NumericScan {
    chars: Vec<char>,
    dec: char,
    grp: char,
    minus: char,
    out: String,
    i: usize,
    digits: usize,
    decimal_seen: bool,
    exponent_seen: bool,
}

impl NumericScan {
    fn new(t: &str, culture: NumberCulture) -> Self {
        Self {
            chars: t.chars().collect(),
            dec: culture.decimal_separator,
            grp: culture.grouping_separator,
            minus: culture.minus_sign,
            out: String::with_capacity(t.len()),
            i: 0,
            digits: 0,
            decimal_seen: false,
            exponent_seen: false,
        }
    }

    fn scan(mut self) -> Option<String> {
        self.consume_leading_sign();
        while self.i < self.chars.len() {
            if !self.consume_one() {
                return None;
            }
        }
        if self.digits == 0 {
            return None;
        }
        Some(self.out)
    }

    fn consume_leading_sign(&mut self) {
        let Some(&c) = self.chars.get(self.i) else { return };
        if c == '-' || c == self.minus {
            self.out.push('-');
            self.i += 1;
        } else if c == '+' {
            self.i += 1;
        }
    }

    fn consume_one(&mut self) -> bool {
        let c = self.chars[self.i];
        if c.is_ascii_digit() {
            self.consume_digit()
        } else if self.is_group_separator(c) || self.is_whitespace_group(c) {
            self.consume_group()
        } else if !self.exponent_seen && c == self.dec {
            self.consume_decimal()
        } else if !self.exponent_seen && self.digits > 0 && is_exponent(c) {
            self.consume_exponent()
        } else {
            false
        }
    }

    fn consume_digit(&mut self) -> bool {
        self.out.push(self.chars[self.i]);
        self.digits += 1;
        self.i += 1;
        true
    }

    fn consume_group(&mut self) -> bool {
        if self.digits == 0 {
            return false;
        }
        self.i += 1;
        true
    }

    fn consume_decimal(&mut self) -> bool {
        if self.decimal_seen {
            return false;
        }
        self.decimal_seen = true;
        self.out.push('.');
        self.i += 1;
        true
    }

    fn consume_exponent(&mut self) -> bool {
        self.exponent_seen = true;
        self.out.push('E');
        self.i += 1;
        if let Some(&c) = self.chars.get(self.i) {
            if c == '-' || c == self.minus {
                self.out.push('-');
                self.i += 1;
            } else if c == '+' {
                self.i += 1;
            }
        }
        let Some(&c) = self.chars.get(self.i) else { return false };
        if !c.is_ascii_digit() {
            return false;
        }
        true
    }

    /// 分组符只在整数段、且已出现数字；重复与尾随允许（ROOT `1,2,3` ⇒ 123）。
    fn is_group_separator(&self, c: char) -> bool {
        !self.exponent_seen && !self.decimal_seen && c == self.grp && self.grp != self.dec
    }

    /// 分组符本身是空白时（fr-FR U+202F、ru-RU U+00A0），.NET 另认 ASCII 空格分组。
    /// 用 `char::is_whitespace`（Unicode White_Space，覆盖 U+00A0/U+202F）对齐 .NET `IsWhiteSpace`。
    fn is_whitespace_group(&self, c: char) -> bool {
        !self.exponent_seen
            && !self.decimal_seen
            && c == ' '
            && (self.grp.is_whitespace() || self.grp == ' ')
            && self.grp != self.dec
    }
}

fn is_exponent(c: char) -> bool {
    c == 'e' || c == 'E'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_culture_standard_forms() {
        assert_eq!(parse_double("1.5"), Some(1.5));
        assert_eq!(parse_double("  -2.5 "), Some(-2.5));
        assert_eq!(parse_double("1,234.5"), Some(1234.5));
        assert_eq!(parse_double("1e3"), Some(1000.0));
        assert_eq!(parse_double("1.25E+2"), Some(125.0));
        // ROOT 下逗号是分组符："1,5" 被忽略逗号 ⇒ 15（de-DE 才是 1.5）。
        assert_eq!(parse_double("1,5"), Some(15.0));
        // 尾随分组符允许（"5," ⇒ 5）。
        assert_eq!(parse_double("5,"), Some(5.0));
    }

    #[test]
    fn special_values_and_overflow() {
        assert!(parse_double("NaN").unwrap().is_nan());
        assert!(parse_double("nan").unwrap().is_nan());
        assert_eq!(parse_double("∞"), Some(f64::INFINITY));
        assert_eq!(parse_double("-∞"), Some(f64::NEG_INFINITY));
        assert_eq!(parse_double("+∞"), Some(f64::INFINITY));
        assert_eq!(parse_double("Infinity"), None);
        assert_eq!(parse_double("1e400"), Some(f64::INFINITY));
        assert_eq!(parse_double("1e-400"), Some(0.0));
    }

    #[test]
    fn multibyte_culture_minus_sign_slices_on_char_boundary() {
        let culture = NumberCulture {
            minus_sign: '−',
            ..NumberCulture::ROOT
        };
        assert_eq!(special_value_or_null("−∞", culture), Some(f64::NEG_INFINITY));
        assert_eq!(special_value_or_null("−NaN", culture).map(f64::is_nan), Some(true));
        assert_eq!(special_value_or_null("−", culture), None);
    }

    #[test]
    fn rejects_illegal_and_non_ascii() {
        assert_eq!(parse_double(""), None);
        assert_eq!(parse_double("1.5.5"), None);
        assert_eq!(parse_double("1e"), None);
        assert_eq!(parse_double("1e5,5"), None);
        assert_eq!(parse_double("１２"), None); // 全角数字
        assert_eq!(parse_double("\u{3000}1.5"), None); // 全角空格不被 trim
        // ROOT 下 '.' 是小数点：".5" 合法（de-DE 下 '.' 是分组符才失败，见 Kotlin 注释 :23）。
        assert_eq!(parse_double(".5"), Some(0.5));
    }

    #[test]
    fn length_gate_and_lenient_entry() {
        // strlen 恒 100：短串被码页长度门拦成 0.0。
        assert_eq!(to_float_of_string("1.5", |_| 100, NumberCulture::ROOT), 0.0);
        // strlen 恒 0：长度门放行，正常解析。
        assert_eq!(to_float_of_string("1.5", |_| 0, NumberCulture::ROOT), 1.5);
        assert_eq!(to_float_of_string("", |_| 0, NumberCulture::ROOT), 0.0);
        assert_eq!(to_float_of_string_lenient("not-a-number"), 0.0);
        assert_eq!(to_float_of_string_lenient("3.25"), 3.25);
    }

    #[test]
    fn non_root_cultures_drive_separators() {
        // de-DE：逗号小数、点分组（Kotlin FloatConversion.kt:21-24 本机 dotnet 实测口径）。
        let de = NumberCulture {
            decimal_separator: ',',
            grouping_separator: '.',
            minus_sign: '-',
            nan_symbol: "NaN",
            infinity_symbol: "∞",
        };
        assert_eq!(parse_double_current_culture("1,5", de), Some(1.5));
        assert_eq!(parse_double_current_culture("1.234,5", de), Some(1234.5));
        // de-DE 下 '.' 是分组符："1.5" 忽略点 ⇒ 15（不是 1.5）。
        assert_eq!(parse_double_current_culture("1.5", de), Some(15.0));

        // fr-FR：逗号小数、空格分组（ASCII 空格与 U+202F 窄不换行空格均认）。
        let fr = NumberCulture {
            decimal_separator: ',',
            grouping_separator: ' ',
            minus_sign: '-',
            nan_symbol: "NaN",
            infinity_symbol: "∞",
        };
        assert_eq!(parse_double_current_culture("1 234,5", fr), Some(1234.5));
        let fr_narrow = NumberCulture {
            decimal_separator: ',',
            grouping_separator: '\u{202F}',
            minus_sign: '-',
            nan_symbol: "NaN",
            infinity_symbol: "∞",
        };
        assert_eq!(parse_double_current_culture("1\u{202F}234,5", fr_narrow), Some(1234.5));

        // 自定义符号集：下划线小数、竖线分组、波浪负号，验证注入真正驱动状态机。
        let custom = NumberCulture {
            decimal_separator: '_',
            grouping_separator: '|',
            minus_sign: '~',
            nan_symbol: "NaN",
            infinity_symbol: "∞",
        };
        assert_eq!(parse_double_current_culture("~1|234_5", custom), Some(-1234.5));
    }
}
