//! title DEMO 真实资源装配（字体 / 音频 / 图片）。
//!
//! 本模块的 `play_title_demo_offline` 只做资源定位/解析装配（NullAudioOutput），不发声；
//! 生产桌面 [`crate::RodioAudioOutput`] 使用 rodio/cpal/Symphonia 实际解码输出 MP3/Vorbis/WAV/FLAC。
//! - **音频资源**：[`crate::audio::FsSoundResolver`] 定位读字节，内核 PLAY 命令经 NativeSession 转发真实后端；
//! - **图片**：GIF/WebP/PNG 经 [`crate::image_decode::DesktopAnimatedDecoder`] 与 host
//!   `decode_any` 真实解码（GIF 全帧、WebP 逐帧、PNG 内建）；
//! - **字体**：[`crate::fonts`] 读 TTF/OTF 并拆 TTC 为独立 sfnt 字面，按真实内部族名注册；
//!   中文简体缺字追加本机系统回退字体，字形栅格化走既有 canvas/字体栈。
//!
//! 本模块只做「游戏根 → 候选资源路径 → 真实解码/播放端口」的纯装配，缺资源逐条登记/跳过，
//! 不伪造像素或音频。

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

use rusera_vm_host::AnimatedImageDecoder;

use crate::audio::{default_title_demo_cues, DemoAudioChain, FsSoundResolver, NullAudioOutput};
use crate::fonts::{self, LoadedFont};
use crate::image_decode::DesktopAnimatedDecoder;

/// title 画面候选资源解析结果（存在即取；`missing` 登记缺口供日志/诊断）。
#[derive(Clone, Debug, Default)]
pub struct TitleAssets {
    /// 标题 BGM（候选 `sound/bgm/title.ogg` 等；仅定位，解码受离线 OGG 阻塞）。
    pub bgm: Option<PathBuf>,
    /// 标题图（PNG/GIF/WebP 候选）。
    pub title_image: Option<PathBuf>,
    /// 字体目录（`font/`、`fonts/`、`resources/font` 首个存在者）。
    pub font_dir: Option<PathBuf>,
    /// 标题图是否经真实解码器成功解出首帧。
    pub image_decoded: bool,
    /// 解出的标题图尺寸（`image_decoded=true` 时有效）。
    pub image_size: Option<(u32, u32)>,
    /// 缺失/解码失败的人类可读条目（不 panic）。
    pub missing: Vec<String>,
}

fn first_existing(root: &Path, candidates: &[&str]) -> Option<PathBuf> {
    candidates
        .iter()
        .map(|rel| root.join(rel))
        .find(|p| p.is_file())
}

/// 从游戏根解析 title DEMO 资源并对标题图做真实解码探测。
pub fn resolve_title_assets(game_root: &Path) -> TitleAssets {
    let mut assets = TitleAssets::default();

    assets.bgm = first_existing(
        game_root,
        &[
            "sound/bgm/title.ogg",
            "sound/bgm/title.mp3",
            "bgm/title.ogg",
            "bgm/title.mp3",
        ],
    );

    assets.title_image = first_existing(
        game_root,
        &[
            "resources/image/title.png",
            "resources/image/title.gif",
            "resources/image/title.webp",
            "image/title.png",
            "image/title.gif",
            "image/title.webp",
        ],
    );

    for dir in ["font", "fonts", "resources/font"] {
        let candidate = game_root.join(dir);
        if candidate.is_dir() {
            assets.font_dir = Some(candidate);
            break;
        }
    }

    if let Some(image) = &assets.title_image {
        match std::fs::read(image) {
            Ok(bytes) => {
                if let Some(decoded) = DesktopAnimatedDecoder.decode_first_frame(&bytes) {
                    assets.image_decoded = true;
                    assets.image_size = Some((decoded.width as u32, decoded.height as u32));
                } else {
                    assets
                        .missing
                        .push(format!("title image decode failed: {}", image.display()));
                }
            }
            Err(error) => assets.missing.push(format!(
                "title image read failed {}: {error}",
                image.display()
            )),
        }
    }

    if assets.bgm.is_none() {
        assets.missing.push(
            "title bgm 缺失（候选 sound/bgm/title.ogg）；真实后端已可用，但该候选资源不存在；原版主标题脚本仅 STOPBGM，DEMO 使用 PLAYSOUND bad-apple-audio.MP3".to_string(),
        );
    }
    if assets.font_dir.is_none() {
        assets
            .missing
            .push("title 字体目录缺失（font/ 或 fonts/）；回退随包 assets/fonts".to_string());
    }
    assets
}

/// 标题脚本音频指令解析结果。
///
/// 证据：fixcore 语料暂存 `ERB/TITLE.ERB`（主语料 `eraTW4.981-261116-EAGLOV3/ERB`
/// 无 TITLE/SYSTEM_TITLE 命中）：主标题流程无 PLAYBGM；DEMO 子流程 `@BADAPPLE`
/// （TITLE.ERB:140-141）`SETSOUNDVOLUME 50` + `PLAYSOUND "bad-apple-audio.MP3"`，
/// 按键时 `STOPSOUND`（:167）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TitleAudioScript {
    /// 命中的脚本路径（`None` = 游戏根下未找到 TITLE.ERB）。
    pub source: Option<PathBuf>,
    /// 脚本中最后一条 PLAYSOUND 资源名（如 `bad-apple-audio.MP3`）。
    pub play_sound: Option<String>,
    /// SETSOUNDVOLUME 音量（0..=100；缺省 50，与 TITLE.ERB:140 一致）。
    pub volume: Option<u8>,
    /// 脚本是否含 STOPSOUND 语义（仅记录；停止由内核 Stop 命令驱动）。
    pub stop_on_input: bool,
}

/// 解析 TITLE.ERB 文本中的标题音频指令（纯函数；忽略 `;` 注释与空行）。
pub fn parse_title_audio_script(text: &str) -> TitleAudioScript {
    let mut out = TitleAudioScript::default();
    for raw in text.lines() {
        let line = raw.split(';').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let upper = line.to_ascii_uppercase();
        if upper.starts_with("PLAYSOUND") {
            // 只对关键字做大小写折叠；引号里的资源文件名保留原大小写。
            if let Some(name) = extract_quoted(&line["PLAYSOUND".len()..]) {
                out.play_sound = Some(name);
            }
        } else if upper.starts_with("SETSOUNDVOLUME") {
            if let Some(num) = line["SETSOUNDVOLUME".len()..]
                .split_whitespace()
                .next()
                .and_then(|token| token.parse::<u8>().ok())
            {
                out.volume = Some(num.clamp(0, 100));
            }
        } else if upper.starts_with("STOPSOUND") {
            out.stop_on_input = true;
        }
    }
    out
}

fn extract_quoted(s: &str) -> Option<String> {
    let start = s.find('"')?;
    let rest = &s[start + 1..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// 在游戏根下定位 TITLE.ERB（`ERB/TITLE.ERB`、`TITLE.ERB`、`erb/TITLE.ERB`）并解析。
pub fn resolve_title_audio_script(game_root: &Path) -> Result<TitleAudioScript, String> {
    const CANDIDATES: &[&str] = &["ERB/TITLE.ERB", "TITLE.ERB", "erb/TITLE.ERB"];
    for rel in CANDIDATES {
        let path = game_root.join(rel);
        if path.is_file() {
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("读取标题脚本 {} 失败：{e}", path.display()))?;
            let mut script = parse_title_audio_script(&text);
            script.source = Some(path);
            return Ok(script);
        }
    }
    Ok(TitleAudioScript::default())
}

/// 用真实 [`FsSoundResolver`] + [`NullAudioOutput`] 跑一遍 title cue 表。
///
/// 优先用 TITLE.ERB 脚本驱动的真实曲目/通道（PLAYSOUND → `Sound(0)`，
/// 音量取 SETSOUNDVOLUME）；无脚本时回落 [`default_title_demo_cues`] 离线兜底表。
/// 缺文件/解码失败逐条返回 `Err`，不中断其余 cue；返回每条 cue 成功加载的资源路径。
pub fn play_title_demo_offline(game_root: &Path) -> Vec<Result<PathBuf, String>> {
    let mut chain = DemoAudioChain::with_output(
        Box::new(FsSoundResolver::new(game_root)),
        Box::new(NullAudioOutput),
    );
    let script = match resolve_title_audio_script(game_root) {
        Ok(s) => s,
        Err(e) => return vec![Err(e)],
    };
    let cues = if script.play_sound.is_some() {
        crate::audio::title_demo_cues_from_script(
            script.play_sound.as_deref(),
            script.volume.unwrap_or(50),
        )
    } else {
        default_title_demo_cues()
    };
    chain
        .play_title_demo(&cues)
        .into_iter()
        .map(|result| result.map(|resource| resource.path))
        .collect()
}

/// 真实装载并通过容器魔数校验的 title 字体（字节已读入，非仅路径存在）。
#[derive(Clone, Debug)]
pub struct TitleFontBundle {
    pub family: String,
    pub source: PathBuf,
    pub bytes_len: usize,
    pub format: &'static str,
    pub bytes: Vec<u8>,
}

/// 读 `font_dir` 下 TTF/OTF/TTC 字节并校验容器魔数；坏文件跳过（不 panic）。
pub fn load_title_fonts(font_dir: &Path) -> Vec<TitleFontBundle> {
    fonts::load_font_assets_detailed(font_dir)
        .into_iter()
        .filter_map(|font: LoadedFont| {
            let format = font_container_format(&font.bytes)?;
            Some(TitleFontBundle {
                family: font.family,
                source: font.path,
                bytes_len: font.bytes.len(),
                format,
                bytes: font.bytes,
            })
        })
        .collect()
}

/// 字体容器魔数识别（TTF/TrueType、OTF/CFF、TTC）；未知返回 `None`。
pub fn font_container_format(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 4 {
        return None;
    }
    match &bytes[0..4] {
        [0x00, 0x01, 0x00, 0x00] | b"true" => Some("ttf"),
        b"OTTO" => Some("otf"),
        b"ttcf" => Some("ttc"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rusera-title-demo-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resolves_existing_assets_without_optional_title_image() {
        let root = temp_root("resolve");
        fs::create_dir_all(root.join("sound").join("bgm")).unwrap();
        fs::write(root.join("sound").join("bgm").join("title.ogg"), b"OGG1").unwrap();
        fs::create_dir_all(root.join("font")).unwrap();
        fs::write(root.join("font").join("test.ttf"), b"TTF").unwrap();
        // 标题图可选：缺失不进 missing；bgm/font 就位时 missing 为空。
        let assets = resolve_title_assets(&root);
        assert!(assets.bgm.is_some());
        assert!(assets.font_dir.is_some());
        assert!(!assets.image_decoded);
        assert!(assets.title_image.is_none());
        assert!(assets.missing.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reports_missing_bgm_and_font_when_absent() {
        let root = temp_root("missing");
        fs::create_dir_all(&root).unwrap();
        let assets = resolve_title_assets(&root);
        assert!(assets.bgm.is_none());
        assert!(assets.font_dir.is_none());
        assert!(assets.missing.iter().any(|m| m.contains("title bgm")));
        assert!(assets.missing.iter().any(|m| m.contains("字体目录")));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn loads_and_validates_title_font_bytes_not_just_path() {
        let root = temp_root("fonts");
        let font_dir = root.join("font");
        fs::create_dir_all(&font_dir).unwrap();
        // 合法 TTF 容器魔数 + 填充字节（不要求真实字形表，魔数校验即装载门槛）。
        let mut ttf = vec![0x00, 0x01, 0x00, 0x00];
        ttf.extend_from_slice(&[0u8; 64]);
        fs::write(font_dir.join("title.ttf"), &ttf).unwrap();
        // 坏魔数文件跳过。
        fs::write(font_dir.join("bad.ttf"), b"XXXXnotafont").unwrap();
        let bundles = load_title_fonts(&font_dir);
        assert_eq!(bundles.len(), 1);
        assert_eq!(bundles[0].format, "ttf");
        assert_eq!(bundles[0].bytes_len, ttf.len());
        assert_eq!(bundles[0].family, "title");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn offline_demo_plays_existing_cue_and_skips_missing() {
        let root = temp_root("demo");
        fs::create_dir_all(root.join("sound").join("bgm")).unwrap();
        fs::write(root.join("sound").join("bgm").join("title.ogg"), b"OGG1").unwrap();
        let results = play_title_demo_offline(&root);
        assert_eq!(results.len(), 2, "默认 cue 表两条");
        assert!(
            results[0].is_ok(),
            "bgm/title.ogg 存在即加载（字节级，不验编码）"
        );
        assert!(results[0].as_ref().unwrap().ends_with("title.ogg"));
        assert!(results[1].is_err(), "se/title_click.ogg 缺失逐条 Err");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn title_script_keywords_are_case_insensitive_but_resource_case_is_preserved() {
        let s = parse_title_audio_script(
            "PlaySound \"BGM/Title-Mix.MP3\"\nsetSoundVolume 42\nStopSound\n",
        );
        assert_eq!(s.play_sound.as_deref(), Some("BGM/Title-Mix.MP3"));
        assert_eq!(s.volume, Some(42));
        assert!(s.stop_on_input);
    }
}
