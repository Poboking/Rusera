//! `PrintStringBuffer` 自动按钮切分器：普通文本里的 `[123]` 被原版变成可点段。
//!
//! 移植自 `core/host/ButtonStringCreator.kt:54-312`（算法逐字对应
//! `ButtonStringCreator.cs:24-161`，数值解析对应 `LexicalAnalyzer.cs:30-165`）。
//! 纯逻辑、无正则依赖（`[0-9]` 数字段用手写扫描，等价 Kotlin `NUM_WORD` 闸门）。

/// 一条切分结果：文本 + 是否可选 + 可选时喂给 VM 的数值。锚：ButtonStringCreator.kt:60。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ButtonPrimitive {
    pub text: String,
    pub can_select: bool,
    pub input: i64,
}

/// `ButtonStringCreator.SplitButton`（ButtonStringCreator.kt:75-166）。
/// 结果按文本顺序覆盖入参整串：`pieces.iter().map(|p| p.text).collect::<String>() == print_buffer`。
pub fn split_button(print_buffer: &str) -> Vec<ButtonPrimitive> {
    if print_buffer.is_empty() || !print_buffer.contains('[') || !print_buffer.contains(']') {
        return vec![ButtonPrimitive {
            text: print_buffer.to_string(),
            can_select: false,
            input: 0,
        }];
    }
    let Some(tokens) = lex(print_buffer) else {
        return vec![ButtonPrimitive {
            text: print_buffer.to_string(),
            can_select: false,
            input: 0,
        }];
    };

    let mut flag = false;
    let mut tail_is_plain = false;
    let mut count = 0i32;
    let mut last_input = 0i64;
    for token in &tokens {
        if token.is_empty() || is_whitespace(token.chars().next().unwrap_or(' ')) {
            continue;
        }
        if let Some(parsed) = button_input(token) {
            last_input = parsed;
            count += 1;
            tail_is_plain = false;
        } else {
            tail_is_plain = true;
            if count == 0 {
                flag = true;
            }
        }
    }

    if count <= 1 {
        return vec![ButtonPrimitive {
            text: print_buffer.to_string(),
            can_select: count >= 1,
            input: last_input,
        }];
    }

    // flag3 = 无前导正文、有尾部正文；flag4 = 有前导正文、无尾部正文；flag5 = 其余。
    let flag3 = !flag && tail_is_plain;
    let flag4 = flag && !tail_is_plain;
    let flag5 = !flag3 && !flag4;

    let mut out: Vec<ButtonPrimitive> = Vec::new();
    let mut buffer = String::new();
    let mut can_select = false;
    let mut input = 0i64;
    let mut bits = 0u8;

    let reduce = |out: &mut Vec<ButtonPrimitive>,
                       buffer: &mut String,
                       can_select: &mut bool,
                       input: &mut i64| {
        if !buffer.is_empty() {
            out.push(ButtonPrimitive {
                text: std::mem::take(buffer),
                can_select: *can_select,
                input: *input,
            });
            *can_select = false;
            *input = 0;
        }
    };

    for token in &tokens {
        if token.is_empty() {
            continue;
        }
        if is_whitespace(token.chars().next().unwrap_or(' ')) {
            if (bits & 3) == 3 && flag5 && token.chars().count() >= 2 {
                reduce(&mut out, &mut buffer, &mut can_select, &mut input);
                buffer.push_str(token);
                bits = 0;
            } else {
                buffer.push_str(token);
            }
            continue;
        }
        match button_input(token) {
            None => {
                buffer.push_str(token);
                bits |= 2;
            }
            Some(parsed) => {
                if (bits & 1) == 1 || flag3 {
                    reduce(&mut out, &mut buffer, &mut can_select, &mut input);
                    buffer.push_str(token);
                    input = parsed;
                    can_select = true;
                    bits = 1;
                } else if flag4 {
                    buffer.push_str(token);
                    input = parsed;
                    can_select = true;
                    reduce(&mut out, &mut buffer, &mut can_select, &mut input);
                    bits = 0;
                } else {
                    buffer.push_str(token);
                    input = parsed;
                    can_select = true;
                    bits = 1;
                }
            }
        }
    }
    reduce(&mut out, &mut buffer, &mut can_select, &mut input);
    out
}

/// `LexicalAnalyzer.IsWhiteSpace`（LexicalAnalyzer.cs:638-644）：空格、TAB、全角空格。
fn is_whitespace(c: char) -> bool {
    c == ' ' || c == '\t' || c == '\u{3000}'
}

/// `ButtonStringCreator.lex`（ButtonStringCreator.kt:172-216）：按 `[` `]` 与空白切词；
/// 括号不配对返回 None。
fn lex(text: &str) -> Option<Vec<String>> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut state = 0u8;
    let mut start = 0usize;
    let mut i = 0usize;

    let reduce = |out: &mut Vec<String>, chars: &[char], start: &mut usize, i: usize| {
        if i != *start {
            out.push(chars[*start..i].iter().collect());
            *start = i;
        }
    };

    while i < chars.len() {
        let c = chars[i];
        if c == '[' {
            if state == 1 {
                return None; // 嵌套的 [
            }
            reduce(&mut out, &chars, &mut start, i);
            state = 1;
            i += 1;
        } else if c == ']' {
            if state != 1 {
                return None; // 落单的 ]
            }
            i += 1;
            reduce(&mut out, &chars, &mut start, i);
            state = 0;
        } else if state == 0 && is_whitespace(c) {
            reduce(&mut out, &chars, &mut start, i);
            while i < chars.len() && is_whitespace(chars[i]) {
                i += 1;
            }
            reduce(&mut out, &chars, &mut start, i);
        } else {
            i += 1;
        }
    }
    reduce(&mut out, &chars, &mut start, i);
    Some(out)
}

/// `ButtonStringCreator.isButtonCore`（ButtonStringCreator.kt:219-227）：`[` + 数字 + `]` 才算。
fn button_input(token: &str) -> Option<i64> {
    if token.chars().count() < 3
        || !token.starts_with('[')
        || !token.ends_with(']')
    {
        return None;
    }
    let inner = token.strip_prefix('[').unwrap().strip_suffix(']').unwrap();
    if !is_button_core(inner) {
        return None;
    }
    read_int64(inner)
}

/// 手写 `NUM_WORD` 闸门（ButtonStringCreator.kt:69）：
/// `[` 空白* 可选 0x/0b 可选符号 十进制数字 可选 e/p 指数 空白* `]`（内层不含括号）。
fn is_button_core(inner: &str) -> bool {
    let chars: Vec<char> = inner.chars().collect();
    let n = chars.len();
    let mut i = 0;
    while i < n && is_whitespace(chars[i]) {
        i += 1;
    }
    // 可选 0x/0X/0b/0B
    if i + 1 < n && chars[i] == '0' && matches!(chars[i + 1], 'x' | 'X' | 'b' | 'B') {
        i += 2;
    }
    // 可选符号
    if i < n && (chars[i] == '+' || chars[i] == '-') {
        i += 1;
    }
    let digit_start = i;
    while i < n && chars[i].is_ascii_digit() {
        i += 1;
    }
    if i == digit_start {
        return false;
    }
    // 可选指数
    if i < n && matches!(chars[i], 'e' | 'E' | 'p' | 'P') {
        i += 1;
        let exp_start = i;
        while i < n && chars[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return false;
        }
    }
    while i < n && is_whitespace(chars[i]) {
        i += 1;
    }
    i == n
}

/// `LexicalAnalyzer.ReadInt64` + `SkipAllSpace`（ButtonStringCreator.kt:234-277）。
fn read_int64(raw: &str) -> Option<i64> {
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    while i < chars.len() && is_whitespace(chars[i]) {
        i += 1;
    }
    let mut base = 10u32;
    if i + 1 < chars.len() && chars[i] == '0' {
        match chars[i + 1] {
            'x' | 'X' => {
                base = 16;
                i += 2;
            }
            'b' | 'B' => {
                base = 2;
                i += 2;
            }
            _ => {}
        }
    }
    let (mantissa, mut pos) = read_digits(&chars, i, base)?;
    let mut value = mantissa;
    let mut exponent_base = 0u32;
    if pos < chars.len() {
        if chars[pos] == 'p' || chars[pos] == 'P' {
            exponent_base = 2;
        } else if chars[pos] == 'e' || chars[pos] == 'E' {
            exponent_base = 10;
        }
    }
    if exponent_base != 0 {
        let (exp, _) = read_digits(&chars, pos + 1, base)?;
        let e = exp as i32;
        if e != 0 {
            let scaled = (value as f64) * (exponent_base as f64).powf(e as f64);
            if scaled.is_nan()
                || scaled.is_infinite()
                || scaled > i64::MAX as f64
                || scaled < i64::MIN as f64
            {
                return None;
            }
            // Kotlin longFromScaledDouble：IEEE 舍入后落 i64；指数按钮极罕见，饱和截断等价。
            value = scaled as i64;
        }
        pos = chars.len();
    }
    let _ = pos;
    Some(value)
}

/// `readDigits`（ButtonStringCreator.kt:280-312）：返回数值 + 读到的下标。
fn read_digits(chars: &[char], from: usize, base: u32) -> Option<(i64, usize)> {
    let mut i = from;
    let start = i;
    if i < chars.len() && (chars[i] == '-' || chars[i] == '+') {
        i += 1;
    }
    // Convert.ToInt64 的非十进制重载拒绝负号（+ 可接受）。
    if base != 10 && chars.get(start) == Some(&'-') {
        return None;
    }
    match base {
        10 => {
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
        }
        16 => {
            while i < chars.len()
                && (chars[i].is_ascii_digit() || ('a'..='f').contains(&chars[i]) || ('A'..='F').contains(&chars[i]))
            {
                i += 1;
            }
        }
        2 => {
            while i < chars.len() && chars[i].is_ascii_digit() {
                if chars[i] != '0' && chars[i] != '1' {
                    return None; // 原版抛 CodeEE（CanNotUseBinaryNotate）
                }
                i += 1;
            }
        }
        _ => return None,
    }
    if i == start {
        return None;
    }
    let text: String = chars[start..i].iter().collect();
    // 符号与数值一起交给进制解析（含负号；`-9223372036854775808` 正常得 MinValue）。
    let value = i64::from_str_radix(&text, base).ok()?;
    Some((value, i))
}
