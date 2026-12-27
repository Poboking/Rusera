//! 错误上报纯判定层（移植 `diag/ErrorReportUpload.kt`）。
//!
//! HTTP 管线归 app 壳（`ErrorReportUploader`），本层不碰网络/Android API（Kotlin `:4-13`）。
//! 隐私口径：报告原样 text/plain 直传；端点只允许 https；上报由出包参数决定（Kotlin `:14-20`）。

/// 单份报告体积上限 256 KiB（Kotlin `:26`）。
pub const MAX_BODY_BYTES: usize = 256 * 1024;
/// 共享令牌请求头（Kotlin `:29`）。
pub const TOKEN_HEADER: &str = "X-Rusera-Token";
/// 报告文件名请求头（Kotlin `:32`）。
pub const NAME_HEADER: &str = "X-Rusera-Report-Name";
/// 已上报索引文件名（Kotlin `:35`）。
pub const INDEX_FILE_NAME: &str = ".uploaded";
/// 索引滚动容量（Kotlin `:38`）。
pub const INDEX_CAP: usize = 200;
/// POST 超时毫秒（Kotlin `:41`）。
pub const TIMEOUT_MS: u64 = 5_000;
/// 崩溃兜底超时毫秒（Kotlin `:44`）。
pub const CRASH_TIMEOUT_MS: u64 = 3_000;

/// 上报判定入口（Kotlin `object ErrorReportUpload`，`:23`）。
pub struct ErrorReportUpload;

impl ErrorReportUpload {
    /// 端点可用：必须 https 且无空白；空/空白 = 通道未配置（Kotlin `:50-54`）。
    pub fn is_https_endpoint(endpoint: Option<&str>) -> bool {
        let Some(ep) = endpoint.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        ep.starts_with("https://") && !ep.chars().any(char::is_whitespace)
    }

    /// 是否报告文件名（Kotlin `:57-58`）。
    pub fn is_report_file_name(name: &str) -> bool {
        name.starts_with("rusera-report-") && name.ends_with(".txt")
    }

    /// 待上报名单：报告文件减去已上报索引，按名字升序（Kotlin `:64-65`）。
    pub fn pending_names(report_file_names: &[String], uploaded: &std::collections::HashSet<String>) -> Vec<String> {
        let mut names: Vec<String> = report_file_names
            .iter()
            .filter(|n| Self::is_report_file_name(n) && !uploaded.contains(*n))
            .cloned()
            .collect();
        names.sort();
        names
    }

    /// 合并已上报索引：旧 + 新去重、升序、滚动保留最近 `cap` 条（Kotlin `:71-72`）。
    pub fn merge_index(existing: &std::collections::HashSet<String>, new_names: &[String], cap: usize) -> Vec<String> {
        let mut all: Vec<String> = existing.iter().cloned().chain(new_names.iter().cloned()).collect();
        all.sort();
        all.dedup();
        let cap = cap.max(1);
        if all.len() > cap {
            all = all[all.len() - cap..].to_vec();
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_gate_and_file_name_shape() {
        assert!(ErrorReportUpload::is_https_endpoint(Some("https://w.example/x")));
        assert!(!ErrorReportUpload::is_https_endpoint(Some("http://w.example")));
        assert!(!ErrorReportUpload::is_https_endpoint(Some("  ")));
        assert!(ErrorReportUpload::is_report_file_name("rusera-report-20261222-000000.txt"));
        assert!(!ErrorReportUpload::is_report_file_name(".uploaded"));
    }

    #[test]
    fn pending_sorted_and_merge_keeps_tail() {
        let uploaded = std::collections::HashSet::from(["rusera-report-a.txt".to_string()]);
        let pending = ErrorReportUpload::pending_names(
            &["rusera-report-b.txt".into(), "rusera-report-a.txt".into(), "other.txt".into()],
            &uploaded,
        );
        assert_eq!(pending, vec!["rusera-report-b.txt".to_string()]);

        // 名字升序（时间戳形 = 时间序）后取尾部 cap 条，最新报告索引不丢。
        let merged = ErrorReportUpload::merge_index(
            &std::collections::HashSet::from(["rusera-report-20261222-000000.txt".to_string()]),
            &["rusera-report-20261222-010000.txt".to_string()],
            1,
        );
        assert_eq!(merged, vec!["rusera-report-20261222-010000.txt".to_string()]);
    }
}
