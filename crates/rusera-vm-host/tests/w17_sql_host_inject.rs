//! W17-L5 SQL 宿主端口最小接线：`rusera-vm-sql::RustSqlitePort` 可直接注入
//! `HostBundle`（Session host 的同一装配面），并经 `invoke_stateful_named` 走通
//! builtins `SqlPort` 派发（`sql_connect` 默认方法 → `RustSqlitePort::invoke`）。
//!
//! 生产装配点（L2 realturn driver，本 lane 不改）：
//! `rusera-realturn/src/driver.rs:391-410` 已在
//! `Session::from_image_with_global_save_and_host(.., |host| {
//!     host.set_sql_port(Some(Box::new(RustSqlitePort::from_game_root(&game_root))));
//! })` 注入；本测试锁定该注入面在 HostBundle 层可用。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use rusera_vm_host::HostBundle;
use rusera_vm_sql::RustSqlitePort;
use rusera_vm_types::{ErbError, ErbStr, Value};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "rusera-w17-sql-host-{tag}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn path(&self) -> &std::path::Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn s(text: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(text)))
}

#[test]
fn rust_sqlite_port_injected_into_host_bundle_serves_sql() {
    let dir = TempDir::new("inject");
    let mut host = HostBundle::new();
    assert!(!host.has_sql_port());

    host.set_sql_port(Some(Box::new(RustSqlitePort::from_game_root(dir.path()))));
    assert!(host.has_sql_port(), "set_sql_port 后端口在位");

    // SQL_CONNECT 默认 :memory:（driver.connect 缺省连接串）。
    let connected = host
        .invoke_stateful_named("SQL_CONNECT", &[s("main"), s(":memory:")])
        .expect("SQL_CONNECT");
    assert_eq!(connected, Value::Int(1));

    host.invoke_stateful_named(
        "SQL_EXECUTE_NONQUERY",
        &[s("main"), s("CREATE TABLE t(x INTEGER)")],
    )
    .expect("create table");
    let inserted = host
        .invoke_stateful_named(
            "SQL_EXECUTE_NONQUERY",
            &[s("main"), s("INSERT INTO t VALUES (42)")],
        )
        .expect("insert");
    assert_eq!(inserted, Value::Int(1));

    let count = host
        .invoke_stateful_named(
            "SQL_EXECUTE_SCALAR_LONG",
            &[s("main"), s("SELECT COUNT(*) FROM t")],
        )
        .expect("count");
    assert_eq!(count, Value::Int(1));

    let value = host
        .invoke_stateful_named(
            "SQL_EXECUTE_SCALAR_LONG",
            &[s("main"), s("SELECT x FROM t")],
        )
        .expect("select x");
    assert_eq!(value, Value::Int(42));

    // 卸下后回到「宿主未接线」语义（不 panic、不假成功）。
    host.set_sql_port(None);
    assert!(!host.has_sql_port());
    let err = host
        .invoke_stateful_named("SQL_CONNECT", &[s("main"), s(":memory:")])
        .unwrap_err();
    let msg = match &err {
        ErbError::Code { message, .. } => String::from_utf16_lossy(message.units()),
        other => format!("{other:?}"),
    };
    assert!(
        msg.contains("未接线 SQLite 驱动"),
        "unplugged should report missing driver, got: {msg}"
    );
}
