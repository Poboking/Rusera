//! 宿主精灵端口（`SpritePort`）：`HostBundle` 的默认精灵后端（W24-L4 真实像素后端）。
//!
//! 分层（铁律 11，一段语义只落一处）：
//! - **唯一一张精灵表** = 与 `HostGraphicsState` 共享的 [`SharedSpriteRegistry`]：
//!   每条 [`SpriteEntry`] 同时持有位置状态与形态（静态像素记录 / 动画帧序列）。
//!   图形域（`CBGSETSPRITE`/`CBGSETCIMG`/`GDRAWSPRITE`/`gfx_frame_snapshot`）与精灵域
//!   （`SPRITECREATE`/`SPRITEANIME*`/8 个纯状态名）都读写这张表，不再各持一份；
//! - 像素/动画族为**真实像素**：SPRITECREATE 按 gId 从共享图形池取父图缓冲，
//!   SPRITEGETCOLOR 读真实 ARGB；动画帧存 gId+源矩形+偏移+时长；
//! - 缺图形句柄/未创建/格式非法一律走 C# 官方失败路径（返 0/-1 或 CodeEE），不伪造像素；
//! - 名称归一化唯一入口 [`sprite_key`]（仅大写、不 trim，对齐 C# `AppContents.GetSprite`
//!   与 Kotlin `sprites[name.uppercase()]`）；
//! - 真实渲染宿主可经 [`crate::HostBundle::set_sprite_port`] 注入 `SpritePort` 整体覆盖本后端。
//!
//! 权威锚（C# 1.824 基线 `FunctionMethodCreator.cs`，蛇版 4.981 行为同形处另注）：
//! - SPRITECREATE 2/6/8/10 参重载：`:6955-7071`；空名→0 `:7023-7026`、
//!   已建→0 `:7027-7031`、`ReadGraphics` 未创建→0 `:7032-7036`、
//!   源矩形越界 CodeEE `:7044-7047`、10 参目标尺寸取绝对值 `:7055-7068`；
//! - SPRITEGETCOLOR：缺失/未创建→-1 `:6759-6763`、父图未创建→-1 `:7780-7784`
//!   （`IsCreated = BaseImage != null && BaseImage.IsCreated`，`CroppedImage.cs:76-79`）、
//!   目标越界→-1 `:6764-6772`、已创建但源坐标越界→透明 `Color.Transparent` 0x00FFFFFF
//!   （`ASpriteSingle.cs:52-61`，不缩放直接偏移）；
//! - SPRITEDISPOSEALL：`AppContents.SpriteDisposeAll(bool)` 返清除数
//!   `AppContents.cs:66-78`（delCsvImage=true 清两表返原计数；false 重置为资源表）；
//! - SPRITEANIMECREATE：3 参（名,w,h），空名→0 `:7487-7491`、已建→0 `:7492-7496`、
//!   w/h 须 1..=8192 否则 CodeEE `:7497-7513`、建槽返 1 `:7514-7515`；
//! - SPRITEANIMEADDFRAME：9 参，动画缺失→0 `:7550-7553`、非动画精灵官方此处 NRE
//!   （Kotlin 端口改 CodeEE，`GraphicsMethods.kt:917-919`）、图形未创建→0 `:7559-7563`、
//!   源矩形非法→0 `:7564-7568`、时长非法→0 `:7570-7574`、交集归一 `SpriteAnime.cs:24-36`；
//! - SPRITEANIMEFRAME：蛇版 4.981 新增「取动画帧数」；C# 无方法体，语义权威为仓内 Kotlin
//!   oracle `SpriteAnimeFrameMethod.kt`（`frames.size`，缺失/静态/无帧→0）；
//! - 动画精灵的 8 个纯状态名与静态精灵读同一池记录（Kotlin `GraphicsMethods.kt:815-845`
//!   `c.sprites().find(...)`；`GraphicsBuffer.kt:3377-3381` 动画精灵 `isCreated` 恒真）。

use rusera_vm_ports::host_state::SpritePort;
use rusera_vm_types::{ErbError, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::graphics::{
    sprite_key, AnimeFrameRecord, AnimeSpriteRecord, SharedGraphicsPool, SharedSpriteRegistry,
    SpriteEntry, SpriteShape, StaticSpriteRecord,
};

/// 宿主注入的 CSV 资源精灵表（名称按 [`sprite_key`] 归一；`SPRITEDISPOSEALL(false)`
/// 清掉运行期精灵后从这份只读资源快照重建）。
pub type SharedCsvSpriteResources = Rc<RefCell<BTreeMap<String, SpriteEntry>>>;

/// SPRITEGETCOLOR 源像素越界（父图已创建）时的透明色（C# `Color.Transparent` =
/// 0x00FFFFFF，`ASpriteSingle.cs:53-61`；Kotlin `GraphicsMethods.kt:862-866`）。
const TRANSPARENT_ARGB: u32 = 0x00FF_FFFF;
/// SPRITEANIMECREATE 边长上限（C# `FunctionMethodCreator.cs:7502-7512`，8192）。
const ANIME_MAX_SIDE: i64 = 8192;

/// `HostBundle` 默认精灵后端：唯一共享精灵表 + 共享图形池。
#[derive(Default)]
pub struct HostSprite {
    /// 与 `HostGraphicsState` 同源的图形缓冲池（GCREATE/像素绘制）。
    gfx: SharedGraphicsPool,
    /// 唯一精灵表（静态 `Static` / 动画 `Anime` 同一 map，HostSprite 写、图形域读）。
    registry: SharedSpriteRegistry,
    /// CSV 资源精灵的只读母本；运行期 dispose(false) 复位到它，不会被 SPRITECREATE 改写。
    csv_resources: SharedCsvSpriteResources,
}

impl HostSprite {
    pub fn new() -> Self {
        Self::default()
    }

    /// 用既有共享图形池 / 精灵登记表构造（`HostBundle` 让 Graphics 与 Sprite 端口同源）。
    pub fn with_registry(gfx: SharedGraphicsPool, registry: SharedSpriteRegistry) -> Self {
        Self::with_registry_and_csv(gfx, registry, Rc::new(RefCell::new(BTreeMap::new())))
    }

    /// 与宿主共享 CSV 资源精灵表的构造（`HostBundle` 经 `register_csv_resource_sprite`
    /// 注入资源；`SPRITEDISPOSEALL(false)` 清空运行期后按母本重建）。
    pub fn with_registry_and_csv(
        gfx: SharedGraphicsPool,
        registry: SharedSpriteRegistry,
        csv_resources: SharedCsvSpriteResources,
    ) -> Self {
        Self { gfx, registry, csv_resources }
    }

    /// 已登记动画精灵数（测试/宿主观测用）。
    pub fn anime_count(&self) -> usize {
        self.registry
            .borrow()
            .values()
            .filter(|e| matches!(e.shape, SpriteShape::Anime(_)))
            .count()
    }

    /// 已登记静态精灵数（测试/宿主观测用）。
    pub fn static_count(&self) -> usize {
        self.registry
            .borrow()
            .values()
            .filter(|e| matches!(e.shape, SpriteShape::Static(_)))
            .count()
    }
}

use crate::host_code_ee as code_ee;

fn str_at(args: &[Option<Value>], i: usize, name: &str) -> Result<String, ErbError> {
    match args.get(i).and_then(|v| v.as_ref()) {
        Some(Value::Str(s)) => Ok(s.to_string()),
        _ => Err(code_ee(format!("函数 {name}：第 {} 个参数需要字符串", i + 1))),
    }
}

fn int_at(args: &[Option<Value>], i: usize, name: &str) -> Result<i64, ErbError> {
    match args.get(i).and_then(|v| v.as_ref()) {
        Some(Value::Int(v)) if (i64::from(i32::MIN)..=i64::from(i32::MAX)).contains(v) => Ok(*v),
        Some(Value::Int(v)) => Err(code_ee(format!(
            "函数 {name}：第 {} 个参数超出 Int 范围（{v}）",
            i + 1
        ))),
        _ => Err(code_ee(format!("函数 {name}：第 {} 个参数需要整数", i + 1))),
    }
}

fn abs_int_at(args: &[Option<Value>], i: usize, name: &str) -> Result<i64, ErbError> {
    let value = int_at(args, i, name)?;
    value
        .checked_abs()
        .filter(|v| *v <= i64::from(i32::MAX))
        .ok_or_else(|| code_ee(format!("函数 {name}：第 {} 个参数取绝对值后超出 Int 范围", i + 1)))
}

/// `ReadGraphics` 编号校验（`FunctionMethodCreator.cs:9320-9336`）：
/// 负/超 Int 范围抛 CodeEE；成功返回 i32 编号。
fn read_gid(args: &[Option<Value>], i: usize, name: &str) -> Result<i32, ErbError> {
    let id = int_at(args, i, name)?;
    if id < 0 {
        return Err(code_ee(format!("函数 {name}：图形编号不能为负（{id}）")));
    }
    if id > i64::from(i32::MAX) {
        return Err(code_ee(format!("函数 {name}：图形编号过大（{id}）")));
    }
    Ok(id as i32)
}

/// `ReadRectangle`（`FunctionMethodCreator.cs:9377-9400`）：四个坐标均须在 Int 范围，
/// 宽/高不得为 0（否则 CodeEE）；返回 i64 四元组供交集/越界判定。
fn read_rect_strict(
    args: &[Option<Value>],
    i: usize,
    name: &str,
) -> Result<(i64, i64, i64, i64), ErbError> {
    let x = int_at(args, i, name)?;
    let y = int_at(args, i + 1, name)?;
    let w = int_at(args, i + 2, name)?;
    let h = int_at(args, i + 3, name)?;
    for (label, v) in [("X", x), ("Y", y), ("Width", w), ("Height", h)] {
        if v < i64::from(i32::MIN) || v > i64::from(i32::MAX) {
            return Err(code_ee(format!(
                "函数 {name}：矩形 {label} 超出 Int 范围（{v}）"
            )));
        }
    }
    if w == 0 {
        return Err(code_ee(format!("函数 {name}：矩形宽度不能为 0")));
    }
    if h == 0 {
        return Err(code_ee(format!("函数 {name}：矩形高度不能为 0")));
    }
    Ok((x, y, w, h))
}

/// 源矩形与父图是否相交（Kotlin `GraphicsMethods.kt:1324-1326`，对齐 C#
/// `Rectangle.IntersectsWith` 的半开区间口径；负宽高也按此判定）。
fn rect_intersects(x: i64, y: i64, w: i64, h: i64, parent_w: i64, parent_h: i64) -> bool {
    x < parent_w && 0 < x + w && y < parent_h && 0 < y + h
}

impl SpritePort for HostSprite {
    // ── 8 个纯状态名：全部从唯一精灵表读/改 ──────────────────────────────

    fn spritecreated(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let key = sprite_key(&str_at(args, 0, "SPRITECREATED")?);
        Ok(Value::Int(if self.registry.borrow().contains_key(&key) {
            1
        } else {
            0
        }))
    }

    fn spritewidth(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let key = sprite_key(&str_at(args, 0, "SPRITEWIDTH")?);
        let w = self.registry.borrow().get(&key).map(|e| e.size().0).unwrap_or(0);
        Ok(Value::Int(w))
    }

    fn spriteheight(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let key = sprite_key(&str_at(args, 0, "SPRITEHEIGHT")?);
        let h = self.registry.borrow().get(&key).map(|e| e.size().1).unwrap_or(0);
        Ok(Value::Int(h))
    }

    fn spriteposx(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let key = sprite_key(&str_at(args, 0, "SPRITEPOSX")?);
        let x = self.registry.borrow().get(&key).map(|e| e.pos_x).unwrap_or(0);
        Ok(Value::Int(x))
    }

    fn spriteposy(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let key = sprite_key(&str_at(args, 0, "SPRITEPOSY")?);
        let y = self.registry.borrow().get(&key).map(|e| e.pos_y).unwrap_or(0);
        Ok(Value::Int(y))
    }

    fn spritemove(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let key = sprite_key(&str_at(args, 0, "SPRITEMOVE")?);
        let dx = int_at(args, 1, "SPRITEMOVE")?;
        let dy = int_at(args, 2, "SPRITEMOVE")?;
        let mut reg = self.registry.borrow_mut();
        let Some(entry) = reg.get_mut(&key) else {
            return Ok(Value::Int(0));
        };
        entry.pos_x += dx;
        entry.pos_y += dy;
        Ok(Value::Int(1))
    }

    fn spritesetpos(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let key = sprite_key(&str_at(args, 0, "SPRITESETPOS")?);
        let x = int_at(args, 1, "SPRITESETPOS")?;
        let y = int_at(args, 2, "SPRITESETPOS")?;
        let mut reg = self.registry.borrow_mut();
        let Some(entry) = reg.get_mut(&key) else {
            return Ok(Value::Int(0));
        };
        entry.pos_x = x;
        entry.pos_y = y;
        Ok(Value::Int(1))
    }

    /// SPRITEDISPOSE：从唯一精灵表移除静态/动画记录（C# `AppContents.SpriteDispose`）。
    fn spritedispose(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let key = sprite_key(&str_at(args, 0, "SPRITEDISPOSE")?);
        let existed = self.registry.borrow_mut().remove(&key).is_some();
        Ok(Value::Int(if existed { 1 } else { 0 }))
    }

    // ── 像素 / 动画族：真实共享池 + 官方失败路径 ──────────────────────────

    /// SPRITECREATE（2/6/8/10 参）。
    fn spritecreate(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        const NAME: &str = "SPRITECREATE";
        // C# 四个 ArgTypeList 重载恰为 2/6/8/10 参（:6960-7012）；其余个数无重载。
        if !matches!(args.len(), 2 | 6 | 8 | 10) {
            return Err(code_ee(format!(
                "函数 {NAME}：仅支持 2/6/8/10 个参数，实际 {} 个",
                args.len()
            )));
        }
        let raw = str_at(args, 0, NAME)?;
        if raw.is_empty() {
            return Ok(Value::Int(0)); // C# :7023-7026 空名 → 0
        }
        let key = sprite_key(&raw);
        // 已存在（静态或动画）→ 0（C# :7027-7031；动画精灵 IsCreated 恒真）。
        if self.registry.borrow().contains_key(&key) {
            return Ok(Value::Int(0));
        }

        let gid = read_gid(args, 1, NAME)?;
        // ReadGraphics 未创建 → 0（C# :7032-7036）；peek 不惰性登记。
        let (src_w, src_h) = {
            let pool = self.gfx.borrow();
            let Some(src) = pool.peek(gid) else {
                return Ok(Value::Int(0));
            };
            if !src.is_created() {
                return Ok(Value::Int(0));
            }
            (i64::from(src.width()), i64::from(src.height()))
        };

        let mut rx = 0i64;
        let mut ry = 0i64;
        let mut rw = src_w;
        let mut rh = src_h;
        let mut dest_w = src_w;
        let mut dest_h = src_h;
        let mut pos_x = 0i64;
        let mut pos_y = 0i64;

        if args.len() >= 6 {
            (rx, ry, rw, rh) = read_rect_strict(args, 2, NAME)?;
            // 6 参：目标尺寸 = 源矩形尺寸（ASprite 构造对 Int 取绝对值，:7043）。
            dest_w = rw
                .checked_abs()
                .filter(|v| *v <= i64::from(i32::MAX))
                .ok_or_else(|| code_ee(format!("函数 {NAME}：矩形宽度取绝对值后溢出 Int 范围")))?;
            dest_h = rh
                .checked_abs()
                .filter(|v| *v <= i64::from(i32::MAX))
                .ok_or_else(|| code_ee(format!("函数 {NAME}：矩形高度取绝对值后溢出 Int 范围")))?;
            // 源矩形须与父图相交，否则 CodeEE（C# :7044-7047）。
            if !rect_intersects(rx, ry, rw, rh, src_w, src_h) {
                return Err(code_ee(format!(
                    "函数 {NAME}：引用矩形超出图像范围（{rx},{ry},{rw},{rh} vs {src_w}x{src_h}）"
                )));
            }
        }
        if args.len() >= 8 {
            pos_x = int_at(args, 6, NAME)?;
            pos_y = int_at(args, 7, NAME)?;
        }
        if args.len() == 10 {
            // 10 参：显式目标尺寸，负值取绝对值（C# :7055-7068）。
            dest_w = abs_int_at(args, 8, NAME)?;
            dest_h = abs_int_at(args, 9, NAME)?;
        }

        self.registry.borrow_mut().insert(
            key,
            SpriteEntry {
                pos_x,
                pos_y,
                shape: SpriteShape::Static(StaticSpriteRecord {
                    gid,
                    src_x: rx as i32,
                    src_y: ry as i32,
                    src_w: rw as i32,
                    src_h: rh as i32,
                    dest_w,
                    dest_h,
                }),
            },
        );
        Ok(Value::Int(1))
    }

    /// SPRITEGETCOLOR：读真实像素 ARGB；缺失/父图未创建/目标越界 → -1，已创建但源越界 → 透明。
    fn spritegetcolor(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        const NAME: &str = "SPRITEGETCOLOR";
        let raw = str_at(args, 0, NAME)?;
        let x = int_at(args, 1, NAME)?;
        let y = int_at(args, 2, NAME)?;
        let key = sprite_key(&raw);

        // 动画精灵不支持取色（C# SpriteAnime.SpriteGetColor 抛 NotSupportedException；
        // Kotlin 端口改 CodeEE，GraphicsMethods.kt:855-858）。
        let static_rec = {
            let reg = self.registry.borrow();
            match reg.get(&key).map(|e| &e.shape) {
                None => return Ok(Value::Int(-1)), // C# :6759-6763 缺失/未创建 → -1
                Some(SpriteShape::Anime(_)) => {
                    return Err(code_ee(format!(
                        "函数 {NAME}：动画精灵 {key} 不支持 SPRITEGETCOLOR"
                    )))
                }
                Some(SpriteShape::Static(rec)) => rec.clone(),
            }
        };
        // 目标尺寸边界（C# :6764-6772，DestBaseSize）。
        if x < 0 || x >= static_rec.dest_w || y < 0 || y >= static_rec.dest_h {
            return Ok(Value::Int(-1));
        }
        // 取色前先判父图是否仍 IsCreated（C# :7780-7784）：GDISPOSE 后 → -1。
        let pool = self.gfx.borrow();
        let Some(buf) = pool.peek(static_rec.gid) else {
            return Ok(Value::Int(-1));
        };
        if !buf.is_created() {
            return Ok(Value::Int(-1));
        }
        // 直接偏移到源像素（ASpriteSingle.cs:58-60，不做目标缩放）。
        let sx = x + i64::from(static_rec.src_x);
        let sy = y + i64::from(static_rec.src_y);
        let color = if sx >= 0
            && sy >= 0
            && sx < i64::from(buf.width())
            && sy < i64::from(buf.height())
        {
            buf.pixel_at(sx as i32, sy as i32)
        } else {
            // 父图已创建但源坐标越界 → Color.Transparent（ASpriteSingle.cs:53-61）。
            TRANSPARENT_ARGB
        };
        Ok(Value::Int(i64::from(color)))
    }

    /// SPRITEDISPOSEALL(delCsvImage)：清运行期精灵/动画，返清除总数。
    fn spritedisposeall(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let del_csv = int_at(args, 0, "SPRITEDISPOSEALL")? != 0;
        let mut reg = self.registry.borrow_mut();
        // C# AppContents.SpriteDisposeAll（AppContents.cs:66-78）：计数 = 清前字典总数
        // （静态精灵 + 动画精灵同表）。del_csv=false 重置为 CSV 资源表；true 两表都清。
        let n = reg.len() as i64;
        reg.clear();
        if !del_csv {
            let resources = self.csv_resources.borrow();
            for (key, entry) in resources.iter() {
                reg.insert(key.clone(), entry.clone());
            }
        }
        Ok(Value::Int(n))
    }

    /// SPRITEANIMECREATE(name,w,h)：真实动画槽（元数据 + 空帧序列），登记进唯一精灵表。
    fn spriteanimecreate(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        const NAME: &str = "SPRITEANIMECREATE";
        let raw = str_at(args, 0, NAME)?;
        if raw.is_empty() {
            return Ok(Value::Int(0)); // C# :7488-7491
        }
        let key = sprite_key(&raw);
        if self.registry.borrow().contains_key(&key) {
            return Ok(Value::Int(0)); // C# :7492-7496 已存在且创建 → 0
        }
        let width = int_at(args, 1, NAME)?;
        let height = int_at(args, 2, NAME)?;
        if !(1..=ANIME_MAX_SIDE).contains(&width) {
            return Err(code_ee(format!(
                "函数 {NAME}：宽度参数超出范围（{width}，允许 1..={ANIME_MAX_SIDE}）"
            )));
        }
        if !(1..=ANIME_MAX_SIDE).contains(&height) {
            return Err(code_ee(format!(
                "函数 {NAME}：高度参数超出范围（{height}，允许 1..={ANIME_MAX_SIDE}）"
            )));
        }
        self.registry.borrow_mut().insert(
            key,
            SpriteEntry {
                pos_x: 0,
                pos_y: 0,
                shape: SpriteShape::Anime(AnimeSpriteRecord {
                    width,
                    height,
                    frames: Vec::new(),
                }),
            },
        );
        Ok(Value::Int(1))
    }

    /// SPRITEANIMEADDFRAME（9 参）：校验后向动画槽追加真实帧（gId + 源矩形 + 偏移 + 时长）。
    fn spriteanimeaddframe(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        const NAME: &str = "SPRITEANIMEADDFRAME";
        let raw = str_at(args, 0, NAME)?;
        if raw.is_empty() {
            return Ok(Value::Int(0)); // C# :7546-7549
        }
        let key = sprite_key(&raw);

        // C# :7550-7558：不存在 → 0；存在但非动画（`as SpriteAnime` 为 null）官方此处
        // 抛 NullReferenceException，Kotlin 端口改为 CodeEE（GraphicsMethods.kt:917-919）。
        let (slot_w, slot_h) = {
            let reg = self.registry.borrow();
            match reg.get(&key).map(|e| &e.shape) {
                None => return Ok(Value::Int(0)),
                Some(SpriteShape::Static(_)) => {
                    return Err(code_ee(format!(
                        "函数 {NAME}：精灵 {key} 不是动画精灵（需先 SPRITEANIMECREATE）"
                    )))
                }
                Some(SpriteShape::Anime(slot)) => (slot.width, slot.height),
            }
        };

        let gid = read_gid(args, 1, NAME)?;
        let (src_w, src_h) = {
            let pool = self.gfx.borrow();
            let Some(src) = pool.peek(gid) else {
                return Ok(Value::Int(0)); // C# :7559-7563
            };
            if !src.is_created() {
                return Ok(Value::Int(0));
            }
            (i64::from(src.width()), i64::from(src.height()))
        };

        // ReadRectangle 严格解析（零宽高 CodeEE，:7564）；随后官方范围校验非法 → 0（:7565-7568）。
        let (rx, ry, rw, rh) = read_rect_strict(args, 2, NAME)?;
        if rw <= 0
            || rh <= 0
            || rx < 0
            || rx + rw > src_w
            || ry < 0
            || ry + rh > src_h
        {
            return Ok(Value::Int(0));
        }

        let off_x = int_at(args, 6, NAME)?;
        let off_y = int_at(args, 7, NAME)?;
        let delay = int_at(args, 8, NAME)?;
        if delay <= 0 || delay > i64::from(i32::MAX) {
            return Ok(Value::Int(0)); // C# :7570-7574
        }

        // 交集归一到动画 DestBaseSize（Kotlin GraphicsMethods.kt:948-965；SpriteAnime.cs:24-36）。
        let ix = off_x.max(0);
        let iy = off_y.max(0);
        let ir = (off_x + rw).min(slot_w);
        let ib = (off_y + rh).min(slot_h);
        let iw = ir - ix;
        let ih = ib - iy;
        // 交集为空也保留帧位（源矩形 0、不绘制）；delay 已校验但当前无播放消费者，不落库。
        let (frame_w, frame_h) = if iw > 0 && ih > 0 {
            (iw as i32, ih as i32)
        } else {
            (0, 0)
        };
        let frame = AnimeFrameRecord {
            gid,
            src_x: rx as i32,
            src_y: ry as i32,
            src_w: frame_w,
            src_h: frame_h,
        };
        let mut reg = self.registry.borrow_mut();
        match reg.get_mut(&key).map(|e| &mut e.shape) {
            Some(SpriteShape::Anime(slot)) => {
                slot.frames.push(frame);
                Ok(Value::Int(1))
            }
            _ => Err(ErbError::Internal {
                at: "rusera-vm-host::sprite::spriteanimeaddframe",
                detail: format!("animation slot {key} disappeared during ADD_FRAME"),
            }),
        }
    }

    /// SPRITEANIMEFRAME：返回动画帧数（蛇版 4.981 新增；权威方法体见仓内 Kotlin
    /// `SpriteAnimeFrameMethod.kt`：`frames.size`，缺失/静态精灵 → 0）。
    fn spriteanimeframe(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let raw = str_at(args, 0, "SPRITEANIMEFRAME")?;
        let key = sprite_key(&raw);
        let n = match self.registry.borrow().get(&key).map(|e| &e.shape) {
            Some(SpriteShape::Anime(slot)) => slot.frames.len() as i64,
            _ => 0,
        };
        Ok(Value::Int(n))
    }
}
