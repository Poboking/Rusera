//! 平面 JSONL 编码/解码（与 Kotlin `tools/vmdbg/Jsonl.kt` 同口径）：
//! - 转义只覆盖 `\\ \" \n \r \t \b`，其余 `< 0x20` 控制字符写 `\uXXXX`；
//! - 对象无空格：`{"k":v,...}`；字符串加引号，数字/布尔/null 原样；
//! - 解析只接受平面对象（不支持嵌套），送给 ledger/sweep resume 回读。

/// 字符串转义（不含两侧引号）。
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// 已编码的 JSON 字符串字面量（带引号）。
pub fn jstr(s: &str) -> String {
    format!("\"{}\"", escape(s))
}

/// 由已渲染好的值 token 拼平面对象（调用方对字符串值用 [`jstr`]、数字用 `to_string()`）。
pub fn obj(fields: &[(&str, String)]) -> String {
    let mut out = String::from("{");
    for (i, (k, raw)) in fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('"');
        out.push_str(&escape(k));
        out.push_str("\":");
        out.push_str(raw);
    }
    out.push('}');
    out
}

/// 解析出的字段值：字符串保持反转义结果；非字符串保留原文（数字/布尔/null）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JVal {
    Str(String),
    Raw(String),
}

impl JVal {
    pub fn as_str(&self) -> &str {
        match self {
            JVal::Str(s) => s,
            JVal::Raw(r) => r,
        }
    }
    pub fn as_i64(&self) -> Option<i64> {
        self.as_str().trim().parse::<i64>().ok()
    }
    pub fn as_u64(&self) -> Option<u64> {
        self.as_str().trim().parse::<u64>().ok()
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self.as_str().trim() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }
}

fn skip_ws(b: &[u8], i: &mut usize) {
    while *i < b.len() && matches!(b[*i], b' ' | b'\t' | b'\r' | b'\n') {
        *i += 1;
    }
}

/// 从 `s[i]`（必须是 `"`）解析一个 JSON 字符串；返回 (值, 结束后的下标)。
fn parse_string(s: &str, start: usize) -> Option<(String, usize)> {
    let b = s.as_bytes();
    if start >= b.len() || b[start] != b'"' {
        return None;
    }
    let mut i = start + 1;
    let mut out = String::new();
    while i < b.len() {
        let ch = s[i..].chars().next()?;
        let clen = ch.len_utf8();
        if ch == '"' {
            return Some((out, i + 1));
        }
        if ch != '\\' {
            out.push(ch);
            i += clen;
            continue;
        }
        i += 1;
        if i >= b.len() {
            return None;
        }
        let esc = b[i] as char;
        i += 1;
        match esc {
            '"' => out.push('"'),
            '\\' => out.push('\\'),
            '/' => out.push('/'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'b' => out.push('\u{08}'),
            'f' => out.push('\u{0c}'),
            'u' => {
                if i + 4 > b.len() {
                    return None;
                }
                let hex4 = |at: usize| -> Option<u32> {
                    let mut v = 0u32;
                    for &digit in b.get(at..at + 4)? {
                        let d = match digit {
                            b'0'..=b'9' => digit - b'0',
                            b'a'..=b'f' => digit - b'a' + 10,
                            b'A'..=b'F' => digit - b'A' + 10,
                            _ => return None,
                        };
                        v = (v << 4) | u32::from(d);
                    }
                    Some(v)
                };
                let hi = hex4(i)?;
                i += 4;
                if (0xD800..=0xDBFF).contains(&hi) {
                    if i + 6 <= b.len() && &b[i..i + 2] == b"\\u" {
                        let lo = hex4(i + 2)?;
                        if (0xDC00..=0xDFFF).contains(&lo) {
                            i += 6;
                            let cp = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                            out.push(char::from_u32(cp)?);
                            continue;
                        }
                    }
                    return None;
                }
                out.push(char::from_u32(hi)?);
            }
            _ => return None,
        }
    }
    None
}

/// 解析一行平面 JSON 对象；失败返回 `None`（口径同 Kotlin `Jsonl.parseLine`）。
pub fn parse_flat(line: &str) -> Option<Vec<(String, JVal)>> {
    let t = line.trim_start_matches('\u{feff}').trim();
    if !(t.starts_with('{') && t.ends_with('}')) {
        return None;
    }
    let inner = &t[1..t.len() - 1];
    let b = inner.as_bytes();
    let mut i = 0usize;
    let mut out: Vec<(String, JVal)> = Vec::new();
    skip_ws(b, &mut i);
    if i >= b.len() {
        return Some(out);
    }
    loop {
        skip_ws(b, &mut i);
        if i >= b.len() || b[i] != b'"' {
            return None;
        }
        let (key, ni) = parse_string(inner, i)?;
        i = ni;
        skip_ws(b, &mut i);
        if i >= b.len() || b[i] != b':' {
            return None;
        }
        i += 1;
        skip_ws(b, &mut i);
        if i >= b.len() {
            return None;
        }
        let val = if b[i] == b'"' {
            let (sv, ni2) = parse_string(inner, i)?;
            i = ni2;
            JVal::Str(sv)
        } else {
            let start = i;
            while i < b.len() && b[i] != b',' {
                i += 1;
            }
            let raw = inner[start..i].trim().to_string();
            if raw.is_empty() {
                return None;
            }
            JVal::Raw(raw)
        };
        out.push((key, val));
        skip_ws(b, &mut i);
        if i >= b.len() {
            break;
        }
        if b[i] != b',' {
            return None;
        }
        i += 1;
    }
    Some(out)
}

/// 取字段值。
pub fn field<'a>(fields: &'a [(String, JVal)], key: &str) -> Option<&'a JVal> {
    fields.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_escape_with_non_ascii_payload_returns_none_without_panic() {
        // 旧实现 &s[i..i+4] 的第二字节落在 '中' 的 UTF-8 中间，会 panic。
        assert!(parse_flat("{\"a\":\"\\u中中\"}").is_none());
        assert!(parse_flat("{\"a\":\"\\u12中\"}").is_none());
    }

    #[test]
    fn valid_unicode_escape_and_surrogate_pair_still_decode() {
        let f = parse_flat("{\"a\":\"\\u4e2d\\ud83d\\ude00\"}").unwrap();
        assert_eq!(field(&f, "a").unwrap().as_str(), "中😀");
    }
}
