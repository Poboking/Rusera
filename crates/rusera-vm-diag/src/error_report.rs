//! 错误报告纯渲染层 + 文件读留痕（移植 `diag/ErrorReport.kt`）。
//!
//! 报告内容与格式是可测纯逻辑：分节结构、截断口径、文件名规则（Kotlin `:10-17`）。
//! 宿主只负责采集现场与落盘/分享。隐私口径：默认不带变量取值/存档/输入历史（Kotlin `:29-38`）。
//!
//! Rust 错误链适配已落：[`error_chain_messages`]/[`root_cause_message`] 沿
//! `std::error::Error::source()` 遍历，[`ErrorReport::with_rust_error_chain`] 填
//! message/root_cause/error_stack。仍未移植：`scriptLocationOf` 遍历 JVM `Throwable`/`CodeEE`
//! 取 ERB 文件:行（Kotlin `:318-353`）——Rust 侧脚本位置由 exec 错误枚举携带，经
//! `ErrorReport.script_location` 字段单独注入（属宿主/exec 接线，见交付「需接线」）。

use std::collections::VecDeque;

/// 屏上原文小节行数上限（Kotlin `:240`）。
pub const CONSOLE_TAIL_MAX_LINES: usize = 80;
/// 调用栈小节行数上限（Kotlin `:243`）。
pub const STACK_MAX_LINES: usize = 60;
/// 补充现场小节行数上限（Kotlin `:256`）。
pub const EXTRA_MAX_LINES: usize = 80;
/// 度量源读数小节行数上限（Kotlin `:268`）。
pub const METRIC_MAX_LINES: usize = 12;
/// 系统取证小节行数上限（Kotlin `:275`）。
pub const EXIT_FORENSICS_MAX_LINES: usize = 12;
/// 异常栈小节行数上限（Kotlin `:278`）。
pub const ERROR_STACK_MAX_LINES: usize = 160;
/// 单行字符上限（Kotlin `:281`）。
pub const LINE_MAX_CHARS: usize = 400;
/// 缺失占位文本（Kotlin `:284`）。
pub const UNKNOWN_MARK: &str = "未知";
/// 产物指纹展示前缀位数（Kotlin `:287`）。
pub const PROGRAM_SHA_HEAD_CHARS: usize = 12;
const REPORT_BAR_WIDTH: usize = 64;

/// 错误报告（Kotlin `class ErrorReport`，`:57-148`）。字段全由宿主采集传入。
#[derive(Debug, Clone, Default)]
pub struct ErrorReport {
    pub kind: String,
    pub timestamp_text: String,
    pub header_lines: Vec<String>,
    pub build_stamp: Option<String>,
    pub program_sha256: Option<String>,
    pub channel_stamp: Option<String>,
    pub error_type: String,
    pub error_message: String,
    pub root_cause: Option<String>,
    pub script_location: Option<String>,
    pub error_stack_lines: Vec<String>,
    pub vm_stack_lines: Vec<String>,
    pub exit_forensics_lines: Vec<String>,
    pub console_tail_lines: Vec<String>,
    pub extra_section_lines: Vec<String>,
    pub metric_section_lines: Vec<String>,
}

impl ErrorReport {
    /// 渲染成完整报告文本（UTF-8 纯文本，Kotlin `render`，`:151-212`）。
    pub fn render(&self) -> String {
        let bar = "=".repeat(REPORT_BAR_WIDTH);
        let sep = "-".repeat(REPORT_BAR_WIDTH);
        let mut sb = String::new();
        sb.push_str(&bar);
        sb.push('\n');
        sb.push_str("Rusera 错误报告\n");
        sb.push_str(&bar);
        sb.push('\n');
        sb.push_str(&format!("报告类型：{}\n", self.kind));
        sb.push_str(&format!("报告时间：{}\n", self.timestamp_text));
        sb.push_str("把本文件完整发给开发者（QQ 群 / Issue 附件）就是一次有效报错。\n");
        sb.push_str("口径：本报告不含存档数据与变量取值；「屏上最后的内容」是游戏画面\n");
        sb.push_str("文本，如涉隐私可自行删节后再发。\n");

        if !self.header_lines.is_empty() {
            sb.push_str(&sep);
            sb.push('\n');
            sb.push_str("[版本与设备]\n");
            for line in &self.header_lines {
                sb.push_str(&clip(line));
                sb.push('\n');
            }
        }

        sb.push_str(&sep);
        sb.push('\n');
        sb.push_str("[构建与产物标识]\n");
        // 整行（含前缀）统一走 clip：超长戳不能突破单行上限，也不能把换行/伪分隔带进报告。
        sb.push_str(&clip(&format!(
            "构建标识：{}",
            display_or_unknown(self.build_stamp.as_deref())
        )));
        sb.push('\n');
        sb.push_str(&clip(&format!(
            "产物指纹：{}",
            program_sha_head_or_unknown(self.program_sha256.as_deref())
        )));
        sb.push('\n');
        sb.push_str(&clip(&format!(
            "上报通道：{}",
            display_or_unknown(self.channel_stamp.as_deref())
        )));
        sb.push('\n');

        if !self.exit_forensics_lines.is_empty() {
            sb.push_str(&sep);
            sb.push('\n');
            sb.push_str(&format!(
                "[系统取证：足迹与上次退出]（最多 {EXIT_FORENSICS_MAX_LINES} 行；退出原因码是内核/系统的判词）\n"
            ));
            for line in self.exit_forensics_lines.iter().rev().take(EXIT_FORENSICS_MAX_LINES).rev() {
                sb.push_str(&clip(line));
                sb.push('\n');
            }
        }

        sb.push_str(&sep);
        sb.push('\n');
        sb.push_str("[错误]\n");
        sb.push_str(&format!("类型：{}\n", clip(&self.error_type)));
        if !self.error_message.is_empty() {
            sb.push_str(&format!("信息：{}\n", clip(&self.error_message)));
        }
        if let Some(rc) = self.root_cause.as_deref().filter(|s| !s.trim().is_empty()) {
            sb.push_str(&format!("根因：{}\n", clip(rc)));
        }
        if let Some(loc) = self.script_location.as_deref().filter(|s| !s.trim().is_empty()) {
            sb.push_str(&format!("脚本位置：{}\n", clip(loc)));
        }

        if !self.metric_section_lines.is_empty() {
            sb.push_str(&sep);
            sb.push('\n');
            sb.push_str(&format!(
                "[度量源读数]（最多 {METRIC_MAX_LINES} 行，超限保尾部；每行按 {LINE_MAX_CHARS} 字剪尾）\n"
            ));
            for line in take_last_physical_lines(&self.metric_section_lines, METRIC_MAX_LINES) {
                sb.push_str(&clip(&line));
                sb.push('\n');
            }
        }

        if !self.error_stack_lines.is_empty() {
            sb.push_str(&sep);
            sb.push('\n');
            sb.push_str(&format!(
                "[异常栈（含因果链）]（最多 {ERROR_STACK_MAX_LINES} 行，超限保尾部——最深层是根因）\n"
            ));
            for line in self.error_stack_lines.iter().rev().take(ERROR_STACK_MAX_LINES).rev() {
                sb.push_str(&clip(line));
                sb.push('\n');
            }
        }

        if !self.vm_stack_lines.is_empty() {
            sb.push_str(&sep);
            sb.push('\n');
            sb.push_str(&format!("[ERB 调用栈与 VM 现场]（最内帧在前，最多 {STACK_MAX_LINES} 行）\n"));
            for line in self.vm_stack_lines.iter().rev().take(STACK_MAX_LINES).rev() {
                sb.push_str(&clip(line));
                sb.push('\n');
            }
        }

        if !self.console_tail_lines.is_empty() {
            sb.push_str(&sep);
            sb.push('\n');
            sb.push_str(&format!("[屏上最后的内容（原样）]（最多 {CONSOLE_TAIL_MAX_LINES} 行）\n"));
            for line in self.console_tail_lines.iter().rev().take(CONSOLE_TAIL_MAX_LINES).rev() {
                sb.push_str(&clip(line));
                sb.push('\n');
            }
        }

        if !self.extra_section_lines.is_empty() {
            sb.push_str(&sep);
            sb.push('\n');
            sb.push_str("[补充现场]\n");
            for line in take_last_physical_lines(&self.extra_section_lines, EXTRA_MAX_LINES) {
                sb.push_str(&clip(&line));
                sb.push('\n');
            }
        }

        sb.push_str(&bar);
        sb.push('\n');
        sb.push_str("报告结束\n");
        sb
    }

    /// 报告文件名 `rusera-report-<yyyyMMdd-HHmmss>.txt`（Kotlin `fileNameAt`，`:300-303`）。
    /// `zone_offset_seconds` 由宿主给（UTC+8=28800），缺省 0=UTC，core 侧确定性可测。
    pub fn file_name_at(epoch_millis: i64, zone_offset_seconds: i64) -> String {
        let total_seconds = epoch_millis.div_euclid(1000) + zone_offset_seconds;
        let days = total_seconds.div_euclid(86400);
        let secs_of_day = total_seconds.rem_euclid(86400);
        let (y, m, d) = civil_from_days(days);
        let hh = secs_of_day / 3600;
        let mm = (secs_of_day % 3600) / 60;
        let ss = secs_of_day % 60;
        format!("rusera-report-{y:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}.txt")
    }
}

/// 摊平内嵌换行后取尾部 n 条物理行（Kotlin `takeLastPhysicalLines`，`:223-224`）。
fn take_last_physical_lines(lines: &[String], n: usize) -> Vec<String> {
    let mut flat: Vec<String> = Vec::new();
    for line in lines {
        for part in line.split('\n') {
            flat.push(part.strip_suffix('\r').unwrap_or(part).to_string());
        }
    }
    if flat.len() > n {
        flat[flat.len() - n..].to_vec()
    } else {
        flat
    }
}

fn clip(line: &str) -> String {
    // Kotlin `String.length` / `take(n)` 按 UTF-16 code unit 计。
    let units: usize = line.chars().map(char::len_utf16).sum();
    if units <= LINE_MAX_CHARS {
        line.to_string()
    } else {
        let mut budget = LINE_MAX_CHARS;
        let mut head = String::new();
        for ch in line.chars() {
            let w = ch.len_utf16();
            if w > budget {
                break;
            }
            head.push(ch);
            budget -= w;
        }
        format!("{head}…（超长截断）")
    }
}

fn display_or_unknown(value: Option<&str>) -> String {
    match value.map(str::trim).filter(|s| !s.is_empty()) {
        Some(v) => v.to_string(),
        None => UNKNOWN_MARK.to_string(),
    }
}

fn program_sha_head_or_unknown(value: Option<&str>) -> String {
    match value.map(str::trim).filter(|s| !s.is_empty()) {
        Some(v) => v.chars().take(PROGRAM_SHA_HEAD_CHARS).collect(),
        None => UNKNOWN_MARK.to_string(),
    }
}

/// 公历日期（Howard Hinnant days-from-civil 逆算法），返回 (year, month, day)。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

// ---------------------------------------------------------------------------
// Rust 错误链适配（W28-L5r5 任务④）
//
// Kotlin `ErrorReport.rootCauseOf/scriptLocationOf` 遍历 JVM `Throwable` 因果链
// （ErrorReport.kt:318-353）；Rust 侧对应物是 `std::error::Error::source()` 链。
// 本适配自包含（仅 std），宿主/exec 把 rusera-vm-* 错误枚举（实现 `Error`）或
// `Box<dyn Error>` 传入即可，不反向依赖 exec/store。脚本位置（ERB 文件:行）仍由
// exec 错误枚举携带，经 `script_location` 字段单独注入（见交付「需接线」）。
// ---------------------------------------------------------------------------

/// 错误链最大遍历深度（防自引用/成环 `source()` 导致报告构造死循环）。
const MAX_ERROR_CHAIN_DEPTH: usize = 16;

/// 沿 `source()` 链收集消息（外层在前，最深根因在尾）；首条 = 错误自身 Display。
/// 最多遍历 [`MAX_ERROR_CHAIN_DEPTH`] 层：环或超长链在此截断，保证构造有限终止。
pub fn error_chain_messages(err: &dyn std::error::Error) -> Vec<String> {
    let mut out = vec![err.to_string()];
    let mut cur = err.source();
    while let Some(source) = cur {
        if out.len() >= MAX_ERROR_CHAIN_DEPTH {
            break;
        }
        out.push(source.to_string());
        cur = source.source();
    }
    out
}

/// 链上最深层根因消息（无 source 时即错误自身）；对应 Kotlin `rootCauseOf`。
pub fn root_cause_message(err: &dyn std::error::Error) -> String {
    error_chain_messages(err).pop().unwrap_or_default()
}

impl ErrorReport {
    /// 把一条 Rust 错误链填进报告：`error_message`=外层、`root_cause`=最深根因、
    /// `error_stack_lines`=因果链（渲染时最深层在尾，与 Kotlin「最深层是根因」一致）。
    /// 不覆盖已显式设置的 `error_type`/`script_location`（宿主可先填再调本方法）。
    pub fn with_rust_error_chain(mut self, err: &dyn std::error::Error) -> Self {
        let chain = error_chain_messages(err);
        if let Some(first) = chain.first() {
            if !first.is_empty() {
                self.error_message = first.clone();
            }
        }
        self.root_cause = Some(root_cause_message(err));
        self.error_stack_lines = chain
            .into_iter()
            .enumerate()
            .map(|(i, msg)| if i == 0 { msg } else { format!("Caused by: {msg}") })
            .collect();
        self
    }
}

// ---------------------------------------------------------------------------
// 文件读留痕（ErrorReport.kt:390-462）
// ---------------------------------------------------------------------------

/// 一次失败相对读的结构化留痕（Kotlin `FileReadAttempt` 的 Rust 整形）。
#[derive(Debug, Clone, Default)]
pub struct FileReadAttempt {
    pub request: String,
    pub root: Option<String>,
    pub resolved: Option<String>,
    pub regular_file: bool,
    pub is_directory: bool,
    pub rejected_out_of_root: bool,
}

/// 一条失败读留痕（Kotlin `FileReadTrail.Entry`，`:393`）。
#[derive(Debug, Clone)]
pub struct FileReadTrailEntry {
    pub function: String,
    pub attempt: FileReadAttempt,
}

/// 失败相对读环形留痕（Kotlin `class FileReadTrail`，`:390`）。状态挂实例，无静态全局。
pub struct FileReadTrail {
    entries: VecDeque<FileReadTrailEntry>,
}

impl FileReadTrail {
    /// `store.aux` 槽名（Kotlin `:427`）。
    pub const AUX_KEY: &'static str = "file-read-trail";
    /// 可 grep 前缀（Kotlin `:430`）。
    pub const PREFIX: &'static str = "[rusera][file]";
    /// 宿主未提供根读数时的文案（Kotlin `:433`）。
    pub const NO_ROOT_MARK: &'static str = "（宿主未提供根读数）";
    /// 环形深度（Kotlin `:436`）。
    pub const RING: usize = 16;

    pub fn new() -> Self {
        Self { entries: VecDeque::with_capacity(Self::RING) }
    }

    /// 记录一次失败读；永远不抛（Kotlin `record`，`:397-404`）。stderr 第二通道由宿主接线。
    pub fn record(&mut self, function: &str, attempt: FileReadAttempt) {
        self.entries.push_back(FileReadTrailEntry { function: function.to_string(), attempt });
        while self.entries.len() > Self::RING {
            self.entries.pop_front();
        }
    }

    /// 最近失败读（旧在前，Kotlin `snapshot`，`:407`）。
    pub fn snapshot(&self) -> Vec<FileReadTrailEntry> {
        self.entries.iter().cloned().collect()
    }

    /// 报告行（旧在前；`full_root=false` 时根与落点只保留末两节，Kotlin `lines`，`:410-411`）。
    pub fn lines(&self, full_root: bool) -> Vec<String> {
        self.entries
            .iter()
            .map(|e| format!("{} {}", e.function, render_line(&e.attempt, full_root)))
            .collect()
    }
}

impl Default for FileReadTrail {
    fn default() -> Self {
        Self::new()
    }
}

fn render_line(attempt: &FileReadAttempt, full_root: bool) -> String {
    let root_text = attempt.root.as_deref().map(|r| display_root(r, full_root)).unwrap_or_else(|| FileReadTrail::NO_ROOT_MARK.to_string());
    let landing = if let Some(resolved) = &attempt.resolved {
        let kind = if attempt.regular_file {
            "（常规文件=是）"
        } else if attempt.is_directory {
            "（是目录，非文件）"
        } else {
            "（常规文件=否）"
        };
        format!("{}{}", display_root(resolved, full_root), kind)
    } else if attempt.rejected_out_of_root {
        "出根被拒（越界闸拦截，normalize 后不在根内）".to_string()
    } else {
        "路径无效（空串或非法）".to_string()
    };
    format!("请求={} 试的根={} 解析落点={}", attempt.request, root_text, landing)
}

/// 绝对路径末两节（`/` 或 `\` 分隔都取尾，Kotlin `tail2`，`:439-445`）。
fn tail2(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let segs: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() <= 2 {
        segs.join("/")
    } else {
        format!("…/{}", segs[segs.len() - 2..].join("/"))
    }
}

fn display_root(path: &str, full_root: bool) -> String {
    if full_root {
        path.to_string()
    } else {
        tail2(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_renders_sections_and_clip() {
        let report = ErrorReport {
            kind: "脚本运行报错".into(),
            timestamp_text: "2026-12-22 08:00:00".into(),
            error_type: "ErbError".into(),
            error_message: "boom".into(),
            console_tail_lines: vec!["最后一句".into()],
            ..Default::default()
        };
        let text = report.render();
        assert!(text.contains("Rusera 错误报告"));
        assert!(text.contains("[错误]"));
        assert!(text.contains("最后一句"));
        assert!(text.contains("报告结束"));
    }

    #[test]
    fn file_name_utc_epoch_and_offset() {
        // 1970-01-01 00:00:00 UTC
        assert_eq!(ErrorReport::file_name_at(0, 0), "rusera-report-19700101-000000.txt");
        // UTC+8 同一瞬间 = 08:00:00
        assert_eq!(ErrorReport::file_name_at(0, 28800), "rusera-report-19700101-080000.txt");
    }

    #[test]
    fn file_read_trail_ring_and_mask() {
        let mut trail = FileReadTrail::new();
        for i in 0..18 {
            trail.record("F", FileReadAttempt { request: format!("x{i}.erb"), root: Some("D:/work/game/root".into()), ..Default::default() });
        }
        assert_eq!(trail.snapshot().len(), 16);
        let full = trail.lines(true);
        assert!(full[0].contains("D:/work/game/root"));
        let masked = trail.lines(false);
        assert!(masked[0].contains("…/game/root"));
    }

    #[derive(Debug)]
    struct ChainRoot(&'static str);
    impl std::fmt::Display for ChainRoot {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.0)
        }
    }
    impl std::error::Error for ChainRoot {}

    #[derive(Debug)]
    struct ChainOuter(Box<dyn std::error::Error>);
    impl std::fmt::Display for ChainOuter {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "outer: {}", self.0)
        }
    }
    impl std::error::Error for ChainOuter {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(&*self.0)
        }
    }

    #[test]
    fn rust_error_chain_fills_message_root_and_stack() {
        let outer = ChainOuter(Box::new(ChainRoot("disk full")));
        let report = ErrorReport::default().with_rust_error_chain(&outer);
        assert_eq!(report.error_message, "outer: disk full");
        assert_eq!(report.root_cause.as_deref(), Some("disk full"));
        assert_eq!(report.error_stack_lines.len(), 2);
        assert!(report.error_stack_lines[1].contains("Caused by: disk full"));
        assert!(report.render().contains("根因：disk full"));
    }
}

#[cfg(test)]
mod host_builtins_fix_tests {
    use super::*;
    use std::fmt;

    #[derive(Debug)]
    struct Cyc;
    impl fmt::Display for Cyc {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("cycle")
        }
    }
    impl std::error::Error for Cyc {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(self)
        }
    }

    #[test]
    fn cyclic_error_source_terminates_at_depth_cap() {
        let chain = error_chain_messages(&Cyc);
        assert_eq!(chain.len(), MAX_ERROR_CHAIN_DEPTH);
        assert!(chain.iter().all(|m| m == "cycle"));
        assert_eq!(root_cause_message(&Cyc), "cycle");
    }

    #[test]
    fn build_stamp_and_channel_header_lines_are_clipped_as_whole_lines() {
        let line = clip(&format!("构建标识：{}", "X".repeat(1000)));
        assert!(!line.contains('\n'));
        let units: usize = line.chars().map(char::len_utf16).sum();
        assert!(units <= LINE_MAX_CHARS + "…（超长截断）".chars().map(char::len_utf16).sum::<usize>());
        assert!(line.ends_with("…（超长截断）"));
        // 多字节字符不按 UTF-8 字节切：emoji 以 UTF-16 单元计仍受上限约束。
        let e = clip(&"😀".repeat(500));
        assert!(e.ends_with("…（超长截断）"));
        assert!(e.chars().map(char::len_utf16).sum::<usize>() <= LINE_MAX_CHARS + 7);
    }
}
