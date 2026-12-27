//! HTML 文本编解码**唯一实现**（UTF-16 code unit 语义）。
//!
//! 权威口径：`HtmlManager.cs:714-834` / `HtmlMethods.kt:1345-1446`（`Html2PlainText` /
//! `Escape` / `Unescape`）。Kotlin/C# 的 `String` 是 UTF-16 code unit 序列，数值实体
//! `0..=65535` 经 `code.toChar()` 直接追加一个 unit：`&#xD83D;&#xDE00;` 是两个相邻代理
//! 单元（合成 U+1F600），单个 `&#xD800;` 也是合法结果（孤立代理单元原样保留）。
//! 本模块因此全程以 `&[u16]` / `Vec<u16>` 为载体，**不**经过 `char`（只接受标量值）
//! 或 Rust `String`（只接受合法 UTF-8），只在诊断文案里允许 lossy 显示。
//!
//! 口径要点：
//! - 命名实体仅 6 个：`nbsp`→ASCII 空格（不是 U+00A0）、`amp`→`&`、`gt`→`>`、`lt`→`<`、
//!   `quot`→`"`、`apos`→`'`；名字按 Kotlin `String.lowercase()`（`TextCase.lower`）比较，
//!   其余名字抛「不是有效的转义字符」。
//! - 数字引用 `&#NN;`（十进制）/ `&#xHH;`（十六进制），范围 `0..=65535`，输出一个
//!   `u16` unit（代理区 0xD800..=0xDFFF 不拒绝、不替换）。进制由实体 `#` 后第二字符
//!   决定：仅 `x`/`X`（lowercase 后为 `x`）走 16 进制并砍掉 `#x`；`&#x0x41;` 因
//!   `netParseInt32` 认 `0x` 前缀得 `A`，`&#0x41;` 基 10 失败（官方不对称，不修）。
//! - 解析顺序照抄 Kotlin `htmlUnescape`：找 `&` → 从该 `&` 起找**第一个** `;`
//!   （中间可含别的 `&`）→ 空体 / 找不到 `;` 分别报错。
//! - `strip_html_tags` 照抄正则 `<[^<]*>`（.NET/Kotlin 贪婪：标签体到下一个 `<` 之前
//!   的**最后一个** `>`）。
//! - 严格版 [`html_unescape_strict`] / [`html_to_plain_text`] 错误转回 `HtmlUnescapeError`
//!   （文案与 Kotlin `CodeEE` 逐字一致）；宽容版 [`html_unescape_lenient`] /
//!   [`html_to_plain_text_lenient`] 只用于量宽等 infallible 接缝：非法/不完整实体原样
//!   保留、不吞字符、不臆造命名表，其余合法实体照常还原。两者共用同一解码核
//!   [`unescape_into`]，不存在第二套实体表或解析循环。

use std::fmt;

/// 严格反转义失败（`message` 与 Kotlin `CodeEE` 文案逐字一致；`body` 保留原始 UTF-16
/// units 与大小写，供调用方诊断/定位，不丢孤立代理）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlUnescapeError {
    /// 失败实体的原始体（`&` 与 `;` 之间，保原始大小写与代理单元）；缺 `;`/连续 `&;` 时为空。
    pub body: Vec<u16>,
    /// 显示文案（诊断用；体含孤立代理时按 U+FFFD 显示，仅影响文案不影响语义结果）。
    pub message: String,
    /// 精确 UTF-16 文案 units（含 `body` 原文、保留孤立代理）；`ErbError::Code` 取它，
    /// 保证错误文案本身也不经 lossy 替换。
    pub message_units: Vec<u16>,
}

impl fmt::Display for HtmlUnescapeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HtmlUnescapeError {}

const AMP: u16 = b'&' as u16;
const SEMI: u16 = b';' as u16;
const HASH: u16 = b'#' as u16;
const LT: u16 = b'<' as u16;
const GT: u16 = b'>' as u16;

/// 解码失败的内部类别（决定严格版文案；宽容版一律原样保留实体）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DecodeFailure {
    /// 体不是 6 命名实体之一，且不是合法数字实体（名字/格式错误）。
    Invalid,
    /// 数字解析成功但落在 `0..=65535` 之外（含 32 位回绕成负数）。
    OutOfRange,
}

impl DecodeFailure {
    fn into_error(self, body: &[u16]) -> HtmlUnescapeError {
        let suffix = match self {
            DecodeFailure::Invalid => ";不是有效的转义字符",
            DecodeFailure::OutOfRange => ";超过Unicode的范围(不支持代理对)",
        };
        let mut units = Vec::with_capacity(body.len() + 24);
        units.push(AMP);
        units.extend_from_slice(body);
        units.extend(suffix.encode_utf16());
        HtmlUnescapeError {
            body: body.to_vec(),
            message: String::from_utf16_lossy(&units),
            message_units: units,
        }
    }
}

fn simple_error(message: &str) -> HtmlUnescapeError {
    HtmlUnescapeError {
        body: Vec::new(),
        message: message.to_string(),
        message_units: message.encode_utf16().collect(),
    }
}

/// 单元级 ASCII 大小写不敏感比较（`lower` 已小写者直接逐单元比；`'a'..='z'` 归一）。
fn eq_ascii_ci(units: &[u16], literal: &[u8]) -> bool {
    units.len() == literal.len()
        && units.iter().zip(literal.iter()).all(|(&u, &b)| {
            let lowered = if (b'A' as u16..=b'Z' as u16).contains(&u) { u + 0x20 } else { u };
            lowered == b.to_ascii_lowercase() as u16
        })
}

/// 6 个内置命名实体（Kotlin `:1425-1432`，`nbsp` 是 ASCII 空格）。
fn decode_named(lower: &[u16]) -> Option<u16> {
    let named: &[u8] = if eq_ascii_ci(lower, b"nbsp") {
        b" "
    } else if eq_ascii_ci(lower, b"amp") {
        b"&"
    } else if eq_ascii_ci(lower, b"gt") {
        b">"
    } else if eq_ascii_ci(lower, b"lt") {
        b"<"
    } else if eq_ascii_ci(lower, b"quot") {
        b"\""
    } else if eq_ascii_ci(lower, b"apos") {
        b"'"
    } else {
        return None;
    };
    Some(named[0] as u16)
}

/// `.NET Convert.ToInt32(s, radix)` 紧口径（Kotlin `netParseInt32` `:1549-1576`），
/// 输入为 UTF-16 units（数字实体体；属性/颜色复用同一解码核外的独立领域不在此处）。
/// 只认 ASCII 数字；十进制可选 `+`/`-` 并要求落 i32；十六进制可选 `+` 与一层 `0x`/`0X`、
/// 不接受 `-`、按 uint32 累加上限后回绕成 i32（`FFFFFFFF` → -1）。
fn net_parse_int32(s: &[u16], radix: u32) -> Option<i32> {
    if s.is_empty() || (radix != 10 && radix != 16) {
        return None;
    }
    let plus = b'+' as u16;
    let minus = b'-' as u16;
    let mut i = 0usize;
    let mut negative = false;
    if s[0] == plus || s[0] == minus {
        if radix == 16 {
            if s[0] == minus {
                return None;
            }
        } else {
            negative = s[0] == minus;
        }
        i = 1;
    }
    if radix == 16
        && i + 1 < s.len()
        && s[i] == b'0' as u16
        && (s[i + 1] == b'x' as u16 || s[i + 1] == b'X' as u16)
    {
        i += 2;
    }
    if i >= s.len() {
        return None;
    }
    let mut mag: i64 = 0;
    while i < s.len() {
        let d = ascii_digit(s[i], radix)?;
        mag = mag * radix as i64 + d as i64;
        if mag > 0xFFFF_FFFF {
            return None;
        }
        i += 1;
    }
    if radix == 16 {
        return Some(mag as u32 as i32);
    }
    let signed = if negative { -mag } else { mag };
    if signed < i32::MIN as i64 || signed > i32::MAX as i64 {
        return None;
    }
    Some(signed as i32)
}

/// ASCII 数字表（`0-9` / `a-f` / `A-F`，按 radix 校验）。
fn ascii_digit(u: u16, radix: u32) -> Option<u32> {
    let d = if (b'0' as u16..=b'9' as u16).contains(&u) {
        (u - b'0' as u16) as u32
    } else if radix == 16 && (b'a' as u16..=b'f' as u16).contains(&u) {
        (u - b'a' as u16) as u32 + 10
    } else if radix == 16 && (b'A' as u16..=b'F' as u16).contains(&u) {
        (u - b'A' as u16) as u32 + 10
    } else {
        return None;
    };
    (d < radix).then_some(d)
}

/// 解码一个实体体（`&` 与 `;` 之间的 units，保原始大小写）。
///
/// 成功恰产出**一个** UTF-16 unit（命名实体是 ASCII；数字实体按 `code as u16`，
/// 代理区 0xD800..=0xDFFF 原样产出，不做标量校验）。
fn decode_body(body: &[u16]) -> Result<u16, DecodeFailure> {
    // Kotlin `TextCase.lower(body)` = `String.lowercase()`（Unicode 全映射）：非 ASCII
    // 体才走 `lower_units`（可一对多 / 可映射到 ASCII），纯 ASCII 体原地比较零分配。
    let lowered: Option<Vec<u16>> = if body.iter().any(|&u| u >= 0x80) {
        Some(rusera_vm_text::lower_units(body))
    } else {
        None
    };
    let lower: &[u16] = lowered.as_deref().unwrap_or(body);
    if let Some(unit) = decode_named(lower) {
        return Ok(unit);
    }
    if lower.first() != Some(&HASH) {
        return Err(DecodeFailure::Invalid);
    }
    let (radix, digits) = if lower.len() > 1 && (lower[1] == b'x' as u16 || lower[1] == b'X' as u16) {
        (16u32, &lower[2..])
    } else {
        (10u32, &lower[1..])
    };
    let code = net_parse_int32(digits, radix).ok_or(DecodeFailure::Invalid)?;
    if !(0..=65535).contains(&code) {
        return Err(DecodeFailure::OutOfRange);
    }
    Ok(code as u16)
}

/// 反转义核（严格/宽容共用）。`out` 由调用方预分配；`lenient` 只改变错误分支的
/// 处置（原样保留实体 vs 立即返回错误），解码规则同一份。
fn unescape_into(input: &[u16], out: &mut Vec<u16>, lenient: bool) -> Result<(), HtmlUnescapeError> {
    let mut num = 0usize;
    while num < input.len() {
        let Some(amp) = input[num..].iter().position(|&u| u == AMP).map(|p| num + p) else {
            out.extend_from_slice(&input[num..]);
            break;
        };
        if amp > num {
            out.extend_from_slice(&input[num..amp]);
        }
        num = amp;
        // 严格：从 '&' 起找第一个 ';'（中间可含 '&'，对齐 Kotlin `indexOf(';', num)`）。
        // 宽容：只在本实体内找 ';'，遇下一个 '&' 即认为当前实体未闭合，保留 '&' 后继续扫，
        // 使后续合法实体（如 `a & b &amp;` 里的 `&amp;`）仍能还原。
        let mut semi = None;
        let mut j = num + 1;
        while j < input.len() {
            let u = input[j];
            if u == SEMI {
                semi = Some(j);
                break;
            }
            if lenient && u == AMP {
                break;
            }
            j += 1;
        }
        let Some(semi) = semi else {
            if lenient {
                out.push(AMP);
                num += 1;
                continue;
            }
            return Err(simple_error("没有找到与'&'对应的';'"));
        };
        if semi <= num + 1 {
            if lenient {
                out.extend_from_slice(&input[num..=semi]);
                num = semi + 1;
                continue;
            }
            return Err(simple_error("连续出现'&'与';'"));
        }
        let body = &input[num + 1..semi];
        match decode_body(body) {
            Ok(unit) => {
                out.push(unit);
                num = semi + 1;
            }
            Err(kind) => {
                if lenient {
                    out.extend_from_slice(&input[num..=semi]);
                    num = semi + 1;
                } else {
                    return Err(kind.into_error(body));
                }
            }
        }
    }
    Ok(())
}

/// 严格实体还原（Kotlin `htmlUnescape` 同形，UTF-16 units 进出）。
///
/// 输出与官方逐 UTF-16 unit 相同：命名 6 个 + 数字引用 `0..=65535` 各产出一个 unit；
/// 代理区 unit（孤立或成对相邻）原样保留，绝不替换为 U+FFFD。
pub fn html_unescape_strict(input: &[u16]) -> Result<Vec<u16>, HtmlUnescapeError> {
    if !input.iter().any(|&u| u == AMP) {
        return Ok(input.to_vec());
    }
    let mut out = Vec::with_capacity(input.len());
    unescape_into(input, &mut out, false)?;
    Ok(out)
}

/// 宽容实体还原（仅量宽等 infallible 接缝）：非法/超范围/缺 `;` 的实体原样保留，
/// 合法实体照常还原；全程 UTF-16 units，孤立代理原样保留。
pub fn html_unescape_lenient(input: &[u16]) -> Vec<u16> {
    if !input.iter().any(|&u| u == AMP) {
        return input.to_vec();
    }
    let mut out = Vec::with_capacity(input.len());
    // 宽容分支永不返回 Err（仅严格分支返回）。
    let _ = unescape_into(input, &mut out, true);
    out
}

/// `HtmlManager.Escape`（`HtmlMethods.kt:1366-1382`，单趟替换 `& > < " '`）。
/// 逐 UTF-16 unit 查表：合法代理对与孤立代理单元原样复制。
pub fn html_escape(input: &[u16]) -> Vec<u16> {
    const AMP_ESC: [u16; 5] = [b'&' as u16, b'a' as u16, b'm' as u16, b'p' as u16, b';' as u16];
    const GT_ESC: [u16; 4] = [b'&' as u16, b'g' as u16, b't' as u16, b';' as u16];
    const LT_ESC: [u16; 4] = [b'&' as u16, b'l' as u16, b't' as u16, b';' as u16];
    const QUOT_ESC: [u16; 6] =
        [b'&' as u16, b'q' as u16, b'u' as u16, b'o' as u16, b't' as u16, b';' as u16];
    const APOS_ESC: [u16; 6] =
        [b'&' as u16, b'a' as u16, b'p' as u16, b'o' as u16, b's' as u16, b';' as u16];
    if !input.iter().any(|&u| matches!(u, 0x26 | 0x3E | 0x3C | 0x22 | 0x27)) {
        return input.to_vec();
    }
    let mut out = Vec::with_capacity(input.len() + 8);
    for &u in input {
        match u {
            0x26 => out.extend_from_slice(&AMP_ESC),
            0x3E => out.extend_from_slice(&GT_ESC),
            0x3C => out.extend_from_slice(&LT_ESC),
            0x22 => out.extend_from_slice(&QUOT_ESC),
            0x27 => out.extend_from_slice(&APOS_ESC),
            _ => out.push(u),
        }
    }
    out
}

/// 删除 HTML 标签，语义 = 正则 `<[^<]*>`（`HtmlManager.cs:716` 的 `\<[^<]*\>`，
/// Kotlin `HTML_TAG_REGEX` `:1355`）：从 `<` 起、到下一个 `<`（或串尾）之前的**最后一个**
/// `>` 为止整段删除；区间内没有 `>` 时 `<` 原样保留。逐 UTF-16 unit 扫描，非 ASCII 文本
/// 与代理单元原样复制。
pub fn strip_html_tags(input: &[u16]) -> Vec<u16> {
    if !input.iter().any(|&u| u == LT) {
        return input.to_vec();
    }
    let len = input.len();
    let mut out = Vec::with_capacity(len);
    let mut i = 0usize;
    while i < len {
        if input[i] == LT {
            // `[^<]*`：到下一个 '<'（不含）或串尾。
            let mut k = i + 1;
            while k < len && input[k] != LT {
                k += 1;
            }
            // 贪婪：该区间内最后一个 '>'（.NET/Kotlin 默认贪婪量词，回退到最右 '>'）。
            if let Some(rel) = input[i + 1..k].iter().rposition(|&u| u == GT) {
                i = i + 1 + rel + 1;
                continue;
            }
        }
        out.push(input[i]);
        i += 1;
    }
    out
}

/// `HtmlManager.Html2PlainText`（`HtmlMethods.kt:1352`）：先按 `<[^<]*>` 删标签，再严格
/// 反转义（错误转 `HtmlUnescapeError`）。
pub fn html_to_plain_text(input: &[u16]) -> Result<Vec<u16>, HtmlUnescapeError> {
    if input.iter().any(|&u| u == LT) {
        let stripped = strip_html_tags(input);
        html_unescape_strict(&stripped)
    } else {
        html_unescape_strict(input)
    }
}

/// 宽容版 `Html2PlainText`：删标签后 lenient 反转义（仅量宽/兜底接缝，不产生错误）。
pub fn html_to_plain_text_lenient(input: &[u16]) -> Vec<u16> {
    if input.iter().any(|&u| u == LT) {
        let stripped = strip_html_tags(input);
        html_unescape_lenient(&stripped)
    } else {
        html_unescape_lenient(input)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
    fn s(units: &[u16]) -> String {
        String::from_utf16(units).expect("valid scalar text")
    }
    #[test]
    fn named_entities_match_kotlin_six() {
        assert_eq!(html_unescape_strict(&u("&nbsp;")).unwrap(), u(" ")); // 非 U+00A0
        assert_eq!(
            s(&html_unescape_strict(&u("a&amp;b&lt;c&gt;d&quot;e&apos;")).unwrap()),
            "a&b<c>d\"e'"
        );
        // 大小写不敏感（Kotlin lowercase）；未列入的命名实体原版抛错（不臆造表）。
        assert_eq!(html_unescape_strict(&u("&AMP;&Nbsp;")).unwrap(), u("& "));
        // 非 ASCII 体走 `lower_units`（Kotlin String.lowercase 同源）：全角字母不会折叠成 ASCII 名。
        assert!(html_unescape_strict(&u("&ＡＭＰ;")).is_err());
        assert!(html_unescape_strict(&u("&copy;")).is_err());
    }

    #[test]
    fn numeric_hex_and_official_asymmetry() {
        assert_eq!(html_unescape_strict(&u("&#65;")).unwrap(), u("A"));
        assert_eq!(html_unescape_strict(&u("&#x41;")).unwrap(), u("A"));
        assert_eq!(html_unescape_strict(&u("&#X43;")).unwrap(), u("C"));
        // 官方不对称：&#x0x41; 基16 认 0x 前缀 → A；&#0x41; 基10 失败。
        assert_eq!(html_unescape_strict(&u("&#x0x41;")).unwrap(), u("A"));
        assert!(html_unescape_strict(&u("&#0x41;")).is_err());
        // 超范围（含 32 位回绕成负）。
        assert!(html_unescape_strict(&u("&#xFFFFFFFF;")).is_err());
        assert!(html_unescape_strict(&u("&#x10FFFF;")).is_err());
        assert!(html_unescape_strict(&u("&#-1;")).is_err());
        assert!(html_unescape_strict(&u("&#2147483648;")).is_err());
    }

    #[test]
    fn numeric_surrogates_are_preserved_verbatim() {
        // 成对数值实体：输出两个相邻代理 unit，与 Rust 字面量 "😀" 的 UTF-16 编码逐 unit 相同。
        let emoji = html_unescape_strict(&u("&#xD83D;&#xDE00;")).unwrap();
        assert_eq!(emoji, vec![0xD83D, 0xDE00]);
        assert_eq!(emoji, u("😀"));
        // 十进制写法等价。
        assert_eq!(html_unescape_strict(&u("&#55357;&#56832;")).unwrap(), u("😀"));
        // 单独高/低代理：原样保留一个代理 unit，不替换 U+FFFD、不报错。
        assert_eq!(html_unescape_strict(&u("&#xD800;")).unwrap(), vec![0xD800]);
        assert_eq!(html_unescape_strict(&u("&#56320;")).unwrap(), vec![0xDC00]);
        assert_eq!(html_unescape_strict(&u("A&#xDC00;B")).unwrap(), vec![0x41, 0xDC00, 0x42]);
        // 高低顺序颠倒不重组，也按 units 原样保留。
        assert_eq!(html_unescape_strict(&u("&#xDE00;&#xD83D;")).unwrap(), vec![0xDE00, 0xD83D]);
        // &#0; 合法产出 NUL unit。
        assert_eq!(html_unescape_strict(&u("&#0;")).unwrap(), vec![0]);
    }

    #[test]
    fn error_messages_and_lenient_fallback() {
        let e = html_unescape_strict(&u("a & b")).unwrap_err();
        assert_eq!(e.message, "没有找到与'&'对应的';'");
        let e = html_unescape_strict(&u("&;")).unwrap_err();
        assert_eq!(e.message, "连续出现'&'与';'");
        let e = html_unescape_strict(&u("&nosuch;")).unwrap_err();
        assert_eq!(e.message, "&nosuch;不是有效的转义字符");
        assert_eq!(e.body, u("nosuch"));
        let e = html_unescape_strict(&u("&#x110000;")).unwrap_err();
        assert_eq!(e.message, "&#x110000;超过Unicode的范围(不支持代理对)");
        // 严格版按 Kotlin：第一个 ';' 之前的整段都是实体体（可含 '&'）。
        let e = html_unescape_strict(&u("a & b &amp;")).unwrap_err();
        assert_eq!(e.message, "& b &amp;不是有效的转义字符");
        // lenient 不吞字符：非法实体原样保留，合法实体仍还原（包括代理实体）。
        assert_eq!(
            html_unescape_lenient(&u("&amp; &copy; &#65; & &#xD83D;&#xDE00;")),
            [u("& &copy; A & "), vec![0xD83D, 0xDE00]].concat()
        );
        assert_eq!(html_unescape_lenient(&u("&;")), u("&;"));
        assert_eq!(html_unescape_lenient(&u("a & b")), u("a & b"));
    }

    #[test]
    fn escape_preserves_surrogates_and_only_rewrites_five() {
        assert_eq!(s(&html_escape(&u("<a>&\"'</a>"))), "&lt;a&gt;&amp;&quot;&apos;&lt;/a&gt;");
        // 合法代理对与孤立代理原样复制（逐 unit 查表，不经 char）。
        let units = [0xD83D, 0xDE00, b'<' as u16, 0xD800, b'"' as u16, 0xDC00];
        assert_eq!(
            html_escape(&units),
            [vec![0xD83D, 0xDE00], u("&lt;"), vec![0xD800], u("&quot;"), vec![0xDC00]].concat()
        );
    }

    #[test]
    fn strip_tags_greedy_regex_semantics_and_surrogates() {
        assert_eq!(html_to_plain_text(&u("<i>AB</i>CD")).unwrap(), u("ABCD"));
        // 贪婪 `<[^<]*>`：`<a>b>c` 整段 `<a>b>` 删除 → "c"；`<a<b>` 只删 `<b>` → "<a"。
        assert_eq!(html_to_plain_text(&u("<a>b>c")).unwrap(), u("c"));
        assert_eq!(html_to_plain_text(&u("<a<b>")).unwrap(), u("<a"));
        assert_eq!(html_to_plain_text(&u("<>x")).unwrap(), u("x"));
        assert_eq!(strip_html_tags(&u("<a")), u("<a"));
        // 先删标签再反转义：&lt;b&gt; 保留为字面 <b>。
        assert_eq!(html_to_plain_text(&u("&lt;b&gt;")).unwrap(), u("<b>"));
        // 标签外的合法代理对/孤立代理与标签内的代理都按 unit 保留/删除。
        let pair = [0xD83D, 0xDE00];
        let mut input = vec![b'<' as u16, b'b' as u16, b'>' as u16];
        input.extend_from_slice(&pair);
        input.extend_from_slice(&[0xD800, b'<' as u16, b'/' as u16, b'b' as u16, b'>' as u16, 0xDC00]);
        assert_eq!(strip_html_tags(&input), [pair.to_vec(), vec![0xD800, 0xDC00]].concat());
        assert_eq!(html_to_plain_text(&u("<b>&#xD83D;&#xDE00;&#xD800;</b>")).unwrap(), vec![0xD83D, 0xDE00, 0xD800]);
        assert_eq!(html_to_plain_text_lenient(&u("<b>&copy;&#xDE00;</b>")), [u("&copy;"), vec![0xDE00]].concat());
    }
}
