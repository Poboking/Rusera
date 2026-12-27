//! W23-L5 `HostBundle.sprite` 注入与 headless 最小精灵后端定向测试。
//!
//! 锁定：
//! 1. 默认 headless `HostSprite` 在无像素/缺素材时走官方失败路径（SPRITECREATE→0、
//!    SPRITEGETCOLOR→-1、ADDDFRAME→0），不伪造图像；SPRITEANIMECREATE 元数据可真实建槽；
//! 2. `set_sprite_port` 注入覆盖 + `None` 回退 builtins 台账（图像族 fail-closed）；
//! 3. SPRITEDISPOSEALL 清空动画槽并返清除数（C# AppContents.cs:66-78）。
//!
//! 语义锚见 `rusera-vm-host/src/sprite.rs` 文件头。

use rusera_vm_host::HostBundle;
use rusera_vm_ports::host_state::SpritePort;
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

/// 仅覆写 SPRITECREATE 的注入桩：证明 HostBundle 注入面直达端口。
struct FakeCreateSprite;
impl SpritePort for FakeCreateSprite {
    fn spritecreate(&mut self, _args: &[Option<Value>]) -> Result<Value, ErbError> {
        Ok(Value::Int(7))
    }
}

#[test]
fn default_headless_backend_official_fail_paths() {
    let mut h = HostBundle::new();
    assert!(h.has_sprite_port(), "HostBundle 默认装 headless 精灵后端");

    // SPRITECREATE 2/6/8/10 参：无图形句柄源 → 官方失败返 0（C# :7032-7036），不造假成功。
    for args in [
        vec![s("G"), i(1)],
        vec![s("G"), i(1), i(0), i(0), i(10), i(10)],
        vec![s("G"), i(1), i(0), i(0), i(10), i(10), i(0), i(0)],
        vec![s("G"), i(1), i(0), i(0), i(10), i(10), i(0), i(0), i(10), i(10)],
    ] {
        let r = h.invoke_stateful_named("SPRITECREATE", &args);
        assert_eq!(r.unwrap_or_else(|e| panic!("SPRITECREATE 应返 0: {e:?}")), Value::Int(0));
    }
    // 空名 → 0（C# :7023-7026）。
    assert_eq!(
        h.invoke_stateful_named("SPRITECREATE", &[s(""), i(1)]).unwrap(),
        Value::Int(0)
    );

    // SPRITEGETCOLOR 无像素 → -1（C# :6759-6763）。
    assert_eq!(
        h.invoke_stateful_named("SPRITEGETCOLOR", &[s("G"), i(0), i(0)]).unwrap(),
        Value::Int(-1)
    );

    // 空台账 SPRITEDISPOSEALL → 0。
    assert_eq!(
        h.invoke_stateful_named("SPRITEDISPOSEALL", &[i(1)]).unwrap(),
        Value::Int(0)
    );

    // SPRITEANIMECREATE 纯元数据：合法 w/h 建槽返 1；重名返 0；越界 CodeEE。
    assert_eq!(
        h.invoke_stateful_named("SPRITEANIMECREATE", &[s("A"), i(32), i(16)]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        h.invoke_stateful_named("SPRITEANIMECREATE", &[s("A"), i(32), i(16)]).unwrap(),
        Value::Int(0)
    );
    assert!(h
        .invoke_stateful_named("SPRITEANIMECREATE", &[s("B"), i(0), i(16)])
        .is_err());
    assert!(h
        .invoke_stateful_named("SPRITEANIMECREATE", &[s("C"), i(9000), i(16)])
        .is_err());

    // SPRITEANIMEADDFRAME：动画存在但无图形像素源 → 0（C# :7559-7563）。
    let add_frame = vec![
        s("A"),
        i(1),
        i(0), i(0), i(10), i(10),
        i(0), i(0),
        i(100),
    ];
    assert_eq!(
        h.invoke_stateful_named("SPRITEANIMEADDFRAME", &add_frame).unwrap(),
        Value::Int(0)
    );
    // 动画缺失 → 0（C# :7550-7553）。
    assert_eq!(
        h.invoke_stateful_named("SPRITEANIMEADDFRAME", &[
            s("MISSING"), i(1), i(0), i(0), i(10), i(10), i(0), i(0), i(100)
        ])
        .unwrap(),
        Value::Int(0)
    );

    // 8 个纯状态名经委托台账：缺失精灵一律 0（C# :6690-6700）。
    for name in [
        "SPRITECREATED",
        "SPRITEWIDTH",
        "SPRITEHEIGHT",
        "SPRITEPOSX",
        "SPRITEPOSY",
    ] {
        assert_eq!(
            h.invoke_stateful_named(name, &[s("NO_SUCH")]).unwrap(),
            Value::Int(0),
            "{name}"
        );
    }
}

#[test]
fn sprite_port_injection_override_and_removal() {
    let mut h = HostBundle::new();

    // 注入覆盖：SPRITECREATE 直达 FakeCreateSprite → 7。
    h.set_sprite_port(Some(Box::new(FakeCreateSprite)));
    assert!(h.has_sprite_port());
    assert_eq!(
        h.invoke_stateful_named("SPRITECREATE", &[s("G"), i(1)]).unwrap(),
        Value::Int(7)
    );

    // 卸下 → 回退 builtins 台账：图像族 trait 默认 fail-closed（消息点名 SpritePort），
    // 纯状态名仍由台账返回 0。
    h.set_sprite_port(None);
    assert!(!h.has_sprite_port());
    let err = h
        .invoke_stateful_named("SPRITECREATE", &[s("G"), i(1)])
        .expect_err("无注入端口时图像族 fail-closed");
    let msg = err_text(err);
    assert!(
        msg.contains("SpritePort"),
        "expected SpritePort unsupported, got: {msg}"
    );
    assert_eq!(
        h.invoke_stateful_named("SPRITECREATED", &[s("G")]).unwrap(),
        Value::Int(0)
    );
}

#[test]
fn spritedisposeall_clears_anime_slots() {
    let mut h = HostBundle::new();
    assert_eq!(
        h.invoke_stateful_named("SPRITEANIMECREATE", &[s("A"), i(32), i(16)]).unwrap(),
        Value::Int(1)
    );
    // 清空前：同名重建被拒（已存在）。
    assert_eq!(
        h.invoke_stateful_named("SPRITEANIMECREATE", &[s("A"), i(32), i(16)]).unwrap(),
        Value::Int(0)
    );
    // SPRITEDISPOSEALL 返清除数（1 个动画槽）。
    assert_eq!(
        h.invoke_stateful_named("SPRITEDISPOSEALL", &[i(1)]).unwrap(),
        Value::Int(1)
    );
    // 清空后同名可重建。
    assert_eq!(
        h.invoke_stateful_named("SPRITEANIMECREATE", &[s("A"), i(32), i(16)]).unwrap(),
        Value::Int(1)
    );
}
