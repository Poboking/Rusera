//! W17-L5 SQL 宿主端口 Session 接线点（不依赖 rusera-vm-sql，用最小 mock `SqlPort`）：
//! 1. 构造期 `Session::from_image_with_global_save_and_host` 的 `install_host` 闭包注入；
//! 2. 构造后 `Session::set_sql_port` 换绑。
//! 真实 `RustSqlitePort` 经 HostBundle 的端到端测试在 `rusera-vm-host/tests/w17_sql_host_inject.rs`。
//!
//! L2 realturn driver 已在 `rusera-realturn/src/driver.rs:391-410` 用同一闭包注入
//! `RustSqlitePort::from_game_root`，本测试锁定 Session 侧两个入口不回归。

use rusera_vm_exec::{
    FlatImage, FuncMeta, ProgramBuilder, Site, OP_PRINT, OP_RETURN, OP_WAIT_INPUT,
};
use rusera_vm_ports::host_state::SqlPort;
use rusera_vm_session::{Session, SessionOptions};
use rusera_vm_types::{ErbError, ErbStr, Value};

/// 最小 SQL 端口：只认 SQL_CONNECT，返回固定 7，证明 Session host 派发链路接通。
struct MockSql;

impl SqlPort for MockSql {
    fn invoke(&mut self, name: &str, _args: &[Option<Value>]) -> Result<Value, ErbError> {
        if name == "SQL_CONNECT" {
            Ok(Value::Int(7))
        } else {
            Err(ErbError::Code {
                kind: rusera_vm_types::CodeErrorKind::Unsupported,
                message: ErbStr::from_str("mock sql only handles SQL_CONNECT"),
                line: 0,
            })
        }
    }
}

fn wait_image() -> FlatImage {
    let mut b = ProgramBuilder::new();
    let form = b.template_form("hello-sql", &[]);
    let seven = b.int_const(7);
    b.add_func(FuncMeta {
        name: "SYSTEM_TITLE".to_string(),
        entry: 0,
        end: 3,
        local_int: 0,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    });
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form,
            newline: true,
            wait: false,
        },
    );
    b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.add_stmt(OP_RETURN, Site::Return { expr: seven });
    b.finish().expect("valid image")
}

#[test]
fn sql_port_injected_via_install_host_closure_is_reachable() {
    let mut session = Session::from_image_with_global_save_and_host(
        wait_image(),
        SessionOptions::default(),
        None,
        |host| host.set_sql_port(Some(Box::new(MockSql))),
    )
    .expect("session opens with host install");

    assert!(
        session.host().has_sql_port(),
        "install_host 闭包注入后端口在位"
    );
    let out = session
        .host_mut()
        .invoke_stateful_named(
            "SQL_CONNECT",
            &[
                Some(Value::Str(ErbStr::from_str("main"))),
                Some(Value::Str(ErbStr::from_str(":memory:"))),
            ],
        )
        .expect("SQL_CONNECT dispatched to injected port");
    assert_eq!(out, Value::Int(7));
}

#[test]
fn sql_port_rebind_after_construction_via_set_sql_port() {
    let mut session =
        Session::from_image(wait_image(), SessionOptions::default()).expect("session opens");
    assert!(!session.host().has_sql_port());

    session.set_sql_port(Some(Box::new(MockSql)));
    assert!(session.host().has_sql_port(), "set_sql_port 事后注入生效");

    let out = session
        .host_mut()
        .invoke_stateful_named(
            "SQL_CONNECT",
            &[
                Some(Value::Str(ErbStr::from_str("main"))),
                Some(Value::Str(ErbStr::from_str(":memory:"))),
            ],
        )
        .expect("dispatched");
    assert_eq!(out, Value::Int(7));

    session.set_sql_port(None);
    assert!(!session.host().has_sql_port());
}
