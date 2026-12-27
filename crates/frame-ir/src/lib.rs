//! FrameIR v5 —— Kotlin 叙事层与 Rust wgpu 渲染核心之间的**扁平帧合同**。
//!
//! # 为什么是扁平字节缓冲
//!
//! 铁律（CONTRACT-WGPU-RENDER §0）：单生产者、零跨线程对象。VM/泵线程产出
//! `DrawCmd` 后由**唯一写者**编码进一块连续字节缓冲，Rust 渲染线程只读这块缓冲，
//! 两侧不共享任何对象、不互相回调。因此本 crate 零依赖：不引 serde、不引 bytemuck，
//! 全部按 little-endian 手写读写 —— 合同一旦发布，字节序就是唯一权威。
//!
//! # 布局（v5，全部 little-endian；权威正文 = CONTRACT-WGPU-RENDER §13/§17 与 v5 脏段补充）
//!
//! ```text
//! Header (v5 = 144 B；前 128 B 与 v4 逐字段同位，尾部 16 B 为 v5 脏段计数/保留)
//!   0   u32 magic         = 0x46524757（字节 'W','G','R','F'）
//!   4   u16 version       = 5（兼容读 v4；其余版本整帧丢弃）
//!   6   u16 flags         = 0（保留）
//!   8   u64 generation    ScreenStateSnapshot.generation；消费侧不一致整帧丢弃
//!   16  u64 screen_key    屏标识哈希（诊断用）
//!   24  u32 canvas_w      逻辑画布宽
//!   28  u32 canvas_h      逻辑画布高
//!   32  u32 bg_color      0xAARRGGBB（straight alpha）
//!   36  f32 cam_l         **设备空间**可见矩形（原点左上，y 向下）
//!   40  f32 cam_t
//!   44  f32 cam_r
//!   48  f32 cam_b
//!   52  u32 n_uploads
//!   56  u32 n_glyphs
//!   60  u32 n_quads
//!   64  u32 n_rects
//!   68  u32 n_gradients
//!   72  u32 upload_bytes
//!   76  u32 n_specs        需要渲染核心自建字形的规格数（SDF 源）
//!   80  u32 n_fonts        保留（字体走带外 register_font，不在帧内传字节）
//!   84  u32 reserved0      v4 起 = text_styles 条数
//!   88  u32 reserved1      v4 起 = text_runs 条数
//!   92  u32 reserved2      v4 起 = text_strings 字节数
//!   96  f32 viewport_x     逻辑画布中内容矩形左上角
//!   100 f32 viewport_y
//!   104 f32 viewport_w     缺省 = canvas_w
//!   108 f32 viewport_h     缺省 = canvas_h
//!   112 f32 content_scale_x 逻辑 → 设备像素缩放（缺省 1）
//!   116 f32 content_scale_y
//!   120 u32 n_cmds         命令流条数（v4/v5 恒有命令流）
//!   124 u32 reserved3      v4 起 = rubies 条数
//!   128 u32 n_dirty        v5 脏矩形条数（v4 头到 128 结束）
//!   132 u32 dirty_flags    v5 保留（必须 0）
//!   136 u64 reserved4      v5 保留（必须 0）
//! Sections（依次紧排；多字节段按各自元素步长，upload_data 尾部补齐到 4）
//!   UploadMeta  [n_uploads]   24 B
//!   upload_data [upload_bytes]
//!   （无 GlyphInst 段：v4/v5 禁止帧内字形，n_glyphs 必须为 0）
//!   QuadInst    [n_quads]     72 B（含 clip 20 B + pad 4）
//!   RectInst    [n_rects]     56 B（含 clip 20 B + pad 4）
//!   GradientStop[n_gradients]  8 B
//!   GlyphSpec   [n_specs]     24 B
//!   Cmd         [n_cmds]      16 B
//!   TextStyle / TextRun / text_strings / Ruby（v4 文本四段，步长 64/60/1/24 B）
//!   DirtyRect   [n_dirty]     16 B（仅 v5）
//!   [可选 bit0 颜色矩阵块] [可选 bit1 文本 advances 尾段]
//! ```
//!
//! # 坐标（v2 唯一口径）
//!
//! `device = (logical - viewport.xy) * content_scale`，`ndc` 由 `cam`（设备空间）张成。
//! viewport = 整画布、scale = 1、cam = (0,0,w,h) 时与 v1 逐位等价。
//!
//! # 裁剪（v2 每实例）
//!
//! `clip` 是**画布空间**的圆角盒 `x0,y0,x1,y1`（`x1<=x0 ∨ y1<=y0` = 不裁剪），`clip_r` 为圆角半径 px。
//! 渲染侧在片元里做圆角矩形距离场裁剪（不依赖 scissor），因此圆角与「实例自带变换」同时成立。
//! 嵌套裁剪的求交由编码侧完成（FrameIR 是扁平线，树在 Kotlin 侧）。
//!
//! # 命令语义
//!
//! 三类实例（glyph / quad / rect）共用一条 instanced 管线：每实例 6 顶点，
//! **一个 draw call 画完整帧**（S0 判据①）。`z` 为 i16，越大越晚画（painter's order），
//! 编码顺序即同 z 内的稳定次序。
//!
//! 颜色一律为 `0xAARRGGBB` 的**直通 alpha**；渲染器在写实例缓冲时预乘
//! （`rgb *= a`），混合方程固定 `src=One, dst=OneMinusSrcAlpha`。
//! 这条与 Java2D `AlphaComposite.SrcOver` 的字节空间合成逐像素等价，
//! 是 S0 逐像素对拍的前提。
//!
//! # 字形标识
//!
//! 字形槽位 id 是 `(字体名, styleMask, 码位, 字号)` 的 FNV-1a 64 哈希（见 [`glyph_id`]），
//! Kotlin 与 Rust 各自独立计算、必须逐位相同。图集分配（`id → page/rect`）由渲染核心
//! 独占；帧里只出现 id，不出现 UV —— 这样 Kotlin 侧不需要知道图集布局，
//! 图集扩容/淘汰时帧合同不变。
//!
//! # 版本策略
//!
//! 解码器接受 `version == 4`（v4 兼容读）与 `version == 5`（当前写出版本）；
//! 其余版本（含 v1/v2/v3）一律 [`FrameError::VersionMismatch`] fail-closed。
//! 只接受 v4 的旧解码器遇 v5 字节同样报 `VersionMismatch(5)` 整帧丢弃。
//! v5 只加不改：头 128→144 B（`n_dirty`/`dirty_flags`/`reserved4`），全部 v4 段之后
//! 追加 `DirtyRect[n_dirty]`（16 B/条，见 [`DirtyRect`] 与 [`upload_flags::DIRTY`]）。
//!
//! 已语义化的 flags（v1 内，不改布局）：
//! - [`upload_flags::PERSISTENT`]：上传条目写的是**独立纹理**（图片/立绘/CBG），不进图集；
//!   零字节条目 = 仅触摸（LRU 刷新）。
//! - [`quad_flags::TEX_STANDALONE`]：四边形引用独立纹理而非图集块。
//!
//! 独立纹理 id 走 [`texture_id`]（资源名 + 尺寸），与图集 id 不同域。

#![forbid(unsafe_code)]

mod asset;
pub mod wire;

pub use asset::{
    asset_level_dims, asset_mip_levels, asset_upload_bytes, asset_writable_levels, AssetBundle,
    AssetEntry, AssetError, AssetVariant, TexFormat, TexSemantic, WrapMode, ASSET_ENTRY_HEADER,
    ASSET_MAGIC, ASSET_VARIANT_HEADER, ASSET_VERSION,
};

pub const MAGIC: u32 = 0x4652_4757; // 'W','G','R','F'
/// 当前写出版本：v5（FrameIR v5 脏段协议，WAVE-18）。
///
/// 解码器同时接受 v4（历史 golden / 迁移夹具兼容读）与 v5；v1/v2/v3 以及
/// 其它未知版本一律 [`FrameError::VersionMismatch`] fail-closed。旧版 v4-only
/// 解码器（只接受 `version == 4`）遇 v5 字节同样报 `VersionMismatch(5)` 整帧丢弃。
pub const VERSION: u16 = 5;
/// 历史版本常量（只用于解码器拒绝、v4 兼容读与旧测试取证）。
pub const VERSION_V1: u16 = 1;
/// 历史版本常量（v2）。
pub const VERSION_V2: u16 = 2;
/// 历史版本常量（v3）。
pub const VERSION_V3: u16 = 3;
/// v4：仍可解码（兼容读），不再是默认写出版本。
pub const VERSION_V4: u16 = 4;
pub const HEADER_SIZE_V1: usize = 96;
/// v4（及 v2/v3）头长。
pub const HEADER_SIZE_V4: usize = 128;
/// 当前 v5 头长 = v4 头 128 B + `n_dirty`/`dirty_flags`/`reserved4` 16 B。
pub const HEADER_SIZE: usize = 144;
/// v5 脏矩形条目定长 16 B。
pub const DIRTY_RECT_SIZE: usize = 16;
/// v5 单帧脏矩形条数硬上限（协议层 fail-closed：超限整帧拒绝，不做病态计数分配）。
/// 设计草案未给具体数值，本 lane 取 4096（64 KiB 脏段），可随契约调整。
pub const MAX_DIRTY_RECTS: u32 = 4096;
pub const UPLOAD_META_SIZE: usize = 24;
pub const GLYPH_INST_SIZE_V1: usize = 32;
pub const QUAD_INST_SIZE_V1: usize = 48;
pub const RECT_INST_SIZE_V1: usize = 32;
pub const GLYPH_INST_SIZE: usize = 56;
pub const QUAD_INST_SIZE: usize = 72;
pub const RECT_INST_SIZE: usize = 56;
pub const GRADIENT_STOP_SIZE: usize = 8;
pub const GLYPH_SPEC_SIZE: usize = 24;
pub const CMD_SIZE: usize = 16;
/// §17.3 文本样式表条目定长 64 B。
pub const TEXT_STYLE_SIZE: usize = 64;
/// v4 文本 run 定长 60 B：v3 的 40 B + 尾部 20 B `clip`（5×f32）。
pub const TEXT_RUN_SIZE: usize = 60;
/// §17.5 注音条目定长 24 B。
pub const RUBY_SIZE: usize = 24;

/// 帧头 `flags`(@6) bit0：quad 颜色矩阵扩展块存在位（CAP-70M）。
///
/// 可选尾段顺序：既有段（含 dirty）→ bit0 颜色矩阵块 → bit1 文本 advances 尾段。
/// 解码器只按置位的已知位顺序消费，未知 flags 位不单独报错（但若启用脏段/可选尾段，
/// 帧尾必须恰好消费完）。
pub const MATRIX_FLAG_BIT: u16 = 0x0001;
/// 头部 `flags`（@6）bit1：文本逐格目标前进宽可选尾段存在（CAP-51/54）。
pub const HEADER_FLAG_TEXT_ADVANCES: u16 = 1 << 1;
/// 一条颜色矩阵 = 4 行 × 5 列 = 20 个 `f32`（80 B LE）。
pub const COLOR_MATRIX_FLOATS: usize = 20;
/// 一条颜色矩阵在帧内的字节长度（20 × f32 LE）。
pub const COLOR_MATRIX_SIZE: usize = COLOR_MATRIX_FLOATS * 4;
/// 单帧颜色矩阵条数硬上限（协议 fail-closed，超限整帧拒收）。
pub const MAX_COLOR_MATRICES: u32 = 4096;
/// quad 矩阵下标侧表的「无矩阵」哨兵值（u32 全 1）。
pub const MATRIX_INDEX_NONE: u32 = u32::MAX;

/// 单帧带逐格 advances 的文本 run 条数硬上限（协议层 fail-closed：超限整帧拒绝）。
pub const MAX_TEXT_ADV_RUNS: u32 = 4096;

/// 单条 run 的 advances 个数硬上限（= 该 run 码点数；超限整帧拒绝）。
pub const MAX_TEXT_ADV_PER_RUN: u32 = 4096;

/// 帧内实例的布局。**可解码布局 = v4 / v5**（v5 脏段协议见 [`DirtyRect`]）。
/// v1–v3 线格式已退役：解码器只接受四/五版，旧版字节一律 `VersionMismatch` fail-closed。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Layout {
    V4,
    #[default]
    V5,
}

impl Layout {
    pub fn of(version: u16) -> Result<Self, FrameError> {
        match version {
            VERSION => Ok(Self::V5),
            VERSION_V4 => Ok(Self::V4),
            other => Err(FrameError::VersionMismatch(other)),
        }
    }

    pub fn header_size(self) -> usize {
        match self {
            Self::V4 => HEADER_SIZE_V4,
            Self::V5 => HEADER_SIZE,
        }
    }

    pub fn quad_size(self) -> usize {
        QUAD_INST_SIZE
    }

    pub fn rect_size(self) -> usize {
        RECT_INST_SIZE
    }

    /// v4/v5 恒有命令流（组语义 + 绘制序）；v1 线格式已退役。
    pub fn has_cmds(self) -> bool {
        true
    }

    /// v4/v5 恒有尾部文本段；文本段是一等公民。
    pub fn has_text(self) -> bool {
        true
    }

    /// v5 有尾部 `DirtyRect[n_dirty]` 脏段与 144 B 头。
    pub fn has_dirty(self) -> bool {
        matches!(self, Self::V5)
    }
}

/// 图集上传的像素格式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AtlasFormat {
    /// 直通 alpha RGBA8（Kotlin 侧 `RasterizedGlyph.bitmap` 转出来的形态）。
    Rgba8 = 0,
    /// 单通道覆盖度（SDF 或有符号覆盖度），R 通道有效。
    R8 = 1,
    /// 多通道有符号距离场（MSDF）：RGB 三通道各带一组边的距离，**无 alpha**（3 B/px）。
    /// 采样后取三通道**中值**做阈值才是 MSDF 的正确解码（见 shader mode::MSDF）。
    /// 图集页纹理恒为 Rgba8Unorm，上传时由 `atlas::to_rgba8` 补 A=255 —— 线格式
    /// 与页纹理格式的唯一换算点在那里，别在别处再按 4 B/px 假设一次。
    Msdf = 2,
    /// LCD 亚像素字形覆盖度：RGB 三通道分别是 R/G/B 子像素覆盖率（3 B/px，无 alpha）。
    /// 图集页仍为 Rgba8Unorm，上传时补 A=255；必须配合独立 LCD 混合管线（Color＝文字色，
    /// 目标按通道衰减 `1 - coverage`），不能走灰度覆盖路径。
    Subpixel = 3,
}

impl AtlasFormat {
    pub fn from_u8(v: u8) -> Result<Self, FrameError> {
        match v {
            0 => Ok(Self::Rgba8),
            1 => Ok(Self::R8),
            2 => Ok(Self::Msdf),
            3 => Ok(Self::Subpixel),
            other => Err(FrameError::BadFormat(other)),
        }
    }

    /// 每像素字节数。
    pub fn bpp(self) -> usize {
        match self {
            Self::Rgba8 => 4,
            // 光栅器按 channels=3 输出 w*h*3（无 alpha）；与 Rgba8 的 4 B/px 不同。
            Self::Msdf => 3,
            Self::Subpixel => 3,
            Self::R8 => 1,
        }
    }
}

/// 实例着色模式（与 shader 的 `mode` 一一对应）。
pub mod mode {
    /// 用图集 R 通道做覆盖度（SDF / 单通道位图）。
    pub const COVERAGE: u8 = 0;
    /// 用图集 RGBA 直通 alpha 纹理。
    pub const TEXTURE: u8 = 1;
    /// 纯色矩形，忽略纹理。
    pub const SOLID: u8 = 2;
    /// 直通 alpha **掩码**：只取 `t.a`，RGB 由实例色决定。
    ///
    /// 与 [TEXTURE] 的区别是取舍：字形位图（Kotlin `AwtGlyphRaster` / 真机光栅）
    /// 的 RGB 只是掩码载体（正常是白、缺字盒可能是灰），墨色一律由 `color` 决定。
    /// 老路径 `InkPainter` 的口径就是 `(a shl 24) or fore`（丢弃源 RGB），
    /// 所以字形**必须**走本 mode，否则缺字盒这类非纯白掩码会被乘暗（2026-12-11 逐像素对拍抓到）。
    pub const MASK: u8 = 4;
    /// MSDF 字形：取 RGB 三通道中值当距离，用屏幕空间导数归一后阈值（多档字号同一个字形位图）。
    pub const MSDF: u8 = 5;
    /// 圆角纯色块（quad_flags::ROUNDED）：四角半径在 `uv`，局部坐标算圆角盒距离场。
    pub const ROUNDED: u8 = 6;
    /// 两停点线性渐变（[quad_flags::GRADIENT]）：`uv.xyz` 是终点色、`uv.w` 是轴。
    pub const GRADIENT: u8 = 3;
    /// 彩色字形（COLR/COLRv1/emoji）：图集是 **RGBA 直通 alpha**，保留字形自带颜色，
    /// 只乘组不透明度（不染色，避免把 emoji/彩色字形变成单色剪影）。
    pub const COLOR_GLYPH: u8 = 7;
    /// LCD RGB 亚像素字形：图集是 **RGB 三通道覆盖率**，必须走 LCD 专用混合管线
    /// （片元输出覆盖率，管线以文字色为混合常量、目标按 `1 - coverage` 逐通道衰减）。
    pub const LCD_GLYPH: u8 = 8;
}

/// 上传条目的 flags 位（v1 `UploadMeta.flags` 语义化，不改布局）。
pub mod upload_flags {
    /// 独立纹理（`PRINT_IMG` / 立绘 / CBG），**不进图集**。
    ///
    /// 语义（v1 内按 flags 区分，无需升 v2）：
    /// - 置位 + `data_len > 0`：把 `w×h` 的 RGBA8 写成/重写一张 id 键控的独立纹理；
    /// - 置位 + `data_len == 0`：**仅触摸**（LRU 刷新），纹理字节已在显存里，
    ///   本帧不重传 —— 立绘/CBG 这类大图就是这样做到「一帧只传一次」的；
    /// - 未置位：老路径，进共享图集（字形、小图标）。
    ///
    /// 触摸条目允许 `w == h == 0`：尺寸对渲染核心无意义（纹理已存在），
    /// 校验按「触摸不看 w*h」放行（见 [`Frame::validate_uploads`] 的注释）。
    pub const PERSISTENT: u8 = 1 << 0;

    /// v5：脏矩形补丁上传（与 [`PERSISTENT`] 同时置位，且必须带字节）。
    ///
    /// 语义：`UploadMeta.w/h` 仍是**目标纹理全尺寸**；`data_len = dirty_w * dirty_h * 4`；
    /// `upload_data` 按 `dirty_w * 4` 字节/行紧密排放；每帧带本位的上传必须与
    /// `DirtyRect[]` 中恰好一条 `upload_index` 对应（1:1，见 [`Frame::validate_dirty`]）。
    /// v4 帧里没有该语义（v4 解码器把 flags 当不透明位，不按脏段分派）。
    pub const DIRTY: u8 = 1 << 1;
}

/// v5 `DirtyRect.flags` 位。
pub mod dirty_flags {
    /// bit0：允许编码侧把相邻矩形合并（预留，仅作编码侧提示）。
    /// 协议层**不合并**：解码后按 `upload_index` 原样逐条保留，渲染侧按段序依次 patch。
    pub const MERGE_ADJACENT: u16 = 1 << 0;
}

/// 四边形实例 flags 位。
pub mod quad_flags {
    /// `QuadInst.id` 指**独立纹理**（[upload_flags::PERSISTENT] 上传的那类），
    /// 不是图集块。渲染核心据此选 bind group；未置位 = 图集块（老路径）。
    pub const TEX_STANDALONE: u8 = 1 << 0;
    /// **两停点线性渐变**：不采样纹理。`color` 是起点色（含该段 alpha），
    /// `uv.x/.y/.z` 是终点色 RGB（0..1），`uv.w` 是轴（0 = 左→右，1 = 上→下）。
    /// 由编码侧把「相邻停点一段」拆成若干四边形（见 Kotlin `FrameIr.QUAD_FLAG_GRADIENT`）。
    pub const GRADIENT: u8 = 1 << 1;
    /// **圆角纯色块**：不采样纹理。`uv = [左上, 右上, 左下, 右下]` 四角半径（像素，0 = 直角；
    /// 线序必须与 `crates/canvas/src/shader.wgsl` mode 6 的取法一致 —— `lr = select(vec2(stop.x, stop.z),
    /// vec2(stop.y, axis), lpos.x > .5)`、`rad = select(lr.x, lr.y, lpos.y > .5)`；CSS 的 LT/RT/RB/LB 要重排成它），
    pub const ROUNDED: u8 = 1 << 2;

    /// 绕矩形中心旋转（bit3）：`blend` 字节编码 0..255 → 0..2π（0 = 不旋转）。
    /// 与旧 Canvas 水平/垂直翻转可由 UV 交换表达互补，给二游级 UI 的倾斜卡片/旋转立绘留位。
    pub const ROTATE: u8 = 1 << 3;

    /// CAP-42：独立纹理按**最近邻**采样（Point / 像素风 / 1:1 贴图档）；未置位仍走双线性 + 三线性 mip。
    /// 只对 [`TEX_STANDALONE`] 有意义；图集块由格式（位图字形 Nearest / MSDF Linear）自决。
    pub const NEAREST: u8 = 1 << 4;
}

/// 字形实例 flags 位。
pub mod glyph_flags {
    /// 颜色已预乘（编码侧正常不置位；渲染器统一预乘）。
    pub const PREMULTIPLIED: u8 = 1 << 0;
    /// 该字形来自 SDF 生成（S1 起用于描边/发光阈值分支）。
    pub const SDF: u8 = 1 << 1;
    /// 该字形是缺字方框（诊断用）。
    pub const NOTDEF: u8 = 1 << 2;
    /// `x/y` 是**笔位/基线**而非位图左上角：渲染核心需加上字形自带的
    /// `left/top` 偏移（SDF 源由核心自建字形，尺寸只有核心知道）。
    pub const BASELINE: u8 = 1 << 3;

    /// 描边宽度的位偏移：高半字节 its 4..8 存 0..=15 px（够标题级描边；要更宽就加实例字段）。
    pub const OUTLINE_SHIFT: u8 = 4;

    /// 描边宽度（屏幕像素）。只对距离场字形（AtlasFormat::Msdf，mode::MSDF）有效 ——
    /// 位图字形没有距离可用，值会被忽略。
    pub fn outline_px(flags: u8) -> f32 {
        f32::from((flags >> OUTLINE_SHIFT) & 0x0F)
    }

    /// 写入描边宽度（截到 0..=15），保留低半字节的其它标志。
    pub fn with_outline(flags: u8, px: u8) -> u8 {
        (flags & 0x0F) | (px.min(0x0F) << OUTLINE_SHIFT)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Header {
    /// 帧版本（4 / 5）。解码后如实回显，消费侧据此选布局。
    pub version: u16,
    pub flags: u16,
    pub generation: u64,
    pub screen_key: u64,
    pub canvas_w: u32,
    pub canvas_h: u32,
    pub bg_color: u32,
    pub cam_l: f32,
    pub cam_t: f32,
    pub cam_r: f32,
    pub cam_b: f32,
    pub n_uploads: u32,
    pub n_glyphs: u32,
    pub n_quads: u32,
    pub n_rects: u32,
    pub n_gradients: u32,
    pub upload_bytes: u32,
    /// 需要渲染核心自建字形的规格数（SDF 源）。
    pub n_specs: u32,
    /// 保留（字体字节走带外 `registerFont`，不进帧）。
    pub n_fonts: u32,
    pub reserved0: u32,
    pub reserved1: u32,
    pub reserved2: u32,
    /// 内容矩形在逻辑画布中的原点（v2；v1 解码填 0）。
    pub viewport_x: f32,
    pub viewport_y: f32,
    /// 内容矩形尺寸（v2；v1 解码填 `canvas_w/h`）。
    pub viewport_w: f32,
    pub viewport_h: f32,
    /// 逻辑 → 设备像素缩放（v2；v1 解码填 1）。
    pub content_scale_x: f32,
    pub content_scale_y: f32,
    /// 命令流条数（v2；v1 恒 0）。
    pub n_cmds: u32,
    pub reserved3: u32,
    /// v5 脏矩形条数（v4 帧恒 0；`DirtyRect[n_dirty]` 追加在全部 v4 段之后）。
    pub n_dirty: u32,
    /// v5 头保留位（必须为 0，非 0 整帧拒绝）。
    pub dirty_flags: u32,
    /// v5 头保留位（必须为 0，非 0 整帧拒绝）。
    pub reserved4: u64,
}

impl Header {
    /// v2 缺省头：viewport = 整画布、scale = 1、cam = 整画布 —— 与 v1 逐位等价。
    pub fn new(canvas_w: u32, canvas_h: u32) -> Self {
        Self {
            version: VERSION,
            flags: 0,
            generation: 0,
            screen_key: 0,
            canvas_w,
            canvas_h,
            bg_color: 0xFF00_0000,
            cam_l: 0.0,
            cam_t: 0.0,
            cam_r: canvas_w as f32,
            cam_b: canvas_h as f32,
            n_uploads: 0,
            n_glyphs: 0,
            n_quads: 0,
            n_rects: 0,
            n_gradients: 0,
            upload_bytes: 0,
            n_specs: 0,
            n_fonts: 0,
            reserved0: 0,
            reserved1: 0,
            reserved2: 0,
            viewport_x: 0.0,
            viewport_y: 0.0,
            viewport_w: canvas_w as f32,
            viewport_h: canvas_h as f32,
            content_scale_x: 1.0,
            content_scale_y: 1.0,
            n_cmds: 0,
            reserved3: 0,
            n_dirty: 0,
            dirty_flags: 0,
            reserved4: 0,
        }
    }

    /// 设备目标尺寸 = `round(viewport.wh * content_scale)`（至少 1×1）。
    ///
    /// 渲染核心据此定离屏/后处理目标，**不是** `canvas_w/h`：后者是逻辑尺寸，DPR 档下两者不等。
    pub fn device_size(&self) -> (u32, u32) {
        let w = (self.viewport_w.max(0.0) * self.content_scale_x.max(0.0)).round();
        let h = (self.viewport_h.max(0.0) * self.content_scale_y.max(0.0)).round();
        let clamp = |v: f32| v.clamp(1.0, u32::MAX as f32) as u32;
        if w <= 0.0 || h <= 0.0 {
            (self.canvas_w.max(1), self.canvas_h.max(1))
        } else {
            (clamp(w), clamp(h))
        }
    }
}

/// 一张图集上传的元数据。`data_off` 是相对于 `upload_data` 段起点的偏移。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UploadMeta {
    pub id: u64,
    pub w: u16,
    pub h: u16,
    pub format: AtlasFormat,
    pub flags: u8,
    pub data_off: u32,
    pub data_len: u32,
}

impl UploadMeta {
    pub fn encode(&self, out: &mut Vec<u8>) {
        put_u64(out, self.id);
        put_u16(out, self.w);
        put_u16(out, self.h);
        out.push(self.format as u8);
        out.push(self.flags);
        put_u16(out, 0);
        put_u32(out, self.data_off);
        put_u32(out, self.data_len);
    }

    fn decode(b: &[u8]) -> UploadMeta {
        UploadMeta {
            id: rd_u64(b, 0),
            w: rd_u16(b, 8),
            h: rd_u16(b, 10),
            // 非法格式字节在 validate_uploads 里按原始字节拒绝；此处兜底只服务于合法帧。
            format: AtlasFormat::from_u8(b[12]).unwrap_or(AtlasFormat::Rgba8),
            flags: b[13],
            data_off: rd_u32(b, 16),
            data_len: rd_u32(b, 20),
        }
    }
}

/// v5 脏矩形（16 B，little-endian）。位于全部 v4 段（含文本四段）之后。
///
/// 语义（与 [`upload_flags::DIRTY`] 上传 1:1 配对）：
/// - `upload_index` 指向本帧第 i 个 [`UploadMeta`]（该上传必须同时带 `PERSISTENT | DIRTY`、
///   格式 `Rgba8`、`data_len == w * h * 4`，像素按 `w * 4` 字节/行紧密排放）；
/// - `(x, y)` 是目标纹理上的目标左上角，`(w, h)` 是补丁尺寸；`x + w <= UploadMeta.w`
///   且 `y + h <= UploadMeta.h`（后两者是目标纹理全尺寸）；
/// - `flags` 仅定义 bit0 [`dirty_flags::MERGE_ADJACENT`]（编码侧合并提示，协议层不合并，
///   解码后原样逐条保留，渲染侧按段序依次 patch，后者覆盖前者）；
/// - `pad` 必须为 0。
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct DirtyRect {
    /// 指向本帧第 i 个 `UploadMeta`。
    pub upload_index: u32,
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    /// 位 0 = [`dirty_flags::MERGE_ADJACENT`]，其余位必须为 0。
    pub flags: u16,
    /// 保留，必须为 0。
    pub pad: u16,
}

impl DirtyRect {
    pub fn new(upload_index: u32, x: u16, y: u16, w: u16, h: u16) -> Self {
        Self {
            upload_index,
            x,
            y,
            w,
            h,
            flags: 0,
            pad: 0,
        }
    }

    pub fn with_flags(mut self, flags: u16) -> Self {
        self.flags = flags;
        self
    }

    pub fn encode(&self, out: &mut Vec<u8>) {
        put_u32(out, self.upload_index);
        put_u16(out, self.x);
        put_u16(out, self.y);
        put_u16(out, self.w);
        put_u16(out, self.h);
        put_u16(out, self.flags);
        put_u16(out, self.pad);
    }

    fn decode(b: &[u8]) -> Self {
        Self {
            upload_index: rd_u32(b, 0),
            x: rd_u16(b, 4),
            y: rd_u16(b, 6),
            w: rd_u16(b, 8),
            h: rd_u16(b, 10),
            flags: rd_u16(b, 12),
            pad: rd_u16(b, 14),
        }
    }
}

/// 每实例裁剪（v2）：**画布空间**的圆角盒 + 圆角半径。
///
/// 为什么在画布空间而不是局部空间：裁剪是父容器（滚动区/卡片）的属性，父容器活在画布空间；
/// 片元拿到的是插值后的画布坐标，于是「不依赖 scissor」「圆角」「实例将来带旋转/斜切」
/// 三件事同时成立。`x1 <= x0 ∨ y1 <= y0` = 不裁剪（[`Clip::NONE`] 即 (0,0,0,0)）。
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Clip {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    /// 圆角半径（画布 px）。渲染侧夹到 `min(w,h)/2`。
    pub radius: f32,
}

impl Clip {
    /// 不裁剪（哨兵）。零初始化的实例天然就是它。
    pub const NONE: Clip = Clip {
        x0: 0.0,
        y0: 0.0,
        x1: 0.0,
        y1: 0.0,
        radius: 0.0,
    };

    pub fn new(x0: f32, y0: f32, x1: f32, y1: f32, radius: f32) -> Self {
        Self {
            x0,
            y0,
            x1,
            y1,
            radius,
        }
    }

    /// 直角裁剪盒。
    pub fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self::new(x0, y0, x1, y1, 0.0)
    }

    /// 是否真的裁剪（空盒 = 不裁剪）。
    pub fn is_active(&self) -> bool {
        self.x1 > self.x0 && self.y1 > self.y0
    }

    /// 点是否落在裁剪盒内；空盒（[Clip::NONE]）不裁剪，恒真。
    pub fn contains(&self, x: f32, y: f32) -> bool {
        !self.is_active() || (x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1)
    }

    pub fn encode(&self, out: &mut Vec<u8>) {
        put_f32(out, self.x0);
        put_f32(out, self.y0);
        put_f32(out, self.x1);
        put_f32(out, self.y1);
        put_f32(out, self.radius);
    }

    fn decode(b: &[u8]) -> Self {
        Self {
            x0: rd_f32(b, wire::clip::X0),
            y0: rd_f32(b, wire::clip::Y0),
            x1: rd_f32(b, wire::clip::X1),
            y1: rd_f32(b, wire::clip::Y1),
            radius: rd_f32(b, wire::clip::RADIUS),
        }
    }

    /// 求交（编码侧把祖先组 clip 与自身 clip 收敛成一条）：盒求交、半径取 min ——
    /// 两层圆角嵌套且半径不同时按更紧的一侧收敛，保守不失真。
    pub fn intersect(self, other: Clip) -> Clip {
        if !self.is_active() {
            return other;
        }
        if !other.is_active() {
            return self;
        }
        Clip {
            x0: self.x0.max(other.x0),
            y0: self.y0.max(other.y0),
            x1: self.x1.min(other.x1),
            y1: self.y1.min(other.y1),
            radius: self.radius.min(other.radius),
        }
    }
}

/// 任意纹理四边形（S1 起承载 `PRINT_IMG` / 立绘 / CBG）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QuadInst {
    pub id: u64,
    pub dx: f32,
    pub dy: f32,
    pub dw: f32,
    pub dh: f32,
    pub u0: f32,
    pub v0: f32,
    pub u1: f32,
    pub v1: f32,
    pub color: u32,
    pub z: i16,
    pub flags: u8,
    pub blend: u8,
    /// 每实例圆角裁剪（v2；v1 填 [`Clip::NONE`]）。
    pub clip: Clip,
}

impl QuadInst {
    pub fn encode(&self, out: &mut Vec<u8>, layout: Layout) {
        put_u64(out, self.id);
        put_f32(out, self.dx);
        put_f32(out, self.dy);
        put_f32(out, self.dw);
        put_f32(out, self.dh);
        put_f32(out, self.u0);
        put_f32(out, self.v0);
        put_f32(out, self.u1);
        put_f32(out, self.v1);
        put_u32(out, self.color);
        put_i16(out, self.z);
        out.push(self.flags);
        out.push(self.blend);
        if layout.has_cmds() {
            self.clip.encode(out);
            put_u32(out, 0);
        }
    }

    fn decode(b: &[u8], layout: Layout) -> Self {
        Self {
            id: rd_u64(b, wire::quad::ID),
            dx: rd_f32(b, wire::quad::DX),
            dy: rd_f32(b, wire::quad::DY),
            dw: rd_f32(b, wire::quad::DW),
            dh: rd_f32(b, wire::quad::DH),
            u0: rd_f32(b, wire::quad::U0),
            v0: rd_f32(b, wire::quad::V0),
            u1: rd_f32(b, wire::quad::U1),
            v1: rd_f32(b, wire::quad::V1),
            color: rd_u32(b, wire::quad::COLOR),
            z: rd_i16(b, wire::quad::Z),
            flags: b[wire::quad::FLAGS],
            blend: b[wire::quad::BLEND],
            clip: if layout.has_cmds() {
                Clip::decode(&b[wire::quad::CLIP..wire::quad::CLIP + 20])
            } else {
                Clip::NONE
            },
        }
    }
}

/// 实心/渐变矩形（屏底色、按钮底、`PRINT_RECT`）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RectInst {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub color: u32,
    pub z: i16,
    pub flags: u8,
    /// 渐变停点在 `gradients` 段中的起点；`gradient_count == 0` 时用纯色。
    pub gradient_off: u32,
    pub gradient_count: u32,
    /// 每实例圆角裁剪（v2；v1 填 [`Clip::NONE`]）。
    pub clip: Clip,
}

impl RectInst {
    pub fn solid(x: f32, y: f32, w: f32, h: f32, color: u32) -> Self {
        Self {
            x,
            y,
            w,
            h,
            color,
            z: 0,
            flags: 0,
            gradient_off: 0,
            gradient_count: 0,
            clip: Clip::NONE,
        }
    }

    /// 带裁剪的构造。
    pub fn clipped(mut self, clip: Clip) -> Self {
        self.clip = clip;
        self
    }

    pub fn encode(&self, out: &mut Vec<u8>, layout: Layout) {
        put_f32(out, self.x);
        put_f32(out, self.y);
        put_f32(out, self.w);
        put_f32(out, self.h);
        put_u32(out, self.color);
        put_i16(out, self.z);
        out.push(self.flags);
        out.push(0);
        put_u32(out, self.gradient_off);
        put_u32(out, self.gradient_count);
        if layout.has_cmds() {
            self.clip.encode(out);
            put_u32(out, 0);
        }
    }

    fn decode(b: &[u8], layout: Layout) -> Self {
        Self {
            x: rd_f32(b, wire::rect::X),
            y: rd_f32(b, wire::rect::Y),
            w: rd_f32(b, wire::rect::W),
            h: rd_f32(b, wire::rect::H),
            color: rd_u32(b, wire::rect::COLOR),
            z: rd_i16(b, wire::rect::Z),
            flags: b[wire::rect::FLAGS],
            gradient_off: rd_u32(b, wire::rect::GRADIENT_OFF),
            gradient_count: rd_u32(b, wire::rect::GRADIENT_COUNT),
            clip: if layout.has_cmds() {
                Clip::decode(&b[wire::rect::CLIP..wire::rect::CLIP + 20])
            } else {
                Clip::NONE
            },
        }
    }
}

/// 渐变停点：`pos` ∈ [0,1]，颜色 0xAARRGGBB。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradientStop {
    pub pos: f32,
    pub color: u32,
}

impl GradientStop {
    pub fn encode(&self, out: &mut Vec<u8>) {
        put_f32(out, self.pos);
        put_u32(out, self.color);
    }

    fn decode(b: &[u8]) -> Self {
        Self {
            pos: rd_f32(b, 0),
            color: rd_u32(b, 4),
        }
    }
}

/// 字体族 id：FNV-1a 32 over 族名 UTF-8 字节（与 Kotlin `FrameIrFontId` 同值）。
/// 字体字节不经帧传（`registerFont` 带外一次注册），帧内只出现本 id。
pub fn font_id(family: &str) -> u32 {
    const OFFSET: u32 = 0x811c_9dc5;
    const PRIME: u32 = 0x0100_0193;
    let mut h = OFFSET;
    for b in family.as_bytes() {
        h ^= u32::from(*b);
        h = h.wrapping_mul(PRIME);
    }
    h
}

/// 命令流操作码（v2）。每条 [16 B][`CMD_SIZE`]，见 CONTRACT-WGPU-RENDER §13.4。
pub mod cmd_op {
    /// 画一条 `glyphs[index]`。
    pub const GLYPH: u8 = 0;
    /// 画一条 `quads[index]`。
    pub const QUAD: u8 = 1;
    /// 画一条 `rects[index]`。
    pub const RECT: u8 = 2;
    /// 开一个组（不透明度 / 混合模式向下继承，直到对应 `POP_GROUP`）。
    pub const PUSH_GROUP: u8 = 3;
    /// 关一个组。
    pub const POP_GROUP: u8 = 4;
    /// 画一条 `text_runs[index]`（§17.6 z 序交错：文本纳入命令流画笔序）。
    pub const TEXT: u8 = 5;
}

/// `PUSH_GROUP` 的 flags 位。
pub mod group_flags {
    /// 加色混合：组内片元输出 alpha = 0 ⇒ `dst' = c + dst`（纯加色、不写 dst alpha）。
    pub const ADDITIVE: u8 = 1 << 0;
    /// 编码侧已把颜色预乘（渲染侧只透传 rgb，不再乘一次 alpha）。给离屏预合成好的整层用。
    pub const SRC_PREMULTIPLIED: u8 = 1 << 1;
}

/// 一条命令流记录（v2）。v1 没有命令流，顺序由 `(z, 段内序)` 稳定排序决定。
///
/// 顺序权威：v2 的绘制顺序 = 命令流顺序（含组嵌套），`z` 不参与 v2 排序 ——
/// 编码器按画笔序调用 builder，渲染侧因此不再排序（省一次 O(n log n)）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cmd {
    pub op: u8,
    /// `PUSH_GROUP`：见 [`group_flags`]；draw 恒 0。
    pub flags: u8,
    /// `PUSH_GROUP`：组不透明度 `0..=255`（/255）；draw 恒 0。
    pub opacity: u8,
    /// draw：实例在**本段**内的下标；`PUSH_GROUP`：组 id（诊断/嵌套回显）。
    pub index: u32,
}

impl Cmd {
    pub fn draw(op: u8, index: u32) -> Self {
        Self {
            op,
            flags: 0,
            opacity: 0,
            index,
        }
    }

    pub fn push_group(flags: u8, opacity: u8, group_id: u32) -> Self {
        Self {
            op: cmd_op::PUSH_GROUP,
            flags,
            opacity,
            index: group_id,
        }
    }

    pub fn pop_group() -> Self {
        Self {
            op: cmd_op::POP_GROUP,
            flags: 0,
            opacity: 0,
            index: 0,
        }
    }

    pub fn is_draw(&self) -> bool {
        self.op == cmd_op::TEXT || self.op <= cmd_op::RECT
    }

    pub fn encode(&self, out: &mut Vec<u8>) {
        out.push(self.op);
        out.push(self.flags);
        out.push(self.opacity);
        out.push(0);
        put_u32(out, self.index);
        put_u32(out, 0);
        put_u32(out, 0);
    }

    fn decode(b: &[u8]) -> Self {
        Self {
            op: b[0],
            flags: b[1],
            opacity: b[2],
            index: rd_u32(b, 4),
        }
    }
}

/// 「请渲染核心自建这个字形」的规格（SDF 源）。
///
/// 渲染核心在帧开始前遍历本表：已进图集的 id 跳过，否则按 `font_id` 找已注册字体、
/// 用 skrifa 取 outline、自研 SDF 光栅化、装箱。`id` 必须等于 [`glyph_id`]
/// （`(族名, style, cp, size)` 的哈希），Kotlin 侧保证一致。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlyphSpec {
    pub id: u64,
    pub font_id: u32,
    pub code_point: u32,
    pub size_px: u32,
    pub style_mask: u8,
    pub flags: u8,
    pub reserved: u16,
}

impl GlyphSpec {
    pub fn new(font_id: u32, style_mask: u8, code_point: u32, size_px: u32) -> Self {
        Self {
            id: 0,
            font_id,
            code_point,
            size_px,
            style_mask,
            flags: 0,
            reserved: 0,
        }
    }

    pub fn encode(&self, out: &mut Vec<u8>) {
        put_u64(out, self.id);
        put_u32(out, self.font_id);
        put_u32(out, self.code_point);
        put_u32(out, self.size_px);
        out.push(self.style_mask);
        out.push(self.flags);
        put_u16(out, self.reserved);
    }

    fn decode(b: &[u8]) -> Self {
        Self {
            id: rd_u64(b, wire::glyph_spec::ID),
            font_id: rd_u32(b, wire::glyph_spec::FONT_ID),
            code_point: rd_u32(b, wire::glyph_spec::CODE_POINT),
            size_px: rd_u32(b, wire::glyph_spec::SIZE_PX),
            style_mask: b[wire::glyph_spec::STYLE_MASK],
            flags: b[wire::glyph_spec::FLAGS],
            reserved: rd_u16(b, wire::glyph_spec::RESERVED),
        }
    }
}

/// FNV-1a 64 的 offset basis 常量（与 [`fnv1a64`] / 字形 id / 纹理 id 同源）。
pub const FNV1A64_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
/// FNV-1a 64 的 prime 常量。
pub const FNV1A64_PRIME: u64 = 0x0000_0100_0000_01b3;

/// FNV-1a 64 内容哈希（`screen_key` / 帧内容哈希 / cache key 的单一真相）。
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h = FNV1A64_OFFSET_BASIS;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV1A64_PRIME);
    }
    h
}

/// 字形槽位 id：FNV-1a 64 over
/// `fontName(utf8) || 0x00 || styleMask(u8) || codePoint(u32 LE) || sizePx(u32 LE)`。
///
/// Kotlin 侧必须逐字节复刻本函数（`:render-ir` 的 `FrameIrGlyphId`）。
pub fn glyph_id(font_name: &str, style_mask: u8, code_point: u32, size_px: u32) -> u64 {
    let mut h = FNV1A64_OFFSET_BASIS;
    for b in font_name.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(FNV1A64_PRIME);
    }
    h ^= 0u64;
    h = h.wrapping_mul(FNV1A64_PRIME);
    h ^= u64::from(style_mask);
    h = h.wrapping_mul(FNV1A64_PRIME);
    for b in code_point.to_le_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV1A64_PRIME);
    }
    for b in size_px.to_le_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV1A64_PRIME);
    }
    h
}

/// 独立纹理 id（`PRINT_IMG` / 立绘 / CBG）：FNV-1a 64 over
/// `b"tex\0" || 资源名(utf8) || 0x00 || w(u32 LE) || h(u32 LE)`。
///
/// 为什么带尺寸：同一个资源名可能在 `SPRITECREATE` 覆盖后被换成不同的图（同名不同尺寸
/// 是最常见的形态），把尺寸并进哈希就等于「换图必换 id」，渲染核心无需任何失效通知；
/// 尺寸相同但像素被重写的情形由编码侧**每帧重传**覆盖（见 `upload_persistent_rgba8`）。
///
/// Kotlin 侧必须逐字节复刻（`:render-ir` 的 `FrameIrTextureId`）。
pub fn texture_id(name: &str, w: u32, h: u32) -> u64 {
    let mut acc = FNV1A64_OFFSET_BASIS;
    for b in b"tex\0".iter().chain(name.as_bytes()) {
        acc ^= u64::from(*b);
        acc = acc.wrapping_mul(FNV1A64_PRIME);
    }
    for b in w.to_le_bytes() {
        acc ^= u64::from(b);
        acc = acc.wrapping_mul(FNV1A64_PRIME);
    }
    for b in h.to_le_bytes() {
        acc ^= u64::from(b);
        acc = acc.wrapping_mul(FNV1A64_PRIME);
    }
    acc
}

mod error;
pub use error::FrameError;

mod text;
pub use text::*;

mod builder;
pub use builder::FrameBuilder;

mod frame;
pub use frame::{Frame, FrameMeta};

// ---------------------------------------------------------------------------
// LE 读写helpers（无 unsafe、无 bytemuck）
// ---------------------------------------------------------------------------

fn put_u16(o: &mut Vec<u8>, v: u16) {
    o.extend_from_slice(&v.to_le_bytes());
}
fn put_i16(o: &mut Vec<u8>, v: i16) {
    o.extend_from_slice(&v.to_le_bytes());
}
fn put_u32(o: &mut Vec<u8>, v: u32) {
    o.extend_from_slice(&v.to_le_bytes());
}
fn put_u64(o: &mut Vec<u8>, v: u64) {
    o.extend_from_slice(&v.to_le_bytes());
}
fn put_f32(o: &mut Vec<u8>, v: f32) {
    o.extend_from_slice(&v.to_le_bytes());
}
fn rd_u16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn rd_i16(b: &[u8], o: usize) -> i16 {
    i16::from_le_bytes([b[o], b[o + 1]])
}
fn rd_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn rd_u64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes([
        b[o],
        b[o + 1],
        b[o + 2],
        b[o + 3],
        b[o + 4],
        b[o + 5],
        b[o + 6],
        b[o + 7],
    ])
}
fn rd_f32(b: &[u8], o: usize) -> f32 {
    f32::from_bits(rd_u32(b, o))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_id_is_stable_and_discriminating() {
        let a = glyph_id("Saitamaar", 0, 'あ' as u32, 24);
        let b = glyph_id("Saitamaar", 0, 'あ' as u32, 24);
        assert_eq!(a, b);
        assert_ne!(a, glyph_id("Saitamaar", 1, 'あ' as u32, 24));
        assert_ne!(a, glyph_id("Saitamaar", 0, 'い' as u32, 24));
        assert_ne!(a, glyph_id("Saitamaar", 0, 'あ' as u32, 32));
        // 金标：Kotlin `FrameIrGlyphIdTest` 必须复刻同一常量
        assert_eq!(glyph_id("Saitamaar", 0, 0x3042, 24), GOLDEN_ID);
    }

    /// `glyph_id("Saitamaar", 0, 0x3042, 24)`；Kotlin 侧同值，改哈希即双端红。
    const GOLDEN_ID: u64 = 0x42d8_9919_d782_a568;

    #[test]
    fn persistent_texture_upload_and_touch_roundtrip() {
        let mut b = FrameBuilder::new(64, 64);
        b.upload_persistent_rgba8(TEX, 2, 1, &[1, 2, 3, 4, 5, 6, 7, 8]);
        b.touch_texture(TEX);
        b.quad(QuadInst {
            id: TEX,
            dx: 1.0,
            dy: 2.0,
            dw: 3.0,
            dh: 4.0,
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            color: 0xFFFF_FFFF,
            z: 5,
            flags: quad_flags::TEX_STANDALONE,
            blend: 0,
            clip: Clip::NONE,
        });
        let bytes = b.encode();
        let f = Frame::decode(&bytes).expect("decode");
        assert_eq!(f.upload_count(), 2);
        let up = f.upload(0);
        assert_eq!(up.flags, upload_flags::PERSISTENT);
        assert_eq!((up.w, up.h, up.data_len), (2, 1, 8));
        assert_eq!(f.upload_pixels(&up), &[1, 2, 3, 4, 5, 6, 7, 8]);
        // 触摸条目：零字节、零尺寸，必须能通过解码校验
        let touch = f.upload(1);
        assert_eq!(touch.flags, upload_flags::PERSISTENT);
        assert_eq!(touch.data_len, 0);
        assert!(f.upload_pixels(&touch).is_empty());
        let q = f.quad(0);
        assert_eq!(q.id, TEX);
        assert_eq!(q.flags, quad_flags::TEX_STANDALONE);
        assert_eq!((q.z, q.blend), (5, 0));
    }

    /// 本文件的固定纹理 id（避开十六进制字面量里出现非数字）。
    const TEX: u64 = 0x1_2345_6789;

    /// 金标：独立纹理 id 与字形 id 走**同一个** FNV 口径（见 [`texture_id`]）。
    #[test]
    fn texture_id_is_stable_and_namespaced() {
        assert_eq!(texture_id("立绘A", 100, 200), texture_id("立绘A", 100, 200));
        assert_ne!(texture_id("立绘A", 100, 200), texture_id("立绘B", 100, 200));
        assert_ne!(texture_id("立绘A", 100, 200), texture_id("立绘A", 101, 200));
        // 与字形 id 不撞：前缀域不同（`tex\0` vs 字体名）
        assert_ne!(
            texture_id("Saitamaar", 0, 0),
            glyph_id("Saitamaar", 0, 0, 0)
        );
        assert_eq!(texture_id("Saitamaar", 0x3042, 24), TEX_GOLDEN_ID);
    }

    /// `texture_id("Saitamaar", 0x3042, 24)`；Kotlin 侧同值。
    const TEX_GOLDEN_ID: u64 = 0x8457_3ee4_deb3_b999;

    #[test]
    fn roundtrip_header_and_instances() {
        let mut b = FrameBuilder::new(1280, 720);
        b.generation(42)
            .screen_key(0xdead_beef)
            .background(0xFF10_2030);
        b.upload_r8(7, 2, 2, &[0, 128, 255, 1]);
        b.upload_rgba8(9, 1, 1, &[10, 20, 30, 40]);
        b.rect(RectInst::solid(0.0, 0.0, 10.0, 10.0, 0x80FF_0000));
        let bytes = b.encode();
        assert_eq!(bytes.len(), b.total_size());
        let f = Frame::decode(&bytes).expect("decode");
        assert_eq!(f.header.canvas_w, 1280);
        assert_eq!(f.header.generation, 42);
        assert_eq!(f.header.screen_key, 0xdead_beef);
        assert_eq!(f.header.n_glyphs, 0);
        assert_eq!(f.upload_count(), 2);
        assert_eq!(f.rect_count(), 1);
        let u7 = f.upload(0);
        assert_eq!((u7.w, u7.h, u7.format), (2, 2, AtlasFormat::R8));
        assert_eq!(f.upload_pixels(&u7), &[0, 128, 255, 1]);
        let u9 = f.upload(1);
        assert_eq!((u9.w, u9.h, u9.format), (1, 1, AtlasFormat::Rgba8));
        assert_eq!(f.upload_pixels(&u9), &[10, 20, 30, 40]);
    }

    #[test]
    fn rejects_bad_magic_and_version() {
        let mut b = FrameBuilder::new(4, 4);
        b.rect(RectInst::solid(0.0, 0.0, 1.0, 1.0, 0xFFFF_FFFF));
        let mut bytes = b.encode();
        bytes[0] ^= 0xFF;
        assert!(matches!(
            Frame::decode(&bytes),
            Err(FrameError::BadMagic(_))
        ));

        let mut bytes = b.encode();
        bytes[4] = 3;
        assert!(matches!(
            Frame::decode(&bytes),
            Err(FrameError::VersionMismatch(3))
        ));
    }

    #[test]
    fn rejects_truncated_and_out_of_range_upload() {
        let mut b = FrameBuilder::new(4, 4);
        b.upload_r8(1, 4, 4, &[0u8; 16]);
        let bytes = b.encode();
        assert!(matches!(
            Frame::decode(&bytes[..40]),
            Err(FrameError::TooShort(40))
        ));
        let mut bad = bytes.clone();
        // 把 upload data_len 改大 1 ⇒ 超出 upload_data 段
        let off = HEADER_SIZE_V4 + 20;
        let v = rd_u32(&bad, off);
        bad[off..off + 4].copy_from_slice(&(v + 1).to_le_bytes());
        assert!(matches!(
            Frame::decode(&bad),
            Err(FrameError::UploadOutOfRange { .. })
        ));
        // v2 头只有 96 B 时也算截断：先过 magic/版本，再在头部长度上挡住。
        let mut short = bytes.clone();
        short[4] = VERSION as u8;
        assert!(matches!(
            Frame::decode(&short[..110]),
            Err(FrameError::TooShort(110))
        ));
    }

    // ---------------------------------------------------------------
    // v4：viewport / content_scale / clip / 命令流
    // ---------------------------------------------------------------

    #[test]
    fn v4_layout_is_the_only_layout() {
        let b = FrameBuilder::new(320, 240);
        let bytes = b.encode();
        assert_eq!(bytes.len(), HEADER_SIZE_V4, "v4 空帧只有 128 B 头");
        assert_eq!(rd_u16(&bytes, 4), VERSION_V4);
        let f = Frame::decode(&bytes).expect("v4 必须解码");
        assert_eq!(f.layout, Layout::V4);
        assert_eq!(f.header.viewport_w, 320.0);
        assert_eq!(f.header.content_scale_x, 1.0);
        assert_eq!(f.cmd_count(), 0);
        assert_eq!(f.header.device_size(), (320, 240));
    }

    #[test]
    fn v4_clip_and_nested_groups_roundtrip() {
        let mut b = FrameBuilder::new(200, 100);
        b.viewport(10.0, 5.0, 180.0, 90.0).content_scale(2.0, 2.0);
        b.camera(0.0, 0.0, 360.0, 180.0);
        let clip = Clip::new(8.0, 4.0, 100.0, 60.0, 6.0);
        b.rect(RectInst::solid(0.0, 0.0, 10.0, 10.0, 0x80FF_0000).clipped(clip));
        b.begin_layer(128, group_flags::ADDITIVE);
        b.begin_layer(64, 0);
        b.rect(RectInst::solid(1.0, 1.0, 2.0, 2.0, 0x40FF_CC00));
        b.end_layer();
        b.end_layer();
        let bytes = b.encode();
        let f = Frame::decode(&bytes).expect("v4 必须解码");
        assert_eq!(f.layout, Layout::V4);
        assert_eq!(f.header.viewport_x, 10.0);
        assert_eq!(f.header.viewport_w, 180.0);
        assert_eq!(f.header.content_scale_x, 2.0);
        assert_eq!(f.header.device_size(), (360, 180));
        assert_eq!(f.rect(0).clip, clip);
        assert_eq!(f.rect(1).clip, Clip::NONE);
        assert_eq!(f.cmd_count(), 6, "2 draw + push/push/draw/pop/pop");
        let c0 = f.cmd(0);
        assert_eq!((c0.op, c0.index), (cmd_op::RECT, 0));
        let c1 = f.cmd(1);
        assert_eq!(c1.op, cmd_op::PUSH_GROUP);
        assert_eq!(c1.opacity, 128);
        assert_eq!(c1.flags, group_flags::ADDITIVE);
        assert_eq!(f.cmd(2).opacity, 64, "嵌套组各自携带自己的不透明度");
        assert_eq!(f.cmd(3).op, cmd_op::RECT);
        assert_eq!(f.cmd(3).index, 1);
        assert_eq!(f.cmd(5).op, cmd_op::POP_GROUP);
    }

    #[test]
    fn v2_cmd_stream_is_fail_closed() {
        // 实例下标越界
        let mut b = FrameBuilder::new(8, 8);
        b.rect(RectInst::solid(0.0, 0.0, 1.0, 1.0, 0xFFFF_FFFF));
        let mut bytes = b.encode();
        let cmd_off = bytes.len() - CMD_SIZE;
        bytes[cmd_off + 4..cmd_off + 8].copy_from_slice(&9u32.to_le_bytes());
        assert!(matches!(
            Frame::decode(&bytes),
            Err(FrameError::CmdOutOfRange {
                op: cmd_op::RECT,
                index: 9,
                count: 1
            })
        ));
        // 未知操作码
        let mut bytes = b.encode();
        bytes[cmd_off] = 9;
        assert!(matches!(
            Frame::decode(&bytes),
            Err(FrameError::UnknownCmdOp(9))
        ));
        // 组未闭合：把闭合的 POP 改成 PUSH（编码侧 debug_assert 会挡住未闭合的构建，
        // 所以这里只从字节侧伪造，验证解码侧同样 fail-closed）。
        let mut b = FrameBuilder::new(8, 8);
        b.begin_layer(255, 0);
        b.rect(RectInst::solid(0.0, 0.0, 1.0, 1.0, 0xFFFF_FFFF));
        b.end_layer();
        let mut bytes = b.encode();
        let last = bytes.len() - CMD_SIZE;
        bytes[last] = cmd_op::PUSH_GROUP;
        assert!(matches!(
            Frame::decode(&bytes),
            Err(FrameError::GroupUnbalanced { depth: 2 })
        ));
    }

    #[test]
    fn clip_intersect_is_conservative() {
        let a = Clip::new(0.0, 0.0, 100.0, 100.0, 8.0);
        let b = Clip::new(50.0, 20.0, 200.0, 80.0, 4.0);
        let i = a.intersect(b);
        assert_eq!((i.x0, i.y0, i.x1, i.y1), (50.0, 20.0, 100.0, 80.0));
        assert_eq!(i.radius, 4.0, "半径取更紧的一侧");
        assert_eq!(a.intersect(Clip::NONE), a, "空盒 = 不裁剪，不能把裁剪吃掉");
        assert_eq!(Clip::NONE.intersect(b), b);
        assert!(!Clip::NONE.is_active());
        assert!(i.is_active());
    }

    #[test]
    fn v4_instance_sizes_match_contract() {
        assert_eq!(Layout::V4.quad_size(), QUAD_INST_SIZE_V1 + 20 + 4);
        assert_eq!(Layout::V4.rect_size(), RECT_INST_SIZE_V1 + 20 + 4);
        assert_eq!(Layout::V4.header_size(), HEADER_SIZE_V4);
        assert_eq!(Layout::V4.header_size(), 128);
        assert_eq!(Layout::V5.header_size(), HEADER_SIZE);
        assert_eq!(Layout::V5.header_size(), 144);
        assert_eq!(Layout::V5.quad_size(), QUAD_INST_SIZE);
        assert_eq!(Layout::V5.rect_size(), RECT_INST_SIZE);
        assert!(!Layout::V4.has_dirty());
        assert!(Layout::V5.has_dirty());
        assert_eq!(TEXT_RUN_SIZE, 60);
    }

    #[test]
    fn empty_frame_is_valid() {
        let b = FrameBuilder::new(320, 240);
        let bytes = b.encode();
        let f = Frame::decode(&bytes).expect("decode");
        assert_eq!(f.header.n_glyphs, 0);
        assert_eq!(f.header.cam_r, 320.0);
    }

    #[test]
    fn invalid_color_matrix_len_reports_length_not_too_many() {
        let mut b = FrameBuilder::new(8, 8);
        let err = b.add_color_matrix(&[0.0; 3]).unwrap_err();
        assert!(
            matches!(
                err,
                FrameError::ColorMatrixLen {
                    got: 3,
                    expect: COLOR_MATRIX_FLOATS
                }
            ),
            "wrong-length matrix must be a length error, got {err:?}"
        );
        assert!(err.to_string().contains("expected 20"), "{err}");
        assert!(b.add_color_matrix(&[0.0; COLOR_MATRIX_FLOATS]).is_ok());
    }

    #[test]
    fn advances_tail_padding_nonzero_has_dedicated_error() {
        let mut b = FrameBuilder::new(64, 16);
        b.text_style(TextStyle {
            size_q: 24 * 16,
            ..TextStyle::default()
        });
        let (str_off, str_len) = b.push_text("A");
        b.text_run(TextRun {
            box_: [0.0, 0.0, 64.0, 16.0],
            str_off,
            str_len,
            style_id: 0,
            color_argb: 0xFFFF_FFFF,
            flags: 0,
            pad: 0,
            pad2: 0,
            clip: Clip::NONE,
        });
        b.text_advances(0, &[12.0]);
        let mut bytes = b.encode();
        assert!(
            Frame::decode(&bytes).is_ok(),
            "fixture must decode before corruption"
        );
        // 尾段布局：[pad(1..3)][n=1][run=0][count=1][12.0f32] ⇒ pad 最后一字节在 len-17。
        let pad_byte = bytes.len() - 17;
        assert_eq!(
            bytes[pad_byte], 0,
            "fixture must have non-zero alignment padding"
        );
        bytes[pad_byte] = 1;
        let err = match Frame::decode(&bytes) {
            Err(e) => e,
            Ok(_) => panic!("corrupted advances padding must be rejected"),
        };
        match err {
            FrameError::TextAdvancesPaddingNonZero { at } => {
                assert!(
                    at <= pad_byte,
                    "reported padding start {at} must cover corrupted byte {pad_byte}"
                );
                assert!(pad_byte - at <= 3, "padding window is at most 3 bytes");
            }
            other => panic!("expected TextAdvancesPaddingNonZero, got {other:?}"),
        }
    }

    #[test]
    fn upload_pixels_out_of_range_returns_empty_instead_of_panicking() {
        let mut b = FrameBuilder::new(8, 8);
        b.upload_rgba8(1, 1, 1, &[1, 2, 3, 4]);
        let bytes = b.encode();
        let f = Frame::decode(&bytes).unwrap();
        let mut u = f.upload(0);
        assert_eq!(f.upload_pixels(&u), &[1, 2, 3, 4]);
        u.data_off = u32::MAX;
        u.data_len = 16;
        assert!(
            f.upload_pixels(&u).is_empty(),
            "u32 overflow must not panic"
        );
        u.data_off = 10_000;
        u.data_len = 4;
        assert!(
            f.upload_pixels(&u).is_empty(),
            "out-of-range slice must yield empty"
        );
    }
}
