//! Kotlin→Rust 移植：`mod/ModLogBuffer.kt`（按包有界的最近日志环）。
//!
//! 环只记 `emit` 已实际发出的行；超容逐出最旧一行，时序保持。Rust 内核单线程（ADR-003），
//! 故用 `&mut self` + `VecDeque`，不引入 Kotlin 的 `synchronized` 锁。
//! 锚：`core-vm/.../core/mod/ModLogBuffer.kt:29`。

use std::collections::VecDeque;

/// 默认每包最近日志环容量（Kotlin `MOD_LOG_BUFFER_CAPACITY = 50`）。
pub const MOD_LOG_BUFFER_CAPACITY: usize = 50;

/// 按包有界的最近日志环：超容逐出最旧一行。
#[derive(Clone, Debug)]
pub struct ModLogBuffer {
    capacity: usize,
    lines: VecDeque<String>,
}

impl ModLogBuffer {
    /// 指定容量构造；容量必须为正（Kotlin `require(capacity > 0)`）。
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0, "日志环容量必须为正: {capacity}");
        ModLogBuffer { capacity, lines: VecDeque::with_capacity(capacity) }
    }

    /// 默认容量 [`MOD_LOG_BUFFER_CAPACITY`]。
    pub fn with_default() -> Self {
        Self::new(MOD_LOG_BUFFER_CAPACITY)
    }

    /// 记一行已发出的日志；环满时逐出最旧一行（写入顺序 = 调用顺序）。
    pub fn append(&mut self, line: impl Into<String>) {
        if self.lines.len() >= self.capacity {
            self.lines.pop_front();
        }
        self.lines.push_back(line.into());
    }

    /// 最近日志快照（旧到新）；只读副本，后续写入不影响已取快照。
    pub fn recent_lines(&self) -> Vec<String> {
        self.lines.iter().cloned().collect()
    }

    /// 当前行数。
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    /// 环是否为空。
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_oldest_and_keeps_order() {
        let mut buf = ModLogBuffer::new(3);
        buf.append("a");
        buf.append("b");
        buf.append("c");
        buf.append("d");
        assert_eq!(buf.recent_lines(), vec!["b", "c", "d"]);
        assert_eq!(buf.len(), 3);
    }

    #[test]
    fn snapshot_is_independent() {
        let mut buf = ModLogBuffer::with_default();
        buf.append("x");
        let snap = buf.recent_lines();
        buf.append("y");
        assert_eq!(snap, vec!["x"]);
        assert_eq!(buf.recent_lines(), vec!["x", "y"]);
    }

    #[test]
    #[should_panic(expected = "日志环容量必须为正")]
    fn zero_capacity_rejected() {
        let _ = ModLogBuffer::new(0);
    }
}
