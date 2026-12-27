//! sprite 域内建：逐名参数入口 + 端口方法分派。
//!
//! 参数个数由 `invoke_stateful` 统一按活注册表 `check_arity` 校验；逐名调用对应
//! `SpritePort` 方法。宿主显式注入 `SpritePort`（渲染宿主 GraphicsBuffer 桥接）时
//! 优先；未注入时回退到 [`SpriteLedger`]——内建自身状态里的最小内存精灵台账，对
//! SPRITECREATED / SPRITEWIDTH / SPRITEHEIGHT / SPRITEPOSX / SPRITEPOSY /
//! SPRITEMOVE / SPRITESETPOS / SPRITEDISPOSE 做真实读写（缺失/未创建按
//! C# `FunctionMethodCreator.cs:6690-6700`、`:6723-6739`、`:7087-7092` 返 0）。
//! 图像/像素/动画依赖的 SPRITECREATE / SPRITEGETCOLOR / SPRITEDISPOSEALL /
//! SPRITEANIMECREATE / SPRITEANIMEADDFRAME / SPRITEANIMEFRAME 六名已全部列入放行面
//! [`DISPATCHED_NAMES`]；宿主注入真实 `SpritePort` 后端（默认 `HostSprite`）时由其接管，
//! 未注入端口时 builtins 层报 missing_port，端口实例未覆写的方法走 trait 默认错误，绝不假成功。
use std::collections::HashMap;

use crate::stateful::{req_int, req_str, StatefulContext};
use rusera_vm_ports::host_state::SpritePort;
use rusera_vm_text::upper_units;
use rusera_vm_types::{ErbError, ErbStr, Value};

/// Sprite 域放行名（与 `stateful::is_implemented` 的 Sprite 放行面同源）。
///
/// - 8 个纯状态名（CREATED/WIDTH/HEIGHT/POSX/POSY/MOVE/SETPOS/DISPOSE）由
///   [`SpriteLedger`] 状态机真实读写；
/// - 6 个像素/动画名（SPRITECREATE/SPRITEGETCOLOR/SPRITEDISPOSEALL/
///   SPRITEANIMECREATE/SPRITEANIMEADDFRAME/SPRITEANIMEFRAME）已列入放行（W24-L4），
///   转发给注入的 `SpritePort`（默认 `HostSprite`）；无注入端口时 builtins 报 missing_port，
///   `SpriteLedger` 未覆写的方法走 trait 默认 Unsupported，绝不假成功。
pub const DISPATCHED_NAMES: &[&str] = &[
    "SPRITECREATED",
    "SPRITEWIDTH",
    "SPRITEHEIGHT",
    "SPRITEPOSX",
    "SPRITEPOSY",
    "SPRITEMOVE",
    "SPRITESETPOS",
    "SPRITEDISPOSE",
    "SPRITECREATE",
    "SPRITEGETCOLOR",
    "SPRITEDISPOSEALL",
    "SPRITEANIMECREATE",
    "SPRITEANIMEADDFRAME",
    "SPRITEANIMEFRAME",
];

#[derive(Clone, Debug, Default)]
struct SpriteRecord {
    created: bool,
    width: i64,
    height: i64,
    pos_x: i64,
    pos_y: i64,
}

/// headless/无渲染宿主时的最小真实精灵台账：name(大写) → 创建态/尺寸/位置。
///
/// 键归一化对齐 C# `AppContents.GetSprite` 的 `ToUpper(InvariantCulture)`
/// （`AppContents.cs:45`）与 Kotlin `SpritePool` 的 `name.uppercase()` 存储
/// （`GraphicsMethods.kt:804`）。SPRITECREATE 的图像解码属渲染宿主职责，台账不
/// 伪造创建；渲染宿主接线点 = 经 `Hosts::sprite()` / Builder 注入 `SpritePort`（见交付报告）。
#[derive(Default)]
pub struct SpriteLedger {
    /// Uppercased UTF-16 code units. Keeping units preserves lone surrogates
    /// instead of collapsing distinct names to U+FFFD.
    sprites: HashMap<Vec<u16>, SpriteRecord>,
}

impl SpriteLedger {
    fn key(name: &ErbStr) -> Vec<u16> {
        upper_units(name.units())
    }

    fn created_record(&self, key: &[u16]) -> Option<&SpriteRecord> {
        self.sprites.get(key).filter(|r| r.created)
    }

    /// 清空台账全部精灵记录，返回清除条数（`SPRITEDISPOSEALL` 委托用；
    /// C# `AppContents.SpriteDisposeAll` 的计数口径见 `AppContents.cs:66-78`）。
    pub fn clear_all(&mut self) -> i64 {
        let n = self.sprites.len() as i64;
        self.sprites.clear();
        n
    }

    /// 宿主真实像素后端在 SPRITECREATE 成功后回填创建态（供 8 个纯状态名委托读取）。
    ///
    /// 键由宿主按 `AppContents.GetSprite` 的大写口径归一；`width/height` 取
    /// `DestBaseSize`、`pos_x/pos_y` 取 `DestBasePosition`（C# `FunctionMethodCreator.cs:7037-7068`）。
    /// 台账只存状态机字段，不持有像素；像素归宿主 `SpritePort` 后端。
    pub fn insert_created(
        &mut self,
        key: &str,
        width: i64,
        height: i64,
        pos_x: i64,
        pos_y: i64,
    ) {
        self.sprites.insert(
            key.encode_utf16().collect(),
            SpriteRecord {
                created: true,
                width,
                height,
                pos_x,
                pos_y,
            },
        );
    }
}

impl SpritePort for SpriteLedger {
    // SPRITECREATED：缺失/未创建 → 0，否则 1（C# FunctionMethodCreator.cs:6689-6696；
    // Kotlin GraphicsMethods.kt:814-816）。
    fn spritecreated(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let key = Self::key(req_str(args, 0, "SPRITECREATED")?);
        Ok(Value::Int(if self.created_record(&key).is_some() {
            1
        } else {
            0
        }))
    }

    // SPRITEWIDTH/HEIGHT/POSX/POSY：缺失/未创建 → 0（C# :6697-6700；Kotlin :817-820）。
    fn spritewidth(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let key = Self::key(req_str(args, 0, "SPRITEWIDTH")?);
        Ok(Value::Int(
            self.created_record(&key).map(|r| r.width).unwrap_or(0),
        ))
    }

    fn spriteheight(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let key = Self::key(req_str(args, 0, "SPRITEHEIGHT")?);
        Ok(Value::Int(
            self.created_record(&key).map(|r| r.height).unwrap_or(0),
        ))
    }

    fn spriteposx(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let key = Self::key(req_str(args, 0, "SPRITEPOSX")?);
        Ok(Value::Int(
            self.created_record(&key).map(|r| r.pos_x).unwrap_or(0),
        ))
    }

    fn spriteposy(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let key = Self::key(req_str(args, 0, "SPRITEPOSY")?);
        Ok(Value::Int(
            self.created_record(&key).map(|r| r.pos_y).unwrap_or(0),
        ))
    }

    // SPRITEMOVE：缺失/未创建 → 0；否则位置增量偏移并返回 1
    // （C# FunctionMethodCreator.cs:6722-6739 `DestBasePosition.Offset`；Kotlin :823-833）。
    fn spritemove(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let key = Self::key(req_str(args, 0, "SPRITEMOVE")?);
        let dx = req_int(args, 1, "SPRITEMOVE")?;
        let dy = req_int(args, 2, "SPRITEMOVE")?;
        let Some(record) = self.sprites.get_mut(&key) else {
            return Ok(Value::Int(0));
        };
        if !record.created {
            return Ok(Value::Int(0));
        }
        // 极端位移不得在 debug 溢出 panic；饱和到 i64 端值，保持同一次调用成功。
        record.pos_x = record.pos_x.saturating_add(dx);
        record.pos_y = record.pos_y.saturating_add(dy);
        Ok(Value::Int(1))
    }

    // SPRITESETPOS：缺失/未创建 → 0；否则直接置位并返回 1
    // （C# :6731-6735 `DestBasePosition = point`；Kotlin :834-844）。
    fn spritesetpos(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let key = Self::key(req_str(args, 0, "SPRITESETPOS")?);
        let x = req_int(args, 1, "SPRITESETPOS")?;
        let y = req_int(args, 2, "SPRITESETPOS")?;
        let Some(record) = self.sprites.get_mut(&key) else {
            return Ok(Value::Int(0));
        };
        if !record.created {
            return Ok(Value::Int(0));
        }
        record.pos_x = x;
        record.pos_y = y;
        Ok(Value::Int(1))
    }

    // SPRITEDISPOSE：缺失/未创建 → 0；否则移除台账记录并返回 1
    // （C# FunctionMethodCreator.cs:7085-7092 + AppContents.cs:53-64 TryRemove；
    // Kotlin GraphicsMethods.kt:873-880）。
    fn spritedispose(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let key = Self::key(req_str(args, 0, "SPRITEDISPOSE")?);
        use std::collections::hash_map::Entry;
        // 一次 entry 查表同时完成「已创建才移除」；缺失/未创建不写。
        match self.sprites.entry(key) {
            Entry::Occupied(e) if e.get().created => {
                e.remove();
                Ok(Value::Int(1))
            }
            _ => Ok(Value::Int(0)),
        }
    }
}

pub(crate) fn invoke(
    name: &str,
    args: &[Option<Value>],
    ctx: &mut StatefulContext<'_>,
) -> Result<Value, ErbError> {
    // 宿主显式注入 SpritePort（渲染宿主）时优先；否则用内建自身状态的内存台账。
    if let Some(port) = ctx.hosts.sprite() {
        return dispatch(port, name, args);
    }
    dispatch(&mut ctx.state.sprites, name, args)
}

fn dispatch(
    port: &mut dyn SpritePort,
    name: &str,
    args: &[Option<Value>],
) -> Result<Value, ErbError> {
    match name {
        "SPRITEANIMEADDFRAME" => port.spriteanimeaddframe(args),
        "SPRITEANIMECREATE" => port.spriteanimecreate(args),
        "SPRITEANIMEFRAME" => port.spriteanimeframe(args),
        "SPRITECREATE" => port.spritecreate(args),
        "SPRITECREATED" => port.spritecreated(args),
        "SPRITEDISPOSE" => port.spritedispose(args),
        "SPRITEDISPOSEALL" => port.spritedisposeall(args),
        "SPRITEGETCOLOR" => port.spritegetcolor(args),
        "SPRITEHEIGHT" => port.spriteheight(args),
        "SPRITEMOVE" => port.spritemove(args),
        "SPRITEPOSX" => port.spriteposx(args),
        "SPRITEPOSY" => port.spriteposy(args),
        "SPRITESETPOS" => port.spritesetpos(args),
        "SPRITEWIDTH" => port.spritewidth(args),
        other => Err(ErbError::Internal {
            at: "rusera-vm-builtins::stateful::sprite::invoke",
            detail: format!("unexpected builtin {other}"),
        }),
    }
}

#[cfg(test)]
mod w22_l2_ledger_tests {
    use super::*;

    fn s(text: &str) -> Option<Value> {
        Some(Value::Str(ErbStr::from_str(text)))
    }
    fn i(v: i64) -> Option<Value> {
        Some(Value::Int(v))
    }

    /// 台账真实读写：创建态由测试直接播种（SPRITECREATE 图像解码属渲染宿主），
    /// 断言查询/移动/置位/释放的状态迁移与 C# 锚一致。
    #[test]
    fn ledger_state_transitions_match_csharp_anchor() {
        let mut ledger = SpriteLedger::default();
        ledger.sprites.insert(
            "GSPR".encode_utf16().collect(),
            SpriteRecord {
                created: true,
                width: 100,
                height: 200,
                pos_x: 10,
                pos_y: 20,
            },
        );

        assert_eq!(ledger.spritecreated(&[s("gspr")]).unwrap(), Value::Int(1));
        assert_eq!(ledger.spritewidth(&[s("GSPR")]).unwrap(), Value::Int(100));
        assert_eq!(ledger.spriteheight(&[s("GSPR")]).unwrap(), Value::Int(200));
        assert_eq!(ledger.spriteposx(&[s("GSPR")]).unwrap(), Value::Int(10));
        assert_eq!(ledger.spriteposy(&[s("GSPR")]).unwrap(), Value::Int(20));

        // SPRITEMOVE 增量偏移（C# :6738 Offset）。
        assert_eq!(
            ledger.spritemove(&[s("GSPR"), i(5), i(-3)]).unwrap(),
            Value::Int(1)
        );
        assert_eq!(ledger.spriteposx(&[s("GSPR")]).unwrap(), Value::Int(15));
        assert_eq!(ledger.spriteposy(&[s("GSPR")]).unwrap(), Value::Int(17));

        // SPRITESETPOS 直接置位（C# :6733）。
        assert_eq!(
            ledger.spritesetpos(&[s("GSPR"), i(1), i(2)]).unwrap(),
            Value::Int(1)
        );
        assert_eq!(ledger.spriteposx(&[s("GSPR")]).unwrap(), Value::Int(1));
        assert_eq!(ledger.spriteposy(&[s("GSPR")]).unwrap(), Value::Int(2));

        // SPRITEDISPOSE 移除 → 后续查询全 0（C# :7091 + AppContents.cs:61 TryRemove）。
        assert_eq!(ledger.spritedispose(&[s("GSPR")]).unwrap(), Value::Int(1));
        assert_eq!(ledger.spritecreated(&[s("GSPR")]).unwrap(), Value::Int(0));
        assert_eq!(ledger.spritewidth(&[s("GSPR")]).unwrap(), Value::Int(0));
        assert_eq!(ledger.spritedispose(&[s("GSPR")]).unwrap(), Value::Int(0));
    }

    /// 缺失/未创建槽位：查询与变更一律 0（C# :6690-6692 / :6723-6726 / :7087-7090）。
    #[test]
    fn missing_or_not_created_returns_zero() {
        let mut ledger = SpriteLedger::default();
        assert_eq!(ledger.spritecreated(&[s("NONE")]).unwrap(), Value::Int(0));
        assert_eq!(ledger.spritewidth(&[s("NONE")]).unwrap(), Value::Int(0));
        assert_eq!(ledger.spriteheight(&[s("NONE")]).unwrap(), Value::Int(0));
        assert_eq!(ledger.spriteposx(&[s("NONE")]).unwrap(), Value::Int(0));
        assert_eq!(ledger.spriteposy(&[s("NONE")]).unwrap(), Value::Int(0));
        assert_eq!(
            ledger.spritemove(&[s("NONE"), i(1), i(1)]).unwrap(),
            Value::Int(0)
        );
        assert_eq!(
            ledger.spritesetpos(&[s("NONE"), i(1), i(1)]).unwrap(),
            Value::Int(0)
        );
        assert_eq!(ledger.spritedispose(&[s("NONE")]).unwrap(), Value::Int(0));
    }

    #[test]
    fn ledger_keys_keep_lone_surrogates_distinct() {
        let hi = Some(Value::Str(ErbStr::from_units(&[0xD800])));
        let lo = Some(Value::Str(ErbStr::from_units(&[0xDC00])));
        let mut ledger = SpriteLedger::default();
        ledger.sprites.insert(vec![0xD800], SpriteRecord {
            created: true, width: 17, height: 19, pos_x: 1, pos_y: 2,
        });
        assert_eq!(ledger.spritewidth(&[hi.clone()]).unwrap(), Value::Int(17));
        assert_eq!(ledger.spritewidth(&[lo]).unwrap(), Value::Int(0));
        assert_eq!(ledger.spriteposx(&[hi]).unwrap(), Value::Int(1));
    }
}
