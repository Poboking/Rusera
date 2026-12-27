//! 调试/日志端口（`DebugPort`）：可注入字段 + 日志缓冲（不真实写文件）。
//!
//! 语义锚：
//! - `Creator.Method.cs:9628-9643`（GETDOINGFUNCTION）：当前扫描行的 `ParentLabelLine.LabelName`，
//!   无正在执行的用户函数 → `""`；
//! - `Creator.Method.cs:9479-9499`（GETMEMORYUSAGE）：`WorkingSet64`，异常口径 → 层内返回 0；
//! - `Creator.Method.cs:9502-9526`（CLEARMEMORY）：GC 前后工作集差值，异常口径 → 层内返回 0；
//! - `Creator.Method.cs:9884-9909`（OUTPUTLOG）：`filename` 缺省 `""`，`hideInfo` 仅当第 2 参
//!   等于 1；调 `Console.OutputLog` 后固定返回 1。
//!
//! 约定：`memory_usage`/`clear_memory` 默认 `None`（层内折算为 0）；`output_log` 只把
//! `LogEntry { filename, hide_info }` 收进 `logs` 缓冲供宿主/测试读取。

use rusera_vm_ports::host_state::DebugPort;
use rusera_vm_types::ErbStr;

/// 一条被缓冲的 `OUTPUTLOG` 调用记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    pub filename: ErbStr,
    pub hide_info: bool,
}

/// 可注入的调试状态端口。
#[derive(Clone, Debug)]
pub struct HostDebug {
    doing_function: ErbStr,
    memory_usage: Option<i64>,
    clear_memory: Option<i64>,
    logs: Vec<LogEntry>,
}

impl Default for HostDebug {
    fn default() -> Self {
        Self {
            doing_function: ErbStr::empty(),
            memory_usage: None,
            clear_memory: None,
            logs: Vec::new(),
        }
    }
}

impl HostDebug {
    pub fn new() -> Self {
        Self::default()
    }

    /// 注入 `GETDOINGFUNCTION` 的返回串。
    pub fn set_doing_function(&mut self, name: &str) {
        self.doing_function = ErbStr::from_str(name);
    }

    /// 注入 `GETMEMORYUSAGE` 的返回值（`None` → 层内 0）。
    pub fn set_memory_usage(&mut self, value: Option<i64>) {
        self.memory_usage = value;
    }

    /// 注入 `CLEARMEMORY` 的返回值（`None` → 层内 0）。
    pub fn set_clear_memory(&mut self, value: Option<i64>) {
        self.clear_memory = value;
    }

    /// 已缓冲的日志调用记录。
    pub fn logs(&self) -> &[LogEntry] {
        &self.logs
    }

    /// 已缓冲日志条数。
    pub fn log_count(&self) -> usize {
        self.logs.len()
    }

    /// 取走全部日志记录。
    pub fn take_logs(&mut self) -> Vec<LogEntry> {
        std::mem::take(&mut self.logs)
    }

    /// 清空日志记录。
    pub fn clear_logs(&mut self) {
        self.logs.clear();
    }
}

impl DebugPort for HostDebug {
    fn doing_function(&mut self) -> ErbStr {
        self.doing_function.clone()
    }

    fn memory_usage(&mut self) -> Option<i64> {
        self.memory_usage
    }

    fn clear_memory(&mut self) -> Option<i64> {
        self.clear_memory
    }

    fn output_log(&mut self, filename: &ErbStr, hide_info: bool) {
        self.logs.push(LogEntry {
            filename: filename.clone(),
            hide_info,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_empty_and_none() {
        let mut debug = HostDebug::new();
        assert!(debug.doing_function().is_empty());
        assert_eq!(debug.memory_usage(), None);
        assert_eq!(debug.clear_memory(), None);
        assert_eq!(debug.log_count(), 0);
    }

    #[test]
    fn injected_values_drive_port() {
        let mut debug = HostDebug::new();
        debug.set_doing_function("EVENTFIRST");
        debug.set_memory_usage(Some(123_456));
        debug.set_clear_memory(Some(4_096));
        assert_eq!(debug.doing_function().to_string(), "EVENTFIRST");
        assert_eq!(debug.memory_usage(), Some(123_456));
        assert_eq!(debug.clear_memory(), Some(4_096));

        debug.set_memory_usage(None);
        debug.set_clear_memory(None);
        debug.set_doing_function("");
        assert!(debug.doing_function().is_empty());
        assert_eq!(debug.memory_usage(), None);
        assert_eq!(debug.clear_memory(), None);
    }

    #[test]
    fn output_log_buffers_entries_and_can_be_drained() {
        let mut debug = HostDebug::new();
        debug.output_log(&ErbStr::from_str("a.log"), true);
        debug.output_log(&ErbStr::empty(), false);
        assert_eq!(
            debug.logs(),
            &[
                LogEntry {
                    filename: ErbStr::from_str("a.log"),
                    hide_info: true,
                },
                LogEntry {
                    filename: ErbStr::empty(),
                    hide_info: false,
                },
            ]
        );
        assert_eq!(debug.log_count(), 2);
        let taken = debug.take_logs();
        assert_eq!(taken.len(), 2);
        assert_eq!(debug.log_count(), 0);

        debug.output_log(&ErbStr::from_str("b.log"), false);
        debug.clear_logs();
        assert!(debug.logs().is_empty());
    }
}
