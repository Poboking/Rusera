//! 端口域（Sql/Entity/Sprite/Graphics）逐名分派与缺端口 Unsupported 的定向单测。
//!
//! 端口默认实现返回 Unsupported；本文件用 Fake 端口确认 handler 逐名落到对应方法，
//! 以及缺端口时给出端口名，不把未实现宿主语义伪装成成功。

use rusera_vm_builtins::stateful::{
    invoke_stateful_named, GRAPHICS_DISPATCHED_NAMES, Hosts, StatefulContext, StatefulState,
};
use rusera_vm_ports::host_state::{
    EntityPort, GraphicsPort, SqlPort, SpritePort,
};
use rusera_vm_types::{CodeErrorKind, ErbError, Value};

fn min_args(name: &str) -> usize {
    let id = rusera_vm_builtins::resolve_id(name).expect("live id");
    let row = rusera_vm_builtins::builtin_row(id).expect("live row");
    row.min_args.max(0) as usize
}

fn args_none(name: &str) -> Vec<Option<Value>> {
    vec![None; min_args(name)]
}

fn unsupported_msg(r: Result<Value, ErbError>) -> String {
    match r {
        Err(ErbError::Code { kind: CodeErrorKind::Unsupported, message, .. }) => message.to_string(),
        Err(other) => panic!("expected Unsupported, got {other:?}"),
        Ok(v) => panic!("expected Unsupported, got Ok({v:?})"),
    }
}

struct FakeSql {
    name: &'static str,
    arity: usize,
}
impl SqlPort for FakeSql {
    fn sql_connect(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        self.name = "SQL_CONNECT";
        self.arity = args.len();
        Ok(Value::Int(42))
    }
}

#[test]
fn sql_named_call_reaches_port_method() {
    let mut port = FakeSql { name: "", arity: 0 };
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(
        Hosts::builder().sql(&mut port as &mut dyn SqlPort).build(),
        &mut state,
    );
    let args = args_none("SQL_CONNECT");
    let r = invoke_stateful_named("SQL_CONNECT", &args, &mut ctx);
    assert_eq!(matches!(r, Ok(Value::Int(42))), true, "{r:?}");
    drop(ctx);
    assert_eq!(port.name, "SQL_CONNECT");
    assert_eq!(port.arity, args.len());
}

#[test]
fn sql_default_port_is_unsupported_with_port_name() {
    struct DefaultSql;
    impl SqlPort for DefaultSql {}
    let mut port = DefaultSql;
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(
        Hosts::builder().sql(&mut port as &mut dyn SqlPort).build(),
        &mut state,
    );
    let args = args_none("SQL_CONNECT");
    let m = unsupported_msg(invoke_stateful_named("SQL_CONNECT", &args, &mut ctx));
    assert!(m.contains("SQL_CONNECT") && m.contains("SqlPort"), "{m}");
}

#[test]
fn missing_port_names_match_domain() {
    let cases = [
        ("ENTITY_CREATE", "EntityPort"),
        ("SPRITECREATE", "SpritePort"),
        ("CBGCLEAR", "GraphicsPort"),
    ];
    let mut state = StatefulState::new();
    for (name, port) in cases {
        let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
        let args = args_none(name);
        let m = unsupported_msg(invoke_stateful_named(name, &args, &mut ctx));
        assert!(m.contains(port), "{name}: {m}");
    }
}

struct FakeEntity { calls: usize }
impl EntityPort for FakeEntity {
    fn entity_create(&mut self, _args: &[Option<Value>]) -> Result<Value, ErbError> {
        self.calls += 1;
        Ok(Value::Int(7))
    }
}

#[test]
fn entity_named_method_dispatch() {
    let mut port = FakeEntity { calls: 0 };
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(
        Hosts::builder().entity(&mut port as &mut dyn EntityPort).build(),
        &mut state,
    );
    let args = args_none("ENTITY_CREATE");
    let r = invoke_stateful_named("ENTITY_CREATE", &args, &mut ctx);
    assert!(matches!(r, Ok(Value::Int(7))), "{r:?}");
    drop(ctx);
    assert_eq!(port.calls, 1);
}

struct FakeSprite { calls: usize }
impl SpritePort for FakeSprite {
    fn spritecreate(&mut self, _args: &[Option<Value>]) -> Result<Value, ErbError> {
        self.calls += 1;
        Ok(Value::Int(8))
    }
}

#[test]
fn sprite_named_method_dispatch() {
    let mut port = FakeSprite { calls: 0 };
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(
        Hosts::builder().sprite(&mut port as &mut dyn SpritePort).build(),
        &mut state,
    );
    let args = args_none("SPRITECREATE");
    let r = invoke_stateful_named("SPRITECREATE", &args, &mut ctx);
    assert!(matches!(r, Ok(Value::Int(8))), "{r:?}");
    drop(ctx);
    assert_eq!(port.calls, 1);
}

struct FakeGraphics { calls: usize }
impl GraphicsPort for FakeGraphics {
    fn cbgclear(&mut self, _args: &[Option<Value>]) -> Result<Value, ErbError> {
        self.calls += 1;
        Ok(Value::Int(9))
    }
}

#[test]
fn graphics_named_method_dispatch() {
    let mut port = FakeGraphics { calls: 0 };
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(
        Hosts::builder().graphics(&mut port as &mut dyn GraphicsPort).build(),
        &mut state,
    );
    let args = args_none("CBGCLEAR");
    let r = invoke_stateful_named("CBGCLEAR", &args, &mut ctx);
    assert!(matches!(r, Ok(Value::Int(9))), "{r:?}");
    drop(ctx);
    assert_eq!(port.calls, 1);
}

#[test]
fn every_port_domain_name_routes_to_port_or_unsupported() {
    for name in [
        "ENTITY_CREATE", "SPRITECREATE", "CBGCLEAR",
        "CHKFONT", "GETANIMETIMER", "RESUMETEXTBOX", "GDRAWG",
    ] {
        let mut state = StatefulState::new();
        let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
        let args = args_none(name);
        let m = unsupported_msg(invoke_stateful_named(name, &args, &mut ctx));
        assert!(m.contains("端口"), "{name}: {m}");
    }
}

#[test]
fn all_graphics_dispatched_names_missing_port_without_host() {
    // 放行面 = HostGraphicsState 真实实现的 30 个注册名（GRAPHICS_DISPATCHED_NAMES）。
    // 默认 Hosts 不注入 GraphicsPort：每个名字都必须在取端口那一拍报
    // Unsupported（含 "GraphicsPort"），证明放行不等于假成功。
    // COLOR_FROMNAME 已回归 Pure；14 个仅 trait 默认 Unsupported 的名字已收出。
    assert_eq!(GRAPHICS_DISPATCHED_NAMES.len(), 30);
    for name in GRAPHICS_DISPATCHED_NAMES {
        let id = rusera_vm_builtins::resolve_id(name).expect("live id");
        let row = rusera_vm_builtins::builtin_row(id).expect("live row");
        let mut n = row.min_args.max(0) as usize;
        if row.omit_start >= 0 {
            n = n.max(row.omit_start as usize);
        }
        if row.max_args >= 0 {
            n = n.min(row.max_args as usize);
        }
        let args = vec![None; n];
        let mut state = StatefulState::new();
        let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
        let m = unsupported_msg(invoke_stateful_named(name, &args, &mut ctx));
        assert!(m.contains("GraphicsPort"), "{name}: {m}");
    }
}
