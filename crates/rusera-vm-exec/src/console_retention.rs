//! 有界控制台历史/窗口（L33-P2-7）。
//!
//! `KernelExec` 的控制台既服务 seq0/全屏快照与 `CLEARLINE` 的尾部行语义，也服务宿主
//! 按 `since_seq` 拉取的增量日志。两条用途共享同一份有序块流：本模块用 `VecDeque` 保存
//! 最近一段窗口，按行对齐淘汰最旧前缀，并把“保留窗口起点”推进到 [`base_seq`]。
//!
//! 语义：
//! - 上限只约束保留块数（默认 [`DEFAULT_CONSOLE_RETENTION_CHUNKS`]，可由
//!   `ExecConfig::console_retention_chunks` 配置）；正常追加遇满时一次淘汰最旧行，
//!   O(1) 均摊。若单个逻辑行本身超过上限，则只淘汰超出部分（从该行中部开始保留，
//!   这是有界窗口的固有边界）。
//! - `console_delta(since)`：`since >= base_seq` 时按原契约返回 `seq >= since` 的块，
//!   `seq_base == since`；`since < base_seq`（请求起点已淘汰/清空）时降级为**新全屏
//!   快照**：返回完整保留窗口，`seq_base == base_seq > since`。客户端可用
//!   `delta.seq_base > since` 判定必须丢弃旧显示态并用返回块重建。
//! - `CLEARLINE` 仍按逻辑行从尾部截断；逻辑行计数 `logical_lines` 独立于窗口保留
//!   （对齐 C# `EmueraConsole.logicalLineCount`：MaxLog 淘汰旧行不减少计数，CLEARLINE
//!   按请求行数递减，下限 0）。因此 `LINECOUNT` 在窗口淘汰后仍与无界历史一致。
//! - 每个保留块记录是否经过 Console 预算记账。淘汰/截断逐块归还且只归还记账块
//!   （`budgeted_chunks * size_of::<ConsoleChunk>()`）；错误/警告系统行不记费，
//!   从不归还 Console 预算，混排也不会错扣或 double-release。
#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::mem::size_of;

use crate::vm::{ConsoleChunk, ConsoleDelta, PrintKind};

/// 默认保留窗口（块）：现有宿主最大行窗口为 10000 逻辑行（LineBufferConsole /
/// kernel-ffi `DEFAULT_MAX_LINES`），常见 PRINTL 为 Text+Newline 两块；考虑多块
/// HTML/按钮行与晚到客户端全屏重建，取 65536 块（典型 ≥32768 行）留足余量。
pub const DEFAULT_CONSOLE_RETENTION_CHUNKS: usize = 65_536;
/// 窗口至少容纳一个 Text+Newline 对；更小配置会被钳到此值。
pub const MIN_CONSOLE_RETENTION_CHUNKS: usize = 2;

/// 配置归一：0 = 使用默认；过小钳到 [`MIN_CONSOLE_RETENTION_CHUNKS`]。
pub(crate) fn normalize_console_retention_chunks(chunks: usize) -> usize {
    if chunks == 0 {
        DEFAULT_CONSOLE_RETENTION_CHUNKS
    } else {
        chunks.max(MIN_CONSOLE_RETENTION_CHUNKS)
    }
}

/// 控制台保留窗口的公开只读读数（无副作用，测试/诊断/预算对账用）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConsoleRetentionStats {
    /// 当前保留块数（≤ `capacity_chunks`）。
    pub retained_chunks: usize,
    /// 其中经过 Console 预算记账的块数。
    pub retained_budgeted_chunks: usize,
    /// 其中未记账的系统行块数（错误/警告）。
    pub retained_unbudgeted_chunks: usize,
    /// 配置的保留上限（块）。
    pub capacity_chunks: usize,
    /// `VecDeque` 实际已分配槽数（达到稳定窗口后为 O(capacity)，不随会话增长）。
    pub backing_capacity_chunks: usize,
    /// 当前保留窗口的起点 seq；空窗口时为下一个待分配 seq。
    pub base_seq: u64,
    /// 下一个待分配 seq（`console_seq()`）。
    pub next_seq: u64,
    /// 因窗口上限被淘汰的累计块数（仅最旧前缀淘汰，不含 CLEARLINE/discard）。
    pub dropped_chunks: u64,
    /// 上述淘汰块中记账块的数量。
    pub dropped_budgeted_chunks: u64,
    /// 上述淘汰块中未记账系统行的数量。
    pub dropped_unbudgeted_chunks: u64,
    /// 逻辑行计数（含已被窗口淘汰的历史；CLEARLINE 递减、SKIPDISP 不影响）。
    pub logical_lines: i64,
    /// 当前末尾是否处于未换行的 pending 文本行。
    pub pending_text: bool,
    /// 当前保留块的逻辑字节（`size_of::<ConsoleChunk>() + text.buf_bytes()`）。
    pub retained_bytes: u64,
}

/// 一次移除（淘汰/清尾）的记账汇总；KernelExec 据此一次性归还 Console 预算。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ConsoleRemoval {
    pub removed_chunks: u64,
    pub budgeted_chunks: u64,
    pub unbudgeted_chunks: u64,
}

struct ConsoleEntry {
    chunk: ConsoleChunk,
    budgeted: bool,
}

/// 集中式有界控制台保留窗口。
pub(crate) struct ConsoleRetention {
    entries: VecDeque<ConsoleEntry>,
    capacity_chunks: usize,
    base_seq: u64,
    dropped_chunks: u64,
    dropped_budgeted_chunks: u64,
    dropped_unbudgeted_chunks: u64,
    budgeted_chunks: usize,
    logical_lines: i64,
    pending_text: bool,
    text_bytes: u64,
}

impl ConsoleRetention {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            capacity_chunks: normalize_console_retention_chunks(limit),
            base_seq: 0,
            dropped_chunks: 0,
            dropped_budgeted_chunks: 0,
            dropped_unbudgeted_chunks: 0,
            budgeted_chunks: 0,
            logical_lines: 0,
            pending_text: false,
            text_bytes: 0,
        }
    }

    #[inline]
    pub(crate) fn logical_lines(&self) -> i64 {
        self.logical_lines
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[inline]
    pub(crate) fn last(&self) -> Option<&ConsoleChunk> {
        self.entries.back().map(|entry| &entry.chunk)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &ConsoleChunk> {
        self.entries.iter().map(|entry| &entry.chunk)
    }

    pub(crate) fn iter_rev(&self) -> impl Iterator<Item = &ConsoleChunk> {
        self.entries.iter().rev().map(|entry| &entry.chunk)
    }

    /// 当前保留块的逻辑字节（ConsoleChunk 头 + 文本缓冲口径，与旧 `console_bytes` 一致）。
    #[inline]
    pub(crate) fn retained_logical_bytes(&self) -> u64 {
        self.entries.len() as u64 * size_of::<ConsoleChunk>() as u64 + self.text_bytes
    }

    pub(crate) fn stats(&self, next_seq: u64) -> ConsoleRetentionStats {
        ConsoleRetentionStats {
            retained_chunks: self.entries.len(),
            retained_budgeted_chunks: self.budgeted_chunks,
            retained_unbudgeted_chunks: self.entries.len().saturating_sub(self.budgeted_chunks),
            capacity_chunks: self.capacity_chunks,
            backing_capacity_chunks: self.entries.capacity(),
            base_seq: self.base_seq,
            next_seq,
            dropped_chunks: self.dropped_chunks,
            dropped_budgeted_chunks: self.dropped_budgeted_chunks,
            dropped_unbudgeted_chunks: self.dropped_unbudgeted_chunks,
            logical_lines: self.logical_lines,
            pending_text: self.pending_text,
            retained_bytes: self.retained_logical_bytes(),
        }
    }

    /// 窗口调整（配置/运行期 `set_console_retention_chunks`）：立即按新上限淘汰最旧块。
    pub(crate) fn set_capacity(&mut self, limit: usize) -> ConsoleRemoval {
        self.capacity_chunks = normalize_console_retention_chunks(limit);
        if self.entries.len() > self.capacity_chunks {
            self.trim_over_capacity()
        } else {
            ConsoleRemoval::default()
        }
    }

    /// 释放多余的 VecDeque 槽位（只在运行期调小上限时调用，不进入热路径）。
    pub(crate) fn shrink_to_fit(&mut self) {
        self.entries.shrink_to_fit();
    }

    /// 追加一块；返回因上限淘汰的最旧块汇总（调用方据此归还 Console 预算）。
    pub(crate) fn push(&mut self, chunk: ConsoleChunk, budgeted: bool) -> ConsoleRemoval {
        debug_assert!(
            self.entries
                .back()
                .map_or(true, |entry| entry.chunk.seq < chunk.seq),
            "console chunk seq must be strictly monotonic"
        );
        // 逻辑行计数按无界流维护：Newline 结束当前行；Text 在空/已换行处开启新行。
        match chunk.kind {
            PrintKind::Text => {
                if !self.pending_text {
                    self.logical_lines = self.logical_lines.saturating_add(1);
                    self.pending_text = true;
                }
            }
            PrintKind::Newline => {
                if !self.pending_text {
                    self.logical_lines = self.logical_lines.saturating_add(1);
                }
                self.pending_text = false;
            }
        }
        if chunk.kind == PrintKind::Text {
            self.text_bytes = self.text_bytes.saturating_add(chunk.text.buf_bytes());
        }
        if budgeted {
            self.budgeted_chunks += 1;
        }
        self.entries.push_back(ConsoleEntry { chunk, budgeted });
        if self.entries.len() > self.capacity_chunks {
            self.trim_over_capacity()
        } else {
            ConsoleRemoval::default()
        }
    }

    /// 超上限时淘汰最旧前缀。均摊 O(1)：
    /// - 先弹出至少 `excess = len - capacity` 块；
    /// - 若最后弹出的是 Text 且新队首恰为 Newline，则再弹这一块（它是被淘汰行的终止符，
    ///   避免保留窗口以孤立换行开头）；裸 Newline 行/超长单行不会多弹整行。
    fn trim_over_capacity(&mut self) -> ConsoleRemoval {
        let mut out = ConsoleRemoval::default();
        while self.entries.len() > self.capacity_chunks {
            let excess = self.entries.len() - self.capacity_chunks;
            let mut last_was_newline = false;
            for _ in 0..excess {
                let Some(entry) = self.entries.pop_front() else {
                    break;
                };
                last_was_newline = entry.chunk.kind == PrintKind::Newline;
                self.note_evict(entry, &mut out);
            }
            if !last_was_newline
                && self
                    .entries
                    .front()
                    .is_some_and(|entry| entry.chunk.kind == PrintKind::Newline)
            {
                if let Some(entry) = self.entries.pop_front() {
                    self.note_evict(entry, &mut out);
                }
            }
        }
        if out.removed_chunks > 0 {
            if let Some(front) = self.entries.front() {
                self.base_seq = front.chunk.seq;
            }
        }
        out
    }

    fn note_evict(&mut self, entry: ConsoleEntry, out: &mut ConsoleRemoval) {
        out.removed_chunks += 1;
        self.dropped_chunks += 1;
        if entry.budgeted {
            out.budgeted_chunks += 1;
            self.dropped_budgeted_chunks += 1;
            self.budgeted_chunks = self.budgeted_chunks.saturating_sub(1);
        } else {
            out.unbudgeted_chunks += 1;
            self.dropped_unbudgeted_chunks += 1;
        }
        if entry.chunk.kind == PrintKind::Text {
            self.text_bytes = self.text_bytes.saturating_sub(entry.chunk.text.buf_bytes());
        }
    }

    /// 从尾部弹出一块并计入移除汇总（不改变逻辑行计数；调用方按行语义更新）。
    fn pop_back_counted(&mut self, out: &mut ConsoleRemoval) -> bool {
        let Some(entry) = self.entries.pop_back() else {
            return false;
        };
        out.removed_chunks += 1;
        if entry.budgeted {
            out.budgeted_chunks += 1;
            self.budgeted_chunks = self.budgeted_chunks.saturating_sub(1);
        } else {
            out.unbudgeted_chunks += 1;
        }
        if entry.chunk.kind == PrintKind::Text {
            self.text_bytes = self.text_bytes.saturating_sub(entry.chunk.text.buf_bytes());
        }
        true
    }

    /// CLEARLINE：从尾部删除 `count` 个逻辑行（语义与旧 `clear_console_lines` 完全一致）。
    /// 逻辑行计数按请求递减并钳到 0（保留已淘汰历史对 LINECOUNT 的贡献，直到被 CLEARLINE
    /// 明确删除）；清空保留窗口时 `base_seq` 推进到 `next_seq`，下一次输出开启新全屏基线。
    pub(crate) fn clear_lines(&mut self, count: i64, next_seq: u64) -> ConsoleRemoval {
        let mut out = ConsoleRemoval::default();
        if count <= 0 {
            return out;
        }
        let mut remaining = count;
        while remaining > 0 {
            let Some(last) = self.entries.back() else {
                break;
            };
            let before = out.removed_chunks;
            if last.chunk.kind == PrintKind::Newline {
                self.pop_back_counted(&mut out);
            }
            while let Some(back) = self.entries.back() {
                if back.chunk.kind == PrintKind::Newline {
                    break;
                }
                self.pop_back_counted(&mut out);
            }
            if out.removed_chunks == before {
                break;
            }
            remaining -= 1;
        }
        self.logical_lines = self.logical_lines.saturating_sub(count).max(0);
        self.pending_text = self
            .entries
            .back()
            .is_some_and(|entry| entry.chunk.kind == PrintKind::Text);
        if self.entries.is_empty() {
            self.base_seq = self.base_seq.max(next_seq);
        }
        out
    }

    /// HTML_POPPRINTINGSTR 的 pending 文本回收：删掉末尾未换行块；若删掉了 pending 行，
    /// 逻辑行计数减一。返回实际移除汇总供预算归还。
    pub(crate) fn discard_pending_chunks(&mut self, next_seq: u64) -> ConsoleRemoval {
        let mut out = ConsoleRemoval::default();
        let had_pending = self.pending_text;
        while let Some(back) = self.entries.back() {
            if back.chunk.kind == PrintKind::Newline {
                break;
            }
            self.pop_back_counted(&mut out);
        }
        if out.removed_chunks > 0 {
            if had_pending {
                self.logical_lines = self.logical_lines.saturating_sub(1).max(0);
            }
            self.pending_text = false;
            if self.entries.is_empty() {
                self.base_seq = self.base_seq.max(next_seq);
            }
        }
        out
    }

    /// 只读控制台 delta 生成（见模块头语义）。只克隆实际返回的块；窗口内起点用二分定位，
    /// 不扫描/克隆被淘汰前缀。
    pub(crate) fn delta(&self, since_seq: u64) -> ConsoleDelta {
        let (seq_base, start) = if since_seq < self.base_seq {
            (self.base_seq, 0)
        } else {
            (since_seq, self.lower_bound(since_seq))
        };
        let mut chunks = Vec::with_capacity(self.entries.len().saturating_sub(start));
        chunks.extend(self.entries.iter().skip(start).map(|entry| entry.chunk.clone()));
        ConsoleDelta { seq_base, chunks }
    }

    fn lower_bound(&self, seq: u64) -> usize {
        let mut lo = 0usize;
        let mut hi = self.entries.len();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.entries[mid].chunk.seq < seq {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::CallError;
    use crate::vm::{ExecConfig, KernelExec};
    use crate::source::{FuncMeta, OP_RETURN};
    use rusera_vm_ports::BudgetClass;
    use rusera_vm_types::ErbError;

    fn kernel_with_capacity(capacity: usize) -> KernelExec {
        let mut b = crate::source::ProgramBuilder::new();
        let zero = b.int_const(0);
        b.add_stmt(OP_RETURN, crate::source::Site::Return { expr: zero });
        b.add_func(FuncMeta {
            name: "MAIN".into(),
            entry: 0,
            end: 1,
            local_int: 0,
            local_str: 0,
            arg_int: 0,
            arg_str: 0,
            int_required: 0,
            str_required: 0,
            int_defaults: vec![],
            str_defaults: vec![],
        });
        let cfg = ExecConfig {
            console_retention_chunks: capacity,
            ..ExecConfig::default()
        };
        KernelExec::new(b.finish().unwrap(), cfg)
    }

    fn line_count(k: &mut KernelExec) -> i64 {
        let p = k.sys.resolve_pseudo("LINECOUNT").unwrap();
        k.sys_pseudo_int(&p, &[]).unwrap()
    }

    fn console_live(k: &KernelExec) -> u64 {
        k.stats().class_committed[BudgetClass::Console.index()]
    }

    fn assert_budget_conserved(k: &KernelExec) {
        let stats = k.console_retention_stats();
        let chunk = size_of::<ConsoleChunk>() as u64;
        assert_eq!(stats.retained_chunks, stats.retained_budgeted_chunks + stats.retained_unbudgeted_chunks);
        assert_eq!(console_live(k), stats.retained_budgeted_chunks as u64 * chunk);
        assert_eq!(k.stats().console_bytes, stats.retained_bytes);
        assert!(
            stats.backing_capacity_chunks <= stats.capacity_chunks.saturating_mul(4).max(8),
            "backing storage stays O(configured window): {stats:?}"
        );
    }

    #[test]
    fn bounded_window_evicts_aligned_keeps_linecount_and_falls_back_to_full_snapshot() {
        let mut k = kernel_with_capacity(8);
        for i in 0..50 {
            k.emit_text(rusera_vm_types::ErbStr::from_str(&format!("line-{i}")), true).unwrap();
        }
        let stats = k.console_retention_stats();
        assert_eq!(stats.capacity_chunks, 8);
        assert_eq!(stats.retained_chunks, 8);
        assert_eq!(stats.retained_budgeted_chunks, 8);
        assert_eq!(stats.base_seq, 92, "50 lines = 100 chunks, last 4 lines kept");
        assert_eq!(stats.next_seq, 100);
        assert_eq!(stats.dropped_chunks, 92);
        assert_eq!(line_count(&mut k), 50, "evicted historical lines still count for LINECOUNT");
        assert_budget_conserved(&k);

        let full = k.console_delta(0);
        assert_eq!(full.seq_base, 92, "rolled-out start degrades to new full snapshot");
        assert_eq!(full.chunks.first().unwrap().seq, 92);
        assert_eq!(full.chunks.last().unwrap().seq, 99);
        assert_eq!(
            full.chunks.iter().map(|c| c.text.to_string()).filter(|s| !s.is_empty()).collect::<Vec<_>>(),
            vec!["line-46", "line-47", "line-48", "line-49"],
            "window starts on a logical line boundary"
        );
        assert_eq!(k.console_delta(0), full, "repeated snapshot request is idempotent");
        assert_eq!(k.console_delta(50), full, "any evicted since maps to same full snapshot");
        let mid = k.console_delta(97);
        assert_eq!(mid.seq_base, 97);
        assert_eq!(mid.chunks.iter().map(|c| c.seq).collect::<Vec<_>>(), vec![97, 98, 99]);
        let empty = k.console_delta(100);
        assert_eq!(empty.seq_base, 100);
        assert!(empty.chunks.is_empty());

        // 运行期调小上限：立即按行对齐淘汰并归还多出的 Console 预算。
        k.set_console_retention_chunks(4);
        let shrunk = k.console_retention_stats();
        assert_eq!(shrunk.capacity_chunks, 4);
        assert_eq!(shrunk.retained_chunks, 4);
        assert_eq!(shrunk.base_seq, 96);
        assert_eq!(shrunk.next_seq, 100);
        let shrunk_delta = k.console_delta(0);
        assert_eq!(shrunk_delta.seq_base, 96);
        assert_eq!(shrunk_delta.chunks.len(), 4);
        assert_eq!(&shrunk_delta.chunks[..], &full.chunks[4..], "shrink keeps the newest aligned 2 lines");
        assert_budget_conserved(&k);

        k.clear_console_lines(1);
        let stats = k.console_retention_stats();
        assert_eq!(stats.retained_chunks, 2);
        assert_eq!(line_count(&mut k), 49);
        assert_budget_conserved(&k);

        k.clear_console_lines(100);
        let stats = k.console_retention_stats();
        assert_eq!(stats.retained_chunks, 0);
        assert_eq!(stats.base_seq, 100, "clear-all advances base to next seq");
        assert_eq!(line_count(&mut k), 0);
        assert_budget_conserved(&k);
        assert!(k.console_delta(0).chunks.is_empty());
        assert_eq!(k.console_delta(0).seq_base, 100);

        k.emit_text(rusera_vm_types::ErbStr::from_str("after-clear"), true).unwrap();
        let after = k.console_delta(0);
        assert_eq!(after.seq_base, 100);
        assert_eq!(after.chunks.iter().map(|c| c.seq).collect::<Vec<_>>(), vec![100, 101]);
        assert_eq!(line_count(&mut k), 1);
        assert_budget_conserved(&k);
    }

    #[test]
    fn pending_flush_discard_echo_clear_and_unbudgeted_error_lines_conserve_budget() {
        use rusera_vm_types::ErbStr;
        let mut k = kernel_with_capacity(12);
        k.emit_text(ErbStr::from_str("kept"), true).unwrap();
        k.emit_text(ErbStr::from_str("pending"), false).unwrap();
        assert_eq!(line_count(&mut k), 2);
        assert_eq!(k.console_delta(0).chunks.len(), 3);
        assert_budget_conserved(&k);

        k.flush_pending_console_line().unwrap();
        assert_eq!(line_count(&mut k), 2, "flush closes pending line without double counting");
        assert_eq!(k.console_delta(0).chunks.len(), 4);
        assert_budget_conserved(&k);

        k.echo_host_input_line("echo");
        assert_eq!(line_count(&mut k), 3);
        let before_pending = k.console_retention_stats();
        k.emit_text(ErbStr::from_str("discard-me"), false).unwrap();
        assert_eq!(line_count(&mut k), 4);
        k.discard_pending_console_chunks();
        let mut expected = before_pending;
        expected.next_seq += 1; // 分配过的 seq 单调不复用；其余窗口/行数/预算读数应完全复原。
        assert_eq!(k.console_retention_stats(), expected, "discard restores the pre-pending window/budget/lines");
        assert_eq!(line_count(&mut k), 3);
        assert_budget_conserved(&k);
        let second = k.console_retention_stats();
        k.discard_pending_console_chunks();
        assert_eq!(k.console_retention_stats(), second, "second discard is a no-op");

        // 未记账错误行（Text+Newline）与记账输出混排，然后触发窗口淘汰；只归还记账块。
        let failed: Result<(), CallError> = k.fail(ErbError::Aborted);
        assert!(failed.is_err());
        assert_eq!(k.console_retention_stats().retained_unbudgeted_chunks, 2);
        assert_budget_conserved(&k);
        for i in 0..10 {
            k.echo_host_input_line(&format!("e{i}"));
        }
        let stats = k.console_retention_stats();
        assert!(stats.dropped_chunks > 0);
        assert!(stats.retained_chunks <= 12);
        assert_budget_conserved(&k);
        // CLEARLINE 截尾后仍守恒；多次/超量 clear 不会把 Console 预算减穿成负。
        k.clear_console_lines(1);
        assert_budget_conserved(&k);
        k.clear_console_lines(1_000);
        let stats = k.console_retention_stats();
        assert_eq!(stats.retained_chunks, 0);
        assert_eq!(console_live(&k), 0);
        k.clear_console_lines(1_000);
        assert_eq!(console_live(&k), 0, "repeated clear never double releases");
        assert_eq!(k.console_retention_stats().dropped_chunks, stats.dropped_chunks);
    }
}
