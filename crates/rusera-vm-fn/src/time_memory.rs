//! 进程内存读数纯解析（源 `core/fn/TimeMethods.kt:260-286`）。
//!
//! `TimeMethodHost` 的时钟/内存宿主装配（`TimeMethods.kt:251-258`）与 JVM 堆回落
//! `usedHeapBytes`（`:289`，依赖 `java.lang.Runtime`）属宿主侧，不在纯 core 层移植；
//! 这里只落可离线单测的 `/proc/self/status` VmRSS 解析与计数器标识。

/// 内存读数取的是哪一个数（`TimeMethods.kt:261-267`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryCounter {
    /// `/proc/self/status` 的 `VmRSS`（kB × 1024）；与原版 WorkingSet64 同口径（物理驻留）。
    ProcStatusVmRss,
    /// `Runtime.totalMemory - freeMemory`（仅 Java 堆已用；Windows/无 procfs 时回落）。
    UsedHeap,
}

/// 一次内存读数（`TimeMethods.kt:275`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryUsageReading {
    /// 字节数（原版 WorkingSet64 单位，无 KB 换算，`FunctionMethodCreator.cs:8319`）。
    pub bytes: i64,
    /// 取的是哪个计数器；与原版口径的差靠此字段判，不许静默等价。
    pub counter: MemoryCounter,
}

/// 从 `/proc/self/status` 文本行取 `VmRSS`（proc(5)：单位 kB）。
///
/// 没有该字段返回 `None`；字段存在但数字非法也返回 `None`（Kotlin `:282` 直接 return null，
/// 不继续扫后续行）。
pub fn parse_vm_rss_bytes(status_lines: &[String]) -> Option<i64> {
    for line in status_lines {
        let Some(rest) = line.strip_prefix("VmRSS:") else {
            continue;
        };
        let kb = rest
            .trim()
            .split([' ', '\t'])
            .find(|token| !token.is_empty())?
            .parse::<i64>()
            .ok()?;
        return Some(kb * 1024);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vm_rss_kb_to_bytes() {
        let lines = vec![
            "Name:\teraTW".to_string(),
            "VmPeak:\t100000 kB".to_string(),
            "VmRSS:\t  12345 kB".to_string(),
        ];
        assert_eq!(parse_vm_rss_bytes(&lines), Some(12345 * 1024));
    }

    #[test]
    fn missing_or_malformed_returns_none() {
        assert_eq!(parse_vm_rss_bytes(&["VmSize:\t1 kB".to_string()]), None);
        assert_eq!(parse_vm_rss_bytes(&["VmRSS:\tnotanumber kB".to_string()]), None);
    }
}
