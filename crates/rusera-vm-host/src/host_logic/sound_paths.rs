//! `sound/` 资源名解析（Windows 口径）：PLAYSOUND / PLAYBGM / EXISTSOUND 共用判定。
//!
//! 移植自 `core/host/SoundResourcePaths.kt:43-186`。原版三条语句/函数都是
//! `File.Exists(Path.GetFullPath(".\\sound\\" + name))`（FunctionIdentifier.cs:2622-2628、
//! :2691-2696；FunctionMethodCreator.cs:8214-8218）。本模块把盘上判定抽象成 [`SoundFs`]
//! 以便离线单测；生产用 [`StdSoundFs`]（std::fs）。
//!
//! 安全边界：`.`/`..` 折叠后仍须落在 soundDir 内；绝对路径、盘符、NTFS 数据流 `:`、
//! 尾随分隔符一律拒绝。大小写不敏感回落 + Win32 尾随点/空格归一为纯追加。
//! mod 资源覆盖表（EraA3AssetOverlay）属 L5 mod 面，本模块只落官方 `sound/` 回退。

use std::path::{Path, PathBuf};

/// 盘上文件系统判定口（测试用内存实现；生产用 [`StdSoundFs`]）。锚：SoundResourcePaths.kt:37。
pub trait SoundFs {
    fn is_file(&self, path: &Path) -> bool;
    fn exists(&self, path: &Path) -> bool;
    fn list(&self, dir: &Path) -> Vec<String>;
}

/// 生产 std::fs 实现。
#[derive(Debug, Default, Clone, Copy)]
pub struct StdSoundFs;

impl SoundFs for StdSoundFs {
    fn is_file(&self, path: &Path) -> bool {
        std::fs::metadata(path).map(|m| m.is_file()).unwrap_or(false)
    }
    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }
    fn list(&self, dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .filter_map(|e| e.file_name().to_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// 声音资源路径解析器。锚：SoundResourcePaths.kt:43。
pub struct SoundResourcePaths;

impl SoundResourcePaths {
    /// 原版拼接前缀 `.\sound\`（FunctionIdentifier.cs:2622、:2691）。
    pub const SOUND_DIR_NAME: &'static str = "sound";

    /// 名字 → 存在的普通文件路径；不存在/越界/非法返回 None。锚：SoundResourcePaths.kt:54-62。
    pub fn resolve(sound_dir: &str, name: &str, files: &dyn SoundFs) -> Option<String> {
        let segments = normalize(name)?;
        if let Some(found) = lookup(sound_dir, &segments, files) {
            return Some(found);
        }
        if let Some(win32) = win32_trimmed(&segments) {
            return lookup(sound_dir, &win32, files);
        }
        None
    }

    /// 以游戏根为基准：根下的 `sound/`。锚：SoundResourcePaths.kt:147-151（官方回退部分）。
    pub fn resolve_in_game_root(game_root: &str, name: &str, files: &dyn SoundFs) -> Option<String> {
        let dir = join_path(game_root, Self::SOUND_DIR_NAME);
        Self::resolve(&dir, name, files)
    }
}

/// 一组段的两级查找：先精确命中（热路径不列目录），落空再逐段大小写不敏感回落。
/// 锚：SoundResourcePaths.kt:65-66。
fn lookup(root: &str, segments: &[String], files: &dyn SoundFs) -> Option<String> {
    exact_file(root, segments, files).or_else(|| case_insensitive_file(root, segments, files))
}

/// 原名逐段拼接后的文件；目录或不存在 = None。锚：SoundResourcePaths.kt:96-102。
fn exact_file(root: &str, segments: &[String], files: &dyn SoundFs) -> Option<String> {
    let current = segments
        .iter()
        .fold(root.to_string(), |cur, segment| join_path(&cur, segment));
    if files.is_file(Path::new(&current)) {
        Some(current)
    } else {
        None
    }
}

/// 逐段大小写不敏感回落：每段先取同名子项，落空再在目录列表里找 equals(ignoreCase) 首项。
/// 锚：SoundResourcePaths.kt:108-117。
fn case_insensitive_file(root: &str, segments: &[String], files: &dyn SoundFs) -> Option<String> {
    let mut current = root.to_string();
    for segment in segments {
        let direct = join_path(&current, segment);
        // 先判直连路径：目录存在但不可列（权限/非 UTF-8 项被丢弃）时不能误判文件不存在。
        current = if files.exists(Path::new(&direct)) {
            direct
        } else {
            let listed = files
                .list(Path::new(&current))
                .into_iter()
                .find(|n| n.eq_ignore_ascii_case(segment))?;
            join_path(&current, &listed)
        };
    }
    if files.is_file(Path::new(&current)) {
        Some(current)
    } else {
        None
    }
}

/// Win32 分量归一：逐段剥掉末尾空格与点；无变化返回 None，任一段归一空也返回 None。
/// 锚：SoundResourcePaths.kt:83-93。
fn win32_trimmed(segments: &[String]) -> Option<Vec<String>> {
    let mut changed = false;
    let mut out = Vec::with_capacity(segments.len());
    for segment in segments {
        let trimmed = segment.trim_end_matches(['.', ' ']);
        if trimmed.is_empty() {
            return None;
        }
        if trimmed != segment {
            changed = true;
        }
        out.push(trimmed.to_string());
    }
    if changed {
        Some(out)
    } else {
        None
    }
}

/// 名字 → 折叠后的相对段列表；None = 不可解析。锚：SoundResourcePaths.kt:127-144。
fn normalize(name: &str) -> Option<Vec<String>> {
    if name.is_empty() || name.contains('\0') {
        return None;
    }
    if name.starts_with('/') || name.starts_with('\\') {
        return None;
    }
    if name.ends_with('/') || name.ends_with('\\') {
        return None;
    }
    let mut segments: Vec<String> = Vec::new();
    for segment in name.split(['/', '\\']) {
        match segment {
            "" | "." => {}
            ".." => {
                if segments.is_empty() {
                    return None;
                }
                segments.pop();
            }
            other => {
                // Windows 保留字符 `:`（盘符或 NTFS 数据流）按不可解析处理。
                if other.contains(':') {
                    return None;
                }
                segments.push(other.to_string());
            }
        }
    }
    if segments.is_empty() {
        None
    } else {
        Some(segments)
    }
}

/// 纯字符串路径拼接：空 base 直接返回 segment；否则用 `/` 连接。锚：SoundResourcePaths.kt:180-185。
fn join_path(base: &str, segment: &str) -> String {
    if base.is_empty() {
        segment.to_string()
    } else if base.ends_with('/') || base.ends_with('\\') {
        format!("{base}{segment}")
    } else {
        format!("{base}/{segment}")
    }
}

/// 便于测试/宿主把解析结果当 PathBuf 用。
pub fn resolve_path_buf(game_root: &str, name: &str, files: &dyn SoundFs) -> Option<PathBuf> {
    SoundResourcePaths::resolve_in_game_root(game_root, name, files).map(PathBuf::from)
}

#[cfg(test)]
mod host_builtins_fix_tests {
    use super::*;
    use std::collections::HashSet;

    /// 目录存在但不可列（list 永远为空）：直连路径仍须命中，不能被 `?` 早退判不存在。
    struct UnlistableDir {
        files: HashSet<String>,
    }
    impl SoundFs for UnlistableDir {
        fn is_file(&self, path: &Path) -> bool {
            self.files.contains(&path.to_string_lossy().into_owned())
        }
        fn exists(&self, path: &Path) -> bool {
            self.files.contains(&path.to_string_lossy().into_owned())
        }
        fn list(&self, _dir: &Path) -> Vec<String> {
            Vec::new()
        }
    }

    #[test]
    fn direct_path_wins_even_when_directory_cannot_be_listed() {
        let root = "game/sound";
        let direct = join_path(root, "BGM");
        let mut files = HashSet::new();
        files.insert(direct.clone());
        files.insert(join_path(&direct, "theme.ogg"));
        let fs = UnlistableDir { files };
        assert_eq!(
            SoundResourcePaths::resolve(root, "BGM/theme.ogg", &fs),
            Some(join_path(&direct, "theme.ogg"))
        );
        // 直连缺失且不可列时仍按不存在处理（不伪造路径）。
        assert_eq!(SoundResourcePaths::resolve(root, "bgm/missing.ogg", &fs), None);
    }
}
