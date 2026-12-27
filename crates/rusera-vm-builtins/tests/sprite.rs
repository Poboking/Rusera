//! W22-L2 SPRITECREATED 增量定向测试。
//!
//! 无渲染宿主时 `Hosts::default()` 不注入 `SpritePort`，sprite 域回退到
//! `StatefulState` 内的最小内存台账：缺失/未创建按 C# 锚返 0（真实状态查询，
//! 非硬编码白名单）；图像依赖的 SPRITECREATE 仍 fail-closed 报缺端口，不伪造成功。
//! 状态迁移（MOVE/SETPOS/DISPOSE）的白盒断言见 `src/stateful/sprite.rs` 单测。
use rusera_vm_builtins::stateful::{
    invoke_stateful_named, Hosts, StatefulContext, StatefulState,
};
use rusera_vm_types::{ErbError, ErbStr, Value};

fn s(text: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(text)))
}
fn i(v: i64) -> Option<Value> {
    Some(Value::Int(v))
}

fn err_text(e: ErbError) -> String {
    match e {
        ErbError::Code { message, .. } => String::from_utf16_lossy(message.units()),
        other => format!("{other:?}"),
    }
}

#[test]
fn sprite_default_ledger_missing_slots_and_fail_closed() {
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(Hosts::default(), &mut state);

    // 缺失精灵：查询族一律 0（C# FunctionMethodCreator.cs:6690-6700）。
    for name in [
        "SPRITECREATED",
        "SPRITEWIDTH",
        "SPRITEHEIGHT",
        "SPRITEPOSX",
        "SPRITEPOSY",
    ] {
        let r = invoke_stateful_named(name, &[s("NO_SUCH_SPRITE")], &mut ctx);
        assert_eq!(r.unwrap_or_else(|e| panic!("{name} should return 0: {e:?}")), Value::Int(0));
    }

    // 缺失精灵上的变更族：MOVE/SETPOS/DISPOSE 一律 0（C# :6723-6726、:7087-7090）。
    assert_eq!(
        invoke_stateful_named("SPRITEMOVE", &[s("NO_SUCH"), i(1), i(1)], &mut ctx).unwrap(),
        Value::Int(0)
    );
    assert_eq!(
        invoke_stateful_named("SPRITESETPOS", &[s("NO_SUCH"), i(1), i(1)], &mut ctx).unwrap(),
        Value::Int(0)
    );
    assert_eq!(
        invoke_stateful_named("SPRITEDISPOSE", &[s("NO_SUCH")], &mut ctx).unwrap(),
        Value::Int(0)
    );

    // arity：SPRITECREATED 必须恰好 1 参（活注册表 min=max=1）。
    assert!(invoke_stateful_named("SPRITECREATED", &[], &mut ctx).is_err());

    // SPRITECREATE 依赖图像解码宿主：台账不伪造创建，trait 默认报 SpritePort 未注入。
    let err = invoke_stateful_named("SPRITECREATE", &[s("G"), i(1)], &mut ctx)
        .expect_err("SPRITECREATE without image host must fail closed");
    let msg = err_text(err);
    assert!(msg.contains("SpritePort"), "expected SpritePort unsupported, got: {msg}");
}

#[test]
fn sprite_ledger_query_does_not_merge_lone_surrogate_names() {
    let mut state = StatefulState::new();
    let mut ctx = StatefulContext::new(Hosts::default(), &mut state);
    let hi = Some(Value::Str(ErbStr::from_units(&[0xD800])));
    assert_eq!(
        invoke_stateful_named("SPRITECREATED", &[hi], &mut ctx).unwrap(),
        Value::Int(0)
    );
}
