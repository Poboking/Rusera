//! sql 域内建：逐名参数入口 + 端口方法分派；无宿主 SQL 驱动时按 Kotlin 锚给出未装配口径。
//!
//! 参数个数由 `invoke_stateful` 统一按活注册表 `check_arity` 校验；逐名调用对应
//! `SqlPort` 方法（端口默认方法 Unsupported，宿主实现后即可接管）。宿主未注入
//! `SqlPort` 时不等同于「缺端口」：Kotlin `SqlMethods.kt` 的 `sqlSession` 在宿主未接线
//! `sqlDriver` 时统一抛 `CodeEE`「函数 <name>：宿主未接线 SQLite 驱动（SQL_CONNECT 不可用）」，
//! 并且参数求值顺序（`argText`/`argLong` 与 `readerCell` 先取 session）是脚本可见语义，
//! 因此本文件按函数逐名重放该顺序后再给出同一文案。
use crate::stateful::{raw_code_err, StatefulContext};
use rusera_vm_types::{ErbError, Value};

pub(crate) fn invoke(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    if let Some(p) = ctx.hosts.sql() {
        return match name {
            "SQL_CONNECT" => p.sql_connect(args),
            "SQL_CONNECTION_OPEN" => p.sql_connection_open(args),
            "SQL_DISCONNECT" => p.sql_disconnect(args),
            "SQL_EXECUTE_NONQUERY" => p.sql_execute_nonquery(args),
            "SQL_EXECUTE_READER" => p.sql_execute_reader(args),
            "SQL_EXECUTE_SCALAR_FLOAT" => p.sql_execute_scalar_float(args),
            "SQL_EXECUTE_SCALAR_LONG" => p.sql_execute_scalar_long(args),
            "SQL_EXECUTE_SCALAR_STRING" => p.sql_execute_scalar_string(args),
            "SQL_EXPORT_DT_XML" => p.sql_export_dt_xml(args),
            "SQL_EXPORT_MAP_XML" => p.sql_export_map_xml(args),
            "SQL_IMPORT_DT_XML" => p.sql_import_dt_xml(args),
            "SQL_IMPORT_MAP_XML" => p.sql_import_map_xml(args),
            "SQL_IMPORT_XML_CUSTOM" => p.sql_import_xml_custom(args),
            "SQL_P_EXECUTE_NONQUERY" => p.sql_p_execute_nonquery(args),
            "SQL_P_EXECUTE_READER" => p.sql_p_execute_reader(args),
            "SQL_P_EXECUTE_SCALAR_FLOAT" => p.sql_p_execute_scalar_float(args),
            "SQL_P_EXECUTE_SCALAR_LONG" => p.sql_p_execute_scalar_long(args),
            "SQL_P_EXECUTE_SCALAR_STRING" => p.sql_p_execute_scalar_string(args),
            "SQL_READER_CLOSE" => p.sql_reader_close(args),
            "SQL_READER_GET_FLOAT" => p.sql_reader_get_float(args),
            "SQL_READER_GET_LONG" => p.sql_reader_get_long(args),
            "SQL_READER_GET_STRING" => p.sql_reader_get_string(args),
            "SQL_READER_ISNULL" => p.sql_reader_isnull(args),
            "SQL_READER_READ" => p.sql_reader_read(args),
            other => Err(ErbError::Internal {
                at: "rusera-vm-builtins::stateful::sql::invoke",
                detail: format!("unexpected builtin {other}"),
            }),
        };
    }
    no_driver(name, args)
}

/// `SqlMethods.kt:373-380` `sqlSession` 的未接线分支。
fn driver_missing(name: &str) -> ErbError {
    raw_code_err(format!(
        "函数 {name}：宿主未接线 SQLite 驱动（SQL_CONNECT 不可用）"
    ))
}

/// `SqlMethods.kt:545-553` `argText`：缺参（含显式空槽）与浮点 `.NET G` 文本。
fn arg_text(args: &[Option<Value>], i: usize, name: &str) -> Result<String, ErbError> {
    let v = args.get(i).and_then(|v| v.as_ref()).ok_or_else(|| {
        raw_code_err(format!("函数 {name} 缺少第 {} 个参数", i + 1))
    })?;
    Ok(match v {
        Value::Int(x) => x.to_string(),
        Value::Str(s) => s.to_string(),
        Value::Real(x) => format_dotnet_g(x.0),
    })
}

/// `SqlMethods.kt:556-562` `argLong`：缺参同 `argText`；仅 `IntV` 合法。
fn arg_long(args: &[Option<Value>], i: usize, name: &str) -> Result<i64, ErbError> {
    let v = args.get(i).and_then(|v| v.as_ref()).ok_or_else(|| {
        raw_code_err(format!("函数 {name} 缺少第 {} 个参数", i + 1))
    })?;
    match v {
        Value::Int(x) => Ok(*x),
        _ => Err(raw_code_err(format!(
            "函数 {name} 的第 {} 个参数必须是数值",
            i + 1
        ))),
    }
}

fn require_texts(args: &[Option<Value>], count: usize, name: &str) -> Result<(), ErbError> {
    for i in 0..count {
        arg_text(args, i, name)?;
    }
    Ok(())
}

/// 无 `SqlPort` 时的逐名参数求值顺序 + 未接线驱动错误。
///
/// 顺序严格按 `SqlMethods.kt` 实参求值：
/// - `SQL_EXECUTE_SCALAR_FLOAT`/`SQL_P_EXECUTE_SCALAR_FLOAT` 先取第 2 个实参（SQL）再取第 1 个；
/// - `SQL_READER_GET_*`/`SQL_READER_ISNULL` 的 `readerCell` 先 `sqlSession` 后 `argLong`，
///   因此未接线时永远先报驱动错误；
/// - `SQL_READER_READ`/`SQL_READER_CLOSE` 先 `argLong(0)` 后 `sqlSession`；
/// - 其余先按顺序校验文本实参，再进入各自的 `execute*`/`openReader`/`import*`。
fn no_driver(name: &str, args: &[Option<Value>]) -> Result<Value, ErbError> {
    match name {
        "SQL_CONNECTION_OPEN" => {
            let db = arg_text(args, 0, name)?;
            if is_unsafe_database_name(&db) {
                return Err(raw_code_err(format!(
                    "SQL_CONNECTION_OPEN: 无效或不安全的数据库名称 '{db}'。名称不能包含路径字符或非法字符。"
                )));
            }
        }
        "SQL_CONNECT" => {
            require_texts(args, 1, name)?;
            if args.len() > 1 {
                arg_text(args, 1, name)?;
            }
        }
        "SQL_DISCONNECT" => require_texts(args, 1, name)?,
        "SQL_EXECUTE_NONQUERY"
        | "SQL_EXECUTE_SCALAR_STRING"
        | "SQL_EXECUTE_SCALAR_LONG"
        | "SQL_EXECUTE_READER"
        | "SQL_P_EXECUTE_NONQUERY"
        | "SQL_P_EXECUTE_SCALAR_STRING"
        | "SQL_P_EXECUTE_SCALAR_LONG"
        | "SQL_P_EXECUTE_READER" => require_texts(args, 2, name)?,
        "SQL_EXECUTE_SCALAR_FLOAT" | "SQL_P_EXECUTE_SCALAR_FLOAT" => {
            arg_text(args, 1, name)?;
            arg_text(args, 0, name)?;
        }
        "SQL_IMPORT_MAP_XML" | "SQL_EXPORT_MAP_XML" => require_texts(args, 3, name)?,
        "SQL_IMPORT_DT_XML" | "SQL_EXPORT_DT_XML" => require_texts(args, 4, name)?,
        "SQL_IMPORT_XML_CUSTOM" => require_texts(args, 5, name)?,
        "SQL_READER_READ" | "SQL_READER_CLOSE" => {
            arg_long(args, 0, name)?;
        }
        "SQL_READER_GET_FLOAT"
        | "SQL_READER_GET_LONG"
        | "SQL_READER_GET_STRING"
        | "SQL_READER_ISNULL" => {}
        other => {
            return Err(ErbError::Internal {
                at: "rusera-vm-builtins::stateful::sql::no_driver",
                detail: format!("unexpected builtin {other}"),
            });
        }
    }
    Err(driver_missing(name))
}

/// `SqlMethods.kt:379-380` `isUnsafeDatabaseName` + `INVALID_DATABASE_NAME_CHARS`。
fn is_unsafe_database_name(name: &str) -> bool {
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

/// `.NET` G 格式唯一实现已下沉到 `rusera-vm-sql::format_dotnet_g`（builtins 已依赖 sql）。
/// 本薄转发保留本模块参数求值与探针的私有名字。
fn format_dotnet_g(value: f64) -> String {
    rusera_vm_sql::format_dotnet_g(value)
}

#[cfg(test)]
mod probe_tests {
    use super::*;

    #[test]
    fn dotnet_g_layout_probe() {
        assert_eq!(format_dotnet_g(1.5), "1.5");
        assert_eq!(format_dotnet_g(1234.0), "1234");
        assert_eq!(format_dotnet_g(0.0001), "0.0001");
        assert_eq!(format_dotnet_g(0.00001), "1E-05");
        assert_eq!(format_dotnet_g(1e16), "10000000000000000");
        assert_eq!(format_dotnet_g(1e17), "1E+17");
        assert_eq!(format_dotnet_g(1e15), "1000000000000000");
        assert_eq!(format_dotnet_g(1e20), "1E+20");
        assert_eq!(format_dotnet_g(-0.0), "-0");
        assert_eq!(format_dotnet_g(f64::NAN), "NaN");
        assert_eq!(format_dotnet_g(f64::INFINITY), "Infinity");
        assert_eq!(format_dotnet_g(f64::NEG_INFINITY), "-Infinity");
    }

    #[test]
    fn unsafe_database_name_probe() {
        for bad in ["", "  ", "a..b", "a=b", "a/b", "a\\b", "a:b", "a*b", "a?", "a\"b", "a<b", "a>b", "a|b", "a\u{1}b"] {
            assert!(is_unsafe_database_name(bad), "{bad:?}");
        }
        for good in ["TR_DB", "-db_1", "名前"] {
            assert!(!is_unsafe_database_name(good), "{good:?}");
        }
    }
}
