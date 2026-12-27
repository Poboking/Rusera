//! Shared argument extraction/error helpers for pure and stateful builtins.
//!
//! Both dispatch families observe the same `Option<Value>` slots and CodeEE text;
//! keeping one implementation prevents the two paths drifting apart.

use rusera_vm_types::{CodeErrorKind, ErbError, ErbStr, Value};

/// `CodeEE` 口径：`kind=Other`, `line=0`。
pub(crate) fn raw_code_err(message: impl AsRef<str>) -> ErbError {
    ErbError::Code {
        kind: CodeErrorKind::Other,
        message: ErbStr::from_str(message.as_ref()),
        line: 0,
    }
}

/// 必填槽：`args[i] == Some(v)`。
pub(crate) fn required<'a>(
    args: &'a [Option<Value>],
    i: usize,
    fn_name: &str,
) -> Result<&'a Value, ErbError> {
    args.get(i)
        .and_then(|v| v.as_ref())
        .ok_or_else(|| raw_code_err(format!("{fn_name}函数: 第{}个参数不能省略", i + 1)))
}

/// 整数取值：`Int` 直取，其余报类型错误。
pub(crate) fn as_int(v: &Value) -> Result<i64, ErbError> {
    match v {
        Value::Int(x) => Ok(*x),
        _ => Err(raw_code_err("函数参数类型错误：需要数值")),
    }
}

/// 字符串取值：仅接受 `Str`。
pub(crate) fn as_str(v: &Value) -> Result<&ErbStr, ErbError> {
    match v {
        Value::Str(s) => Ok(s),
        _ => Err(raw_code_err("函数参数类型错误：需要字符串")),
    }
}

pub(crate) fn req_int(args: &[Option<Value>], i: usize, fn_name: &str) -> Result<i64, ErbError> {
    as_int(required(args, i, fn_name)?)
}

pub(crate) fn req_str<'a>(
    args: &'a [Option<Value>],
    i: usize,
    fn_name: &str,
) -> Result<&'a ErbStr, ErbError> {
    as_str(required(args, i, fn_name)?)
}

/// 可省略整数槽，缺席或 `None` 取 `default`。
pub(crate) fn opt_int(
    args: &[Option<Value>],
    i: usize,
    default: i64,
) -> Result<i64, ErbError> {
    match args.get(i).and_then(|v| v.as_ref()) {
        None => Ok(default),
        Some(v) => as_int(v),
    }
}

/// 可省略整数槽，缺席或 `None` 返回 `None`。
pub(crate) fn opt_int_present(
    args: &[Option<Value>],
    i: usize,
) -> Result<Option<i64>, ErbError> {
    match args.get(i).and_then(|v| v.as_ref()) {
        None => Ok(None),
        Some(v) => as_int(v).map(Some),
    }
}

/// 可省略字符串槽，缺席或 `None` 返回 `None`。
pub(crate) fn opt_str<'a>(
    args: &'a [Option<Value>],
    i: usize,
) -> Result<Option<&'a ErbStr>, ErbError> {
    match args.get(i).and_then(|v| v.as_ref()) {
        None => Ok(None),
        Some(v) => as_str(v).map(Some),
    }
}
