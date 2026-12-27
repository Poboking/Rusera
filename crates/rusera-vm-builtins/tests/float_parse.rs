//! W25-L2 移植冒烟：TOFLOAT 字符串路径对齐 Kotlin `fn/FloatConversion.kt`
//! （`toFloatOfString` → `parseDoubleCurrentCulture`，ROOT 文化，FloatConversion.kt:44-197）。
//! 经活 pure dispatch `invoke_named("TOFLOAT")` 走真实注册面，不直接调内部函数。
#![forbid(unsafe_code)]

use rusera_vm_builtins::invoke_named;
use rusera_vm_types::{ErbStr, Value};

fn to_float(s: &str) -> f64 {
    match invoke_named("TOFLOAT", &[Some(Value::Str(ErbStr::from_str(s)))]) {
        Ok(Value::Real(r)) => r.0,
        Ok(other) => panic!("TOFLOAT 应返回 Real， got {other:?}"),
        Err(e) => panic!("TOFLOAT({s:?}) 不应报错：{e:?}"),
    }
}

#[test]
fn tofloat_root_scan_matches_kotlin_cases() {
    // 期望值逐条取自 FloatConversion.kt:17-28 实测口径与 pure_oracle 向量（ROOT：`.`/`,`/`-`/`NaN`/`∞`）。
    let ok: &[(&str, f64)] = &[
        ("1.5", 1.5),
        (" 1.5 ", 1.5),
        ("\t1.5\n", 1.5),
        ("-1.5", -1.5),
        ("+1.5", 1.5),
        ("1,000", 1000.0),    // ROOT 逗号是分组符，被忽略
        ("1,234.5", 1234.5),
        ("1,5.5", 15.5),      // ROOT：逗号分组 + 小数点，合法
        (".5", 0.5),          // 前导小数点允许（consumeDecimal 无 digits 守卫，FloatConversion.kt:107-113）
        ("5.", 5.0),          // 尾随小数点允许
        ("1e400", f64::INFINITY), // 溢出回 +∞（FloatConversion.kt:28）
        ("1e-400", 0.0),      // 下溢回 0
        ("nan", f64::NAN),    // NaN 符号大小写不敏感（:25）
        ("NAN", f64::NAN),
        ("NaN", f64::NAN),
        ("-nan", f64::NAN),   // 前导符号被丢弃，仍为 NaN
    ];
    for (input, want) in ok {
        let got = to_float(input);
        if want.is_nan() {
            assert!(got.is_nan(), "{input:?} 期望 NaN，实得 {got}");
        } else {
            assert_eq!(got, *want, "{input:?}");
        }
    }

    // 失败路径一律落 0.0（Kotlin `toFloatOfString` 的 `?: 0.0`，FloatConversion.kt:154）。
    for bad in [
        "1e",       // 指数缺数字（:24）
        "Infinity", // 文本无穷不接受，只认文化 ∞（:26-27）
        "1e5,5",    // 指数段含分组符（:24）
        "1.5.5",    // 重复小数点（:22）
        "1.5,5",    // 小数点后再出现分组符（:22）
        ",5",       // 分组符出现在第一个数字之前（:23）
        "1 000",    // ROOT 分组符是逗号，ASCII 空格不当分组（:133-137 仅空白分组符文化）
        "abc",
        "",
        "-",
    ] {
        assert_eq!(to_float(bad), 0.0, "{bad:?} 应解析失败落 0.0");
    }
}
