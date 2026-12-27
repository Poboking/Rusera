//! B-2 `PRINT` 格式族渲染原语定向单测：`{}`（Curly）、`%%`（Percent）、`\@cond?真:假\@`（YenAt）。
//!
//! 锚：
//! - C# `reference/emuera-cs/.../StrForm.cs:45-60`（Curly）、`:62-84`（Percent）、`:86-96`（YenAt）。
//! - 4.981 fork Curly 浮点支：`StrForm.cs:231-248`（Kotlin `FormStringTerm.kt:107-111` 注释引 `:236-237`）。
//! - Kotlin `core-vm/src/jvmMain/kotlin/com/rusera/port/core/expr/FormStringTerm.kt`：
//!   Curly `:107-119`、Percent `:126-134`、YenAt `:136-138`、空假支 `:181-183`、类型闸 `:235-244`。
//! - `LangCodec.strlen` `:405-413`（无代理元整串 lenient 编码 / 含代理元逐码元累加），
//!   `langCodecOf` `:569-572`（缺省 `LangCodec.DEFAULT` = JAPANESE / CP932）。
#![forbid(unsafe_code)]

use rusera_vm_types::{ErbError, ErbReal, ErbStr, ExecErrorKind, Value};
use rusera_vm_exec::{
    render_conv, render_conv_i64, render_conv_i64_with_strlen, render_yen_at, yen_at_selects_false,
};

fn u16s(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn s_value(s: &str) -> Value {
    Value::Str(ErbStr::from_str(s))
}

fn r(value: &Value, width: Option<i64>, left: bool) -> Vec<u16> {
    let mut out = Vec::new();
    render_conv_i64(value, width, left, &mut out).expect("render_conv_i64 不应失败");
    out
}

fn r_err(value: &Value, width: Option<i64>, left: bool) -> ErbError {
    let mut out = Vec::new();
    render_conv_i64(value, width, left, &mut out).expect_err("期望语义错误")
}

// ── Curly `{}`（C# StrForm.cs:45-60；Kotlin FormStringTerm.kt:107-119） ──

#[test]
fn curly_int_no_width_is_decimal() {
    assert_eq!(r(&Value::Int(0), None, false), u16s("0"));
    assert_eq!(r(&Value::Int(123), None, false), u16s("123"));
    assert_eq!(r(&Value::Int(-42), None, true), u16s("-42"));
    assert_eq!(r(&Value::Int(i64::MIN), None, false), u16s("-9223372036854775808"));
    assert_eq!(r(&Value::Int(i64::MAX), None, true), u16s("9223372036854775807"));
}

#[test]
fn curly_real_uses_dotnet_default_tostring() {
    // 4.981 fork StrForm.cs:236-237：`{float}` → `GetFloatValue().ToString()`；
    // Kotlin KT:108-109 走 DotNetDoubleFormat.format。
    assert_eq!(r(&Value::Real(ErbReal(1.0)), None, false), u16s("1"));
    assert_eq!(r(&Value::Real(ErbReal(1e-5)), None, false), u16s("1E-05"));
    assert_eq!(r(&Value::Real(ErbReal(-0.0)), None, false), u16s("-0"));
    assert_eq!(r(&Value::Real(ErbReal(f64::INFINITY)), None, false), u16s("Infinity"));
    assert_eq!(r(&Value::Real(ErbReal(f64::NEG_INFINITY)), None, false), u16s("-Infinity"));
    assert_eq!(r(&Value::Real(ErbReal(f64::NAN)), None, false), u16s("NaN"));
    // 宽度按 UTF-16 码元计数（"1E-05" 5 元）：
    assert_eq!(r(&Value::Real(ErbReal(1e-5)), Some(7), false), u16s("  1E-05"));
    assert_eq!(r(&Value::Real(ErbReal(1e-5)), Some(7), true), u16s("1E-05  "));
}

#[test]
fn curly_default_is_right_align_pad_start() {
    // C# StrForm.cs:58 `PadLeft(width, ' ')`；Kotlin KT:118 `padStart`。
    assert_eq!(r(&Value::Int(42), Some(5), false), u16s("   42"));
    assert_eq!(r(&Value::Int(-42), Some(5), false), u16s("  -42"));
    assert_eq!(r(&Value::Int(42), Some(1), false), u16s("42"));
    assert_eq!(r(&Value::Int(42), Some(0), false), u16s("42"));
}

#[test]
fn curly_left_is_pad_end() {
    // C# StrForm.cs:56 `PadRight(width, ' ')`；Kotlin KT:118 `padEnd`。
    assert_eq!(r(&Value::Int(42), Some(5), true), u16s("42   "));
    assert_eq!(r(&Value::Int(42), Some(0), true), u16s("42"));
    assert_eq!(r(&Value::Int(12345), Some(3), true), u16s("12345"));
}

#[test]
fn curly_width_counts_utf16_units_not_bytes() {
    // Curly 文本恒为 BMP ASCII，这里钉宽度按 UTF-16 码元计数：
    // "-1234567890123456789" = '-' + 19 位 = 20 元，width 22 → 前补 2 空格。
    assert_eq!(
        r(&Value::Int(-1234567890123456789), Some(22), false),
        u16s("  -1234567890123456789")
    );
    assert_eq!(
        r(&Value::Int(-1234567890123456789), Some(22), true),
        u16s("-1234567890123456789  ")
    );
}

#[test]
fn curly_negative_width_is_semantic_error() {
    // Kotlin KT:113-117：`(int) 截断` 后 `< 0` → ExprEvalException("宽度($width)不能为负数")。
    match r_err(&Value::Int(42), Some(-1), false) {
        ErbError::Exec { kind, message, line } => {
            assert_eq!(kind, ExecErrorKind::InvalidOperand);
            assert_eq!(line, -1);
            assert_eq!(message.units(), u16s("宽度(-1)不能为负数").as_slice());
        }
        other => panic!("期望 Exec/InvalidOperand，实际 {other:?}"),
    }
    // LEFT 也先过负宽闸（KT:114 在 padEnd 之前）。
    match r_err(&Value::Int(42), Some(-7), true) {
        ErbError::Exec { kind, message, .. } => {
            assert_eq!(kind, ExecErrorKind::InvalidOperand);
            assert_eq!(message.units(), u16s("宽度(-7)不能为负数").as_slice());
        }
        other => panic!("期望 Exec/InvalidOperand，实际 {other:?}"),
    }
    // 出错不追加任何输出。
    let mut out = u16s(">");
    let e = render_conv_i64(&Value::Int(42), Some(-1), false, &mut out);
    assert!(e.is_err());
    assert_eq!(out, u16s(">"));
}

#[test]
fn curly_width_truncates_like_to_int() {
    // Kotlin KT:113 / C# StrForm.cs:56 `(int)` unchecked 截断：取低 32 位有符号。
    assert_eq!(r(&Value::Int(42), Some(1_i64 << 32), false), u16s("42")); // → 0
    assert_eq!(r(&Value::Int(42), Some((1_i64 << 32) + 5), false), u16s("   42")); // → 5
    assert_eq!(r(&Value::Int(42), Some(0x1_0000_0004), true), u16s("42  ")); // → 4
}

// ── Percent `%%`（C# StrForm.cs:62-84；Kotlin FormStringTerm.kt:126-134） ──

#[test]
fn percent_no_width_is_identity() {
    assert_eq!(r(&s_value("あいう"), None, false), u16s("あいう"));
    assert_eq!(r(&s_value("😀"), None, true), u16s("😀"));
    assert_eq!(r(&s_value(""), None, false), Vec::<u16>::new());
}

#[test]
fn percent_cp932_bytes_compensate_double_byte_chars() {
    // C# StrForm.cs:72-83：num = width - (strlenLang - String.Length)；
    // "あ" len=1，CP932 2 字节 ⇒ 补偿 1。
    assert_eq!(r(&s_value("あ"), Some(5), false), u16s("   あ")); // num=4 → 3 空格+あ
    assert_eq!(r(&s_value("あ"), Some(5), true), u16s("あ   "));
    assert_eq!(r(&s_value("あ"), Some(3), false), u16s(" あ")); // num=2 → 1 空格+あ
    assert_eq!(r(&s_value("あ"), Some(3), true), u16s("あ "));
    // "あA" len=2，CP932 2+1=3 字节 ⇒ 补偿 1；width 6 → num=5 → 3 空格+2 元。
    assert_eq!(r(&s_value("あA"), Some(6), false), u16s("   あA"));
    assert_eq!(r(&s_value("あA"), Some(6), true), u16s("あA   "));
    // 全角 3 字 len=3，CP932 6 字节 ⇒ 补偿 3；width 8 → num=5 → 2 空格+3 元。
    assert_eq!(r(&s_value("あいう"), Some(8), false), u16s("  あいう"));
}

#[test]
fn percent_ascii_no_compensation() {
    // 全 ASCII <0x80 快路径：strlen == length（KT:406）。
    assert_eq!(r(&s_value("abc"), Some(5), false), u16s("  abc"));
    assert_eq!(r(&s_value("abc"), Some(5), true), u16s("abc  "));
    assert_eq!(r(&s_value("abc"), Some(0), false), u16s("abc"));
    assert_eq!(r(&s_value("abc"), Some(3), false), u16s("abc"));
}

#[test]
fn percent_width_too_small_returns_original() {
    // C# StrForm.cs:74-77：`num < strValue.Length` 原样；注意 num 已扣字节补偿。
    assert_eq!(r(&s_value("あ"), Some(1), false), u16s("あ")); // num=0 < 1
    assert_eq!(r(&s_value("あ"), Some(2), false), u16s("あ")); // num=1 不 < 1 → PadLeft(1)=原样
    assert_eq!(r(&s_value("あいう"), Some(4), false), u16s("あいう")); // num=1 < 3
    assert_eq!(r(&s_value("あいう"), Some(5), false), u16s("あいう")); // num=2 < 3
    assert_eq!(r(&s_value("😀"), Some(1), true), u16s("😀"));
}

#[test]
fn percent_negative_width_is_silently_original() {
    // Kotlin KT:126-134 无负宽闸（与 Curly 相对；C# 仅 PadLeft/PadRight 会抛，但 num<len 先返回）。
    assert_eq!(r(&s_value("abc"), Some(-3), false), u16s("abc"));
    assert_eq!(r(&s_value("あ"), Some(-1), true), u16s("あ"));
    // 负宽不产错（对照 curly_negative_width_is_semantic_error）。
    let mut out = Vec::new();
    assert!(render_conv_i64(&s_value("あ"), Some(-1), false, &mut out).is_ok());
    assert_eq!(out, u16s("あ"));
}

#[test]
fn percent_surrogate_pair_counts_two_units_one_byte_each() {
    // Kotlin KT:396-411：串含代理元时逐 UTF-16 码元累加 charWidth，各半不可映射 ⇒ 各 1 字节；
    // "😀" len=2，strlen=2（整串编码则 strLen=1，会多补 1 格——本用例钉住代理元口径）。
    assert_eq!(r(&s_value("😀"), Some(5), false), u16s("   😀")); // num=5 → 3 空格+2 元
    assert_eq!(r(&s_value("😀"), Some(5), true), u16s("😀   "));
    assert_eq!(r(&s_value("😀"), Some(2), false), u16s("😀")); // num=2 → 原样
    // 混合含代理元：全程逐码元。"A😀" len=3：A=1、代理两半=1+1 ⇒ strlen=3，width 6 → num=6。
    assert_eq!(r(&s_value("A😀"), Some(6), false), u16s("   A😀"));
    // 孤立高代理元 "A\u{D83D"：逐码元 1+1=2，width 4 → num=4。
    let lone = [0x0041u16, 0xD83D];
    let mut out = Vec::new();
    render_conv_i64(
        &Value::Str(ErbStr::from_units(&lone)),
        Some(4),
        false,
        &mut out,
    )
    .unwrap();
    assert_eq!(out, [0x0020, 0x0020, 0x0041, 0xD83D]);
}

#[test]
fn percent_unit_padding_vs_cp932_compensation() {
    // 单字节 BMP 但非 ASCII "é"(U+00E9)：CP932 不可映射 ⇒ lenient 1 字节，无补偿。
    assert_eq!(r(&s_value("é"), Some(3), false), u16s("  é"));
    // "éあ": len=2，strlen=1+2=3 ⇒ 补偿 1；width 6 → num=5 → 3 空格+2 元。
    assert_eq!(r(&s_value("éあ"), Some(6), false), u16s("   éあ"));
    // 半角片假名 "ｱ"(U+FF71)：CP932 1 字节 ⇒ 无补偿。
    assert_eq!(r(&s_value("ｱｱ"), Some(4), false), u16s("  ｱｱ"));
}

#[test]
fn percent_with_injected_strlen_matches_other_codepages() {
    // 预留接入口径：GBK(936) 下 "あ" 不可映射 ⇒ 1 字节（同 ASCII 宽度），width 3 → num=3 → 2 空格+あ。
    // 证明可注入 strlen 能改变折算，而默认（CP932）给 1 空格+あ。
    fn gbk_like(_units: &[u16]) -> usize {
        1
    }
    let mut out = Vec::new();
    render_conv_i64_with_strlen(&s_value("あ"), Some(3), false, &mut out, gbk_like).unwrap();
    assert_eq!(out, u16s("  あ"));
    assert_eq!(r(&s_value("あ"), Some(3), false), u16s(" あ"));
    // CP932 给 2 字节 ⇒ width 3 → num=2 → 1 空格+あ；注入 2 字节的口径与之同形：
    fn two_byte(_units: &[u16]) -> usize {
        2
    }
    let mut out2 = Vec::new();
    render_conv_i64_with_strlen(&s_value("あ"), Some(3), false, &mut out2, two_byte).unwrap();
    assert_eq!(out2, u16s(" あ"));
    // width 4：num=4-(2-1)=3 → 2 空格+あ。
    let mut out3 = Vec::new();
    render_conv_i64_with_strlen(&s_value("あ"), Some(4), false, &mut out3, two_byte).unwrap();
    assert_eq!(out3, u16s("  あ"));
}

// ── `render_conv(&Value, Option<u32>, left)` 入口（w2-core 默认口径） ──

#[test]
fn render_conv_u32_entry_matches_i64_for_nonnegative() {
    let mut out = Vec::new();
    render_conv(&Value::Int(42), Some(5), false, &mut out).unwrap();
    assert_eq!(out, u16s("   42"));
    let mut out = Vec::new();
    render_conv(&Value::Int(42), Some(5), true, &mut out).unwrap();
    assert_eq!(out, u16s("42   "));
    let mut out = Vec::new();
    render_conv(&Value::Int(42), None, false, &mut out).unwrap();
    assert_eq!(out, u16s("42"));
    let mut out = Vec::new();
    render_conv(&s_value("あ"), Some(5), false, &mut out).unwrap();
    assert_eq!(out, u16s("   あ"));
    let mut out = Vec::new();
    render_conv(&s_value("あ"), None, true, &mut out).unwrap();
    assert_eq!(out, u16s("あ"));
    // u32 超 i32::MAX 的宽度经 toInt 截断为负 → Curly 报错、Percent 原样（与 i64 入口同规则）。
    // 0xFFFF_FFFF → -1
    let mut out = Vec::new();
    match render_conv(&Value::Int(42), Some(u32::MAX), false, &mut out) {
        Err(ErbError::Exec { kind, message, .. }) => {
            assert_eq!(kind, ExecErrorKind::InvalidOperand);
            assert_eq!(message.units(), u16s("宽度(-1)不能为负数").as_slice());
        }
        other => panic!("期望 Exec/InvalidOperand，实际 {other:?}"),
    }
    let mut out = Vec::new();
    render_conv(&s_value("abc"), Some(u32::MAX), false, &mut out).unwrap();
    assert_eq!(out, u16s("abc"));
    // 再证 u32 入口正常宽度仍走同一实现：
    let mut out = Vec::new();
    render_conv(&Value::Real(ErbReal(1.0)), Some(3), true, &mut out).unwrap();
    assert_eq!(out, u16s("1  "));
}

// ── YenAt `\@cond?真:假\@`（C# StrForm.cs:86-96；Kotlin FormStringTerm.kt:136-138） ──

#[test]
fn yen_at_cond_zero_takes_false_branch() {
    let mut out = Vec::new();
    render_yen_at(0, &u16s("真"), &u16s("假"), &mut out);
    assert_eq!(out, u16s("假"));
}

#[test]
fn yen_at_any_nonzero_takes_truthy_branch() {
    // C# `== 0L` 判假；非零一律取真支（含负数、i64::MIN/MAX）。
    for cond in [1, 2, -1, -5, i64::MIN, i64::MAX] {
        let mut out = Vec::new();
        render_yen_at(cond, &u16s("T"), &u16s("F"), &mut out);
        assert_eq!(out, u16s("T"), "cond={cond}");
    }
}

#[test]
fn yen_at_empty_branches_append_nothing() {
    // 空真支：cond!=0 时无输出；空假支（缺省 `:` 分支，KT:181-183）cond==0 时无输出。
    let mut out = u16s(">");
    render_yen_at(1, &[], &u16s("F"), &mut out);
    assert_eq!(out, u16s(">"));
    let mut out = u16s(">");
    render_yen_at(0, &u16s("T"), &[], &mut out);
    assert_eq!(out, u16s(">"));
    // 两个分支都带内容时只追加选中支，且追加而非覆盖既有输出。
    let mut out = u16s(">");
    render_yen_at(-2, &u16s("真支"), &u16s("假支"), &mut out);
    assert_eq!(out, u16s(">真支"));
}

#[test]
fn yen_at_select_helper_matches_cond_zero_rule() {
    assert!(yen_at_selects_false(0));
    assert!(!yen_at_selects_false(1));
    assert!(!yen_at_selects_false(-1));
    assert!(!yen_at_selects_false(i64::MIN));
}
