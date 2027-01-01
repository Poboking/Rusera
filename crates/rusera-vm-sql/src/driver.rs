//! 真实 SQLite 驱动层：连接表 / 语句 / reader 游标 / 沙箱文件准备。
//!
//! 语义锚：`core-vm/.../sql/SqlSession.kt`（executeNonQuery/executeScalar/openReader/
//! readerRead/readerValue/closeReader）与 `sqlite-adapter/.../AndroidXSqliteDriver.kt`
//! （prepare/step/column 读取与错误前缀）。
//!
//! ## 自引用与游标
//! - `rusqlite::Statement<'conn>` 借用 `Connection`，reader 必须跨多次脚本调用保留已
//!   prepare 的语句；`ConnCell` 用 `ouroboros` 把 `Connection` 与
//!   `HashMap<handle, Reader<'this>>` 绑定在同一堆分配对象里，语句先于连接析构。
//! - rusqlite 0.44 的 `Statement::step` 是 `pub(super)`，公开的低层推进口是
//!   `Statement::raw_query() -> Rows<'_>` + `Rows::next()`；而 `Rows::drop` 会调用
//!   `sqlite3_reset` 把游标倒回（rusqlite `src/row.rs:109-117` `Drop for Rows`）。
//!   所以每次 `reader_read` 新建 `Rows` 推进一行后 `mem::forget(rows)`（`Rows` 只含引用，
//!   forget 不泄漏资源），保住 SQLite 游标位置；同时把当前行的所有列在 READ 时快照成
//!   `Vec<SqlValue>`，供 `SQL_READER_GET_*` 读取（列值类型与 `readColumn` 逐条对齐）。
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ouroboros::self_referencing;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, Row, Statement};

use crate::format::SqlBind;
use crate::path::{self, OpenTarget};

/// 连接/reader 记账统一使用的小写键（Kotlin `lowercase()` 口径，大小写不敏感）。
pub(crate) fn connection_key(name: &str) -> String {
    name.to_lowercase()
}

/// SQL 单元格四态（`SqlSession.kt:18-31`）。BLOB 本波按驱动文本折进 VText。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SqlValue {
    VInt(i64),
    VFloat(f64),
    VText(String),
    VNull,
}

impl SqlValue {
    /// `SqlSession.kt:25-30` `asText`：null 折成空串；Float 用 Kotlin `Double.toString()`。
    pub(crate) fn as_text(&self) -> String {
        match self {
            SqlValue::VInt(v) => v.to_string(),
            SqlValue::VFloat(v) => crate::java_float::java_double_to_string(*v),
            SqlValue::VText(v) => v.clone(),
            SqlValue::VNull => String::new(),
        }
    }
}

/// `readerValue` 的三类失败：句柄不存在 / 尚未 READ 到有效行 / 驱动原生错误。
pub(crate) enum ReaderValueError {
    Missing,
    NoRow,
    Native(String),
}

struct Reader<'a> {
    stmt: Statement<'a>,
    /// 当前行快照（READ 命中时填充；未 READ 或到末尾为 None）。
    current: Option<Vec<SqlValue>>,
    has_row: bool,
    columns: usize,
}

#[self_referencing]
pub(crate) struct ConnCell {
    conn: Connection,
    #[borrows(conn)]
    #[covariant]
    readers: HashMap<i64, Reader<'this>>,
}

fn prepare_err(e: rusqlite::Error) -> String {
    format!("SQLite 准备语句失败：{e}")
}

fn exec_err(e: rusqlite::Error) -> String {
    format!("SQLite 执行语句失败：{e}")
}

fn bind_all(stmt: &mut Statement<'_>, params: &[SqlBind]) -> Result<(), String> {
    for (i, p) in params.iter().enumerate() {
        let idx = i + 1;
        let res = match p {
            SqlBind::Text(t) => stmt.raw_bind_parameter(idx, t.as_str()),
            SqlBind::Null => stmt.raw_bind_parameter(idx, rusqlite::types::Null),
        };
        res.map_err(|e| format!("SQLite 绑定参数 {idx} 失败：{e}"))?;
    }
    Ok(())
}

fn query_long(conn: &Connection, sql: &str) -> Result<i64, String> {
    conn.query_row(sql, [], |row| row.get::<_, i64>(0))
        .map_err(exec_err)
}

fn map_value_ref(value: ValueRef<'_>) -> SqlValue {
    match value {
        ValueRef::Null => SqlValue::VNull,
        ValueRef::Integer(i) => SqlValue::VInt(i),
        ValueRef::Real(f) => SqlValue::VFloat(f),
        ValueRef::Text(bytes) => SqlValue::VText(String::from_utf8_lossy(bytes).into_owned()),
        ValueRef::Blob(bytes) => SqlValue::VText(String::from_utf8_lossy(bytes).into_owned()),
    }
}

/// `SqlSession.kt:313-322` `readColumn`：NULL 优先（ValueRef::Null），其余按存储类折四态。
fn read_row_column(row: &Row<'_>, index: usize) -> Result<SqlValue, String> {
    let value = row
        .get_ref(index)
        .map_err(|e| format!("SQLite 读取列 {index} 失败：{e}"))?;
    Ok(map_value_ref(value))
}

/// `SqlSession.kt:172-192` `executeNonQuery`：列数 > 0 返回 -1；否则按 total_changes 前后差取
/// `changes()`，DDL 不串用上一次 DML 的 lastChanges。
pub(crate) fn execute_nonquery_raw(conn: &Connection, sql: &str, params: &[SqlBind]) -> Result<i64, String> {
    let mut stmt = conn.prepare(sql).map_err(prepare_err)?;
    bind_all(&mut stmt, params)?;
    if stmt.column_count() > 0 {
        let mut rows = stmt.raw_query();
        let _ = rows.next().map_err(exec_err)?;
        Ok(-1)
    } else {
        let before = query_long(conn, "SELECT total_changes()")?;
        {
            let mut rows = stmt.raw_query();
            while rows.next().map_err(exec_err)?.is_some() {}
        }
        let after = query_long(conn, "SELECT total_changes()")?;
        if after > before {
            query_long(conn, "SELECT changes()")
        } else {
            Ok(0)
        }
    }
}

/// `SqlSession.kt:200-209` `executeScalar`：首行首列，无行返回 None。
fn execute_scalar_raw(
    conn: &Connection,
    sql: &str,
    params: &[SqlBind],
) -> Result<Option<SqlValue>, String> {
    let mut stmt = conn.prepare(sql).map_err(prepare_err)?;
    bind_all(&mut stmt, params)?;
    let mut rows = stmt.raw_query();
    match rows.next().map_err(exec_err)? {
        Some(row) => read_row_column(row, 0).map(Some),
        None => Ok(None),
    }
}

/// 推进 reader 一行并把当前行快照进 `current`；`mem::forget(rows)` 防止 `Rows::drop` 重置游标。
fn step_reader(reader: &mut Reader<'_>) -> Result<bool, String> {
    let mut rows = reader.stmt.raw_query();
    let outcome: Result<Option<Vec<SqlValue>>, String> = match rows.next() {
        Ok(Some(row)) => {
            let mut vals = Vec::with_capacity(reader.columns);
            let mut failure: Option<String> = None;
            for i in 0..reader.columns {
                match read_row_column(row, i) {
                    Ok(v) => vals.push(v),
                    Err(e) => {
                        failure = Some(e);
                        break;
                    }
                }
            }
            match failure {
                Some(e) => Err(e),
                None => Ok(Some(vals)),
            }
        }
        Ok(None) => Ok(None),
        Err(e) => Err(exec_err(e)),
    };
    // Rows 只持有 `Option<&Statement>` 与 `Option<Row>`，Drop 仅做 sqlite3_reset；forget 即
    // 「不重置」——游标停在刚 step 到的位置或已完成态（Done 时 advance 内部已 reset）。
    std::mem::forget(rows);
    match outcome {
        Ok(Some(vals)) => {
            reader.current = Some(vals);
            reader.has_row = true;
            Ok(true)
        }
        Ok(None) => {
            reader.current = None;
            reader.has_row = false;
            Ok(false)
        }
        // Kotlin：step 抛错发生在 hasRow 赋值之前，旧 hasRow 保持不变。
        Err(e) => Err(e),
    }
}

impl ConnCell {
    fn from_conn(conn: Connection) -> Self {
        ConnCell::new(conn, |_| HashMap::new())
    }

    pub(crate) fn execute_nonquery(&self, sql: &str, params: &[SqlBind]) -> Result<i64, String> {
        self.with_conn(|conn| execute_nonquery_raw(conn, sql, params))
    }

    pub(crate) fn execute_scalar(
        &self,
        sql: &str,
        params: &[SqlBind],
    ) -> Result<Option<SqlValue>, String> {
        self.with_conn(|conn| execute_scalar_raw(conn, sql, params))
    }

    /// 单一事务编排：`BEGIN` → `body` → `COMMIT`；任一步失败执行 `ROLLBACK`，主错误与
    /// 回滚错误一并保留（不吞掉任一失败）。导入批量与 XML 逐行两条写路径共用此处。
    pub(crate) fn with_transaction<T>(
        &self,
        body: impl FnOnce(&Connection) -> Result<T, String>,
    ) -> Result<T, String> {
        self.with_conn(|conn| {
            execute_nonquery_raw(conn, "BEGIN", &[])?;
            let outcome: Result<T, String> = (|| {
                let value = body(conn)?;
                execute_nonquery_raw(conn, "COMMIT", &[])?;
                Ok(value)
            })();
            match outcome {
                Ok(value) => Ok(value),
                Err(primary) => match execute_nonquery_raw(conn, "ROLLBACK", &[]) {
                    Ok(_) => Err(primary),
                    Err(rollback) => Err(format!("{primary}；回滚失败：{rollback}")),
                },
            }
        })
    }

    /// 批量导入：单事务内顺序执行无参 setup（CREATE/DELETE），随后复用同一 INSERT 语句
    /// 绑定并执行全部行；INSERT 循环不做 [`execute_nonquery_raw`] 的 total_changes/changes
    /// 探测（导入调用方不消费受影响行数）。任一语句失败即 ROLLBACK。
    ///
    /// 事务用裸 `BEGIN`/`COMMIT`（经 rusqlite `&Connection` 执行）而非 `Transaction`：
    /// `ConnCell` 的 ouroboros `readers` 自引用借用 `conn`，`with_mut` 内无法取 `&mut Connection`
    /// 开事务；这与 W9 基线及 Kotlin `SqlMethods.kt:583` / `SqlXmlMethods.kt:466-471` 的裸事务同构。
    /// 与「BEGIN; setup...; 逐行 INSERT; COMMIT」结果等价（全成或全败）。
    pub(crate) fn execute_import_batch(
        &self,
        setup: &[&str],
        insert_sql: &str,
        rows: &[Vec<SqlBind>],
    ) -> Result<(), String> {
        self.with_transaction(|conn| {
            for sql in setup {
                execute_nonquery_raw(conn, sql, &[])?;
            }
            let mut stmt = conn.prepare(insert_sql).map_err(prepare_err)?;
            for row in rows {
                bind_all(&mut stmt, row)?;
                let mut rows_iter = stmt.raw_query();
                while rows_iter.next().map_err(exec_err)?.is_some() {}
            }
            Ok(())
        })
    }

    /// `SqlSession.kt:217-234` `openReader`：只 prepare + bind，不推进；绑定失败语句析构即关闭。
    pub(crate) fn open_reader(
        &mut self,
        handle: i64,
        sql: &str,
        params: &[SqlBind],
    ) -> Result<(), String> {
        self.with_mut(|fields| {
            let mut stmt = fields.conn.prepare(sql).map_err(prepare_err)?;
            bind_all(&mut stmt, params)?;
            let columns = stmt.column_count();
            fields.readers.insert(
                handle,
                Reader {
                    stmt,
                    current: None,
                    has_row: false,
                    columns,
                },
            );
            Ok(())
        })
    }

    /// `SqlSession.kt:237-244` `readerRead`：句柄不存在返回 None；驱动错误返回 Some(Err(_))。
    pub(crate) fn reader_read(&mut self, handle: i64) -> Option<Result<bool, String>> {
        self.with_mut(|fields| fields.readers.get_mut(&handle).map(step_reader))
    }

    /// `SqlSession.kt:253-262` `readerValue`。
    pub(crate) fn reader_value(
        &mut self,
        handle: i64,
        index: i32,
    ) -> Result<SqlValue, ReaderValueError> {
        self.with_mut(|fields| {
            let Some(reader) = fields.readers.get_mut(&handle) else {
                return Err(ReaderValueError::Missing);
            };
            if !reader.has_row {
                return Err(ReaderValueError::NoRow);
            }
            let Some(idx) = usize::try_from(index).ok() else {
                return Err(ReaderValueError::Native(format!(
                    "SQLite 读取列 {index} 失败：列下标越界"
                )));
            };
            reader.current.as_ref().and_then(|cols| cols.get(idx)).cloned().ok_or_else(|| {
                ReaderValueError::Native(format!("SQLite 读取列 {index} 失败：列下标越界"))
            })
        })
    }

    /// `SqlSession.kt:265-270` `closeReader`：不存在返回 Ok(false)（no-op）。
    pub(crate) fn close_reader(&mut self, handle: i64) -> Result<bool, String> {
        Ok(self.with_mut(|fields| fields.readers.remove(&handle).is_some()))
    }

    /// 当前是否仍持有 reader（断开连接时据此决定是否转入退役表）。
    pub(crate) fn has_readers(&self) -> bool {
        !self.borrow_readers().is_empty()
    }
}

#[derive(Clone)]
enum ReaderOwner {
    Active(String),
    Retired(u64),
}

/// SQL 写根与种子根 + 全部连接/reader 记账（Kotlin `SqlSession` + 驱动 open 的 Rust 侧）。
pub(crate) struct Driver {
    seed_root: PathBuf,
    write_root: PathBuf,
    pub(crate) connections: HashMap<String, ConnCell>,
    /// reader 句柄 → 所属连接实例。连接断开/重开同名库时，仍有 reader 的 `ConnCell`
    /// 转入 [`Driver::retired`] 并由 `Retired(cell_id)` 继续引用；句柄直到显式
    /// `SQL_READER_CLOSE` 或 `close_all` 才失效（对齐 Kotlin `SqlSession.kt:141-145`、C#
    /// `SqlManager.cs:86-94` 的 Driver 级句柄表语义）。无 reader 的连接断开即释放。
    reader_owner: HashMap<i64, ReaderOwner>,
    retired: HashMap<u64, ConnCell>,
    next_cell_id: u64,
    pub(crate) next_handle: i64,
}

fn prepare_file(target: &Path, seed: Option<&Path>) -> Result<(), String> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("SQLite 准备 {} 失败：{e}", target.display()))?;
    }
    let Some(seed) = seed else {
        return Ok(());
    };
    let seed_meta = match fs::metadata(seed) {
        Ok(m) => m,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(format!(
                "SQLite 准备 {} 失败：读取种子 {} 元数据：{error}",
                target.display(),
                seed.display()
            ))
        }
    };
    let seed_modified = seed_meta
        .modified()
        .map_err(|error| format!("SQLite 准备 {} 失败：读取种子修改时间：{error}", target.display()))?;
    match fs::metadata(target) {
        Ok(target_meta) => {
            let target_modified = target_meta.modified().map_err(|error| {
                format!("SQLite 准备 {} 失败：读取目标修改时间：{error}", target.display())
            })?;
            let seed_newer = seed_modified > target_modified;
            if seed_newer {
                copy_file_atomically(seed, target)?;
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => copy_file_atomically(seed, target),
        Err(error) => {
            Err(format!("SQLite 准备 {} 失败：读取目标元数据：{error}", target.display()))
        }
    }
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn sibling_temp(target: &Path, tag: &str) -> Result<PathBuf, String> {
    let mut name = target
        .file_name()
        .ok_or_else(|| format!("SQLite 准备失败：{} 无文件名", target.display()))?
        .to_os_string();
    name.push(format!(
        ".{tag}-{}-{}",
        std::process::id(),
        TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let mut path = target.to_path_buf();
    path.set_file_name(name);
    Ok(path)
}

/// 先把种子复制并刷盘到同目录临时文件，再换名；支持覆盖的平台上第一步 rename 即原子替换。
/// Windows 的 rename 不覆盖已有目标，此退路先将旧目标移到唯一备份，失败时恢复旧档。
fn install_temp(tmp: &Path, target: &Path) -> Result<(), String> {
    match fs::rename(tmp, target) {
        Ok(()) => Ok(()),
        Err(first) => {
            if !target.exists() {
                return Err(format!("原子换入 {} 失败：{first}", target.display()));
            }
            let backup = sibling_temp(target, "replace-bak")?;
            fs::rename(target, &backup).map_err(|error| {
                format!("原子换入 {} 失败：移走旧文件：{error}", target.display())
            })?;
            match fs::rename(tmp, target) {
                Ok(()) => {
                    let _ = fs::remove_file(&backup);
                    Ok(())
                }
                Err(error) => match fs::rename(&backup, target) {
                    Ok(()) => Err(format!("原子换入 {} 失败：{error}", target.display())),
                    Err(restore) => Err(format!(
                        "原子换入 {} 失败：{error}；恢复旧文件 {} 也失败：{restore}",
                        target.display(),
                        backup.display()
                    )),
                },
            }
        }
    }
}

fn copy_file_atomically(seed: &Path, target: &Path) -> Result<(), String> {
    let tmp = sibling_temp(target, "seed-tmp")?;
    if let Err(error) = fs::copy(seed, &tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("SQLite 准备 {} 失败：{error}", target.display()));
    }
    if let Err(error) = fs::OpenOptions::new()
        .write(true)
        .open(&tmp)
        .and_then(|file| file.sync_all())
    {
        let _ = fs::remove_file(&tmp);
        return Err(format!("SQLite 准备 {} 失败：刷盘临时库：{error}", target.display()));
    }
    if let Err(error) = install_temp(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(())
}

/// 通用文件提交：同目录临时文件完整写入并 fsync 后原子替换目标。
pub(crate) fn atomic_replace_bytes(target: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("创建目录 {} 失败：{error}", parent.display()))?;
    }
    let tmp = sibling_temp(target, "write-tmp")?;
    let written = (|| -> Result<(), String> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|error| format!("创建临时文件 {} 失败：{error}", tmp.display()))?;
        file.write_all(bytes)
            .map_err(|error| format!("写入临时文件 {} 失败：{error}", tmp.display()))?;
        file.sync_all()
            .map_err(|error| format!("刷盘临时文件 {} 失败：{error}", tmp.display()))?;
        drop(file);
        install_temp(&tmp, target)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

impl Driver {
    pub(crate) fn new(seed_root: PathBuf, write_root: PathBuf) -> Self {
        Self {
            seed_root: path::normalize_root(&seed_root),
            write_root: path::normalize_root(&write_root),
            connections: HashMap::new(),
            reader_owner: HashMap::new(),
            retired: HashMap::new(),
            next_cell_id: 1,
            next_handle: 1,
        }
    }

    pub(crate) fn has_connection(&self, key: &str) -> bool {
        self.connections.contains_key(key)
    }

    /// 从活跃表摘除连接。若其上仍有 reader：连接实例连同已 prepare 的语句移入退役表，
    /// 句柄归属改写成退役实例 id；否则直接释放。同名重开时新连接放入活跃表，旧 reader 不受影响。
    fn detach_connection(&mut self, key: &str) {
        let Some(cell) = self.connections.remove(key) else {
            return;
        };
        if !cell.has_readers() {
            return;
        }
        let id = self.next_cell_id;
        self.next_cell_id = self.next_cell_id.saturating_add(1);
        for owner in self.reader_owner.values_mut() {
            if matches!(owner, ReaderOwner::Active(active) if active == key) {
                *owner = ReaderOwner::Retired(id);
            }
        }
        self.retired.insert(id, cell);
    }

    fn cell_for_reader(&mut self, handle: i64) -> Option<&mut ConnCell> {
        match self.reader_owner.get(&handle)?.clone() {
            ReaderOwner::Active(key) => self.connections.get_mut(&key),
            ReaderOwner::Retired(id) => self.retired.get_mut(&id),
        }
    }

    /// 在活跃连接上 prepare 并登记 reader，句柄单调分配且仅在成功后递增。
    pub(crate) fn open_reader(
        &mut self,
        key: &str,
        sql: &str,
        params: &[SqlBind],
    ) -> Result<i64, String> {
        let handle = self.next_handle;
        let next_handle = handle
            .checked_add(1)
            .ok_or_else(|| "SQLite reader 句柄耗尽".to_string())?;
        let Some(cell) = self.connections.get_mut(key) else {
            return Err(format!("数据库连接 \"{key}\" 不存在"));
        };
        cell.open_reader(handle, sql, params)?;
        self.next_handle = next_handle;
        self.reader_owner
            .insert(handle, ReaderOwner::Active(key.to_string()));
        Ok(handle)
    }

    pub(crate) fn reader_read(&mut self, handle: i64) -> Option<Result<bool, String>> {
        self.cell_for_reader(handle)?.reader_read(handle)
    }

    pub(crate) fn reader_value(
        &mut self,
        handle: i64,
        index: i32,
    ) -> Result<SqlValue, ReaderValueError> {
        match self.cell_for_reader(handle) {
            Some(cell) => cell.reader_value(handle, index),
            None => Err(ReaderValueError::Missing),
        }
    }

    /// 显式关闭 reader：从归属表移除；若它是退役连接的最后一个 reader，一并回收该连接。
    pub(crate) fn close_reader(&mut self, handle: i64) -> Result<bool, String> {
        let Some(owner) = self.reader_owner.remove(&handle) else {
            return Ok(false);
        };
        match owner {
            ReaderOwner::Active(key) => match self.connections.get_mut(&key) {
                Some(cell) => cell.close_reader(handle),
                None => Ok(false),
            },
            ReaderOwner::Retired(id) => {
                let (result, empty) = match self.retired.get_mut(&id) {
                    Some(cell) => (cell.close_reader(handle), !cell.has_readers()),
                    None => (Ok(false), false),
                };
                if empty {
                    self.retired.remove(&id);
                }
                result
            }
        }
    }

    pub(crate) fn write_root(&self) -> &Path {
        &self.write_root
    }

    pub(crate) fn seed_root(&self) -> &Path {
        &self.seed_root
    }

    fn open_raw(&mut self, connection_string: &str) -> Result<Connection, String> {
        match path::resolve(connection_string, &self.seed_root, &self.write_root)? {
            OpenTarget::Memory => Connection::open_in_memory()
                .map_err(|e| format!("SQLite 打开 :memory: 失败：{e}")),
            OpenTarget::File { target, seed } => {
                prepare_file(&target, seed.as_deref())?;
                let conn = Connection::open(&target)
                    .map_err(|e| format!("SQLite 打开 {} 失败：{e}", target.display()))?;
                // 只读点查走内存映射读页：默认 delete 日志且无 mmap 时，Windows 文件页读路径在
                // 安全过滤驱动/文件锁下被显著放大（r29 同机 release 冒烟：QOL 主键点查 driver step
                // 497μs→14μs，3405 次 SQL_P_EXECUTE_SCALAR_STRING 合计 2059ms→293ms；events/state/
                // dynamic_gaps 三份产物 sha 逐字节不变）。mmap 只改 I/O 机制，不改 SQL 语义与事务；
                // SQLite 在平台不支持或映射失败时自动回退普通 read/write，故 best-effort 忽略结果。
                // 64MiB 是映射上限（实际只映射文件大小，插件库最大约 1.4MB）；:memory: 分支不经此路径。
                // 日志模式同样统一到 WAL + synchronous=NORMAL（与 `connection_open` 既有口径一致）：
                // delete 日志下每次自动提交事务都要拿独占文件锁并刷 journal，单点查在真实文件系统上
                // 被放大到 ~190μs；WAL 读事务只碰 shm 索引，实测同机 ~5μs/次（2305 次 437ms→12ms）。
                // 写根内的库均为本进程单写者（seed 副本落 write_root），WAL 不改变查询/事务语义。
                // SQL_CONNECT（插件库走此入口）此前绕过 `connection_open` 的 WAL 设置，是开局选择页
                // 2305 次标量查询耗时 ~250ms 的根因。PRAGMA 失败时保持连接可用（best-effort）。
                let _ = conn.execute_batch(
                    "PRAGMA mmap_size=67108864; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL",
                );
                Ok(conn)
            }
        }
    }

    /// `SqlSession.kt:103-109`：同名（小写键）幂等，不重开不改绑。
    pub(crate) fn connect(
        &mut self,
        name: &str,
        connection_string: Option<String>,
    ) -> Result<(), String> {
        let key = connection_key(name);
        if self.connections.contains_key(&key) {
            return Ok(());
        }
        let conn = self.open_raw(connection_string.as_deref().unwrap_or(":memory:"))?;
        self.connections.insert(key, ConnCell::from_conn(conn));
        Ok(())
    }

    /// `SqlSession.kt:122-136`：先关同名旧连接，再开 `<name>.db`，登记前跑 WAL/NORMAL PRAGMA。
    pub(crate) fn connection_open(&mut self, name: &str) -> Result<(), String> {
        let key = connection_key(name);
        self.detach_connection(&key);
        let conn = self.open_raw(&format!("{name}.db"))?;
        let cell = ConnCell::from_conn(conn);
        execute_nonquery_raw(cell.borrow_conn(), "PRAGMA journal_mode = WAL", &[])?;
        execute_nonquery_raw(cell.borrow_conn(), "PRAGMA synchronous = NORMAL", &[])?;
        self.connections.insert(key, cell);
        Ok(())
    }

    /// `SqlSession.kt:144-146`：关闭并移除；不存在 no-op。
    pub(crate) fn disconnect(&mut self, name: &str) -> Result<(), String> {
        let key = connection_key(name);
        self.detach_connection(&key);
        Ok(())
    }

    /// 关闭全部 reader 再关闭全部连接（Kotlin `SqlSession.close`）。
    pub(crate) fn close_all(&mut self) {
        self.reader_owner.clear();
        self.connections.clear();
        self.retired.clear();
    }
}
