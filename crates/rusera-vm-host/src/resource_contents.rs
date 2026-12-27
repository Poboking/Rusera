//! W26-L4：`core/host/ResourceContents.kt` 可独立移植的纯函数核。
//!
//! 语义锚（Kotlin 源 `host/ResourceContents.kt`，C# 权威 `reference/emuera-cs/`）：
//! - 资源相对路径形态闸 F-J-01：`host/ResourceContents.kt:79-84`；C# `AppContents.cs` 装载侧。
//! - 装载结果端点取证行：`host/ResourceContents.kt:134-159`。
//! - C# `string.Split(',')` 保尾空列：`host/ResourceContents.kt:451-462`。
//! - C# `File.ReadAllLines` 换行口径：`host/ResourceContents.kt:465-480`。
//! - 动画帧矩形归一（`SpriteAnime.AnimeFrame.Normalize`）：`host/ResourceContents.kt:430-443`；
//!   C# `SpriteAnime.cs:24-36`。
//!
//! 未移植部分（强宿主集成，见交付报告）：`AppContents.LoadContents` 递归扫 CSV + 编码探测、
//! `parseRow` 六/八/九/十一列矩形与 pos/delay/dest 解析、`SpritePool`/`GraphicsBuffer` 延迟解码、
//! `EraA3AssetOverlay` 覆盖表与 `isOverrideAssetSafe`（`host/ResourceContents.kt:68`）。
//! 这些依赖磁盘/像素/宿主 trait，留待平台装配 lane；本模块只落零依赖、可单测的单源判据。

#![forbid(unsafe_code)]

/// 资源相对路径形态闸（F-J-01）。
///
/// 只接受**相对、无盘符/冒号、不含 `.`/`..` 段**的路径：`File(gameRoot, path)` 遇绝对路径会
/// 忽略 gameRoot，`..` 段可逃出资源根，必须在进文件系统前拦下。合法资源名（如 `a.b.webp`、
/// `As06MARK-IV/9_com.webp`）按 `/`、`\` 切段后是普通段，不受影响。
/// 锚：`host/ResourceContents.kt:79-84`。
pub fn is_safe_resource_relative_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.starts_with('\\')
        && !path.contains(':')
        && path
            .split(['/', '\\'])
            .all(|seg| seg != "." && seg != "..")
}

/// CSV 资源表装载结果（Kotlin `ResourceContents.Report`；`host/ResourceContents.kt:134-139`）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResourceReport {
    /// 实际打开的 csv 数。
    pub file_count: u32,
    /// 登记进资源表的 sprite 数（含动画声明）。
    pub sprite_count: u32,
    /// 其中动画 sprite 数。
    pub anime_count: u32,
    /// 逐行告警（路径:行号 + 原因），宿主负责落日志。
    pub warnings: Vec<String>,
}

/// 端点取证行行首（收件箱按它分桶，改前缀等于换桶）。锚：`host/ResourceContents.kt:142`。
pub const CENSUS_LINE_PREFIX: &str = "CSV 资源表";

/// 把装载结果折成**一行**端点读数（进崩溃报告「补充现场」，不是 logcat）。
/// 锚：`host/ResourceContents.kt:155-156`。
pub fn census_line(report: &ResourceReport) -> String {
    format!(
        "{CENSUS_LINE_PREFIX}：文件={} sprite={} 警告={}",
        report.file_count,
        report.sprite_count,
        report.warnings.len()
    )
}

/// 尚未装配图形通路时给的那一行（把「没装表」与「这一行被窗口剪掉」区分开）。
/// 锚：`host/ResourceContents.kt:159`。
pub fn census_unloaded_line() -> String {
    format!("{CENSUS_LINE_PREFIX}：未装载（脚本开跑前）")
}

/// C# `string.Split(',')`：保留结尾空列（`"a,b,,"` ⇒ `["a","b","",""]`）。
///
/// Kotlin `split(',')` 会吞结尾空串，列数一变 `tokens.len() >= 9` 这类门就跟着变；空列在原版
/// 有语义：`int.TryParse("")` 失败把帧间隔折成 1ms（`AppContents.cs:340`）。
/// 锚：`host/ResourceContents.kt:451-462`。
pub fn split_columns(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, c) in line.char_indices() {
        if c == ',' {
            out.push(line[start..i].to_string());
            start = i + c.len_utf8();
        }
    }
    out.push(line[start..].to_string());
    out
}

/// C# `File.ReadAllLines`：`\r\n` / `\r` / `\n` 都是换行，末尾换行不产生空行；
/// 但行首/连续换行产生空串（与 `StreamReader.ReadLine` 一致）。
/// 锚：`host/ResourceContents.kt:465-480`。
pub fn split_resource_lines(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '\r' || c == '\n' {
            out.push(text[start..i].to_string());
            if c == '\r' {
                if let Some(&(j, '\n')) = chars.peek() {
                    chars.next(); // 吞掉成对的 \n
                    start = j + 1;
                } else {
                    start = i + 1;
                }
            } else {
                start = i + 1;
            }
        }
    }
    if start < text.len() {
        out.push(text[start..].to_string());
    }
    out
}

/// 动画帧矩形归一结果（`SpriteAnime.AnimeFrame.Normalize` 的无缓冲部分）。
/// 锚：`host/ResourceContents.kt:430-443`；C# `SpriteAnime.cs:24-36`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NormalizedFrame {
    /// 源矩形 X/Y（**不动**，原版行为照抄）。
    pub src_x: i32,
    pub src_y: i32,
    /// 交集原点（偏移取交集原点）。
    pub x: i32,
    pub y: i32,
    /// 交集尺寸；空交集为 0（原版保留帧但尺寸 0，仍计入 totaltime）。
    pub w: i32,
    pub h: i32,
    /// 帧间隔（ms）；`delay <= 0` 折成 1（`SpriteAnime.cs:65-80`）。
    pub delay: i32,
}

/// 把 `(posX,posY,srcW,srcH)` 与 `(0,0,destW,destH)` 求交：偏移取交集原点、源尺寸取交集尺寸；
/// 源矩形 x/y 不动。交集为空时 w/h=0。锚：`host/ResourceContents.kt:430-443`。
pub fn normalized_frame(
    src_x: i32,
    src_y: i32,
    src_w: i32,
    src_h: i32,
    pos_x: i32,
    pos_y: i32,
    delay: i32,
    dest_w: i32,
    dest_h: i32,
) -> NormalizedFrame {
    let left = pos_x.max(0);
    let top = pos_y.max(0);
    let right = (pos_x + src_w).min(dest_w);
    let bottom = (pos_y + src_h).min(dest_h);
    let (w, h) = if right > left && bottom > top {
        (right - left, bottom - top)
    } else {
        (0, 0)
    };
    NormalizedFrame {
        src_x,
        src_y,
        x: left,
        y: top,
        w,
        h,
        delay: if delay <= 0 { 1 } else { delay },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_path_gate_accepts_normal_resource_names() {
        assert!(is_safe_resource_relative_path("a.b.webp"));
        assert!(is_safe_resource_relative_path("As06MARK-IV/9_com.webp"));
        assert!(is_safe_resource_relative_path("dir/sub/file.png"));
        assert!(is_safe_resource_relative_path("a\\b\\c.gif"));
    }

    #[test]
    fn safe_path_gate_rejects_absolute_drive_and_dot_segments() {
        assert!(!is_safe_resource_relative_path(""));
        assert!(!is_safe_resource_relative_path("/abs/x.png"));
        assert!(!is_safe_resource_relative_path("\\abs\\x.png"));
        assert!(!is_safe_resource_relative_path("C:/x.png"));
        assert!(!is_safe_resource_relative_path("C:\\x.png"));
        assert!(!is_safe_resource_relative_path("../escape.png"));
        assert!(!is_safe_resource_relative_path("a/./b.png"));
        assert!(!is_safe_resource_relative_path("a/../b.png"));
        // 合法文件名里的点不被误杀（仅按段判 "."/".."）。
        assert!(is_safe_resource_relative_path("a.b/c.d.webp"));
    }

    #[test]
    fn split_columns_keeps_trailing_empty_columns() {
        assert_eq!(split_columns("a,b,,"), vec!["a", "b", "", ""]);
        assert_eq!(split_columns("single"), vec!["single"]);
        assert_eq!(split_columns(","), vec!["", ""]);
        assert_eq!(split_columns(""), vec![""]);
    }

    #[test]
    fn split_resource_lines_matches_readalllines() {
        assert_eq!(split_resource_lines("a\r\nb\nc\rd"), vec!["a", "b", "c", "d"]);
        assert_eq!(split_resource_lines("a\n"), vec!["a"]); // 末尾换行不产空行
        assert_eq!(split_resource_lines(""), Vec::<String>::new());
        // 纯终止符：ReadLine 先返回一个空行，再到 EOF（C# File.ReadAllLines 同形）。
        assert_eq!(split_resource_lines("\r\n"), vec![""]);
        assert_eq!(split_resource_lines("a\r\n\r\nb"), vec!["a", "", "b"]);
    }

    #[test]
    fn census_line_shape_and_unloaded() {
        let r = ResourceReport {
            file_count: 266,
            sprite_count: 2795,
            anime_count: 12,
            warnings: vec!["w1".into(), "w2".into()],
        };
        assert_eq!(census_line(&r), "CSV 资源表：文件=266 sprite=2795 警告=2");
        assert_eq!(census_unloaded_line(), "CSV 资源表：未装载（脚本开跑前）");
    }

    #[test]
    fn normalized_frame_intersection_and_delay_floor() {
        // 完全在父图内：偏移原样，尺寸=源尺寸。
        let f = normalized_frame(0, 0, 10, 10, 2, 3, 5, 100, 100);
        assert_eq!((f.x, f.y, f.w, f.h, f.delay), (2, 3, 10, 10, 5));
        // 越右下边界被裁。
        let f = normalized_frame(0, 0, 20, 20, 80, 80, 0, 100, 100);
        assert_eq!((f.x, f.y, f.w, f.h), (80, 80, 20, 20));
        // 完全在父图外（右下）⇒ 空交集，w/h=0，delay 折 1。
        let f = normalized_frame(0, 0, 10, 10, 200, 200, -3, 100, 100);
        assert_eq!((f.x, f.y, f.w, f.h, f.delay), (200, 200, 0, 0, 1));
        // 负偏移被夹到 0，源 x/y 不动。
        let f = normalized_frame(7, 9, 10, 10, -5, -5, 1, 100, 100);
        assert_eq!((f.src_x, f.src_y, f.x, f.y, f.w, f.h), (7, 9, 0, 0, 5, 5));
    }
}
