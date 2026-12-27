//! `PRINTFORM` 格式族展开原语：`{expr[,width[,LEFT|RIGHT]]}`、`%expr,width[,LEFT|RIGHT]%`、
//! `\@cond?真:假\@` 三种内嵌转换 → UTF-16 追加。
//!
//! 语义锚（只读参照）：
//! - C# `reference/emuera-cs/MinorShift.Emuera.Runtime.Script.Data/StrForm.cs:45-60`（Curly）、
//!   `:62-84`（Percent）、`:86-96`（YenAt）。4.981 fork 的 `{}` 浮点支在 `:231-248`
//!   （Kotlin `FormStringTerm.kt:108-109` 引 `:236-237`：`GetFloatValue().ToString()`）。
//! - Kotlin `core-vm/src/jvmMain/kotlin/com/rusera/port/core/expr/FormStringTerm.kt`：
//!   Curly `:107-119`、Percent `:126-134`、YenAt `:136-138`、缺省假支 `:181-183`（缺 `:` → `""`）、
//!   解析期类型闸 `:235-244`（`{}` 只放 INT/FLOAT，`%%` 只放 STR，所以「值类型 = 转换族」成立）。
//! - 宽度折算 `LangManager.GetStrlenLang`（C# `StrForm.cs:72-73`）= 界面语言码页字节数，
//!   不是显示宽度：Kotlin `LangCodec.strlen` `:405-413`（全 ASCII 快路径 → 无代理元整串 lenient
//!   编码长度 → 含代理元逐 UTF-16 码元累加 `charWidth`，代理两半各记 1 字节）；
//!   `langCodecOf` `:569-572`（`BuiltinContext.aux` 槽 `lang.codec`，缺席回落
//!   `LangCodec.DEFAULT` = JAPANESE / CP932 `:384-391`）。
//! - 负宽：Kotlin `FormStringTerm.kt:113-117` 对 Curly 抛
//!   `ExprEvalException("宽度($width)不能为负数")`（宽度已先经 `toInt()` 截断），Percent 无此闸。
//!   Kotlin 侧 `ExprEvalException` 经 `Eval.kt:40-56` 归入 CodeEE；本 crate 表达式求值错误统一走
//!   `ErbError::Exec { kind: ExecErrorKind::InvalidOperand, .. }`（`expr.rs` 全量同形）。
//! - 宽度截断：Kotlin `toInt()` / C# `(int)` unchecked = Rust `as i32`。
//!
//! 与 w2-core 的接线边界：
//! - [`render_conv`] 只收 `Option<u32>`，表达不了负宽；真语义入口是 [`render_conv_i64`]
//!   （收求值后的 i64 宽度，再做 `i32` 截断与负宽判定）。`render_conv` 委托后者。
//! - Percent 的码页字节数默认按 `LangCodec.DEFAULT`（CP932）算；真实游戏配置
//!   `useLanguage=CHINESE_HANS`（`emuera.config:56`，`LangCodec.fromConfig` → CP936）需要宿主
//!   口径，text crate 只有 CP932 表：请经 [`render_conv_i64_with_strlen`] 注入，或先补 GBK 表再由
//!   组长接线。
#![forbid(unsafe_code)]

use rusera_vm_text::cp932::encode_replace;
use rusera_vm_types::{ErbError, ErbStr, ExecErrorKind, Value};

use crate::real_format::format_real_units;

/// 宽度折算函数：UTF-16 单元串 → 界面语言码页的字节数（Kotlin `LangCodec.strlen` :405-413）。
pub type StrlenFn = fn(&[u16]) -> usize;

/// 在分配填充空格前调用；`usize` 为即将追加的 UTF-16 单元数。
/// 调用方用它先向 `KernelExec` 的 Strings 预算预留（失败即 poison），避免先分配后计费。
pub type ReserveFn<'a> = &'a mut dyn FnMut(usize) -> Result<(), ErbError>;

/// `{}` / `%%` 转换的展开（w2-core 默认入口口径：宽度取非负 `u32`）。
///
/// 与 [`render_conv_i64`] 的唯一差别：`u32` 超过 `i32::MAX` 时经 `as i32` 会变负（等价 Kotlin
/// `toInt()` 截断），Curly 报负宽错、Percent 静默原样；正常范围两入口逐字节一致。
/// 值类型 → 转换族：`Int`/`Real` = Curly（`{}`），`Str` = Percent（`%%`）。这依赖解析期类型闸
/// （Kotlin `:235-244`）：`{}` 只可能有 INT/FLOAT，`%%` 只可能有 STR。
pub fn render_conv(
    value: &Value,
    width: Option<u32>,
    left: bool,
    out: &mut Vec<u16>,
) -> Result<(), ErbError> {
    render_conv_i64_with_strlen(value, width.map(i64::from), left, out, strlen_cp932)
}

/// 真语义入口：宽度取运行时求值后的 `i64`（Kotlin `w.getIntValue(ctx).toInt()` 的输入），
/// 做 `as i32` 截断后按转换族判负宽。Percent 的码页字节数按缺省 CP932（`LangCodec.DEFAULT`）。
pub fn render_conv_i64(
    value: &Value,
    width: Option<i64>,
    left: bool,
    out: &mut Vec<u16>,
) -> Result<(), ErbError> {
    render_conv_i64_with_strlen(value, width, left, out, strlen_cp932)
}

/// 同 [`render_conv_i64`]，但 Percent 的码页字节数由调用方注入（宿主 `useLanguage` 口径：
/// 932 / 936 / 949 / 950）。Curly 不使用 `strlen`。
pub fn render_conv_i64_with_strlen(
    value: &Value,
    width: Option<i64>,
    left: bool,
    out: &mut Vec<u16>,
    strlen: StrlenFn,
) -> Result<(), ErbError> {
    render_conv_i64_budgeted(
        value, width, left, out, strlen, -1, &mut |_| Ok(()),
    )
}

/// 带预算预留与源码行号上下文的 FORMAT 转换入口（旧 API 等价于空 reserve、line=-1）。
/// `reserve(pad)` 在任何填充分配前调用；`line` 用于宽度/格式化/OOM 错误。
pub fn render_conv_i64_budgeted(
    value: &Value,
    width: Option<i64>,
    left: bool,
    out: &mut Vec<u16>,
    strlen: StrlenFn,
    line: i32,
    reserve: ReserveFn<'_>,
) -> Result<(), ErbError> {
    match value {
        Value::Int(i) => {
            // 整数转换逐项发生在 FORMAT 代理热路径：20 个 UTF-16 槽足够 i64 全部取值，
            // 不再为每个代理项分配临时 String + Vec<u16>。
            let mut buf = [0u16; 20];
            let text = format_i64_units(*i, &mut buf);
            render_curly(text, width, left, out, strlen, line, reserve, false)
        }
        Value::Real(r) => {
            // 直接写入 out，不再为每个 Real 代理项建局部 Vec；宽度填充用同缓冲原地挪位。
            let start = out.len();
            format_real_units(r.0, out).map_err(|_| ErbError::Exec {
                kind: ExecErrorKind::Internal,
                message: ErbStr::from_str("FORM 浮点字符串化被拒（空格式）"),
                line,
            })?;
            let Some(w) = width else { return Ok(()); };
            let w32 = w as i32;
            if w32 < 0 {
                return Err(ErbError::Exec {
                    kind: ExecErrorKind::InvalidOperand,
                    message: ErbStr::from_str(&format!("宽度({w32})不能为负数")),
                    line,
                });
            }
            let target = w32 as usize;
            let text_len = out.len() - start;
            if target <= text_len {
                return Ok(());
            }
            let pad = target - text_len;
            reserve(pad)?;
            if left {
                push_spaces(out, pad, line)
            } else {
                out.try_reserve(pad).map_err(|_| oom_error(line))?;
                let old_len = out.len();
                out.resize(old_len + pad, u16::from(b' '));
                // [text][spaces] --rotate_right(pad)--> [spaces][text]，零额外缓冲。
                out[start..].rotate_right(pad);
                Ok(())
            }
        }
        Value::Str(s) => render_curly(s.units(), width, left, out, strlen, line, reserve, true),
    }
}

fn format_i64_units(value: i64, buf: &mut [u16; 20]) -> &[u16] {
    let negative = value < 0;
    let mut n = value.unsigned_abs();
    let mut pos = buf.len();
    loop {
        pos -= 1;
        buf[pos] = u16::from(b'0') + (n % 10) as u16;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    if negative {
        pos -= 1;
        buf[pos] = u16::from(b'-');
    }
    &buf[pos..]
}

/// Curly：`text` = `Int64.ToString()` / `Double.ToString()`（Invariant 数字规则）。
/// C# `StrForm.cs:49-58`；Kotlin `FormStringTerm.kt:107-119`。
fn render_curly(
    text: &[u16],
    width: Option<i64>,
    left: bool,
    out: &mut Vec<u16>,
    strlen: StrlenFn,
    line: i32,
    reserve: ReserveFn<'_>,
    percent: bool,
) -> Result<(), ErbError> {
    let Some(w) = width else {
        return append_at(out, text, line);
    };
    let w32 = w as i32; // Kotlin `toInt()` / C# `(int)` unchecked 截断（KT:113）
    if !percent && w32 < 0 {
        // KT:114-117：先于 padStart/padEnd 的语义错误；消息用截断后的 Int。
        return Err(ErbError::Exec {
            kind: ExecErrorKind::InvalidOperand,
            message: ErbStr::from_str(&format!("宽度({w32})不能为负数")),
            line,
        });
    }
    let (target, len) = if percent {
        let len = text.len() as i32;
        let bytes = strlen(text) as i32;
        let num = w32.wrapping_sub(bytes.wrapping_sub(len));
        if num < len {
            return append_at(out, text, line);
        }
        (num as usize, text.len())
    } else {
        (w32 as usize, text.len())
    };
    if target <= len {
        return append_at(out, text, line); // C# padStart/padEnd 对 width ≤ len 原样
    }
    let pad = target - len;
    reserve(pad)?;
    if left {
        append_at(out, text, line)?; // C# StrForm.cs:56 PadRight；KT:118 padEnd
        push_spaces(out, pad, line)
    } else {
        push_spaces(out, pad, line)?; // C# StrForm.cs:58 PadLeft；KT:118 padStart
        append_at(out, text, line)
    }
}

/// `\@cond?真:假\@` 的选中支追加（C# `StrForm.cs:88-95`；Kotlin `FormStringTerm.kt:137-138`）。
///
/// 判据：`cond == 0` 取假支 `falsy`（缺 `:` 的假支 = 空串，KT:181-183），其余任何值（含负数、
/// `i64::MIN/MAX`）取真支 `truthy`。空切片即空支语义：不追加任何单元。
///
/// **求值时机**：C#/Kotlin 只求值选中支（`?:` 惰性）。本函数收的是已经取好的两段文本，
/// 调用方必须先按 [`yen_at_selects_false`] 选支求值，未选支不得求值（副作用：RAND/函数调用）。
pub fn render_yen_at(cond: i64, truthy: &[u16], falsy: &[u16], out: &mut Vec<u16>) {
    let picked = if yen_at_selects_false(cond) { falsy } else { truthy };
    out.reserve(picked.len());
    out.extend_from_slice(picked);
}

/// `\@cond?…:…\@` 的选支规则唯一出处：`cond == 0` ⇒ 取假支（C# `StrForm.cs:90` `== 0L`；
/// Kotlin `FormStringTerm.kt:138` `== 0L`）。求值器按此决定只求值哪一支。
pub fn yen_at_selects_false(cond: i64) -> bool {
    cond == 0
}

/// 追加 `src` 到 `out`，容量不足走可失败预留（语义错误的 OOM 路径不 panic）。
pub(crate) fn append(out: &mut Vec<u16>, src: &[u16]) -> Result<(), ErbError> {
    append_at(out, src, -1)
}

pub(crate) fn append_at(out: &mut Vec<u16>, src: &[u16], line: i32) -> Result<(), ErbError> {
    out.try_reserve(src.len()).map_err(|_| oom_error(line))?;
    out.extend_from_slice(src);
    Ok(())
}

/// 追加 `n` 个 U+0020（`PadLeft`/`PadRight` 的填充字符 ' '）。
fn push_spaces(out: &mut Vec<u16>, n: usize, line: i32) -> Result<(), ErbError> {
    out.try_reserve(n).map_err(|_| oom_error(line))?;
    let new_len = out.len().checked_add(n).ok_or_else(|| oom_error(line))?;
    out.resize(new_len, u16::from(b' '));
    Ok(())
}

fn oom_error(line: i32) -> ErbError {
    ErbError::Exec {
        kind: ExecErrorKind::OutOfMemory,
        message: ErbStr::from_str("PRINTFORM 填充宽度超出可用内存"),
        line,
    }
}

/// 缺省码页口径（`LangCodec.DEFAULT` = JAPANESE / CP932）的 `strlen`：
/// Kotlin `LangCodec.strlen` `:405-413` 三段式：
/// 1. 全 ASCII（每元 `< 0x80`）→ `units.len()`；
/// 2. 无任何代理元（`D800..=DFFF`）→ 整串 lenient 编码字节数（CP932 往复表 = text crate
///    `encode_replace`；不可映射码元记 1 个 `?` 字节，与 .NET `CodePagesEncodingProvider`
///    缺省替换回退一致）；
/// 3. 含代理元 → 逐码元累加：每个高位/低位代理单独成串编码均落替换字节 1 字节（.NET
///    `GetByteCount` 对合法代理对的两个码元各算一次回退，KT:396-401；不能走整串编码，JDK
///    整串编码会把合法代理对折成 1 个替换字节）。
///
/// CP932 往复表来自 `rusera-vm-text`；936/949/950 表缺（需组长接线）。
pub(crate) fn strlen_cp932(units: &[u16]) -> usize {
    if units.iter().all(|&u| u < 0x80) {
        return units.len();
    }
    let has_surrogate = units.iter().any(|&u| (0xD800..=0xDFFF).contains(&u));
    if !has_surrogate {
        return encode_replace(units).len();
    }
    units.iter().map(|&u| encode_replace(&[u]).len()).sum()
}
