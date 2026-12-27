//! 桌面宿主资源解码：把游戏根 `resources/` 下的位图解码成 RGBA8 紧排字节，喂入
//! [`crate::GfxBlobStore`]。
//!
//! 支持格式（离线缓存 + 三闸复核后落依赖）：
//! - PNG：`png` crate（既有依赖；索引/灰度/透明经 `Transformations::EXPAND` 统一 RGBA8）；
//! - WebP：`image-webp` 0.2.5（纯 Rust；锁文件已钉版本，缓存可解包）；
//! - GIF：动画全帧解码在 [`crate::image_decode`]（`gif` 0.14 关默认特性）；本模块只产出
//!   GfxBlobStore 单帧位图，动画帧序列不走这里。
//!
//! 尚未接入（不引入离线拉不到的依赖）：
//! - JPEG（语料仅 1 张 `openstory.jpg`；`jpeg-decoder` 0.3.2 虽在锁内，未评估三闸）。
//!
//! 路径安全：相对路径先经 [`fonts::GameResourceKind::Resources`] 词法根化，含 `..` /
//! 根分量 / 盘符前缀 / 空分量一律拒收；符号链接指向根外的硬校验由后续资源加载层补足
//! （`fonts::GameResourceKind::resolve` 为纯词法根化，不读盘）。

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::fonts::GameResourceKind;

/// 解码后的位图：RGBA8 行主序、无填充；`rgba8.len() == width * height * 4`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba8: Vec<u8>,
}

/// 把资源相对路径根化到 `<game_root>/resources/<rel>`；越界拒收返回 `None`。
pub fn resolve_resource(game_root: &Path, rel: &Path) -> Option<PathBuf> {
    GameResourceKind::Resources.resolve(game_root, rel)
}

/// 读盘并解码一个资源文件（PNG / WebP）；路径越界、读盘失败、格式不支持或解码失败
/// 都返回带上下文的 `Err`。
pub fn load_resource(game_root: &Path, rel: &Path) -> Result<DecodedImage, String> {
    let path = resolve_resource(game_root, rel)
        .ok_or_else(|| format!("resource path escapes resources root: {rel:?}"))?;
    let bytes = std::fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    decode_image(&bytes)
}

/// 按字节魔数识别并解码 PNG / WebP；其余格式返回 `Err`（不按扩展名猜）。
pub fn decode_image(bytes: &[u8]) -> Result<DecodedImage, String> {
    if is_png(bytes) {
        decode_png(bytes)
    } else if is_webp(bytes) {
        decode_webp(bytes)
    } else {
        Err("unsupported image format: expected PNG or WebP bytes".to_string())
    }
}

fn is_png(bytes: &[u8]) -> bool {
    const SIG: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
    bytes.len() >= SIG.len() && bytes[..SIG.len()] == SIG
}

fn is_webp(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
}

fn decode_png(bytes: &[u8]) -> Result<DecodedImage, String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    // EXPAND 展开调色板/灰度/透明通道；STRIP_16 把每通道降为高 8 位，消费端统一收 RGBA8。
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("png read_info: {e}"))?;
    let info = reader.info().clone();
    let (color_type, _bit_depth) = reader.output_color_type();
    let buf_len = reader
        .output_buffer_size()
        .ok_or_else(|| "png output buffer size unavailable".to_string())?;
    let mut raw = vec![0u8; buf_len];
    reader
        .next_frame(&mut raw)
        .map_err(|e| format!("png next_frame: {e}"))?;
    let rgba8 = match color_type {
        png::ColorType::Rgba => raw,
        png::ColorType::Rgb => expand_rgb_to_rgba(&raw),
        png::ColorType::Grayscale => expand_gray_to_rgba(&raw, true),
        png::ColorType::GrayscaleAlpha => expand_gray_to_rgba(&raw, false),
        png::ColorType::Indexed => {
            // EXPAND 后理论上不可达；保留显式错误而非静默错色。
            return Err("indexed PNG 未被 EXPAND 展开（png 变换配置异常）".to_string());
        }
    };
    Ok(DecodedImage {
        width: info.width,
        height: info.height,
        rgba8,
    })
}

fn expand_rgb_to_rgba(rgb: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgb.len() / 3 * 4);
    for chunk in rgb.chunks_exact(3) {
        out.extend_from_slice(chunk);
        out.push(255);
    }
    out
}

fn expand_gray_to_rgba(raw: &[u8], gray_only: bool) -> Vec<u8> {
    let (bytes_per_pixel, cap) = if gray_only {
        (1usize, raw.len() * 4)
    } else {
        (2, raw.len() / 2 * 4)
    };
    let mut out = Vec::with_capacity(cap);
    for pixel in raw.chunks_exact(bytes_per_pixel) {
        let g = pixel[0];
        let a = if gray_only { 255 } else { pixel[1] };
        out.extend_from_slice(&[g, g, g, a]);
    }
    out
}

fn decode_webp(bytes: &[u8]) -> Result<DecodedImage, String> {
    let mut decoder = image_webp::WebPDecoder::new(std::io::Cursor::new(bytes))
        .map_err(|e| format!("webp decoder: {e}"))?;
    let (width, height) = decoder.dimensions();
    let bpp = if decoder.has_alpha() { 4 } else { 3 };
    let buf_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|p| p.checked_mul(bpp))
        .ok_or_else(|| "webp dimensions overflow".to_string())?;
    let mut raw = vec![0u8; buf_len];
    decoder
        .read_image(&mut raw)
        .map_err(|e| format!("webp read_image: {e}"))?;
    let rgba8 = match bpp {
        4 => raw,
        3 => expand_rgb_to_rgba(&raw),
        n => return Err(format!("webp channel count {n} not supported")),
    };
    Ok(DecodedImage {
        width,
        height,
        rgba8,
    })
}

// ── 精灵名 → 文件索引（CSV 表装载） ──────────────────────────────────────────

/// 精灵名 → `resources/` 内相对路径索引（只读装载）。
///
/// 口径对齐 Kotlin `ResourceContents.kt:265-294`：第 1 列精灵名按 ASCII 大写登记，
/// 第 2 列图源文件相对 CSV 所在目录；`ANIME` 行、缺扩展名行、形态非法（`..`/绝对路径/
/// 盘符/冒号）行一律跳过。同名后到者保留先登者（与 `TryAdd` 丢弃语义一致）。
#[derive(Default, Debug, Clone)]
pub struct SpriteIndex {
    by_name: HashMap<String, PathBuf>,
}

impl SpriteIndex {
    /// 扫 `<game_root>/resources/**/*.csv` 建表；读不到 / 非法行静默跳过。
    pub fn load(game_root: &Path) -> Self {
        let base = GameResourceKind::Resources.root(game_root);
        let mut index = Self::default();
        for csv in walk_csv(&base) {
            let Ok(bytes) = std::fs::read(&csv) else {
                continue;
            };
            // 素材镜像 CSV 为 UTF-8；非 UTF-8（CP932/GBK）语料若接入，需另引解码库。
            let text = String::from_utf8_lossy(&bytes);
            let csv_dir = csv
                .parent()
                .and_then(|p| p.strip_prefix(&base).ok())
                .map(Path::to_path_buf)
                .unwrap_or_default();
            for line in text.lines() {
                let Some((name, rel)) = parse_csv_row(line, &csv_dir) else {
                    continue;
                };
                index.by_name.entry(name).or_insert(rel);
            }
        }
        index
    }

    /// 按名查（大小写不敏感；Kotlin 登记口径 = uppercase）。
    pub fn resolve(&self, name: &str) -> Option<&PathBuf> {
        let key = name.trim().to_ascii_uppercase();
        self.by_name.get(&key)
    }

    /// 已登记精灵数。
    pub fn len(&self) -> usize {
        self.by_name.len()
    }

    /// 是否空表。
    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }
}

/// 解析 `<img src=...>` / PRINT_IMG / SETBGIMAGE 的资源名：
///
/// - 含路径分量（`/`、`\`）→ 直查 resources 根（词法根化，越界拒收）；
/// - 否则先按精灵名查 [`SpriteIndex`]（允许 `ITEM.SWORD` 这类名字带点的合法精灵）；
/// - 未登记且含 `.` → 视为裸文件名直查 resources 根；
/// - 都查不到返回 `None`（调用方静默留白，不画）。
pub fn resolve_image_src(game_root: &Path, index: &SpriteIndex, src: &str) -> Option<PathBuf> {
    let src = src.trim();
    if src.is_empty() {
        return None;
    }
    if src.contains('/') || src.contains('\\') {
        return resolve_resource(game_root, Path::new(src));
    }
    if let Some(rel) = index.resolve(src) {
        return resolve_resource(game_root, rel);
    }
    if src.contains('.') {
        return resolve_resource(game_root, Path::new(src));
    }
    None
}

/// 递归收集目录下全部 `.csv`（大小写不敏感），按路径确定性排序；用 canonical
/// 路径集合阻断符号链接/junction 成环，不跟随重复目录。
fn walk_csv(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut visited = HashSet::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(canonical) = std::fs::canonicalize(&current) else {
            continue;
        };
        if !visited.insert(canonical) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            if path.is_dir() {
                stack.push(path);
            } else if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("csv"))
            {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// 解析一条 CSV 行；返回 `(大写精灵名, 相对 resources 的文件路径)`。非法行返回 `None`。
fn parse_csv_row(line: &str, csv_dir: &Path) -> Option<(String, PathBuf)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with(';') {
        return None;
    }
    let mut tokens = line.split(',');
    let name = tokens.next()?.trim().to_ascii_uppercase();
    let second = tokens.next()?.trim().to_string();
    if name.is_empty() || second.is_empty() {
        return None;
    }
    // 动画精灵行：图源是 ANIME 标记，不是文件（ResourceContents.kt:269-281）。
    if second.eq_ignore_ascii_case("ANIME") {
        return None;
    }
    // 缺扩展名 → 警告并跳过（ResourceContents.kt:282-285）。
    if !second.contains('.') {
        return None;
    }
    let file = second.replace('\\', "/");
    if !is_safe_relative(&file) {
        return None;
    }
    let rel = if csv_dir.as_os_str().is_empty() {
        PathBuf::from(&file)
    } else {
        csv_dir.join(&file)
    };
    Some((name, rel))
}

/// 资源相对路径形态闸（对齐 Kotlin `isSafeResourceRelativePath`）：拒空、根分量、盘符、
/// 冒号、`.` / `..` 段。
fn is_safe_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.starts_with('\\')
        && !path.contains(':')
        && path.split('/').all(|seg| seg != "." && seg != "..")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_png_expands_to_rgba_via_expand_transform() {
        let mut buf = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut buf, 2, 1);
            encoder.set_color(png::ColorType::Indexed);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_palette(&[255u8, 0, 0, 0, 0, 255]);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[0u8, 1]).unwrap();
        }
        let img = decode_image(&buf).expect("indexed PNG 经 EXPAND 解码");
        assert_eq!((img.width, img.height), (2, 1));
        assert_eq!(img.rgba8.len(), 8);
        assert_eq!(&img.rgba8[0..4], &[255, 0, 0, 255]);
        assert_eq!(&img.rgba8[4..8], &[0, 0, 255, 255]);
    }

    #[test]
    fn sixteen_bit_png_variants_are_stripped_to_rgba8() {
        for color in [
            png::ColorType::Rgba,
            png::ColorType::Rgb,
            png::ColorType::Grayscale,
            png::ColorType::GrayscaleAlpha,
        ] {
            let mut buf = Vec::new();
            {
                let mut encoder = png::Encoder::new(&mut buf, 1, 1);
                encoder.set_color(color);
                encoder.set_depth(png::BitDepth::Sixteen);
                let mut writer = encoder.write_header().unwrap();
                let data: &[u8] = match color {
                    png::ColorType::Rgba => &[0x12, 0x34, 0xAB, 0xCD, 0x00, 0xFF, 0xFF, 0xFF],
                    png::ColorType::Rgb => &[0x12, 0x34, 0xAB, 0xCD, 0x00, 0xFF],
                    png::ColorType::Grayscale => &[0xAB, 0xCD],
                    png::ColorType::GrayscaleAlpha => &[0xAB, 0xCD, 0xFF, 0x00],
                    _ => unreachable!(),
                };
                writer.write_image_data(data).unwrap();
            }
            let img = decode_image(&buf).expect("16-bit PNG must decode to RGBA8");
            assert_eq!((img.width, img.height), (1, 1));
            assert_eq!(img.rgba8.len(), 4, "color={color:?}");
            let expected: &[u8] = match color {
                png::ColorType::Rgba => &[0x12, 0xAB, 0x00, 0xFF],
                png::ColorType::Rgb => &[0x12, 0xAB, 0x00, 0xFF],
                png::ColorType::Grayscale => &[0xAB, 0xAB, 0xAB, 0xFF],
                png::ColorType::GrayscaleAlpha => &[0xAB, 0xAB, 0xAB, 0xFF],
                _ => unreachable!(),
            };
            assert_eq!(img.rgba8, expected, "color={color:?}");
        }
    }

    fn temp_root(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "rusera-assets-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ))
    }

    #[test]
    fn direct_path_resolves_under_resources() {
        let root = temp_root("direct");
        let dir = root.join("resources").join("MISC");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("title.webp"), b"RIFF....WEBP").unwrap();
        let index = SpriteIndex::load(&root);
        let resolved = resolve_image_src(&root, &index, "MISC/title.webp").unwrap();
        assert!(resolved.starts_with(root.join("resources")));
        assert!(resolved.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sprite_name_resolves_from_csv_case_insensitive() {
        let root = temp_root("sprite");
        let csv_dir = root.join("resources").join("MISC");
        std::fs::create_dir_all(&csv_dir).unwrap();
        std::fs::write(
            csv_dir.join("list.csv"),
            "TW_title,title.webp,0,0,1041,16\n",
        )
        .unwrap();
        let index = SpriteIndex::load(&root);
        assert_eq!(index.len(), 1);
        let rel = index.resolve("TW_TITLE").unwrap();
        assert_eq!(rel, &PathBuf::from("MISC").join("title.webp"));
        assert_eq!(index.resolve("tw_title").unwrap(), rel);
        let resolved = resolve_image_src(&root, &index, "TW_title").unwrap();
        assert!(resolved.starts_with(root.join("resources")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn duplicate_sprite_priority_is_path_sorted_and_first_row_wins() {
        let root = temp_root("duplicate-priority");
        let dir = root.join("resources");
        std::fs::create_dir_all(&dir).unwrap();
        // 创建顺序故意与排序相反；目录枚举顺序不应参与裁决。
        std::fs::write(dir.join("z.csv"), "SAME,from_z.webp\n").unwrap();
        std::fs::write(
            dir.join("a.csv"),
            "SAME,from_a_winner.webp\nSAME,from_a_second.webp\n",
        )
        .unwrap();

        for _ in 0..3 {
            let index = SpriteIndex::load(&root);
            assert_eq!(
                index.resolve("same"),
                Some(&PathBuf::from("from_a_winner.webp")),
                "同一 CSV 内仍由先出现的行保留"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_or_escaping_src_resolve_to_none() {
        let root = temp_root("none");
        std::fs::create_dir_all(root.join("resources")).unwrap();
        let index = SpriteIndex::load(&root);
        assert!(resolve_image_src(&root, &index, "NO_SUCH_SPRITE").is_none());
        assert!(resolve_image_src(&root, &index, "../escape.webp").is_none());
        assert!(resolve_image_src(&root, &index, "C:/x.webp").is_none());
        assert!(resolve_image_src(&root, &index, "").is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dotted_sprite_name_is_not_misclassified_as_raw_path_but_unregistered_dotted_file_still_resolves(
    ) {
        let root = temp_root("dotted-sprite");
        let csv_dir = root.join("resources").join("MISC");
        std::fs::create_dir_all(&csv_dir).unwrap();
        std::fs::write(
            csv_dir.join("item.csv"),
            "ITEM.SWORD,item_sword.webp,0,0,10,10\n",
        )
        .unwrap();
        std::fs::write(csv_dir.join("item_sword.webp"), b"RIFF....WEBP").unwrap();
        // 裸的点文件名未登记时仍可直接按 resources 根解析，保持旧行为。
        std::fs::write(
            root.join("resources").join("portrait.webp"),
            b"RIFF....WEBP",
        )
        .unwrap();
        let index = SpriteIndex::load(&root);
        assert_eq!(
            index.resolve("ITEM.SWORD"),
            Some(&PathBuf::from("MISC").join("item_sword.webp"))
        );
        let resolved = resolve_image_src(&root, &index, "item.sword")
            .expect("dotted registered sprite must resolve via CSV, not as root raw path");
        assert_eq!(
            resolved,
            root.join("resources").join("MISC").join("item_sword.webp")
        );
        let raw = resolve_image_src(&root, &index, "portrait.webp")
            .expect("unregistered dotted filename keeps raw resources-root fallback");
        assert_eq!(raw, root.join("resources").join("portrait.webp"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn csv_rows_anime_and_no_extension_are_skipped() {
        let root = temp_root("rules");
        let csv_dir = root.join("resources");
        std::fs::create_dir_all(&csv_dir).unwrap();
        std::fs::write(
            csv_dir.join("list.csv"),
            ";comment line\nAS06MARK_LOL,ANIME,500,500\nFACE_BODY,裸ベース\nGOOD,ok.webp\n",
        )
        .unwrap();
        let index = SpriteIndex::load(&root);
        assert!(index.resolve("AS06MARK_LOL").is_none());
        assert!(index.resolve("FACE_BODY").is_none());
        assert!(index.resolve("GOOD").is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn csv_walk_terminates_with_directory_junction_cycle() {
        let root = temp_root("cycle");
        std::fs::create_dir_all(root.join("resources/sub")).unwrap();
        std::fs::write(root.join("resources/list.csv"), "A,a.webp\n").unwrap();
        std::fs::write(root.join("resources/sub/other.csv"), "B,b.webp\n").unwrap();
        let loop_path = root.join("resources/sub/back");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&loop_path)
            .arg(root.join("resources"))
            .status();
        let Ok(status) = status else {
            let _ = std::fs::remove_dir_all(&root);
            return;
        };
        if !status.success() {
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        let found = walk_csv(&root.join("resources"));
        assert_eq!(
            found.len(),
            2,
            "junction back to ancestor must not duplicate CSVs"
        );
        let a = found[0].to_string_lossy().to_string();
        let b = found[1].to_string_lossy().to_string();
        assert!(a < b, "walk output must be sorted deterministically");
        let _ = std::fs::remove_dir(&loop_path);
        let _ = std::fs::remove_dir_all(&root);
    }
}
