//! UTF-16 string builtins and TOSTR (Kotlin `PureMethods.kt` string block).

use super::{code_err, codec, opt_int, raw_code_err, req_int, req_str};
use rusera_vm_text::{code_point_at, format_dotnet, lower_units, upper_units};
use rusera_vm_types::{ErbError, ErbStr, Value};

/// 正则引擎以 Rust `str` 为输入；含未配对 UTF-16 代理项的实参若转成 `String`
/// 会被替换成 U+FFFD，改变匹配/替换结果。这里显式拒绝，mode=2 字面替换仍走
/// UTF-16 码元路径保持无损。
fn regex_arg_text(fn_name: &str, arg_no: usize, value: &ErbStr) -> Result<String, ErbError> {
    char::decode_utf16(value.units().iter().copied())
        .collect::<Result<String, _>>()
        .map_err(|_| {
            raw_code_err(format!(
                "{fn_name}函数: 第{arg_no}个参数包含未配对的 UTF-16 代理项，无法无损交给 UTF-8 正则引擎"
            ))
        })
}

fn compile_regex(fn_name: &str, pattern: &str) -> Result<super::dotnet_regex::CompiledRegex, ErbError> {
    super::dotnet_regex::compile(pattern).map_err(|e| match e {
        super::dotnet_regex::CompileError::Unsupported(feature) => raw_code_err(format!(
            "{fn_name}函数: 第2参数使用了 Rust 正则后端不支持的 .NET 正则特性（{feature}）"
        )),
        super::dotnet_regex::CompileError::Syntax(detail) => raw_code_err(format!(
            "{fn_name}函数: 第2参数无法解析为正则表达式: {detail}"
        )),
    })
}

/// `HTML_TOPLAINTEXT` 统一实现（rusera_vm_fn::html_entities）的 CodeEE 适配：
/// 错误文案取精确 UTF-16 units（`message_units`），不把 body 里的孤立代理替换掉。
fn html_plain_text(units: &[u16]) -> Result<Vec<u16>, ErbError> {
    rusera_vm_fn::html_entities::html_to_plain_text(units).map_err(|e| ErbError::Code {
        kind: rusera_vm_types::CodeErrorKind::Other,
        message: ErbStr::from_units(&e.message_units),
        line: 0,
    })
}

pub(super) fn contains(name: &str) -> bool {
    matches!(
        name,
        "STRLENSU"
            | "SUBSTRINGU"
            | "STRFINDU"
            | "STRCOUNT"
            | "TOUPPER"
            | "TOLOWER"
            | "TOSTR"
            | "UNICODE"
            | "UNICODEBYTE"
            | "ESCAPE"
            | "ENCODETOUNI"
            | "CHARATU"
            | "STRLENS"
            | "SUBSTRING"
            | "STRFIND"
            | "TOFULL"
            | "TOHALF"
            | "BARSTR"
            | "COLOR_FROMNAME"
            | "HTML_ESCAPE"
            | "HTML_TOPLAINTEXT"
            | "HTML_STRINGLEN"
            | "SQL_ESCAPE"
            | "REPLACE"
    )
}

/// spec: FunctionMethodCreator.cs:3747-3769 BarStringMethod +
/// ExpressionMediator.cs:130-157 CreateBar; Kotlin PureMethods.kt:1518-1528.
/// Factory-default bar characters `*` / `.` (ConfigData.cs:164-165); the
/// configured override is host-layer wiring.
fn bar_str(value: i64, max: i64, length: i64) -> Result<ErbStr, ErbError> {
    if max <= 0 {
        return Err(raw_code_err("BAR的最大值不为正值"));
    }
    if length <= 0 {
        return Err(raw_code_err("BAR的长度不为正值"));
    }
    if length >= 100 {
        return Err(raw_code_err("BAR过长"));
    }
    // Kotlin `(value * length / max).toInt()`: i64 wrapping multiply, truncating
    // divide, then i32 truncation before clamping. Keep every step.
    let fill_raw = value.wrapping_mul(length).wrapping_div(max) as i32;
    let fill = if fill_raw < 0 {
        0usize
    } else if fill_raw as i64 > length {
        length as usize
    } else {
        fill_raw as usize
    };
    let len = length as usize;
    let mut out: Vec<u16> = Vec::with_capacity(len + 2);
    out.push(b'[' as u16);
    out.extend(std::iter::repeat(b'*' as u16).take(fill));
    out.extend(std::iter::repeat(b'.' as u16).take(len - fill));
    out.push(b']' as u16);
    Ok(ErbStr::from_units(&out))
}

/// spec: FunctionMethodCreator.cs:3808-3836 ColorFromNameMethod; Kotlin
/// PureMethods.kt:1532-1539 + ColorNames.kt. Unknown / system names return -1.
fn color_from_name(name: &ErbStr) -> Result<i64, ErbError> {
    let lower = lower_units(name.units());
    let transparent: Vec<u16> = "transparent".encode_utf16().collect();
    let transparent_upper: Vec<u16> = "TRANSPARENT".encode_utf16().collect();
    // Kotlin `String.equals(other, ignoreCase = true)` (ColorNames.kt:170)
    // compares upper or lower forms per UTF-16 unit; mirror both arms.
    if lower == transparent || upper_units(name.units()) == transparent_upper {
        return Err(raw_code_err("不能将透明(Transparent)指定为颜色"));
    }
    if lower.iter().any(|&u| u >= 0x80) {
        return Ok(-1);
    }
    let key: String = lower.iter().map(|&u| u as u8 as char).collect();
    let found = rusera_vm_fn::HTML_STRICT_COLOR_NAMES
        .binary_search_by(|(n, _)| (*n).cmp(key.as_str()))
        .ok()
        .map(|i| rusera_vm_fn::HTML_STRICT_COLOR_NAMES[i].1);
    Ok(found.map(|rgb| rgb as i64).unwrap_or(-1))
}

fn full_width_ascii(u: u16) -> u16 {
    if u == 0x20 {
        0x3000
    } else if (0x21..=0x7E).contains(&u) && u != 0x5C {
        u + 0xFEE0
    } else {
        u
    }
}

fn half_width_ascii(u: u16) -> u16 {
    if u == 0x3000 {
        0x20
    } else if (0xFF01..=0xFF5E).contains(&u) && u != 0xFF3C {
        u - 0xFEE0
    } else {
        u
    }
}

fn unit_string_unit(code: i64) -> Result<(Value, Option<super::PureWarning>), ErbError> {
    if !(0..=65535).contains(&code) {
        return Err(raw_code_err(&format!(
            "UNICODE函数: 第1个参数({code})在从0到65535的范围外"
        )));
    }
    let u = code as u16;
    // Kotlin `PureMethods.kt:1719-1734`：C0/C1 控制符返回空串并请求系统警告行。
    // 返回结构化 warning，由调用面经 `invoke_pure_with_warnings` 接收后渲染。
    if (code < 31 && code != 10 && code != 13) || (127..=159).contains(&code) {
        return Ok((
            Value::Str(ErbStr::empty()),
            Some(super::PureWarning::UnicodeControl { code: u as u16 }),
        ));
    }
    Ok((Value::Str(ErbStr::from_units(&[u])), None))
}

fn unicode_byte(s: &ErbStr) -> i64 {
    let units = s.units();
    if units.is_empty() {
        return 0;
    }
    let c0 = units[0] as u32;
    if (0xD800..=0xDBFF).contains(&c0) && units.len() >= 2 {
        let c1 = units[1] as u32;
        if (0xDC00..=0xDFFF).contains(&c1) {
            return (0x10000 + ((c0 - 0xD800) << 10) + (c1 - 0xDC00)) as i64;
        }
    }
    if (0xD800..=0xDFFF).contains(&c0) {
        0xFFFD
    } else {
        c0 as i64
    }
}

fn escape(s: &ErbStr) -> ErbStr {
    let mut out: Vec<u16> = Vec::with_capacity(s.units().len() + 8);
    for &u in s.units() {
        let c = u as u32;
        match c {
            0x5C | 0x2A | 0x2B | 0x3F | 0x7C | 0x7B | 0x5B | 0x28 | 0x29 | 0x5E | 0x24
            | 0x2E | 0x23 => {
                out.push(b'\\' as u16);
                out.push(u);
            }
            0x20 => {
                out.push(b'\\' as u16);
                out.push(b' ' as u16);
            }
            0x09 => out.extend("\\t".encode_utf16()),
            0x0A => out.extend("\\n".encode_utf16()),
            0x0D => out.extend("\\r".encode_utf16()),
            0x0C => out.extend("\\f".encode_utf16()),
            _ => out.push(u),
        }
    }
    ErbStr::from_units(&out)
}

fn find_units(hay: &[u16], needle: &[u16], start: usize) -> i64 {
    if needle.is_empty() {
        return start as i64;
    }
    if needle.len() > hay.len() || start > hay.len() - needle.len() {
        return -1;
    }
    hay[start..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| (p + start) as i64)
        .unwrap_or(-1)
}


// ---------------------------------------------------------------------------
// REPLACE（spec: FunctionMethodCreator.cs:5611-5690 ReplaceMethod；
// Kotlin PureMethods.kt:993-1163）
// ---------------------------------------------------------------------------

/// `.NET Regex.Replace` 的替换语言展开（Kotlin `dotNetExpand` 同形；spec :5687）。
/// `$$`→`$`、`$&`→整段匹配、`$``/`$'`→匹配前/后文、`$_`→整个输入、
/// `$+`→最后成功捕获组、`$N`/`${N}`/`${name}`→对应组（未知/未闭合整段原样）。
fn dotnet_replacement_expand(
    regex: &super::dotnet_regex::CompiledRegex,
    input: &str,
    caps: &super::dotnet_regex::CapturesView<'_, '_>,
    replacement: &str,
) -> String {
    fn group_value(caps: &super::dotnet_regex::CapturesView<'_, '_>, n: usize) -> String {
        caps.get(n).map(|m| m.as_str().to_string()).unwrap_or_default()
    }
    let whole = caps.get(0).map(|m| m.as_str()).unwrap_or("");
    let chars: Vec<char> = replacement.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c != '$' {
            out.push(c);
            i += 1;
            continue;
        }
        if i + 1 >= chars.len() {
            out.push('$');
            i += 1;
            continue;
        }
        let n = chars[i + 1];
        match n {
            '$' => {
                out.push('$');
                i += 2;
            }
            '&' => {
                out.push_str(whole);
                i += 2;
            }
            '`' => {
                if let Some(m) = caps.get(0) {
                    out.push_str(&input[..m.start()]);
                }
                i += 2;
            }
            '\'' => {
                if let Some(m) = caps.get(0) {
                    out.push_str(&input[m.end()..]);
                }
                i += 2;
            }
            '_' => {
                out.push_str(input);
                i += 2;
            }
            '+' => {
                // .NET `$+`：取最后一个**编号捕获槽**的内容；该槽未参与匹配 → 空串
                // （不回退到前面已匹配的组）。完全无捕获组时才回退整段匹配。
                let last = if caps.len() > 1 {
                    caps.get(caps.len() - 1).map(|m| m.as_str()).unwrap_or("")
                } else {
                    whole
                };
                out.push_str(last);
                i += 2;
            }
            '{' => {
                let mut close = None;
                let mut k = i + 2;
                while k < chars.len() {
                    if chars[k] == '}' {
                        close = Some(k);
                        break;
                    }
                    k += 1;
                }
                match close {
                    None => {
                        out.extend(chars[i..].iter());
                        i = chars.len();
                    }
                    Some(ci) => {
                        let body: String = chars[i + 2..ci].iter().collect();
                        let mut handled: Option<String> = None;
                        if !body.is_empty() {
                            if let Ok(num) = body.parse::<usize>() {
                                if num < caps.len() {
                                    handled = Some(group_value(caps, num));
                                }
                            } else if regex.has_capture_name(&body) {
                                handled = Some(
                                    caps.name(&body).map(|m| m.as_str().to_string()).unwrap_or_default(),
                                );
                            }
                        }
                        if let Some(v) = handled {
                            out.push_str(&v);
                        } else {
                            out.extend(chars[i..=ci].iter());
                        }
                        i = ci + 1;
                    }
                }
            }
            '0'..='9' => {
                let mut j = i + 1;
                while j < chars.len() && chars[j].is_ascii_digit() {
                    j += 1;
                }
                let numtxt: String = chars[i + 1..j].iter().collect();
                if let Ok(num) = numtxt.parse::<usize>() {
                    if num < caps.len() {
                        out.push_str(&group_value(caps, num));
                        i = j;
                        continue;
                    }
                }
                out.extend(chars[i..j].iter());
                i = j;
            }
            _ => {
                out.push('$');
                i += 1;
            }
        }
    }
    out
}

/// 字面序数替换（非重叠；空 `from` 逐位插入，对齐 Kotlin `String.replace`）。
fn replace_literal_units(s: &[u16], from: &[u16], to: &[u16]) -> Vec<u16> {
    if from.is_empty() {
        let mut out = Vec::with_capacity(s.len() + to.len() * (s.len() + 1));
        out.extend_from_slice(to);
        for &u in s {
            out.push(u);
            out.extend_from_slice(to);
        }
        return out;
    }
    let mut out: Vec<u16> = Vec::with_capacity(s.len());
    let mut i = 0usize;
    while i < s.len() {
        if i + from.len() <= s.len() && &s[i..i + from.len()] == from {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(s[i]);
            i += 1;
        }
    }
    out
}

pub(super) fn invoke_with_warnings(
    code: &str,
    args: &[Option<Value>],
    warnings: &mut dyn FnMut(super::PureWarning),
) -> Result<Value, ErbError> {
    let name = code;
    match code {
        "STRLENSU" => {
            let s = req_str(args, 0, name)?;
            Ok(Value::Int(s.len_units() as i64))
        }
        "SUBSTRINGU" => {
            let s = req_str(args, 0, name)?;
            let units = s.units();
            let len_units = units.len() as i64;
            let mut start = opt_int(args, 1, 0)? as i32 as i64;
            let mut len = opt_int(args, 2, -1)? as i32 as i64;
            if start >= len_units || len == 0 {
                return Ok(Value::Str(ErbStr::empty()));
            }
            if len < 0 || len > len_units {
                len = len_units;
            }
            if start <= 0 {
                if len == len_units {
                    return Ok(Value::Str(s.clone()));
                }
                start = 0;
            }
            if start + len > len_units {
                len = len_units - start;
            }
            if start < 0 || len < 0 {
                return Ok(Value::Str(ErbStr::empty()));
            }
            let a = start as usize;
            let b = (start + len) as usize;
            Ok(Value::Str(ErbStr::from_units(&units[a..b])))
        }
        "STRFINDU" => {
            let s = req_str(args, 0, name)?;
            let search = req_str(args, 1, name)?;
            let start = opt_int(args, 2, 0)? as i32 as i64;
            let units = s.units();
            if start < 0 || start >= units.len() as i64 {
                return Ok(Value::Int(-1));
            }
            Ok(Value::Int(find_units(
                units,
                search.units(),
                start as usize,
            )))
        }
        "TOUPPER" => {
            let s = req_str(args, 0, name)?;
            Ok(Value::Str(if s.is_empty() {
                ErbStr::empty()
            } else {
                ErbStr::from_units(&upper_units(s.units()))
            }))
        }
        "TOLOWER" => {
            let s = req_str(args, 0, name)?;
            Ok(Value::Str(if s.is_empty() {
                ErbStr::empty()
            } else {
                ErbStr::from_units(&lower_units(s.units()))
            }))
        }
        "TOSTR" => {
            let v = req_int(args, 0, name)?;
            let fmt = match args.get(1).and_then(|v| v.as_ref()) {
                None => {
                    return Ok(Value::Str(ErbStr::from_units(
                        v.to_string().encode_utf16().collect::<Vec<_>>().as_slice(),
                    )))
                }
                Some(Value::Str(s)) => s,
                Some(_) => return Err(raw_code_err("函数参数类型错误：需要字符串")),
            };
            match format_dotnet(v, fmt.units(), &"TOSTR".encode_utf16().collect::<Vec<_>>()) {
                Ok(units) => Ok(Value::Str(ErbStr::from_units(&units))),
                Err(e) => Err(ErbError::Code {
                    kind: rusera_vm_types::CodeErrorKind::Other,
                    message: ErbStr::from_units(&e.message_units()),
                    line: 0,
                }),
            }
        }
        "UNICODE" => {
            let (value, warning) = unit_string_unit(req_int(args, 0, name)?)?;
            if let Some(warning) = warning {
                warnings(warning);
            }
            Ok(value)
        }
        "UNICODEBYTE" => {
            let s = req_str(args, 0, name)?;
            Ok(Value::Int(unicode_byte(s)))
        }
        "ESCAPE" => {
            let s = req_str(args, 0, name)?;
            Ok(Value::Str(escape(s)))
        }
        "ENCODETOUNI" => {
            let s = req_str(args, 0, name)?;
            if s.is_empty() {
                return Ok(Value::Int(-1));
            }
            let idx = opt_int(args, 1, 0)?;
            if idx < 0 {
                return Err(code_err(name, &format!("第 2 个参数 {idx} 为负数")));
            }
            if idx >= s.units().len() as i64 {
                return Err(code_err(
                    name,
                    &format!("第 2 个参数 {idx} 超出字符串 \"{s}\" 的长度"),
                ));
            }
            Ok(Value::Int(code_point_at(s.units(), idx as usize) as i64))
        }
        "CHARATU" => {
            let s = req_str(args, 0, name)?;
            let idx = req_int(args, 1, name)?;
            if idx < 0 || idx >= s.units().len() as i64 {
                Ok(Value::Str(ErbStr::empty()))
            } else {
                Ok(Value::Str(ErbStr::from_units(&[s.units()[idx as usize]])))
            }
        }
        // spec: FunctionMethodCreator.cs:5260-5274 StrlenMethod; Kotlin
        // PureMethods.kt:1553 (langCodecOf(c).strlen). Default CP932 code page.
        "STRLENS" => {
            let s = req_str(args, 0, name)?;
            Ok(Value::Int(codec::strlen(s.units())))
        }
        // spec: FunctionMethodCreator.cs:5290-5327 SubstringMethod; Kotlin
        // PureMethods.kt:1557-1562.
        "SUBSTRING" => {
            let s = req_str(args, 0, name)?;
            let start = opt_int(args, 1, 0)? as i32;
            let len = opt_int(args, 2, -1)? as i32;
            Ok(Value::Str(ErbStr::from_units(&codec::sub_string(
                s.units(),
                start,
                len,
            ))))
        }
        // spec: FunctionMethodCreator.cs:5386-5431 StrfindMethod; Kotlin
        // PureMethods.kt:1584-1597.
        "STRFIND" => {
            let s = req_str(args, 0, name)?;
            let search = req_str(args, 1, name)?;
            let start = opt_int(args, 2, 0)? as i32;
            let units = s.units();
            let u_start = codec::uft_index(units, start);
            if u_start < 0 || u_start as usize >= units.len() {
                return Ok(Value::Int(-1));
            }
            let hit = find_units(units, search.units(), u_start as usize);
            let result = if hit <= 0 {
                hit
            } else {
                codec::strlen(&units[..hit as usize])
            };
            Ok(Value::Int(result))
        }
        // spec: FunctionMethodCreator.cs:5578-5593 StrConv; Kotlin
        // PureMethods.kt:832-868, 1694-1701. Default CP932 (only the code-page
        // independent ASCII rules apply; the 936 table branch is not ported).
        "TOFULL" => {
            let s = req_str(args, 0, name)?;
            let out: Vec<u16> = s.units().iter().map(|&u| full_width_ascii(u)).collect();
            Ok(Value::Str(ErbStr::from_units(&out)))
        }
        "TOHALF" => {
            let s = req_str(args, 0, name)?;
            let out: Vec<u16> = s.units().iter().map(|&u| half_width_ascii(u)).collect();
            Ok(Value::Str(ErbStr::from_units(&out)))
        }
        // spec: FunctionMethodCreator.cs:3747-3769 BarStringMethod; Kotlin
        // PureMethods.kt:1518-1528.
        "BARSTR" => {
            let value = req_int(args, 0, name)?;
            let max = req_int(args, 1, name)?;
            let length = req_int(args, 2, name)?;
            Ok(Value::Str(bar_str(value, max, length)?))
        }
        // spec: FunctionMethodCreator.cs:3808-3836 ColorFromNameMethod; Kotlin
        // PureMethods.kt:1532-1539.
        "COLOR_FROMNAME" => {
            let s = req_str(args, 0, name)?;
            Ok(Value::Int(color_from_name(s)?))
        }
        // HtmlManager.cs:714-742; Kotlin HtmlMethods.kt:1352-1382.
        // 唯一实现在 rusera-vm-fn::html_entities（UTF-16 code units，代理对/孤立代理原样保留）。
        "HTML_ESCAPE" => {
            let s = req_str(args, 0, name)?;
            Ok(Value::Str(ErbStr::from_units(&rusera_vm_fn::html_entities::html_escape(s.units()))))
        }
        "HTML_TOPLAINTEXT" => {
            let s = req_str(args, 0, name)?;
            let out = html_plain_text(s.units())?;
            Ok(Value::Str(ErbStr::from_units(&out)))
        }
        // 与 exec 同源的严格 HTML 量宽（StrictHtmlMeasure：parser + units，默认字号 18）；
        // flag=0 全角字数 / flag≠0 像素宽（Kotlin HtmlMethods.kt:102-113）。
        "HTML_STRINGLEN" => {
            let s = req_str(args, 0, name)?;
            let flag = opt_int(args, 1, 0)?;
            let measure = rusera_vm_fn::StrictHtmlMeasure::default();
            Ok(Value::Int(rusera_vm_fn::html_string_length(s.units(), flag, &measure)))
        }
        // MONEYSTR 已迁到 stateful Config 域（W20-L5 P1-2）：需经 ConfigPort 读
        // MoneyLabel/MoneyFirst（C# FunctionMethodCreator.cs:3873-3921）。
        // spec: FunctionMethodCreator.cs:5611-5690 ReplaceMethod; Kotlin
        // PureMethods.kt:993-1163. 缺省 mode=0 走 .NET 正则 + 替换语言；
        // mode=2 字面序数替换；mode=1（第 3 参为字符串 1 维数组引用）在
        // 值路径无法表达引用身份，按 Kotlin 的 badReplaceArray 文案报错。
        "REPLACE" => {
            let s = req_str(args, 0, name)?;
            let from = req_str(args, 1, name)?;
            let to = req_str(args, 2, name)?;
            let mode = opt_int(args, 3, 0)? as i32;
            if mode == 1 {
                return Err(raw_code_err("REPLACE函数: 第3个参数不是字符串型1维数组变量"));
            }
            if mode == 2 {
                return Ok(Value::Str(ErbStr::from_units(&replace_literal_units(
                    s.units(),
                    from.units(),
                    to.units(),
                ))));
            }
            let pat = regex_arg_text(name, 2, from)?;
            let rep = regex_arg_text(name, 3, to)?;
            let re = compile_regex(name, &pat)?;
            let input = regex_arg_text(name, 1, s)?;
            let out = re
                .replace_all_with(&input, |caps| dotnet_replacement_expand(&re, &input, caps, &rep))
                .map_err(|detail| raw_code_err(format!("{name}函数: 第2参数正则表达式执行失败: {detail}")))?;
            let units: Vec<u16> = out.encode_utf16().collect();
            Ok(Value::Str(ErbStr::from_units(&units)))
        }
        // spec: FunctionMethodCreator.cs:5433-5460 StrCountMethod; Kotlin
        // PureMethods.kt:1607-1622. 非重叠正则匹配计数；Rust `regex` 默认 Unicode
        // 字符类，对齐 .NET 预定义类（Kotlin 的 `(?U)` 仅补 JDK ASCII 缺口）。
        "STRCOUNT" => {
            let s = req_str(args, 0, name)?;
            let pattern = req_str(args, 1, name)?;
            let pat = regex_arg_text(name, 2, pattern)?;
            let re = compile_regex(name, &pat)?;
            let input = regex_arg_text(name, 1, s)?;
            let count = re
                .count_matches(&input)
                .map_err(|detail| raw_code_err(format!("{name}函数: 第2参数正则表达式执行失败: {detail}")))?;
            Ok(Value::Int(count as i64))
        }
        // spec: builtin-functions.yaml:2428-2434 (SQL_ESCAPE); fork
        // Creator.Method.cs:2639-2651 SqlEscapeMethod calls
        // SqlManager.cs:605-609 Escape: null/empty unchanged, `'` -> `''`.
        // Kotlin SqlMethods.kt:359: `argText(a, 0, "SQL_ESCAPE").replace("'", "''")`.
        "SQL_ESCAPE" => {
            let s = req_str(args, 0, name)?;
            let units = s.units();
            let mut out: Vec<u16> = Vec::with_capacity(units.len());
            for &u in units {
                if u == b'\'' as u16 {
                    out.push(u);
                }
                out.push(u);
            }
            Ok(Value::Str(ErbStr::from_units(&out)))
        }
        _ => unreachable!("strings::contains and invoke must agree"),
    }
}
