//! 参数取用/数值折算：逐字对齐 Kotlin `SqlMethods.kt:545-553`（argText）、`:554-558`（argLong）、
//! `:478-499`（sqlParams/doubleToLong）与 `SqlMethods.kt:163-238` 的 `.NET G` 文本格式。
use rusera_vm_types::{CodeErrorKind, ErbError, ErbStr, Value};

/// CodeEE 形状的错误（`CodeErrorKind::Other` + `line: 0`），与 `rusera-vm-builtins::stateful::raw_code_err` 同形。
pub(crate) fn code_err(message: String) -> ErbError {
    ErbError::Code {
        kind: CodeErrorKind::Other,
        message: ErbStr::from_str(&message),
        line: 0,
    }
}

/// `SqlMethods.kt:545-552`：缺参（含显式空槽）或类型不合法时的文案逐字对齐。
pub(crate) fn arg_text(args: &[Option<Value>], i: usize, fname: &str) -> Result<String, ErbError> {
    let v = args.get(i).and_then(|v| v.as_ref()).ok_or_else(|| {
        code_err(format!("函数 {fname} 缺少第 {} 个参数", i + 1))
    })?;
    Ok(match v {
        Value::Int(x) => x.to_string(),
        Value::Str(s) => s.to_string(),
        Value::Real(x) => format_dotnet_g(x.0),
    })
}

/// `SqlMethods.kt:554-558`：仅 `IntV` 合法，其余（含 Real/Str/缺失）报同一文案。
pub(crate) fn arg_long(args: &[Option<Value>], i: usize, fname: &str) -> Result<i64, ErbError> {
    let v = args.get(i).and_then(|v| v.as_ref()).ok_or_else(|| {
        code_err(format!("函数 {fname} 缺少第 {} 个参数", i + 1))
    })?;
    match v {
        Value::Int(x) => Ok(*x),
        _ => Err(code_err(format!(
            "函数 {fname} 的第 {} 个参数必须是数值",
            i + 1
        ))),
    }
}

/// `SqlMethods.kt:478-486` `sqlParams`：Int/Str/Real 一律按文本绑定，null 槽绑 NULL。
pub(crate) fn sql_params(args: &[Option<Value>], start: usize) -> Vec<SqlBind> {
    if args.len() <= start {
        return Vec::new();
    }
    args[start..]
        .iter()
        .map(|v| match v {
            Some(Value::Int(x)) => SqlBind::Text(x.to_string()),
            Some(Value::Str(s)) => SqlBind::Text(s.to_string()),
            Some(Value::Real(x)) => SqlBind::Text(format_dotnet_g(x.0)),
            None => SqlBind::Null,
        })
        .collect()
}

/// 绑定值：`SqlBind`（Kotlin `SqlDriver.kt`）的 Rust 侧最小子集；SQL_P_* 只产出 Text/Null。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SqlBind {
    Text(String),
    Null,
}

/// `SQL_CONNECTION_OPEN` 的库名校验（`SqlMethods.kt:387-393` + 常量 `INVALID_DATABASE_NAME_CHARS`）。
pub(crate) fn is_unsafe_database_name(name: &str) -> bool {
    name.trim().is_empty()
        || name.contains("..")
        || name.contains('=')
        || name.chars().any(|c| {
            c < ' '
                || matches!(
                    c,
                    '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
                )
        })
}

/// 浮点→整数的 SQL 标量/Reader 转换，**权威口径 = C# `Convert.ToInt64(double)`（banker's 五成双）**。
///
/// 证据链（r16 定论，消除旧 TODO(verify)）：
/// - C# 蛇版 4.981 `SqlManager.cs:265` `ExecuteScalar<long>` 走 `Convert.ToInt64(result)`
///   （`ExecuteScalarLong` 见 `:275-276`）；.NET `Convert.ToInt64(Double)` 对中点取最近偶数
///   （`MidpointRounding.ToEven`，微软文档：4.5→4、5.5→6，
///   https://learn.microsoft.com/en-us/dotnet/api/system.convert.toint64?view=net-10.0 ）。
/// - `specs/builtin-functions.yaml:2409` 明文 `SQL_EXECUTE_SCALAR_LONG` 语义 = Convert.ToInt64。
/// - Kotlin `SqlMethods.kt:495-499` KDoc 本意也是 banker's（「四舍六入五成双」），但可执行代码
///   误写 `round(value).toLong()`（`kotlin.math.round` = ties 向正无穷，2.5→3）；Rust 以 specs+C#
///   为准改 `f64::round_ties_even`，不沿用 Kotlin 代码偏差（Kotlin 侧修正需 lead 接线，见交付）。
///
/// 两个调用点：`scalar_long_common`（标量，对应 ExecuteScalarLong）与 `m_reader_get_long`
/// （Reader 列；C# `ReaderGetLong` `SqlManager.cs:167-172` 直接 `GetInt64` 不做浮点舍入，Rust 对
/// 动态 VFloat 宽容转换，沿用同一核）。
///
/// 特殊值：C# Convert 对 NaN/±Inf 以及舍入后越过 Int64 范围的值抛 `OverflowException`。
/// 转换核显式返回错误，由 SQL 标量/Reader 调用点统一映射为 CodeEE；禁止 Rust `as` 的饱和值
/// 冒充转换成功。
pub(crate) fn double_to_long(value: f64) -> Result<i64, &'static str> {
    if !value.is_finite() {
        return Err("浮点数不是有限值，无法转换为 Int64");
    }
    let rounded = value.round_ties_even();
    // 2^63 在 f64 中可精确表示；上界必须严格小于它，下界 -2^63 本身可表示。
    const TWO_POW_63: f64 = 9_223_372_036_854_775_808.0;
    if !(-TWO_POW_63..TWO_POW_63).contains(&rounded) {
        return Err("浮点数超出 Int64 范围");
    }
    Ok(rounded as i64)
}

/// Kotlin `String.toDoubleOrNull()`（JVM `Double.parseDouble`）：去首尾空白，接受十进制/科学计数、
/// Java 尾缀 `d/D/f/F`、`NaN`/`Infinity` 与十六进制浮点（`0x1.8p+1`）。解析失败返回 None。
/// 实现见 [`crate::java_float::parse_java_double`]（SQL 域 Java 浮点字符串核，输出/输入同文件内聚）。
pub(crate) fn to_double_or_null(text: &str) -> Option<f64> {
    crate::java_float::parse_java_double(text)
}

/// `.NET` 无参 `double.ToString()`（Invariant "G"）的短最小回环布局——两 crate 共用的
/// 唯一实现（`rusera-vm-builtins::stateful::sql` 通过本 crate 公共导出调用）。
///
/// 锚：`DotNetDoubleFormat.kt:21-25,64-68` 与 `SqlMethods.kt:545-553`；实测 oracle
/// `rusera-vm-exec/tests/oracle/double_fmt_vectors.tsv`（.NET 9.0.2）钉住分界：
/// `exponent < -4 || exponent >= 17` 用科学计数，`1e15`/`1e16` 保持定点，`1e17` 起 `E+17`。
pub fn format_dotnet_g(value: f64) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() {
            "-Infinity".into()
        } else {
            "Infinity".into()
        };
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    let negative = value.is_sign_negative();
    let abs = value.abs();
    let sci = format!("{:e}", abs);
    let (mant, exp) = sci.split_once('e').expect("Rust LowerExp has exponent");
    let exp: i32 = exp.parse().expect("Rust exponent is int");
    let digits: String = mant.chars().filter(|&c| c != '.').collect();
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };

    let mut out = String::new();
    if negative {
        out.push('-');
    }
    // .NET 默认 G（无精度说明）最短回环：指数在 -4..=16 定点，否则科学计数。
    // 1e15/1e16 为定点，1e17 起为 1E+17（oracle double_fmt_vectors.tsv pow1e15/pow1e16）。
    if (-4..=16).contains(&exp) {
        if exp >= 0 {
            let int_len = (exp + 1) as usize;
            if digits.len() <= int_len {
                out.push_str(digits);
                for _ in 0..(int_len - digits.len()) {
                    out.push('0');
                }
            } else {
                out.push_str(&digits[..int_len]);
                out.push('.');
                out.push_str(&digits[int_len..]);
            }
        } else {
            out.push_str("0.");
            for _ in 0..(-exp - 1) {
                out.push('0');
            }
            out.push_str(digits);
        }
    } else {
        out.push(digits.as_bytes()[0] as char);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('E');
        if exp >= 0 {
            out.push('+');
        } else {
            out.push('-');
        }
        let abs_exp = exp.unsigned_abs();
        if abs_exp < 10 {
            out.push('0');
        }
        out.push_str(&abs_exp.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_to_long_matches_csharp_convert_to_int64_bankers_rounding() {
        // C# Convert.ToInt64(double) = MidpointRounding.ToEven（SqlManager.cs:265；MS 文档 4.5→4/5.5→6）。
        // 中点取最近偶数：2.5→2、-2.5→-2、3.5→4、-3.5→-4、1.5→2、-1.5→-2、0.5→0、-0.5→0。
        assert_eq!(double_to_long(2.5), Ok(2));
        assert_eq!(double_to_long(-2.5), Ok(-2));
        assert_eq!(double_to_long(3.5), Ok(4));
        assert_eq!(double_to_long(-3.5), Ok(-4));
        assert_eq!(double_to_long(1.5), Ok(2));
        assert_eq!(double_to_long(-1.5), Ok(-2));
        assert_eq!(double_to_long(4.5), Ok(4));
        assert_eq!(double_to_long(5.5), Ok(6));
        // 非中点正常四舍五入。
        assert_eq!(double_to_long(2.4), Ok(2));
        assert_eq!(double_to_long(-2.4), Ok(-2));
        assert_eq!(double_to_long(0.0), Ok(0));
        assert_eq!(double_to_long(-0.0), Ok(0));
        // 边界：±2^63 的下端可表示，上端不可表示。
        assert_eq!(double_to_long(-9_223_372_036_854_775_808.0), Ok(i64::MIN));
        assert_eq!(double_to_long(9_223_372_036_854_774_784.0), Ok(9_223_372_036_854_774_784));
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 2f64.powi(63), -2f64.powi(63) - 2048.0] {
            assert!(double_to_long(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn dotnet_g_switches_to_scientific_at_exponent_seventeen() {
        assert_eq!(format_dotnet_g(1e14), "100000000000000");
        assert_eq!(format_dotnet_g(1e15), "1000000000000000");
        assert_eq!(format_dotnet_g(1e16), "10000000000000000");
        assert_eq!(format_dotnet_g(1e17), "1E+17");
        assert_eq!(format_dotnet_g(1e-4), "0.0001");
        assert_eq!(format_dotnet_g(1e-5), "1E-05");
    }

    #[test]
    fn dotnet_g_matches_net9_invariant_oracle_full_table() {
        // 与 .NET 9.0.2 实测 oracle（double_fmt_vectors.tsv）逐行对拍 Invariant 输出。
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../rusera-vm-exec/tests/oracle/double_fmt_vectors.tsv"
        );
        let text = std::fs::read_to_string(path).expect("read double_fmt oracle");
        let mut checked = 0usize;
        for (line_no, line) in text.lines().enumerate() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() < 4 || cols[2] != "inv" {
                continue;
            }
            let bits = u64::from_str_radix(cols[1], 16)
                .unwrap_or_else(|_| panic!("line {}: bad bits {}", line_no + 1, cols[1]));
            let units: Vec<u16> = cols[3]
                .as_bytes()
                .chunks(4)
                .map(|chunk| {
                    // oracle 每单元写成小端字节序（`3100` = UTF-16 0x0031）。
                    u16::from_str_radix(std::str::from_utf8(chunk).unwrap(), 16)
                        .unwrap()
                        .swap_bytes()
                })
                .collect();
            let expected = String::from_utf16(&units).unwrap();
            assert_eq!(
                format_dotnet_g(f64::from_bits(bits)),
                expected,
                "oracle line {} ({})",
                line_no + 1,
                cols[0]
            );
            checked += 1;
        }
        assert!(checked > 2_000, "oracle rows checked={checked}");
    }

    #[test]
    fn to_double_or_null_accepts_java_forms_including_hex() {
        assert_eq!(to_double_or_null("1.5"), Some(1.5));
        assert_eq!(to_double_or_null("  -2.5 "), Some(-2.5));
        assert_eq!(to_double_or_null("1e3"), Some(1000.0));
        assert_eq!(to_double_or_null("1.0d"), Some(1.0));
        assert_eq!(to_double_or_null("2.0f"), Some(2.0));
        assert_eq!(to_double_or_null("0x1.8p+1"), Some(3.0));
        assert_eq!(to_double_or_null("0x1p-2"), Some(0.25));
        assert_eq!(to_double_or_null("0x.8p1"), Some(1.0));
        assert!(to_double_or_null("NaN").unwrap().is_nan());
        assert_eq!(to_double_or_null("Infinity"), Some(f64::INFINITY));
        assert_eq!(to_double_or_null("-Infinity"), Some(f64::NEG_INFINITY));
        assert_eq!(to_double_or_null(""), None);
        assert_eq!(to_double_or_null("abc"), None);
        assert_eq!(to_double_or_null("0x1.p"), None);
    }
}
