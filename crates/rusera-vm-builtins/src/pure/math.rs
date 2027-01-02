//! Arithmetic, bit and grouping builtins (Kotlin `PureMethods.kt` math block).

use super::{as_real, code_err, req_int};
use rusera_vm_types::{ErbError, ErbReal, Value};

const I64_BOUND: f64 = 9_223_372_036_854_776_000.0f64;

/// Java/Kotlin `Double.toString` notation, needed because Kotlin error texts
/// interpolate the raw double (for example `9.223372036854776E18`). Delegates
/// to the single pure-Rust JDK17 `FloatingDecimal` port in rusera-vm-patch.
fn java_double(d: f64) -> String {
    rusera_vm_patch::to_java_format(d)
}

pub(super) fn hot_getbit(args: &[Option<Value>]) -> Result<Value, ErbError> {
    let v = req_int(args, 0, "GETBIT")?;
    let bit = req_int(args, 1, "GETBIT")?;
    if !(0..=63).contains(&bit) {
        return Err(code_err("GETBIT", &format!("第 2 个参数 {bit} 越界（0-63）")));
    }
    Ok(Value::Int((v >> bit as u32) & 1))
}

pub(super) fn contains(name: &str) -> bool {
    matches!(
        name,
        "MIN"
            | "MAX"
            | "ABS"
            | "POWER"
            | "ROUND"
            | "SIN"
            | "COS"
            | "TAN"
            | "ASIN"
            | "ACOS"
            | "ATAN"
            | "FLOOR"
            | "CEIL"
            | "SQRT"
            | "CBRT"
            | "LOG"
            | "LOG10"
            | "EXPONENT"
            | "SIGN"
            | "UNCHECKED_ADD"
            | "UNCHECKED_MUL"
            | "GETPLATFORM"
            | "LIMIT"
            | "GETBIT"
            | "GROUPMATCH"
            | "NOSAMES"
            | "ALLSAMES"
            | "INRANGE"
            | "COLOR_FROMRGB"
    )
}

fn same_as_first_int(name: &str, args: &[Option<Value>], i: usize) -> Result<i64, ErbError> {
    match args.get(i).and_then(|v| v.as_ref()) {
        Some(Value::Int(x)) => Ok(*x),
        _ => Err(super::raw_code_err(&format!(
            "{name}函数: 第{}个参数不是整数",
            i + 1
        ))),
    }
}

fn same_as_first_str<'a>(
    name: &str,
    args: &'a [Option<Value>],
    i: usize,
) -> Result<&'a rusera_vm_types::ErbStr, ErbError> {
    match args.get(i).and_then(|v| v.as_ref()) {
        Some(Value::Str(s)) => Ok(s),
        _ => Err(super::raw_code_err(&format!(
            "{name}函数: 第{}个参数不是字符串",
            i + 1
        ))),
    }
}

fn checked_int_result(name: &str, d: f64) -> Result<Value, ErbError> {
    if d >= I64_BOUND || d <= -I64_BOUND {
        return Err(code_err(
            name,
            &format!("结果 {} 超出 Int64 范围", java_double(d)),
        ));
    }
    Ok(Value::Int(d as i64))
}

fn math_extension(
    name: &str,
    args: &[Option<Value>],
    check_nan_inf: bool,
    unit_domain: bool,
    f: fn(f64) -> f64,
) -> Result<Value, ErbError> {
    let a = super::required(args, 0, name)?;
    let d = as_real(a)?;
    if unit_domain && (d < -1.0 || d > 1.0) {
        return Err(code_err(
            name,
            &format!("第 1 个参数({})在从-1到1的范围外", java_double(d)),
        ));
    }
    let out = f(d);
    if check_nan_inf {
        if out.is_nan() {
            return Err(code_err(name, "结果为 NaN"));
        }
        if out.is_infinite() {
            return Err(code_err(name, "结果为无穷大"));
        }
    }
    if matches!(a, Value::Real(_)) {
        Ok(Value::Real(ErbReal(out)))
    } else {
        checked_int_result(name, out)
    }
}

pub(super) fn invoke(
    code: &str,
    args: &[Option<Value>],
) -> Result<Value, ErbError> {
    let name = code;
    match code {
        "MIN" => {
            let mut acc = req_int(args, 0, name)?;
            for i in 1..args.len() {
                acc = acc.min(same_as_first_int(name, args, i)?);
            }
            Ok(Value::Int(acc))
        }
        "MAX" => {
            let mut acc = req_int(args, 0, name)?;
            for i in 1..args.len() {
                acc = acc.max(same_as_first_int(name, args, i)?);
            }
            Ok(Value::Int(acc))
        }
        "ABS" => {
            let v = req_int(args, 0, name)?;
            if v == i64::MIN {
                return Err(code_err(name, "不能对 -9223372036854775808 应用 ABS"));
            }
            Ok(Value::Int(v.abs()))
        }
        "POWER" => {
            let a = super::required(args, 0, name)?;
            let b = super::required(args, 1, name)?;
            let d = as_real(a)?.powf(as_real(b)?);
            if d.is_nan() {
                return Err(code_err(name, "结果为 NaN"));
            }
            if d.is_infinite() {
                return Err(code_err(name, "结果为无穷大"));
            }
            if matches!(a, Value::Real(_)) || matches!(b, Value::Real(_)) {
                Ok(Value::Real(ErbReal(d)))
            } else {
                checked_int_result(name, d)
            }
        }
        "ROUND" => {
            let a = super::required(args, 0, name)?;
            let d = as_real(a)?;
            let rounded = if d.is_nan() || d.is_infinite() {
                d
            } else if d >= 0.0 {
                (d + 0.5).floor()
            } else {
                (d - 0.5).ceil()
            };
            if matches!(a, Value::Real(_)) {
                Ok(Value::Real(ErbReal(rounded)))
            } else {
                checked_int_result(name, rounded)
            }
        }
        "SIN" => math_extension(name, args, true, false, f64::sin),
        "COS" => math_extension(name, args, true, false, f64::cos),
        "TAN" => math_extension(name, args, true, false, f64::tan),
        "ASIN" => math_extension(name, args, true, true, f64::asin),
        "ACOS" => math_extension(name, args, true, true, f64::acos),
        "ATAN" => math_extension(name, args, true, false, f64::atan),
        "FLOOR" => math_extension(name, args, false, false, f64::floor),
        "CEIL" => math_extension(name, args, false, false, f64::ceil),
        "SQRT" => {
            let v = req_int(args, 0, name)?;
            if v < 0 {
                return Err(code_err(name, &format!("第 1 个参数 {v} 为负数")));
            }
            Ok(Value::Int((v as f64).sqrt() as i64))
        }
        "CBRT" => {
            let v = req_int(args, 0, name)?;
            if v < 0 {
                return Err(code_err(name, &format!("第 1 个参数 {v} 为负数")));
            }
            Ok(Value::Int((v as f64).powf(1.0 / 3.0) as i64))
        }
        "LOG" => {
            let v = req_int(args, 0, name)?;
            if v <= 0 {
                return Err(code_err(name, &format!("第 1 个参数 {v} 不大于 0")));
            }
            Ok(Value::Int((v as f64).ln() as i64))
        }
        "LOG10" => {
            let v = req_int(args, 0, name)?;
            if v <= 0 {
                return Err(code_err(name, &format!("第 1 个参数 {v} 不大于 0")));
            }
            Ok(Value::Int((v as f64).log10() as i64))
        }
        "EXPONENT" => {
            let v = req_int(args, 0, name)?;
            let d = (v as f64).exp();
            if d.is_nan() {
                return Err(code_err(name, "结果为 NaN"));
            }
            if d.is_infinite() {
                return Err(code_err(name, "结果为无穷大"));
            }
            checked_int_result(name, d)
        }
        "SIGN" => {
            let v = req_int(args, 0, name)?;
            Ok(Value::Int(if v > 0 {
                1
            } else if v < 0 {
                -1
            } else {
                0
            }))
        }
        "UNCHECKED_ADD" => {
            let a = req_int(args, 0, name)?;
            let b = req_int(args, 1, name)?;
            Ok(Value::Int(a.wrapping_add(b)))
        }
        "UNCHECKED_MUL" => {
            let a = req_int(args, 0, name)?;
            let b = req_int(args, 1, name)?;
            Ok(Value::Int(a.wrapping_mul(b)))
        }
        "GETPLATFORM" => Ok(Value::Int(1)),
        "LIMIT" => {
            let v = req_int(args, 0, name)?;
            let lo = req_int(args, 1, name)?;
            let hi = req_int(args, 2, name)?;
            Ok(Value::Int(if v < lo {
                lo
            } else if v > hi {
                hi
            } else {
                v
            }))
        }
        "GETBIT" => {
            let v = req_int(args, 0, name)?;
            let bit = req_int(args, 1, name)?;
            if !(0..=63).contains(&bit) {
                return Err(code_err(name, &format!("第 2 个参数 {bit} 越界（0-63）")));
            }
            let r = (v >> bit as u32) & 1;
            Ok(Value::Int(r))
        }
        "GROUPMATCH" => {
            let first = args[0].as_ref().expect("arity checked");
            let mut count = 0i64;
            match first {
                Value::Int(target) => {
                    for i in 1..args.len() {
                        if same_as_first_int(name, args, i)? == *target {
                            count += 1;
                        }
                    }
                }
                _ => {
                    let target = same_as_first_str(name, args, 0)?;
                    for i in 1..args.len() {
                        if same_as_first_str(name, args, i)? == target {
                            count += 1;
                        }
                    }
                }
            }
            Ok(Value::Int(count))
        }
        "NOSAMES" => {
            let first = args[0].as_ref().expect("arity checked");
            match first {
                Value::Int(_) => {
                    let mut vs = Vec::with_capacity(args.len());
                    for i in 0..args.len() {
                        let v = same_as_first_int(name, args, i)?;
                        if vs.contains(&v) {
                            return Ok(Value::Int(0));
                        }
                        vs.push(v);
                    }
                }
                _ => {
                    let mut vs = Vec::with_capacity(args.len());
                    for i in 0..args.len() {
                        let v = same_as_first_str(name, args, i)?;
                        if vs.contains(&v) {
                            return Ok(Value::Int(0));
                        }
                        vs.push(v);
                    }
                }
            }
            // 上面任一项重复已提前返回 0；走到此处所有项互异，恒为 1。
            Ok(Value::Int(1))
        }
        // spec: FunctionMethodCreator.cs:4606-4652 AllsamesMethod; Kotlin
        // PureMethods.kt:1293-1302 (value path) with the same type checks as
        // GROUPMATCH/NOSAMES (`VariadicSameAsFirst`).
        "ALLSAMES" => {
            let first = args[0].as_ref().expect("arity checked");
            let same = match first {
                Value::Int(v) => {
                    let target = *v;
                    let mut all = true;
                    for i in 1..args.len() {
                        if same_as_first_int(name, args, i)? != target {
                            all = false;
                            break;
                        }
                    }
                    all
                }
                _ => {
                    let target = same_as_first_str(name, args, 0)?;
                    let mut all = true;
                    for i in 1..args.len() {
                        if same_as_first_str(name, args, i)? != target {
                            all = false;
                            break;
                        }
                    }
                    all
                }
            };
            Ok(Value::Int(if same { 1 } else { 0 }))
        }
        "INRANGE" => {
            let v = req_int(args, 0, name)?;
            let lo = req_int(args, 1, name)?;
            let hi = req_int(args, 2, name)?;
            Ok(Value::Int(if lo <= v && v <= hi { 1 } else { 0 }))
        }
        "COLOR_FROMRGB" => {
            let r = req_int(args, 0, name)?;
            let g = req_int(args, 1, name)?;
            let b = req_int(args, 2, name)?;
            for (i, v) in [r, g, b].into_iter().enumerate() {
                if !(0..=255).contains(&v) {
                    return Err(code_err(
                        name,
                        &format!("第 {} 个参数 {v} 越界（0-255）", i + 1),
                    ));
                }
            }
            Ok(Value::Int((r << 16) | (g << 8) | b))
        }
        _ => unreachable!("math::contains and invoke must agree"),
    }
}

#[cfg(test)]
mod java_double_tests {
    use super::java_double;

    #[test]
    fn error_text_uses_jdk17_not_rust_display_shortest_form() {
        let min = f64::from_bits(1);
        assert_eq!(java_double(min), "4.9E-324");
        assert_eq!(format!("{min:e}"), "5e-324");
        assert_eq!(java_double(1e23), "9.999999999999999E22");
        assert_eq!(java_double(-1e23), "-9.999999999999999E22");
        assert_eq!(java_double(f64::NAN), "NaN");
        assert_eq!(java_double(f64::INFINITY), "Infinity");
        assert_eq!(java_double(f64::NEG_INFINITY), "-Infinity");
        assert_eq!(java_double(0.0), "0.0");
        assert_eq!(java_double(-0.0), "-0.0");
        assert_eq!(java_double(f64::MAX), "1.7976931348623157E308");
    }
}
