//! W24-L4 真实像素 SpritePort 后端端到端定向测试。
//!
//! 经 `HostBundle::invoke_stateful_named`（与 exec 调用门同一条分派链）验证：
//! 1. GCREATE/GSETCOLOR 程序构造小图 → SPRITECREATE 路由到共享像素池真实建精灵，
//!    SPRITEGETCOLOR 读回真实 ARGB（非哨兵）；越界/缺失/重名/缺素材/非法矩形走官方失败路径；
//! 2. SPRITEANIMECREATE/ADDFRAME/FRAME 真实帧序列，非动画精灵 ADDDFRAME 报 CodeEE，
//!    SPRITEDISPOSEALL 按静态+动画总数清空。
//!
//! 不调用图片生成；像素全部由 GCREATE+GSETCOLOR 程序构造（契约允许的最小 fixture）。
//! 语义锚见 `rusera-vm-host/src/sprite.rs` 文件头。

use rusera_vm_host::HostBundle;
use rusera_vm_types::{ErbError, ErbStr, Value};

fn s(text: &str) -> Option<Value> {
    Some(Value::Str(ErbStr::from_str(text)))
}
fn i(v: i64) -> Option<Value> {
    Some(Value::Int(v))
}

/// 程序构造 4x4 缓冲：(0,0)=红、(1,1)=蓝，其余 0。
fn make_red_blue_buffer(h: &mut HostBundle, gid: i64) {
    assert_eq!(
        h.invoke_stateful_named("GCREATE", &[i(gid), i(4), i(4)]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        h.invoke_stateful_named("GSETCOLOR", &[i(gid), i(0xFFFF_0000), i(0), i(0)]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        h.invoke_stateful_named("GSETCOLOR", &[i(gid), i(0xFF00_00FF), i(1), i(1)]).unwrap(),
        Value::Int(1)
    );
}

#[test]
fn spritecreate_reads_real_pixels_and_official_fail_paths() {
    let mut h = HostBundle::new();
    make_red_blue_buffer(&mut h, 1);

    // SPRITECREATE 2 参：按 gId 取共享池父图，真实建精灵返 1。
    assert_eq!(
        h.invoke_stateful_named("SPRITECREATE", &[s("S"), i(1)]).unwrap(),
        Value::Int(1)
    );
    // SPRITEGETCOLOR 读回真实像素（ARGB），不是哨兵。
    assert_eq!(
        h.invoke_stateful_named("SPRITEGETCOLOR", &[s("S"), i(0), i(0)]).unwrap(),
        Value::Int(0xFFFF_0000)
    );
    assert_eq!(
        h.invoke_stateful_named("SPRITEGETCOLOR", &[s("S"), i(1), i(1)]).unwrap(),
        Value::Int(0xFF00_00FF)
    );
    // 未写像素为 0（真实缓冲初值）。
    assert_eq!(
        h.invoke_stateful_named("SPRITEGETCOLOR", &[s("S"), i(3), i(3)]).unwrap(),
        Value::Int(0)
    );
    // 目标尺寸越界 → -1（C# :6764-6772）。
    assert_eq!(
        h.invoke_stateful_named("SPRITEGETCOLOR", &[s("S"), i(99), i(0)]).unwrap(),
        Value::Int(-1)
    );
    // 缺失精灵 → -1（C# :6759-6763）。
    assert_eq!(
        h.invoke_stateful_named("SPRITEGETCOLOR", &[s("NOPE"), i(0), i(0)]).unwrap(),
        Value::Int(-1)
    );
    // 重名已建 → 0（C# :7027-7031）。
    assert_eq!(
        h.invoke_stateful_named("SPRITECREATE", &[s("S"), i(1)]).unwrap(),
        Value::Int(0)
    );
    // 源图形未创建（gId 不存在）→ 0（C# :7032-7036）。
    assert_eq!(
        h.invoke_stateful_named("SPRITECREATE", &[s("MISS"), i(99)]).unwrap(),
        Value::Int(0)
    );
    // 源矩形完全在父图外 → CodeEE（C# :7044-7047）。
    assert!(h
        .invoke_stateful_named(
            "SPRITECREATE",
            &[s("BAD"), i(1), i(100), i(0), i(10), i(10)]
        )
        .is_err());

    // SPRITEDISPOSEALL 清掉 1 个静态精灵，返计数 1；清空后同名可重建。
    assert_eq!(
        h.invoke_stateful_named("SPRITEDISPOSEALL", &[i(1)]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        h.invoke_stateful_named("SPRITECREATE", &[s("S"), i(1)]).unwrap(),
        Value::Int(1)
    );
    // 父图 GDISPOSE 后精灵 !IsCreated → SPRITEGETCOLOR 返 -1（C# :7780-7784）。
    assert_eq!(
        h.invoke_stateful_named("GDISPOSE", &[i(1)]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        h.invoke_stateful_named("SPRITEGETCOLOR", &[s("S"), i(0), i(0)]).unwrap(),
        Value::Int(-1)
    );
    assert_eq!(
        h.invoke_stateful_named("SPRITEDISPOSEALL", &[i(1)]).unwrap(),
        Value::Int(1)
    );
}

/// 回归：唯一精灵表让动画精灵的纯状态名、CBG 层与 GDRAWSPRITE 都可见（L07-P1-1 / P1-2）。
#[test]
fn sprite_anime_shares_one_table_with_state_queries_and_cbg() {
    let mut h = HostBundle::new();
    make_red_blue_buffer(&mut h, 2);
    assert_eq!(
        h.invoke_stateful_named("SPRITEANIMECREATE", &[s("Anim"), i(8), i(16)]).unwrap(),
        Value::Int(1)
    );
    // 7 个纯状态名从同一张表读/改。
    assert_eq!(h.invoke_stateful_named("SPRITECREATED", &[s("ANIM")]).unwrap(), Value::Int(1));
    assert_eq!(h.invoke_stateful_named("SPRITEWIDTH", &[s("ANIM")]).unwrap(), Value::Int(8));
    assert_eq!(h.invoke_stateful_named("SPRITEHEIGHT", &[s("ANIM")]).unwrap(), Value::Int(16));
    assert_eq!(h.invoke_stateful_named("SPRITEPOSX", &[s("ANIM")]).unwrap(), Value::Int(0));
    assert_eq!(h.invoke_stateful_named("SPRITEPOSY", &[s("ANIM")]).unwrap(), Value::Int(0));
    assert_eq!(
        h.invoke_stateful_named("SPRITEMOVE", &[s("Anim"), i(3), i(4)]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(h.invoke_stateful_named("SPRITEPOSX", &[s("Anim")]).unwrap(), Value::Int(3));
    assert_eq!(h.invoke_stateful_named("SPRITEPOSY", &[s("Anim")]).unwrap(), Value::Int(4));
    assert_eq!(
        h.invoke_stateful_named("SPRITESETPOS", &[s("Anim"), i(-2), i(7)]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(h.invoke_stateful_named("SPRITEPOSX", &[s("Anim")]).unwrap(), Value::Int(-2));
    assert_eq!(h.invoke_stateful_named("SPRITEPOSY", &[s("Anim")]).unwrap(), Value::Int(7));

    // 动画首帧可通过 GDRAWSPRITE 绘制；CBGSETSPRITE / CBGSETCIMG 识别同一表里的动画精灵。
    assert_eq!(
        h.invoke_stateful_named(
            "SPRITEANIMEADDFRAME",
            &[s("Anim"), i(2), i(0), i(0), i(4), i(4), i(1), i(2), i(100)]
        )
        .unwrap(),
        Value::Int(1)
    );
    assert_eq!(h.invoke_stateful_named("SPRITEANIMEFRAME", &[s("ANIM")]).unwrap(), Value::Int(1));
    assert_eq!(h.invoke_stateful_named("GCREATE", &[i(9), i(4), i(4)]).unwrap(), Value::Int(1));
    assert_eq!(
        h.invoke_stateful_named("GDRAWSPRITE", &[i(9), s("Anim")]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        h.invoke_stateful_named("CBGSETSPRITE", &[s("Anim"), i(1), i(2), i(3), i(4), i(5), i(128)]).unwrap(),
        Value::Int(1)
    );
    let layers = h.gfx_frame_snapshot();
    let layer = layers
        .iter()
        .find(|l| l.is_button == false && l.opacity == 128)
        .expect("CBG layer for anime sprite must be emitted");
    assert_eq!((layer.dst_w, layer.dst_h), (4, 5), "explicit layer size wins over sprite size");
    assert_eq!((layer.x, layer.y), (1, 2));
    assert_eq!(layer.id, 2);
    // SPRITEDISPOSE 清同一表 → 查询归 0、CBG 再设失败。
    assert_eq!(h.invoke_stateful_named("SPRITEDISPOSE", &[s("anim")]).unwrap(), Value::Int(1));
    assert_eq!(h.invoke_stateful_named("SPRITECREATED", &[s("ANIM")]).unwrap(), Value::Int(0));
    assert_eq!(
        h.invoke_stateful_named("CBGSETSPRITE", &[s("Anim")]).unwrap(),
        Value::Int(0)
    );
}

/// 回归：CBG 层 opacity/width/height/按钮属性不再在帧快照里丢失（L07-P2-1）。
#[test]
fn frame_snapshot_carries_cbg_opacity_size_and_button_attributes() {
    let mut h = HostBundle::new();
    make_red_blue_buffer(&mut h, 1);
    assert_eq!(h.invoke_stateful_named("SPRITECREATE", &[s("S"), i(1)]).unwrap(), Value::Int(1));
    assert_eq!(
        h.invoke_stateful_named("CBGSETSPRITE", &[s("S"), i(2), i(3), i(1), i(3), i(2), i(200)]).unwrap(),
        Value::Int(1)
    );
    let layers = h.gfx_frame_snapshot();
    let layer = layers.iter().find(|l| l.opacity == 200).expect("sprite layer with opacity 200");
    assert_eq!((layer.x, layer.y), (2, 3));
    assert_eq!((layer.dst_w, layer.dst_h), (3, 2));
    assert_eq!((layer.sx, layer.sy, layer.sw, layer.sh), (0, 0, 4, 4));
    assert!(!layer.is_button);
    // 按钮层属性透传。
    assert_eq!(
        h.invoke_stateful_named(
            "CBGSETBUTTONSPRITE",
            &[i(42), s("S"), s("S"), i(0), i(0), i(2), s("tip")]
        )
        .unwrap(),
        Value::Int(1)
    );
    let layers = h.gfx_frame_snapshot();
    let btn = layers.iter().find(|l| l.is_button).expect("button layer");
    assert_eq!(btn.button_value, 42);
    assert_eq!(btn.tooltip.as_deref(), Some("tip"));
    assert_eq!(btn.opacity, 255);
}

/// 回归：GCREATEFROMFILE 第 3 参在场但非整数必须 CodeEE，不能静默按 0（L07-P2-6）。
#[test]
fn gcreatefromfile_rejects_non_integer_is_relative() {
    let mut h = HostBundle::new();
    let err = h
        .invoke_stateful_named("GCREATEFROMFILE", &[i(1), s("x.png"), s("not-an-int")])
        .expect_err("non-integer isRelative must be CodeEE");
    let text = match err {
        ErbError::Code { message, .. } => String::from_utf16_lossy(message.units()),
        other => format!("{other:?}"),
    };
    assert!(text.contains("整数"), "{text}");
    // 缺席第 3 参仍按 0 处理（文件不存在走官方 0）。
    assert_eq!(
        h.invoke_stateful_named("GCREATEFROMFILE", &[i(1), s("definitely-missing-file.png")]).unwrap(),
        Value::Int(0)
    );
}

#[test]
fn sprite_anime_frames_real_sequence_and_dispose_count() {
    let mut h = HostBundle::new();
    make_red_blue_buffer(&mut h, 2);

    // SPRITEANIMECREATE 建动画槽；重名 0；非法边长 CodeEE（C# :7497-7513）。
    assert_eq!(
        h.invoke_stateful_named("SPRITEANIMECREATE", &[s("A"), i(8), i(8)]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        h.invoke_stateful_named("SPRITEANIMECREATE", &[s("A"), i(8), i(8)]).unwrap(),
        Value::Int(0)
    );
    assert!(h
        .invoke_stateful_named("SPRITEANIMECREATE", &[s("B"), i(0), i(8)])
        .is_err());
    assert!(h
        .invoke_stateful_named("SPRITEANIMECREATE", &[s("C"), i(9000), i(8)])
        .is_err());

    // ADDDFRAME 两帧（9 参：名,gid,x,y,w,h,ox,oy,delay）。
    let frame = |ox: i64, oy: i64, delay: i64| {
        vec![
            s("A"),
            i(2),
            i(0),
            i(0),
            i(4),
            i(4),
            i(ox),
            i(oy),
            i(delay),
        ]
    };
    assert_eq!(
        h.invoke_stateful_named("SPRITEANIMEADDFRAME", &frame(0, 0, 100)).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        h.invoke_stateful_named("SPRITEANIMEFRAME", &[s("A")]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        h.invoke_stateful_named("SPRITEANIMEADDFRAME", &frame(0, 0, 200)).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        h.invoke_stateful_named("SPRITEANIMEFRAME", &[s("A")]).unwrap(),
        Value::Int(2)
    );
    // 动画缺失 → 0（C# :7550-7553）。
    assert_eq!(
        h.invoke_stateful_named(
            "SPRITEANIMEADDFRAME",
            &[s("MISS"), i(2), i(0), i(0), i(4), i(4), i(0), i(0), i(100)]
        )
        .unwrap(),
        Value::Int(0)
    );
    // 动画精灵不支持 SPRITEGETCOLOR → CodeEE（Kotlin SpriteAnimeFrameMethod 同域口径）。
    assert!(h
        .invoke_stateful_named("SPRITEGETCOLOR", &[s("A"), i(0), i(0)])
        .is_err());

    // 静态精灵存在时，对其 ADDDFRAME → CodeEE（官方 NRE 的端口化，不静默）。
    assert_eq!(
        h.invoke_stateful_named("SPRITECREATE", &[s("ST"), i(2)]).unwrap(),
        Value::Int(1)
    );
    assert!(h
        .invoke_stateful_named(
            "SPRITEANIMEADDFRAME",
            &[s("ST"), i(2), i(0), i(0), i(4), i(4), i(0), i(0), i(100)]
        )
        .is_err());

    // 再建一个动画 B；DISPOSEALL 计数 = 动画 A(1) + 静态 ST(1) + 动画 B(1) = 3。
    assert_eq!(
        h.invoke_stateful_named("SPRITEANIMECREATE", &[s("B"), i(8), i(8)]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        h.invoke_stateful_named("SPRITEDISPOSEALL", &[i(1)]).unwrap(),
        Value::Int(3)
    );
    // 清空后帧数归 0，同名动画可重建。
    assert_eq!(
        h.invoke_stateful_named("SPRITEANIMEFRAME", &[s("A")]).unwrap(),
        Value::Int(0)
    );
    assert_eq!(
        h.invoke_stateful_named("SPRITEANIMECREATE", &[s("A"), i(8), i(8)]).unwrap(),
        Value::Int(1)
    );
}

#[test]
fn sprite_int_arguments_reject_non_int32_values_before_arithmetic() {
    let mut h = HostBundle::new();
    make_red_blue_buffer(&mut h, 3);
    for (name, bad_size) in [
        ("I64MIN", i64::MIN),
        ("I64MAX", i64::MAX),
        ("I32MIN", i64::from(i32::MIN)),
    ] {
        let args = [
            s(name),
            i(3),
            i(0),
            i(0),
            i(4),
            i(4),
            i(0),
            i(0),
            i(bad_size),
            i(2),
        ];
        let err = h
            .invoke_stateful_named("SPRITECREATE", &args)
            .expect_err("overflowing destination size must be CodeEE");
        let text = match err {
            ErbError::Code { message, .. } => String::from_utf16_lossy(message.units()),
            other => format!("{other:?}"),
        };
        assert!(text.contains("Int"), "{text}");
    }
    assert!(h
        .invoke_stateful_named("SPRITECREATE", &[s("OK"), i(3), i(0), i(0), i(4), i(4), i(0), i(0), i(2), i(-2)])
        .is_ok());
    assert_eq!(
        h.invoke_stateful_named("SPRITEANIMECREATE", &[s("A"), i(8), i(8)]).unwrap(),
        Value::Int(1)
    );
    for bad in [i64::MAX, i64::MIN, i64::from(i32::MAX) + 1] {
        let args = [s("A"), i(3), i(0), i(0), i(4), i(4), i(bad), i(0), i(100)];
        assert!(
            h.invoke_stateful_named("SPRITEANIMEADDFRAME", &args).is_err(),
            "offset {bad} must be rejected as out of Int32 range"
        );
    }
    assert_eq!(
        h.invoke_stateful_named("SPRITEANIMEFRAME", &[s("A")]).unwrap(),
        Value::Int(0)
    );
}
