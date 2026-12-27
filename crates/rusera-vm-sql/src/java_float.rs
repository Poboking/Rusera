//! Java `Double.toString` 语义的自包含浮点文本核（SQL reader 列 `GET_STRING` / XML 导出用）。
//!
//! 权威锚：`core-vm/src/jvmMain/kotlin/com/rusera/port/core/sql/SqlSession.kt:25-30`
//! （`SqlValue.asText` 的 `VFloat -> v.toString()`；Kotlin `Double.toString` 委托 JVM
//! `java.lang.Double.toString`）。Rust `f64` 的 `Display` 与 Java 在科学计数阈值
//! （首位指数 `k >= 7` 或 `k <= -4`）、mantissa 小数点（科学形态恒带 `.0`）、指数形态
//! （`E` 大写、非负无 `+`、无前置零）上不同，不能直接用 `format!("{v}")`。
//!
//! 实现：先用 Rust 科学格式 `{:e}` 取最短往返有效数字（与 Java 同为 IEEE-754 最短表示，
//! 有效数字序列一致），再按 Java 阈值/形态重排为十进制或科学计数。仅覆盖 `f64`
//! （SQLite REAL 即 f64，对应 `SqlValue.VFloat(Double)`；本驱动无 f32 路径）。

/// 把有限/特殊 f64 渲染成 JVM `Double.toString` 形态。
pub(crate) fn java_double_to_string(v: f64) -> String {
    if v.is_nan() {
        return "NaN".to_string();
    }
    if v.is_infinite() {
        return if v.is_sign_negative() {
            "-Infinity".to_string()
        } else {
            "Infinity".to_string()
        };
    }
    if v == 0.0 {
        return if v.is_sign_negative() {
            "-0.0".to_string()
        } else {
            "0.0".to_string()
        };
    }

    let (sign, digits, exp10) = parse_scientific(v);
    let sign_str = if sign { "-" } else { "" };

    // Java 阈值：首位指数 k ∈ [-3, 6] 用十进制；k >= 7 或 k <= -4 用科学计数。
    if (-3..=6).contains(&exp10) {
        format_decimal(sign_str, &digits, exp10)
    } else {
        format_scientific(sign_str, &digits, exp10)
    }
}

/// 解析 `format!("{v:e}")` 为（符号, 去小数点纯数字, 首位非零位的 10 的指数）。
fn parse_scientific(v: f64) -> (bool, String, i32) {
    let raw = format!("{v:e}");
    let (sign, rest) = match raw.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, raw.as_str()),
    };
    let (mantissa, exp_str) = rest.split_once('e').expect("f64 scientific format contains e");
    let exp: i32 = exp_str.parse().expect("scientific exponent is integer");
    let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let int_len = int_part.len() as i32;
    let digits: String = int_part.chars().chain(frac_part.chars()).collect();
    let exp10 = exp + int_len - 1;
    (sign, digits, exp10)
}

/// 十进制形态（k ∈ [-3, 6]）：整数位按 k+1 定位，不足补尾零；无小数则补 `.0`。
fn format_decimal(sign: &str, digits: &str, k: i32) -> String {
    if k >= 0 {
        let need = (k + 1) as usize;
        let mut int_digits = digits.to_string();
        if int_digits.len() < need {
            int_digits.extend(std::iter::repeat('0').take(need - int_digits.len()));
        }
        let (int_part, frac_part) = if digits.len() > need {
            (&int_digits[..need], &digits[need..])
        } else {
            (&int_digits[..need], "")
        };
        if frac_part.is_empty() {
            format!("{sign}{int_part}.0")
        } else {
            format!("{sign}{int_part}.{frac_part}")
        }
    } else {
        // k ∈ [-3, -1]：`0.` 后补 (-k-1) 个前导零再接有效数字。
        let leading = (-k - 1) as usize;
        let zeros = "0".repeat(leading);
        format!("{sign}0.{zeros}{digits}")
    }
}

/// 科学计数形态（k >= 7 或 k <= -4）：`d.dddE{k}`，仅一位有效数字时补 `.0`。
fn format_scientific(sign: &str, digits: &str, k: i32) -> String {
    let mantissa = if digits.len() > 1 {
        format!("{}.{}", &digits[..1], &digits[1..])
    } else {
        format!("{digits}.0")
    };
    format!("{sign}{mantissa}E{k}")
}

/// Java `Double.parseDouble` 风格的浮点字符串解析核（SQL 标量文本折算用）。
///
/// 权威锚：`SqlMethods.kt:506-512`（`scalarDouble` 对 `VText` 调 `trim().toDoubleOrNull()`）；
/// Kotlin/JVM `String.toDoubleOrNull()` 委托 `java.lang.Double.parseDouble`，除十进制/科学计数外
/// 还接受**十六进制浮点**（`0x1.8p+1`）、`d/D/f/F` 尾缀与 `NaN`/`Infinity`。Rust `f64::from_str`
/// 不支持 hex，故在本 crate 自包含补齐（旧 `format.rs` TODO(verify)：语料无此形，但 r12 点名）。
///
/// 十六进制浮点按位归一、保留 64 位高位与 sticky 尾位后一次舍入，支持任意长有效数
/// 和次正规数，不再经 `u128` 或 `2f64.powi` 发生提前溢出/下溢。
pub(crate) fn parse_java_double(input: &str) -> Option<f64> {
    let t = input.trim();
    if t.is_empty() {
        return None;
    }
    let (negative, rest) = match t.as_bytes()[0] {
        b'+' => (false, &t[1..]),
        b'-' => (true, &t[1..]),
        _ => (false, t),
    };
    if rest.is_empty() {
        return None;
    }
    let lower = rest.to_ascii_lowercase();
    if lower == "nan" {
        return Some(f64::NAN); // 符号对 NaN 无意义
    }
    if lower == "infinity" {
        return Some(if negative { f64::NEG_INFINITY } else { f64::INFINITY });
    }
    // Java 允许 d/D/f/F 浮点尾缀（指数形态也可带）。
    let rest = rest.strip_suffix(['d', 'D', 'f', 'F']).unwrap_or(rest);
    if rest.is_empty() {
        return None;
    }
    if let Some(hex) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
        return parse_hex_float(hex, negative);
    }
    // 十进制/科学计数：Rust 解析器接受 e/E 与 inf/nan（已在上方处理特殊值）；前导符号已剥。
    let v: f64 = rest.parse().ok()?;
    Some(if negative && v.is_finite() { -v } else { v })
}

/// 解析 `0x<hex mantissa>p<dec exp>`。有效数视为整数 N，值 = N × 2^(p_exp - 4*frac_digits)；
/// 取前 64 个有效十六进制位，其余位只保留 sticky 标记，再按 IEEE round-to-nearest-even
/// 直接组装指数/尾数，避免任意长输入溢出或次正规数二次舍入。
fn parse_hex_float(hex: &str, negative: bool) -> Option<f64> {
    let (mantissa, exp_str) = hex.split_once(['p', 'P'])?;
    let mut top: u64 = 0;
    let mut nibbles: usize = 0;
    let mut first_nibble = 0u8;
    let mut tail_nonzero = false;
    let mut frac_digits: i64 = 0;
    let mut saw_digit = false;
    let mut dot_seen = false;
    for c in mantissa.chars() {
        match c {
            '0'..='9' | 'a'..='f' | 'A'..='F' => {
                let digit = c.to_digit(16)? as u8;
                saw_digit = true;
                if dot_seen {
                    frac_digits += 1;
                }
                if nibbles != 0 || digit != 0 {
                    if nibbles == 0 {
                        first_nibble = digit;
                    }
                    if nibbles < 16 {
                        top = (top << 4) | u64::from(digit);
                    } else if digit != 0 {
                        tail_nonzero = true;
                    }
                    nibbles += 1;
                }
            }
            '.' if !dot_seen => dot_seen = true,
            _ => return None,
        }
    }
    if !saw_digit {
        return None;
    }
    if nibbles == 0 {
        return Some(if negative { -0.0 } else { 0.0 });
    }
    let p_exp: i64 = exp_str.parse().ok()?;
    // u8::leading_zeros 统计的是 8 位宽度；去掉高 4 个恒零位才是 nibble 内前导零。
    let first_bits = 8 - first_nibble.leading_zeros() as i64;
    let total_bits = 4 * (i64::try_from(nibbles).ok()? - 1) + first_bits;
    let scale_exp = p_exp.checked_sub(4 * frac_digits)?;
    let unbiased = total_bits - 1 + scale_exp;
    if unbiased > 1024 {
        return Some(if negative { f64::NEG_INFINITY } else { f64::INFINITY });
    }
    if unbiased < -1075 {
        return Some(if negative { -0.0 } else { 0.0 });
    }
    let sign = if negative { 1u64 << 63 } else { 0 };
    if unbiased >= -1022 {
        // 正规数：保留 53 位有效位（含隐含首 1）。
        let mut exp = unbiased;
        let right_shift = total_bits - 53;
        let mut sig = shifted_round(top, nibbles, right_shift, tail_nonzero)?;
        if sig == (1u64 << 53) {
            sig >>= 1;
            exp += 1;
        }
        if exp > 1023 {
            return Some(f64::from_bits(sign | f64::INFINITY.to_bits()));
        }
        let bits = sign | (((exp + 1023) as u64) << 52) | (sig & ((1u64 << 52) - 1));
        return Some(f64::from_bits(bits));
    }
    // 次正规数：以 2^-1074 为量子做一次整数舍入；进位到 2^52 自然编码为最小正规数。
    let quantum_shift = unbiased - total_bits + 1 + 1074;
    let frac = shifted_round(top, nibbles, -quantum_shift, tail_nonzero)?;
    Some(f64::from_bits(sign | frac))
}

/// 返回 `round_even(N / 2^right_shift)`（负数表示左移），N 的完整有效十六进制位数由
/// `nibbles` 给出，`top` 含前至多 16 个有效 nibble，`tail_nonzero` 为其余位的 sticky。
fn shifted_round(top: u64, nibbles: usize, right_shift: i64, tail_nonzero: bool) -> Option<u64> {
    if right_shift <= 0 {
        let shift = u32::try_from(-right_shift).ok()?;
        // 调用分支保证结果可表示；checked_shl 也避免畸形指数触发 debug 溢出。
        return top.checked_shl(shift).or_else(|| (top == 0).then_some(0));
    }
    let kept_nibbles = nibbles.min(16);
    let dropped_nibbles = nibbles - kept_nibbles;
    let dropped_tail = 4i64 * i64::try_from(dropped_nibbles).ok()?;
    let shift = right_shift.checked_sub(dropped_tail)?;
    // 调用方只会在保留 53 位正规数尾数或 2^-1074 量子时右移；此时 shift>=1。
    let shift = u32::try_from(shift).ok().filter(|s| *s >= 1)?;
    if shift > 64 {
        return Some(0);
    }
    let quotient = if shift == 64 { 0 } else { top >> shift };
    let guard = (top >> (shift - 1)) & 1;
    let lower_mask = (1u64 << (shift - 1)) - 1;
    let sticky = (top & lower_mask) != 0 || tail_nonzero;
    Some(quotient + u64::from(guard == 1 && (sticky || (quotient & 1) == 1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_double_to_string_matches_jvm_vectors() {
        let cases: &[(f64, &str)] = &[
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (1.0, "1.0"),
            (-1.0, "-1.0"),
            (1.5, "1.5"),
            (1000000.0, "1000000.0"),
            (1234567.0, "1234567.0"),
            (10000000.0, "1.0E7"),
            (12345678.0, "1.2345678E7"),
            (1e20, "1.0E20"),
            (1.23e10, "1.23E10"),
            (0.001, "0.001"),
            (0.0001, "1.0E-4"),
            (0.00001, "1.0E-5"),
            (0.000001, "1.0E-6"),
            (1.2345678e-7, "1.2345678E-7"),
            (-0.00015, "-1.5E-4"),
            (f64::NAN, "NaN"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
        ];
        for (v, expected) in cases {
            assert_eq!(&java_double_to_string(*v), expected, "v={v}");
        }
    }

    #[test]
    fn parse_java_double_hex_and_java_forms() {
        // 十六进制浮点（JVM Double.parseDouble 接受，Rust f64::from_str 不接受）。
        assert_eq!(parse_java_double("0x1.8p+1"), Some(3.0));
        assert_eq!(parse_java_double("0x1p-2"), Some(0.25));
        assert_eq!(parse_java_double("0x1.0p0"), Some(1.0));
        assert_eq!(parse_java_double("0x1p10"), Some(1024.0));
        assert_eq!(parse_java_double("0x.8p1"), Some(1.0));
        assert_eq!(parse_java_double("0x1.8p-1"), Some(0.75));
        assert_eq!(parse_java_double("0x1.4p2"), Some(5.0));
        assert_eq!(parse_java_double("-0x1.8p1"), Some(-3.0));
        // 十进制 / 科学计数 / d·f 尾缀 / 前后空白。
        assert_eq!(parse_java_double("1.5"), Some(1.5));
        assert_eq!(parse_java_double("1e3"), Some(1000.0));
        assert_eq!(parse_java_double("1.0d"), Some(1.0));
        assert_eq!(parse_java_double("2.0f"), Some(2.0));
        assert_eq!(parse_java_double("  3.5  "), Some(3.5));
        // 特殊值：JVM parseDouble 认 NaN/Infinity（与 TOFLOAT 的 .NET 文化解析不同）。
        assert!(parse_java_double("NaN").unwrap().is_nan());
        assert_eq!(parse_java_double("Infinity"), Some(f64::INFINITY));
        assert_eq!(parse_java_double("-Infinity"), Some(f64::NEG_INFINITY));
        // 非法形态。
        assert_eq!(parse_java_double(""), None);
        assert_eq!(parse_java_double("abc"), None);
        assert_eq!(parse_java_double("0x"), None);
        assert_eq!(parse_java_double("0x1.p"), None);
        assert_eq!(parse_java_double("1.2.3"), None);
    }

    #[test]
    fn parse_hex_rounds_extremes_subnormals_and_arbitrary_length_without_intermediate_overflow() {
        // 最大有限值与向无穷的偶数舍入。
        assert_eq!(parse_java_double("0x1.fffffffffffffp+1023"), Some(f64::MAX));
        assert_eq!(parse_java_double("0x1.fffffffffffff8p+1023"), Some(f64::INFINITY));
        assert_eq!(parse_java_double("0x1p+1024"), Some(f64::INFINITY));
        // 最小次正规数与恰为中点的 round-to-nearest-even：1.5 ULP → 2 ULP。
        assert_eq!(parse_java_double("0x0.0000000000001p-1022"), Some(f64::from_bits(1)));
        assert_eq!(parse_java_double("0x0.00000000000018p-1022"), Some(f64::from_bits(2)));
        assert_eq!(parse_java_double("0x0.00000000000008p-1022"), Some(0.0), "恰为最小次正规数的一半，偶数舍入到 0");
        assert_eq!(parse_java_double("0x0.00000000000008000000000000001p-1022"), Some(f64::from_bits(1)), "超长 sticky 位把中点推到上方");
        assert_eq!(parse_java_double("0x1p-2000"), Some(0.0));
        // 超过 16/32/64 个十六进制位也不能先溢出；长零前缀与实际位数要分开计算。
        let long = format!("0x{}1.8{}p0", "0".repeat(64), "0".repeat(80));
        assert_eq!(parse_java_double(&long), Some(1.5));
        let just_above_one = format!("0x1.{}1p0", "0".repeat(80));
        assert_eq!(parse_java_double(&just_above_one), Some(1.0), "末尾 sticky 位跌破半 ULP");
        assert_eq!(parse_java_double("0x1.00000000000008p0"), Some(1.0), "恰为 0.5 ULP 且低位偶，舍去");
        assert_eq!(parse_java_double("0x1.00000000000018p0"), Some(1.0 + 2.0 * f64::EPSILON), "奇低位半 ULP 进位到偶");
        let half_ulp_at_two = format!("0x1.{}8p1", "0".repeat(13));
        assert_eq!(parse_java_double(&half_ulp_at_two), Some(2.0), "指数 1 的半 ULP 位于第 14 个十六进制位");
        assert_eq!(parse_java_double("-0x1p-2000"), Some(-0.0));
    }
}
