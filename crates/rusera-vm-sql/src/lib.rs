//! `rusera-vm-sql` —— 真实 SQLite 的 `SqlPort` 宿主实现（W9-SQL）。
//!
//! 语义锚：
//! - 函数入口/文案/求值顺序：`core-vm/src/jvmMain/kotlin/com/rusera/port/core/sql/SqlMethods.kt`
//! - 会话记账（连接名大小写不敏感、reader 句柄单调不复用、executeNonQuery/executeScalar/
//!   openReader/readerRead/readerValue/closeReader）：`.../sql/SqlSession.kt`
//! - 驱动端口契约：`.../sql/SqlDriver.kt`
//! - 连接串/沙箱路径：`sqlite-adapter/src/jvmMain/kotlin/com/rusera/port/sqlite/SqlitePathLayout.kt`
//! - 写根口径：`SqlMethods.kt:81-83`「文件名落宿主 SQL 写根（生产 = gameRoot/sql，对应上游
//!   SavDir/sql）」；`DesktopBootMain.kt:283-286` 桌面侧 `sqlDir = workDir.resolve("sql")`。
//!
//! 核心 19 个函数 + XML 5 个（SQL_IMPORT_MAP_XML / SQL_IMPORT_DT_XML /
//! SQL_EXPORT_MAP_XML / SQL_EXPORT_DT_XML / SQL_IMPORT_XML_CUSTOM，见 [`xml_methods`]）
//! 全部落地；XML 导入/导出走真实 SQLite 读写与显式事务，不做假成功。
use std::path::{Path, PathBuf};

use rusera_vm_ports::host_state::SqlPort;
use rusera_vm_types::{ErbError, ErbReal, ErbStr, Value};

mod driver;
mod java_float;
mod format;
mod path;
mod xml;
mod xml_methods;
pub mod xpath;
pub mod xpath_methods;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod xml_tests;

use driver::{connection_key, Driver, ReaderValueError, SqlValue};
use format::{
    arg_long, arg_text, code_err, double_to_long, is_unsafe_database_name, sql_params,
    to_double_or_null,
};
/// `.NET` `double.ToString()`（Invariant G）共享格式化核；builtins SQL 参数求值唯一复用。
pub use format::format_dotnet_g;

pub mod profile {
    use std::sync::atomic::{AtomicU64, Ordering};
    pub static SQL_NS: AtomicU64 = AtomicU64::new(0);
    pub static SQL_CNT: AtomicU64 = AtomicU64::new(0);
    #[inline]
    pub fn hit(ns: u64) {
        SQL_NS.fetch_add(ns, Ordering::Relaxed);
        SQL_CNT.fetch_add(1, Ordering::Relaxed);
    }
    pub fn take() -> (u64, u64) {
        (
            SQL_NS.swap(0, Ordering::Relaxed),
            SQL_CNT.swap(0, Ordering::Relaxed),
        )
    }
}

/// `SqlPort` 的真实 SQLite 实现：会话状态（连接/reader）随端口实例存续（对齐 Kotlin
/// `store.aux["sql"]` 的每 VM 一份口径，铁律 4 无静态全局）。
pub struct RustSqlitePort {
    driver: Driver,
}

impl RustSqlitePort {
    /// `seed_root` = 只读种子根（游戏根），`write_root` = 可写 SQL 根（gameRoot/sql）。
    pub fn new(seed_root: impl Into<PathBuf>, write_root: impl Into<PathBuf>) -> Self {
        Self {
            driver: Driver::new(seed_root.into(), write_root.into()),
        }
    }

    /// 种子根 = 游戏根，写根 = `<game_root>/sql`（`SqlMethods.kt:81-83`）。
    /// 生产装配已接线：desktop `legacy.rs:311`/`session.rs:624`、realturn `driver.rs:565`。
    /// 与 Kotlin 桌面 `DesktopBootMain.kt:283-286` 的 workDir/sql 仅目录约定不同（Rust 取 game_root/sql）。
    pub fn from_game_root(game_root: impl AsRef<Path>) -> Self {
        let root = game_root.as_ref();
        Self::new(root.to_path_buf(), root.join("sql"))
    }

    /// 实际写根（测试/回报用）。
    pub fn write_root(&self) -> &Path {
        self.driver.write_root()
    }

    /// 关闭全部 reader 与连接（幂等；宿主退出/重置时调用，对齐 Kotlin `SqlSession.close`）。
    pub fn close_all(&mut self) {
        self.driver.close_all();
    }

    fn require_cell(&mut self, connection: &str, fname: &str) -> Result<&mut driver::ConnCell, ErbError> {
        let key = connection_key(connection);
        match self.driver.connections.get_mut(&key) {
            Some(cell) => Ok(cell),
            None => Err(Self::missing_connection(fname, connection)),
        }
    }

    fn missing_connection(fname: &str, connection: &str) -> ErbError {
        code_err(format!(
            "函数 {fname}：数据库连接 \"{connection}\" 不存在（先执行 SQL_CONNECT \"{connection}\"）"
        ))
    }

    fn sql_failure(fname: &str, sql: &str, msg: String) -> ErbError {
        code_err(format!(
            "SQL 执行失败：{fname}：{msg}（语句：{}）",
            sql.trim()
        ))
    }

    fn reader_failure(fname: &str, msg: &str) -> ErbError {
        code_err(format!("函数 {fname}：SQLite 读取失败：{msg}"))
    }

    // ── 连接 ──────────────────────────────────────────────────────────

    fn m_connect(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let fname = "SQL_CONNECT";
        let name = arg_text(args, 0, fname)?;
        let connection_string = if args.len() > 1 {
            Some(arg_text(args, 1, fname)?)
        } else {
            None
        };
        match self.driver.connect(&name, connection_string) {
            Ok(()) => Ok(Value::Int(1)),
            Err(msg) => Err(code_err(format!(
                "函数 {fname}：数据库连接 \"{name}\" 打开失败：{msg}"
            ))),
        }
    }

    fn m_connection_open(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let fname = "SQL_CONNECTION_OPEN";
        let name = arg_text(args, 0, fname)?;
        if is_unsafe_database_name(&name) {
            return Err(code_err(format!(
                "SQL_CONNECTION_OPEN: 无效或不安全的数据库名称 '{name}'。名称不能包含路径字符或非法字符。"
            )));
        }
        match self.driver.connection_open(&name) {
            Ok(()) => Ok(Value::Int(1)),
            Err(msg) => Err(code_err(format!(
                "函数 {fname}：数据库连接 \"{name}\" 打开失败：{msg}"
            ))),
        }
    }

    fn m_disconnect(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let fname = "SQL_DISCONNECT";
        let name = arg_text(args, 0, fname)?;
        match self.driver.disconnect(&name) {
            Ok(()) => Ok(Value::Int(1)),
            Err(msg) => Err(code_err(format!(
                "函数 {fname}：数据库连接 \"{name}\" 关闭失败：{msg}"
            ))),
        }
    }

    // ── 非查询 ────────────────────────────────────────────────────────

    fn nonquery_common(
        &mut self,
        fname: &str,
        args: &[Option<Value>],
        variadic: bool,
    ) -> Result<Value, ErbError> {
        let connection = arg_text(args, 0, fname)?;
        let sql = arg_text(args, 1, fname)?;
        let params = if variadic {
            sql_params(args, 2)
        } else {
            Vec::new()
        };
        let cell = self.require_cell(&connection, fname)?;
        let rows = cell
            .execute_nonquery(&sql, &params)
            .map_err(|msg| Self::sql_failure(fname, &sql, msg))?;
        Ok(Value::Int(rows))
    }

    // ── 单值查询 ──────────────────────────────────────────────────────

    fn scalar_string_common(
        &mut self,
        fname: &str,
        args: &[Option<Value>],
        variadic: bool,
    ) -> Result<Value, ErbError> {
        let connection = arg_text(args, 0, fname)?;
        let sql = arg_text(args, 1, fname)?;
        let params = if variadic {
            sql_params(args, 2)
        } else {
            Vec::new()
        };
        let cell = self.require_cell(&connection, fname)?;
        let value = cell
            .execute_scalar(&sql, &params)
            .map_err(|msg| Self::sql_failure(fname, &sql, msg))?;
        let text = match value {
            Some(v) => v.as_text(),
            None => String::new(),
        };
        Ok(Value::Str(ErbStr::from_str(&text)))
    }

    fn scalar_long_common(
        &mut self,
        fname: &str,
        args: &[Option<Value>],
        variadic: bool,
    ) -> Result<Value, ErbError> {
        let connection = arg_text(args, 0, fname)?;
        let sql = arg_text(args, 1, fname)?;
        let params = if variadic {
            sql_params(args, 2)
        } else {
            Vec::new()
        };
        let cell = self.require_cell(&connection, fname)?;
        let value = cell
            .execute_scalar(&sql, &params)
            .map_err(|msg| Self::sql_failure(fname, &sql, msg))?;
        let conversion_error = |msg: &str| {
            code_err(format!(
                "SQL 标量查询错误：{fname}：{msg}（语句：{}）",
                sql.trim()
            ))
        };
        let out = match value {
            Some(SqlValue::VInt(v)) => v,
            Some(SqlValue::VFloat(v)) => double_to_long(v).map_err(conversion_error)?,
            Some(SqlValue::VText(t)) => t.parse::<i64>().map_err(|_| {
                conversion_error(&format!("首列不是 Int64 数值（\"{t}\"）"))
            })?,
            Some(SqlValue::VNull) | None => 0,
        };
        Ok(Value::Int(out))
    }

    /// Kotlin 求值顺序：先 `argText(1)`（SQL）再 `argText(0)`（连接名），见 `SqlMethods.kt:187-205`。
    fn scalar_float_common(
        &mut self,
        fname: &str,
        args: &[Option<Value>],
        variadic: bool,
    ) -> Result<Value, ErbError> {
        let sql = arg_text(args, 1, fname)?;
        let connection = arg_text(args, 0, fname)?;
        let params = if variadic {
            sql_params(args, 2)
        } else {
            Vec::new()
        };
        let cell = self.require_cell(&connection, fname)?;
        let value = cell
            .execute_scalar(&sql, &params)
            .map_err(|msg| Self::sql_failure(fname, &sql, msg))?;
        let out = match value {
            Some(SqlValue::VInt(v)) => v as f64,
            Some(SqlValue::VFloat(v)) => v,
            Some(SqlValue::VText(t)) => match to_double_or_null(&t) {
                Some(v) => v,
                None => {
                    return Err(code_err(format!(
                        "SQL 标量查询错误：{fname}：首列不是数值（\"{t}\"）（语句：{}）",
                        sql.trim()
                    )))
                }
            },
            Some(SqlValue::VNull) | None => 0.0,
        };
        Ok(Value::Real(ErbReal(out)))
    }

    // ── reader ────────────────────────────────────────────────────────

    fn open_reader_common(
        &mut self,
        fname: &str,
        args: &[Option<Value>],
        variadic: bool,
    ) -> Result<Value, ErbError> {
        let connection = arg_text(args, 0, fname)?;
        let sql = arg_text(args, 1, fname)?;
        let params = if variadic {
            sql_params(args, 2)
        } else {
            Vec::new()
        };
        let key = connection_key(&connection);
        if !self.driver.has_connection(&key) {
            return Err(Self::missing_connection(fname, &connection));
        }
        let handle = self
            .driver
            .open_reader(&key, &sql, &params)
            .map_err(|msg| Self::sql_failure(fname, &sql, msg))?;
        Ok(Value::Int(handle))
    }

    fn m_reader_read(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let fname = "SQL_READER_READ";
        let handle = arg_long(args, 0, fname)?;
        match self.driver.reader_read(handle) {
            Some(Ok(has_row)) => Ok(Value::Int(if has_row { 1 } else { 0 })),
            Some(Err(msg)) => Err(Self::reader_failure(fname, &msg)),
            None => Ok(Value::Int(0)),
        }
    }

    fn reader_cell(
        &mut self,
        args: &[Option<Value>],
        fname: &str,
    ) -> Result<SqlValue, ErbError> {
        let handle = arg_long(args, 0, fname)?;
        let raw_index = arg_long(args, 1, fname)?;
        let index = i32::try_from(raw_index)
            .map_err(|_| Self::reader_failure(fname, &format!("列下标越界：{raw_index}")))?;
        match self.driver.reader_value(handle, index) {
            Ok(v) => Ok(v),
            Err(ReaderValueError::Missing) => {
                Err(code_err(format!("函数 {fname}：无效的 Reader ID：{handle}")))
            }
            Err(ReaderValueError::NoRow) => Err(code_err(format!(
                "函数 {fname}：Reader {handle} 尚未 READ 到有效行"
            ))),
            Err(ReaderValueError::Native(msg)) => Err(Self::reader_failure(fname, &msg)),
        }
    }

    fn m_reader_get_long(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let fname = "SQL_READER_GET_LONG";
        match self.reader_cell(args, fname)? {
            SqlValue::VInt(v) => Ok(Value::Int(v)),
            SqlValue::VFloat(v) => double_to_long(v)
                .map(Value::Int)
                .map_err(|msg| code_err(format!("函数 {fname}：{msg}"))),
            SqlValue::VText(t) => match t.parse::<i64>() {
                Ok(v) => Ok(Value::Int(v)),
                Err(_) => {
                    let index = arg_long(args, 1, fname)?;
                    Err(code_err(format!(
                        "函数 {fname}：第 {} 列不是数值（\"{t}\"）",
                        index + 1
                    )))
                }
            },
            SqlValue::VNull => Ok(Value::Int(0)),
        }
    }

    fn m_reader_get_float(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let fname = "SQL_READER_GET_FLOAT";
        match self.reader_cell(args, fname)? {
            SqlValue::VInt(v) => Ok(Value::Real(ErbReal(v as f64))),
            SqlValue::VFloat(v) => Ok(Value::Real(ErbReal(v))),
            SqlValue::VText(t) => match to_double_or_null(&t) {
                Some(v) => Ok(Value::Real(ErbReal(v))),
                None => {
                    let index = arg_long(args, 1, fname)?;
                    Err(code_err(format!(
                        "函数 {fname}：第 {} 列不是数值（\"{t}\"）",
                        index + 1
                    )))
                }
            },
            SqlValue::VNull => Ok(Value::Real(ErbReal(0.0))),
        }
    }

    fn m_reader_get_string(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let fname = "SQL_READER_GET_STRING";
        let v = self.reader_cell(args, fname)?;
        Ok(Value::Str(ErbStr::from_str(&v.as_text())))
    }

    fn m_reader_isnull(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let fname = "SQL_READER_ISNULL";
        match self.reader_cell(args, fname)? {
            SqlValue::VNull => Ok(Value::Int(1)),
            _ => Ok(Value::Int(0)),
        }
    }

    fn m_reader_close(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let fname = "SQL_READER_CLOSE";
        let handle = arg_long(args, 0, fname)?;
        self.driver
            .close_reader(handle)
            .map_err(|msg| Self::reader_failure(fname, &msg))?;
        Ok(Value::Int(1))
    }
}

/// `SqlPort` 的具名方法全部转发到本实现的 [`RustSqlitePort::invoke`] 分发核：宿主既可直接
/// 调具名端口方法，也可经 `invoke` 按注册名调用，两条入口共用同一套 SQL/XML 实现。
macro_rules! forward_sql_port_methods {
    ($($method:ident => $label:literal),* $(,)?) => {
        $(
            fn $method(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
                self.invoke($label, args)
            }
        )*
    };
}

impl SqlPort for RustSqlitePort {
    forward_sql_port_methods!(
        sql_connect => "SQL_CONNECT",
        sql_connection_open => "SQL_CONNECTION_OPEN",
        sql_disconnect => "SQL_DISCONNECT",
        sql_execute_nonquery => "SQL_EXECUTE_NONQUERY",
        sql_execute_reader => "SQL_EXECUTE_READER",
        sql_execute_scalar_float => "SQL_EXECUTE_SCALAR_FLOAT",
        sql_execute_scalar_long => "SQL_EXECUTE_SCALAR_LONG",
        sql_execute_scalar_string => "SQL_EXECUTE_SCALAR_STRING",
        sql_export_dt_xml => "SQL_EXPORT_DT_XML",
        sql_export_map_xml => "SQL_EXPORT_MAP_XML",
        sql_import_dt_xml => "SQL_IMPORT_DT_XML",
        sql_import_map_xml => "SQL_IMPORT_MAP_XML",
        sql_import_xml_custom => "SQL_IMPORT_XML_CUSTOM",
        sql_p_execute_nonquery => "SQL_P_EXECUTE_NONQUERY",
        sql_p_execute_reader => "SQL_P_EXECUTE_READER",
        sql_p_execute_scalar_float => "SQL_P_EXECUTE_SCALAR_FLOAT",
        sql_p_execute_scalar_long => "SQL_P_EXECUTE_SCALAR_LONG",
        sql_p_execute_scalar_string => "SQL_P_EXECUTE_SCALAR_STRING",
        sql_reader_close => "SQL_READER_CLOSE",
        sql_reader_get_float => "SQL_READER_GET_FLOAT",
        sql_reader_get_long => "SQL_READER_GET_LONG",
        sql_reader_get_string => "SQL_READER_GET_STRING",
        sql_reader_isnull => "SQL_READER_ISNULL",
        sql_reader_read => "SQL_READER_READ",
    );

    fn invoke(&mut self, name: &str, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let t0 = std::time::Instant::now();
        let r = match name {
            "SQL_CONNECT" => self.m_connect(args),
            "SQL_CONNECTION_OPEN" => self.m_connection_open(args),
            "SQL_DISCONNECT" => self.m_disconnect(args),
            "SQL_EXECUTE_NONQUERY" => {
                self.nonquery_common("SQL_EXECUTE_NONQUERY", args, false)
            }
            "SQL_P_EXECUTE_NONQUERY" => {
                self.nonquery_common("SQL_P_EXECUTE_NONQUERY", args, true)
            }
            "SQL_EXECUTE_SCALAR_STRING" => {
                self.scalar_string_common("SQL_EXECUTE_SCALAR_STRING", args, false)
            }
            "SQL_P_EXECUTE_SCALAR_STRING" => {
                self.scalar_string_common("SQL_P_EXECUTE_SCALAR_STRING", args, true)
            }
            "SQL_EXECUTE_SCALAR_LONG" => {
                self.scalar_long_common("SQL_EXECUTE_SCALAR_LONG", args, false)
            }
            "SQL_P_EXECUTE_SCALAR_LONG" => {
                self.scalar_long_common("SQL_P_EXECUTE_SCALAR_LONG", args, true)
            }
            "SQL_EXECUTE_SCALAR_FLOAT" => {
                self.scalar_float_common("SQL_EXECUTE_SCALAR_FLOAT", args, false)
            }
            "SQL_P_EXECUTE_SCALAR_FLOAT" => {
                self.scalar_float_common("SQL_P_EXECUTE_SCALAR_FLOAT", args, true)
            }
            "SQL_EXECUTE_READER" => self.open_reader_common("SQL_EXECUTE_READER", args, false),
            "SQL_P_EXECUTE_READER" => self.open_reader_common("SQL_P_EXECUTE_READER", args, true),
            "SQL_READER_READ" => self.m_reader_read(args),
            "SQL_READER_GET_LONG" => self.m_reader_get_long(args),
            "SQL_READER_GET_FLOAT" => self.m_reader_get_float(args),
            "SQL_READER_GET_STRING" => self.m_reader_get_string(args),
            "SQL_READER_ISNULL" => self.m_reader_isnull(args),
            "SQL_READER_CLOSE" => self.m_reader_close(args),
            "SQL_EXPORT_DT_XML" => self.m_export_dt_xml(args),
            "SQL_EXPORT_MAP_XML" => self.m_export_map_xml(args),
            "SQL_IMPORT_DT_XML" => self.m_import_dt_xml(args),
            "SQL_IMPORT_MAP_XML" => self.m_import_map_xml(args),
            "SQL_IMPORT_XML_CUSTOM" => self.m_import_xml_custom(args),
            other => Err(code_err(format!(
                "有状态内建 {other}：rusera-vm-sql 未覆盖该 SQL 函数"
            ))),
        };
        profile::hit(t0.elapsed().as_nanos() as u64);
        r
    }
}
