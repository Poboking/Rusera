//! Numeric conversion builtins (Kotlin `PureMethods.kt` TOINT/TOFLOAT/ISNUMERIC/CONVERT).

use super::{raw_code_err, req_int, req_str};
use rusera_vm_types::{ErbError, ErbReal, ErbStr, Value};

pub(super) fn contains(name: &str) -> bool {
    matches!(
        name,
        "TOINT"
            | "TOFLOAT"
            | "ISNUMERIC"
            | "CONVERT"
    )
}

/// Real→Int64 转换（不缩放）：沿用既有边界/截断规则。
fn real_to_long(d: f64) -> i64 {
    if d.is_nan() || d >= 9_223_372_036_854_776_000.0 {
        i64::MIN
    } else {
        d as i64
    }
}

fn is_digit_ascii(b: u8) -> bool {
    b.is_ascii_digit()
}

fn digit_value(b: u8, base: u32) -> Option<u32> {
    let d = match b {
        b'0'..=b'9' => (b - b'0') as u32,
        b'a'..=b'f' => (b - b'a' + 10) as u32,
        b'A'..=b'F' => (b - b'A' + 10) as u32,
        _ => return None,
    };
    (d < base).then_some(d)
}

/// ASCII subset of `ErbLexer.readInt64(retZero = true)` used by TOINT.
/// Returns the parsed value and the cursor after the integer prefix.
fn parse_to_int(bytes: &[u8]) -> Result<(i64, usize), ErbError> {
    let mut i = 0usize;
    let mut neg = false;
    if bytes.get(i) == Some(&b'+') {
        i += 1;
    } else if bytes.get(i) == Some(&b'-') {
        neg = true;
        i += 1;
    }
    let mut base = 10u32;
    if bytes.get(i) == Some(&b'0') {
        match bytes.get(i + 1) {
            Some(b'x') | Some(b'X') => {
                base = 16;
                i += 2;
            }
            Some(b'b') | Some(b'B') => {
                base = 2;
                i += 2;
            }
            _ => {}
        }
    }
    let start = i;
    let mut acc: i128 = 0;
    while i < bytes.len() {
        let Some(d) = digit_value(bytes[i], base) else {
            break;
        };
        acc = acc * base as i128 + d as i128;
        if acc > (i64::MAX as i128) + 1 {
            return Err(raw_code_err("TOINT 解析失败"));
        }
        i += 1;
    }
    if i == start {
        return Ok((0, i));
    }
    let signed = if neg { -acc } else { acc };
    if signed < i64::MIN as i128 || signed > i64::MAX as i128 {
        return Err(raw_code_err("TOINT 解析失败"));
    }
    Ok((signed as i64, i))
}

fn to_int(s: &ErbStr) -> Result<i64, ErbError> {
    if s.is_empty() {
        return Ok(0);
    }
    // Any non-ASCII unit is multi-byte in the default code page and takes the
    // Kotlin `s.length < strlen(s)` zero path.
    if s.units().iter().any(|&u| u > 0x7F) {
        return Ok(0);
    }
    let bytes: Vec<u8> = s.units().iter().map(|&u| u as u8).collect();
    let mut i = 0usize;
    if bytes[i] == b'+' || bytes[i] == b'-' {
        i += 1;
        if i >= bytes.len() || !is_digit_ascii(bytes[i]) {
            return Ok(0);
        }
    } else if !is_digit_ascii(bytes[i]) {
        return Ok(0);
    }
    let (value, mut j) = parse_to_int(&bytes)?;
    // The lexer consumed the integer prefix; the remainder must be a decimal
    // point followed only by digits.
    if j < bytes.len() {
        if bytes[j] != b'.' {
            return Ok(0);
        }
        j += 1;
        while j < bytes.len() {
            if !is_digit_ascii(bytes[j]) {
                return Ok(0);
            }
            j += 1;
        }
    }
    Ok(value)
}

fn read_digits(bytes: &[u8], i: &mut usize, base: u32) {
    if matches!(bytes.get(*i), Some(b'+') | Some(b'-')) {
        *i += 1;
    }
    while *i < bytes.len() && digit_value(bytes[*i], base).is_some() {
        *i += 1;
    }
}

/// Exact port of `PureMethods.kt numericCheck(CharStream)`: it consumes only
/// the numeric prefix and reports whether that prefix is well formed.
fn numeric_check_at(bytes: &[u8], i: &mut usize) -> bool {
    let mut base = 10u32;
    if bytes.get(*i) == Some(&b'0') {
        match bytes.get(*i + 1) {
            Some(b'x') | Some(b'X') => {
                base = 16;
                *i += 2;
            }
            Some(b'b') | Some(b'B') => {
                base = 2;
                *i += 2;
            }
            _ => {}
        }
    }
    let cur = bytes.get(*i).copied();
    if !cur.is_some_and(is_digit_ascii) && cur != Some(b'+') && cur != Some(b'-') {
        if base != 16 {
            return false;
        }
        if !cur.is_some_and(|b| b.is_ascii_hexdigit()) {
            return false;
        }
    }
    read_digits(bytes, i, base);
    let mut exp_base = 0u32;
    if matches!(bytes.get(*i), Some(b'p') | Some(b'P')) {
        exp_base = 2;
    } else if matches!(bytes.get(*i), Some(b'e') | Some(b'E')) {
        exp_base = 10;
    }
    if exp_base != 0 {
        *i += 1;
        if *i >= bytes.len() || !is_digit_ascii(bytes[*i]) {
            return false;
        }
        read_digits(bytes, i, base);
    }
    true
}

fn is_numeric(s: &ErbStr) -> i64 {
    let units = s.units();
    if units.iter().any(|&u| u > 0x7F) {
        return 0;
    }
    if units.is_empty() {
        return 0;
    }
    // 绝大多数调用是 1~8 位短数字串：栈缓冲拷贝，免堆分配/释放。
    let mut stack = [0u8; 64];
    let bytes: &[u8] = if units.len() <= stack.len() {
        for (i, &u) in units.iter().enumerate() {
            stack[i] = u as u8;
        }
        &stack[..units.len()]
    } else {
        return is_numeric_slow(units);
    };
    let mut i = 0usize;
    if !numeric_check_at(bytes, &mut i) {
        return 0;
    }
    if i < bytes.len() {
        if bytes[i] != b'.' {
            return 0;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i == bytes.len() {
        1
    } else {
        0
    }
}

#[cold]
fn is_numeric_slow(units: &[u16]) -> i64 {
    let bytes: Vec<u8> = units.iter().map(|&u| u as u8).collect();
    let mut i = 0usize;
    if !numeric_check_at(&bytes, &mut i) {
        return 0;
    }
    if i < bytes.len() {
        if bytes[i] != b'.' {
            return 0;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i == bytes.len() { 1 } else { 0 }
}

pub(super) fn hot_isnumeric(args: &[Option<Value>]) -> Result<Value, ErbError> {
    let s = req_str(args, 0, "ISNUMERIC")?;
    Ok(Value::Int(is_numeric(s)))
}

pub(super) fn hot_toint(args: &[Option<Value>]) -> Result<Value, ErbError> {
    let v = super::required(args, 0, "TOINT")?;
    match v {
        Value::Int(x) => Ok(Value::Int(*x)),
        Value::Real(x) => Ok(Value::Int(real_to_long(x.0))),
        Value::Str(s) => Ok(Value::Int(to_int(s)?)),
    }
}

/// TOFLOAT 字符串路径：对齐 Kotlin `fn/FloatConversion.kt` `toFloatOfString`
/// （FloatConversion.kt:147-155）→ `parseDoubleCurrentCulture`（:44-47）。
/// 前置非 ASCII 门等价 Kotlin `s.length < codec.strlen(s)`（CP932/936/949/950 下含多字节即 0，
/// 见 FloatConversion.kt:30-33、152-153）；ROOT 文化符号 dec=`.`/grp=`,`/minus=`-`/nan=`NaN`/∞
/// 取自 commonMain `host/PortNumberFormat.kt:78-84`。
fn to_float(s: &ErbStr) -> f64 {
    if s.is_empty() || s.units().iter().any(|&u| u > 0x7F) {
        return 0.0;
    }
    let text: String = s.units().iter().map(|&u| u as u8 as char).collect();
    parse_double_root(&text).unwrap_or(0.0)
}

/// ROOT 文化 `double.TryParse` 等价（FloatConversion.kt:44-47）：ASCII 裁剪 → 特值 → 数字扫描。
fn parse_double_root(s: &str) -> Option<f64> {
    let t = trim_ascii_white(s);
    if t.is_empty() {
        return None;
    }
    if let Some(v) = special_value_root(t) {
        return Some(v);
    }
    NumericScan::new(t).scan()?.parse::<f64>().ok()
}

/// .NET `IsWhiteSpace` 口径的 ASCII 六字符裁剪（FloatConversion.kt:158-167）；U+3000/U+00A0 不算。
fn trim_ascii_white(s: &str) -> &str {
    let b = s.as_bytes();
    let mut start = 0;
    let mut end = b.len();
    while start < end && is_ascii_white(b[start]) {
        start += 1;
    }
    while end > start && is_ascii_white(b[end - 1]) {
        end -= 1;
    }
    &s[start..end]
}

fn is_ascii_white(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r')
}

/// NaN / ±∞ 符号形态（FloatConversion.kt:173-197）：ROOT 下 NaN 大小写不敏感、可带前导符号且符号
/// 被丢弃；∞ 为 U+221E（非 ASCII，生产路径已被 `to_float` 长度门拦掉，此处保留忠实规格）；
/// 文本 `"Infinity"` 不接受（:26-27），落扫描器失败 → 0.0。
fn special_value_root(t: &str) -> Option<f64> {
    let (negative, body) = match t.as_bytes().first() {
        Some(&b'-') => (true, &t[1..]),
        Some(&b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    if body.is_empty() {
        return None;
    }
    if body.eq_ignore_ascii_case("NaN") {
        return Some(f64::NAN);
    }
    if body == "\u{221E}" {
        return Some(if negative {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    None
}

/// 数字正文扫描器（FloatConversion.kt:54-140）：吃前导符号与逐字符状态机，产出可直接
/// `parse::<f64>()` 的规范化串（整数/小数/指数，指数统一 `E` + 可选 `-`）；非法字符、重复小数点、
/// 指数缺数字都返回 `None`。ROOT 文化 `dec='.'`、`grp=','`、`minus='-'`。
struct NumericScan<'a> {
    t: &'a [u8],
    out: String,
    i: usize,
    digits: u32,
    decimal_seen: bool,
    exponent_seen: bool,
}

impl<'a> NumericScan<'a> {
    fn new(t: &'a str) -> Self {
        Self {
            t: t.as_bytes(),
            out: String::with_capacity(t.len()),
            i: 0,
            digits: 0,
            decimal_seen: false,
            exponent_seen: false,
        }
    }

    fn scan(mut self) -> Option<String> {
        self.consume_leading_sign();
        while self.i < self.t.len() {
            if !self.consume_one() {
                return None;
            }
        }
        (self.digits > 0).then_some(self.out)
    }

    /// 前导符号（FloatConversion.kt:76-83）；指数段符号在 `consume_exponent` 单独吃。
    fn consume_leading_sign(&mut self) {
        match self.t.get(self.i) {
            Some(&b'-') => {
                self.out.push('-');
                self.i += 1;
            }
            Some(&b'+') => {
                self.i += 1;
            }
            _ => {}
        }
    }

    fn consume_one(&mut self) -> bool {
        let Some(&c) = self.t.get(self.i) else {
            return false;
        };
        if c.is_ascii_digit() {
            return self.consume_digit();
        }
        if self.is_group_separator(c) {
            return self.consume_group();
        }
        // 注意：Kotlin `consumeDecimal` 不要求 digits>0（FloatConversion.kt:107-113），
        // 故前导小数点 `.5` 合法（oracle 向量 S:2e003500 = 0.5）。
        if !self.exponent_seen && c == b'.' {
            return self.consume_decimal();
        }
        if !self.exponent_seen && self.digits > 0 && is_exponent(c) {
            return self.consume_exponent();
        }
        false
    }

    fn consume_digit(&mut self) -> bool {
        self.out.push(self.t[self.i] as char);
        self.digits += 1;
        self.i += 1;
        true
    }

    /// 分组符必须出现在第一个数字之后（FloatConversion.kt:101-105）；重复/尾随允许。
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
        if let Some(&c) = self.t.get(self.i) {
            if c == b'-' {
                self.out.push('-');
                self.i += 1;
            } else if c == b'+' {
                self.i += 1;
            }
        }
        // 指数段必须紧跟数字（FloatConversion.kt:125）；数字本体由主循环 consume_digit 吃。
        if self.i >= self.t.len() || !self.t[self.i].is_ascii_digit() {
            return false;
        }
        true
    }

    /// 分组符只在指数前、小数点前，且与小数点互异（FloatConversion.kt:130-131）。
    fn is_group_separator(&self, c: u8) -> bool {
        !self.exponent_seen && !self.decimal_seen && c == b','
    }
}

fn is_exponent(c: u8) -> bool {
    c == b'e' || c == b'E'
}

pub(super) fn invoke(
    code: &str,
    args: &[Option<Value>],
) -> Result<Value, ErbError> {
    let name = code;
    match code {
        "TOINT" => {
            let v = super::required(args, 0, name)?;
            match v {
                Value::Int(x) => Ok(Value::Int(*x)),
                Value::Real(x) => Ok(Value::Int(real_to_long(x.0))),
                Value::Str(s) => Ok(Value::Int(to_int(s)?)),
            }
        }
        "TOFLOAT" => {
            let v = super::required(args, 0, name)?;
            let d = match v {
                Value::Real(x) => x.0,
                Value::Int(x) => *x as f64,
                Value::Str(s) => to_float(s),
            };
            Ok(Value::Real(ErbReal(d)))
        }
        "ISNUMERIC" => {
            let s = req_str(args, 0, name)?;
            Ok(Value::Int(is_numeric(s)))
        }
        "CONVERT" => {
            let v = req_int(args, 0, name)?;
            let radix = req_int(args, 1, name)?;
            if !matches!(radix, 2 | 8 | 10 | 16) {
                return Err(raw_code_err(&format!(
                    "{name}函数: 传入第2个参数必须是2, 8, 10, 16的其中一个"
                )));
            }
            let text = match radix {
                2 => format!("{:b}", v as u64),
                8 => format!("{:o}", v as u64),
                16 => format!("{:x}", v as u64),
                _ => v.to_string(),
            };
            Ok(Value::Str(ErbStr::from_str(&text)))
        }
        _ => unreachable!("convert::contains and invoke must agree"),
    }
}
