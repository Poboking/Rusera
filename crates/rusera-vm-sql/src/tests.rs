//! 定向单测：内存库全链路 + 错误文案 + 文件库/种子/写根。
//!
//! 文案断言逐条对 `SqlMethods.kt` / `SqlSession.kt`（见各断言旁锚）。
use super::*;
use rusera_vm_types::ErbError;

fn s(text: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(text)))
}

fn i(v: i64) -> Option<Value> {
    Some(Value::Int(v))
}

fn f(v: f64) -> Option<Value> {
    Some(Value::Real(ErbReal(v)))
}

fn none() -> Option<Value> {
    None
}

fn code_msg(err: ErbError) -> String {
    match err {
        ErbError::Code { message, .. } => message.to_string(),
        other => panic!("expected ErbError::Code, got {other:?}"),
    }
}

fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rusera-vm-sql-test-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn memory_connection_full_lifecycle() {
    let mut port = RustSqlitePort::new("seed", "write");

    // SQL_CONNECT 缺省连接串 = :memory:，返回 1（SqlMethods.kt:104-118）。
    assert_eq!(port.sql_connect(&[s("mem")]).unwrap(), Value::Int(1));
    // 同名幂等：即使第二次给了坏连接串也不重开（SqlSession.kt:103-108）。
    assert_eq!(
        port.sql_connect(&[s("MEM"), s("Data Source=C:/x.db")]).unwrap(),
        Value::Int(1)
    );

    // DDL 不改变 total_changes → 返回 0（SqlSession.kt:183-190）。
    assert_eq!(
        port.sql_execute_nonquery(&[
            s("mem"),
            s("CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT, score REAL)")
        ])
        .unwrap(),
        Value::Int(0)
    );
    // P 版参数一律按文本绑定（SqlMethods.kt:478-486）：12.5 文本进 REAL 列按亲和性转 12.5。
    assert_eq!(
        port.sql_p_execute_nonquery(&[
            s("mem"),
            s("INSERT INTO t(id, name, score) VALUES (@0, @1, @2)"),
            i(1),
            s("alice"),
            f(12.5)
        ])
        .unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        port.sql_execute_nonquery(&[
            s("mem"),
            s("INSERT INTO t(id, name, score) VALUES (2, NULL, NULL)")
        ])
        .unwrap(),
        Value::Int(1)
    );

    // 误把 SELECT 给 NONQUERY：step 一步后返回 -1（SqlSession.kt:179-181）。
    assert_eq!(
        port.sql_execute_nonquery(&[s("mem"), s("SELECT 1")]).unwrap(),
        Value::Int(-1)
    );

    assert_eq!(
        port.sql_execute_scalar_long(&[s("mem"), s("SELECT count(*) FROM t")])
            .unwrap(),
        Value::Int(2)
    );
    assert_eq!(
        port.sql_execute_scalar_string(&[s("mem"), s("SELECT name FROM t WHERE id=1")])
            .unwrap(),
        Value::Str(ErbStr::from_str("alice"))
    );
    assert_eq!(
        port.sql_execute_scalar_float(&[s("mem"), s("SELECT score FROM t WHERE id=1")])
            .unwrap(),
        Value::Real(ErbReal(12.5))
    );
    // 无行：STRING -> ""，LONG -> 0，FLOAT -> 0.0。
    assert_eq!(
        port.sql_execute_scalar_string(&[s("mem"), s("SELECT name FROM t WHERE id=99")])
            .unwrap(),
        Value::Str(ErbStr::from_str(""))
    );
    assert_eq!(
        port.sql_execute_scalar_long(&[s("mem"), s("SELECT id FROM t WHERE id=99")])
            .unwrap(),
        Value::Int(0)
    );
    assert_eq!(
        port.sql_execute_scalar_float(&[s("mem"), s("SELECT score FROM t WHERE id=99")])
            .unwrap(),
        Value::Real(ErbReal(0.0))
    );
    // C# SqlManager.ExecuteScalar<long> 走 Convert.ToInt64：非数值文本报 FormatException，
    // 不能沿用 Kotlin toLongOrNull()?:0 把错误折成合法 0。
    let err = port
        .sql_execute_scalar_long(&[s("mem"), s("SELECT 'abc'")])
        .expect_err("non-numeric text must fail");
    let shown = code_msg(err);
    assert!(shown.contains("首列不是 Int64 数值"), "{shown}");

    // P 版单值：@0 文本参数。
    assert_eq!(
        port.sql_p_execute_scalar_long(&[
            s("mem"),
            s("SELECT count(*) FROM t WHERE id=@0"),
            s("1")
        ])
        .unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        port.sql_p_execute_scalar_float(&[
            s("mem"),
            s("SELECT score FROM t WHERE id=@0"),
            s("1")
        ])
        .unwrap(),
        Value::Real(ErbReal(12.5))
    );
    assert_eq!(
        port.sql_p_execute_scalar_string(&[
            s("mem"),
            s("SELECT name FROM t WHERE id=@0"),
            s("1")
        ])
        .unwrap(),
        Value::Str(ErbStr::from_str("alice"))
    );

    // reader：句柄从 1 递增，未 READ 取列报 CodeEE（SqlSession.kt:253-262）。
    let h = port
        .sql_execute_reader(&[s("mem"), s("SELECT id, name FROM t ORDER BY id")])
        .unwrap();
    assert_eq!(h, Value::Int(1));
    let err = code_msg(
        port.sql_reader_get_long(&[i(1), i(0)]).unwrap_err(),
    );
    assert_eq!(err, "函数 SQL_READER_GET_LONG：Reader 1 尚未 READ 到有效行");

    assert_eq!(port.sql_reader_read(&[i(1)]).unwrap(), Value::Int(1));
    assert_eq!(
        port.sql_reader_get_long(&[i(1), i(0)]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        port.sql_reader_get_string(&[i(1), i(1)]).unwrap(),
        Value::Str(ErbStr::from_str("alice"))
    );
    assert_eq!(
        port.sql_reader_isnull(&[i(1), i(1)]).unwrap(),
        Value::Int(0)
    );
    assert_eq!(port.sql_reader_read(&[i(1)]).unwrap(), Value::Int(1));
    // 第二行 name 为 NULL：ISNULL=1，GET_STRING=""，GET_LONG=0，GET_FLOAT=0.0。
    assert_eq!(
        port.sql_reader_isnull(&[i(1), i(1)]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        port.sql_reader_get_string(&[i(1), i(1)]).unwrap(),
        Value::Str(ErbStr::from_str(""))
    );
    assert_eq!(
        port.sql_reader_get_long(&[i(1), i(1)]).unwrap(),
        Value::Int(0)
    );
    assert_eq!(
        port.sql_reader_get_float(&[i(1), i(1)]).unwrap(),
        Value::Real(ErbReal(0.0))
    );
    assert_eq!(port.sql_reader_read(&[i(1)]).unwrap(), Value::Int(0));
    // 到末尾后 hasRow=false → 取列报「尚未 READ 到有效行」。
    assert_eq!(
        code_msg(port.sql_reader_get_float(&[i(1), i(0)]).unwrap_err()),
        "函数 SQL_READER_GET_FLOAT：Reader 1 尚未 READ 到有效行"
    );
    // 关闭幂等；关闭后旧句柄 READ=0、取列报无效 Reader ID。
    assert_eq!(port.sql_reader_close(&[i(1)]).unwrap(), Value::Int(1));
    assert_eq!(port.sql_reader_close(&[i(1)]).unwrap(), Value::Int(1));
    assert_eq!(port.sql_reader_read(&[i(1)]).unwrap(), Value::Int(0));
    assert_eq!(
        code_msg(port.sql_reader_isnull(&[i(1), i(0)]).unwrap_err()),
        "函数 SQL_READER_ISNULL：无效的 Reader ID：1"
    );

    // 句柄不复用：关闭 1 后新 reader = 2；P_EXECUTE_READER 参数 @0。
    assert_eq!(
        port.sql_p_execute_reader(&[
            s("mem"),
            s("SELECT name FROM t WHERE id=@0"),
            s("1")
        ])
        .unwrap(),
        Value::Int(2)
    );
    assert_eq!(port.sql_reader_read(&[i(2)]).unwrap(), Value::Int(1));
    assert_eq!(
        port.sql_reader_get_string(&[i(2), i(0)]).unwrap(),
        Value::Str(ErbStr::from_str("alice"))
    );
    assert_eq!(port.sql_reader_close(&[i(2)]).unwrap(), Value::Int(1));

    // 连接名大小写不敏感（SqlSession.kt:144-153）。
    assert_eq!(port.sql_disconnect(&[s("MEM")]).unwrap(), Value::Int(1));
    assert_eq!(port.sql_disconnect(&[s("mem")]).unwrap(), Value::Int(1));
    assert_eq!(
        code_msg(port.sql_execute_scalar_long(&[s("mem"), s("SELECT 1")]).unwrap_err()),
        "函数 SQL_EXECUTE_SCALAR_LONG：数据库连接 \"mem\" 不存在（先执行 SQL_CONNECT \"mem\"）"
    );
}

#[test]
fn error_messages_match_kotlin_anchor() {
    let mut port = RustSqlitePort::new("seed", "write");

    // 缺参（SqlMethods.kt:546）。
    assert_eq!(
        code_msg(port.sql_connect(&[]).unwrap_err()),
        "函数 SQL_CONNECT 缺少第 1 个参数"
    );
    // argLong 仅 IntV 合法（SqlMethods.kt:556-557）。
    assert_eq!(
        code_msg(port.sql_reader_read(&[s("x")]).unwrap_err()),
        "函数 SQL_READER_READ 的第 1 个参数必须是数值"
    );
    assert_eq!(
        code_msg(port.sql_reader_close(&[none()]).unwrap_err()),
        "函数 SQL_READER_CLOSE 缺少第 1 个参数"
    );

    // 坏连接串：绝对路径、缺键（SqlitePathLayout.kt:81-82/:120）。
    assert_eq!(
        code_msg(port.sql_connect(&[s("bad"), s("Data Source=C:/x.db")]).unwrap_err()),
        "函数 SQL_CONNECT：数据库连接 \"bad\" 打开失败：SQLite 数据源不允许绝对路径：C:/x.db"
    );
    assert_eq!(
        code_msg(port.sql_connect(&[s("bad"), s("Mode=ReadWrite")]).unwrap_err()),
        "函数 SQL_CONNECT：数据库连接 \"bad\" 打开失败：SQLite 连接串缺少 Data Source/Filename：Mode=ReadWrite"
    );
    // 失败的连接不登记 → 后续报未连接。
    assert_eq!(
        code_msg(port.sql_execute_nonquery(&[s("bad"), s("SELECT 1")]).unwrap_err()),
        "函数 SQL_EXECUTE_NONQUERY：数据库连接 \"bad\" 不存在（先执行 SQL_CONNECT \"bad\"）"
    );

    // SQL_CONNECTION_OPEN 非法名（SqlMethods.kt:87-89）。
    for name in ["../x", "a=b", "a/b", "a\\b", "a:b", "   ", "a*b"] {
        assert_eq!(
            code_msg(port.sql_connection_open(&[s(name)]).unwrap_err()),
            format!(
                "SQL_CONNECTION_OPEN: 无效或不安全的数据库名称 '{name}'。名称不能包含路径字符或非法字符。"
            ),
            "name={name}"
        );
    }

    assert_eq!(port.sql_connect(&[s("m")]).unwrap(), Value::Int(1));

    // 坏 SQL：prepare 失败包成 SqlFailure（SqlMethods.kt:426-427）。
    let err = code_msg(
        port.sql_execute_nonquery(&[s("m"), s("  SELEC 1  ")])
            .unwrap_err(),
    );
    assert!(
        err.starts_with("SQL 执行失败：SQL_EXECUTE_NONQUERY：SQLite 准备语句失败：")
            && err.ends_with("（语句：SELEC 1）"),
        "{err}"
    );
    // 标量浮点文本折不动（SqlMethods.kt:509-510）。
    assert_eq!(
        code_msg(port.sql_execute_scalar_float(&[s("m"), s("SELECT 'abc'")]).unwrap_err()),
        "SQL 标量查询错误：SQL_EXECUTE_SCALAR_FLOAT：首列不是数值（\"abc\"）（语句：SELECT 'abc'）"
    );

    // reader 文本折整数/浮点失败（SqlMethods.kt:238-252）。
    assert_eq!(
        port.sql_execute_reader(&[s("m"), s("SELECT 'abc'")]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(port.sql_reader_read(&[i(1)]).unwrap(), Value::Int(1));
    assert_eq!(
        code_msg(port.sql_reader_get_long(&[i(1), i(0)]).unwrap_err()),
        "函数 SQL_READER_GET_LONG：第 1 列不是数值（\"abc\"）"
    );
    assert_eq!(
        code_msg(port.sql_reader_get_float(&[i(1), i(0)]).unwrap_err()),
        "函数 SQL_READER_GET_FLOAT：第 1 列不是数值（\"abc\"）"
    );
    // 越界列：readColumn 驱动错误 → readerFailure。
    let err = code_msg(port.sql_reader_get_string(&[i(1), i(5)]).unwrap_err());
    assert!(
        err.starts_with("函数 SQL_READER_GET_STRING：SQLite 读取失败：SQLite 读取列 5 失败："),
        "{err}"
    );

    // XML 族已实现：连接不存在时按 Kotlin 返回 0（SqlXmlMethods.kt:42-43 / :74-75）。
    // 详细断言见 xml_tests.rs。
    assert_eq!(
        port.sql_export_dt_xml(&[s("no-such-conn"), s("t"), s("s"), s("d")]).unwrap(),
        Value::Int(0)
    );
}

#[test]
fn file_database_write_root_seed_and_connection_open() {
    let base = temp_root("file");
    let seed = base.join("game");
    let write = seed.join("sql");
    std::fs::create_dir_all(&seed).unwrap();

    // 种子库：seed_root/plugins/seed.db 有 1 行。
    std::fs::create_dir_all(seed.join("plugins")).unwrap();
    {
        let conn = rusqlite::Connection::open(seed.join("plugins/seed.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE s(v INTEGER); INSERT INTO s VALUES (1);",
        )
        .unwrap();
    }

    let mut port = RustSqlitePort::new(&seed, &write);
    // Data Source 相对路径落到 write_root，并首次从 seed 复制（SqlitePathLayout.kt:85-100）。
    assert_eq!(
        port.sql_connect(&[s("db"), s("Data Source=plugins/seed.db")])
            .unwrap(),
        Value::Int(1)
    );
    assert!(write.join("plugins/seed.db").is_file());
    assert_eq!(
        port.sql_execute_scalar_long(&[s("db"), s("SELECT v FROM s")])
            .unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        port.sql_execute_nonquery(&[s("db"), s("INSERT INTO s VALUES (2)")])
            .unwrap(),
        Value::Int(1)
    );
    assert_eq!(port.sql_disconnect(&[s("db")]).unwrap(), Value::Int(1));
    // 重连（同名幂等重开）读到已写入的 2 行。
    assert_eq!(
        port.sql_connect(&[s("db"), s("plugins\\seed.db")]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        port.sql_execute_scalar_long(&[s("db"), s("SELECT count(*) FROM s")])
            .unwrap(),
        Value::Int(2)
    );
    port.sql_disconnect(&[s("db")]).unwrap();

    // SQL_CONNECTION_OPEN：写根下 <name>.db，WAL/NORMAL PRAGMA 后登记（SqlSession.kt:122-136）。
    assert_eq!(
        port.sql_connection_open(&[s("fresh")]).unwrap(),
        Value::Int(1)
    );
    assert!(write.join("fresh.db").is_file());
    assert_eq!(
        port.sql_execute_nonquery(&[s("fresh"), s("CREATE TABLE f(v TEXT)")])
            .unwrap(),
        Value::Int(0)
    );
    assert_eq!(
        port.sql_p_execute_nonquery(&[s("fresh"), s("INSERT INTO f VALUES (@0)"), s("ok")])
            .unwrap(),
        Value::Int(1)
    );
    port.sql_disconnect(&[s("fresh")]).unwrap();
    assert_eq!(
        port.sql_connection_open(&[s("fresh")]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        port.sql_execute_scalar_string(&[s("fresh"), s("SELECT v FROM f")])
            .unwrap(),
        Value::Str(ErbStr::from_str("ok"))
    );

    // 越出写根：错误包成「打开失败」（SqlMethods.kt:110-116）。
    let err = code_msg(
        port.sql_connect(&[s("esc"), s("Data Source=../../esc.db")])
            .unwrap_err(),
    );
    assert!(
        err.starts_with("函数 SQL_CONNECT：数据库连接 \"esc\" 打开失败：SQLite 数据源越出写根：../../esc.db -> "),
        "{err}"
    );
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn file_connection_enables_mmap_read_path() {
    let base = temp_root("mmap");
    let seed = base.join("game");
    let write = seed.join("sql");
    std::fs::create_dir_all(seed.join("plugins")).unwrap();
    {
        let conn = rusqlite::Connection::open(seed.join("plugins/seed.db")).unwrap();
        conn.execute_batch("CREATE TABLE t(v INTEGER); INSERT INTO t VALUES (1);")
            .unwrap();
    }
    let mut port = RustSqlitePort::new(&seed, &write);
    port.sql_connect(&[s("db"), s("Data Source=plugins/seed.db")]).unwrap();
    // mmap 是 best-effort 读路径优化：文件连接打开后 PRAGMA 回显非零映射上限。
    let mmap = port
        .sql_execute_scalar_long(&[s("db"), s("PRAGMA mmap_size")])
        .unwrap();
    assert!(
        matches!(mmap, Value::Int(n) if n > 0),
        "文件连接应启用 mmap 读路径，实际 {mmap:?}"
    );
    // 语义不变：mmap 下文件库点查结果正确。
    assert_eq!(
        port.sql_execute_scalar_long(&[s("db"), s("SELECT v FROM t")]).unwrap(),
        Value::Int(1)
    );
    port.sql_disconnect(&[s("db")]).unwrap();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn from_game_root_uses_game_root_sql() {
    let root = temp_root("gameroot");
    let port = RustSqlitePort::from_game_root(&root);
    assert!(port.write_root().ends_with("sql"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn reader_handle_survives_disconnect_and_reopen_until_closed() {
    let root = temp_root("reader-retire");
    let mut port = RustSqlitePort::new(&root, root.join("sql"));
    assert_eq!(port.sql_connection_open(&[s("live")]).unwrap(), Value::Int(1));
    port.sql_execute_nonquery(&[s("live"), s("CREATE TABLE t(v INTEGER)")])
        .unwrap();
    port.sql_execute_nonquery(&[s("live"), s("INSERT INTO t VALUES (1), (2), (3)")])
        .unwrap();
    assert_eq!(
        port.sql_execute_reader(&[s("live"), s("SELECT v FROM t ORDER BY v")])
            .unwrap(),
        Value::Int(1)
    );
    assert_eq!(port.sql_reader_read(&[i(1)]).unwrap(), Value::Int(1));
    assert_eq!(port.sql_reader_get_long(&[i(1), i(0)]).unwrap(), Value::Int(1));

    // 断开只摘除活跃连接；旧 reader 仍持有原连接与已 prepare 的语句（SqlSession.kt:141-145）。
    assert_eq!(port.sql_disconnect(&[s("LIVE")]).unwrap(), Value::Int(1));
    assert_eq!(port.sql_reader_get_long(&[i(1), i(0)]).unwrap(), Value::Int(1));
    assert_eq!(port.sql_reader_read(&[i(1)]).unwrap(), Value::Int(1));
    assert_eq!(port.sql_reader_get_long(&[i(1), i(0)]).unwrap(), Value::Int(2));

    // 同名重开：新连接进入活跃表，新 reader 句柄单调递增；旧句柄仍路由到退役的原连接。
    assert_eq!(port.sql_connection_open(&[s("live")]).unwrap(), Value::Int(1));
    assert_eq!(
        port.sql_execute_scalar_long(&[s("live"), s("SELECT COUNT(*) FROM t")])
            .unwrap(),
        Value::Int(3)
    );
    assert_eq!(
        port.sql_execute_reader(&[s("live"), s("SELECT 99")]).unwrap(),
        Value::Int(2)
    );
    assert_eq!(port.sql_reader_read(&[i(2)]).unwrap(), Value::Int(1));
    assert_eq!(port.sql_reader_get_long(&[i(2), i(0)]).unwrap(), Value::Int(99));
    assert_eq!(port.sql_reader_get_long(&[i(1), i(0)]).unwrap(), Value::Int(2));
    assert_eq!(port.sql_reader_read(&[i(1)]).unwrap(), Value::Int(1));
    assert_eq!(port.sql_reader_get_long(&[i(1), i(0)]).unwrap(), Value::Int(3));

    // 显式 CLOSE 才让旧句柄失效；关闭幂等返回 1。
    assert_eq!(port.sql_reader_close(&[i(1)]).unwrap(), Value::Int(1));
    assert_eq!(port.sql_reader_close(&[i(1)]).unwrap(), Value::Int(1));
    assert_eq!(port.sql_reader_read(&[i(1)]).unwrap(), Value::Int(0));
    let err = code_msg(port.sql_reader_get_long(&[i(1), i(0)]).unwrap_err());
    assert!(err.contains("无效的 Reader ID：1"), "{err}");

    // close_all 同时清空活跃与退役连接及其 reader。
    assert_eq!(
        port.sql_execute_reader(&[s("live"), s("SELECT 7")]).unwrap(),
        Value::Int(3)
    );
    assert_eq!(port.sql_reader_read(&[i(3)]).unwrap(), Value::Int(1));
    assert_eq!(port.sql_reader_get_long(&[i(3), i(0)]).unwrap(), Value::Int(7));
    port.close_all();
    assert_eq!(port.sql_reader_read(&[i(3)]).unwrap(), Value::Int(0));
    let err = code_msg(port.sql_reader_isnull(&[i(3), i(0)]).unwrap_err());
    assert!(err.contains("无效的 Reader ID：3"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn reader_column_index_out_of_i32_range_is_rejected_not_truncated() {
    let mut port = RustSqlitePort::new("seed", "write");
    assert_eq!(port.sql_connect(&[s("Mem")]).unwrap(), Value::Int(1));
    assert_eq!(
        port.sql_execute_reader(&[s("mEm"), s("SELECT 42, 7")]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(port.sql_reader_read(&[i(1)]).unwrap(), Value::Int(1));
    for raw in [4_294_967_297i64, 4_294_967_296, i64::MAX, i64::MIN] {
        let err = code_msg(port.sql_reader_get_long(&[i(1), i(raw)]).unwrap_err());
        assert!(
            err.contains("列下标越界") && err.contains(&raw.to_string()),
            "raw={raw} err={err}"
        );
        let err = code_msg(port.sql_reader_get_string(&[i(1), i(raw)]).unwrap_err());
        assert!(err.contains("列下标越界"), "raw={raw} err={err}");
    }
    // 范围内的列下标语义不变。
    assert_eq!(port.sql_reader_get_long(&[i(1), i(0)]).unwrap(), Value::Int(42));
    assert_eq!(port.sql_reader_get_long(&[i(1), i(1)]).unwrap(), Value::Int(7));
}
