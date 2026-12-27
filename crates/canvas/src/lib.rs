//! rusera wgpu 画布核心（S0）。
//!
//! 职责边界（CONTRACT-WGPU-RENDER §0）：
//! - **只消费** FrameIR，不反向读 Kotlin 对象；
//! - 字形图集、装箱、SDF 生成、实例批处理全部在本 crate；
//! - 命中判定不在本 crate（留在 Kotlin `GameHost.submitButton`）。
//!
//! 管线形态：glyph / quad / rect 三类实例共用**一个 instanced pipeline**，每实例 6 顶点。
//! 整帧的 draw call 数 = **纹理 run 数**：只画图集内容时恒为 1（S0 判据①）；
//! 立绘/CBG 这类独立纹理（[`images::ImageStore`]）进场时，每换一次纹理 +1 ——
//! 换的只是 bind group，管线仍是一条。

pub mod atlas;
pub mod blit;
pub mod images;
pub mod post;
pub mod probe;
pub mod text_draw;
// CONVERGE S1：v4 文本引擎（cosmic-text 整形 + swash R8 光栅）。
pub mod text_engine;

use std::time::Instant;

use frame_ir::{mode as gmode, Frame};

pub use atlas::AtlasRect;
pub use blit::fit_rect;

/// 实例缓冲步长（字节，= 24 个 4 B 槽 / 1.5 条 cache line）：
/// `rect 16 + uv 16 + color 16 + mode 4 + extra 4 + effects 4 + 对齐洞 4 + clip 16 + clip_r 4 + pad 12`。
///
/// 对齐洞是为了让 `clip`（Float32x4 属性）落在 offset 64 的 16 B 边界；`pad` 补齐到 96。
/// 64 → 96 是 FrameIR v2 的「每实例圆角裁剪」带来的（CONTRACT-WGPU-RENDER §13.5）：
/// clip 必须在片元里做距离场，才能同时拿到圆角与非屏幕轴对齐两种能力，而 scissor 一个都给不了。
const INST_STRIDE: u64 = 96;

/// 每实例的 4 B 槽数（24 = [`INST_STRIDE`] / 4，唯一真相由字节步长派生）。
/// 展平缓冲、按槽回看、尾部补齐都必须引用它，禁止再散写 `24`。
pub(crate) const INST_FLOATS: usize = INST_STRIDE as usize / std::mem::size_of::<f32>();

/// 效果位：加色组（片元输出 alpha = 0 ⇒ `dst' = c + dst`）。与 shader 的 `EFFECT_ADDITIVE` 同值。
const EFFECT_ADDITIVE: u32 = 1 << 16;

/// 效果位：预乘组（实例颜色的 rgb 已乘过 alpha ⇒ 着色器只透传，不再乘第二次）。
/// 管线唯一的混合方程是 premultiplied `(One, OneMinusSrcAlpha)`，所以「直通 alpha」才是
/// 需要额外乘一次的那一方 —— 这个位用来**省掉**那一次乘，给离屏预合成好的层用。
/// 与 shader 的 `EFFECT_PREMUL` 同值。
const EFFECT_PREMUL: u32 = 1 << 17;

/// 效果位：目标格式是 sRGB 变体（Android 表面常见，仅提供 sRGB swapchain 格式）。
/// 着色器据此把 sRGB 数字转成线性再写目标，由硬件编码一次，避免「二次 gamma」整体变亮。
/// 与 shader 的 `EFFECT_LINEARIZE` 同值。
const EFFECT_LINEARIZE: u32 = 1 << 18;
/// 效果位：独立纹理 quad 的源子矩形 UV clamp（避免双线性核跨出源矩形采到邻图/图集邻项）。
/// 图集 quad 的 `atlas.uv()` 已做半纹素中心内缩，不置此位，避免重复内缩。
const EFFECT_UV_CLAMP: u32 = 1 << 19;

/// 目标格式是否为带硬件 gamma 编码的 sRGB 变体。
pub(crate) fn is_srgb_format(format: wgpu::TextureFormat) -> bool {
    matches!(
        format,
        wgpu::TextureFormat::Bgra8UnormSrgb | wgpu::TextureFormat::Rgba8UnormSrgb
    )
}

/// sRGB 电光转换（数字值 0..1 → 线性）：分段 `0.04045 / 12.92` 与
/// `((c + 0.055) / 1.055)^2.4`。清屏底色与 LCD 混合常量共用这一份（单一真相）。
fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// 选 surface 格式：优先非 sRGB（实例颜色按 sRGB 数字直写即可与 Canvas 逐像素一致），
/// 只有 sRGB 变体可用时仍选它，由着色器线性化 + 硬件编码还原 sRGB 数值。
fn pick_surface_format(formats: &[wgpu::TextureFormat]) -> Option<wgpu::TextureFormat> {
    const PREFERRED: [wgpu::TextureFormat; 4] = [
        wgpu::TextureFormat::Bgra8Unorm,
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureFormat::Bgra8UnormSrgb,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    ];
    PREFERRED
        .iter()
        .copied()
        .find(|f| formats.contains(f))
        .or_else(|| formats.first().copied())
}

/// 本帧回执里 `missing_texture_ids` 的容量上限：超出只置截断位，编码侧保守整清。
pub const MISSING_TEXTURE_IDS_CAP: usize = 32;

/// 一次提交的读数。
#[derive(Clone, Debug, Default)]
pub struct FrameStats {
    /// 本帧实例数（glyph + quad + rect）。
    pub instances: u32,
    /// 本帧 draw call 数：**纹理 run 数**（同一张图集/纹理的连续实例共一次）。
    /// S0 只画字形与色块时恒为 1；立绘/CBG 在场时每换一次独立纹理 +1。
    pub draw_calls: u32,
    /// 实例缓冲字节数。
    pub instance_bytes: u64,
    /// CPU 侧准备耗时（装箱 + 写缓冲 + 编码），微秒。
    pub cpu_prepare_us: u64,
    /// 提交 + 设备等待耗时（仅 `submit_and_wait` 填充），微秒。
    pub gpu_frame_us: u64,
    /// 本帧新生成/上传的字形数。
    pub glyph_uploads: u32,
    /// 图集已用面积占比（0–1，按全部页合计）。
    pub atlas_fill: f32,
    /// 图集页数（配置值）。
    pub atlas_pages: u32,
    /// 本帧上传/重写的独立纹理张数（图片/立绘/CBG）。
    pub image_uploads: u32,
    /// 本帧**仅触摸**的独立纹理次数（零字节，LRU 刷新）。
    pub image_touched: u32,
    /// v5：本帧经 DIRTY 脏矩形补丁成功写入 base 层的次数（一条补丁计一次）。
    pub image_patches: u32,
    /// v5：本帧 DIRTY 补丁被拒（目标缺失/尺寸不符/非 Rgba8/越界/长度不符）的次数。
    pub image_patch_misses: u32,
    /// 本帧帧首被 LRU 淘汰的独立纹理张数。
    pub image_evicted: u64,
    /// 独立纹理占用字节数（帧末快照；**含 mip 链**，即显存的真实占用，不是 base 一层）。
    pub image_bytes: u64,
    /// 独立纹理 base 层合计（压缩比读数：`image_bytes / image_base_bytes` 是链的放大系数）。
    pub image_base_bytes: u64,
    /// 独立纹理显存峰值（会话内，含 mip 链）。
    pub image_peak_bytes: u64,
    /// 驻留纹理按存储类的张数：`[Rgba8, Etc2Rgba8, Astc4x4, Bc7]`。
    pub image_formats: [u32; 4],
    /// 因本端缺压缩档而「解码回 RGBA8」的条目数（**会话累计**；>0 = 该端在吃回落）。
    pub image_fallbacks: u32,
    /// 引用了不驻留纹理而**跳过**的 quad 数（编码侧下一帧应带字节重传）。
    pub image_misses: u32,
    /// 升级回执：本帧 `ImageStore::touch` 失败的独立纹理 id（去重、按首次出现序，最多
    /// [`MISSING_TEXTURE_IDS_CAP`] 条）。编码侧读过它后清 `sent`/`gidSent`，下一帧整幅重传。
    pub missing_texture_ids: Vec<u64>,
    /// `missing_texture_ids` 溢出上限时为 true；编码侧此时应保守清空全部已发送集合。
    pub missing_texture_ids_truncated: bool,
    /// 图集满而被丢弃的上传数（>0 = 需要 R8 扩容，不许当静默正常）。
    pub atlas_rejected: u32,
    /// v4：本帧文本 run 数。
    pub text_runs: u32,
    /// 本帧带效果字段（描边/发光/投影）的文本 run 数。
    pub effect_runs: u32,
    /// 本帧真实退化的效果次数（半径超限截断、效果掩码零尺寸、效果图集耗尽被跳过）。
    /// 正常描边/发光/投影不计入这里。
    pub effect_fallbacks: u32,
    /// v4：本帧缺省字体未注册 / 排版失败（1 = 文本被跳过）。
    pub text_no_font: u32,
    /// 非渐变 quad 带了非零 `blend` 字节的次数。
    ///
    /// FrameIR 契约里该字节只是渐变终点 alpha（Kotlin `FrameIr.kt:692`），独立纹理/
    /// 图集 quad 不消费；出现非零属于未定义态，记在这里而不是静默吞掉，便于上游排查。
    pub blend_ignored: u32,
    /// 帧尾 `device.poll(Wait)` 返回错误（超时/后端不支持同步等待/提交号失效）：
    /// 本帧的 GPU 完成与耗时读数不可信；错误原因同时 `log::error!`，不静默吞掉。
    pub gpu_lost: bool,
    /// 命令流在空组栈上收到 `POP_GROUP` 的次数（组栈下溢；该 POP 被忽略并计数）。
    pub group_underflows: u32,
    /// 命令流结束时仍未 `POP_GROUP` 闭合的组数。
    pub group_unclosed: u32,
}

impl FrameStats {
    /// 记录一张本帧 touch 失败（已被 LRU 淘汰或从未上传）的独立纹理 id：去重，超过上限只置截断位。
    pub fn note_missing_texture(&mut self, id: u64) {
        if self.missing_texture_ids.iter().any(|&x| x == id) {
            return;
        }
        if self.missing_texture_ids.len() < MISSING_TEXTURE_IDS_CAP {
            self.missing_texture_ids.push(id);
        } else {
            self.missing_texture_ids_truncated = true;
        }
    }
}

/// 一帧截图的像素副本（**已经**从 GPU 目标读回并归一成 RGBA8 行主序）。
///
/// `from_surface = true` 表示抓的是「真正要上屏的那一帧」（surface 后缓冲），
/// 而不是离屏目标；两者能对齐才说明上屏路径没有格式/视口/通道序问题。
#[derive(Clone, Debug)]
pub struct Capture {
    pub width: u32,
    pub height: u32,
    /// 抓取时的目标格式（surface 通常是 `Bgra8Unorm`）。
    pub format: wgpu::TextureFormat,
    pub from_surface: bool,
    /// RGBA8，行主序，无行填充。
    pub rgba: Vec<u8>,
}

impl Capture {
    /// 像素字节（RGBA8 行主序，无行填充）。
    pub fn bytes(&self) -> &[u8] {
        &self.rgba
    }
}

pub struct CanvasConfig {
    pub width: u32,
    pub height: u32,
    /// 图集边长（2 的幂，逐页）。移动端默认 2048（16 MiB/页 RGBA8），桌面可 4096。
    pub atlas_size: u32,
    /// 图集页数。字形（尤其 MSDF ≥32px 档）单页会满；满页且有「本帧未用」的冷页时整页重置。
    pub atlas_pages: u32,
    /// 独立纹理（图片/立绘/CBG）显存预算，字节。缺省 64 MiB。
    ///
    /// 满预算时按 LRU 淘汰「本帧未使用」的纹理；本帧用过的永不淘汰（宁可暂时超额）。
    pub image_budget_bytes: u64,
    /// 独立纹理选档策略。`Auto` = 按端能力阶梯（BC7→ASTC→ETC2→RGBA8）；
    /// `Force` 只在测试/对拍里用（不被支持的档自动降级）。
    pub texture_policy: images::FormatPolicy,
    /// 强制后端（None = 全部）。
    pub backends: Option<wgpu::Backends>,
    /// 文本排版缓存条目预算（CAP-50 有界 LRU）。
    pub text_layout_budget: usize,
    /// 字形光栅缓存条目预算（CAP-50 有界 LRU）。
    pub text_raster_budget: usize,
    /// 效果外扩掩码缓存条目预算（CAP-50 有界 LRU）。
    pub text_effect_raster_budget: usize,
}

impl CanvasConfig {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            atlas_size: 2048,
            atlas_pages: 2,
            image_budget_bytes: 64 * 1024 * 1024,
            texture_policy: images::FormatPolicy::Auto,
            backends: None,
            text_layout_budget: text_engine::DEFAULT_LAYOUT_BUDGET,
            text_raster_budget: text_engine::DEFAULT_RASTER_BUDGET,
            text_effect_raster_budget: text_engine::DEFAULT_EFFECT_RASTER_BUDGET,
        }
    }
}

pub struct Canvas {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub adapter_info: wgpu::AdapterInfo,
    pub format: wgpu::TextureFormat,
    pub width: u32,
    pub height: u32,

    surface: Option<wgpu::Surface<'static>>,
    surface_cfg: Option<wgpu::SurfaceConfiguration>,
    /// surface 能力位（决定能否从后缓冲直接 `copy_texture_to_buffer` 截图）。
    surface_usages: wgpu::TextureUsages,
    present_mode: wgpu::PresentMode,
    /// 期望最大在途帧数（`RUSERA_WGPU_MAX_LATENCY`，默认 2 = 原值）。
    max_latency: u32,
    offscreen: Option<wgpu::Texture>,
    offscreen_view: Option<wgpu::TextureView>,

    atlas: atlas::Atlas,
    /// 独立纹理（图片 / 立绘 / CBG）。
    images: images::ImageStore,
    pipeline: wgpu::RenderPipeline,
    /// 场景管线：与 [Self::pipeline] 同着色器同布局，只有目标格式不同（`Rgba8UnormSrgb`）。
    /// 后处理开时实例先画进场景纹理，再由 [Self::post] 合成到真目标。
    pipeline_scene: wgpu::RenderPipeline,
    /// LCD RGB 亚像素字形专用管线：片元输出三通道覆盖率，管线以混合常量提供文字色，
    /// 目标逐通道 `dst * (1 - cov)` 衰减（灰度管线做不到逐通道 coverage）。
    pipeline_lcd: wgpu::RenderPipeline,
    pipeline_lcd_scene: wgpu::RenderPipeline,
    /// 后处理链（M4）；参数全 0 时**一次都不会被调用**，走 [Self::render_with_view]。
    post: post::PostChain,
    /// 上屏等比映射（R7）：表面尺寸 ≠ 画布尺寸时先画进画布尺寸的源纹理再 blit。
    presenter: blit::Presenter,
    /// 绑定组布局：图集与独立纹理**共用**（binding 0 = globals、1 = 纹理、2 = 采样器）。
    /// 共用是「一条 pipeline 画所有东西」的前提 —— 换图只是换 bind group，不换管线。
    bind_layout: wgpu::BindGroupLayout,
    globals: wgpu::Buffer,
    /// 颜色矩阵表 group 1 布局 / 存储 buffer / bind group（空表绑 dummy 1-f32）。
    matrix_layout: wgpu::BindGroupLayout,
    matrix_buffer: wgpu::Buffer,
    matrix_group: wgpu::BindGroup,
    /// 当前 matrix_buffer 已容纳的 f32 个数（增长时重建 buffer）。
    matrix_len: usize,
    /// 图集逐页、逐采样档的 bind group：[page][0] = Nearest（位图字形 1:1 命中 texel），
    /// [page][1] = Linear（MSDF 必须双线性，否则距离场量化为阶梯、width 归零成硬边）。
    atlas_groups: Vec<[wgpu::BindGroup; 2]>,
    /// 独立纹理采样器（按 `WrapMode` 三档：Clamp / Repeat / Mirror，全部 Linear + 三线性 mip）。
    /// 与字形的 `Nearest` 分家。`[0]` 同时给图集的 MSDF 页用（线性采样距离场）。
    image_samplers: [wgpu::Sampler; 6],
    inst_buf: wgpu::Buffer,
    inst_cap: u64,

    /// v4 文本引擎：cosmic-text + swash（字体、整形缓存、R8 光栅缓存都在这里）。
    text_engine: text_engine::TextEngine,
    /// 最近一帧每条文本 run 的几何（回传 Kotlin 自由排版命中，见 CONVERGE §1.5）。
    pub last_text_geometry: Vec<text_draw::TextRunGeometry>,

    /// 待写实例（f32 展平），跨帧复用避免反复分配。
    scratch: Vec<f32>,
    /// 命令流引用标记（按 `text_run_count` 复用，每帧 `fill(false)` 不重新分配）。
    scratch_referenced: Vec<bool>,
    /// 持久读回缓冲：尺寸足够即复用同一张 MAP_READ buffer，只有需要更大容量才重建。
    readback: Option<(wgpu::Buffer, u64)>,
    order: Vec<(i16, u32, Queued)>,
    matrix_scratch: Vec<f32>,
    /// Rect 多停点渐变的排序暂存（每帧复用，避免每个渐变块分配两条 Vec）。
    grad_stops: Vec<(f32, [f32; 4])>,
    /// 命令流的组栈（不透明度, 加色, 预乘）：每帧重建，深度通常 < 8，复用避免分配。
    group_stack: Vec<(f32, bool, bool)>,
    /// 本帧的纹理 run（连续同纹理实例段）：每段一次 `set_bind_group` + 一次 draw。
    runs: Vec<Run>,
    /// 下次提交时抓一帧（`request_capture` 置位，`submit_inner` 消费）。
    capture_pending: bool,
    capture: Option<Capture>,
    /// 最近一次 submit 的分段探针（仅 `RUSERA_WGPU_PROBE` 开启时填充；默认全 0）。
    pub last_probe: probe::FrameProbe,
    pub last_stats: FrameStats,
}

/// 实例段引用的纹理槽。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    /// 图集第 page 页、按 linear 选采样档（MSDF 必须双线性，见 atlas_groups）。
    Atlas { page: u32, linear: bool },
    /// 独立纹理 id + 采样档（CAP-42：`point=true` 走最近邻，否则双线性 + 三线性 mip）。
    Image { id: u64, point: bool },
}

/// 一段连续、同纹理的实例区间 `[start, end)`。
#[derive(Clone, Copy, Debug)]
struct Run {
    slot: Slot,
    start: u32,
    end: u32,
    /// `Some(rgb)` = LCD 亚像素字形段；rgb 是混合常量用的文字三分量（忽略 alpha，alpha 走实例色）。
    lcd: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InstKind {
    Quad(u32),
    Rect(u32),
    /// v4 文本段：`text_runs[index]`（§17.6 z 序交错，文本纳入命令流画笔序）。
    Text(u32),
}

/// 排队中的一条绘制：实例引用 + **它出生时所在组**的继承状态。
///
/// 组状态在排队时就落到每条实例上（而不是排序后再查一遍），因为 v1 帧要按 z 重排 ——
/// 重排会把「组边界」打散，只有随实例带走的快照才能在两种顺序下都正确。
#[derive(Clone, Copy, Debug)]
struct Queued {
    kind: InstKind,
    /// 祖先组不透明度的连乘（1.0 = 无组）。
    alpha: f32,
    /// 祖先组里有加色组。
    additive: bool,
    /// 祖先组声明「颜色已预乘」：着色器不再乘 alpha（rgb 原样上屏）。
    premul: bool,
}

enum Target {
    Offscreen(wgpu::TextureView),
    Surface(wgpu::SurfaceTexture, wgpu::TextureView),
    None,
}

/// 命令流展开的组栈配平读数：`underflows == 0 && unclosed == 0` 才是正常帧。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct GroupBalance {
    /// 空组栈上收到 `POP_GROUP` 的次数。
    underflows: u32,
    /// 命令流结束时仍留在组栈上的组数。
    unclosed: u32,
}

impl GroupBalance {
    fn is_balanced(self) -> bool {
        self.underflows == 0 && self.unclosed == 0
    }
}

/// 按画笔序展开 v2+ 命令流：组不透明度/加色/预乘随实例落进 [`Queued`]，
/// TEXT 命令把 `referenced[index]` 置真，空栈 POP 记下溢并忽略（不改变当前状态），
/// 帧末栈里剩余的组数记进 `unclosed`。纯函数式展开，便于单测直接喂命令流。
fn expand_command_stream(
    frame: &Frame,
    order: &mut Vec<(i16, u32, Queued)>,
    group_stack: &mut Vec<(f32, bool, bool)>,
    referenced: &mut [bool],
) -> GroupBalance {
    group_stack.clear();
    let mut alpha = 1.0f32;
    let mut additive = false;
    let mut premul = false;
    let mut underflows = 0u32;
    for i in 0..frame.cmd_count() {
        let c = frame.cmd(i);
        match c.op {
            frame_ir::cmd_op::PUSH_GROUP => {
                group_stack.push((alpha, additive, premul));
                alpha *= f32::from(c.opacity) / 255.0;
                additive |= c.flags & frame_ir::group_flags::ADDITIVE != 0;
                premul |= c.flags & frame_ir::group_flags::SRC_PREMULTIPLIED != 0;
            }
            frame_ir::cmd_op::POP_GROUP => match group_stack.pop() {
                Some((a, add, pm)) => {
                    alpha = a;
                    additive = add;
                    premul = pm;
                }
                None => underflows += 1,
            },
            op => {
                let kind = match op {
                    frame_ir::cmd_op::QUAD => InstKind::Quad(c.index),
                    frame_ir::cmd_op::RECT => InstKind::Rect(c.index),
                    frame_ir::cmd_op::TEXT => {
                        if let Some(seen) = referenced.get_mut(c.index as usize) {
                            *seen = true;
                        }
                        InstKind::Text(c.index)
                    }
                    _ => continue,
                };
                order.push((
                    0,
                    i as u32,
                    Queued {
                        kind,
                        alpha,
                        additive,
                        premul,
                    },
                ));
            }
        }
    }
    GroupBalance {
        underflows,
        unclosed: group_stack.len() as u32,
    }
}

impl Canvas {
    /// 离屏画布（桌面 PoC / 对拍 / 无窗口环境）。
    pub fn headless(cfg: CanvasConfig) -> Result<Self, String> {
        let instance = new_instance(&cfg);
        let adapter = Self::request_adapter(&instance, None)?;
        let info = adapter.get_info();
        let (device, queue) = Self::request_device(&adapter)?;
        let mut this = Self::build(device, queue, info, wgpu::TextureFormat::Rgba8Unorm, cfg)?;
        this.create_offscreen();
        Ok(this)
    }

    /// 窗口画布（桌面 winit）。`target` 必须在 `'static` 句柄上（`Arc<Window>`）。
    pub fn from_window(
        cfg: CanvasConfig,
        target: wgpu::SurfaceTarget<'static>,
    ) -> Result<Self, String> {
        let instance = new_instance(&cfg);
        let surface = instance
            .create_surface(target)
            .map_err(|e| format!("create_surface: {e}"))?;
        Self::from_surface(cfg, &instance, surface)
    }

    /// 从一对 raw-window-handle 建 surface（Android / iOS / 鸿蒙 / 桌面共用这一条入口）。
    ///
    /// **不接管句柄生命周期**：wgpu 只存句柄值，调用方负责在 canvas 存活期间保持底层
    /// window 有效（Android 的 `ANativeWindow_acquire/_release` 在 `crates/android-jni`，
    /// iOS 的 `CAMetalLayer` 由 Swift 壳持有）。句柄为空指针或与当前平台不匹配一律报错。
    pub fn from_raw_handle(
        cfg: CanvasConfig,
        raw_window_handle: wgpu::rwh::RawWindowHandle,
        raw_display_handle: wgpu::rwh::RawDisplayHandle,
    ) -> Result<Self, String> {
        let instance = new_instance(&cfg);
        let target = wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(raw_display_handle),
            raw_window_handle,
        };
        // SAFETY: 调用方按函数 KDoc 保证 —— ① 底层 window/display 句柄非空且与当前平台
        // 匹配；② 在返回的 Canvas 存活期间句柄保持有效（不接管生命周期，释放由调用方负责）；
        // ③ RawWindowHandle/RawDisplayHandle 成对来自同一个仍存活的窗口对象。
        let surface = unsafe { instance.create_surface_unsafe(target) }
            .map_err(|e| format!("create_surface: {e}"))?;
        Self::from_surface(cfg, &instance, surface)
    }

    /// 申请适配器（headless 无兼容 surface；窗口入口传 `Some(&surface)`）。
    fn request_adapter(
        instance: &wgpu::Instance,
        surface: Option<&wgpu::Surface<'static>>,
    ) -> Result<wgpu::Adapter, String> {
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: surface,
            apply_limit_buckets: false,
        }))
        .map_err(|e| format!("request_adapter: {e}"))
    }

    /// 申请画布设备/队列（压缩特性按适配器实际支持裁剪，限制用 downlevel + 适配器分辨率）。
    fn request_device(adapter: &wgpu::Adapter) -> Result<(wgpu::Device, wgpu::Queue), String> {
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("rusera-canvas"),
            required_features: compression_features(adapter),
            required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .map_err(|e| format!("request_device: {e}"))
    }

    /// 已建 surface 后的共用收尾：适配器/设备申请、格式与 present 策略选择、装配 Canvas、
    /// 绑定 surface 并首次 configure。`from_window` 与 `from_raw_handle` 共用这一条路径。
    fn from_surface(
        cfg: CanvasConfig,
        instance: &wgpu::Instance,
        surface: wgpu::Surface<'static>,
    ) -> Result<Self, String> {
        let adapter = Self::request_adapter(instance, Some(&surface))?;
        let info = adapter.get_info();
        let caps = surface.get_capabilities(&adapter);
        let format = pick_surface_format(&caps.formats).ok_or("surface 没有可用格式")?;
        let policy = present_policy_from_env();
        let present_mode = pick_present_mode(policy.requested, &caps);
        let (device, queue) = Self::request_device(&adapter)?;

        let mut this = Self::build(device, queue, info, format, cfg)?;
        this.present_mode = present_mode;
        this.max_latency = policy.max_latency;
        this.surface_usages = caps.usages;
        this.surface = Some(surface);
        this.configure_surface();
        eprintln!(
            "{}",
            format_present_policy_log(policy, &caps.present_modes, present_mode)
        );
        Ok(this)
    }

    fn build(
        device: wgpu::Device,
        queue: wgpu::Queue,
        adapter_info: wgpu::AdapterInfo,
        format: wgpu::TextureFormat,
        cfg: CanvasConfig,
    ) -> Result<Self, String> {
        let atlas = atlas::Atlas::new(&device, cfg.atlas_size, cfg.atlas_pages);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rusera-atlas-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        // 独立纹理（图片/立绘/CBG）走双线性 + 三线性 mip：立绘上屏几乎必然缩放，`Nearest`
        // 会出马赛克、单级 `Linear` 缩小时会闪；字形必须 `Nearest`（1:1 命中 texel 中心，
        // 双线性会把笔画糊掉）—— 两套采样器各归其位。
        //
        // R13：按 `WrapMode` 枚举三档（顺序 = images::wrap_index）。语义（sRGB/Linear）不在这
        // ——它落在纹理格式上，采样器只管环绕与滤波。
        //
        // CAP-42：每档 WrapMode 下再分两套**采样档**（顺序 = wrap*2 + tier）：
        // [0] 双线性 + 三线性 mip（普通立绘/CBG/照片，缩放平滑）；
        // [1] 最近邻 + mip 最近邻（`quad_flags::NEAREST`：像素风 / 1:1 贴图，不糊边）。
        let make_image_sampler = |label: &'static str, mode: wgpu::AddressMode, point: bool| {
            let filter = if point {
                wgpu::FilterMode::Nearest
            } else {
                wgpu::FilterMode::Linear
            };
            let mip = if point {
                wgpu::MipmapFilterMode::Nearest
            } else {
                wgpu::MipmapFilterMode::Linear
            };
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some(label),
                address_mode_u: mode,
                address_mode_v: mode,
                address_mode_w: mode,
                mag_filter: filter,
                min_filter: filter,
                mipmap_filter: mip,
                ..Default::default()
            })
        };
        let mut image_samplers_vec = Vec::with_capacity(6);
        for (mode, suffix) in [
            (wgpu::AddressMode::ClampToEdge, "clamp"),
            (wgpu::AddressMode::Repeat, "repeat"),
            (wgpu::AddressMode::MirrorRepeat, "mirror"),
        ] {
            let (lin, pt): (&'static str, &'static str) = match suffix {
                "clamp" => (
                    "rusera-image-sampler-clamp",
                    "rusera-image-sampler-clamp-point",
                ),
                "repeat" => (
                    "rusera-image-sampler-repeat",
                    "rusera-image-sampler-repeat-point",
                ),
                _ => (
                    "rusera-image-sampler-mirror",
                    "rusera-image-sampler-mirror-point",
                ),
            };
            image_samplers_vec.push(make_image_sampler(lin, mode, false));
            image_samplers_vec.push(make_image_sampler(pt, mode, true));
        }
        let Ok(image_samplers) = <[wgpu::Sampler; 6]>::try_from(image_samplers_vec) else {
            unreachable!("image_samplers 恰好 6 档");
        };
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rusera-bind-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rusera-globals"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // group 1：帧内颜色矩阵表（只读 storage）。空表绑定 1-f32 dummy，避免 0 尺寸 buffer 校验。
        let matrix_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rusera-matrix-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let matrix_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rusera-color-matrices"),
            size: 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let matrix_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rusera-matrix-group"),
            layout: &matrix_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: matrix_buffer.as_entire_binding(),
            }],
        });
        // 图集逐页 × 逐采样档 bind group（globals 不变，只有 sampler/纹理不同）：
        // 位图字形走 Nearest（1:1 命中 texel），MSDF 走 Linear（距离场滤波才是连续函数）。
        let make_group = |view: &wgpu::TextureView, samp: &wgpu::Sampler| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("rusera-atlas-group"),
                layout: &bind_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: globals.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(samp),
                    },
                ],
            })
        };
        let atlas_groups: Vec<[wgpu::BindGroup; 2]> = atlas
            .page_views()
            .into_iter()
            .map(|view| {
                [
                    make_group(&view, &sampler),
                    make_group(&view, &image_samplers[0]),
                ]
            })
            .collect();

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rusera-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rusera-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_layout), Some(&matrix_layout)],
            immediate_size: 0,
        });
        let attrs = [
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 0,
                shader_location: 0,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 16,
                shader_location: 1,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 32,
                shader_location: 2,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Uint32,
                offset: 48,
                shader_location: 3,
            },
            // pad[0]：渐变的**终点 alpha**（0..1）/ MSDF 描边 px，其余 mode 恒 0 —— 预留槽。
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32,
                offset: 52,
                shader_location: 4,
            },
            // pad[1]：**效果打包**（u32，见 push_inst）。MSDF 用低 8 位描边 px、
            // 次 8 位发光 px、bit16 = 加色组；其余 mode 恒 0。全关 = 0 ⇒ 与历史实例字节一致。
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Uint32,
                offset: 56,
                shader_location: 5,
            },
            // FrameIR v2：每实例圆角裁剪盒（画布空间 x0,y0,x1,y1；空盒 = 不裁剪）。
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 64,
                shader_location: 6,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32,
                offset: 80,
                shader_location: 7,
            },
            // pad[2]：绕实例中心旋转弧度（0 = 不旋转）；复用尾部 pad 槽，不扩 stride。
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32,
                offset: 88,
                shader_location: 8,
            },
            // slot 23（offset 92）：颜色矩阵表下标 u32（0xFFFFFFFF = 无矩阵），按位打包。
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Uint32,
                offset: 92,
                shader_location: 9,
            },
        ];
        let premul_blend = wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING;
        let pipeline = instance_pipeline(
            &device,
            &shader,
            &pipeline_layout,
            &attrs,
            format,
            premul_blend,
        );
        // 场景管线：后处理路径把实例画进 sRGB 场景纹理（硬件解码回线性，链内全程线性）。
        let pipeline_scene = instance_pipeline(
            &device,
            &shader,
            &pipeline_layout,
            &attrs,
            post::SCENE_FORMAT,
            premul_blend,
        );
        let lcd_blend = lcd_blend_state();
        let pipeline_lcd = instance_pipeline(
            &device,
            &shader,
            &pipeline_layout,
            &attrs,
            format,
            lcd_blend,
        );
        let pipeline_lcd_scene = instance_pipeline(
            &device,
            &shader,
            &pipeline_layout,
            &attrs,
            post::SCENE_FORMAT,
            lcd_blend,
        );
        let post = post::PostChain::new(&device);

        let inst_cap = 4096u64;
        let inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rusera-instances"),
            size: inst_cap * INST_STRIDE,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let presenter = blit::Presenter::new(&device, format);
        // R13：端能力从**已请求的 device features** 派生（请求过压缩特性 = 适配器支持它）。
        let texture_caps = images::PlatformCaps::from_features(device.features());
        Ok(Self {
            device,
            queue,
            adapter_info,
            format,
            width: cfg.width.max(1),
            height: cfg.height.max(1),
            surface: None,
            surface_cfg: None,
            surface_usages: wgpu::TextureUsages::empty(),
            present_mode: wgpu::PresentMode::Fifo,
            max_latency: DEFAULT_MAX_LATENCY,
            offscreen: None,
            offscreen_view: None,
            atlas,
            images: images::ImageStore::new(
                cfg.image_budget_bytes,
                texture_caps,
                cfg.texture_policy,
            ),
            pipeline,
            pipeline_scene,
            pipeline_lcd,
            pipeline_lcd_scene,
            post,
            // 上屏等比映射（R7）：表面尺寸 ≠ 画布尺寸时才被调用，同尺寸直接画零开销。
            presenter,
            bind_layout,
            globals,
            matrix_layout,
            matrix_buffer,
            matrix_group,
            matrix_len: 1,
            atlas_groups,
            image_samplers,
            inst_buf,
            inst_cap,
            text_engine: {
                let mut te = text_engine::TextEngine::new();
                te.set_cache_budgets(
                    cfg.text_layout_budget,
                    cfg.text_raster_budget,
                    cfg.text_effect_raster_budget,
                );
                te
            },
            last_text_geometry: Vec::new(),
            scratch: Vec::new(),
            scratch_referenced: Vec::new(),
            readback: None,
            order: Vec::new(),
            matrix_scratch: Vec::new(),
            grad_stops: Vec::new(),
            group_stack: Vec::new(),
            runs: Vec::new(),
            capture_pending: false,
            capture: None,
            last_probe: probe::FrameProbe::default(),
            last_stats: FrameStats::default(),
        })
    }

    fn create_offscreen(&mut self) {
        let tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rusera-offscreen"),
            size: wgpu::Extent3d {
                width: self.width.max(1),
                height: self.height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2),
        });
        self.offscreen_view = Some(tex.create_view(&Default::default()));
        self.offscreen = Some(tex);
    }

    fn configure_surface(&mut self) {
        let Some(surface) = self.surface.as_ref() else {
            return;
        };
        let cfg = wgpu::SurfaceConfiguration {
            // `COPY_SRC` 是「桌面截图对拍」的前提：只有后缓冲能拷出来，截图才是**上屏的那一帧**。
            // 能力由 surface 自己报（`caps.usages`），不支持的平台不假装支持 —— 上层据此降级。
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | (self.surface_usages & wgpu::TextureUsages::COPY_SRC),
            format: self.format,
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            width: self.width.max(1),
            height: self.height.max(1),
            desired_maximum_frame_latency: self.max_latency,
            present_mode: self.present_mode,
        };
        surface.configure(&self.device, &cfg);
        self.surface_cfg = Some(cfg);
    }

    /// 表面尺寸变化（旋转/折叠/改窗口）。**只动表面与尺寸相关资源**，不动画布逻辑尺寸：
    /// 画布尺寸的唯一来源是帧头（[Self::sync_canvas_size]），两者不等时上屏走等比映射。
    pub fn resize_surface(&mut self, width: u32, height: u32) {
        let (w, h) = (width.max(1), height.max(1));
        if let Some(cfg) = self.surface_cfg.as_mut() {
            cfg.width = w;
            cfg.height = h;
            let cfg = cfg.clone();
            if let Some(surface) = self.surface.as_ref() {
                surface.configure(&self.device, &cfg);
            }
            return;
        }
        if self.surface.is_none() {
            // 离屏（headless）：它就是渲染目标本身，尺寸即画布尺寸。
            self.offscreen = None;
            self.offscreen_view = None;
            self.width = w;
            self.height = h;
            self.post.invalidate();
            self.create_offscreen();
        }
    }

    /// 兼容入口：旧的「表面与画布同尺寸」语义（宿主还没接帧头尺寸时用它）。
    pub fn resize(&mut self, width: u32, height: u32) {
        self.width = width.max(1);
        self.height = height.max(1);
        self.post.invalidate();
        self.resize_surface(width, height);
    }

    /// 画布逻辑尺寸（= 帧头 `canvas_w/h`，上屏等比映射的源）。
    pub fn canvas_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// 注册字体字节（带外一次；帧内只出现 `font_id`）。
    pub fn register_font(&mut self, family: &str, bytes: Vec<u8>) -> u32 {
        self.text_engine.register_font(family, bytes)
    }

    /// 当前已展平实例数（`u32` 句柄域）；超出即记录错误并返回 `None`，
    /// 不把溢出静默饱和成 `u32::MAX`（否则 run 边界会指到不存在的实例）。
    fn checked_inst_base(&self) -> Option<u32> {
        let n = self.scratch.len() / INST_FLOATS;
        match u32::try_from(n) {
            Ok(v) => Some(v),
            Err(_) => {
                log::error!("instance count {n} exceeds u32::MAX; refusing to emit");
                None
            }
        }
    }

    pub fn has_font(&self, font_id: u32) -> bool {
        self.text_engine.has_font(font_id)
    }

    /// 设后处理参数（bloom / grade / tint / vignette）。全 0 即回到「直画目标」的原路径。
    pub fn set_post(&mut self, fx: post::PostFx) {
        self.post.fx = fx;
    }

    /// 当前后处理参数。
    pub fn post(&self) -> post::PostFx {
        self.post.fx
    }

    /// 换调色 LUT（`n³` 格 RGBA8 行主序；缺省是恒等表）。`grade` 强度调制混合比。
    ///
    /// 尺寸变了会重建纹理：LUT 是会话级资源，不属于逐帧路径。
    pub fn set_lut(&mut self, size: u32, rgba: &[u8]) -> Result<(), String> {
        self.post.set_lut(&self.device, size, rgba)
    }

    /// 加载期资源带：按端能力选档后上传/原地换代（**幂等** —— 同句柄同 `generation`
    /// 直接跳过）。返回 `(上传/重写数, 命中跳过数, 拒收数)`。
    ///
    /// 这是生产的资源入口：帧里只出现句柄，字节只在这里出现一次。缺图时按
    /// `FrameStats::image_misses` 整包重发即可，编码侧不必维护驻留状态。
    pub fn upload_assets(&mut self, bundle: &frame_ir::AssetBundle) -> (u32, u32, u32) {
        let gpu = images::ImageGpu {
            device: &self.device,
            queue: &self.queue,
            layout: &self.bind_layout,
            globals: &self.globals,
            samplers: &self.image_samplers,
        };
        let r = self.images.apply_bundle(&gpu, bundle);
        if r.2 > 0 {
            log::warn!(
                "资源带 {}/{} 条被拒收（预算/格式/元信息）：{}",
                r.2,
                bundle.len(),
                self.images.reject_reasons.join("；")
            );
        }
        r
    }

    /// 加载一张 KTX2（Basis Universal）资源：按本端能力转码后上传。
    ///
    /// 这是阶段 2 之后的**唯一图片资源入口**；`handle` 由资源名/尺寸派生
    /// （`frame_ir::texture_id`），帧里只出现该句柄。同句柄同 `generation` 幂等跳过。
    pub fn upload_ktx2(
        &mut self,
        name: &str,
        handle: u64,
        generation: u32,
        ktx2: &[u8],
        semantic: frame_ir::TexSemantic,
        wrap: frame_ir::WrapMode,
    ) -> Result<bool, String> {
        let gpu = images::ImageGpu {
            device: &self.device,
            queue: &self.queue,
            layout: &self.bind_layout,
            globals: &self.globals,
            samplers: &self.image_samplers,
        };
        self.images.apply_ktx2(
            &gpu,
            images::Ktx2Request {
                name,
                handle,
                generation,
                ktx2,
                semantic,
                wrap,
            },
        )
    }

    /// 运行期注册一张解码好的 RGBA8 位图，按 `handle` 句柄去重：同句柄同尺寸复用纹理、
    /// 只重写像素；尺寸/长度非法或超预算则拒绝驻留（引用它的 quad 记 `image_misses`）。
    ///
    /// 供宿主解码链（GfxBlobStore）直接喂纹理，不必把字节塞进帧上传段；帧里的独立纹理
    /// quad 用同一句柄引用。与 [`upload_assets`] / [`upload_ktx2`] 同一座 `ImageStore`。
    pub fn upload_rgba8(&mut self, handle: u64, width: u32, height: u32, pixels: &[u8]) -> bool {
        let gpu = images::ImageGpu {
            device: &self.device,
            queue: &self.queue,
            layout: &self.bind_layout,
            globals: &self.globals,
            samplers: &self.image_samplers,
        };
        self.images
            .upsert_rgba8(&gpu, handle, width, height, pixels)
    }

    /// 本端纹理能力（压缩档探测结果）。
    pub fn texture_caps(&self) -> images::PlatformCaps {
        self.images.caps()
    }

    /// 独立纹理仓库（诊断 / 测试只读视图）。
    pub fn images(&self) -> &images::ImageStore {
        &self.images
    }

    /// 清空独立纹理的显存驻留（设备重建 / 纹理存储失效的宿主入口）。
    ///
    /// 与合成器配合：宿主应同时调用 `ConsoleFrameComposer::invalidate_gfx_textures()`
    /// （或经 `rusera-desktop` 的 `WindowPump::invalidate_gfx_storage`），下一帧即整幅重传；
    /// 仅清本处而不清合成器时，下一帧 touch 会在此失败并写入 `FrameStats::missing_texture_ids`，
    /// 宿主回灌 `note_missing_textures` 后同样会在再下一帧补齐（有一帧空窗）。
    pub fn clear_images(&mut self) {
        self.images.clear();
    }

    /// 换选档策略（`Auto` 或测试用 `Force`）。已驻留纹理不受影响，下次上传生效。
    pub fn set_texture_policy(&mut self, policy: images::FormatPolicy) {
        self.images.set_policy(policy);
    }

    /// 一行显存账（demo / JNI `imageStats` 用）。
    pub fn image_summary(&self) -> String {
        self.images.describe()
    }

    /// 显存占用读数（独立纹理，含 mip 链）：`(used, peak, base)`。
    pub fn image_bytes(&self) -> (u64, u64, u64) {
        (
            self.images.used_bytes(),
            self.images.peak_bytes(),
            self.images.base_bytes(),
        )
    }

    /// 提交一帧并画到当前目标（不等待 GPU）。
    pub fn submit(&mut self, frame: &Frame) -> FrameStats {
        self.submit_inner(frame, false)
    }

    /// 提交一帧并等待 GPU 完成（计时用）。
    pub fn submit_and_wait(&mut self, frame: &Frame) -> FrameStats {
        self.submit_inner(frame, true)
    }

    /// 把帧内颜色矩阵表（20 f32/条，LE 落位）写入 group 1 存储 buffer；空表保留 dummy 绑定。
    fn sync_matrix_buffer(&mut self, frame: &Frame) {
        let count = frame.color_matrix_count();
        let total_f32 = count * frame_ir::COLOR_MATRIX_FLOATS;
        if total_f32 == 0 {
            return;
        }
        let mut data = std::mem::take(&mut self.matrix_scratch);
        data.clear();
        data.reserve(total_f32.saturating_sub(data.capacity()));
        for i in 0..count {
            data.extend_from_slice(&frame.color_matrix(i));
        }
        let bytes = bytemuck::cast_slice::<f32, u8>(&data);
        if total_f32 > self.matrix_len {
            self.matrix_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("rusera-color-matrices"),
                size: bytes.len() as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.matrix_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("rusera-matrix-group"),
                layout: &self.matrix_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.matrix_buffer.as_entire_binding(),
                }],
            });
            self.matrix_len = total_f32;
        }
        self.queue.write_buffer(&self.matrix_buffer, 0, bytes);
        self.matrix_scratch = data;
    }

    /// 帧首资源阶段：图集块（字形/小图标）+ 独立纹理（图片/立绘/CBG，含 v5 脏补丁）+ 预算淘汰。
    ///
    /// 图集新装箱数写 `FrameStats::glyph_uploads`；独立纹理的上传/触摸/淘汰/补丁计数与
    /// `missing_texture_ids` 直接写入 `stats`。从 `submit_inner` 拆出，渲染/排序逻辑不掺资源账。
    fn upload_frame_resources(&mut self, frame: &Frame, stats: &mut FrameStats) {
        let mut uploads = 0u32;
        let gpu = images::ImageGpu {
            device: &self.device,
            queue: &self.queue,
            layout: &self.bind_layout,
            globals: &self.globals,
            samplers: &self.image_samplers,
        };
        for i in 0..frame.upload_count() {
            let u = frame.upload(i);
            if u.flags & frame_ir::upload_flags::PERSISTENT != 0 {
                // v5 脏补丁：仅当帧确实携带脏矩形段时才把 DIRTY 位解释为「局部补丁」。
                // v4 帧没有脏矩形段（has_dirty()==false），DIRTY 位按普通 PERSISTENT 整幅处理。
                if frame.has_dirty() && u.flags & frame_ir::upload_flags::DIRTY != 0 {
                    let outcome = match frame.dirty_for_upload(i as u32) {
                        Some(r) => {
                            let px = frame.upload_pixels(&u);
                            self.images.patch_rgba8(
                                &self.queue,
                                images::Rgba8Patch {
                                    id: u.id,
                                    tex_w: u.w as u32,
                                    tex_h: u.h as u32,
                                    x: r.x as u32,
                                    y: r.y as u32,
                                    w: r.w as u32,
                                    h: r.h as u32,
                                    pixels: px,
                                },
                            )
                        }
                        None => images::PatchOutcome::Miss,
                    };
                    match outcome {
                        images::PatchOutcome::Applied => stats.image_patches += 1,
                        images::PatchOutcome::Miss => {
                            stats.image_patch_misses += 1;
                            // 补丁没落上：告知编码侧该纹理不可用/需整幅重传。
                            stats.note_missing_texture(u.id);
                        }
                    }
                    continue;
                }
                // 独立纹理：零字节 = 仅触摸（LRU）；带字节 = 上传/重写。
                if u.data_len == 0 {
                    if !self.images.touch(u.id) {
                        // 淘汰回执：编码侧以为已上传（只发 touch），实际纹理已不在存留集。
                        stats.note_missing_texture(u.id);
                    }
                    continue;
                }
                let px = frame.upload_pixels(&u);
                self.images
                    .upsert_rgba8(&gpu, u.id, u.w as u32, u.h as u32, px);
                continue;
            }
            if self.atlas.contains(u.id) {
                continue;
            }
            let px = frame.upload_pixels(&u);
            if self
                .atlas
                .insert(u.id, u.w as u32, u.h as u32, u.format, px)
                .is_some()
            {
                uploads += 1;
            } else {
                stats.atlas_rejected += 1;
            }
        }
        stats.glyph_uploads = uploads;
        // 上传段末尾再收一次预算：这一帧新传的图可能把上一帧的陈旧图挤出预算。
        // 本帧已触摸的永不淘汰，所以「一屏同时要用的图」不会被拆散。
        self.images.evict_to_budget();
        stats.image_uploads = self.images.uploaded;
        stats.image_touched = self.images.touched;
        stats.image_evicted = self.images.evicted;
    }

    /// 一帧提交编排：帧首/资源上传 → 排序 → 实例与文本流 → 缓冲写 → 目标/渲染 → finish。
    fn submit_inner(&mut self, frame: &Frame, wait: bool) -> FrameStats {
        let t0 = Instant::now();
        let probe_on = probe::enabled();
        let mut fp = probe::FrameProbe::default();
        let mut stats = FrameStats::default();

        // 0) 帧首：推进独立纹理的帧号并把陈旧纹理淘汰回预算内
        self.images.begin_frame();
        self.atlas.begin_frame();
        self.sync_matrix_buffer(frame);

        // 1) 上传：图集块（字形/小图标）+ 独立纹理（图片/立绘/CBG）+ 缺失的 SDF 字形
        self.upload_frame_resources(frame, &mut stats);
        if probe_on {
            fp.upload_ns = t0.elapsed().as_nanos() as u64;
        }
        let t_build = if probe_on { Some(Instant::now()) } else { None };

        // 2) 命令流展开/稳定排序 → 3) 展平实例、切纹理 run、文本绘制、sRGB/统计后处理
        self.build_draw_order(frame, &mut stats);
        self.build_instances(frame, &mut stats);
        // 4) 实例/相机缓冲 + 图集合并上传（必须在命令编码前）
        self.upload_prepared_instances(frame);

        if let Some(t) = t_build {
            fp.build_ns = t.elapsed().as_nanos() as u64;
        }
        let t_target = if probe_on { Some(Instant::now()) } else { None };
        let target = self.select_render_target();
        if let Some(t) = t_target {
            fp.target_ns = t.elapsed().as_nanos() as u64;
        }

        stats.cpu_prepare_us = t0.elapsed().as_micros() as u64;
        let t_render = if probe_on { Some(Instant::now()) } else { None };
        self.render_target(&target, frame, &mut stats);
        if let Some(t) = t_render {
            fp.render_ns = t.elapsed().as_nanos() as u64;
        }
        let stats = self.finish_frame(target, stats, wait, &mut fp);
        if probe_on {
            fp.total_ns = t0.elapsed().as_nanos() as u64;
            self.last_probe = fp;
        }
        stats
    }

    /// 阶段 2：v2 命令流直接作为画笔序（含组栈平衡记账），v1 仅按 `(z, 段内序)` 稳定排序。
    fn build_draw_order(&mut self, frame: &Frame, stats: &mut FrameStats) {
        // 2) 实例排序
        //
        // v2（有命令流）：**命令流就是画笔序**，编码侧已按稳定 z 序发好，渲染侧一次排序都不做
        // —— 这是 v2 相对 v1 的净收益（省掉每帧 O(n log n)）。
        // v1（无命令流）：段是分开存的，顺序信息只在 z 里，仍按 `(z, 段内序)` 稳定排序。
        self.order.clear();
        // 引用标记按 run 数跨帧复用：只 resize + 清零，不每帧新建 Vec。
        self.scratch_referenced.clear();
        self.scratch_referenced
            .resize(frame.text_run_count(), false);
        if frame.cmd_count() > 0 {
            let balance = expand_command_stream(
                frame,
                &mut self.order,
                &mut self.group_stack,
                &mut self.scratch_referenced,
            );
            stats.group_underflows = balance.underflows;
            stats.group_unclosed = balance.unclosed;
            if !balance.is_balanced() {
                log::error!(
                    "命令流组栈不配平：空栈 POP {} 次，帧末未闭合 {} 组",
                    balance.underflows,
                    balance.unclosed
                );
            }
        } else {
            for i in 0..frame.quad_count() {
                self.order.push((
                    frame.quad(i).z,
                    i as u32,
                    Queued {
                        kind: InstKind::Quad(i as u32),
                        alpha: 1.0,
                        additive: false,
                        premul: false,
                    },
                ));
            }
            let q_base = frame.quad_count() as u32;
            for i in 0..frame.rect_count() {
                self.order.push((
                    frame.rect(i).z,
                    q_base + i as u32,
                    Queued {
                        kind: InstKind::Rect(i as u32),
                        alpha: 1.0,
                        additive: false,
                        premul: false,
                    },
                ));
            }
            self.order.sort_by_key(|(z, seq, _)| (*z, *seq));
        }
    }

    /// 阶段 3A：按画笔序展平实例并切纹理 run；文本在画笔序位置发射，旧 v4 run 兜底补画。
    fn build_instances(&mut self, frame: &Frame, stats: &mut FrameStats) {
        // 3) 展平实例缓冲 + 切纹理 run
        // run = 一段连续同纹理的实例；换纹理就换 bind group（不换管线）。实例已按画笔序排好，
        // 所以 run 天然是「painter's order 里的连续段」，不需要按纹理重排（重排会破坏顺序）。
        self.scratch.clear();
        self.runs.clear();
        let mut cur_slot: Option<Slot> = None;
        let mut inst_idx = 0u32;
        // 几何回传跨帧复用：take 走旧缓冲（保留容量）再清零，不每帧新建 Vec。
        let mut geometries: Vec<text_draw::TextRunGeometry> =
            std::mem::take(&mut self.last_text_geometry);
        geometries.clear();
        let mut text_report = text_draw::TextDrawReport::default();
        // 排序结果本就在 self.order 里：临时 take 出来直接迭代（不整份拷贝），结束后原缓冲归还。
        let ordered = std::mem::take(&mut self.order);
        for (_, _, queued) in ordered.iter().copied() {
            let mut accounted = false;
            let slot = match queued.kind {
                InstKind::Text(i) => {
                    // 文本 run 在画笔序位置发射；组不透明度/加色/预乘随实例继承，run 记账在函数内完成。
                    let geom = self.emit_text_run(
                        frame,
                        i as usize,
                        text_draw::GroupPaint {
                            alpha: queued.alpha,
                            additive: queued.additive,
                            premul: queued.premul,
                        },
                        &mut text_draw::EmitSink {
                            inst_idx: &mut inst_idx,
                            cur_slot: &mut cur_slot,
                            report: &mut text_report,
                        },
                    );
                    geometries.push(geom);
                    accounted = true;
                    Slot::Atlas {
                        page: 0,
                        linear: false,
                    }
                }
                InstKind::Quad(i) => match self.emit_quad_instance(frame, i, queued, stats) {
                    Some(slot) => slot,
                    None => continue,
                },
                InstKind::Rect(i) => {
                    accounted = self.emit_rect_instance(
                        frame,
                        i as usize,
                        queued,
                        &mut inst_idx,
                        &mut cur_slot,
                    );
                    Slot::Atlas {
                        page: 0,
                        linear: false,
                    }
                }
            };
            // run 记账：同槽续段、异槽开新段（文本 run 已在 emit_text_run 内记账，跳过）。
            if !accounted {
                match self.runs.last_mut() {
                    Some(run) if cur_slot == Some(slot) => {
                        run.end = inst_idx + 1;
                    }
                    _ => {
                        self.runs.push(Run {
                            slot,
                            start: inst_idx,
                            end: inst_idx + 1,
                            lcd: None,
                        });
                        cur_slot = Some(slot);
                    }
                }
                inst_idx += 1;
            }
        }
        self.order = ordered;
        // 命令流未引用的旧 v4 run：命令流之后按 run 序兜底补画（兼容无 TEXT 命令的旧帧）。
        let referenced = std::mem::take(&mut self.scratch_referenced);
        let legacy_report = self.emit_v4_text(frame, &referenced, &mut geometries);
        self.scratch_referenced = referenced;
        text_report.runs += legacy_report.runs;
        text_report.glyphs += legacy_report.glyphs;
        text_report.uploaded += legacy_report.uploaded;
        text_report.effect_runs += legacy_report.effect_runs;
        text_report.effect_fallbacks += legacy_report.effect_fallbacks;
        text_report.no_font |= legacy_report.no_font;
        self.last_text_geometry = geometries;
        stats.glyph_uploads += text_report.uploaded;
        stats.text_runs = text_report.runs;
        stats.effect_runs = text_report.effect_runs;
        stats.effect_fallbacks = text_report.effect_fallbacks;
        if text_report.no_font {
            stats.text_no_font = 1;
        }
        // 只有「后处理关 + 目标是 sRGB」时，实例直接写 sRGB 目标才需要片元先把 sRGB 数字
        // 转线性、交给硬件再编码一次。后处理场景纹理固定 Rgba8Unorm（见 post.rs）：
        // 场景内混合保持 sRGB 数值空间（与旧 Canvas 一致），由后处理着色器在采样时解码。
        if self.post.fx.is_off() && is_srgb_format(self.format) {
            for inst in self.scratch.chunks_exact_mut(INST_FLOATS) {
                inst[14] = f32::from_bits(inst[14].to_bits() | EFFECT_LINEARIZE);
            }
        }
        let inst_bytes = self.scratch.len() as u64 * 4;
        stats.instances = (inst_bytes / INST_STRIDE) as u32;
        stats.instance_bytes = inst_bytes;
    }

    /// Quad（圆角/渐变/独立纹理/图集）压一条实例；独立纹理未驻留返回 `None` 跳过并记缺失。
    fn emit_quad_instance(
        &mut self,
        frame: &Frame,
        i: u32,
        queued: Queued,
        stats: &mut FrameStats,
    ) -> Option<Slot> {
        let inherit = |spec: InstSpec| spec.group(queued.alpha, queued.additive, queued.premul);
        let mut slot = Slot::Atlas {
            page: 0,
            linear: false,
        };
        let q = frame.quad(i as usize);
        // `blend` 字节只对渐变有定义（终点 alpha）；其余模式非零 = 未定义态，
        // 记账而不是静默丢弃（契约锚 Kotlin `FrameIr.kt:692`）。
        let is_gradient = q.flags & frame_ir::quad_flags::GRADIENT != 0;
        let rotate = q.flags & frame_ir::quad_flags::ROTATE != 0 && !is_gradient;
        if !is_gradient && !rotate && q.blend != 0 {
            stats.blend_ignored += 1;
        }
        let rot = if rotate {
            q.blend as f32 * std::f32::consts::TAU / 255.0
        } else {
            0.0
        };
        if q.flags & frame_ir::quad_flags::ROUNDED != 0 {
            // 圆角纯色块：不采样纹理，四角半径走 uv（与渐变共用 uv 槽，互斥）。
            push_inst(
                &mut self.scratch,
                inherit(
                    InstSpec::new(
                        [q.dx, q.dy, q.dw, q.dh],
                        [q.u0, q.v0, q.u1, q.v1],
                        q.color,
                        gmode::ROUNDED,
                    )
                    .rot(rot)
                    .clip(&q.clip),
                ),
            );
        } else if is_gradient {
            // 两停点渐变：不采样纹理，走图集槽（bind group 无所谓，着色器不读）。
            push_inst(
                &mut self.scratch,
                inherit(
                    InstSpec::new(
                        [q.dx, q.dy, q.dw, q.dh],
                        [q.u0, q.v0, q.u1, q.v1],
                        q.color,
                        gmode::GRADIENT,
                    )
                    .extra(q.blend as f32 / 255.0)
                    .clip(&q.clip),
                ),
            );
        } else if q.flags & frame_ir::quad_flags::TEX_STANDALONE != 0 {
            // 独立纹理：不在显存里就跳过（编码侧下一帧带字节重传）。
            if !self.images.touch(q.id) {
                stats.image_misses += 1;
                stats.note_missing_texture(q.id);
                return None;
            }
            slot = Slot::Image {
                id: q.id,
                point: q.flags & frame_ir::quad_flags::NEAREST != 0,
            };
            let (u0, v0, u1, v1) = if q.u0 == 0.0 && q.v0 == 0.0 && q.u1 == 0.0 && q.v1 == 0.0 {
                (0.0, 0.0, 1.0, 1.0)
            } else {
                (q.u0, q.v0, q.u1, q.v1)
            };
            let matrix_slot = match frame.quad_matrix_index(i as usize) {
                frame_ir::MATRIX_INDEX_NONE => 0,
                idx => idx + 1,
            };
            push_inst(
                &mut self.scratch,
                inherit(
                    InstSpec::new(
                        [q.dx, q.dy, q.dw, q.dh],
                        [u0, v0, u1, v1],
                        q.color,
                        gmode::TEXTURE,
                    )
                    .rot(rot)
                    .clip(&q.clip)
                    .matrix_slot(matrix_slot)
                    .uv_clamp(),
                ),
            );
        } else {
            let Some((page, r)) = self.atlas.locate(q.id) else {
                return None;
            };
            slot = Slot::Atlas {
                page,
                linear: matches!(self.atlas.format(q.id), Some(frame_ir::AtlasFormat::Msdf)),
            };
            let (u0, v0, u1, v1) = if q.u0 == 0.0 && q.u1 == 0.0 {
                self.atlas.uv(&r)
            } else {
                (q.u0, q.v0, q.u1, q.v1)
            };
            let matrix_slot = match frame.quad_matrix_index(i as usize) {
                frame_ir::MATRIX_INDEX_NONE => 0,
                idx => idx + 1,
            };
            push_inst(
                &mut self.scratch,
                inherit(
                    InstSpec::new(
                        [q.dx, q.dy, q.dw, q.dh],
                        [u0, v0, u1, v1],
                        q.color,
                        gmode::TEXTURE,
                    )
                    .rot(rot)
                    .clip(&q.clip)
                    .matrix_slot(matrix_slot),
                ),
            );
        }
        Some(slot)
    }

    /// Rect 实心或 R6 多停点渐变：渐变按硬跳点分组逐段压实例并自行续 run，返回是否已记账。
    fn emit_rect_instance(
        &mut self,
        frame: &Frame,
        i: usize,
        queued: Queued,
        inst_idx: &mut u32,
        cur_slot: &mut Option<Slot>,
    ) -> bool {
        let inherit = |spec: InstSpec| spec.group(queued.alpha, queued.additive, queued.premul);
        let mut accounted = false;
        let r = frame.rect(i as usize);
        let g_off = r.gradient_off as usize;
        let g_cnt = r.gradient_count as usize;
        let total_g = frame.header.n_gradients as usize;
        if g_cnt >= 2 && g_off <= total_g && g_cnt <= total_g - g_off {
            // R6 原始线格式：单 Rect + GradientStop 段 + 片元插值。
            // 按停点位置拆成相邻两停点段（与 QUAD_FLAG_GRADIENT 同口径），sRGB 数值空间插值。
            // 停点按位置稳定排序后**按不同位置分组**：同位置多停点形成硬跳变，
            // 左段终点取该位置首个颜色、右段起点取最后一个颜色（此前直接对
            // 排序后的 stops 线性采样，会在重复位置丢掉中间色，例 0/0.5/0.5/1）。
            // 暂存 vec 复用，避免每个渐变块每帧两次分配；停点色写回实例槽按首色偏移，
            // 不再用 chunks_exact_mut(24).last() 线性扫描整条 scratch。
            let mut stops = std::mem::take(&mut self.grad_stops);
            stops.clear();
            stops.extend((0..g_cnt).map(|k| {
                let s = frame.gradient(g_off + k);
                let c = s.color;
                (
                    s.pos.clamp(0.0, 1.0),
                    [
                        ((c >> 16) & 0xFF) as f32 / 255.0,
                        ((c >> 8) & 0xFF) as f32 / 255.0,
                        (c & 0xFF) as f32 / 255.0,
                        ((c >> 24) & 0xFF) as f32 / 255.0,
                    ],
                )
            }));
            stops.sort_by(|a, b| a.0.total_cmp(&b.0));
            let start_idx = *inst_idx;
            {
                let mut emit_segment = |a: f32, b: f32, ca: [f32; 4], cb: [f32; 4]| {
                    if !(b > a) {
                        return;
                    }
                    // 预乘组：停点 RGB 已按各自 alpha 预乘，组不透明度仍要乘进 RGB
                    // （直通组由 fs_main 统一乘最终 a，这里保持直通原值）。
                    let gs = if queued.premul { queued.alpha } else { 1.0 };
                    let ca_rgb = [ca[0] * gs, ca[1] * gs, ca[2] * gs];
                    let cb_rgb = [cb[0] * gs, cb[1] * gs, cb[2] * gs];
                    push_inst(
                        &mut self.scratch,
                        inherit(
                            InstSpec::new(
                                [r.x + a * r.w, r.y, (b - a) * r.w, r.h],
                                [cb_rgb[0], cb_rgb[1], cb_rgb[2], 0.0],
                                0,
                                gmode::GRADIENT,
                            )
                            // 起点色由局部 `start_rgba` 字段随同一次 push_inst 写入
                            // color 槽（本地性能优化：不事后按实例下标扫描回写）。
                            // RGB 已按远端预乘组修复乘入 gs；alpha 由 push_inst ×组不透明度。
                            .start_rgba([ca_rgb[0], ca_rgb[1], ca_rgb[2], ca[3]])
                            .extra(cb[3])
                            .clip(&r.clip),
                        ),
                    );
                    *inst_idx += 1;
                };
                let first_pos = stops[0].0;
                if first_pos > 0.0 {
                    // 首个停点之前按 Canvas 线性渐变的钳位语义保持首色。
                    let c = stops[0].1;
                    emit_segment(0.0, first_pos, c, c);
                }
                let mut i = 0usize;
                while i < stops.len() {
                    let pos = stops[i].0;
                    let mut j = i + 1;
                    while j < stops.len() && stops[j].0 == pos {
                        j += 1;
                    }
                    let last = stops[j - 1].1;
                    if j < stops.len() {
                        let next_pos = stops[j].0;
                        let next_first = stops[j].1;
                        if next_pos > pos {
                            emit_segment(pos, next_pos, last, next_first);
                        }
                    } else if pos < 1.0 {
                        // 末个停点之后保持末色。
                        emit_segment(pos, 1.0, last, last);
                    }
                    i = j;
                }
            }
            self.grad_stops = stops;
            if *inst_idx > start_idx {
                let slot_here = Slot::Atlas {
                    page: 0,
                    linear: false,
                };
                if *cur_slot == Some(slot_here) {
                    if let Some(last) = self.runs.last_mut() {
                        last.end = *inst_idx;
                    }
                } else {
                    self.runs.push(Run {
                        slot: slot_here,
                        start: start_idx,
                        end: *inst_idx,
                        lcd: None,
                    });
                    *cur_slot = Some(slot_here);
                }
            }
            // 停点全重合/越界时可能一个实例都没发；仍标记已处理，避免落到
            // 下方通用 run 记账造出指向 scratch 之外的空 run。
            accounted = true;
        } else {
            push_inst(
                &mut self.scratch,
                inherit(
                    InstSpec::new(
                        [r.x, r.y, r.w, r.h],
                        [0.0, 0.0, 0.0, 0.0],
                        r.color,
                        gmode::SOLID,
                    )
                    .clip(&r.clip),
                ),
            );
        }
        accounted
    }

    /// 阶段 4：按需扩容/写实例缓冲、同步画布与相机全局、合并图集页上传。
    fn upload_prepared_instances(&mut self, frame: &Frame) {
        let inst_bytes = self.scratch.len() as u64 * 4;
        // 4) 写缓冲（按需扩容）
        if inst_bytes > self.inst_cap * INST_STRIDE {
            let need = (inst_bytes * 3 / 2).max(4096 * INST_STRIDE);
            self.inst_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("rusera-instances"),
                size: need,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.inst_cap = need / INST_STRIDE;
        }
        if !self.scratch.is_empty() {
            let bytes = f32_slice_as_bytes(&self.scratch);
            self.queue.write_buffer(&self.inst_buf, 0, bytes);
        }
        // 3.5) 画布几何：渲染目标的尺寸 = **设备尺寸** `viewport × content_scale`（v1 帧里它恰好
        // 等于 canvas_w/h，所以老帧逐像素不变）。逻辑尺寸在任何屏幕上取景一致，DPR 只影响清晰度。
        let (target_w, target_h) = frame.header.device_size();
        self.sync_canvas_size(target_w, target_h);
        let cam = [
            frame.header.cam_l,
            frame.header.cam_t,
            frame.header.cam_r,
            frame.header.cam_b,
        ];
        self.queue
            .write_buffer(&self.globals, 0, f32_slice_as_bytes(&cam));
        // 3.6) 帧内新装箱的字形/图标合并上传；必须在渲染命令编码与提交前完成。
        self.atlas.flush_uploads(&self.device, &self.queue);
    }

    /// 选择渲染目标：离屏视图优先，其次取得 surface 并准备持久源纹理，否则 None。
    fn select_render_target(&mut self) -> Target {
        // 4) 目标：离屏优先，否则 surface（尺寸不等时经 presenter 等比上屏）
        let target = if let Some(v) = self.offscreen_view.clone() {
            Target::Offscreen(v)
        } else if self.surface.is_some() {
            match self.acquire_surface() {
                Some((tex, v)) => {
                    // 窗口场景固定先画进画布尺寸的持久源纹理，再 blit 上屏：
                    // 回读永远走这张源纹理（与离屏 offscreen 同一条路径），不依赖交换链
                    // 后缓冲是否暴露 COPY_SRC，也不受 DPI/表面缩放影响。
                    let want = (self.width, self.height);
                    self.presenter
                        .ensure_source(&self.device, self.format, want);
                    Target::Surface(tex, v)
                }
                None => Target::None,
            }
        } else {
            Target::None
        };
        target
    }

    /// 渲染命令提交：离屏直画；surface 先画入持久源纹理再 blit 上屏。
    fn render_target(&mut self, target: &Target, frame: &Frame, stats: &mut FrameStats) {
        match target {
            Target::Offscreen(view) => self.render_with_view(view, frame, stats),
            Target::Surface(_, view) => {
                // 窗口目标恒先画进画布尺寸的持久源纹理，再由 presenter blit 上屏。
                let Some(src) = self.presenter.source_view().cloned() else {
                    return;
                };
                self.render_with_view(&src, frame, stats);
                let bg = clear_color(frame, is_srgb_format(self.format));
                let mut encoder =
                    self.device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("rusera-present-encoder"),
                        });
                self.presenter.draw(
                    &self.queue,
                    &mut encoder,
                    view,
                    self.surface_cfg
                        .as_ref()
                        .map(|c| (c.width, c.height))
                        .unwrap_or((self.width, self.height)),
                    bg,
                );
                self.queue.submit(Some(encoder.finish()));
            }
            Target::None => {}
        }
    }

    /// 帧尾：截图 → present → 等待 → 统计快照。三条目标路径共用（避免每路各抄一遍）。
    fn finish_frame(
        &mut self,
        target: Target,
        mut stats: FrameStats,
        wait: bool,
        fp: &mut probe::FrameProbe,
    ) -> FrameStats {
        let probe_on = probe::enabled();
        // 截图点必须夹在「画完」与「present」之间：present 之后后缓冲内容即失效。
        if self.capture_pending {
            self.capture_pending = false;
            let t = if probe_on { Some(Instant::now()) } else { None };
            self.capture = self.grab_target(&target, fp);
            if let Some(t) = t {
                fp.capture_ns = t.elapsed().as_nanos() as u64;
            }
        }
        if let Target::Surface(tex, _) = target {
            let t = if probe_on { Some(Instant::now()) } else { None };
            self.queue.present(tex);
            if let Some(t) = t {
                fp.present_ns = t.elapsed().as_nanos() as u64;
            }
        }
        if wait {
            let t1 = Instant::now();
            if let Err(e) = self.device.poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: None,
            }) {
                // 等待失败（超时/后端不支持同步等待/提交号失效）：不伪造成功帧。
                stats.gpu_lost = true;
                log::error!("GPU wait failed (frame completion unverified): {e}");
            }
            let elapsed = t1.elapsed();
            stats.gpu_frame_us = elapsed.as_micros() as u64;
            if probe_on {
                fp.gpu_wait_ns = elapsed.as_nanos() as u64;
            }
        }
        stats.atlas_fill = self.atlas.fill_ratio();
        stats.atlas_pages = self.atlas.page_count() as u32;
        stats.image_bytes = self.images.used_bytes();
        stats.image_base_bytes = self.images.base_bytes();
        stats.image_peak_bytes = self.images.peak_bytes();
        stats.image_formats = self.images.format_counts();
        stats.image_fallbacks = self.images.fallbacks;
        self.last_stats = stats.clone();
        stats
    }

    fn acquire_surface(&mut self) -> Option<(wgpu::SurfaceTexture, wgpu::TextureView)> {
        let mut acquired = self.surface.as_ref().and_then(acquire_one);
        if acquired.is_none() {
            self.configure_surface();
            acquired = self.surface.as_ref().and_then(acquire_one);
        }
        acquired
    }

    /// 画布逻辑尺寸换代：尺寸相关资源（后处理链、离屏纹理）作废，等下次用到时重建。
    fn sync_canvas_size(&mut self, w: u32, h: u32) {
        let (w, h) = (w.max(1), h.max(1));
        if (w, h) == (self.width, self.height) {
            return;
        }
        self.width = w;
        self.height = h;
        self.post.invalidate();
        if self.offscreen.is_some() {
            self.offscreen = None;
            self.offscreen_view = None;
            self.create_offscreen();
        }
    }

    /// 抓当前提交目标的内容。窗口目标回读持久场景源纹理（与离屏同路径）；源纹理尚未
    /// 建出（首次提交前）时返回 `None`。
    fn grab_target(&mut self, target: &Target, fp: &mut probe::FrameProbe) -> Option<Capture> {
        match target {
            Target::Offscreen(_) => {
                let tex = self.offscreen.clone()?;
                let format = self.format;
                let (w, h) = (self.width, self.height);
                self.read_texture(&tex, format, w, h, false, fp)
                    .map_err(|e| log::error!("capture readback failed: {e}"))
                    .ok()
            }
            Target::Surface(_, _) => self.readback_source(fp),
            Target::None => None,
        }
    }

    /// 回读窗口持久场景源纹理（画布尺寸）。源纹理未建出时返回 `None`。
    fn readback_source(&mut self, fp: &mut probe::FrameProbe) -> Option<Capture> {
        let tex = self.presenter.source_texture()?.clone();
        let (w, h) = self.presenter.source_size()?;
        let format = self.format;
        self.read_texture(&tex, format, w, h, true, fp)
            .map_err(|e| log::error!("source readback failed: {e}"))
            .ok()
    }

    /// 回读当前场景帧（不触发新提交）：离屏读 `offscreen`，窗口读持久场景源纹理。
    ///
    /// 与 `--shot` 离屏终帧走同一条 `read_texture` 归一化路径；调用方拿到的就是
    /// 刚画进场景、即将上屏的那一帧像素副本。
    pub fn capture_scene(&mut self) -> Option<Capture> {
        let mut fp = probe::FrameProbe::default();
        if self.offscreen_view.is_some() {
            let tex = self.offscreen.clone()?;
            let format = self.format;
            let (w, h) = (self.width, self.height);
            self.read_texture(&tex, format, w, h, false, &mut fp)
                .map_err(|e| log::error!("scene readback failed: {e}"))
                .ok()
        } else {
            self.readback_source(&mut fp)
        }
    }

    fn render_with_view(
        &mut self,
        view: &wgpu::TextureView,
        frame: &Frame,
        stats: &mut FrameStats,
    ) {
        let direct_srgb = self.post.fx.is_off() && is_srgb_format(self.format);
        let bg = clear_color(frame, direct_srgb);
        if self.post.fx.is_off() {
            // 后处理全关：原路径照旧，一像素不多一步 —— 逐字节与 M3 相同。
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("rusera-encoder"),
                });
            let scene = SceneDraw {
                pipeline: &self.pipeline,
                pipeline_lcd: &self.pipeline_lcd,
                inst_buf: &self.inst_buf,
                runs: &self.runs,
                atlas_groups: &self.atlas_groups,
                images: &self.images,
                matrix_group: &self.matrix_group,
                instances: stats.instances,
            };
            draw_instances(
                &scene,
                &mut encoder,
                DrawTarget {
                    view,
                    clear: bg,
                    linearize_lcd: direct_srgb,
                },
                stats,
            );
            self.queue.submit(Some(encoder.finish()));
            return;
        }
        // 后处理开：场景 → bloom → grade/tint/vignette → 目标。
        let Self {
            ref device,
            ref queue,
            ref inst_buf,
            ref runs,
            ref atlas_groups,
            ref images,
            ref matrix_group,
            ref pipeline_scene,
            ref pipeline_lcd_scene,
            ref mut post,
            width,
            height,
            format,
            ..
        } = *self;
        let instances = stats.instances;
        let final_bg = clear_color(frame, is_srgb_format(format));
        post.render(
            device,
            queue,
            post::PostTarget {
                view,
                width,
                height,
                format,
                bg: final_bg,
            },
            |encoder, scene_view| {
                let scene = SceneDraw {
                    pipeline: pipeline_scene,
                    pipeline_lcd: pipeline_lcd_scene,
                    inst_buf,
                    runs,
                    atlas_groups,
                    images,
                    matrix_group,
                    instances,
                };
                draw_instances(
                    &scene,
                    encoder,
                    DrawTarget {
                        view: scene_view,
                        clear: bg,
                        linearize_lcd: false,
                    },
                    stats,
                );
            },
        );
    }

    /// 请求在下一次提交时抓一帧（截图 / 对拍取证）。只对**紧接着的那一次** `submit` 生效。
    pub fn request_capture(&mut self) {
        self.capture_pending = true;
    }

    /// 取走上一帧抓到的画面；未抓则 `None`（_pending 已消费，不会重复返回）。
    pub fn take_capture(&mut self) -> Option<Capture> {
        self.capture.take()
    }

    /// 读回当前离屏目标（RGBA8，行主序）。仅 headless 有效。
    pub fn read_pixels(&mut self) -> Vec<u8> {
        let Some(tex) = self.offscreen.clone() else {
            return Vec::new();
        };
        let format = self.format;
        let (w, h) = (self.width, self.height);
        self.read_texture(&tex, format, w, h, false, &mut probe::FrameProbe::default())
            .map(|c| c.rgba)
            .unwrap_or_else(|e| {
                log::error!("read_pixels failed: {e}");
                Vec::new()
            })
    }

    /// CAP-00 诊断/测试：显式回读「刚画进 presenter.source 的场景纹理」为紧凑 RGBA8
    /// （宽 = `presented_source_size().0`、高 = `.1`，行主序）。surface 档在 Android 上同样可用
    /// —— 它经 `copy_texture_to_buffer` + map 读回离屏源纹理，不依赖交换链后缓冲暴露 COPY_SRC。
    ///
    /// 只在显式诊断调用时做 GPU 同步等待；生产 `submit` 每帧路径一个字节都不碰它。
    pub fn read_presented_source_rgba(&mut self) -> Vec<u8> {
        let mut fp = probe::FrameProbe::default();
        if let Some(tex) = self.offscreen.clone() {
            let format = self.format;
            let (w, h) = (self.width, self.height);
            return self
                .read_texture(&tex, format, w, h, false, &mut fp)
                .map(|c| c.rgba)
                .unwrap_or_else(|e| {
                    log::error!("presented source readback failed: {e}");
                    Vec::new()
                });
        }
        self.readback_source(&mut fp)
            .map(|c| c.rgba)
            .unwrap_or_default()
    }

    /// CAP-00 诊断：`read_presented_source_rgba()` 返回缓冲的 `(width, height)`。
    /// 离屏档 = 画布尺寸；surface 档 = presenter 源纹理尺寸（未提交过帧前为 `None`）。
    pub fn presented_source_size(&self) -> Option<(u32, u32)> {
        if self.offscreen.is_some() {
            return Some((self.width, self.height));
        }
        self.presenter.source_size()
    }

    /// 把任意纹理读回成 RGBA8 行主序（去行填充 + BGRA→RGBA）。
    ///
    /// 读回缓冲是会话级、按需增长的持久 `MAP_READ` buffer；`map_async` 回调、`poll` 与
    /// `get_mapped_range` 的每一处失败都带原始原因返回 `Err`，绝不 `expect`/`let _ =` 吞掉。
    fn read_texture(
        &mut self,
        tex: &wgpu::Texture,
        format: wgpu::TextureFormat,
        w: u32,
        h: u32,
        from_surface: bool,
        fp: &mut probe::FrameProbe,
    ) -> Result<Capture, String> {
        let probe_on = probe::enabled();
        let t_all = if probe_on { Some(Instant::now()) } else { None };
        let bpp = 4u32;
        let unpadded = w * bpp;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded = unpadded.div_ceil(align) * align;
        let needed = u64::from(padded) * u64::from(h);
        // 读回缓冲跨帧复用：容量够就不重建（截图/诊断路径不再每帧分配一张 GPU buffer）。
        let buf = match &self.readback {
            Some((buf, cap)) if *cap >= needed => buf.clone(),
            _ => {
                let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("rusera-readback"),
                    size: needed.max(align as u64),
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                });
                self.readback = Some((buf.clone(), needed.max(align as u64)));
                buf
            }
        };
        let mut enc = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("rusera-readback-enc"),
            });
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(enc.finish()));
        if let Some(t) = t_all {
            fp.capture_copy_ns = t.elapsed().as_nanos() as u64;
        }
        let t_wait = if probe_on { Some(Instant::now()) } else { None };
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        if let Err(e) = self.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        }) {
            return Err(format!("readback poll(Wait) failed: {e}"));
        }
        let mapped = match rx.recv() {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(format!("readback map_async failed: {e}")),
            Err(e) => Err(format!("readback map callback channel closed: {e}")),
        };
        if let Err(e) = mapped {
            return Err(e);
        }
        if let Some(t) = t_wait {
            fp.capture_wait_ns = t.elapsed().as_nanos() as u64;
        }
        let t_swizzle = if probe_on { Some(Instant::now()) } else { None };
        let data = match slice.get_mapped_range() {
            Ok(d) => d,
            Err(e) => {
                buf.unmap();
                return Err(format!("readback get_mapped_range failed: {e}"));
            }
        };
        let mut out = Vec::with_capacity((unpadded * h) as usize);
        // 通道序按目标格式归一：surface 在 Windows/Vulkan 上普遍是 BGRA，离屏是 RGBA。
        // 不归一就会出现「截图看着对、逐像素对拍全红」的假红（R/B 互换，max 可达 200+）。
        let swap_rb = matches!(
            format,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
        );
        for row in 0..h {
            let start = (row * padded) as usize;
            let row_bytes = &data[start..start + unpadded as usize];
            if swap_rb {
                for px in row_bytes.chunks(4) {
                    out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                }
            } else {
                out.extend_from_slice(row_bytes);
            }
        }
        drop(data);
        buf.unmap();
        if let Some(t) = t_swizzle {
            fp.capture_swizzle_ns = t.elapsed().as_nanos() as u64;
        }
        Ok(Capture {
            width: w,
            height: h,
            format,
            from_surface,
            rgba: out,
        })
    }

    pub fn adapter_summary(&self) -> String {
        format!(
            "{:?} / {} ({}) format={:?} present={:?}",
            self.adapter_info.backend,
            self.adapter_info.name,
            self.adapter_info.driver,
            self.format,
            self.present_mode
        )
    }
}

/// 帧头底色 → wgpu 清屏色。
///
/// `linearize = true` 时把 sRGB 数字底色的 rgb 转成线性，供 sRGB 目标（硬件会再编码一次）
/// 清屏后得到与底色一致的实际像素；清屏 alpha 不参与 gamma，保持原值。
fn clear_color(frame: &Frame, linearize: bool) -> wgpu::Color {
    let bg = frame.header.bg_color;
    let ch = |v: u32| {
        let c = f64::from(v & 0xFF) / 255.0;
        if linearize {
            srgb_to_linear(c)
        } else {
            c
        }
    };
    wgpu::Color {
        r: ch(bg >> 16),
        g: ch(bg >> 8),
        b: ch(bg),
        a: ((bg >> 24) & 0xFF) as f64 / 255.0,
    }
}

/// 把一个实例管线建到指定目标格式（主管线 = 目标格式；场景管线 = [post::SCENE_FORMAT]）。
fn instance_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    attrs: &[wgpu::VertexAttribute],
    format: wgpu::TextureFormat,
    blend: wgpu::BlendState,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("rusera-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: INST_STRIDE,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: attrs,
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            polygon_mode: wgpu::PolygonMode::Fill,
            unclipped_depth: false,
            conservative: false,
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(blend),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// LCD 亚像素管线的混合方程：颜色因子用 `Constant`（文字色）+ `OneMinusSrc`
/// （片元输出覆盖率），即 `dst.rgb * (1 - cov.rgb) + color.rgb * cov.rgb`；
/// alpha = `cov_a + dst.a*(1-cov_a)`。管线其余状态与主实例管线共用
/// [`instance_pipeline`]，只有这份混合状态不同。
fn lcd_blend_state() -> wgpu::BlendState {
    wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Constant,
            dst_factor: wgpu::BlendFactor::OneMinusSrc,
            operation: wgpu::BlendOperation::Add,
        },
        alpha: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        },
    }
}

/// 把 ARGB 的文字 RGB 转成 LCD 混合常量（仅目标/场景为 sRGB 时需线性化）。
fn lcd_blend_color(rgb: u32, linearize: bool) -> wgpu::Color {
    let ch = |v: u32| {
        let c = (v & 0xFF) as f64 / 255.0;
        if linearize {
            srgb_to_linear(c)
        } else {
            c
        }
    };
    wgpu::Color {
        r: ch(rgb >> 16),
        g: ch(rgb >> 8),
        b: ch(rgb),
        a: 1.0,
    }
}

/// 一帧实例落笔的只读资源束：管线、实例缓冲、run 表、图集绑定组、独立纹理与矩阵表。
#[derive(Clone, Copy)]
struct SceneDraw<'a> {
    pipeline: &'a wgpu::RenderPipeline,
    pipeline_lcd: &'a wgpu::RenderPipeline,
    inst_buf: &'a wgpu::Buffer,
    runs: &'a [Run],
    atlas_groups: &'a [[wgpu::BindGroup; 2]],
    images: &'a images::ImageStore,
    matrix_group: &'a wgpu::BindGroup,
    instances: u32,
}

/// 一次落笔的目标与清屏参数。
#[derive(Clone, Copy)]
struct DrawTarget<'a> {
    view: &'a wgpu::TextureView,
    clear: wgpu::Color,
    linearize_lcd: bool,
}

/// 一帧的实例落笔（清屏 + 逐 run 换 bind group + draw）。两条路径（直画 / 场景纹理）共用。
fn draw_instances(
    scene: &SceneDraw<'_>,
    encoder: &mut wgpu::CommandEncoder,
    target: DrawTarget<'_>,
    stats: &mut FrameStats,
) {
    let SceneDraw {
        pipeline,
        pipeline_lcd,
        inst_buf,
        runs,
        atlas_groups,
        images,
        matrix_group,
        instances,
    } = *scene;
    let DrawTarget {
        view,
        clear,
        linearize_lcd,
    } = target;
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("rusera-pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(clear),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    if instances == 0 {
        return;
    }
    pass.set_pipeline(pipeline);
    pass.set_vertex_buffer(0, inst_buf.slice(..));
    pass.set_bind_group(1, matrix_group, &[]);
    let mut lcd_active = false;
    for run in runs {
        let group = match run.slot {
            Slot::Atlas { page, linear } => atlas_groups
                .get(page as usize)
                .map(|g| &g[usize::from(linear)]),
            Slot::Image { id, point } => images.bind_group_for(id, point),
        };
        let Some(group) = group else {
            // 纹理在记账与录制之间被淘汰（理论上不可达：本帧用过的永不淘汰）。
            continue;
        };
        let is_lcd = run.lcd.is_some();
        if is_lcd != lcd_active {
            pass.set_pipeline(if is_lcd { pipeline_lcd } else { pipeline });
            lcd_active = is_lcd;
        }
        if let Some(rgb) = run.lcd {
            pass.set_blend_constant(lcd_blend_color(rgb, linearize_lcd));
        }
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..6, run.start..run.end);
        stats.draw_calls += 1;
    }
}

fn acquire_one(surface: &wgpu::Surface<'_>) -> Option<(wgpu::SurfaceTexture, wgpu::TextureView)> {
    match surface.get_current_texture() {
        wgpu::CurrentSurfaceTexture::Success(tex)
        | wgpu::CurrentSurfaceTexture::Suboptimal(tex) => {
            let v = tex.texture.create_view(&Default::default());
            Some((tex, v))
        }
        _ => None,
    }
}

fn new_instance(cfg: &CanvasConfig) -> wgpu::Instance {
    let backends = cfg
        .backends
        .or_else(wgpu::Backends::from_env)
        .unwrap_or(wgpu::Backends::all());
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = backends;
    wgpu::Instance::new(desc)
}

/// 允许请求的纹理压缩特性（有哪个就请求哪个；请求成功 = 本端真能用）。
const COMPRESSION_FEATURES: wgpu::Features = wgpu::Features::TEXTURE_COMPRESSION_BC
    .union(wgpu::Features::TEXTURE_COMPRESSION_ETC2)
    .union(wgpu::Features::TEXTURE_COMPRESSION_ASTC);

/// 只请求本机支持的压缩特性：R13 的端内选档靠它（`device.features()` 即能力真源）。
fn compression_features(adapter: &wgpu::Adapter) -> wgpu::Features {
    adapter.features() & COMPRESSION_FEATURES
}

/// 期望最大在途帧数缺省值（与 canvas 原值 `desired_maximum_frame_latency: 2` 一致）。
const DEFAULT_MAX_LATENCY: u32 = 2;

/// `RUSERA_WGPU_PRESENT_MODE` / `RUSERA_WGPU_MAX_LATENCY` 解析结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PresentPolicy {
    /// `None` = 未设置 / 空 / `auto` / `autovsync`：走原默认选择（零变化）；
    /// `Some` = 显式请求的模式（按 surface capabilities 校验/回退）。
    requested: Option<wgpu::PresentMode>,
    max_latency: u32,
}

fn present_mode_name(mode: wgpu::PresentMode) -> &'static str {
    match mode {
        wgpu::PresentMode::AutoVsync => "AutoVsync",
        wgpu::PresentMode::AutoNoVsync => "AutoNoVsync",
        wgpu::PresentMode::Fifo => "Fifo",
        wgpu::PresentMode::FifoRelaxed => "FifoRelaxed",
        wgpu::PresentMode::Immediate => "Immediate",
        wgpu::PresentMode::Mailbox => "Mailbox",
    }
}

/// 纯解析：非法值回退默认并把原因收进 warnings（由调用方写 stderr），不 panic。
fn parse_present_policy(
    mode_raw: Option<&str>,
    latency_raw: Option<&str>,
) -> (PresentPolicy, Vec<String>) {
    let mut warnings = Vec::new();
    let mode_text = mode_raw.map(str::trim).unwrap_or("");
    let requested = match mode_text.to_ascii_lowercase().as_str() {
        "" | "auto" | "autovsync" => None,
        "autonovsync" => Some(wgpu::PresentMode::AutoNoVsync),
        "fifo" => Some(wgpu::PresentMode::Fifo),
        "fiforelaxed" => Some(wgpu::PresentMode::FifoRelaxed),
        "immediate" => Some(wgpu::PresentMode::Immediate),
        "mailbox" => Some(wgpu::PresentMode::Mailbox),
        _ => {
            warnings.push(format!(
                "RUSERA_WGPU_PRESENT_MODE='{mode_text}' 非法（允许 auto|autovsync|autonovsync|\
                 fifo|fiforelaxed|immediate|mailbox），回退默认 AutoVsync 选择"
            ));
            None
        }
    };
    let latency_text = latency_raw.map(str::trim).unwrap_or("");
    let max_latency = if latency_text.is_empty() {
        DEFAULT_MAX_LATENCY
    } else {
        match latency_text.parse::<u32>() {
            Ok(n) if (1..=3).contains(&n) => n,
            _ => {
                warnings.push(format!(
                    "RUSERA_WGPU_MAX_LATENCY='{latency_text}' 非法（允许 1..3），回退 {DEFAULT_MAX_LATENCY}"
                ));
                DEFAULT_MAX_LATENCY
            }
        }
    };
    (
        PresentPolicy {
            requested,
            max_latency,
        },
        warnings,
    )
}

fn present_policy_from_env() -> PresentPolicy {
    let mode = std::env::var("RUSERA_WGPU_PRESENT_MODE").ok();
    let latency = std::env::var("RUSERA_WGPU_MAX_LATENCY").ok();
    let (policy, warnings) = parse_present_policy(mode.as_deref(), latency.as_deref());
    for warning in &warnings {
        eprintln!("[canvas] warning: {warning}");
    }
    policy
}

/// 纯选择：`None` 走原默认（AutoVsync → Fifo → 首个），保证零 env 默认零变化；
/// 显式请求的 Auto 模式恒可用（wgpu 自己回退）；其余不在 caps 里回退 AutoVsync。
fn pick_present_mode_from_list(
    requested: Option<wgpu::PresentMode>,
    available: &[wgpu::PresentMode],
) -> wgpu::PresentMode {
    match requested {
        None => {
            if available.contains(&wgpu::PresentMode::AutoVsync) {
                wgpu::PresentMode::AutoVsync
            } else if available.contains(&wgpu::PresentMode::Fifo) {
                wgpu::PresentMode::Fifo
            } else {
                *available.first().unwrap_or(&wgpu::PresentMode::Fifo)
            }
        }
        Some(mode @ (wgpu::PresentMode::AutoVsync | wgpu::PresentMode::AutoNoVsync)) => mode,
        Some(mode) if available.contains(&mode) => mode,
        Some(_) => wgpu::PresentMode::AutoVsync,
    }
}

fn pick_present_mode(
    requested: Option<wgpu::PresentMode>,
    caps: &wgpu::SurfaceCapabilities,
) -> wgpu::PresentMode {
    pick_present_mode_from_list(requested, &caps.present_modes)
}

fn format_present_policy_log(
    policy: PresentPolicy,
    available: &[wgpu::PresentMode],
    resolved: wgpu::PresentMode,
) -> String {
    let requested = policy.requested.map(present_mode_name).unwrap_or("default");
    let fallback = matches!(policy.requested, Some(mode) if mode != resolved);
    let caps = available
        .iter()
        .map(|mode| present_mode_name(*mode))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "[canvas] present_mode={} max_latency={} requested={} caps_fallback={} caps=[{}]",
        present_mode_name(resolved),
        policy.max_latency,
        requested,
        if fallback { "yes" } else { "no" },
        caps,
    )
}

#[cfg(test)]
mod present_policy_tests {
    use super::*;
    use wgpu::PresentMode;

    const DXGI_NO_TEARING: &[PresentMode] = &[PresentMode::Mailbox, PresentMode::Fifo];
    const DXGI_TEARING: &[PresentMode] = &[
        PresentMode::Mailbox,
        PresentMode::Fifo,
        PresentMode::Immediate,
    ];

    #[test]
    fn default_env_policy_is_unchanged() {
        let (policy, warnings) = parse_present_policy(None, None);
        assert_eq!(policy.requested, None);
        assert_eq!(policy.max_latency, 2);
        assert!(warnings.is_empty());
    }

    #[test]
    fn auto_and_autovsync_tokens_mean_default() {
        for raw in ["", "  ", "auto", "AUTO", " autovsync "] {
            let (policy, warnings) = parse_present_policy(Some(raw), Some("  "));
            assert_eq!(policy.requested, None, "raw={raw:?}");
            assert_eq!(policy.max_latency, 2);
            assert!(warnings.is_empty(), "raw={raw:?}");
        }
    }

    #[test]
    fn explicit_modes_parse_case_insensitively() {
        for (raw, expect) in [
            ("immediate", PresentMode::Immediate),
            ("FIFO", PresentMode::Fifo),
            (" fifoRelaxed ", PresentMode::FifoRelaxed),
            ("AutoNoVsync", PresentMode::AutoNoVsync),
            ("mailbox", PresentMode::Mailbox),
        ] {
            let (policy, warnings) = parse_present_policy(Some(raw), None);
            assert_eq!(policy.requested, Some(expect), "raw={raw:?}");
            assert_eq!(policy.max_latency, 2);
            assert!(warnings.is_empty(), "raw={raw:?}");
        }
    }

    #[test]
    fn invalid_mode_falls_back_to_default_with_warning() {
        let (policy, warnings) = parse_present_policy(Some("triple"), None);
        assert_eq!(policy.requested, None);
        assert_eq!(policy.max_latency, 2);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("RUSERA_WGPU_PRESENT_MODE='triple'"));
        assert!(warnings[0].contains("回退"));
    }

    #[test]
    fn latency_accepts_one_to_three() {
        for n in ["1", "2", "3", " 2 "] {
            let (policy, warnings) = parse_present_policy(Some("immediate"), Some(n));
            assert_eq!(policy.max_latency, n.trim().parse::<u32>().unwrap());
            assert_eq!(policy.requested, Some(PresentMode::Immediate));
            assert!(warnings.is_empty(), "n={n:?}");
        }
    }

    #[test]
    fn latency_rejects_bad_values_and_falls_back_to_two() {
        for raw in ["0", "4", "-1", "abc", "1.5"] {
            let (policy, warnings) = parse_present_policy(None, Some(raw));
            assert_eq!(policy.max_latency, 2, "raw={raw:?}");
            assert_eq!(warnings.len(), 1, "raw={raw:?}");
            assert!(warnings[0].contains("RUSERA_WGPU_MAX_LATENCY"));
        }
    }

    #[test]
    fn invalid_both_vars_surface_two_warnings() {
        let (policy, warnings) = parse_present_policy(Some("nope"), Some("9"));
        assert_eq!(policy.requested, None);
        assert_eq!(policy.max_latency, 2);
        assert_eq!(warnings.len(), 2);
    }

    #[test]
    fn default_selection_keeps_legacy_preference() {
        // 默认路径必须与旧 pick_present_mode 完全一致：DXGI caps（无 AutoVsync）→ Fifo。
        assert_eq!(
            pick_present_mode_from_list(None, DXGI_TEARING),
            PresentMode::Fifo
        );
        assert_eq!(
            pick_present_mode_from_list(None, &[PresentMode::AutoVsync, PresentMode::Fifo]),
            PresentMode::AutoVsync
        );
        assert_eq!(pick_present_mode_from_list(None, &[]), PresentMode::Fifo);
    }

    #[test]
    fn explicit_supported_mode_is_used() {
        assert_eq!(
            pick_present_mode_from_list(Some(PresentMode::Immediate), DXGI_TEARING),
            PresentMode::Immediate
        );
        assert_eq!(
            pick_present_mode_from_list(Some(PresentMode::Mailbox), DXGI_NO_TEARING),
            PresentMode::Mailbox
        );
        assert_eq!(
            pick_present_mode_from_list(Some(PresentMode::Fifo), DXGI_TEARING),
            PresentMode::Fifo
        );
    }

    #[test]
    fn explicit_unsupported_mode_falls_back_to_auto_vsync() {
        // 旧系统不支持 tearing：Immediate 不在 caps → 回退 AutoVsync。
        assert_eq!(
            pick_present_mode_from_list(Some(PresentMode::Immediate), DXGI_NO_TEARING),
            PresentMode::AutoVsync
        );
        assert_eq!(
            pick_present_mode_from_list(Some(PresentMode::FifoRelaxed), DXGI_TEARING),
            PresentMode::AutoVsync
        );
    }

    #[test]
    fn explicit_auto_modes_are_always_accepted() {
        assert_eq!(
            pick_present_mode_from_list(Some(PresentMode::AutoNoVsync), &[]),
            PresentMode::AutoNoVsync
        );
        assert_eq!(
            pick_present_mode_from_list(Some(PresentMode::AutoVsync), &[]),
            PresentMode::AutoVsync
        );
    }

    #[test]
    fn log_line_reports_resolved_values_and_fallback() {
        let (policy, _) = parse_present_policy(Some("immediate"), Some("1"));
        let resolved = pick_present_mode_from_list(policy.requested, DXGI_TEARING);
        let line = format_present_policy_log(policy, DXGI_TEARING, resolved);
        assert!(line.contains("present_mode=Immediate"));
        assert!(line.contains("max_latency=1"));
        assert!(line.contains("requested=Immediate"));
        assert!(line.contains("caps_fallback=no"));
        assert!(line.contains("caps=[Mailbox,Fifo,Immediate]"));

        let (fallback_policy, _) = parse_present_policy(Some("immediate"), None);
        let fallback_resolved =
            pick_present_mode_from_list(fallback_policy.requested, DXGI_NO_TEARING);
        let fallback_line =
            format_present_policy_log(fallback_policy, DXGI_NO_TEARING, fallback_resolved);
        assert!(fallback_line.contains("present_mode=AutoVsync"));
        assert!(fallback_line.contains("requested=Immediate"));
        assert!(fallback_line.contains("caps_fallback=yes"));
    }

    #[test]
    fn log_line_default_reports_legacy_fifo() {
        let (policy, _) = parse_present_policy(None, None);
        let resolved = pick_present_mode_from_list(policy.requested, DXGI_TEARING);
        let line = format_present_policy_log(policy, DXGI_TEARING, resolved);
        assert!(line.contains("present_mode=Fifo"));
        assert!(line.contains("max_latency=2"));
        assert!(line.contains("requested=default"));
        assert!(line.contains("caps_fallback=no"));
    }
}

/// 一条 GPU 实例的全部输入（24 槽 = [`INST_STRIDE`]）。
///
/// 参数从「函数位置参数」变成结构体，是因为 v2 追加了 clip/组状态后位置参数到了 10 个 ——
/// 位置参数一多，`0, 0.0` 这种尾巴就没人分得清谁是谁，而写错一个槽只有逐像素对拍能抓到。
#[derive(Clone, Copy, Debug)]
struct InstSpec {
    rect: [f32; 4],
    uv: [f32; 4],
    color: u32,
    mode: u8,
    /// 渐变终点 alpha（其余 mode 恒 0）。
    extra: f32,
    /// 渐变的**起点色**：直通 f32 `[r, g, b, a]`（停点 8 位色采样后的浮点插值值）。
    /// 非渐变实例为 `None`，走 `color` 的 ARGB 八位量化路径；渐变起点允许浮点值，
    /// 由结构化字段承载而不是 `push_inst` 之后按浮点下标回写缓冲。
    start_rgba: Option<[f32; 4]>,
    /// MSDF 效果打包：低 8 位描边 px、次 8 位发光 px；bit16 = 加色组。
    effects: u32,
    /// 圆角裁剪盒（画布空间 `x0,y0,x1,y1`；空盒 = 不裁剪）。
    clip: [f32; 4],
    /// 圆角半径（px）。
    clip_r: f32,
    /// 绕实例中心旋转弧度（0 = 不旋转）。
    rot: f32,
    /// 组不透明度（0..1），乘进颜色 alpha；1.0 = 无组。
    alpha: f32,
    /// 所在组是否加色。
    additive: bool,
    /// 所在组是否声明「颜色已预乘」（着色器不再乘 alpha）。
    premul: bool,
    /// true = 独立纹理 quad：把采样 UV 钳在源子矩形内部半纹素处。
    uv_clamp: bool,
    /// 颜色矩阵槽位：`0` = 无矩阵；`N>0` = 矩阵表下标 `N-1`（1 基，避免默认槽写 NaN 位模式）。
    matrix_slot: u32,
}

impl InstSpec {
    fn new(rect: [f32; 4], uv: [f32; 4], color: u32, mode: u8) -> Self {
        Self {
            rect,
            uv,
            color,
            mode,
            extra: 0.0,
            start_rgba: None,
            effects: 0,
            clip: [0.0; 4],
            clip_r: 0.0,
            rot: 0.0,
            alpha: 1.0,
            additive: false,
            premul: false,
            uv_clamp: false,
            matrix_slot: 0,
        }
    }

    fn extra(mut self, extra: f32) -> Self {
        self.extra = extra;
        self
    }

    /// 渐变的浮点起点色 `[r, g, b, a]`；`a` 与 `color.a` 同口径再乘组不透明度。
    fn start_rgba(mut self, rgba: [f32; 4]) -> Self {
        self.start_rgba = Some(rgba);
        self
    }

    fn rot(mut self, rot: f32) -> Self {
        self.rot = rot;
        self
    }

    /// 挂上实例自带的圆角裁剪（FrameIR v2 的每实例 clip，编码侧已与祖先组求交）。
    fn clip(mut self, clip: &frame_ir::Clip) -> Self {
        self.clip = [clip.x0, clip.y0, clip.x1, clip.y1];
        self.clip_r = clip.radius;
        self
    }

    /// 挂上所在组的继承状态（不透明度 / 加色 / 已预乘）。
    fn group(mut self, alpha: f32, additive: bool, premul: bool) -> Self {
        self.alpha = alpha;
        // extra 是渐变终点 alpha；与起点同乘组不透明度，避免半透明组终点回到 1.0。
        self.extra *= alpha;
        self.additive = additive;
        self.premul = premul;
        self
    }

    /// 独立源子矩形采样开启 UV clamp（仅独立纹理 quad）。
    fn uv_clamp(mut self) -> Self {
        self.uv_clamp = true;
        self
    }

    /// 挂上帧内颜色矩阵槽位（`0` = 无矩阵；`N>0` = 矩阵表下标 `N-1`）。
    fn matrix_slot(mut self, slot: u32) -> Self {
        self.matrix_slot = slot;
        self
    }
}

/// 追加一个实例（24 个 4 B 槽 = 96 B）。
///
/// 实例宽高不再是顶点属性：`size = rect.zw` 由顶点着色器直接取（单一来源，少一个属性）。
fn push_inst(out: &mut Vec<f32>, s: InstSpec) {
    out.extend_from_slice(&s.rect);
    out.extend_from_slice(&s.uv);
    let a = ((s.color >> 24) & 0xFF) as f32 / 255.0 * s.alpha;
    // 直通组由着色器统一乘最终 a（含组不透明度）；预乘组跳过那次乘法，因此组不透明度
    // 必须在进缓冲前先乘进 RGB（形状 alpha 由着色器按模式补乘）。
    let gscale = if s.premul { s.alpha } else { 1.0 };
    let r = ((s.color >> 16) & 0xFF) as f32 / 255.0 * gscale;
    let g = ((s.color >> 8) & 0xFF) as f32 / 255.0 * gscale;
    let b = (s.color & 0xFF) as f32 / 255.0 * gscale;
    // 颜色保持**直通 alpha**（rgb 不预乘，着色器统一乘最终 a）；组不透明度只乘进 a，
    // 于是「整组半透明」和「每个 quad 自己半透明」走同一条代码路径。
    if let Some(c) = s.start_rgba {
        // 渐变起点：浮点直通色。RGB 由调用方按远端预乘修复预缩放（预乘组×组不透明度），
        // 此处与 ARGB 路径同口径把组不透明度乘进 alpha（不再事后扫描 scratch 回写槽位）。
        out.extend_from_slice(&[c[0], c[1], c[2], c[3] * s.alpha]);
    } else {
        out.extend_from_slice(&[r, g, b, a]);
    }
    // mode 是 Uint32 顶点属性（attrs[3]），必须按**位模式**写进 f32 槽位。
    // 曾经写成 `mode as f32`（1.0f = 0x3F800000）⇒ 着色器读到的 u32 不是 1，
    // TEXTURE 分支永远进不去，RGBA 字形整块按 SOLID 铺满 —— 只有逐像素对拍能抓到。
    out.push(f32::from_bits(s.mode as u32));
    out.push(s.extra);
    let effects = s.effects
        | if s.additive { EFFECT_ADDITIVE } else { 0 }
        | if s.premul { EFFECT_PREMUL } else { 0 }
        | if s.uv_clamp { EFFECT_UV_CLAMP } else { 0 };
    out.push(f32::from_bits(effects));
    // clip 是 Float32x4 顶点属性，必须在 16 B 边界（offset 64）⇒ 59..64 之间有 4 B 洞。
    out.push(0.0);
    out.extend_from_slice(&s.clip);
    out.push(s.clip_r);
    out.push(0.0); // slot 21 pad（offset 84）
    out.push(s.rot); // slot 22
                     // slot 23（offset 92）：颜色矩阵槽位，按 u32 位打包进 f32 槽位（0 = 无矩阵）。
    out.push(f32::from_bits(s.matrix_slot));
}

fn f32_slice_as_bytes(v: &[f32]) -> &[u8] {
    bytemuck::cast_slice::<f32, u8>(v)
}

#[cfg(test)]
mod inst_layout_tests {
    use super::*;

    /// 实例 = 24 个 4 B 槽：rect 4 + uv 4 + color 4 + mode 1 + extra 1 + effects 1
    /// + 对齐洞 1 + clip 4 + clip_r 1 + pad 3。效果全关、clip 空时追加槽全为 0。
    #[test]
    fn push_inst_layout_and_all_off_bytes() {
        let mut out = Vec::new();
        push_inst(
            &mut out,
            InstSpec::new(
                [1.0, 2.0, 3.0, 4.0],
                [0.0, 0.0, 1.0, 1.0],
                0xFFFF_FFFF,
                gmode::MSDF,
            ),
        );
        assert_eq!(INST_STRIDE, 96);
        assert_eq!(out.len() as u64 * 4, INST_STRIDE);
        assert_eq!(out[12].to_bits(), gmode::MSDF as u32);
        assert_eq!(out[13], 0.0, "extra 全关为 0");
        assert_eq!(out[14].to_bits(), 0, "effects 全关为 0");
        assert_eq!(out[15], 0.0, "clip 的 16 B 对齐洞恒 0");
        assert_eq!(&out[16..20], &[0.0, 0.0, 0.0, 0.0], "clip 空盒");
        assert_eq!(out[20], 0.0, "clip_r 全关为 0");
        assert_eq!(
            &out[21..24],
            &[0.0, 0.0, 0.0],
            "slot21 pad=0、slot22 rot=0（无旋转）、slot23 matrix=0（无矩阵）"
        );
        assert_eq!(out[3], 4.0, "rect.zw 承载实例宽高（顶点着色器取 size）");
    }

    /// 组状态与实例裁剪落在正确的槽位：alpha 乘进 color.a、加色置 effects.bit16、
    /// 预乘置 effects.bit17、clip 四元组与半径进 16..20 槽。
    #[test]
    fn group_alpha_additive_and_clip_land_in_their_slots() {
        let mut out = Vec::new();
        let clip = frame_ir::Clip::new(2.0, 3.0, 10.0, 20.0, 4.0);
        push_inst(
            &mut out,
            InstSpec::new([0.0; 4], [0.0; 4], 0x80FF_0000, gmode::SOLID)
                .clip(&clip)
                .group(0.5, true, true),
        );
        let a = 0x80 as f32 / 255.0 * 0.5;
        assert!(
            (out[11] - a).abs() < 1e-6,
            "color.a = 源 alpha × 组不透明度"
        );
        // 预乘组跳过着色器的 a 乘法，组不透明度必须在打包期先乘进 RGB；形状 alpha
        // （覆盖度 / 纹理 alpha / 圆角覆盖率）由着色器按模式补乘。
        assert!((out[8] - 0.5).abs() < 1e-6, "预乘组的组不透明度乘进 rgb");
        assert_eq!(out[14].to_bits(), EFFECT_ADDITIVE | EFFECT_PREMUL);
        assert_eq!(&out[16..20], &[2.0, 3.0, 10.0, 20.0]);
        assert_eq!(out[20], 4.0);
    }

    /// 效果打包口径（真实调用 `push_inst`）：低 2 个效果位由组状态写入 effects 槽
    /// （bit16 加色、bit17 预乘），其余位全 0。旧测试只断言测试内自算的局部变量，
    /// 已换成对产品输出的位模式断言。
    #[test]
    fn effects_pack_additive_and_premul_bits_from_group_state() {
        let mut out = Vec::new();
        push_inst(
            &mut out,
            InstSpec::new([0.0; 4], [0.0; 4], 0xFFFF_FFFF, gmode::COVERAGE)
                .group(0.5, true, false)
                .start_rgba([0.1, 0.2, 0.3, 0.4]),
        );
        assert_eq!(out[14].to_bits(), EFFECT_ADDITIVE, "only additive bit set");
        assert_eq!(
            out[14].to_bits() & 0xFFFF,
            0,
            "low outline/glow bytes are not invented"
        );
        assert_eq!(out.len(), INST_FLOATS);
        let mut out = Vec::new();
        push_inst(
            &mut out,
            InstSpec::new([0.0; 4], [0.0; 4], 0xFFFF_FFFF, gmode::COVERAGE).group(0.5, false, true),
        );
        assert_eq!(out[14].to_bits(), EFFECT_PREMUL);
        assert_eq!(out.len(), INST_FLOATS);
    }

    /// 渐变起点色由 `InstSpec::start_rgba` 字段承载：浮点值原样进 color 槽，
    /// alpha 同乘组不透明度，且不改变实例长度（无事后按浮点下标回写）。
    #[test]
    fn gradient_start_rgba_keeps_float_values_and_scales_alpha() {
        let mut out = Vec::new();
        push_inst(
            &mut out,
            InstSpec::new([0.0; 4], [0.0; 4], 0, gmode::GRADIENT)
                .start_rgba([0.25, 0.5, 0.75, 0.6])
                .extra(1.0)
                .group(0.5, false, false),
        );
        assert_eq!(out.len(), INST_FLOATS);
        assert_eq!(&out[8..11], &[0.25, 0.5, 0.75]);
        assert!(
            (out[11] - 0.3).abs() < 1e-6,
            "alpha = start alpha × group alpha"
        );
        assert!(
            (out[13] - 0.5).abs() < 1e-6,
            "end alpha shares group opacity"
        );
    }

    #[test]
    fn group_opacity_scales_both_gradient_stop_alphas() {
        let mut out = Vec::new();
        push_inst(
            &mut out,
            InstSpec::new([0.0; 4], [0.0; 4], 0x80FF_0000, gmode::GRADIENT)
                .extra(1.0)
                .group(0.5, false, false),
        );
        assert!((out[11] - (0x80 as f32 / 255.0 * 0.5)).abs() < 1e-6);
        assert!(
            (out[13] - 0.5).abs() < 1e-6,
            "gradient end alpha must share group opacity"
        );
    }

    /// 组栈下溢不再静默：解码器接受「最终深度为 0 但中途空栈 POP」的命令流时，
    /// 展开函数必须记 `underflows=1` 并继续按当前状态发射后续绘制；配平帧读数为 0/0。
    #[test]
    fn command_stream_group_underflow_is_counted_not_silently_ignored() {
        use frame_ir::{cmd_op, FrameBuilder, RectInst, CMD_SIZE};
        let mut b = FrameBuilder::new(8, 8);
        b.begin_layer(128, 0);
        b.rect(RectInst::solid(0.0, 0.0, 1.0, 1.0, 0xFFFF_FFFF));
        b.end_layer();
        b.begin_layer(255, 0);
        b.end_layer();
        let mut bytes = b.encode();
        let start = bytes.len() - 5 * CMD_SIZE;
        // 原始命令 [PUSH, RECT, POP, PUSH, POP] → [POP, RECT, PUSH, RECT, POP]
        // （最终深度 0，但第一条 POP 发生在空栈上）。
        bytes[start] = cmd_op::POP_GROUP;
        bytes[start + 2 * CMD_SIZE] = cmd_op::PUSH_GROUP;
        bytes[start + 3 * CMD_SIZE] = cmd_op::RECT;
        bytes[start + 3 * CMD_SIZE + 4..start + 3 * CMD_SIZE + 8]
            .copy_from_slice(&0u32.to_le_bytes());
        let f = Frame::decode(&bytes).expect("final depth is balanced");
        let mut order = Vec::new();
        let mut stack = Vec::new();
        let mut referenced = Vec::new();
        let bal = expand_command_stream(&f, &mut order, &mut stack, &mut referenced);
        assert_eq!(
            bal,
            GroupBalance {
                underflows: 1,
                unclosed: 0
            }
        );
        assert!(!bal.is_balanced());
        assert_eq!(
            order.len(),
            2,
            "both RECT draws still ordered after underflow"
        );

        let mut b2 = FrameBuilder::new(8, 8);
        b2.begin_layer(128, 0);
        b2.rect(RectInst::solid(0.0, 0.0, 1.0, 1.0, 0xFFFF_FFFF));
        b2.end_layer();
        let bytes2 = b2.encode();
        let f2 = Frame::decode(&bytes2).unwrap();
        let mut order = Vec::new();
        let mut stack = Vec::new();
        let mut referenced = Vec::new();
        let bal = expand_command_stream(&f2, &mut order, &mut stack, &mut referenced);
        assert_eq!(bal, GroupBalance::default(), "balanced stream reports 0/0");
        assert!(bal.is_balanced());
        assert!((order[0].2.alpha - 128.0 / 255.0).abs() < 1e-6);
    }
}
