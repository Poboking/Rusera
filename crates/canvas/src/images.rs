//! 独立纹理仓库（R13）：**句柄键控** + 端内格式选档 + 压缩 mip 链 + 显存账。
//!
//! ## 数据流
//!
//! ```text
//! 资源名 ──(frame_ir::texture_id)──▶ 句柄 u64 ──▶ ImageStore 条目 ──▶ wgpu 纹理
//!                 ▲                                    ▲
//!        AssetBundle（加载期，带外）              FrameIR quad.id（每帧）
//! ```
//!
//! 上传、换代、LRU 全部以句柄为键；帧里只出现句柄，不出现字节。同一个句柄重复投递
//! 同一 `generation` 是**幂等**的（直接跳过），所以编码侧不必维护「传没传过」的状态 ——
//! 缺图时按 `FrameStats::image_misses` 整包重发即可。
//!
//! ## 端内选档
//!
//! 存储类阶梯 [`FORMAT_LADDER`] = BC7 → ASTC 4×4 → ETC2 RGBA8 → RGBA8，按
//! [`PlatformCaps`] 逐项过滤：桌面 D3D/Metal/Vulkan 走 BC7，移动端（无 BC）走 ASTC，
//! GLES 老机走 ETC2，全都不支持才回落到 `Rgba8Unorm`。
//!
//! 资源以 **KTX2 + Basis Universal（UASTC 4×4）** 离线打包；加载期按本端能力用
//! `imgio::ktx2` 转码到目标块格式，端内不再保留自研编码器。缺档时转码到 RGBA8，
//! 这是转码而非解码，`image_fallbacks` 同时记录「目标档不可用」的次数。
//!
//! ## sRGB 与 clamp 是语义，不是格式
//!
//! 资源只声明 [`TexSemantic`]（Linear / Srgb）与 [`WrapMode`]；具体 `wgpu::TextureFormat`
//! 由 `(存储类, 语义)` 查表得出，采样器由 `wrap` 选。块载荷与语义正交 ⇒ 一份数据两种语义。
//!
//! ## 显存账
//!
//! `bytes` 是**整条 mip 链**按块布局算出的真实字节（RGBA8 4 B/texel、BC7/ASTC 1 B/texel、
//! ETC2 RGBA8 1 B/texel，逐级 2×2 递减，最小 1 块）。预算/LRU/`FrameStats` 全用这一个数，
//! 不再有「按 base 层估」的口径漂移。

use std::borrow::Cow;
use std::collections::HashMap;

use frame_ir::{
    asset_level_dims, asset_mip_levels, asset_upload_bytes, asset_writable_levels, AssetBundle,
    AssetEntry, TexFormat, TexSemantic, WrapMode,
};

/// 存储类优先级：质量/位宽比从高到低；最后一项是无损兜底。
pub const FORMAT_LADDER: [TexFormat; 4] = [
    TexFormat::Bc7,
    TexFormat::Astc4x4,
    TexFormat::Etc2Rgba8,
    TexFormat::Rgba8,
];

/// 存储类 → imgio 块格式（**只用非 sRGB 变体**，语义由 wgpu 视图格式承担）。
pub fn imgio_format(format: TexFormat) -> imgio::Format {
    match format {
        TexFormat::Rgba8 => imgio::Format::Rgba8Unorm,
        TexFormat::Bc7 => imgio::Format::Bc7Unorm,
        TexFormat::Etc2Rgba8 => imgio::Format::Etc2Rgba,
        TexFormat::Astc4x4 => imgio::Format::Astc(imgio::AstcBlock::B4x4, imgio::AstcKind::Unorm),
    }
}

/// 本端能力（从 `wgpu::Features` 派生；请求过哪些压缩特性就代表适配器支持哪些）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlatformCaps {
    pub bc: bool,
    pub astc: bool,
    pub etc2: bool,
}

impl PlatformCaps {
    pub fn from_features(f: wgpu::Features) -> Self {
        Self {
            bc: f.contains(wgpu::Features::TEXTURE_COMPRESSION_BC),
            astc: f.contains(wgpu::Features::TEXTURE_COMPRESSION_ASTC),
            etc2: f.contains(wgpu::Features::TEXTURE_COMPRESSION_ETC2),
        }
    }

    pub fn supports(&self, format: TexFormat) -> bool {
        match format {
            TexFormat::Rgba8 => true,
            TexFormat::Bc7 => self.bc,
            TexFormat::Astc4x4 => self.astc,
            TexFormat::Etc2Rgba8 => self.etc2,
        }
    }

    /// 本端首选档（阶梯过滤）。
    pub fn pick(&self) -> TexFormat {
        FORMAT_LADDER
            .into_iter()
            .find(|f| self.supports(*f))
            .unwrap_or(TexFormat::Rgba8)
    }

    pub fn describe(&self) -> String {
        format!(
            "bc7={} astc={} etc2={} → {}",
            self.bc,
            self.astc,
            self.etc2,
            match self.pick() {
                TexFormat::Bc7 => "bc7",
                TexFormat::Astc4x4 => "astc4x4",
                TexFormat::Etc2Rgba8 => "etc2-rgba8",
                TexFormat::Rgba8 => "rgba8(fallback)",
            }
        )
    }
}

/// 选档策略：`Auto` 按能力阶梯；`Force` 只在测试/对拍里用（不被支持的档自动降级）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FormatPolicy {
    #[default]
    Auto,
    Force(TexFormat),
}

impl FormatPolicy {
    /// 策略 × 能力 ⇒ 目标存储类（**一定**是本端能建的格式）。
    pub fn resolve(self, caps: PlatformCaps) -> TexFormat {
        match self {
            Self::Auto => caps.pick(),
            Self::Force(f) if caps.supports(f) => f,
            Self::Force(_) => caps.pick(),
        }
    }
}

/// 一张独立纹理 + 它自己的 bind group（binding 1 = 本纹理，0/2 与图集共用）。
struct ImageTex {
    /// 资源名（诊断用；句柄是唯一键）。
    name: String,
    width: u32,
    height: u32,
    /// 存储类（决定块布局与字节账）。
    storage: TexFormat,
    /// 落到显存的真实格式（含 sRGB 位）。
    format: wgpu::TextureFormat,
    semantic: TexSemantic,
    wrap: WrapMode,
    levels: u32,
    /// 保住纹理句柄：同句柄同尺寸换代要 `write_texture` 回同一张纹理。
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    /// CAP-42：同一张纹理的「最近邻」采样档 bind group（`quad_flags::NEAREST` 时换绑）。
    bind_group_point: wgpu::BindGroup,
    /// 整条 mip 链的显存字节。
    bytes: u64,
    /// base 一层字节（压缩比读数用）。
    base_bytes: u64,
    /// 资源代号：同句柄同尺寸、像素换代时自增；相同即跳过重写。
    generation: u32,
    /// 是因为缺档而解码回落的（统计用）。
    decoded: bool,
    last_used: u64,
    /// base 层被 v5 脏补丁改过、派生 mip 链尚未重建（采样 >0 级可能读到旧像素）。
    mip_stale: bool,
    /// RGBA8 条目的 CPU 侧预乘 base 副本（仅多级 mip 时保留）：v5 脏补丁合入的依据（CAP-40）。
    cpu_base: Option<Vec<u8>>,
    /// RGBA8 多级 mip 的 CPU 侧影子链（`[0]` 对应 level 1，末级对应 `levels-1`）。
    /// 与 GPU 高层同源同步：脏补丁按受影响矩形逐级增量重算/上传，避免整链重建；
    /// 仅当条目是多级 RGBA8 时存在（与 `cpu_base` 同生同灭）。
    cpu_mips: Option<Vec<Vec<u8>>>,
    /// RGBA8 条目 base 像素内容哈希：`upsert_rgba8` 同内容早退，避免每帧重复建 mip/上传。
    content_hash: u64,
}

/// 同句柄纹理的幂等跳过键：除代号/尺寸/存储类外，语义与环绕模式变化也必须重建。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TextureInstallKey {
    generation: u32,
    width: u32,
    height: u32,
    storage: TexFormat,
    semantic: TexSemantic,
    wrap: WrapMode,
}

fn texture_install_key(
    generation: u32,
    width: u32,
    height: u32,
    storage: TexFormat,
    semantic: TexSemantic,
    wrap: WrapMode,
) -> TextureInstallKey {
    TextureInstallKey {
        generation,
        width,
        height,
        storage,
        semantic,
        wrap,
    }
}

fn resident_texture_matches(resident: TexShape, requested: TexShape) -> bool {
    resident == requested
}

/// 内容指纹（FNV-1a 64）：只用于同内容早退，碰撞时还有 `cpu_base` 逐字节复核兜底。
fn hash64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// v5 脏矩形补丁的结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatchOutcome {
    /// 已写入 base 层（generation/字节账不变，mip 链置 stale）。
    Applied,
    /// 目标纹理缺失 / 全尺寸不符 / 存储类不是 `Rgba8` / 补丁越界 / 像素长度不符：
    /// 未写任何像素，未新建纹理。
    Miss,
}

const PATCHED_HASH_UNKNOWN: u64 = u64::MAX;

/// 一次资源安装的规格（`levels[0]` = base）。
struct Install<'a> {
    handle: u64,
    name: &'a str,
    width: u32,
    height: u32,
    semantic: TexSemantic,
    wrap: WrapMode,
    generation: u32,
    storage: TexFormat,
    decoded: bool,
    levels: Vec<(u32, u32, &'a [u8])>,
}

/// 一次图像安装/重写所需的设备端上下文：把 `device/queue/layout/globals/samplers`
/// 五个句柄束成单一参数对象，避免每个方法重复五个 GPU 句柄。
#[derive(Clone, Copy)]
pub struct ImageGpu<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub layout: &'a wgpu::BindGroupLayout,
    pub globals: &'a wgpu::Buffer,
    pub samplers: &'a [wgpu::Sampler; 6],
}

/// KTX2 上传请求（资源名 + 句柄/代次 + 字节 + 语义/环绕）。
pub struct Ktx2Request<'a> {
    pub name: &'a str,
    pub handle: u64,
    pub generation: u32,
    pub ktx2: &'a [u8],
    pub semantic: TexSemantic,
    pub wrap: WrapMode,
}

/// RGBA8 脏矩形补丁请求（只改 base 层对应子矩形）。
pub struct Rgba8Patch<'a> {
    pub id: u64,
    pub tex_w: u32,
    pub tex_h: u32,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub pixels: &'a [u8],
}

/// 一张已驻留纹理的规格快照（用于复用判等；比较即全字段相等）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TexShape {
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    wrap: WrapMode,
    semantic: TexSemantic,
    levels: u32,
}

#[derive(Default)]
pub struct ImageStore {
    entries: HashMap<u64, ImageTex>,
    used_bytes: u64,
    peak_bytes: u64,
    budget_bytes: u64,
    /// 帧号（每 `begin_frame` +1）。0 = 尚未开始任何帧。
    frame: u64,
    caps: PlatformCaps,
    policy: FormatPolicy,
    /// 诊断计数（每帧在 `begin_frame` 归零）。
    pub uploaded: u32,
    pub touched: u32,
    pub evicted: u64,
    pub rejected: u64,
    /// 最近拒收原因（保留顺序，最多 32 条；begin_frame 归零时清空）。
    pub reject_reasons: Vec<String>,
    /// 因本端缺档而「解码回 RGBA8」的条目数（**会话累计**：能力事实，不按帧归零）。
    pub fallbacks: u32,
}

impl ImageStore {
    pub fn new(budget_bytes: u64, caps: PlatformCaps, policy: FormatPolicy) -> Self {
        Self {
            budget_bytes,
            caps,
            policy,
            ..Default::default()
        }
    }

    fn record_reject(&mut self, reason: impl Into<String>) {
        self.rejected += 1;
        if self.reject_reasons.len() == 32 {
            self.reject_reasons.remove(0);
        }
        self.reject_reasons.push(reason.into());
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn used_bytes(&self) -> u64 {
        self.used_bytes
    }

    pub fn peak_bytes(&self) -> u64 {
        self.peak_bytes
    }

    pub fn budget_bytes(&self) -> u64 {
        self.budget_bytes
    }

    pub fn caps(&self) -> PlatformCaps {
        self.caps
    }

    pub fn policy(&self) -> FormatPolicy {
        self.policy
    }

    pub fn set_policy(&mut self, policy: FormatPolicy) {
        self.policy = policy;
    }

    pub fn contains(&self, id: u64) -> bool {
        self.entries.contains_key(&id)
    }

    /// base 层字节合计（压缩比读数：`used_bytes / base_bytes` 的倒数关系见 README）。
    pub fn base_bytes(&self) -> u64 {
        self.entries.values().map(|e| e.base_bytes).sum()
    }

    /// 各存储类驻留张数，顺序 = [`FORMAT_LADDER`] 反序（Rgba8, Etc2, Astc, Bc7）。
    pub fn format_counts(&self) -> [u32; 4] {
        let mut out = [0u32; 4];
        for e in self.entries.values() {
            out[match e.storage {
                TexFormat::Rgba8 => 0,
                TexFormat::Etc2Rgba8 => 1,
                TexFormat::Astc4x4 => 2,
                TexFormat::Bc7 => 3,
            }] += 1;
        }
        out
    }

    /// 帧首：推进帧号、归零计数、把陈旧纹理淘汰回预算内。
    pub fn begin_frame(&mut self) {
        self.frame += 1;
        self.uploaded = 0;
        self.touched = 0;
        self.evicted = 0;
        self.rejected = 0;
        self.reject_reasons.clear();
        self.evict_to_budget();
    }

    /// 丢弃全部独立纹理驻留（设备重建 / 显存存储清空入口）。已用显存记账归零，
    /// `peak_bytes` 保留历史峰值诊断；之后引用这些 id 的 touch 会返回 false 并由
    /// canvas 写入 `FrameStats::missing_texture_ids`，宿主回灌后重新整幅上传。
    pub fn clear(&mut self) {
        self.entries.clear();
        self.used_bytes = 0;
    }

    /// 淘汰「本帧尚未使用」的纹理直到落回预算；本帧用过的永不淘汰。
    pub fn evict_to_budget(&mut self) {
        if self.used_bytes <= self.budget_bytes {
            return;
        }
        let snapshot: Vec<(u64, u64, u64)> = self
            .entries
            .iter()
            .map(|(id, e)| (*id, e.last_used, e.bytes))
            .collect();
        let victims = victims(&snapshot, self.used_bytes, self.budget_bytes, self.frame);
        for id in victims {
            if let Some(e) = self.entries.remove(&id) {
                self.used_bytes = self.used_bytes.saturating_sub(e.bytes);
                self.evicted += 1;
            }
        }
    }

    /// 加载一张 KTX2（Basis Universal UASTC/ETC1S）并按本端能力转码上传。
    ///
    /// - 目标档 = [`FormatPolicy::resolve`] 选出的存储类；目标不可转码或块对齐不可上传时退 RGBA8。
    /// - `generation` 与句柄一起构成幂等键：同句柄同代同尺寸同档 ⇒ 跳过并返回 `Ok(false)`。
    /// - KTX2 的尺寸/级数由容器自述，调用方只提供逻辑句柄与语义。
    pub fn apply_ktx2(&mut self, gpu: &ImageGpu<'_>, req: Ktx2Request<'_>) -> Result<bool, String> {
        let Ktx2Request {
            name,
            handle,
            generation,
            ktx2,
            semantic,
            wrap,
        } = req;
        let file = imgio::ktx2::Ktx2File::parse(ktx2)
            .map_err(|e| format!("资源 {name} 的 KTX2 解析失败: {e}"))?;
        if file.layer_count() != 1 || file.face_count() != 1 {
            return Err(format!("资源 {name} 不是单层 2D 纹理"));
        }
        let (width, height) = (file.width(), file.height());
        if width == 0 || height == 0 {
            return Err(format!("资源 {name} 尺寸为 0"));
        }
        let preferred = self.policy.resolve(self.caps);
        let target = if file.can_transcode_to(imgio_format(preferred))
            && asset_writable_levels(preferred, width, height) > 0
        {
            preferred
        } else {
            TexFormat::Rgba8
        };
        if !file.can_transcode_to(imgio_format(target)) {
            return Err(format!("资源 {name} 无法转码到 {target:?}"));
        }
        if let Some(e) = self.entries.get(&handle) {
            if texture_install_key(
                e.generation,
                e.width,
                e.height,
                e.storage,
                e.semantic,
                e.wrap,
            ) == texture_install_key(generation, width, height, target, semantic, wrap)
            {
                return Ok(false);
            }
        }
        let mut owned: Vec<(u32, u32, Vec<u8>)> = Vec::with_capacity(file.level_count() as usize);
        // UASTC → ETC2 直转（basisu 低层快路径）在 64×64 对拍图硬边/蓝通道上单通道差到 70，
        // 且不受 `TranscodeOptions.high_quality` 影响（ETC2_RGBA 分支不走该标志）。这里对
        // UASTC 源改走「UASTC → RGBA8 → imgio ETC2 RGBA High 编码」：实测同图 max 差 70→13、
        // PSNR 33.85→42.26 dB。只影响 ETC2 目标（GLES 老机/无 BC7·ASTC 的设备，一次性纹理装载）；
        // ETC1S 源与 BC7/ASTC 目标仍走各自直转，不改热路径。
        let uastc_to_etc2 = target == TexFormat::Etc2Rgba8
            && matches!(
                file.tex_format(),
                Some(imgio::basis::BasisTexFormat::UastcLdr4x4)
            );
        for level in 0..file.level_count() {
            let (w, h) = file.level_dim(level);
            let data = if uastc_to_etc2 {
                let rgba = file
                    .transcode_to_buffer(level, 0, 0, imgio::Format::Rgba8Unorm)
                    .map_err(|e| format!("资源 {name} 第 {level} 级转 RGBA8 失败: {e}"))?;
                let surface = imgio::Surface::new(imgio::Format::Rgba8Unorm, w, h, &rgba)
                    .map_err(|e| format!("资源 {name} 第 {level} 级 RGBA8 surface 失败: {e}"))?;
                imgio::encode_to_buffer(
                    &surface,
                    imgio_format(TexFormat::Etc2Rgba8),
                    &imgio::EncodeOptions {
                        quality: imgio::Quality::High,
                        ..Default::default()
                    },
                )
                .map_err(|e| format!("资源 {name} 第 {level} 级 ETC2 重编码失败: {e}"))?
            } else {
                file.transcode_to_buffer(level, 0, 0, imgio_format(target))
                    .map_err(|e| format!("资源 {name} 第 {level} 级转码失败: {e}"))?
            };
            owned.push((w, h, data.to_vec()));
        }
        let fallback = target != preferred;
        if fallback {
            self.fallbacks += 1;
        }
        let levels: Vec<(u32, u32, &[u8])> = owned
            .iter()
            .map(|(w, h, d)| (*w, *h, d.as_slice()))
            .collect();
        self.install(
            gpu,
            Install {
                handle,
                name,
                width,
                height,
                semantic,
                wrap,
                generation,
                storage: target,
                decoded: fallback,
                levels,
            },
        )?;
        Ok(true)
    }

    /// 加载期资源带：逐条解析、选档、上传。幂等（同 generation 命中即跳过）。
    ///
    /// 返回 `(上传/重写数, 命中跳过数, 拒收数)`。
    pub fn apply_bundle(&mut self, gpu: &ImageGpu<'_>, bundle: &AssetBundle) -> (u32, u32, u32) {
        let (mut up, mut skip, mut rej) = (0u32, 0u32, 0u32);
        for entry in bundle.entries() {
            match self.install_entry(gpu, entry) {
                Ok(true) => up += 1,
                Ok(false) => skip += 1,
                Err(reason) => {
                    self.record_reject(reason);
                    rej += 1;
                }
            }
        }
        if up > 0 {
            self.evict_to_budget();
        }
        (up, skip, rej)
    }

    fn install_entry(&mut self, gpu: &ImageGpu<'_>, entry: &AssetEntry) -> Result<bool, String> {
        if entry.validate().is_err() {
            return Err(format!("资源 {} 元信息非法", entry.name));
        }
        let target = self.policy.resolve(self.caps);
        // 目标档没有变体 ⇒ 沿阶梯找**本端可建**的变体；都没有就把最好的那个解回 RGBA8。
        // 压缩格式还要求 base 宽高是 4 的倍数（wgpu 拷贝对齐），否则同样算不可用。
        let (storage, decoded) = match pick_variant(entry, target, self.caps) {
            Some(s) if asset_writable_levels(s, entry.width, entry.height) > 0 => (s, false),
            _ => (TexFormat::Rgba8, true),
        };
        if let Some(e) = self.entries.get(&entry.handle) {
            if texture_install_key(
                e.generation,
                e.width,
                e.height,
                e.storage,
                e.semantic,
                e.wrap,
            ) == texture_install_key(
                entry.generation,
                entry.width,
                entry.height,
                storage,
                entry.semantic,
                entry.wrap,
            ) {
                return Ok(false);
            }
        }
        let levels: Vec<(u32, u32, &[u8])> = if decoded {
            // 旧资源带的回落只认 RGBA8 变体：压缩载荷的端内解码器（texcodec）已随
            // KTX2 链路退场，压缩资源应离线打成 KTX2 走 [`Self::apply_ktx2`]。
            let src = entry
                .variant(TexFormat::Rgba8)
                .ok_or_else(|| format!("资源 {} 无 RGBA8 变体（压缩资源需走 KTX2）", entry.name))?;
            let mut out: Vec<(u32, u32, Cow<'_, [u8]>)> = Vec::with_capacity(src.levels.len());
            for (i, data) in src.levels.iter().enumerate() {
                let (w, h) = asset_level_dims(entry.width, entry.height, i as u32);
                out.push((w, h, premultiply_cow(data)));
            }
            self.fallbacks += 1;
            // 解码产物是局部所有权，单独走一条安装路径。
            return self.install_owned(gpu, entry, TexFormat::Rgba8, true, out);
        } else if storage == TexFormat::Rgba8 {
            // 旧资源带直接带 RGBA8（直通 alpha）：预乘后上传，与 KTX2/内联路径同口径。
            let src = entry
                .variant(TexFormat::Rgba8)
                .expect("pick_variant 只返回存在的变体");
            let mut out: Vec<(u32, u32, Cow<'_, [u8]>)> = Vec::with_capacity(src.levels.len());
            for (i, data) in src.levels.iter().enumerate() {
                let (w, h) = asset_level_dims(entry.width, entry.height, i as u32);
                out.push((w, h, premultiply_cow(data)));
            }
            return self.install_owned(gpu, entry, TexFormat::Rgba8, false, out);
        } else {
            entry
                .variant(storage)
                .expect("pick_variant 只返回存在的变体")
                .levels
                .iter()
                .enumerate()
                .map(|(i, d)| {
                    let (w, h) = asset_level_dims(entry.width, entry.height, i as u32);
                    (w, h, d.as_slice())
                })
                .collect()
        };
        self.install(
            gpu,
            Install {
                handle: entry.handle,
                name: &entry.name,
                width: entry.width,
                height: entry.height,
                semantic: entry.semantic,
                wrap: entry.wrap,
                generation: entry.generation,
                storage,
                decoded: false,
                levels,
            },
        )?;
        Ok(true)
    }

    fn install_owned(
        &mut self,
        gpu: &ImageGpu<'_>,
        entry: &AssetEntry,
        storage: TexFormat,
        decoded: bool,
        owned: Vec<(u32, u32, Cow<'_, [u8]>)>,
    ) -> Result<bool, String> {
        let levels: Vec<(u32, u32, &[u8])> =
            owned.iter().map(|(w, h, d)| (*w, *h, d.as_ref())).collect();
        self.install(
            gpu,
            Install {
                handle: entry.handle,
                name: &entry.name,
                width: entry.width,
                height: entry.height,
                semantic: entry.semantic,
                wrap: entry.wrap,
                generation: entry.generation,
                storage,
                decoded,
                levels,
            },
        )?;
        Ok(true)
    }

    /// 上传/重写一张 RGBA8 纹理（旧帧内联路径，**全不透明时恒无损**）。
    ///
    /// 入参是直通 alpha（编码侧 `argbToRgba` 口径）；这里统一预乘后上传，
    /// 与 KTX2 资源、旧 Canvas 的预乘 `Bitmap` 保持同一过滤/混合空间。
    /// 这条路径保留是为了兼容「字节随帧走」的老合同；新代码应走 [`Self::apply_bundle`]。
    pub fn upsert_rgba8(
        &mut self,
        gpu: &ImageGpu<'_>,
        id: u64,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> bool {
        if width == 0 || height == 0 || pixels.len() != width as usize * height as usize * 4 {
            self.record_reject(format!(
                "upsert_rgba8 id={id}: bad dimensions {width}x{height} or pixel len {}",
                pixels.len()
            ));
            return false;
        }
        let expect = TexFormat::Rgba8.chain_bytes(width, height);
        if expect > self.budget_bytes {
            self.record_reject(format!(
                "upsert_rgba8 id={id}: needs {expect} B > budget {} B",
                self.budget_bytes
            ));
            return false;
        }
        // 同 id 同尺寸同代（内联路径无 generation 概念，视为 0）⇒ 原地重写。
        // 直通 alpha 入参先预乘：全不透明时零拷贝，半透明时分配一份预乘副本。
        let premul = premultiply_rgba8(pixels);
        let base: &[u8] = premul.as_deref().unwrap_or(pixels);
        let hash = hash64(base);
        // CAP-40 早退：同 id / 同尺寸 / 同存储 / 同内容（逐字节复核）⇒ 只刷新 LRU，不重建 mip、
        // 不重写 GPU（编码侧周期重发同一张图时不再每帧白烧一次 CPU 建链 + 上传）。
        if let Some(e) = self.entries.get(&id) {
            let same = e.storage == TexFormat::Rgba8
                && e.width == width
                && e.height == height
                && e.generation == 0
                && e.semantic == TexSemantic::Linear
                && e.wrap == WrapMode::Clamp
                && e.content_hash == hash
                && e.cpu_base.as_deref().map_or(true, |b| b == base);
            if same {
                let frame = self.frame;
                let e = self.entries.get_mut(&id).expect("checked above");
                e.last_used = frame;
                self.touched += 1;
                return true;
            }
        }
        let chain = build_mip_chain(width, height, base);
        let mut levels: Vec<(u32, u32, &[u8])> = Vec::with_capacity(chain.len() + 1);
        levels.push((width, height, base));
        for (w, h, d) in &chain {
            levels.push((*w, *h, d.as_slice()));
        }
        let installed = self.install(
            gpu,
            Install {
                handle: id,
                name: "",
                width,
                height,
                semantic: TexSemantic::Linear,
                wrap: WrapMode::Clamp,
                generation: 0,
                storage: TexFormat::Rgba8,
                decoded: false,
                levels,
            },
        );
        match installed {
            Ok(()) => true, // install 内部已累计 uploaded
            Err(reason) => {
                self.record_reject(reason);
                false
            }
        }
    }

    /// v5 脏矩形补丁：把 `w×h` 的 RGBA8 像素写到已驻留纹理 base 层的 `(x, y)`。
    ///
    /// `generation`、`bytes`、`base_bytes` 均不变，`last_used` 刷新到本帧；多级纹理把补丁
    /// 合入 CPU base 副本后同步重算/重写派生 mip 链（`mip_stale = false`，内容哈希重算）。
    /// 单级纹理无 CPU 副本，内容哈希置哨兵强制下次整幅上传。以下任一条件不满足即
    /// [`PatchOutcome::Miss`]，不写像素、不新建纹理、不改账：
    /// - 条目已存在，且 `tex_w/tex_h` 与该条目全尺寸一致；
    /// - 存储类为 [`TexFormat::Rgba8`]（Linear / Srgb 语义都可补丁）；
    /// - `w/h > 0`、`x + w <= tex_w`、`y + h <= tex_h`；
    /// - `pixels.len() == w * h * 4`（按 `w*4` 字节/行紧密排放）。
    pub fn patch_rgba8(&mut self, queue: &wgpu::Queue, patch: Rgba8Patch<'_>) -> PatchOutcome {
        let Rgba8Patch {
            id,
            tex_w,
            tex_h,
            x,
            y,
            w,
            h,
            pixels,
        } = patch;
        let Some(e) = self.entries.get(&id) else {
            self.record_reject(format!("patch_rgba8 id={id}: texture not resident"));
            return PatchOutcome::Miss;
        };
        let expect = u64::from(w) * u64::from(h) * 4;
        let fits = w > 0
            && h > 0
            && e.storage == TexFormat::Rgba8
            && e.width == tex_w
            && e.height == tex_h
            && u64::from(x) + u64::from(w) <= u64::from(e.width)
            && u64::from(y) + u64::from(h) <= u64::from(e.height)
            && expect == pixels.len() as u64;
        if !fits {
            self.record_reject(format!("patch_rgba8 id={id}: rect/format mismatch"));
            return PatchOutcome::Miss;
        }
        let frame = self.frame;
        // 补丁入参同样是直通 alpha：写进预乘纹理前先预乘，口径与整幅上传一致。
        let premul = premultiply_rgba8(pixels);
        let pixels = premul.as_deref().unwrap_or(pixels);
        let e = self.entries.get_mut(&id).expect("checked above");
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &e.texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        e.last_used = frame;
        // CAP-40：把补丁合入 CPU base 副本并同步重算/重写派生 mip 链，清 stale —— 否则独立
        // 纹理的 Linear mipmap 采样（缩放立绘/CBG）会一直采到补丁前的旧高层像素（残影）。
        let width = e.width;
        let height = e.height;
        let levels = e.levels;
        if let Some(base) = e.cpu_base.as_mut() {
            let row_bytes = w as usize * 4;
            let stride = width as usize * 4;
            for row in 0..h as usize {
                let src = &pixels[row * row_bytes..(row + 1) * row_bytes];
                let dst_off = (y as usize + row) * stride + x as usize * 4;
                base[dst_off..dst_off + row_bytes].copy_from_slice(src);
            }
        }
        if let Some(base) = e.cpu_base.as_deref() {
            let max_writes = (levels as usize).saturating_sub(1);
            if max_writes == 0 {
                e.content_hash = hash64(base);
                e.mip_stale = false;
            } else if e
                .cpu_mips
                .as_ref()
                .is_some_and(|mips| mips.len() >= max_writes)
            {
                // 热路径：旧链高层对补丁矩形外仍有效，只按 2×2 相交关系逐级缩小受影响矩形，
                // 重算该子矩形并把紧凑行带写进 GPU 对应 mip 的 (x,y) 原点。
                let mips = e.cpu_mips.as_mut().expect("checked above");
                let updates = propagate_mip_patch(
                    width,
                    height,
                    base,
                    &mut mips[..max_writes],
                    MipRect { x, y, w, h },
                );
                let (mut layer_w, mut layer_h) = (width, height);
                for (level, rect) in updates {
                    layer_w = (layer_w / 2).max(1);
                    layer_h = (layer_h / 2).max(1);
                    debug_assert_eq!(
                        mips[(level - 1) as usize].len(),
                        layer_w as usize * layer_h as usize * 4
                    );
                    let packed = copy_mip_rect(&mips[(level - 1) as usize], layer_w, rect);
                    queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &e.texture,
                            mip_level: level,
                            origin: wgpu::Origin3d {
                                x: rect.x,
                                y: rect.y,
                                z: 0,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        &packed,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(rect.w * 4),
                            rows_per_image: Some(rect.h),
                        },
                        wgpu::Extent3d {
                            width: rect.w,
                            height: rect.h,
                            depth_or_array_layers: 1,
                        },
                    );
                }
                e.content_hash = hash64(base);
                e.mip_stale = false;
            } else {
                // 回退路径：无影子链（旧条目/异常状态）才整链重建，并顺手把影子补齐供下次增量。
                let chain = build_mip_chain(width, height, base);
                for (i, (lw, lh, data)) in chain.iter().take(max_writes).enumerate() {
                    write_level(
                        queue,
                        &e.texture,
                        (i + 1) as u32,
                        *lw,
                        *lh,
                        TexFormat::Rgba8,
                        data,
                    );
                }
                e.cpu_mips = Some(
                    chain
                        .iter()
                        .take(max_writes)
                        .map(|(_, _, d)| d.clone())
                        .collect(),
                );
                e.content_hash = hash64(base);
                e.mip_stale = false;
            }
        } else {
            // 单级纹理没有派生链可陈旧；多级却无 CPU base 不应发生（仅为保守起见保留标记）。
            e.mip_stale = levels > 1;
            // 单级纹理没有 CPU 副本可重算内容哈希：置哨兵强制下次整幅上传，
            // 避免「补丁改过像素后旧哈希仍命中 CAP-40 早退」导致补丁被静默吞掉。
            e.content_hash = PATCHED_HASH_UNKNOWN;
        }
        PatchOutcome::Applied
    }

    fn install(&mut self, gpu: &ImageGpu<'_>, spec: Install<'_>) -> Result<(), String> {
        let ImageGpu {
            device,
            queue,
            layout,
            globals,
            samplers,
        } = *gpu;
        let writable = asset_writable_levels(spec.storage, spec.width, spec.height);
        let level_count = spec.levels.len().min(writable as usize) as u32;
        if level_count == 0 {
            return Err(format!(
                "资源 {} 的 {:?} 不可上传（块对齐/级数）",
                spec.name, spec.storage
            ));
        }
        let bytes = asset_upload_bytes(spec.storage, spec.width, spec.height);
        if bytes > self.budget_bytes {
            return Err(format!(
                "资源 {} 单张 {} B 超过预算 {} B",
                spec.name, bytes, self.budget_bytes
            ));
        }
        let format = wgpu_format(spec.storage, spec.semantic);

        // 同句柄：尺寸/格式/环绕一致 ⇒ 复用纹理与 bind group，只重写像素（换代最常见形态）。
        let reuse = self
            .entries
            .get(&spec.handle)
            .map(|e| {
                resident_texture_matches(
                    TexShape {
                        width: e.width,
                        height: e.height,
                        format: e.format,
                        wrap: e.wrap,
                        semantic: e.semantic,
                        levels: e.levels,
                    },
                    TexShape {
                        width: spec.width,
                        height: spec.height,
                        format,
                        wrap: spec.wrap,
                        semantic: spec.semantic,
                        levels: level_count,
                    },
                )
            })
            .unwrap_or(false);
        if reuse {
            let e = self.entries.get(&spec.handle).expect("checked");
            for (i, (w, h, d)) in spec.levels.iter().take(level_count as usize).enumerate() {
                write_level(queue, &e.texture, i as u32, *w, *h, spec.storage, d);
            }
            let base = spec.storage.surface_bytes(spec.width, spec.height);
            let e = self.entries.get_mut(&spec.handle).expect("checked");
            let old = e.bytes;
            e.bytes = bytes;
            e.base_bytes = base;
            e.generation = spec.generation;
            e.decoded = spec.decoded;
            e.wrap = spec.wrap;
            e.semantic = spec.semantic;
            e.last_used = self.frame;
            e.mip_stale = false;
            if spec.storage == TexFormat::Rgba8 {
                e.content_hash = hash64(spec.levels[0].2);
                let (base, mips) = cpu_shadow_of(&spec.levels, level_count);
                e.cpu_base = base;
                e.cpu_mips = mips;
            } else {
                e.content_hash = 0;
                e.cpu_base = None;
                e.cpu_mips = None;
            }
            self.used_bytes = self.used_bytes.saturating_sub(old) + bytes;
            self.peak_bytes = self.peak_bytes.max(self.used_bytes);
            self.uploaded += 1;
            return Ok(());
        }
        if let Some(old) = self.entries.remove(&spec.handle) {
            self.used_bytes = self.used_bytes.saturating_sub(old.bytes);
        }
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rusera-image"),
            size: wgpu::Extent3d {
                width: spec.width,
                height: spec.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: level_count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: Some(wgpu::TextureViewDimension::D2),
        });
        for (i, (w, h, d)) in spec.levels.iter().take(level_count as usize).enumerate() {
            write_level(queue, &tex, i as u32, *w, *h, spec.storage, d);
        }
        let view = tex.create_view(&Default::default());
        let wrap_i = wrap_index(spec.wrap);
        let bind_group = make_bind_group(
            device,
            layout,
            globals,
            &view,
            &samplers[wrap_i * SAMPLER_TIERS],
        );
        let bind_group_point = make_bind_group(
            device,
            layout,
            globals,
            &view,
            &samplers[wrap_i * SAMPLER_TIERS + 1],
        );
        let (cpu_base, cpu_mips) = cpu_shadow_of(&spec.levels, level_count);
        self.entries.insert(
            spec.handle,
            ImageTex {
                name: spec.name.to_string(),
                width: spec.width,
                height: spec.height,
                storage: spec.storage,
                format,
                semantic: spec.semantic,
                wrap: spec.wrap,
                levels: level_count,
                texture: tex,
                bind_group,
                bind_group_point,
                bytes,
                base_bytes: spec.storage.surface_bytes(spec.width, spec.height),
                generation: spec.generation,
                decoded: spec.decoded,
                last_used: self.frame,
                mip_stale: false,
                cpu_base,
                cpu_mips,
                content_hash: if spec.storage == TexFormat::Rgba8 {
                    hash64(spec.levels[0].2)
                } else {
                    0
                },
            },
        );
        self.used_bytes += bytes;
        self.peak_bytes = self.peak_bytes.max(self.used_bytes);
        self.uploaded += 1;
        Ok(())
    }

    /// 仅触摸（LRU 刷新）。纹理不在 ⇒ `false`（调用方跳过该 quad，下一帧编码侧会带字节重传）。
    pub fn touch(&mut self, id: u64) -> bool {
        match self.entries.get_mut(&id) {
            Some(e) => {
                e.last_used = self.frame;
                self.touched += 1;
                true
            }
            None => {
                self.record_reject(format!("touch id={id}: texture not resident"));
                false
            }
        }
    }

    /// 取 bind group（只读；触摸由 [Self::touch] 单独做）。缺失 ⇒ `None`。
    /// CAP-42：`point=true` 取最近邻档，`false` 取双线性 + 三线性 mip 档。
    pub fn bind_group_for(&self, id: u64, point: bool) -> Option<&wgpu::BindGroup> {
        self.entries.get(&id).map(|e| {
            if point {
                &e.bind_group_point
            } else {
                &e.bind_group
            }
        })
    }

    /// 该纹理的实际尺寸（诊断 / 测试用）。
    pub fn size_of(&self, id: u64) -> Option<(u32, u32)> {
        self.entries.get(&id).map(|e| (e.width, e.height))
    }

    /// 该纹理的存储类与落盘格式（诊断 / 测试用）。
    pub fn format_of(&self, id: u64) -> Option<(TexFormat, wgpu::TextureFormat, u32, u64)> {
        self.entries
            .get(&id)
            .map(|e| (e.storage, e.format, e.levels, e.bytes))
    }

    /// 该纹理是否因缺档回落（诊断用）。
    pub fn decoded_of(&self, id: u64) -> Option<bool> {
        self.entries.get(&id).map(|e| e.decoded)
    }

    /// 该纹理的资源代号（诊断 / 测试用）。
    pub fn generation_of(&self, id: u64) -> Option<u32> {
        self.entries.get(&id).map(|e| e.generation)
    }

    /// 该纹理的派生 mip 链是否因 v5 脏补丁而 stale（诊断 / 测试用）。
    pub fn mip_stale_of(&self, id: u64) -> Option<bool> {
        self.entries.get(&id).map(|e| e.mip_stale)
    }

    /// 诊断 / 测试：取 CPU 影子 mip 链某一级 `(level, x, y)` 的 RGBA8 像素（RGBA8 多级条目）。
    ///
    /// 影子链就是 `patch_rgba8` 逐级增量重算并局部上传 GPU 的同一份数据；单测把它与
    /// `build_mip_chain` 全量重建逐字节对拍（CAP-40 验收：补丁后高层不再残留旧颜色）。
    pub fn mip_pixel_of(&self, id: u64, level: u32, x: u32, y: u32) -> Option<[u8; 4]> {
        let e = self.entries.get(&id)?;
        if level == 0 {
            let base = e.cpu_base.as_deref()?;
            if x >= e.width || y >= e.height {
                return None;
            }
            let i = ((y * e.width + x) * 4) as usize;
            return Some([base[i], base[i + 1], base[i + 2], base[i + 3]]);
        }
        let mips = e.cpu_mips.as_ref()?;
        let mut lw = e.width;
        let mut lh = e.height;
        for _ in 0..level {
            lw = (lw / 2).max(1);
            lh = (lh / 2).max(1);
        }
        let d = mips.get((level - 1) as usize)?;
        if x >= lw || y >= lh {
            return None;
        }
        let i = ((y * lw + x) * 4) as usize;
        Some([d[i], d[i + 1], d[i + 2], d[i + 3]])
    }

    /// 该纹理最近一次上传 / 触摸 / 补丁时的帧号（诊断 / 测试用）。
    pub fn last_used_of(&self, id: u64) -> Option<u64> {
        self.entries.get(&id).map(|e| e.last_used)
    }

    /// 一条目的可读描述（JNI `imageStats` / demo 对拍用）。
    pub fn entry_summary(&self, id: u64) -> Option<String> {
        self.entries.get(&id).map(|e| {
            format!(
                "{} {:#x} {}x{} {:?} {} mips {} B{}",
                if e.name.is_empty() {
                    "<inline>"
                } else {
                    &e.name
                },
                id,
                e.width,
                e.height,
                e.storage,
                e.levels,
                e.bytes,
                match e.semantic {
                    TexSemantic::Linear => "",
                    TexSemantic::Srgb => " srgb",
                }
            )
        })
    }

    /// 该纹理的环绕模式（诊断 / 测试用）。
    pub fn wrap_of(&self, id: u64) -> Option<WrapMode> {
        self.entries.get(&id).map(|e| e.wrap)
    }

    /// 一行诊断（demo / 日志用）。
    pub fn describe(&self) -> String {
        let c = self.format_counts();
        format!(
            "images={} bytes={} (base={}) peak={} rgba8={} etc2={} astc={} bc7={} caps[{}]",
            self.entries.len(),
            self.used_bytes,
            self.base_bytes(),
            self.peak_bytes,
            c[0],
            c[1],
            c[2],
            c[3],
            self.caps.describe()
        )
    }
}

/// 在「本端可建」的变体里选一档，优先 `target`。没有可用变体 ⇒ `None`（调用方回落解码）。
///
/// **`Rgba8` 目标只认 RGBA8 变体**：它是「无损」语义（能力全缺或显式 Force），
/// 拿压缩变体顶上会悄悄变成有损。缺 RGBA8 变体就让调用方解码回落，并在统计里记一笔。
pub fn pick_variant(
    entry: &AssetEntry,
    target: TexFormat,
    caps: PlatformCaps,
) -> Option<TexFormat> {
    if target == TexFormat::Rgba8 {
        return entry.variant(TexFormat::Rgba8).map(|_| TexFormat::Rgba8);
    }
    if entry.variant(target).is_some() && caps.supports(target) {
        return Some(target);
    }
    FORMAT_LADDER
        .into_iter()
        .filter(|f| caps.supports(*f))
        .find(|f| entry.variant(*f).is_some())
}

/// `(存储类, 语义)` → 落盘格式。
pub fn wgpu_format(storage: TexFormat, semantic: TexSemantic) -> wgpu::TextureFormat {
    use wgpu::TextureFormat as W;
    match (storage, semantic) {
        (TexFormat::Rgba8, TexSemantic::Linear) => W::Rgba8Unorm,
        (TexFormat::Rgba8, TexSemantic::Srgb) => W::Rgba8UnormSrgb,
        (TexFormat::Bc7, TexSemantic::Linear) => W::Bc7RgbaUnorm,
        (TexFormat::Bc7, TexSemantic::Srgb) => W::Bc7RgbaUnormSrgb,
        (TexFormat::Etc2Rgba8, TexSemantic::Linear) => W::Etc2Rgba8Unorm,
        (TexFormat::Etc2Rgba8, TexSemantic::Srgb) => W::Etc2Rgba8UnormSrgb,
        (TexFormat::Astc4x4, TexSemantic::Linear) => W::Astc {
            block: wgpu::AstcBlock::B4x4,
            channel: wgpu::AstcChannel::Unorm,
        },
        (TexFormat::Astc4x4, TexSemantic::Srgb) => W::Astc {
            block: wgpu::AstcBlock::B4x4,
            channel: wgpu::AstcChannel::UnormSrgb,
        },
    }
}

/// 采样档数（CAP-42：每档 WrapMode 下 Linear / Nearest 两套采样器）。
pub const SAMPLER_TIERS: usize = 2;

fn wrap_index(wrap: WrapMode) -> usize {
    match wrap {
        WrapMode::Clamp => 0,
        WrapMode::Repeat => 1,
        WrapMode::MirrorRepeat => 2,
    }
}

/// 写一级 mip 的像素。行字节按存储类算（压缩块行 = `ceil(w/4)*block_bytes`）。
fn write_level(
    queue: &wgpu::Queue,
    tex: &wgpu::Texture,
    level: u32,
    w: u32,
    h: u32,
    storage: TexFormat,
    pixels: &[u8],
) {
    let block = storage.block_dim();
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: tex,
            mip_level: level,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            // 压缩格式的「行」是**块行**：`bytes_per_row` 按块算，`rows_per_image` 也是块行数
            // （按 texel 行数传会把整幅图斜切成条带 —— R13 对拍时踩过）。
            bytes_per_row: Some(storage.row_bytes(w)),
            rows_per_image: Some(h.div_ceil(block)),
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
}

fn make_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    globals: &wgpu::Buffer,
    view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("rusera-image-bind-group"),
        layout,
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
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

// ---------------------------------------------------------------------------
// CPU 侧 mip 生成（RGBA8 直通 alpha；预乘空间平均后反预乘）
// ---------------------------------------------------------------------------

/// mip 层数：与**线格式同源**（[`frame_ir::asset_mip_levels`]），不再各算一份。
///
/// 两处口径一旦分岔，就会出现「包里有 6 级、纹理建 5 级」的静默半上传。
pub fn mip_levels(width: u32, height: u32) -> u32 {
    asset_mip_levels(width, height)
}

/// 直通 alpha RGBA8 图 → 预乘 alpha。
///
/// 全不透明（alpha 全 255）时返回 `None`，调用方可零拷贝直接用原切片。
/// 预乘在 8 位数值空间做（与 Android `Bitmap` 默认 `premultiplied` 一致），
/// 这样硬件线性过滤、mip 生成、压缩块插值全都在预乘空间，透明像素的 RGB
/// 不会混进可见边缘（旧 Canvas 的 Bitmap 本身就是预乘存储）。
pub fn premultiply_rgba8(pixels: &[u8]) -> Option<Vec<u8>> {
    if pixels.chunks_exact(4).all(|p| p[3] == 255) {
        return None;
    }
    let mut out = Vec::with_capacity(pixels.len());
    for p in pixels.chunks_exact(4) {
        let a = p[3] as u32;
        out.push(((p[0] as u32 * a + 127) / 255) as u8);
        out.push(((p[1] as u32 * a + 127) / 255) as u8);
        out.push(((p[2] as u32 * a + 127) / 255) as u8);
        out.push(p[3]);
    }
    Some(out)
}

/// 上传路径用的零拷贝预乘：全不透明（`premultiply_rgba8` 返回 `None`）时直接**借用**
/// 原切片，不再 `unwrap_or_else(|| data.to_vec())` 整幅复制；仅半透明时持有预乘副本。
pub fn premultiply_cow(pixels: &[u8]) -> Cow<'_, [u8]> {
    match premultiply_rgba8(pixels) {
        Some(v) => Cow::Owned(v),
        None => Cow::Borrowed(pixels),
    }
}

/// RGBA8 多级纹理的 CPU 影子：返回 `(base, mips)`，`mips[i]` 是 level `i+1` 的整层像素。
/// 压缩格式/单级纹理没有影子（`(None, None)`）。base 只在多级时保留（v5 补丁合入需要）。
fn cpu_shadow_of(
    levels: &[(u32, u32, &[u8])],
    level_count: u32,
) -> (Option<Vec<u8>>, Option<Vec<Vec<u8>>>) {
    if level_count <= 1 || levels.len() < level_count as usize {
        return (None, None);
    }
    let base = levels[0].2.to_vec();
    let mips = levels[1..level_count as usize]
        .iter()
        .map(|(_, _, d)| d.to_vec())
        .collect();
    (Some(base), Some(mips))
}

/// 某一 mip 层被脏补丁波及的像素矩形（闭开区间 `[x, x+w) × [y, y+h)`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MipRect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

impl MipRect {
    /// 从上一级受影响矩形推到下一级：凡 2×2 采样窗与本矩形相交的输出像素都要重算。
    fn downsample_to(self, dst_w: u32, dst_h: u32) -> Self {
        // 奇数边裁掉的最右/最下列在下一级没有对应输出（`downsample_premul` 只写
        // `floor(src/2).max(1)` 列），因此起止都夹到目标层内；整块落在被裁列时
        // 退化为重算最后一列/行（值不变），保证上层矩形始终非空且可安全上传。
        let x0 = (self.x / 2).min(dst_w - 1);
        let y0 = (self.y / 2).min(dst_h - 1);
        let x1 = ((self.x + self.w - 1) / 2).min(dst_w - 1);
        let y1 = ((self.y + self.h - 1) / 2).min(dst_h - 1);
        Self {
            x: x0,
            y: y0,
            w: x1 - x0 + 1,
            h: y1 - y0 + 1,
        }
    }
}

/// 把 `src` 层（`src_w×src_h`）在 `rect` 内的输出像素重算进 `dst` 层（`dst_w×dst_h` 整层切片）。
/// 逐像素公式与 [`downsample_premul`] 完全相同（2×2 盒式 + 四舍五入）；`rect` 外的旧像素不动。
fn downsample_premul_rect(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    rect: MipRect,
    dst: &mut [u8],
) {
    debug_assert!(rect.x + rect.w <= dst_w && rect.y + rect.h <= dst_h);
    debug_assert_eq!(dst.len(), dst_w as usize * dst_h as usize * 4);
    for y in rect.y..rect.y + rect.h {
        for x in rect.x..rect.x + rect.w {
            let mut acc = [0u32; 4];
            let mut n = 0u32;
            for dy in 0..2u32 {
                let sy = y * 2 + dy;
                if sy >= src_h {
                    continue;
                }
                for dx in 0..2u32 {
                    let sx = x * 2 + dx;
                    if sx >= src_w {
                        continue;
                    }
                    let i = ((sy * src_w + sx) * 4) as usize;
                    for ch in 0..4 {
                        acc[ch] += src[i + ch] as u32;
                    }
                    n += 1;
                }
            }
            let i = ((y * dst_w + x) * 4) as usize;
            let n = n.max(1);
            for ch in 0..4 {
                dst[i + ch] = ((acc[ch] + n / 2) / n) as u8;
            }
        }
    }
}

/// 从整层像素里紧凑拷出 `rect` 行带（`queue.write_texture` 局部上传用，行间无源层步长）。
fn copy_mip_rect(data: &[u8], layer_w: u32, rect: MipRect) -> Vec<u8> {
    let row_bytes = rect.w as usize * 4;
    let stride = layer_w as usize * 4;
    let mut out = Vec::with_capacity(row_bytes * rect.h as usize);
    for row in rect.y..rect.y + rect.h {
        let start = row as usize * stride + rect.x as usize * 4;
        out.extend_from_slice(&data[start..start + row_bytes]);
    }
    out
}

/// 把 base 上 `patch` 的改动增量传播进 CPU 影子 mip 链：每级只重算与上一级受影响矩形
/// 相交的 2×2 输出块，返回 `[(level, 受影响矩形)]` 供调用方只上传这些子矩形。
///
/// 前置：`base` 已是合入补丁后的新 base；`mips[i]` 是 level `i+1` 的整层数据且尺寸/内容
/// 与 [`build_mip_chain`] 一致。纯 CPU 函数，便于与整链重建逐字节对拍。
fn propagate_mip_patch(
    width: u32,
    height: u32,
    base: &[u8],
    mips: &mut [Vec<u8>],
    patch: MipRect,
) -> Vec<(u32, MipRect)> {
    let mut updates = Vec::with_capacity(mips.len());
    let (mut src_w, mut src_h) = (width, height);
    let mut rect = patch;
    for i in 0..mips.len() {
        let (dst_w, dst_h) = ((src_w / 2).max(1), (src_h / 2).max(1));
        let dst_rect = rect.downsample_to(dst_w, dst_h);
        let (head, tail) = mips.split_at_mut(i);
        let src: &[u8] = if i == 0 { base } else { head[i - 1].as_slice() };
        let dst = &mut tail[0];
        downsample_premul_rect(src, src_w, src_h, dst_w, dst_h, dst_rect, dst);
        updates.push(((i + 1) as u32, dst_rect));
        rect = dst_rect;
        src_w = dst_w;
        src_h = dst_h;
    }
    updates
}

/// 一级盒式降采样（2×2 平均；奇数边取 floor，最小 1）。
///
/// 输入/输出都是**预乘 alpha**（上传前所有 RGBA8 已预乘、KTX2 打包端已预乘）。
/// 预乘空间直接做四通道平均就是正确的盒式滤波：等价于旧 Canvas 对预乘
/// `Bitmap` 缩小时的加权平均，不会把透明边的 RGB 混进可见区。
fn downsample_premul(width: u32, height: u32, src: &[u8]) -> (u32, u32, Vec<u8>) {
    let w = (width / 2).max(1);
    let h = (height / 2).max(1);
    let mut out = vec![0u8; w as usize * h as usize * 4];
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0u32; 4];
            let mut n = 0u32;
            for dy in 0..2u32 {
                let sy = y * 2 + dy;
                if sy >= height {
                    continue;
                }
                for dx in 0..2u32 {
                    let sx = x * 2 + dx;
                    if sx >= width {
                        continue;
                    }
                    let i = ((sy * width + sx) * 4) as usize;
                    for ch in 0..4 {
                        acc[ch] += src[i + ch] as u32;
                    }
                    n += 1;
                }
            }
            let i = ((y * w + x) * 4) as usize;
            let n = n.max(1);
            for ch in 0..4 {
                out[i + ch] = ((acc[ch] + n / 2) / n) as u8;
            }
        }
    }
    (w, h, out)
}

/// 生成 level 1..n 的整条 mip 链（不含 level 0，那一级就是入参本身）。
pub fn build_mip_chain(width: u32, height: u32, pixels: &[u8]) -> Vec<(u32, u32, Vec<u8>)> {
    let levels = asset_mip_levels(width, height);
    let mut chain: Vec<(u32, u32, Vec<u8>)> = Vec::with_capacity(levels.saturating_sub(1) as usize);
    let (mut w, mut h) = (width, height);
    for _ in 1..levels {
        // 上一级就是输入（第一级用入参切片）—— 不复制 base 图，省一次整幅 memcpy。
        let src: &[u8] = match chain.last() {
            Some((_, _, data)) => data,
            None => pixels,
        };
        let (nw, nh, next) = downsample_premul(w, h, src);
        chain.push((nw, nh, next));
        w = nw;
        h = nh;
    }
    chain
}

/// 纯淘汰策略：给定 `(id, last_used, bytes)` 快照与预算，返回要淘汰的 id（最久未用优先）。
///
/// **本帧用过的（`last_used == frame`）永不入选**：它们正要被这一帧的 draw 引用，
/// 淘汰就是「画面缺一块」。当只剩本帧条目时直接停手 ⇒ 允许暂时超额。
///
/// 独立成纯函数是为了不依赖 GPU 就能钉死策略（`lru_victims_*` 单测）。
pub fn victims(
    entries: &[(u64, u64, u64)],
    used_bytes: u64,
    budget_bytes: u64,
    frame: u64,
) -> Vec<u64> {
    if used_bytes <= budget_bytes {
        return Vec::new();
    }
    let mut order: Vec<&(u64, u64, u64)> = entries
        .iter()
        .filter(|(_, last, _)| *last < frame)
        .collect();
    // 同一 last_used 的候选按句柄升序决胜；不得继承 HashMap 迭代序，否则重放结果不定。
    order.sort_by_key(|(id, last, _)| (*last, *id));
    let mut over = used_bytes - budget_bytes;
    let mut out = Vec::new();
    for (id, _, bytes) in order {
        if over == 0 {
            break;
        }
        out.push(*id);
        over = over.saturating_sub(*bytes);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 预乘上传零拷贝：全不透明直接借用原切片（同一指针、不分配），半透明才持有
    /// 预乘副本且四通道按 `(c*a+127)/255` 取整。
    #[test]
    fn premultiply_cow_borrows_opaque_and_owns_translucent() {
        let opaque = vec![10u8, 20, 30, 255, 40, 50, 60, 255];
        let cow = premultiply_cow(&opaque);
        assert!(
            matches!(cow, Cow::Borrowed(_)),
            "opaque must borrow, not copy"
        );
        assert_eq!(
            cow.as_ptr(),
            opaque.as_ptr(),
            "zero-copy: same backing memory"
        );
        assert_eq!(&*cow, &opaque[..]);

        let translucent = vec![200u8, 100, 50, 128];
        let cow = premultiply_cow(&translucent);
        assert!(
            matches!(cow, Cow::Owned(_)),
            "translucent needs premultiplied copy"
        );
        assert_ne!(cow.as_ptr(), translucent.as_ptr());
        assert_eq!(&*cow, &[100, 50, 25, 128]);
    }

    #[test]
    fn lru_victims_prefers_oldest_first() {
        // 预算 100，已用 300，三个条目分别在第 1/2/3 帧最后一次使用，当前帧 4。
        let entries = [(10u64, 1u64, 100u64), (20, 2, 100), (30, 3, 100)];
        let v = victims(&entries, 300, 100, 4);
        // 需要淘汰 200 B ⇒ 最久未用的两个
        assert_eq!(v, vec![10, 20]);
    }

    #[test]
    fn lru_victims_break_equal_timestamp_ties_by_id() {
        // 输入顺序刻意与 id 顺序相反；结果必须稳定按 id 升序，不能依赖调用方/HashMap 顺序。
        let entries = [(30u64, 2u64, 100u64), (10, 2, 100), (20, 2, 100)];
        assert_eq!(victims(&entries, 300, 100, 4), vec![10, 20]);
        let reversed = [(10u64, 2u64, 100u64), (20, 2, 100), (30, 2, 100)];
        assert_eq!(victims(&reversed, 300, 100, 4), vec![10, 20]);
    }

    #[test]
    fn lru_victims_never_drops_current_frame_entries() {
        // 只剩本帧条目 ⇒ 一个都不淘汰（宁可暂时超额，也不让这一帧缺图）
        let entries = [(10u64, 4u64, 100u64), (20, 4, 100)];
        assert!(victims(&entries, 200, 100, 4).is_empty());
        // 混合：只淘汰陈旧的那个，本帧的留下
        let entries = [(10u64, 3u64, 100u64), (20, 4, 100)];
        assert_eq!(victims(&entries, 200, 100, 4), vec![10]);
    }

    #[test]
    fn lru_victims_noop_under_budget() {
        let entries = [(10u64, 1u64, 100u64)];
        assert!(victims(&entries, 100, 100, 2).is_empty());
    }

    #[test]
    fn caps_ladder_is_bc7_astc_etc2_rgba() {
        let all = PlatformCaps {
            bc: true,
            astc: true,
            etc2: true,
        };
        assert_eq!(all.pick(), TexFormat::Bc7);
        let mobile = PlatformCaps {
            bc: false,
            astc: true,
            etc2: true,
        };
        assert_eq!(mobile.pick(), TexFormat::Astc4x4);
        let gles = PlatformCaps {
            bc: false,
            astc: false,
            etc2: true,
        };
        assert_eq!(gles.pick(), TexFormat::Etc2Rgba8);
        let none = PlatformCaps::default();
        assert_eq!(none.pick(), TexFormat::Rgba8);
    }

    #[test]
    fn forced_policy_degrades_to_caps() {
        let mobile = PlatformCaps {
            bc: false,
            astc: true,
            etc2: true,
        };
        assert_eq!(
            FormatPolicy::Force(TexFormat::Bc7).resolve(mobile),
            TexFormat::Astc4x4
        );
        assert_eq!(
            FormatPolicy::Force(TexFormat::Rgba8).resolve(mobile),
            TexFormat::Rgba8
        );
        assert_eq!(FormatPolicy::Auto.resolve(mobile), TexFormat::Astc4x4);
    }

    #[test]
    fn semantic_maps_to_srgb_format() {
        assert_eq!(
            wgpu_format(TexFormat::Bc7, TexSemantic::Srgb),
            wgpu::TextureFormat::Bc7RgbaUnormSrgb
        );
        assert_eq!(
            wgpu_format(TexFormat::Astc4x4, TexSemantic::Linear),
            wgpu::TextureFormat::Astc {
                block: wgpu::AstcBlock::B4x4,
                channel: wgpu::AstcChannel::Unorm,
            }
        );
        assert_eq!(
            wgpu_format(TexFormat::Rgba8, TexSemantic::Srgb),
            wgpu::TextureFormat::Rgba8UnormSrgb
        );
    }

    #[test]
    fn compressed_chain_is_at_most_a_quarter_of_rgba8() {
        // 1024×1400 立绘：RGBA8 链 ≈ 7.6 MB；BC7/ASTC 链 ≈ 1.9 MB ⇒ −75%。
        let w = 1024u32;
        let h = 1400u32;
        let rgba = TexFormat::Rgba8.chain_bytes(w, h);
        let bc7 = TexFormat::Bc7.chain_bytes(w, h);
        let astc = TexFormat::Astc4x4.chain_bytes(w, h);
        let etc2 = TexFormat::Etc2Rgba8.chain_bytes(w, h);
        assert!(bc7 * 4 <= rgba + 4096, "bc7 {bc7} vs rgba {rgba}");
        assert_eq!(bc7, astc);
        assert!(etc2 * 5 <= rgba * 3, "etc2 {etc2} vs rgba {rgba}");
        // 目标：峰值显存 −60% 以上（BC7/ASTC −75%，ETC2 −62.5%）。
        assert!((rgba - astc) as f64 / rgba as f64 > 0.6);
        assert!((rgba - etc2) as f64 / rgba as f64 > 0.6);
    }

    #[test]
    fn texture_install_key_invalidates_semantic_and_wrap_changes_for_same_handle_generation() {
        let base = texture_install_key(
            7,
            64,
            64,
            TexFormat::Rgba8,
            TexSemantic::Linear,
            WrapMode::Clamp,
        );
        assert_eq!(
            base,
            texture_install_key(
                7,
                64,
                64,
                TexFormat::Rgba8,
                TexSemantic::Linear,
                WrapMode::Clamp
            )
        );
        assert_ne!(
            base,
            texture_install_key(
                7,
                64,
                64,
                TexFormat::Rgba8,
                TexSemantic::Srgb,
                WrapMode::Clamp
            ),
            "same handle/generation changing Linear→Srgb must not idempotently skip"
        );
        assert_ne!(
            base,
            texture_install_key(
                7,
                64,
                64,
                TexFormat::Rgba8,
                TexSemantic::Linear,
                WrapMode::Repeat
            ),
            "same handle/generation changing Clamp→Repeat must not idempotently skip"
        );
        assert_ne!(
            base,
            texture_install_key(
                8,
                64,
                64,
                TexFormat::Rgba8,
                TexSemantic::Linear,
                WrapMode::Clamp
            )
        );
    }

    #[test]
    fn resident_texture_reuse_requires_identical_mip_levels() {
        let fmt = wgpu::TextureFormat::Rgba8Unorm;
        let shape = |levels| TexShape {
            width: 64,
            height: 64,
            format: fmt,
            wrap: WrapMode::Clamp,
            semantic: TexSemantic::Linear,
            levels,
        };
        let old = |levels| resident_texture_matches(shape(levels), shape(levels));
        assert!(old(1));
        assert!(old(4));
        // 旧纹理只有 1 级 mip，新写入请求 4 级：禁止走“只重写像素”的复用路径。
        assert!(!resident_texture_matches(shape(1), shape(4)));
        // 反向缩减级数也不沿用旧纹理（避免高层残留/创建参数不一致）。
        assert!(!resident_texture_matches(shape(4), shape(1)));
    }

    #[test]
    fn rejected_texture_keeps_bounded_specific_reason_and_frame_reset_clears_it() {
        let mut store = ImageStore::new(16, PlatformCaps::default(), FormatPolicy::Auto);
        assert!(!store.touch(7));
        assert_eq!(store.rejected, 1);
        assert_eq!(store.reject_reasons.len(), 1);
        assert!(
            store.reject_reasons[0].contains("touch id=7"),
            "{:?}",
            store.reject_reasons
        );
        for _ in 0..40 {
            let _ = store.touch(8);
        }
        assert_eq!(store.rejected, 41);
        assert_eq!(
            store.reject_reasons.len(),
            32,
            "diagnostic ring must stay bounded"
        );
        assert!(store
            .reject_reasons
            .iter()
            .all(|r| r.contains("touch id=8")));
        store.begin_frame();
        assert_eq!(store.rejected, 0);
        assert!(
            store.reject_reasons.is_empty(),
            "per-frame diagnostics reset with the counter"
        );
    }

    /// 增量 mip：在奇数/偶数边界、单像素、内部块、贴边与整幅补丁上，逐级局部重算的 CPU
    /// 影子链必须与 `build_mip_chain` 全量重建逐字节相同（含多次连续补丁后）。
    #[test]
    fn incremental_mip_shadow_matches_full_rebuild_pixel_for_pixel() {
        let (w, h) = (67u32, 43u32);
        let mut base: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                let a = ((i * 29 + 7) & 0xFF) as u32;
                let r = (((i * 53 + 11) & 0xFF) as u32 * a) / 255;
                let g = (((i * 97 + 3) & 0xFF) as u32 * a) / 255;
                let b = (((i * 131 + 19) & 0xFF) as u32 * a) / 255;
                [r as u8, g as u8, b as u8, a as u8]
            })
            .collect();
        let full0 = build_mip_chain(w, h, &base);
        let mut mips: Vec<Vec<u8>> = full0.iter().map(|(_, _, d)| d.clone()).collect();
        let patches = [
            MipRect {
                x: 0,
                y: 0,
                w: 1,
                h: 1,
            },
            MipRect {
                x: 31,
                y: 17,
                w: 5,
                h: 7,
            },
            MipRect {
                x: 60,
                y: 40,
                w: 7,
                h: 3,
            },
            MipRect {
                x: 0,
                y: 0,
                w: w,
                h: h,
            },
            MipRect {
                x: 66,
                y: 0,
                w: 1,
                h: 43,
            },
        ];
        for (k, p) in patches.iter().copied().enumerate() {
            for row in p.y..p.y + p.h {
                for col in p.x..p.x + p.w {
                    let i = (row * w + col) as usize;
                    let v = ((k as u32 + 1) * 7919 + i as u32 * 104729) as u32;
                    let a = (v & 0xFF) as u32;
                    let r = (((v >> 8) & 0xFF) * a) / 255;
                    let g = (((v >> 16) & 0xFF) * a) / 255;
                    let b = (((v >> 24) & 0xFF) * a) / 255;
                    base[i * 4..i * 4 + 4].copy_from_slice(&[r as u8, g as u8, b as u8, a as u8]);
                }
            }
            let updates = propagate_mip_patch(w, h, &base, &mut mips, p);
            let full = build_mip_chain(w, h, &base);
            assert_eq!(updates.len(), full.len(), "patch {k}: level count");
            for (i, (lw, lh, expect)) in full.iter().enumerate() {
                let (level, rect) = updates[i];
                assert_eq!(level, (i + 1) as u32);
                assert!(
                    rect.w > 0 && rect.h > 0,
                    "patch {k} level {level}: empty rect"
                );
                assert!(
                    rect.x + rect.w <= *lw && rect.y + rect.h <= *lh,
                    "patch {k} level {level}: rect beyond {lw}x{lh}"
                );
                assert_eq!(mips[i].len(), expect.len(), "patch {k} level {level}: size");
                assert_eq!(
                    mips[i], *expect,
                    "patch {k} level {level}: incremental shadow diverged from full rebuild"
                );
                // 局部上传行带必须是影子层的紧凑子矩形拷贝。
                let packed = copy_mip_rect(&mips[i], *lw, rect);
                assert_eq!(packed.len(), rect.w as usize * rect.h as usize * 4);
                for dy in 0..rect.h {
                    let src_off = (((rect.y + dy) * *lw + rect.x) * 4) as usize;
                    let dst_off = dy as usize * rect.w as usize * 4;
                    assert_eq!(
                        &packed[dst_off..dst_off + rect.w as usize * 4],
                        &mips[i][src_off..src_off + rect.w as usize * 4]
                    );
                }
            }
        }
    }
}
