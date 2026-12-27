//! 桌面宿主字体装载：把随包字体文件映射到 FrameIR 的族名（与本 crate `BUNDLED_FONTS`
//! 及 Kotlin `BundledFontFamilies.ALL` / `DesktopWgpuWindow.registerBundledFonts` 同口径）。
//!
//! `canvas::Canvas::register_font(family, bytes)` 用 `frame_ir::font_id(family)`
//! 同一哈希登记族名；`rusera-present` 合成器写进 `TextStyle.font_id` 的族名必须
//! 与这里注册的族名一致，否则文本不落字形（`no_font`）。
//!
//! 族名是 FrameIR `font_id` 的哈希输入，必须与 Kotlin 侧逐字一致：改名等于把一个
//! 已注册族换成另一个「找不到的字体」。

/// 随包字体清单：`(FrameIR 族名, 文件名)`。
///
/// 顺序即注册顺序：`Sarasa Mono SC` 首位当默认族（`default_font`），`Unifont` 紧随
/// 作全码位兜底；其余展示族在后。族名与 Kotlin `BundledFontFamilies.ALL`、
/// `DesktopWgpuWindow.registerBundledFonts` 一一对应，不许各自另写一份。
pub const BUNDLED_FONTS: [(&str, &str); 9] = [
    ("Sarasa Mono SC", "sarasa-mono-sc-subset.ttf"),
    ("Unifont", "unifont-subset.ttf"),
    ("Rusera WenKai Mono", "lxgw-wenkai-mono-subset.ttf"),
    ("Maple Mono CN", "maple-mono-cn-subset.ttf"),
    ("Rusera Xiaolai Mono", "xiaolai-mono-subset.ttf"),
    ("Saitamaar", "saitamaar-subset.ttf"),
    ("MisakiGothic", "misaki-gothic.ttf"),
    ("Fusion Pixel 12px", "fusion-pixel-12px-subset.ttf"),
    ("Ark Pixel 12px", "ark-pixel-12px-subset.ttf"),
];

/// 由文件名反查族名：命中 [`BUNDLED_FONTS`] 用其族名，否则退回去扩展名的文件名。
pub fn family_for_file(file_name: &str) -> String {
    for (family, file) in BUNDLED_FONTS {
        if file.eq_ignore_ascii_case(file_name) {
            return family.to_string();
        }
    }
    std::path::Path::new(file_name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| file_name.to_string())
}

/// 请求族名归一：去掉空白（含全角空格 `　`），ASCII 折小写；与 Kotlin
/// `BundledFontFamilies.normalize` 同口径。
fn normalize_family(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_whitespace() && *c != '　')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// 别名归一表：`(PC/习惯写法, 折叠到的登记族名)`。只折叠到九族之一，**不新增族**；
/// 与 Kotlin `BundledFontFamilies.ALIASES` 同源。黑体系（SimHei/宋体/Meiryo/游ゴシック/
/// MS Gothic/Mincho…）折到默认族 Sarasa Mono SC。
const FAMILY_ALIASES: &[(&str, &str)] = &[
    ("ＭＳ ゴシック", "Sarasa Mono SC"),
    ("MS Gothic", "Sarasa Mono SC"),
    ("ＭＳ Ｐゴシック", "Sarasa Mono SC"),
    ("MS P Gothic", "Sarasa Mono SC"),
    ("ＭＳ 明朝", "Sarasa Mono SC"),
    ("MS Mincho", "Sarasa Mono SC"),
    ("Meiryo", "Sarasa Mono SC"),
    ("游ゴシック", "Sarasa Mono SC"),
    ("黑体", "Sarasa Mono SC"),
    ("SimHei", "Sarasa Mono SC"),
    ("宋体", "Sarasa Mono SC"),
    ("SimSun", "Sarasa Mono SC"),
    ("等线", "Sarasa Mono SC"),
    ("DengXian", "Sarasa Mono SC"),
    ("Sarasa Gothic SC", "Sarasa Mono SC"),
    ("Sarasa Mono", "Sarasa Mono SC"),
    ("更纱黑体", "Sarasa Mono SC"),
    ("更纱黑体等宽", "Sarasa Mono SC"),
    ("LXGW WenKai Mono", "Rusera WenKai Mono"),
    ("lxgw-wenkai-mono", "Rusera WenKai Mono"),
    ("LXGW WenKai", "Rusera WenKai Mono"),
    ("霞鹜文楷等宽", "Rusera WenKai Mono"),
    ("Maple Mono CN", "Maple Mono CN"),
    ("maple-mono-cn", "Maple Mono CN"),
    ("Maple Mono", "Maple Mono CN"),
    ("maple-mono", "Maple Mono CN"),
    ("Xiaolai Mono", "Rusera Xiaolai Mono"),
    ("xiaolai-mono", "Rusera Xiaolai Mono"),
    ("小赖字体等宽", "Rusera Xiaolai Mono"),
    ("小頼フォント等幅", "Rusera Xiaolai Mono"),
    ("Saitamaar", "Saitamaar"),
    ("Saitama ar", "Saitamaar"),
];

/// 把请求族名折叠到九族之一。
///
/// 优先级：登记族名（大小写/空白不敏感）> 别名表 > **原样返回**（未命中不强行折默认族，
/// 后续由文本引擎回退链兜底；与 Kotlin `resolve` 落到默认族的差别：这里把「是否缺族」
/// 留给调用方/回退链判定，不在纯函数里替默认族做选择）。
pub fn resolve_family_alias(name: &str) -> &str {
    let key = normalize_family(name);
    for (family, _) in BUNDLED_FONTS {
        if normalize_family(family) == key {
            return family;
        }
    }
    for (alias, target) in FAMILY_ALIASES {
        if normalize_family(alias) == key {
            return target;
        }
    }
    name
}

/// 运行期定位默认字体目录；绝不把构建机源码路径编进二进制。
///
/// 顺序：`RUSERA_FONT_DIR`（显式且存在）→ 可执行文件旁 `fonts` / `assets/fonts`
/// → 可执行文件祖先 / 当前目录下的仓库布局候选。全部不存在返回 `None`。
pub fn default_font_dir() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok();
    let cwd = std::env::current_dir().ok();
    default_font_dir_from(
        std::env::var_os("RUSERA_FONT_DIR").as_deref(),
        exe.as_deref(),
        cwd.as_deref(),
    )
}

fn default_font_dir_from(
    configured: Option<&std::ffi::OsStr>,
    exe: Option<&std::path::Path>,
    cwd: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    if let Some(raw) = configured.filter(|raw| !raw.is_empty()) {
        let path = std::path::PathBuf::from(raw);
        if path.is_dir() {
            return Some(path);
        }
    }
    const SOURCE_LAYOUTS: [&str; 4] = [
        "app/src/main/assets/fonts",
        "workspace-android/app/src/main/assets/fonts",
        "render/src/jvmMain/resources/fonts",
        "workspace-android/render/src/jvmMain/resources/fonts",
    ];
    let mut candidates = Vec::new();
    if let Some(exe_dir) = exe.and_then(std::path::Path::parent) {
        candidates.push(exe_dir.join("fonts"));
        candidates.push(exe_dir.join("assets").join("fonts"));
        for ancestor in exe_dir.ancestors().take(8) {
            for rel in SOURCE_LAYOUTS {
                candidates.push(ancestor.join(rel));
            }
        }
    }
    if let Some(cwd) = cwd {
        for rel in SOURCE_LAYOUTS {
            candidates.push(cwd.join(rel));
        }
    }
    candidates.into_iter().find(|path| path.is_dir())
}

/// 字体目录选择（`rusera-desktop-native` 的 `--assets` / `--game-dir` 口径，抽到 lib
/// 以便单测）：
///
/// 1. `--assets`（显式指定，原样返回，不校验存在性——与既有行为一致）；
/// 2. `<game>/font`：真实游戏根（eraTW 4.981）的字体目录是**单数 `font/`**，优先；
/// 3. `<game>/assets/fonts`：旧回退（随包 assets 布局）；
/// 4. `<game>/fonts`：旧回退（复数）；
/// 5. [`default_font_dir`]：repo 内随包字体。
///
/// 游戏根只读：只做 `is_dir()` 探测，不创建目录。
pub fn pick_font_dir(
    assets: Option<&std::path::Path>,
    game_dir: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    if let Some(dir) = assets {
        return Some(dir.to_path_buf());
    }
    if let Some(game) = game_dir {
        for cand in [
            game.join(GameResourceKind::Font.dir_name()),
            game.join("assets").join("fonts"),
            game.join("fonts"),
        ] {
            if cand.is_dir() {
                return Some(cand);
            }
        }
    }
    default_font_dir()
}

/// 游戏根下的资源子目录（真实游戏根 eraTW 4.981：`resources/`、`font/`（单数）、
/// `sound/`；只读根，仅作路径根化）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameResourceKind {
    /// 图像/素材：`resources/`。
    Resources,
    /// 字体：`font/`（单数，区别于 repo 随包 `assets/fonts`）。
    Font,
    /// 音频：`sound/`。
    Sound,
}

impl GameResourceKind {
    /// 相对游戏根的子目录名（固定白名单，不接受调用方拼路径）。
    pub const fn dir_name(self) -> &'static str {
        match self {
            GameResourceKind::Resources => "resources",
            GameResourceKind::Font => "font",
            GameResourceKind::Sound => "sound",
        }
    }

    /// 该类资源的根目录：`<game_root>/<dir_name>`（纯拼接，不访问文件系统）。
    pub fn root(self, game_root: &std::path::Path) -> std::path::PathBuf {
        game_root.join(self.dir_name())
    }

    /// 把资源相对路径根化到 `<game_root>/<dir_name>/<rel>`。
    ///
    /// 只读路径解析（不 touch 文件系统）。**越界拒收**返回 `None`：
    /// - `rel` 为空 / 只有 `.`（没有实际文件分量）；
    /// - `rel` 含根分量/盘符前缀（绝对路径）；
    /// - `rel` 含 `..`（试图逃出资源根）；
    /// - 拼接结果的分量序列不是 `<root 分量…>/<dir_name>/<rel 的 Normal 分量…>`。
    ///
    /// 设计裁决（闭合）：本函数只做纯词法根化、不读盘，故不做 `canonicalize`
    /// （解析目标可能尚不存在）；符号链接指向根外的硬保证由资源加载层在 `open` 成功后
    /// 补 `canonicalize` 前缀校验，属后续资源加载层，不在本纯函数内。
    pub fn resolve(
        self,
        game_root: &std::path::Path,
        rel: &std::path::Path,
    ) -> Option<std::path::PathBuf> {
        use std::path::Component;
        let mut normals: Vec<&std::ffi::OsStr> = Vec::new();
        for comp in rel.components() {
            match comp {
                Component::Normal(s) => normals.push(s),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
            }
        }
        if normals.is_empty() {
            return None;
        }
        let root = self.root(game_root);
        // normals 已逐项限定为 Normal 分量并逐个 join 到词法 root；逐分量回核同义反复。
        Some(normals.iter().fold(root, |acc, n| acc.join(n)))
    }
}

/// 从一个 OpenType Collection（TTC）拆出全部独立 sfnt 字面。
///
/// Swash/cosmic-text 的 register_font 接收单字面数据；直接把整个 ttcf 容器丢进去
/// 只能识别第 0 面甚至解析失败。这里按 OpenType TTC 规范逐面重排表目录和表数据，
/// 更新 head.checkSumAdjustment，并用 ttf-parser 读取真实内部族名（ID 16/1）。
pub fn ttc_faces(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    fn u16_at(b: &[u8], at: usize) -> Option<u16> {
        Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
    }
    fn u32_at(b: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
    }
    fn sum_padded(data: &[u8]) -> u32 {
        let mut sum = 0u32;
        let mut chunks = data.chunks_exact(4);
        for c in &mut chunks {
            sum = sum.wrapping_add(u32::from_be_bytes([c[0], c[1], c[2], c[3]]));
        }
        let rem = chunks.remainder();
        if !rem.is_empty() {
            let mut tail = [0u8; 4];
            tail[..rem.len()].copy_from_slice(rem);
            sum = sum.wrapping_add(u32::from_be_bytes(tail));
        }
        sum
    }
    if bytes.get(0..4) != Some(b"ttcf") {
        return Err("not a TrueType Collection (missing ttcf magic)".to_string());
    }
    let count = ttf_parser::fonts_in_collection(bytes).ok_or("bad TTC header")?;
    if count == 0 || count > 4096 {
        return Err(format!("invalid TTC face count {count}"));
    }
    let mut faces = Vec::with_capacity(count as usize);
    for index in 0..count {
        let face_offset = u32_at(bytes, 12 + index as usize * 4).ok_or("truncated TTC offset table")? as usize;
        let flavor = u32_at(bytes, face_offset).ok_or("TTC face offset out of range")?;
        if !matches!(flavor, 0x0001_0000 | 0x4F54_544F | 0x7472_7565 | 0x7479_7031) {
            return Err(format!("TTC face {index}: invalid sfnt flavor {flavor:#010x}"));
        }
        let n = u16_at(bytes, face_offset + 4).ok_or("truncated sfnt table count")? as usize;
        if n == 0 || n > 512 {
            return Err(format!("TTC face {index}: invalid table count {n}"));
        }
        let dir_len = 12usize.checked_add(n.checked_mul(16).ok_or("table count overflow")?).ok_or("table dir overflow")?;
        let mut out = vec![0u8; dir_len];
        out[..12].copy_from_slice(bytes.get(face_offset..face_offset + 12).ok_or("truncated sfnt offset table")?);
        let mut head_pos = None;
        for t in 0..n {
            let rec = face_offset + 12 + t * 16;
            let raw = bytes.get(rec..rec + 16).ok_or("truncated sfnt table record")?;
            let old_off = u32::from_be_bytes(raw[8..12].try_into().unwrap()) as usize;
            let len = u32::from_be_bytes(raw[12..16].try_into().unwrap()) as usize;
            let src_end = old_off.checked_add(len).ok_or("TTC table range overflow")?;
            let table = bytes.get(old_off..src_end).ok_or("TTC table out of range")?;
            while out.len() % 4 != 0 { out.push(0); }
            let new_off = out.len();
            out.extend_from_slice(table);
            let dst = 12 + t * 16;
            out[dst..dst + 8].copy_from_slice(&raw[..8]);
            out[dst + 8..dst + 12].copy_from_slice(&(new_off as u32).to_be_bytes());
            out[dst + 12..dst + 16].copy_from_slice(&(len as u32).to_be_bytes());
            if &raw[..4] == b"head" && len >= 12 { head_pos = Some(new_off); }
        }
        if let Some(pos) = head_pos {
            out[pos + 8..pos + 12].fill(0);
            while out.len() % 4 != 0 { out.push(0); }
            let adjustment = 0xB1B0_AFBAu32.wrapping_sub(sum_padded(&out));
            out[pos + 8..pos + 12].copy_from_slice(&adjustment.to_be_bytes());
        }
        let face = ttf_parser::Face::parse(bytes, index).map_err(|e| format!("TTC face {index}: {e:?}"))?;
        // 英文 Windows Unicode 名优先作注册键；没有时退到任意 Unicode 记录。
        let mut best: Option<(u8, String)> = None;
        for name in face.names() {
            if name.name_id != 1 && name.name_id != 16 { continue; }
            let Some(text) = name.to_string() else { continue; };
            let text = text.trim().trim_matches('\0').to_string();
            if text.is_empty() || text.len() > 128 || text.chars().any(|c| c.is_control()) { continue; }
            let score = match (name.name_id, name.platform_id, name.language_id) {
                (16, ttf_parser::PlatformId::Windows, 0x0409) => 0,
                (1, ttf_parser::PlatformId::Windows, 0x0409) => 1,
                (16, ttf_parser::PlatformId::Unicode, _) => 2,
                (1, ttf_parser::PlatformId::Unicode, _) => 3,
                (16, _, _) => 4,
                _ => 5,
            };
            if best.as_ref().map(|(s, _)| score < *s).unwrap_or(true) { best = Some((score, text)); }
        }
        let family = best.map(|(_, s)| s).unwrap_or_else(|| format!("TTC face {index}"));
        faces.push((family, out));
    }
    Ok(faces)
}

/// 带源路径的字体资产（title DEMO 真实装载/校验用，不丢字节来源）。
#[derive(Clone, Debug)]
pub struct LoadedFont {
    pub path: std::path::PathBuf,
    pub family: String,
    pub bytes: Vec<u8>,
}

/// 读一个目录（及其 `fonts/` 子目录）里的 `.ttf` / `.otf`，按族名排序返回。
/// 读失败的文件跳过（返回列表里没有它）；目录不存在 = 空表。
pub fn load_font_assets(dir: &std::path::Path) -> Vec<(String, Vec<u8>)> {
    load_font_assets_detailed(dir)
        .into_iter()
        .map(|font| (font.family, font.bytes))
        .collect()
}

/// 同 [`load_font_assets`] 的扫描/去重口径，但保留源文件路径。
///
/// 输出顺序 = [`BUNDLED_FONTS`] 登记表顺序（默认族 `Sarasa Mono SC` 在首位，供文本
/// 引擎选 `default_font`）；目录里登记表之外的未知文件排后，按族名排序。
pub fn load_font_assets_detailed(dir: &std::path::Path) -> Vec<LoadedFont> {
    let mut by_file: std::collections::BTreeMap<String, LoadedFont> =
        std::collections::BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    for root in [dir.to_path_buf(), dir.join("fonts")] {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
            let is_ttc = ext.eq_ignore_ascii_case("ttc");
            if !(ext.eq_ignore_ascii_case("ttf") || ext.eq_ignore_ascii_case("otf") || is_ttc) {
                continue;
            }
            let Ok(raw) = std::fs::read(&path) else { continue; };
            if is_ttc {
                // 每个字面是独立可注册字体，实际内部族名区分 MS Gothic / MS UI Gothic / MS Mincho 等；
                // 个别坏面跳过，不让一个坏 face 抹掉同一 TTC 中其余有效面。
                let Ok(faces) = ttc_faces(&raw) else { continue; };
                for (index, (family, bytes)) in faces.into_iter().enumerate() {
                    if seen.insert(family.clone()) {
                        by_file.insert(
                            format!("{}#{index:04}", name.to_ascii_lowercase()),
                            LoadedFont { path: path.clone(), family, bytes },
                        );
                    }
                }
            } else {
                let family = family_for_file(&name);
                // 只有真正读成功的文件才占用族名：前面目录里的坏文件不能把 fonts/ 下
                // 同族有效字体挡掉。旧 TTF/OTF 路径保持原字节与文件名族名兼容。
                if seen.insert(family.clone()) {
                    by_file.insert(
                        name.to_ascii_lowercase(),
                        LoadedFont { path, family, bytes: raw },
                    );
                }
            }
        }
    }
    let mut out: Vec<LoadedFont> = Vec::with_capacity(by_file.len());
    let mut remaining: Vec<LoadedFont> = Vec::new();
    for (_, file) in BUNDLED_FONTS {
        if let Some(item) = by_file.remove(&file.to_ascii_lowercase()) {
            out.push(item);
        }
    }
    remaining.extend(by_file.into_values());
    remaining.sort_by(|a, b| a.family.cmp(&b.family));
    out.extend(remaining);
    out
}

/// 读取已解析 sfnt 的英文/Unicode 主族名（ID 16 优先于 ID 1）。
fn primary_font_family(bytes: &[u8], index: u32) -> Option<String> {
    let face = ttf_parser::Face::parse(bytes, index).ok()?;
    let mut best: Option<(u8, String)> = None;
    for name in face.names() {
        if name.name_id != 1 && name.name_id != 16 { continue; }
        let Some(text) = name.to_string() else { continue; };
        let text = text.trim().trim_matches(char::from(0)).to_string();
        if text.is_empty() || text.len() > 128 || text.chars().any(|c| c.is_control()) { continue; }
        let score = match (name.name_id, name.platform_id, name.language_id) {
            (16, ttf_parser::PlatformId::Windows, 0x0409) => 0,
            (1, ttf_parser::PlatformId::Windows, 0x0409) => 1,
            (16, ttf_parser::PlatformId::Unicode, _) => 2,
            (1, ttf_parser::PlatformId::Unicode, _) => 3,
            (16, _, _) => 4,
            _ => 5,
        };
        if best.as_ref().map(|(s, _)| score < *s).unwrap_or(true) { best = Some((score, text)); }
    }
    best.map(|(_, s)| s)
}

/// 原版在中文 Windows 上按配置字体名「黑体」用系统 SimHei；最新资源只随包
/// MS Gothic/MS Mincho（日文字形缺若干简体字）与 Saitamaar。这里读取本机已安装的
/// 中文回退字体，追加到已拆面的资源字体之后；不复制、不随仓分发系统字体。
/// RUSERA_SYSTEM_FONT_DIR 可显式指定字体目录（测试/便携环境）。
pub fn load_system_cjk_fallback() -> Vec<(String, Vec<u8>)> {
    let dir = std::env::var_os("RUSERA_SYSTEM_FONT_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| {
        let windir = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from("C:/Windows"));
        windir.join("Fonts")
    });
    for name in ["simhei.ttf", "msyh.ttc"] {
        let path = dir.join(name);
        let Ok(raw) = std::fs::read(&path) else { continue; };
        if name.ends_with(".ttc") {
            if let Ok(mut faces) = ttc_faces(&raw) {
                if let Some(face) = faces.drain(..).next() { return vec![face]; }
            }
        } else if let Some(family) = primary_font_family(&raw, 0) {
            return vec![(family, raw)];
        }
    }
    Vec::new()
}

/// 读单个字体文件，族名用 `family`（缺省用文件名映射）。
pub fn load_single_font(
    path: &std::path::Path,
    family: Option<&str>,
) -> Result<(String, Vec<u8>), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("读字体 {} 失败: {e}", path.display()))?;
    if path.extension().and_then(|s| s.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("ttc")) {
        let mut faces = ttc_faces(&bytes).map_err(|e| format!("解析 {} 失败: {e}", path.display()))?;
        let mut chosen = faces.remove(0);
        if let Some(want) = family.filter(|f| !f.is_empty()) {
            let key = normalize_family(want);
            if let Some(found) = faces.into_iter().chain(std::iter::once(chosen.clone())).find(|(n, _)| normalize_family(n) == key) {
                chosen = found;
            } else {
                return Ok((want.to_string(), chosen.1));
            }
        }
        return Ok(chosen);
    }
    let fam = match family {
        Some(f) if !f.is_empty() => f.to_string(),
        _ => {
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            family_for_file(&name)
        }
    };
    Ok((fam, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_folds_aliases_and_unknown_passes_through() {
        let cases: &[(&str, &str)] = &[
            // 登记族名大小写/空白不敏感，原样折回族名
            ("Saitamaar", "Saitamaar"),
            ("  sarasa mono sc ", "Sarasa Mono SC"),
            // 黑体系 / 旧 PC 字体名 → 默认族 Sarasa Mono SC
            ("MS Gothic", "Sarasa Mono SC"),
            ("ＭＳ ゴシック", "Sarasa Mono SC"),
            ("MS Mincho", "Sarasa Mono SC"),
            ("ＭＳ 明朝", "Sarasa Mono SC"),
            ("Meiryo", "Sarasa Mono SC"),
            ("游ゴシック", "Sarasa Mono SC"),
            ("SimHei", "Sarasa Mono SC"),
            // 其余习惯写法折到对应登记族
            ("LXGW WenKai Mono", "Rusera WenKai Mono"),
            ("maple-mono-cn", "Maple Mono CN"),
            ("Xiaolai Mono", "Rusera Xiaolai Mono"),
            // 未命中：原样返回，不强行折默认族
            ("完全未知字体", "完全未知字体"),
            ("", ""),
        ];
        for (input, expected) in cases {
            assert_eq!(resolve_family_alias(input), *expected, "input={input:?}");
        }
    }

    #[test]
    fn alias_targets_are_registered_families() {
        let known: std::collections::BTreeSet<&str> =
            BUNDLED_FONTS.iter().map(|(f, _)| *f).collect();
        for (_alias, target) in FAMILY_ALIASES {
            assert!(
                known.contains(target),
                "别名 {_alias:?} 折叠到未登记族 {target:?}"
            );
        }
    }

    #[test]
    fn font_loader_accepts_mixed_case_ext_and_does_not_reserve_family_for_unreadable_file() {
        let dir = std::env::temp_dir().join(format!("rusera-desktop-fonts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("fonts")).unwrap();
        // 根目录同族文件名是目录（read 必失败）；旧实现先 seen.insert 会把 fonts/ 下真正
        // 可读的同名字体挡掉。现在只有读取成功后才占用族名。
        std::fs::create_dir(dir.join("sarasa-mono-sc-subset.ttf")).unwrap();
        std::fs::write(dir.join("fonts/sarasa-mono-sc-subset.ttf"), b"font-bytes").unwrap();
        // 混合大小写扩展名也必须识别（不能只枚举 ttf/otf/TTF/OTF）。
        std::fs::write(dir.join("Mixed.TtF"), b"mixed").unwrap();
        let loaded = load_font_assets_detailed(&dir);
        let sarasa = loaded
            .iter()
            .find(|f| f.family == "Sarasa Mono SC")
            .expect("unreadable root entry must not reserve family before successful read");
        assert_eq!(sarasa.bytes, b"font-bytes");
        let mixed = loaded
            .iter()
            .find(|f| f.path.file_name().and_then(|n| n.to_str()) == Some("Mixed.TtF"))
            .expect("mixed-case extension must be accepted");
        assert_eq!(mixed.bytes, b"mixed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_font_dir_resolves_runtime_layout_and_honors_explicit_override() {
        let root = std::env::temp_dir().join(format!(
            "rusera-desktop-runtime-fonts-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let exe_dir = root.join("target").join("debug");
        let cwd = root.join("unrelated");
        let layout_fonts = root.join("workspace-android/app/src/main/assets/fonts");
        let explicit = root.join("custom-fonts");
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir_all(&layout_fonts).unwrap();
        std::fs::create_dir_all(&explicit).unwrap();
        let exe = exe_dir.join("rusera-desktop-native.exe");
        assert_eq!(
            default_font_dir_from(None, Some(&exe), Some(&cwd)),
            Some(layout_fonts)
        );
        assert_eq!(
            default_font_dir_from(Some(explicit.as_os_str()), Some(&exe), Some(&cwd)),
            Some(explicit)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ttc_faces_relocates_real_sfnt_tables_and_registers_internal_family() {
        let asset = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../canvas/tests/assets/rusera-gothic-subset.ttf");
        let ttf = std::fs::read(&asset).expect("repository real TTF fixture");
        assert_ne!(ttf_parser::fonts_in_collection(&ttf), Some(1));
        // Wrap the real sfnt as one-face TTC: relocate each table offset by header size.
        let base = 16u32;
        let mut ttc = Vec::new();
        ttc.extend_from_slice(b"ttcf");
        ttc.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        ttc.extend_from_slice(&1u32.to_be_bytes());
        ttc.extend_from_slice(&base.to_be_bytes());
        let mut face = ttf.clone();
        let n = u16::from_be_bytes([face[4], face[5]]) as usize;
        for i in 0..n {
            let p = 12 + i * 16 + 8;
            let old = u32::from_be_bytes(face[p..p + 4].try_into().unwrap());
            face[p..p + 4].copy_from_slice(&(old + base).to_be_bytes());
        }
        ttc.extend_from_slice(&face);
        assert_eq!(ttf_parser::fonts_in_collection(&ttc), Some(1));
        let faces = ttc_faces(&ttc).expect("real sfnt wrapped as TTC must split");
        assert_eq!(faces.len(), 1);
        let (family, extracted) = &faces[0];
        assert!(!family.is_empty());
        assert_eq!(&extracted[..4], &ttf[..4]);
        let parsed = ttf_parser::Face::parse(extracted, 0).expect("standalone extracted face parses");
        assert!(parsed.glyph_index('A').is_some());
        assert!(parsed.names().into_iter().any(|n| n.name_id == 1 && n.to_string().is_some()));
        assert!(ttc_faces(&ttf).is_err(), "standalone sfnt is not a collection");

        let dir = std::env::temp_dir().join(format!("rusera-font-ttc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("real.ttc"), &ttc).unwrap();
        let loaded = load_font_assets_detailed(&dir);
        assert_eq!(loaded.len(), 1);
        assert_eq!(&loaded[0].family, family);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
