//! 图形域宿主状态（`GraphicsPort`，4.981 蛇版语义）。
//!
//! 已实装子集（`is_implemented` 按名放行，见 `rusera-vm-builtins/src/stateful/mod.rs`）：
//! - 定时器：`SETANIMETIMER` / `GETANIMETIMER`；
//! - 缓冲基础面：`GCREATE`/`GCREATED`/`GWIDTH`/`GHEIGHT`/`GDISPOSE`/`GCLEAR`/
//!   `GFILLRECTANGLE`/`GSETCOLOR`/`GGETCOLOR`/`GSETBRUSH`/`GGETBRUSH`/`GSETPEN`/
//!   `GGETPEN`/`GGETPENWIDTH`/`GDRAWLINE`；
//! - CBG：`CBGCLEAR`/`CBGCLEARBUTTON`/`CBGREMOVEBMAP`/`CBGREMOVERANGE`/`CBGSETBMAPG`/
//!   `CBGSETG`/`CBGSETBUTTONSPRITE`。
//!
//! 语义权威（4.981 蛇版）：`core-vm .../fn/GraphicsMethods.kt`（逐条方法体与错误文案）
//! + `core-vm .../host/GraphicsBuffer.kt`（缓冲与 CBG 池语义，本 crate `graphics_buffer`）。
//! C# 锚（1.824 基线，行为同形）：`FunctionMethodCreator.cs:7580-7684`（CBG）、
//! `:6821-6846`（GCREATE）、`:6930-6952`（GDISPOSE）、`:7111-7199`（GCLEAR/GFILL）、
//! `:6225-6323,6644-6675`（颜色/画笔画刷/直线）。
//!
//! 定时器：
//! - `SETANIMETIMER(n)`：单参整数，范围 `Int.MIN_VALUE..=32767`，越界抛 `CodeEE`
//!   （`GraphicsMethods.kt:973-990`；C# `FunctionMethodCreator.cs:7915-7934`）。
//!   写侧存**原参**（`c.sprites().animeTimerMs = ms.toInt()`，不夹值）。
//! - `GETANIMETIMER()`：无参；定时器未启用（<=0）返回 0，正整数 < 10 抬到 10
//!   （`GraphicsMethods.kt:992-1007` 按 `EmueraConsole.setRedrawTimer` 的同一规则折算，
//!   `specs/builtin-functions.yaml:2225-2232`）。
//!
//! 线程/可测性：全部状态是 `HostGraphicsState` 的普通字段，无静态可变全局。

use std::cell::{Ref, RefCell, RefMut};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::graphics_buffer::{
    CbgImage, CbgLayer, CbgPool, GraphicsBuffer, GraphicsPool, DEFAULT_BACK_COLOR,
    DEFAULT_FORE_COLOR, MAX_IMAGE_SIZE,
};
use crate::host_logic::graphics_pool::{EvictReport, GraphicsEvictionController, ReleaseResult};
use crate::host_logic::image_decoder_host::{DecodedImage, ImageDecoderHost};
use rusera_vm_ports::host_state::GraphicsPort;
use rusera_vm_types::{CodeErrorKind, ErbError, ErbStr, Value};

/// 图形缓冲池的共享句柄：`HostGraphicsState`（GCREATE/像素绘制）与默认
/// `HostSprite`（SPRITECREATE 按 gId 取父图、SPRITEGETCOLOR 读像素）共用同一份池，
/// 对齐 C# `AppContents.gList` 全局图形表（`FunctionMethodCreator.cs:9336`）。
pub type SharedGraphicsPool = Rc<RefCell<GraphicsPool>>;

/// 共享解码通道句柄：`HostBundle` 注入解码器后，`HostGraphicsState` 经同一 `Rc` 句柄取用，
/// 新增调用点自动获得正确解码行为，不必在每个调用点自取通道。
pub type SharedDecoder = Rc<RefCell<Option<Box<dyn ImageDecoderHost>>>>;

/// `GCREATEFROMFILE` 的字节读取端口：图形域只依赖此抽象，不直接绑定文件系统。
/// 默认装配 [`StdGraphicsFileReader`]；测试/沙箱/平台宿主可注入自己的实现。
pub trait GraphicsFileReader {
    fn read_file(&self, path: &std::path::Path) -> std::io::Result<Vec<u8>>;
}

/// 标准文件系统默认实现（默认装配保持既有磁盘素材行为）。
#[derive(Clone, Copy, Debug, Default)]
pub struct StdGraphicsFileReader;

impl GraphicsFileReader for StdGraphicsFileReader {
    fn read_file(&self, path: &std::path::Path) -> std::io::Result<Vec<u8>> {
        std::fs::read(path)
    }
}

fn default_file_reader() -> Rc<dyn GraphicsFileReader> {
    Rc::new(StdGraphicsFileReader)
}

/// 静态精灵登记记录（SPRITECREATE 写入、GDRAWSPRITE 读取；HostSprite 与 HostGraphicsState 共享）。
///
/// C# `SpriteG` 持有父 `GraphicsImage` 引用 + `SrcRectangle` + `DestBaseSize`
/// （`SpriteG.cs:14-24`、`ASpriteSingle.cs:16-30`）；这里存父缓冲编号而非拷贝像素。
#[derive(Clone, Debug)]
pub struct StaticSpriteRecord {
    /// 父图形缓冲编号（C# `SpriteG.BaseImage` = `AppContents.GetGraphics(gId)`）。
    pub gid: i32,
    /// 源矩形（`SrcRectangle`）。
    pub src_x: i32,
    pub src_y: i32,
    pub src_w: i32,
    pub src_h: i32,
    /// 目标基准尺寸（`DestBaseSize`）。
    pub dest_w: i64,
    pub dest_h: i64,
}

/// 动画帧（`SPRITEANIMEADDFRAME`）：仅保存当前 headless 渲染真正消费的字段——
/// 父图形编号与交集归一后的源矩形（由 `GDRAWSPRITE`/快照读取）。归一化偏移与帧时长
/// 仍按 C# 语义校验/参与交集计算，但尚无播放消费者，故不落库（避免写入后无人读取的假完整）。
#[derive(Clone, Debug)]
pub struct AnimeFrameRecord {
    pub gid: i32,
    pub src_x: i32,
    pub src_y: i32,
    pub src_w: i32,
    pub src_h: i32,
}

/// `SPRITEANIMECREATE` 登记的动画精灵（元数据 + 帧序列）。
#[derive(Clone, Debug, Default)]
pub struct AnimeSpriteRecord {
    pub width: i64,
    pub height: i64,
    pub frames: Vec<AnimeFrameRecord>,
}

/// 精灵形态：静态像素记录或动画帧序列。
#[derive(Clone, Debug)]
pub enum SpriteShape {
    Static(StaticSpriteRecord),
    Anime(AnimeSpriteRecord),
}

/// 共享精灵表的唯一记录：状态（位置）+ 形态（静态/动画）。
///
/// 键归一化唯一入口是 [`sprite_key`]（仅大写、不 trim；C# `AppContents.GetSprite`
/// 与 Kotlin `sprites[name.uppercase()]` 同口径）；图形域（CBG/GDRAWSPRITE/快照）与
/// 精灵域（SPRITECREATE/SPRITEANIME*/纯状态名）都读写这一张表。
#[derive(Clone, Debug)]
pub struct SpriteEntry {
    pub pos_x: i64,
    pub pos_y: i64,
    pub shape: SpriteShape,
}

impl SpriteEntry {
    /// `SPRITEWIDTH`/`SPRITEHEIGHT` 读出的基准尺寸（静态取 `DestBaseSize`，动画取创建宽高）。
    pub fn size(&self) -> (i64, i64) {
        match &self.shape {
            SpriteShape::Static(rec) => (rec.dest_w, rec.dest_h),
            SpriteShape::Anime(anime) => (anime.width, anime.height),
        }
    }
}

/// 精灵名唯一归一化（大写、不 trim）：写侧与全部读侧共用，杜绝各查各的键。
pub(crate) fn sprite_key(name: &str) -> String {
    name.to_uppercase()
}

/// 共享精灵登记表句柄（静态 + 动画合并为一张表）。
pub type SharedSpriteRegistry = Rc<RefCell<HashMap<String, SpriteEntry>>>;

/// 一帧出图快照中的一层：纹理像素（合成后缓冲）+ 绘制放置。
///
/// 语义：下游只把 `rgba8` 当整幅纹理按 `x/y/dst_w/dst_h` 贴上屏，不再重算 GDRAWG /
/// GDRAWSPRITE 的源矩形取样与裁剪；快照取当前池状态，blit 结果已烘焙进缓冲像素。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GfxLayerSnapshot {
    /// 源图形缓冲编号（未解析到缓冲时为 0，`visible=false`）。
    pub id: u32,
    /// 上屏层级（CBG depth；未入层的缓冲取 0）。
    pub z: i32,
    /// 混合模式：0 = source-over（默认）。
    pub blend: u8,
    /// 纹理宽（缓冲表面宽）。
    pub w: i32,
    /// 纹理高（缓冲表面高）。
    pub h: i32,
    /// RGBA8 紧排像素，`w*h*4`。
    pub rgba8: Vec<u8>,
    /// 目标左上角 X。
    pub x: i32,
    /// 目标左上角 Y。
    pub y: i32,
    /// 目标宽（dest w）。
    pub dst_w: i32,
    /// 目标高（dest h）。
    pub dst_h: i32,
    /// 源矩形 X。
    pub sx: i32,
    /// 源矩形 Y。
    pub sy: i32,
    /// 源矩形宽。
    pub sw: i32,
    /// 源矩形高。
    pub sh: i32,
    /// 色调掩码（0 = 无着色）。
    pub tint: u32,
    /// 可见性（未解析到已创建缓冲 → false）。
    pub visible: bool,
    /// CBG 层不透明度（0..=255；未入层的缓冲恒 255）。
    pub opacity: u8,
    /// 是否按钮层（`CBGSETBUTTONSPRITE`）。
    pub is_button: bool,
    /// 按钮返回值（非按钮层为 0）。
    pub button_value: i32,
    /// 按钮 tooltip 原文。
    pub tooltip: Option<String>,
}

/// `ANIME_TIMER_MIN_INTERVAL_MS = 10`：正参 < 10 的读回下限
/// （`EmueraConsole.cs:967-980`；`GraphicsMethods.kt:1004`）。
pub const ANIME_TIMER_MIN_INTERVAL_MS: i64 = 10;
/// `SETANIMETIMER` 参数上限（含）：`GraphicsMethods.kt:978`。
pub const ANIME_TIMER_MAX_MS: i64 = 32767;

/// 图形域宿主状态（4.981 缺省：定时器 0、空缓冲池、空 CBG 池）。
#[derive(Clone)]
pub struct HostGraphicsState {
    /// 写侧存原参（不夹值）：<=0 关定时器，<10 正值读出时抬到 10。
    anime_timer_ms: i32,
    /// 图形缓冲池（Kotlin `GraphicsPool`）；`Rc<RefCell>` 以便 Sprite 后端共享同一池。
    gfx: SharedGraphicsPool,
    /// 共享静态精灵登记表（HostSprite 写、GDRAWSPRITE 读）。
    sprites: SharedSpriteRegistry,
    /// 注入图片解码通道（None 时回落 core 自带 PNG 解码）。
    decoder: SharedDecoder,
    /// CBG 背景池（Kotlin `CbgPool`）。
    cbg: CbgPool,
    /// BITMAP_CACHE_ENABLE 设置的下一行位图缓存开关（原版 Console 字段；本移植
    /// 无渲染器消费该开关，但状态照原版落地，返回值恒 0）。
    bitmap_cache_enabled: bool,
    /// GCREATEFROMFILE 的资产根（驱动/会话注入游戏根；`None` 时非绝对路径按进程 CWD 解析）。
    asset_root: Option<std::path::PathBuf>,
    /// 池级 LRU/驻留/native 额度/写代数/PNG 降级控制器（`GraphicsBuffer.kt` GraphicsPool 逐出面）。
    eviction: GraphicsEvictionController,
    /// W27-L2：SETBGIMAGE/REMOVEBGIMAGE/CLEARBGIMAGE 命令账本（Kotlin GraphicsSink 背景图）。
    pub(crate) bg_image_cmds: Vec<crate::display_commands::BgImageCmd>,
    /// W27-L2：PRINT_RECT/PRINT_SPACE 显示图形命令账本。
    pub(crate) display_shapes: Vec<crate::display_commands::DisplayShapeCmd>,
    /// W27-L2：PRINT_IMG 图片打印命令账本。
    pub(crate) print_images: Vec<crate::display_commands::PrintImageCmd>,
    /// `GCREATEFROMFILE` 文件读取边界（默认标准文件系统；可注入内存/沙箱实现）。
    file_reader: Rc<dyn GraphicsFileReader>,
}

impl HostGraphicsState {
    pub fn new() -> Self {
        Self::default()
    }

    /// 用既有共享图形池 / 精灵登记表 / 解码通道构造（`HostBundle` 让 Graphics 与 Sprite 端口同源）。
    pub fn with_shared(
        gfx: SharedGraphicsPool,
        sprites: SharedSpriteRegistry,
        decoder: SharedDecoder,
    ) -> Self {
        Self::with_shared_and_reader(gfx, sprites, decoder, default_file_reader())
    }

    /// 共享组件 + 显式文件读取端口（高级装配点；默认装配走 [`Self::with_shared`]）。
    pub fn with_shared_and_reader(
        gfx: SharedGraphicsPool,
        sprites: SharedSpriteRegistry,
        decoder: SharedDecoder,
        file_reader: Rc<dyn GraphicsFileReader>,
    ) -> Self {
        Self {
            anime_timer_ms: 0,
            gfx,
            sprites,
            decoder,
            cbg: CbgPool::default(),
            bitmap_cache_enabled: false,
            asset_root: None,
            eviction: GraphicsEvictionController::default(),
            bg_image_cmds: Vec::new(),
            display_shapes: Vec::new(),
            print_images: Vec::new(),
            file_reader,
        }
    }

    /// 注入/恢复文件读取端口；`None` 恢复标准文件系统默认实现。
    pub fn set_file_reader(&mut self, reader: Option<Rc<dyn GraphicsFileReader>>) {
        self.file_reader = reader.unwrap_or_else(default_file_reader);
    }

    /// 共享图形池句柄（供 `HostSprite` 等兄弟端口接入同一像素表）。
    pub fn shared_pool(&self) -> SharedGraphicsPool {
        self.gfx.clone()
    }

    /// 注入 GCREATEFROMFILE 的资产根（生产路径由驱动/会话按 `--game-root` 接线）。
    pub fn set_asset_root(&mut self, root: impl Into<std::path::PathBuf>) {
        self.asset_root = Some(root.into());
    }

    /// 池级逐出/记账控制器（LRU、驻留、native 额度、写代数、PNG 降级）。
    pub fn eviction(&self) -> &GraphicsEvictionController {
        &self.eviction
    }

    pub fn eviction_mut(&mut self) -> &mut GraphicsEvictionController {
        &mut self.eviction
    }

    /// 按预算 LRU dispose 最久未访问缓冲（`GraphicsPool.evictDeferredPixelsWithinBudget` headless 档）。
    pub fn evict_within_budget(&mut self, budget: i64, protect: Option<i32>) -> EvictReport {
        let mut pool = self.gfx.borrow_mut();
        self.eviction
            .evict_lru_dispose_within_budget(&mut pool, budget, protect)
    }

    /// 真 dispose 闲置缓冲（`GraphicsPool.releaseUnused`，:2842/:2880）。
    pub fn release_unused(
        &mut self,
        exclude: &HashSet<i32>,
        min_pixels: i64,
        budget: Option<i64>,
    ) -> ReleaseResult {
        let mut pool = self.gfx.borrow_mut();
        self.eviction
            .release_unused(&mut pool, exclude, min_pixels, budget)
    }

    /// 把指定缓冲无损降级为 PNG 载荷并释放原始像素（`demotePixelsToPng` headless 等价）。
    pub fn demote_buffer_to_png(
        &mut self,
        id: i32,
    ) -> Result<i64, crate::host_logic::graphics_pool::DemoteError> {
        let mut pool = self.gfx.borrow_mut();
        self.eviction.demote_to_png(&mut pool, id)
    }

    /// 从 PNG 载荷晋升回像素表面（首次真读时）。
    pub fn promote_buffer_from_png(&mut self, id: i32) -> bool {
        let mut pool = self.gfx.borrow_mut();
        self.eviction.promote_from_png(&mut pool, id)
    }

    /// W28-L1 r17：gotoTitle 卸载 gList 普通图形缓冲（对齐 Kotlin
    /// `AppContents.UnloadGraphicList`，`ProcessRuntime.kt:6728-6729` / `AppContents.cs:196-203`）。
    ///
    /// 只释放 [`GraphicsPool`] 内缓冲的像素表面（`GraphicsBuffer::dispose`）；
    /// **不碰 CBG 背景池**（Kotlin `ProcessRuntime.kt:6717-6719`：ClearDisplay 与
    /// UnloadGraphicList 均不操作 cbgList/cbgButtonMap），也**不整表卸 sprite 登记**
    /// （`ProcessRuntime.kt:6720-6723`：imageDictionary 保留，仅 base 图随缓冲释放而未创建）。
    pub fn unload_graphic_list(&mut self) {
        // 先快照编号（不可变借用结束），再逐个摘除并 dispose，避免迭代中改 BTreeMap。
        let ids: Vec<i32> = self.gfx.borrow().ids().collect();
        let mut pool = self.gfx.borrow_mut();
        for id in ids {
            if let Some(mut buffer) = pool.remove(id) {
                buffer.dispose();
            }
        }
    }

    /// GCREATEFROMFILE 路径解析（C# 4.981 Creator.Method.cs:7884-7893）：
    /// 绝对路径原样；非绝对且 `isRelative != 0` 原样（相对进程 CWD）；
    /// 否则拼资产根（对应 C# `Program.ContentDir + filename`）。
    fn resolve_asset_path(&self, filename: &str, is_relative: i64) -> std::path::PathBuf {
        let path = std::path::PathBuf::from(filename);
        if path.is_absolute() || is_relative != 0 {
            return path;
        }
        match &self.asset_root {
            Some(root) => root.join(path),
            None => path,
        }
    }

    /// 经注入解码通道解一张图为 `0xAARRGGBB` 像素；未注入 / 解码失败 / 尺寸非法返回 `None`。
    fn decode_image_argb(&self, path: &str, bytes: &[u8]) -> Option<(usize, usize, Vec<u32>)> {
        // 先 take 出解码器再调用：decode 是宿主任意代码，期间允许重入 set_image_decoder_host。
        let decoder = self.decoder.borrow_mut().take()?;
        let decoded = decoder.decode(path, bytes);
        {
            let mut slot = self.decoder.borrow_mut();
            // 若回调已注入新解码器则保留新的；否则放回原解码器供后续调用。
            if slot.is_none() {
                *slot = Some(decoder);
            }
        }
        let img: DecodedImage = decoded?;
        if img.width <= 0
            || img.height <= 0
            || img.width > MAX_IMAGE_SIZE as i32
            || img.height > MAX_IMAGE_SIZE as i32
        {
            return None;
        }
        Some((img.width as usize, img.height as usize, img.pixels))
    }

    /// 当前写入的原参（不做读回折算；`GETANIMETIMER` 折算见 [`Self::read_timer_ms`]）。
    pub fn raw_timer_ms(&self) -> i32 {
        self.anime_timer_ms
    }

    /// `GETANIMETIMER` 的读出值：<=0 → 0；<10 → 10；否则原值。
    pub fn read_timer_ms(&self) -> i64 {
        let ms = i64::from(self.anime_timer_ms);
        if ms <= 0 {
            0
        } else if ms < ANIME_TIMER_MIN_INTERVAL_MS {
            ANIME_TIMER_MIN_INTERVAL_MS
        } else {
            ms
        }
    }

    /// 只读缓冲池（测试与宿主查询用；不会惰性登记）。
    pub fn pool(&self) -> Ref<'_, GraphicsPool> {
        self.gfx.borrow()
    }

    /// 图形缓冲（不存在返回 None，不会惰性登记）。
    pub fn buffer(&self, id: i32) -> Option<Ref<'_, GraphicsBuffer>> {
        let pool = self.gfx.borrow();
        // 先确认编号存在再映射，避免对 BTreeMap 借用的同时返回带守卫的引用。
        if pool.peek(id).is_some() {
            Some(Ref::map(pool, |p| p.peek(id).expect("checked")))
        } else {
            None
        }
    }

    /// 只读 CBG 池。
    pub fn cbg(&self) -> &CbgPool {
        &self.cbg
    }

    /// 本帧要画的图形层全量快照（headless 出图接口；返回值不持借用）。
    ///
    /// 顺序 = CBG 池上屏顺序（depth 降序，同 depth 按入池顺序）；未被任何 CBG 层引用的
    /// 已创建缓冲按编号升序追加在后，默认整幅铺满 `(0,0)`。
    pub fn gfx_frame_snapshot(&self) -> Vec<GfxLayerSnapshot> {
        let pool = self.gfx.borrow();
        let registry = self.sprites.borrow();
        let mut layers: Vec<GfxLayerSnapshot> = Vec::new();
        let mut referenced: HashSet<i32> = HashSet::new();

        // CBG 层：图形编号直取；精灵名解析到静态登记表记录（父 gId + 源矩形 + 目标尺寸）。
        for layer in self.cbg.layers() {
            // (父图编号, 源矩形, 目标尺寸)
            type Rect = (i32, i32, i32, i32);
            let (gid, rec, dst): (i32, Option<Rect>, Option<(i32, i32)>) = match &layer.image {
                    CbgImage::Graphics(gid) => (*gid, None, None),
                    CbgImage::Sprite { name, .. } => {
                        let Some(entry) = registry.get(&sprite_key(name)) else {
                            continue;
                        };
                        match &entry.shape {
                            SpriteShape::Static(rec) => {
                                let dw = if layer.width > 0 { layer.width } else { rec.dest_w as i32 };
                                let dh = if layer.height > 0 { layer.height } else { rec.dest_h as i32 };
                                (
                                    rec.gid,
                                    Some((rec.src_x, rec.src_y, rec.src_w, rec.src_h)),
                                    Some((dw, dh)),
                                )
                            }
                            SpriteShape::Anime(anime) => {
                                let Some(frame) = anime.frames.first() else {
                                    continue;
                                };
                                let dw = if layer.width > 0 { layer.width } else { frame.src_w };
                                let dh = if layer.height > 0 { layer.height } else { frame.src_h };
                                (
                                    frame.gid,
                                    Some((frame.src_x, frame.src_y, frame.src_w, frame.src_h)),
                                    Some((dw, dh)),
                                )
                            }
                        }
                    }
                };
            referenced.insert(gid);
            let Some(buf) = pool.peek(gid) else { continue };
            if !buf.is_created() {
                continue;
            }
            let (sx, sy, sw, sh) = rec.unwrap_or((0, 0, buf.width(), buf.height()));
            let (dst_w, dst_h) = dst.unwrap_or((buf.width(), buf.height()));
            let mut rgba8 = Vec::new();
            assert!(
                buf.copy_rgba8(&mut rgba8),
                "已 is_created 的图形缓冲必须能导出 RGBA8"
            );
            layers.push(GfxLayerSnapshot {
                id: gid as u32,
                z: layer.depth,
                blend: 0,
                w: buf.width(),
                h: buf.height(),
                rgba8,
                x: layer.x,
                y: layer.y,
                dst_w,
                dst_h,
                sx,
                sy,
                sw,
                sh,
                tint: 0,
                visible: true,
                opacity: layer.opacity.clamp(0, 255) as u8,
                is_button: layer.is_button,
                button_value: layer.button_value,
                tooltip: layer.tooltip.clone(),
            });
        }

        // 未入层的已创建缓冲：默认整幅铺满。
        for id in pool.ids() {
            if referenced.contains(&id) {
                continue;
            }
            let Some(buf) = pool.peek(id) else { continue };
            if !buf.is_created() {
                continue;
            }
            let mut rgba8 = Vec::new();
            assert!(
                buf.copy_rgba8(&mut rgba8),
                "已 is_created 的动画父图缓冲必须能导出 RGBA8"
            );
            layers.push(GfxLayerSnapshot {
                id: id as u32,
                z: 0,
                blend: 0,
                w: buf.width(),
                h: buf.height(),
                rgba8,
                x: 0,
                y: 0,
                dst_w: buf.width(),
                dst_h: buf.height(),
                sx: 0,
                sy: 0,
                sw: buf.width(),
                sh: buf.height(),
                tint: 0,
                visible: true,
                opacity: 255,
                is_button: false,
                button_value: 0,
                tooltip: None,
            });
        }

        layers
    }

    /// 快照一幅已创建缓冲（克隆像素）；未创建/不存在返回 `None`。
    /// 池是 `Rc<RefCell>`，无法同时借不可变源与可变目标，故合成前先快照源缓冲。
    fn snapshot_buffer(&self, id: i32) -> Option<GraphicsBuffer> {
        let pool = self.gfx.borrow();
        match pool.peek(id) {
            Some(b) if b.is_created() => Some(b.clone()),
            _ => None,
        }
    }

    /// `SETANIMETIMER` 核心：范围校验 + 写原参 + 返回 1（Int）。
    fn apply_set_timer(&mut self, ms: i64) -> Result<Value, ErbError> {
        if !(i64::from(i32::MIN)..=ANIME_TIMER_MAX_MS).contains(&ms) {
            return Err(code_ee(format!(
                "函数 SETANIMETIMER：第 1 个参数超出范围（{ms}，允许 {}..{}）",
                i32::MIN,
                ANIME_TIMER_MAX_MS
            )));
        }
        self.anime_timer_ms = ms as i32;
        Ok(Value::Int(1))
    }
}

impl Default for HostGraphicsState {
    fn default() -> Self {
        let gfx: SharedGraphicsPool = Rc::new(RefCell::new(GraphicsPool::default()));
        let sprites: SharedSpriteRegistry = Rc::new(RefCell::new(HashMap::new()));
        let decoder: SharedDecoder = Rc::new(RefCell::new(None));
        Self::with_shared_and_reader(gfx, sprites, decoder, default_file_reader())
    }
}

// ── 参数读取（对照 GraphicsMethods.kt:1255-1320） ─────────────────────

use crate::host_code_ee as code_ee;

/// 颜色矩阵实参存在性检查：当前宿主未实现矩阵 blit，绝不把「传了矩阵」静默当成
/// 「没传矩阵」返回成功；省略（缺参或显式 None 占位）才走既有直通路径。
fn reject_color_matrix(name: &str, args: &[Option<Value>], index: usize) -> Result<(), ErbError> {
    if args.get(index).and_then(|v| v.as_ref()).is_some() {
        return Err(code_ee(format!("函数 {name}：宿主尚未实现颜色矩阵实参，拒绝按无矩阵路径蒙混成功")));
    }
    Ok(())
}

/// `iv`：Int 值；None 或非 Int → `需要整数参数`（`GraphicsMethods.kt:1213`）。
fn iv_at(args: &[Option<Value>], i: usize) -> Result<i64, ErbError> {
    match args.get(i).and_then(|v| v.as_ref()) {
        Some(Value::Int(v)) => Ok(*v),
        _ => Err(code_ee("需要整数参数".into())),
    }
}

/// `sv`：Str 值；None 或非 Str → `需要字符串参数`（`GraphicsMethods.kt:1216`）。
fn sv_at(args: &[Option<Value>], i: usize) -> Result<String, ErbError> {
    match args.get(i).and_then(|v| v.as_ref()) {
        Some(Value::Str(s)) => Ok(s.to_string()),
        _ => Err(code_ee("需要字符串参数".into())),
    }
}

/// `intArg`：缺席 → 缺参；非 Int → 需要整数参数；超 Int32 → 超范围（`:1255-1265`）。
fn int_arg(args: &[Option<Value>], i: usize, name: &str) -> Result<i32, ErbError> {
    if i >= args.len() {
        return Err(code_ee(format!("函数 {name}：缺少第 {} 个参数", i + 1)));
    }
    let v = iv_at(args, i)?;
    if !(i64::from(i32::MIN)..=i64::from(i32::MAX)).contains(&v) {
        return Err(code_ee(format!(
            "函数 {name}：第 {} 个参数超出 Int 范围（{v}）",
            i + 1
        )));
    }
    Ok(v as i32)
}

/// 可选整数参数：缺席 → `None`；在场但非 Int/超范围 → 同 [int_arg] 报错。
fn opt_int_arg(args: &[Option<Value>], i: usize, name: &str) -> Result<Option<i32>, ErbError> {
    match args.get(i).and_then(|v| v.as_ref()) {
        None => Ok(None),
        Some(_) => Ok(Some(int_arg(args, i, name)?)),
    }
}

/// `readGraphics`：编号 0..=Int.MAX；负/过大抛 CodeEE；成功取（或惰性登记）缓冲。
///
/// 返回 `RefMut` 守卫，持有共享池的可变借用直到调用方法结束（等价旧的
/// `&mut self.gfx` 借用）；`RefMut::map` 把池守卫映射到目标缓冲。
fn read_gfx<'a>(
    pool: &'a RefCell<GraphicsPool>,
    args: &[Option<Value>],
    i: usize,
    name: &str,
) -> Result<RefMut<'a, GraphicsBuffer>, ErbError> {
    let id = iv_at(args, i)?;
    if id < 0 {
        return Err(code_ee(format!("函数 {name}：图形编号不能为负（{id}）")));
    }
    if id > i64::from(i32::MAX) {
        return Err(code_ee(format!("函数 {name}：图形编号过大（{id}）")));
    }
    let guard = pool.borrow_mut();
    Ok(RefMut::map(guard, |p| p.get(id as i32)))
}

/// 读图形编号（只校验范围，不取缓冲）；负/过大抛 CodeEE。
fn gfx_id_at(args: &[Option<Value>], i: usize, name: &str) -> Result<i32, ErbError> {
    let id = iv_at(args, i)?;
    if id < 0 {
        return Err(code_ee(format!("函数 {name}：图形编号不能为负（{id}）")));
    }
    if id > i64::from(i32::MAX) {
        return Err(code_ee(format!("函数 {name}：图形编号过大（{id}）")));
    }
    Ok(id as i32)
}

/// `readColor`：0..=0xFFFFFFFF 原样按 ARGB 返回（`:1283-1290`）。
fn read_color(args: &[Option<Value>], i: usize, name: &str) -> Result<u32, ErbError> {
    let raw = iv_at(args, i)?;
    if !(0..=0xFFFF_FFFF).contains(&raw) {
        return Err(code_ee(format!(
            "函数 {name}：颜色值超出 ARGB 范围（{raw}）"
        )));
    }
    Ok(raw as u32)
}

/// `readPoint`：`(intArg i, intArg i+1)`（`:1292-1293`）。
fn read_point(
    args: &[Option<Value>],
    i: usize,
    name: &str,
) -> Result<(i32, i32), ErbError> {
    Ok((int_arg(args, i, name)?, int_arg(args, i + 1, name)?))
}

/// `readRectangle`：宽高不得为 0（`:1296-1305`）。
fn read_rect(
    args: &[Option<Value>],
    i: usize,
    name: &str,
) -> Result<(i32, i32, i32, i32), ErbError> {
    let x = int_arg(args, i, name)?;
    let y = int_arg(args, i + 1, name)?;
    let w = int_arg(args, i + 2, name)?;
    let h = int_arg(args, i + 3, name)?;
    if w == 0 {
        return Err(code_ee(format!(
            "函数 {name}：第 {} 个参数不能为 0",
            i + 3
        )));
    }
    if h == 0 {
        return Err(code_ee(format!(
            "函数 {name}：第 {} 个参数不能为 0",
            i + 4
        )));
    }
    Ok((x, y, w, h))
}

/// 解码 PNG 为 `0xAARRGGBB` 像素（Kotlin `PngDecoder` 同布局；alpha==0 归零，
/// 对齐 GraphicsMethods.kt:1839-1842 的 source-over 口径）。不支持的色彩类型/坏流返回 `None`，
/// 调用方按官方「解码失败 → 0」收口。JPEG/GIF/WebP 不在此面（离线 cache 虽有解码器，
/// 但语料零命中且 Kotlin 端口同样仅 PNG/WebP；如需扩展按铁律 13 引库并登记 NOTICE）。
fn decode_png_argb(bytes: &[u8]) -> Option<(usize, usize, Vec<u32>)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    let w = info.width as usize;
    let h = info.height as usize;
    if w == 0 || h == 0 || w > MAX_IMAGE_SIZE as usize || h > MAX_IMAGE_SIZE as usize {
        return None;
    }
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    reader.next_frame(&mut buf).ok()?;
    let mut pixels = Vec::with_capacity(w * h);
    match reader.output_color_type() {
        (png::ColorType::Rgba, png::BitDepth::Eight) => {
            for px in buf.chunks_exact(4) {
                let a = px[3] as u32;
                let argb = if a == 0 {
                    0
                } else {
                    (a << 24) | ((px[0] as u32) << 16) | ((px[1] as u32) << 8) | (px[2] as u32)
                };
                pixels.push(argb);
            }
        }
        (png::ColorType::Rgb, png::BitDepth::Eight) => {
            for px in buf.chunks_exact(3) {
                pixels.push(0xFF00_0000 | ((px[0] as u32) << 16) | ((px[1] as u32) << 8) | (px[2] as u32));
            }
        }
        _ => return None,
    }
    if pixels.len() != w * h {
        return None;
    }
    Some((w, h, pixels))
}

/// `checkDepth`：Int 范围且 != 0（`:1307-1315`；C# `ArgIsOutOfRangeExcept`）。
fn check_depth(
    args: &[Option<Value>],
    i: usize,
    name: &str,
    arg_no: usize,
) -> Result<i32, ErbError> {
    let v = iv_at(args, i)?;
    if v < i64::from(i32::MIN) || v > i64::from(i32::MAX) || v == 0 {
        return Err(code_ee(format!(
            "函数 {name}：第 {arg_no} 个参数超出范围（{v}，允许 {}..{} 且不为 0）",
            i32::MIN,
            i32::MAX
        )));
    }
    Ok(v as i32)
}

impl GraphicsPort for HostGraphicsState {
    // ── 位图缓存开关 ──

    fn bitmap_cache_enable(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let Some(v) = args.first().and_then(|v| v.as_ref()) else {
            return Err(code_ee("函数 BITMAP_CACHE_ENABLE：第1个参数不能省略".into()));
        };
        let on = match v {
            Value::Int(x) => *x != 0,
            _ => return Err(code_ee("函数参数类型错误：需要数值".into())),
        };
        self.bitmap_cache_enabled = on;
        Ok(Value::Int(0))
    }

    // ── 定时器 ──

    fn setanimetimer(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let Some(v) = args.first().and_then(|v| v.as_ref()) else {
            return Err(code_ee("SETANIMETIMER函数: 第1个参数不能省略".into()));
        };
        let ms = match v {
            Value::Int(x) => *x,
            _ => return Err(code_ee("函数参数类型错误：需要数值".into())),
        };
        self.apply_set_timer(ms)
    }

    fn getanimetimer(&mut self, _args: &[Option<Value>]) -> Result<Value, ErbError> {
        Ok(Value::Int(self.read_timer_ms()))
    }

    // ── 缓冲生命周期 ──

    fn gcreate(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let mut g = read_gfx(&self.gfx, args, 0, "GCREATE")?;
        if g.is_created() {
            return Ok(Value::Int(0));
        }
        let (w, h) = read_point(args, 1, "GCREATE")?;
        if w <= 0 {
            return Err(code_ee(format!("函数 GCREATE：宽度必须为正数（{w}）")));
        }
        if i64::from(w) > MAX_IMAGE_SIZE {
            return Err(code_ee(format!(
                "函数 GCREATE：宽度超过上限 {MAX_IMAGE_SIZE}（{w}）"
            )));
        }
        if h <= 0 {
            return Err(code_ee(format!("函数 GCREATE：高度必须为正数（{h}）")));
        }
        if i64::from(h) > MAX_IMAGE_SIZE {
            return Err(code_ee(format!(
                "函数 GCREATE：高度超过上限 {MAX_IMAGE_SIZE}（{h}）"
            )));
        }
        g.create(w as usize, h as usize);
        Ok(Value::Int(1))
    }

    fn gcreatefromfile(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        // 4.981 蛇版 Creator.Method.cs:7865-7926；Kotlin GraphicsMethods.kt:139-164。
        // 编号校验/惰性登记与 GCREATE 同式（FunctionMethodCreator.cs:9325-9337 ReadGraphics）。
        // 已创建先返 0（C# :7880-7882），避免无谓读盘。
        {
            let g = read_gfx(&self.gfx, args, 0, "GCREATEFROMFILE")?;
            if g.is_created() {
                return Ok(Value::Int(0));
            }
        }
        let filename = sv_at(args, 1)?;
        // 第 3 参在场时必须是整数（Kotlin `iv` / C# `GetIntValue` 抛错）；仅缺席槽取 0。
        let is_relative = match args.get(2).and_then(|v| v.as_ref()) {
            None => 0,
            Some(_) => iv_at(args, 2)?,
        };
        let path = self.resolve_asset_path(&filename, is_relative);
        // 读字节/解码任何失败（文件缺失、坏 PNG、不支持格式、尺寸超限）一律折 0，
        // 对齐原版 Utils.LoadImage 空 catch（Creator.Method.cs:7895-7925），不升级 CodeEE。
        let Ok(bytes) = self.file_reader.read_file(&path) else {
            return Ok(Value::Int(0));
        };
        // 先走注入解码通道（WebP/GIF 等宿主解码器）；未注入或解不出回落 core 自带 PNG。
        let path_key = path.to_string_lossy().into_owned();
        let Some((w, h, pixels)) = self
            .decode_image_argb(&path_key, &bytes)
            .or_else(|| decode_png_argb(&bytes))
        else {
            return Ok(Value::Int(0));
        };
        if w > MAX_IMAGE_SIZE as usize || h > MAX_IMAGE_SIZE as usize {
            return Ok(Value::Int(0));
        }
        let mut g = read_gfx(&self.gfx, args, 0, "GCREATEFROMFILE")?;
        if !g.create_from_argb(w, h, pixels) {
            return Ok(Value::Int(0));
        }
        Ok(Value::Int(1))
    }

    fn gcreated(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let g = read_gfx(&self.gfx, args, 0, "GCREATED")?;
        Ok(Value::Int(if g.is_created() { 1 } else { 0 }))
    }

    fn gwidth(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let g = read_gfx(&self.gfx, args, 0, "GWIDTH")?;
        Ok(Value::Int(i64::from(g.width())))
    }

    fn gheight(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let g = read_gfx(&self.gfx, args, 0, "GHEIGHT")?;
        Ok(Value::Int(i64::from(g.height())))
    }

    fn gdispose(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let mut g = read_gfx(&self.gfx, args, 0, "GDISPOSE")?;
        if !g.is_created() {
            return Ok(Value::Int(0));
        }
        g.dispose();
        Ok(Value::Int(1))
    }

    fn gclear(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let mut g = read_gfx(&self.gfx, args, 0, "GCLEAR")?;
        // ReadColor 在 IsCreated 判定之前（`GraphicsMethods.kt:2338-2345`）。
        let color = read_color(args, 1, "GCLEAR")?;
        if !g.is_created() {
            return Ok(Value::Int(0));
        }
        match args.len() {
            2 => {
                g.clear(color);
                Ok(Value::Int(1))
            }
            6 => {
                let x = int_arg(args, 2, "GCLEAR")?;
                let y = int_arg(args, 3, "GCLEAR")?;
                let w = int_arg(args, 4, "GCLEAR")?;
                let h = int_arg(args, 5, "GCLEAR")?;
                g.clear_rect(x, y, w, h, color);
                Ok(Value::Int(1))
            }
            n => Err(code_ee(format!(
                "函数 GCLEAR 的参数个数不匹配（需要 2 或 6 个）：实际 {n} 个"
            ))),
        }
    }

    fn gfillrectangle(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let mut g = read_gfx(&self.gfx, args, 0, "GFILLRECTANGLE")?;
        if !g.is_created() {
            return Ok(Value::Int(0));
        }
        let (x, y, w, h) = read_rect(args, 1, "GFILLRECTANGLE")?;
        let color = g.brush_color().unwrap_or(DEFAULT_BACK_COLOR);
        g.fill_rect(x, y, w, h, color, false);
        Ok(Value::Int(1))
    }

    // ── 像素与画刷/画笔 ──

    fn gsetcolor(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let mut g = read_gfx(&self.gfx, args, 0, "GSETCOLOR")?;
        if !g.is_created() {
            return Ok(Value::Int(0));
        }
        let color = read_color(args, 1, "GSETCOLOR")?;
        let (x, y) = read_point(args, 2, "GSETCOLOR")?;
        // 原版边界判断把 X 写了两遍、Y 只判上界（:6287），照抄。
        if x < 0 || x >= g.width() || y >= g.height() {
            return Ok(Value::Int(0));
        }
        if y < 0 {
            return Err(code_ee(format!("函数 GSETCOLOR：y 坐标越界（{y}）")));
        }
        g.set_pixel(x, y, color);
        Ok(Value::Int(1))
    }

    fn ggetcolor(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let g = read_gfx(&self.gfx, args, 0, "GGETCOLOR")?;
        if !g.is_created() {
            return Ok(Value::Int(-1));
        }
        let (x, y) = read_point(args, 1, "GGETCOLOR")?;
        if x < 0 || x >= g.width() || y >= g.height() {
            return Ok(Value::Int(-1));
        }
        if y < 0 {
            return Err(code_ee(format!("函数 GGETCOLOR：y 坐标越界（{y}）")));
        }
        Ok(Value::Int(i64::from(g.pixel_at(x, y))))
    }

    fn gsetbrush(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let mut g = read_gfx(&self.gfx, args, 0, "GSETBRUSH")?;
        if !g.is_created() {
            return Ok(Value::Int(0));
        }
        let color = read_color(args, 1, "GSETBRUSH")?;
        g.set_brush_color(color);
        Ok(Value::Int(1))
    }

    fn ggetbrush(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let g = read_gfx(&self.gfx, args, 0, "GGETBRUSH")?;
        if !g.is_created() {
            return Ok(Value::Int(0));
        }
        match g.brush_color() {
            Some(c) => Ok(Value::Int(i64::from(c))),
            // 原版 ((SolidBrush)Brush).Color 在未设置时是 NullReferenceException（:6191）。
            None => Err(code_ee(format!(
                "函数 GGETBRUSH：缓冲区 {} 未设置画刷（原版此处抛 NullReferenceException）",
                g.id()
            ))),
        }
    }

    fn gsetpen(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let mut g = read_gfx(&self.gfx, args, 0, "GSETPEN")?;
        if !g.is_created() {
            return Ok(Value::Int(0));
        }
        let color = read_color(args, 1, "GSETPEN")?;
        g.set_pen_color(color);
        g.set_pen_width(i64::from(int_arg(args, 2, "GSETPEN")?));
        Ok(Value::Int(1))
    }

    fn ggetpen(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let g = read_gfx(&self.gfx, args, 0, "GGETPEN")?;
        if !g.is_created() {
            return Ok(Value::Int(0));
        }
        match g.pen_color() {
            Some(c) => Ok(Value::Int(i64::from(c))),
            // 原版 graphicsImage.Pen.Color 在 Pen 未设置时是 NullReferenceException（:6189）。
            None => Err(code_ee(format!(
                "函数 GGETPEN：缓冲区 {} 未设置画笔（原版此处抛 NullReferenceException）",
                g.id()
            ))),
        }
    }

    fn ggetpenwidth(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let g = read_gfx(&self.gfx, args, 0, "GGETPENWIDTH")?;
        if !g.is_created() {
            return Ok(Value::Int(0));
        }
        if g.pen_color().is_none() {
            return Err(code_ee(format!(
                "函数 GGETPENWIDTH：缓冲区 {} 未设置画笔（原版此处抛 NullReferenceException）",
                g.id()
            )));
        }
        Ok(Value::Int(g.pen_width()))
    }

    fn gdrawline(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let mut g = read_gfx(&self.gfx, args, 0, "GDRAWLINE")?;
        if !g.is_created() {
            return Ok(Value::Int(0));
        }
        let (x1, y1) = read_point(args, 1, "GDRAWLINE")?;
        let (x2, y2) = read_point(args, 3, "GDRAWLINE")?;
        let color = g.pen_color().unwrap_or(DEFAULT_FORE_COLOR);
        g.draw_line(x1, y1, x2, y2, color);
        Ok(Value::Int(1))
    }

    // ── G* 缓冲合成（GDRAWG / GDRAWSPRITE；颜色矩阵显式报不支持，不静默忽略） ──

    /// GDRAWG：把源 G* 缓冲按源矩形贴进目标 G* 缓冲（10/11 参；第 11 参颜色矩阵存在时
    /// 明确报 CodeEE「宿主不支持颜色矩阵实参」，不把它静默当成缺席）。
    /// 语义锚：Kotlin `GraphicsMethods.gdrawG` :1707-1727；`GraphicsBuffer.blitFrom`。
    fn gdrawg(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        const NAME: &str = "GDRAWG";
        if args.len() != 10 && args.len() != 11 {
            return Err(code_ee(format!(
                "函数 {NAME} 的参数个数不匹配（需要 10 或 11 个）：实际 {} 个",
                args.len()
            )));
        }
        reject_color_matrix(NAME, args, 10)?;
        let src_id = gfx_id_at(args, 1, NAME)?;
        let src_snap = self.snapshot_buffer(src_id);
        let Some(src_buf) = src_snap else {
            return Ok(Value::Int(0));
        };
        let dx = int_arg(args, 2, NAME)?;
        let dy = int_arg(args, 3, NAME)?;
        let dw = int_arg(args, 4, NAME)?;
        let dh = int_arg(args, 5, NAME)?;
        let sx = int_arg(args, 6, NAME)?;
        let sy = int_arg(args, 7, NAME)?;
        let sw = int_arg(args, 8, NAME)?;
        let sh = int_arg(args, 9, NAME)?;
        if dw == 0 || dh == 0 || sw == 0 || sh == 0 {
            return Err(code_ee(format!("函数 {NAME}：宽/高参数不能为 0")));
        }
        let mut dst = read_gfx(&self.gfx, args, 0, NAME)?;
        if !dst.is_created() {
            return Ok(Value::Int(0));
        }
        dst.blit_from(&src_buf, dx, dy, dw, dh, sx, sy, sw, sh);
        Ok(Value::Int(1))
    }

    /// GDRAWSPRITE：按精灵名取登记表记录（父缓冲 + 源矩形 + 目标尺寸），贴进目标 G* 缓冲。
    /// 语义锚：Kotlin `gdrawSprite` :1404-1451、`drawSpriteTo` :1460-1515；静态精灵分支。
    fn gdrawsprite(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        const NAME: &str = "GDRAWSPRITE";
        if !matches!(args.len(), 2 | 4 | 6 | 7) {
            return Err(code_ee(format!(
                "函数 {NAME}：仅支持 2/4/6/7 个参数，实际 {} 个",
                args.len()
            )));
        }
        reject_color_matrix(NAME, args, 6)?;
        let _dst_id = gfx_id_at(args, 0, NAME)?;
        let name = sv_at(args, 1)?;
        let key = sprite_key(&name);
        let Some(entry) = self.sprites.borrow().get(&key).cloned() else {
            return Ok(Value::Int(0));
        };
        // 静态精灵取 SrcRectangle/DestBaseSize；动画精灵取首帧（未加帧 → 无内容可画）。
        let Some((gid, sx, sy, sw, sh, base_w, base_h)) = (match &entry.shape {
            SpriteShape::Static(rec) => Some((
                rec.gid,
                rec.src_x,
                rec.src_y,
                rec.src_w,
                rec.src_h,
                rec.dest_w,
                rec.dest_h,
            )),
            SpriteShape::Anime(anime) => anime.frames.first().map(|f| {
                (
                    f.gid,
                    f.src_x,
                    f.src_y,
                    f.src_w,
                    f.src_h,
                    i64::from(f.src_w),
                    i64::from(f.src_h),
                )
            }),
        }) else {
            return Ok(Value::Int(0));
        };
        if base_w <= 0 || base_h <= 0 || sw <= 0 || sh <= 0 {
            return Ok(Value::Int(0));
        }
        let Some(src_buf) = self.snapshot_buffer(gid) else {
            return Ok(Value::Int(0));
        };
        let (dx, dy, dw, dh) = match args.len() {
            2 => (0, 0, base_w as i32, base_h as i32),
            4 => (
                int_arg(args, 2, NAME)?,
                int_arg(args, 3, NAME)?,
                base_w as i32,
                base_h as i32,
            ),
            _ => read_rect(args, 2, NAME)?,
        };
        let mut dst = read_gfx(&self.gfx, args, 0, NAME)?;
        if !dst.is_created() {
            return Ok(Value::Int(0));
        }
        dst.blit_from(
            &src_buf,
            dx,
            dy,
            dw,
            dh,
            sx,
            sy,
            sw,
            sh,
        );
        Ok(Value::Int(1))
    }

    // ── CBG ──

    fn cbgsetg(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let g = read_gfx(&self.gfx, args, 0, "CBGSETG")?;
        if !g.is_created() {
            return Ok(Value::Int(0));
        }
        let gid = g.id();
        let (x, y) = read_point(args, 1, "CBGSETG")?;
        let depth = check_depth(args, 3, "CBGSETG", 4)?;
        self.cbg.add(CbgLayer {
            depth,
            image: CbgImage::Graphics(gid),
            x,
            y,
            width: 0,
            height: 0,
            opacity: 255,
            is_button: false,
            button_value: 0,
            tooltip: None,
        });
        Ok(Value::Int(1))
    }

    fn cbgsetbuttonsprite(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        if args.len() != 6 && args.len() != 7 {
            return Err(code_ee(format!(
                "函数 CBGSETBUTTONSPRITE 的参数个数不匹配（需要 6 或 7 个）：实际 {} 个",
                args.len()
            )));
        }
        let value = iv_at(args, 0)?;
        if !(0..=16_777_215).contains(&value) {
            return Ok(Value::Int(0));
        }
        // 精灵名解析：Kotlin `sprites().find(name)?.name ?: name.uppercase()`。
        // Rust 宿主已接入共享精灵表（HostSprite/共享 registry），键一律由 sprite_key
        // 归一（大写不 trim）；在规范键存储下等价于查表命中名或 uppercase 回退。
        let name_n = sprite_key(&sv_at(args, 1)?);
        let name_b = sprite_key(&sv_at(args, 2)?);
        let (x, y) = read_point(args, 3, "CBGSETBUTTONSPRITE")?;
        let depth = check_depth(args, 5, "CBGSETBUTTONSPRITE", 6)?;
        let tooltip = if args.len() > 6 {
            Some(sv_at(args, 6)?)
        } else {
            None
        };
        self.cbg.add(CbgLayer {
            depth,
            image: CbgImage::Sprite {
                name: name_n,
                name_b: Some(name_b),
            },
            x,
            y,
            width: 0,
            height: 0,
            opacity: 255,
            is_button: true,
            button_value: value as i32,
            tooltip,
        });
        Ok(Value::Int(1))
    }

    /// CBGSETSPRITE / CBGSETCIMG：8 参精灵背景（`name, x, y, depth, w, h, opacity, CM`）。
    /// 锚：C# `Creator.Method.cs:8857-8888`；x/y/depth/w/h/opacity 均可省略，缺省 0/0/1/0/0/255。
    /// 第 8 参颜色矩阵：存在（非省略占位）时明确报 CodeEE，不静默当缺席。
    fn cbgsetsprite(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        const NAME: &str = "CBGSETSPRITE";
        reject_color_matrix(NAME, args, 7)?;
        let name = sv_at(args, 0)?;
        let key = sprite_key(&name);
        if self.sprites.borrow().get(&key).is_none() {
            return Ok(Value::Int(0));
        }
        let x = opt_int_arg(args, 1, NAME)?.unwrap_or(0);
        let y = opt_int_arg(args, 2, NAME)?.unwrap_or(0);
        let depth = match args.get(3).and_then(|v| v.as_ref()) {
            None => 1,
            Some(_) => check_depth(args, 3, NAME, 4)?,
        };
        let width = opt_int_arg(args, 4, NAME)?.unwrap_or(0);
        let height = opt_int_arg(args, 5, NAME)?.unwrap_or(0);
        let opacity = opt_int_arg(args, 6, NAME)?.unwrap_or(255);
        self.cbg.add(CbgLayer {
            depth,
            image: CbgImage::Sprite {
                name,
                name_b: None,
            },
            x,
            y,
            width,
            height,
            opacity,
            is_button: false,
            button_value: 0,
            tooltip: None,
        });
        Ok(Value::Int(1))
    }

    fn cbgsetbmapg(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let g = read_gfx(&self.gfx, args, 0, "CBGSETBMAPG")?;
        if !g.is_created() {
            return Ok(Value::Int(0));
        }
        let gid = g.id();
        if self.cbg.button_map_gid() == Some(gid) {
            return Ok(Value::Int(0));
        }
        self.cbg.set_button_map_gid(gid);
        Ok(Value::Int(1))
    }

    fn cbgclear(&mut self, _args: &[Option<Value>]) -> Result<Value, ErbError> {
        self.cbg.clear();
        Ok(Value::Int(1))
    }

    fn cbgclearbutton(&mut self, _args: &[Option<Value>]) -> Result<Value, ErbError> {
        self.cbg.clear_buttons();
        Ok(Value::Int(1))
    }

    fn cbgremovebmap(&mut self, _args: &[Option<Value>]) -> Result<Value, ErbError> {
        self.cbg.clear_button_map();
        Ok(Value::Int(1))
    }

    fn cbgremoverange(&mut self, args: &[Option<Value>]) -> Result<Value, ErbError> {
        let zmin = int_arg(args, 0, "CBGREMOVERANGE")?;
        let zmax = int_arg(args, 1, "CBGREMOVERANGE")?;
        self.cbg.remove_range(zmin, zmax);
        Ok(Value::Int(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HostBundle;

    fn err_msg(r: Result<Value, ErbError>) -> String {
        match r {
            Err(ErbError::Code { kind, message, line }) => {
                assert_eq!(kind, CodeErrorKind::Other);
                assert_eq!(line, 0);
                message.to_string()
            }
            other => panic!("expected CodeEE, got {other:?}"),
        }
    }

    fn ints(vals: &[i64]) -> Vec<Option<Value>> {
        vals.iter().map(|v| Some(Value::Int(*v))).collect()
    }

    fn gcall(h: &mut HostBundle, name: &str, args: &[Option<Value>]) -> Result<Value, ErbError> {
        h.invoke_stateful_named(name, args)
    }

    // ── 定时器（既有） ──

    #[test]
    fn default_answers_zero() {
        let mut h = HostGraphicsState::default();
        assert_eq!(h.raw_timer_ms(), 0);
        assert_eq!(h.getanimetimer(&[]).unwrap(), Value::Int(0));
    }

    #[test]
    fn set_then_get_roundtrips_and_clamps_low_positive_on_read() {
        let mut h = HostGraphicsState::default();
        assert_eq!(h.setanimetimer(&[Some(Value::Int(500))]).unwrap(), Value::Int(1));
        assert_eq!(h.raw_timer_ms(), 500);
        assert_eq!(h.getanimetimer(&[]).unwrap(), Value::Int(500));

        assert_eq!(h.setanimetimer(&[Some(Value::Int(5))]).unwrap(), Value::Int(1));
        assert_eq!(h.raw_timer_ms(), 5, "write side keeps raw value");
        assert_eq!(h.getanimetimer(&[]).unwrap(), Value::Int(10));

        assert_eq!(h.setanimetimer(&[Some(Value::Int(0))]).unwrap(), Value::Int(1));
        assert_eq!(h.getanimetimer(&[]).unwrap(), Value::Int(0));

        assert_eq!(h.setanimetimer(&[Some(Value::Int(-3))]).unwrap(), Value::Int(1));
        assert_eq!(h.getanimetimer(&[]).unwrap(), Value::Int(0));

        assert_eq!(h.setanimetimer(&[Some(Value::Int(32767))]).unwrap(), Value::Int(1));
        assert_eq!(h.getanimetimer(&[]).unwrap(), Value::Int(32767));

        assert_eq!(
            h.setanimetimer(&[Some(Value::Int(i64::from(i32::MIN)))]).unwrap(),
            Value::Int(1)
        );
        assert_eq!(h.getanimetimer(&[]).unwrap(), Value::Int(0));
    }

    #[test]
    fn out_of_range_is_codeee_with_exact_kotlin_text() {
        let mut h = HostGraphicsState::default();
        assert_eq!(
            err_msg(h.setanimetimer(&[Some(Value::Int(32768))])),
            "函数 SETANIMETIMER：第 1 个参数超出范围（32768，允许 -2147483648..32767）"
        );
        assert_eq!(
            err_msg(h.setanimetimer(&[Some(Value::Int(-2147483649))])),
            "函数 SETANIMETIMER：第 1 个参数超出范围（-2147483649，允许 -2147483648..32767）"
        );
        // 越界失败不得污染已写状态。
        h.setanimetimer(&[Some(Value::Int(500))]).unwrap();
        assert!(h.setanimetimer(&[Some(Value::Int(32768))]).is_err());
        assert_eq!(h.raw_timer_ms(), 500);
    }

    #[test]
    fn non_int_and_missing_arg_are_codeee() {
        let mut h = HostGraphicsState::default();
        assert_eq!(
            err_msg(h.setanimetimer(&[Some(Value::Str(ErbStr::from_str("x")))])),
            "函数参数类型错误：需要数值"
        );
        assert_eq!(
            err_msg(h.setanimetimer(&[None])),
            "SETANIMETIMER函数: 第1个参数不能省略"
        );
        assert_eq!(err_msg(h.setanimetimer(&[])), "SETANIMETIMER函数: 第1个参数不能省略");
    }

    // ── 缓冲生命周期 ──

    #[test]
    fn gcreate_validation_and_lifecycle() {
        let mut h = HostBundle::new();
        // 未创建：GWIDTH/GHEIGHT=0，GCREATED=0。
        assert_eq!(gcall(&mut h, "GWIDTH", &ints(&[3])).unwrap(), Value::Int(0));
        assert_eq!(gcall(&mut h, "GHEIGHT", &ints(&[3])).unwrap(), Value::Int(0));
        assert_eq!(gcall(&mut h, "GCREATED", &ints(&[3])).unwrap(), Value::Int(0));
        // 维度校验（Int32 溢出先报超范围）。
        assert_eq!(
            err_msg(gcall(&mut h, "GCREATE", &ints(&[3, 0, 2]))),
            "函数 GCREATE：宽度必须为正数（0）"
        );
        assert_eq!(
            err_msg(gcall(&mut h, "GCREATE", &ints(&[3, -1, 2]))),
            "函数 GCREATE：宽度必须为正数（-1）"
        );
        assert_eq!(
            err_msg(gcall(&mut h, "GCREATE", &ints(&[3, 8193, 2]))),
            "函数 GCREATE：宽度超过上限 8192（8193）"
        );
        assert_eq!(
            err_msg(gcall(&mut h, "GCREATE", &ints(&[3, 2, 0]))),
            "函数 GCREATE：高度必须为正数（0）"
        );
        assert_eq!(
            err_msg(gcall(&mut h, "GCREATE", &ints(&[3, 2, 8193]))),
            "函数 GCREATE：高度超过上限 8192（8193）"
        );
        assert_eq!(
            err_msg(gcall(&mut h, "GCREATE", &ints(&[3, 2_147_483_648, 2]))),
            "函数 GCREATE：第 2 个参数超出 Int 范围（2147483648）"
        );
        assert_eq!(
            err_msg(gcall(&mut h, "GCREATE", &ints(&[-1, 2, 2]))),
            "函数 GCREATE：图形编号不能为负（-1）"
        );
        // 失败后仍未创建。
        assert_eq!(gcall(&mut h, "GCREATED", &ints(&[3])).unwrap(), Value::Int(0));
        // 成功。
        assert_eq!(gcall(&mut h, "GCREATE", &ints(&[3, 6, 4])).unwrap(), Value::Int(1));
        assert_eq!(gcall(&mut h, "GCREATED", &ints(&[3])).unwrap(), Value::Int(1));
        assert_eq!(gcall(&mut h, "GWIDTH", &ints(&[3])).unwrap(), Value::Int(6));
        assert_eq!(gcall(&mut h, "GHEIGHT", &ints(&[3])).unwrap(), Value::Int(4));
        // 已创建再 GCREATE → 0 且不动原缓冲。
        assert_eq!(gcall(&mut h, "GCREATE", &ints(&[3, 2, 2])).unwrap(), Value::Int(0));
        assert_eq!(gcall(&mut h, "GWIDTH", &ints(&[3])).unwrap(), Value::Int(6));
        // GDISPOSE → 1，之后 GCREATE → 0（未创建），再 GCREATE → 1。
        assert_eq!(gcall(&mut h, "GDISPOSE", &ints(&[3])).unwrap(), Value::Int(1));
        assert_eq!(gcall(&mut h, "GDISPOSE", &ints(&[3])).unwrap(), Value::Int(0));
        assert_eq!(gcall(&mut h, "GCREATED", &ints(&[3])).unwrap(), Value::Int(0));
        assert_eq!(gcall(&mut h, "GCREATE", &ints(&[3, 1, 1])).unwrap(), Value::Int(1));
        // 惰性登记：GCREATED(99)=0 但池里已有条目。
        assert_eq!(gcall(&mut h, "GCREATED", &ints(&[99])).unwrap(), Value::Int(0));
        assert!(h.graphics().buffer(99).is_some());
    }

    #[test]
    fn gclear_full_and_rect_with_alpha_zero() {
        let mut h = HostBundle::new();
        assert_eq!(gcall(&mut h, "GCREATE", &ints(&[10, 4, 4])).unwrap(), Value::Int(1));
        // 全清：alpha=0 写全 0（golden pc-golden-root.txt:642 口径）。
        assert_eq!(gcall(&mut h, "GCLEAR", &ints(&[10, 0xFFFF_FFFF])).unwrap(), Value::Int(1));
        assert_eq!(
            gcall(&mut h, "GGETCOLOR", &ints(&[10, 0, 0])).unwrap(),
            Value::Int(0xFFFF_FFFF)
        );
        assert_eq!(gcall(&mut h, "GCLEAR", &ints(&[10, 0x0000_00FF])).unwrap(), Value::Int(1));
        assert_eq!(gcall(&mut h, "GGETCOLOR", &ints(&[10, 2, 2])).unwrap(), Value::Int(0));
        // 6 参矩形清（replace）：alpha=0 清、alpha≠0 直填。
        assert_eq!(gcall(&mut h, "GCLEAR", &ints(&[10, 0xFF11_2233])).unwrap(), Value::Int(1));
        assert_eq!(
            gcall(&mut h, "GCLEAR", &ints(&[10, 0x0000_0000, 1, 1, 2, 2],)).unwrap(),
            Value::Int(1)
        );
        assert_eq!(gcall(&mut h, "GGETCOLOR", &ints(&[10, 1, 1])).unwrap(), Value::Int(0));
        assert_eq!(gcall(&mut h, "GGETCOLOR", &ints(&[10, 2, 2])).unwrap(), Value::Int(0));
        assert_eq!(
            gcall(&mut h, "GGETCOLOR", &ints(&[10, 0, 0])).unwrap(),
            Value::Int(0xFF11_2233)
        );
        // 非法参数个数（arity 允许 3..5）。
        assert_eq!(
            err_msg(gcall(&mut h, "GCLEAR", &ints(&[10, 0, 1]))),
            "函数 GCLEAR 的参数个数不匹配（需要 2 或 6 个）：实际 3 个"
        );
        // 颜色在创建判定之前校验：未创建也先报颜色越界。
        assert_eq!(
            err_msg(gcall(&mut h, "GCLEAR", &ints(&[77, -1]))),
            "函数 GCLEAR：颜色值超出 ARGB 范围（-1）"
        );
        assert_eq!(
            err_msg(gcall(&mut h, "GCLEAR", &ints(&[77, 0x1_0000_0000]))),
            "函数 GCLEAR：颜色值超出 ARGB 范围（4294967296）"
        );
        // 未创建的合法清屏 → 0。
        assert_eq!(gcall(&mut h, "GCLEAR", &ints(&[77, 0xFF000000])).unwrap(), Value::Int(0));
    }

    #[test]
    fn gfillrectangle_uses_brush_or_default_back_color() {
        let mut h = HostBundle::new();
        assert_eq!(gcall(&mut h, "GCREATE", &ints(&[5, 4, 3])).unwrap(), Value::Int(1));
        // 未设画刷 → DEFAULT_BACK_COLOR（0xFF000000）。
        assert_eq!(
            gcall(&mut h, "GFILLRECTANGLE", &ints(&[5, 1, 1, 2, 2])).unwrap(),
            Value::Int(1)
        );
        assert_eq!(gcall(&mut h, "GGETCOLOR", &ints(&[5, 2, 2])).unwrap(), Value::Int(0xFF000000));
        assert_eq!(gcall(&mut h, "GGETCOLOR", &ints(&[5, 0, 0])).unwrap(), Value::Int(0));
        // 设画刷 → 用画刷；半透明走 blendPixel（先清成不透明白底再半透明黑）。
        assert_eq!(gcall(&mut h, "GCLEAR", &ints(&[5, 0xFFFF_FFFF])).unwrap(), Value::Int(1));
        assert_eq!(gcall(&mut h, "GSETBRUSH", &ints(&[5, 0xFF00_FF00])).unwrap(), Value::Int(1));
        assert_eq!(
            gcall(&mut h, "GFILLRECTANGLE", &ints(&[5, 0, 0, 4, 3])).unwrap(),
            Value::Int(1)
        );
        assert_eq!(gcall(&mut h, "GGETCOLOR", &ints(&[5, 3, 2])).unwrap(), Value::Int(0xFF00_FF00));
        // alpha==0 的画刷：非 replace 填充早退不写。
        assert_eq!(gcall(&mut h, "GSETBRUSH", &ints(&[5, 0x0000_FFFF])).unwrap(), Value::Int(1));
        assert_eq!(
            gcall(&mut h, "GFILLRECTANGLE", &ints(&[5, 0, 0, 4, 3])).unwrap(),
            Value::Int(1)
        );
        assert_eq!(gcall(&mut h, "GGETCOLOR", &ints(&[5, 0, 0])).unwrap(), Value::Int(0xFF00_FF00));
        // 宽高为 0 → CodeEE。
        assert_eq!(
            err_msg(gcall(&mut h, "GFILLRECTANGLE", &ints(&[5, 0, 0, 0, 2]))),
            "函数 GFILLRECTANGLE：第 4 个参数不能为 0"
        );
        assert_eq!(
            err_msg(gcall(&mut h, "GFILLRECTANGLE", &ints(&[5, 0, 0, 2, 0]))),
            "函数 GFILLRECTANGLE：第 5 个参数不能为 0"
        );
        // 未创建 → 0（不校验矩形）。
        assert_eq!(
            gcall(&mut h, "GFILLRECTANGLE", &ints(&[88, 0, 0, 0, 0])).unwrap(),
            Value::Int(0)
        );
    }

    #[test]
    fn gsetcolor_ggetcolor_bounds_and_y_negative() {
        let mut h = HostBundle::new();
        assert_eq!(gcall(&mut h, "GSETCOLOR", &ints(&[1, 0xFFFF_FFFF, 0, 0])).unwrap(), Value::Int(0));
        assert_eq!(gcall(&mut h, "GGETCOLOR", &ints(&[1, 0, 0])).unwrap(), Value::Int(-1));
        assert_eq!(gcall(&mut h, "GCREATE", &ints(&[1, 3, 2])).unwrap(), Value::Int(1));
        // 颜色 0xFF00FF00（写法与 golden 641 行同构：颜色参数放对位置）。
        assert_eq!(
            gcall(&mut h, "GSETCOLOR", &ints(&[1, 0xFF0000, 1, 1])).unwrap(),
            Value::Int(1)
        );
        assert_eq!(gcall(&mut h, "GGETCOLOR", &ints(&[1, 1, 1])).unwrap(), Value::Int(0xFF0000));
        // x 越界（<0 或 >=w）或 y>=h → 0 / -1。
        assert_eq!(gcall(&mut h, "GSETCOLOR", &ints(&[1, 0xFFFFFFFF, -1, 0])).unwrap(), Value::Int(0));
        assert_eq!(gcall(&mut h, "GSETCOLOR", &ints(&[1, 0xFFFFFFFF, 3, 0])).unwrap(), Value::Int(0));
        assert_eq!(gcall(&mut h, "GSETCOLOR", &ints(&[1, 0xFFFFFFFF, 0, 2])).unwrap(), Value::Int(0));
        assert_eq!(gcall(&mut h, "GGETCOLOR", &ints(&[1, -1, 0])).unwrap(), Value::Int(-1));
        assert_eq!(gcall(&mut h, "GGETCOLOR", &ints(&[1, 3, 0])).unwrap(), Value::Int(-1));
        assert_eq!(gcall(&mut h, "GGETCOLOR", &ints(&[1, 0, 2])).unwrap(), Value::Int(-1));
        // y<0 且 x 在界内：原版落 Bitmap.SetPixel/GetPixel 异常 → CodeEE。
        assert_eq!(
            err_msg(gcall(&mut h, "GSETCOLOR", &ints(&[1, 0xFFFFFFFF, 0, -1]))),
            "函数 GSETCOLOR：y 坐标越界（-1）"
        );
        assert_eq!(
            err_msg(gcall(&mut h, "GGETCOLOR", &ints(&[1, 0, -1]))),
            "函数 GGETCOLOR：y 坐标越界（-1）"
        );
        // ARGB 超出 32 位无符号范围。
        assert_eq!(
            err_msg(gcall(&mut h, "GSETCOLOR", &ints(&[1, -1, 0, 0]))),
            "函数 GSETCOLOR：颜色值超出 ARGB 范围（-1）"
        );
        // 透明像素直接写入（GSETCOLOR 是直写不是合成），回读 0。
        assert_eq!(gcall(&mut h, "GSETCOLOR", &ints(&[1, 0, 2, 0])).unwrap(), Value::Int(1));
        assert_eq!(gcall(&mut h, "GGETCOLOR", &ints(&[1, 2, 0])).unwrap(), Value::Int(0));
    }

    #[test]
    fn brushes_and_pens_unset_are_codeee_not_fake_values() {
        let mut h = HostBundle::new();
        for name in ["GGETBRUSH", "GGETPEN", "GGETPENWIDTH"] {
            assert_eq!(gcall(&mut h, name, &ints(&[4])).unwrap(), Value::Int(0), "{name} uncreated");
        }
        assert_eq!(gcall(&mut h, "GCREATE", &ints(&[4, 2, 2])).unwrap(), Value::Int(1));
        assert_eq!(
            err_msg(gcall(&mut h, "GGETBRUSH", &ints(&[4]))),
            "函数 GGETBRUSH：缓冲区 4 未设置画刷（原版此处抛 NullReferenceException）"
        );
        assert_eq!(
            err_msg(gcall(&mut h, "GGETPEN", &ints(&[4]))),
            "函数 GGETPEN：缓冲区 4 未设置画笔（原版此处抛 NullReferenceException）"
        );
        assert_eq!(
            err_msg(gcall(&mut h, "GGETPENWIDTH", &ints(&[4]))),
            "函数 GGETPENWIDTH：缓冲区 4 未设置画笔（原版此处抛 NullReferenceException）"
        );
        assert_eq!(
            gcall(&mut h, "GSETBRUSH", &ints(&[4, 0xFF12_3456])).unwrap(),
            Value::Int(1)
        );
        assert_eq!(
            gcall(&mut h, "GGETBRUSH", &ints(&[4])).unwrap(),
            Value::Int(0xFF12_3456)
        );
        // GSETPEN 同时设颜色与宽度（默认宽 1）。
        assert_eq!(
            gcall(&mut h, "GSETPEN", &ints(&[4, 0xFF65_4321, 3])).unwrap(),
            Value::Int(1)
        );
        assert_eq!(gcall(&mut h, "GGETPEN", &ints(&[4])).unwrap(), Value::Int(0xFF65_4321));
        assert_eq!(gcall(&mut h, "GGETPENWIDTH", &ints(&[4])).unwrap(), Value::Int(3));
        // 未创建缓冲的写操作 → 0，且不改池中不存在的状态。
        assert_eq!(gcall(&mut h, "GSETBRUSH", &ints(&[5, 1])).unwrap(), Value::Int(0));
        assert_eq!(gcall(&mut h, "GSETPEN", &ints(&[5, 1, 2])).unwrap(), Value::Int(0));
        // 宽为负/超出 Int 范围：intArg 照收负数，超出 Int32 报范围（宽度不校验正负，照原版只存值）。
        assert_eq!(
            gcall(&mut h, "GSETPEN", &ints(&[4, 1, -5])).unwrap(),
            Value::Int(1)
        );
        assert_eq!(gcall(&mut h, "GGETPENWIDTH", &ints(&[4])).unwrap(), Value::Int(-5));
        // GDISPOSE 清画笔/画刷状态（dispose 复位）。
        assert_eq!(gcall(&mut h, "GDISPOSE", &ints(&[4])).unwrap(), Value::Int(1));
        assert_eq!(gcall(&mut h, "GCREATE", &ints(&[4, 2, 2])).unwrap(), Value::Int(1));
        assert_eq!(
            err_msg(gcall(&mut h, "GGETPENWIDTH", &ints(&[4]))),
            "函数 GGETPENWIDTH：缓冲区 4 未设置画笔（原版此处抛 NullReferenceException）"
        );
    }

    #[test]
    fn gdrawline_draws_with_pen_or_default_fore_color() {
        let mut h = HostBundle::new();
        assert_eq!(gcall(&mut h, "GDRAWLINE", &ints(&[2, 0, 0, 3, 3])).unwrap(), Value::Int(0));
        assert_eq!(gcall(&mut h, "GCREATE", &ints(&[2, 4, 4])).unwrap(), Value::Int(1));
        // 未设画笔 → DEFAULT_FORE_COLOR 0xFFC0C0C0。
        assert_eq!(
            gcall(&mut h, "GDRAWLINE", &ints(&[2, 0, 0, 3, 3])).unwrap(),
            Value::Int(1)
        );
        for i in 0..4i64 {
            assert_eq!(
                gcall(&mut h, "GGETCOLOR", &ints(&[2, i, i])).unwrap(),
                Value::Int(0xFFC0_C0C0),
                "diag {i}"
            );
        }
        assert_eq!(gcall(&mut h, "GGETCOLOR", &ints(&[2, 0, 3])).unwrap(), Value::Int(0));
        // 设画笔 → 用画笔色；裁剪路径不越界。
        assert_eq!(gcall(&mut h, "GSETPEN", &ints(&[2, 0xFFFF_0000, 1])).unwrap(), Value::Int(1));
        assert_eq!(
            gcall(&mut h, "GDRAWLINE", &ints(&[2, -2, 1, 10, 1])).unwrap(),
            Value::Int(1)
        );
        for x in 0..4i64 {
            assert_eq!(
                gcall(&mut h, "GGETCOLOR", &ints(&[2, x, 1])).unwrap(),
                Value::Int(0xFFFF_0000),
                "hline {x}"
            );
        }
        assert_eq!(gcall(&mut h, "GGETCOLOR", &ints(&[2, 0, 0])).unwrap(), Value::Int(0xFFC0_C0C0));
        // 极端坐标回绕保护：i32 最小/最大不 panic。
        assert_eq!(
            gcall(&mut h, "GDRAWLINE", &ints(&[2, i64::from(i32::MIN), 0, i64::from(i32::MAX), 3]))
                .unwrap(),
            Value::Int(1)
        );
    }

    #[test]
    fn cbg_layer_ops_and_button_map() {
        let mut h = HostBundle::new();
        assert_eq!(gcall(&mut h, "CBGCLEAR", &[]).unwrap(), Value::Int(1));
        // 未创建缓冲 → 0，不加层。
        assert_eq!(gcall(&mut h, "CBGSETG", &ints(&[4, 1, 2, 10])).unwrap(), Value::Int(0));
        assert_eq!(gcall(&mut h, "GCREATE", &ints(&[4, 2, 2])).unwrap(), Value::Int(1));
        assert_eq!(gcall(&mut h, "GCREATE", &ints(&[5, 2, 2])).unwrap(), Value::Int(1));
        // depth=0 → CodeEE（ArgIsOutOfRangeExcept）。
        assert_eq!(
            err_msg(gcall(&mut h, "CBGSETG", &ints(&[4, 1, 2, 0]))),
            "函数 CBGSETG：第 4 个参数超出范围（0，允许 -2147483648..2147483647 且不为 0）"
        );
        assert_eq!(gcall(&mut h, "CBGSETG", &ints(&[4, 1, 2, 10])).unwrap(), Value::Int(1));
        assert_eq!(gcall(&mut h, "CBGSETG", &ints(&[5, 3, 4, 20])).unwrap(), Value::Int(1));
        assert_eq!(gcall(&mut h, "CBGSETG", &ints(&[5, 3, 4, 30])).unwrap(), Value::Int(1));
        let layers = h.graphics().cbg().layers();
        assert_eq!(layers.len(), 3);
        // 降序稳定：30(同 depth 后者) 在前，10 在后。
        assert_eq!(
            layers.iter().map(|l| (l.depth, l.image.clone(), l.x, l.y)).collect::<Vec<_>>(),
            vec![
                (30, CbgImage::Graphics(5), 3, 4),
                (20, CbgImage::Graphics(5), 3, 4),
                (10, CbgImage::Graphics(4), 1, 2),
            ]
        );
        // 按钮精灵（name 在无精灵池时 uppercase）：(value, nameN, nameB, x, y, depth[, tooltip])。
        let btn: Vec<Option<Value>> = vec![
            Some(Value::Int(1)),
            Some(Value::Str(ErbStr::from_str("Walk"))),
            Some(Value::Str(ErbStr::from_str("walkB"))),
            Some(Value::Int(2)),
            Some(Value::Int(3)),
            Some(Value::Int(40)),
            Some(Value::Str(ErbStr::from_str("去散步"))),
        ];
        assert_eq!(gcall(&mut h, "CBGSETBUTTONSPRITE", &btn).unwrap(), Value::Int(1));
        let top = &h.graphics().cbg().layers()[0];
        assert_eq!(top.depth, 40);
        assert!(top.is_button);
        assert!(matches!(&top.image, CbgImage::Sprite { name, name_b: Some(b) } if name == "WALK" && b == "WALKB"));
        assert_eq!(top.tooltip.as_deref(), Some("去散步"));
        // value 超 16777215 → 0；参数个数 5 → CodeEE（arity 表已挡，直接调方法）。
        let bad: Vec<Option<Value>> = vec![
            Some(Value::Int(16_777_216)),
            Some(Value::Str(ErbStr::from_str("A"))),
            Some(Value::Str(ErbStr::from_str("B"))),
            Some(Value::Int(0)),
            Some(Value::Int(0)),
            Some(Value::Int(1)),
        ];
        assert_eq!(gcall(&mut h, "CBGSETBUTTONSPRITE", &bad).unwrap(), Value::Int(0));
        assert!(gcall(&mut h, "CBGSETBUTTONSPRITE", &ints(&[1])).is_err());
        // CBGREMOVERANGE：清 [zmin,zmax]；zmin>zmax 不动。
        assert_eq!(gcall(&mut h, "CBGREMOVERANGE", &ints(&[50, 20])).unwrap(), Value::Int(1));
        assert_eq!(h.graphics().cbg().layers().len(), 4);
        assert_eq!(gcall(&mut h, "CBGREMOVERANGE", &ints(&[20, 30])).unwrap(), Value::Int(1));
        let depths: Vec<i32> = h.graphics().cbg().layers().iter().map(|l| l.depth).collect();
        assert_eq!(depths, vec![40, 10]);
        // CBGCLEARBUTTON：去掉按钮层 + 清 buttonMapGid。
        assert_eq!(gcall(&mut h, "CBGSETBMAPG", &ints(&[4])).unwrap(), Value::Int(1));
        assert_eq!(h.graphics().cbg().button_map_gid(), Some(4));
        assert_eq!(gcall(&mut h, "CBGSETBMAPG", &ints(&[4])).unwrap(), Value::Int(0));
        assert_eq!(gcall(&mut h, "CBGCLEARBUTTON", &[]).unwrap(), Value::Int(1));
        assert_eq!(h.graphics().cbg().button_map_gid(), None);
        assert_eq!(h.graphics().cbg().layers().iter().map(|l| l.depth).collect::<Vec<_>>(), vec![10]);
        // 未创建缓冲的 CBGSETBMAPG → 0；CBGREMOVEBMAP 恒 1；CBGCLEAR 清空。
        assert_eq!(gcall(&mut h, "CBGSETBMAPG", &ints(&[77])).unwrap(), Value::Int(0));
        assert_eq!(gcall(&mut h, "CBGREMOVEBMAP", &[]).unwrap(), Value::Int(1));
        assert_eq!(gcall(&mut h, "CBGCLEAR", &[]).unwrap(), Value::Int(1));
        assert!(h.graphics().cbg().layers().is_empty());
    }

    #[test]
    fn cbgsetsprite_eight_param_defaults_depth_and_alias() {
        let mut h = HostBundle::new();
        gcall(&mut h, "GCREATE", &ints(&[1, 4, 4])).unwrap();
        gcall(
            &mut h,
            "SPRITECREATE",
            &[
                Some(Value::Str(ErbStr::from_str("FACE"))),
                Some(Value::Int(1)),
            ],
        )
        .unwrap();

        // 精灵未登记 → 返 0，不加层。
        let missing = vec![Some(Value::Str(ErbStr::from_str("NOPE")))];
        assert_eq!(gcall(&mut h, "CBGSETSPRITE", &missing).unwrap(), Value::Int(0));
        assert!(h.graphics().cbg().layers().is_empty());

        // 1 参：x/y/depth/w/h/opacity 全取缺省（0/0/1/0/0/255）。
        let one = vec![Some(Value::Str(ErbStr::from_str("FACE")))];
        assert_eq!(gcall(&mut h, "CBGSETCIMG", &one).unwrap(), Value::Int(1));
        let top = &h.graphics().cbg().layers()[0];
        assert_eq!(top.depth, 1);
        assert_eq!((top.x, top.y), (0, 0));
        assert_eq!((top.width, top.height), (0, 0));
        assert_eq!(top.opacity, 255);
        assert!(matches!(&top.image, CbgImage::Sprite { name, name_b: None } if name == "FACE"));

        // 7 参：x/y/depth/w/h/opacity 显式给出；矩阵第 8 参缺席。
        gcall(&mut h, "CBGCLEAR", &[]).unwrap();
        let seven: Vec<Option<Value>> = vec![
            Some(Value::Str(ErbStr::from_str("face"))),
            Some(Value::Int(3)),
            Some(Value::Int(4)),
            Some(Value::Int(20)),
            Some(Value::Int(5)),
            Some(Value::Int(6)),
            Some(Value::Int(128)),
        ];
        assert_eq!(gcall(&mut h, "CBGSETSPRITE", &seven).unwrap(), Value::Int(1));
        let top = &h.graphics().cbg().layers()[0];
        assert_eq!((top.x, top.y), (3, 4));
        assert_eq!(top.depth, 20);
        assert_eq!((top.width, top.height), (5, 6));
        assert_eq!(top.opacity, 128);
        assert!(matches!(&top.image, CbgImage::Sprite { name, name_b: None } if name == "face"));

        // depth=0 → CodeEE（第 4 参，同 C# ArgIsOutOfRangeExcept）。
        let zero_depth: Vec<Option<Value>> = vec![
            Some(Value::Str(ErbStr::from_str("FACE"))),
            Some(Value::Int(0)),
            Some(Value::Int(0)),
            Some(Value::Int(0)),
        ];
        assert!(gcall(&mut h, "CBGSETSPRITE", &zero_depth).is_err());
    }

    #[test]
    fn host_bundle_dispatches_through_stateful_builtins() {
        let mut b = HostBundle::new();
        // 默认 0。
        assert_eq!(b.invoke_stateful_named("GETANIMETIMER", &[]).unwrap(), Value::Int(0));
        assert_eq!(
            b.invoke_stateful_named("SETANIMETIMER", &[Some(Value::Int(500))]).unwrap(),
            Value::Int(1)
        );
        assert_eq!(b.invoke_stateful_named("GETANIMETIMER", &[]).unwrap(), Value::Int(500));
        assert_eq!(b.graphics().raw_timer_ms(), 500);
        assert_eq!(
            b.invoke_stateful_named("SETANIMETIMER", &[Some(Value::Int(5))]).unwrap(),
            Value::Int(1)
        );
        assert_eq!(b.invoke_stateful_named("GETANIMETIMER", &[]).unwrap(), Value::Int(10));
        // 实装后的 Graphics 经 HostBundle → GraphicsPort → HostGraphicsState 走通。
        assert_eq!(
            b.invoke_stateful_named("GCREATE", &ints(&[10, 8, 8])).unwrap(),
            Value::Int(1)
        );
        assert_eq!(b.invoke_stateful_named("GWIDTH", &ints(&[10])).unwrap(), Value::Int(8));
        assert_eq!(b.invoke_stateful_named("CBGCLEAR", &[]).unwrap(), Value::Int(1));
        assert_eq!(
            b.invoke_stateful_named("GCLEAR", &ints(&[10, 0xFF000000])).unwrap(),
            Value::Int(1)
        );
        // GDRAWG 空参仍被 arity 校验拒（不假绿）。
        assert!(b.invoke_stateful_named("GDRAWG", &[]).is_err());
    }

    // ── B：注入解码通道接进 G* ──

    struct FakeDecoder;

    impl ImageDecoderHost for FakeDecoder {
        fn decode(&self, _path: &str, bytes: &[u8]) -> Option<DecodedImage> {
            if bytes.is_empty() {
                return None;
            }
            Some(DecodedImage {
                width: 2,
                height: 1,
                pixels: vec![0xFF11_2233u32, 0xFF44_5566],
            })
        }
    }

    #[test]
    fn gcreatefromfile_prefers_injected_decoder_then_png_fallback() {
        let mut h = HostBundle::new();
        // 每个测试进程/时刻独立目录：并行 cargo test 不再互删同一固定临时目录。
        let dir = std::env::temp_dir().join(format!(
            "rusera-gfx-decoder-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("fake.bin");
        std::fs::write(&file, b"not-a-png").unwrap();
        let path = file.to_string_lossy().into_owned();

        // 注入解码器：解出 2x1 合成像素，断言落到缓冲且非空。
        h.set_image_decoder_host(Some(Box::new(FakeDecoder)));
        let args = vec![
            Some(Value::Int(7)),
            Some(Value::Str(ErbStr::from_str(&path))),
            Some(Value::Int(0)),
        ];
        assert_eq!(gcall(&mut h, "GCREATEFROMFILE", &args).unwrap(), Value::Int(1));
        {
            let buf = h.graphics().buffer(7).expect("created");
            assert_eq!((buf.width(), buf.height()), (2, 1));
            assert_ne!(buf.pixel_at(0, 0), 0);
            assert_eq!(buf.pixel_at(0, 0), 0xFF11_2233);
            assert_eq!(buf.pixel_at(1, 0), 0xFF44_5566);
        }

        // 卸解码器：非 PNG 字节解不出 → 折 0，不写缓冲。
        h.set_image_decoder_host(None);
        let args2 = vec![
            Some(Value::Int(8)),
            Some(Value::Str(ErbStr::from_str(&path))),
            Some(Value::Int(0)),
        ];
        assert_eq!(gcall(&mut h, "GCREATEFROMFILE", &args2).unwrap(), Value::Int(0));
        // read_gfx 惰性登记了壳，但解码失败不建表面。
        assert!(h.graphics().buffer(8).map(|b| !b.is_created()).unwrap_or(true));
        std::fs::remove_dir_all(&dir).expect("清理 GCREATEFROMFILE 测试临时目录");
    }

    // ── C：GDRAWG / GDRAWSPRITE 静态 blit ──

    #[test]
    fn gdrawg_then_gdrawsprite_copy_source_pixels() {
        let mut h = HostBundle::new();
        gcall(&mut h, "GCREATE", &ints(&[1, 4, 4])).unwrap();
        gcall(&mut h, "GCREATE", &ints(&[2, 6, 6])).unwrap();
        // 画源 4x4：c = 0xFF000000 | (x<<16) | (y<<8)。
        {
            let mut pool = h.graphics_mut().gfx.borrow_mut();
            let src = pool.get(1);
            for y in 0..4 {
                for x in 0..4 {
                    let c = 0xFF00_0000 | ((x as u32) << 16) | ((y as u32) << 8);
                    src.set_pixel(x, y, c);
                }
            }
        }
        // GDRAWG：源矩形 (1,1,2,2) 贴到目标 (2,1)，1:1。
        let gdrawg_args = ints(&[2, 1, 2, 1, 2, 2, 1, 1, 2, 2]);
        assert_eq!(gcall(&mut h, "GDRAWG", &gdrawg_args).unwrap(), Value::Int(1));
        {
            let dst = h.graphics().buffer(2).unwrap();
            assert_eq!(dst.pixel_at(2, 1), 0xFF01_0100);
            assert_eq!(dst.pixel_at(3, 2), 0xFF02_0200);
            // 目标区外保持透明黑。
            assert_eq!(dst.pixel_at(0, 0), 0);
        }

        // 登记静态精灵 FACE ← 缓冲 1 整幅（2 参）。
        let sprite_args = vec![
            Some(Value::Str(ErbStr::from_str("FACE"))),
            Some(Value::Int(1)),
        ];
        assert_eq!(gcall(&mut h, "SPRITECREATE", &sprite_args).unwrap(), Value::Int(1));
        // 清目标后 GDRAWSPRITE 2, FACE（2 参：缺省目标尺寸 = 源整幅 4x4，贴 0,0）。
        gcall(&mut h, "GCLEAR", &ints(&[2, 0])).unwrap();
        let blit_args = vec![
            Some(Value::Int(2)),
            Some(Value::Str(ErbStr::from_str("FACE"))),
        ];
        assert_eq!(gcall(&mut h, "GDRAWSPRITE", &blit_args).unwrap(), Value::Int(1));
        {
            let dst = h.graphics().buffer(2).unwrap();
            assert_eq!(dst.pixel_at(0, 0), 0xFF00_0000);
            assert_eq!(dst.pixel_at(3, 3), 0xFF03_0300);
        }

        // 未登记精灵名 → 0，不写。
        let miss = vec![
            Some(Value::Int(2)),
            Some(Value::Str(ErbStr::from_str("NOPE"))),
        ];
        assert_eq!(gcall(&mut h, "GDRAWSPRITE", &miss).unwrap(), Value::Int(0));
    }
}

#[cfg(test)]
mod host_builtins_p3_decoder_tests {
    use super::*;
    use crate::host_logic::image_decoder_host::ImageDecoderHost;

    struct ReentrantDecoder {
        slot: SharedDecoder,
    }

    impl ImageDecoderHost for ReentrantDecoder {
        fn decode(&self, _path: &str, _bytes: &[u8]) -> Option<DecodedImage> {
            // 旧实现持 RefCell 只读借用期间这里会 BorrowMutError panic；修复后槽已 take 为空可重入替换。
            *self.slot.borrow_mut() = None;
            Some(DecodedImage {
                width: 1,
                height: 1,
                pixels: vec![0xFF11_2233],
            })
        }
    }

    #[test]
    fn decoder_may_reenter_set_image_decoder_host_during_decode() {
        let shared: SharedDecoder = Rc::new(RefCell::new(None));
        *shared.borrow_mut() = Some(Box::new(ReentrantDecoder { slot: Rc::clone(&shared) }));
        let gfx = HostGraphicsState {
            decoder: Rc::clone(&shared),
            ..Default::default()
        };
        let got = gfx
            .decode_image_argb("dummy.png", b"bytes")
            .expect("reentrant clear during decode must not panic or fail decode");
        assert_eq!((got.0, got.1), (1, 1));
        assert_eq!(got.2, vec![0xFF11_2233]);
        // 回调清空后原解码器被安全放回，后续调用仍可用。
        assert!(shared.borrow().is_some());
        assert!(gfx.decode_image_argb("again.png", b"bytes").is_some());
    }
}

#[cfg(test)]
mod host_color_matrix_tests {
    use super::*;
    use crate::HostBundle;

    #[test]
    fn explicit_color_matrix_argument_is_rejected_not_silently_ignored() {
        for (name, argc) in [("GDRAWG", 11usize), ("GDRAWSPRITE", 7), ("CBGSETSPRITE", 8)] {
            let mut h = HostBundle::new();
            let mut args = vec![Some(Value::Int(0)); argc];
            if name == "CBGSETSPRITE" {
                args[0] = Some(Value::Str(ErbStr::from_str("S")));
            }
            let err = h.invoke_stateful_named(name, &args).expect_err("matrix must be rejected");
            match err {
                ErbError::Code { message, .. } => {
                    let msg = message.to_string();
                    assert!(msg.contains("颜色矩阵"), "{name}: {msg}");
                }
                other => panic!("{name}: expected CodeEE for color matrix, got {other:?}"),
            }
        }
    }
}
