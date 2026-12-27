//! 六相位内存快照 + 滚动账（环形表 + 相邻重复去重；不做 IO）。
//!
//! 移植自 `core/host/MemorySnapshot.kt:29-142`。快照字段未知给 `-1`（格式化写 `?`），
//! `pssCalibrated=false` 时 PSS 只报读数不报填充率；分项是 PSS 组成部分，不得与 total 相加。

use std::collections::VecDeque;

const BYTES_PER_MIB: i64 = 1024 * 1024;
const INITIAL_CAPACITY: usize = 160;

/// 一行内存快照。锚：MemorySnapshot.kt:29-42。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemorySnapshot {
    pub phase: String,
    pub elapsed_ms: i64,
    pub heap_used: i64,
    pub heap_max: i64,
    pub pss_total: i64,
    pub pss_dalvik: i64,
    pub pss_native: i64,
    pub pss_other: i64,
    pub pss_calibrated: bool,
    pub native_heap_allocated: i64,
    pub native_cache_bytes: i64,
    pub scratch_in_flight: i64,
}

impl MemorySnapshot {
    pub fn new(phase: impl Into<String>, elapsed_ms: i64) -> Self {
        Self {
            phase: phase.into(),
            elapsed_ms,
            heap_used: -1,
            heap_max: -1,
            pss_total: -1,
            pss_dalvik: -1,
            pss_native: -1,
            pss_other: -1,
            pss_calibrated: false,
            native_heap_allocated: -1,
            native_cache_bytes: -1,
            scratch_in_flight: -1,
        }
    }

    /// 一行快照文本；未知列整段消失，`pss` 整列为 -1 时只写 `pss=?`。锚：MemorySnapshot.kt:52-70。
    pub fn format(&self) -> String {
        let mut s = String::with_capacity(INITIAL_CAPACITY);
        s.push_str("snap t=");
        s.push_str(&self.elapsed_ms.to_string());
        s.push_str("ms phase=");
        s.push_str(&self.phase);
        s.push_str(" heap=");
        s.push_str(&mib_or_q(self.heap_used));
        s.push('/');
        s.push_str(&mib_or_q(self.heap_max));
        s.push_str("MiB pss=");
        if self.pss_total < 0 {
            s.push('?');
        } else {
            s.push_str(&mib_or_q(self.pss_total));
            s.push_str("MiB");
            if !self.pss_calibrated {
                s.push_str("(uncal)");
            }
            if self.pss_dalvik >= 0 || self.pss_native >= 0 || self.pss_other >= 0 {
                s.push_str(" dv=");
                s.push_str(&mib_or_q(self.pss_dalvik));
                s.push_str(" nat=");
                s.push_str(&mib_or_q(self.pss_native));
                s.push_str(" oth=");
                s.push_str(&mib_or_q(self.pss_other));
            }
        }
        if self.native_heap_allocated >= 0 {
            s.push_str(" natHeap=");
            s.push_str(&mib_or_q(self.native_heap_allocated));
            s.push_str("MiB");
        }
        if self.native_cache_bytes >= 0 {
            s.push_str(" natCache=");
            s.push_str(&mib_or_q(self.native_cache_bytes));
            s.push_str("MiB");
        }
        if self.scratch_in_flight >= 0 {
            s.push_str(" scr=");
            s.push_str(&mib_or_q(self.scratch_in_flight));
            s.push_str("MiB");
        }
        s
    }
}

fn mib_or_q(bytes: i64) -> String {
    if bytes < 0 {
        "?".to_string()
    } else {
        (bytes / BYTES_PER_MIB).to_string()
    }
}

/// 快照滚动账：环形表 + 相邻重复去重；`maybe_append` 返回需落盘全文，调用方决定 IO。
/// 锚：MemorySnapshot.kt:97-142。
#[derive(Debug)]
pub struct MemorySnapshotLog {
    max_lines: usize,
    min_interval_ms: i64,
    lines: VecDeque<String>,
    last_at_ms: i64,
}

impl MemorySnapshotLog {
    pub const DEFAULT_MAX_LINES: usize = 512;
    pub const DEFAULT_MIN_INTERVAL_MS: i64 = 1_000;

    pub fn new(max_lines: usize, min_interval_ms: i64) -> Self {
        assert!(max_lines > 0, "maxLines 必须 > 0（实际 {max_lines}）");
        assert!(min_interval_ms >= 0, "minIntervalMs 不许为负（实际 {min_interval_ms}）");
        Self {
            max_lines,
            min_interval_ms,
            lines: VecDeque::with_capacity(max_lines),
            last_at_ms: -1,
        }
    }

    pub fn default_log() -> Self {
        Self::new(Self::DEFAULT_MAX_LINES, Self::DEFAULT_MIN_INTERVAL_MS)
    }

    /// 记一发并返回**借用**全文（旧在前），被节流/去重掉返回 None。
    ///
    /// 新热路径接口：调用方直接写盘/哈希，不产生整表 `Vec<String>` 分配；借用绑定本次 `&mut self`。
    pub fn maybe_append_ref(
        &mut self,
        now_ms: i64,
        snapshot: &MemorySnapshot,
        force: bool,
    ) -> Option<&[String]> {
        if !self.record(now_ms, snapshot, force) {
            return None;
        }
        Some(self.lines.make_contiguous())
    }

    /// 兼容旧 API：记一发并返回 owned 全文副本（旧在前）；不需要所有权时用 [`Self::maybe_append_ref`]。
    /// 锚：MemorySnapshot.kt:117-128。
    pub fn maybe_append(
        &mut self,
        now_ms: i64,
        snapshot: &MemorySnapshot,
        force: bool,
    ) -> Option<Vec<String>> {
        self.maybe_append_ref(now_ms, snapshot, force)
            .map(|lines| lines.to_vec())
    }

    fn record(&mut self, now_ms: i64, snapshot: &MemorySnapshot, force: bool) -> bool {
        let line = snapshot.format();
        // 上次入环的行就是去重基准；不再额外长期保留一份 last_line 克隆。
        let same_as_last = self.lines.back().is_some_and(|last| *last == line);
        let throttled = !force
            && self.last_at_ms >= 0
            && now_ms - self.last_at_ms < self.min_interval_ms
            && same_as_last;
        if throttled {
            return false;
        }
        self.last_at_ms = now_ms;
        self.lines.push_back(line);
        while self.lines.len() > self.max_lines {
            self.lines.pop_front();
        }
        true
    }

    /// 当前滚动全文的借用视图（自动把环形缓冲整理为连续切片）；不克隆任何行。
    pub fn snapshot_ref(&mut self) -> &[String] {
        self.lines.make_contiguous()
    }

    pub fn lines(&self) -> Vec<String> {
        self.lines.iter().cloned().collect()
    }

    pub fn size(&self) -> usize {
        self.lines.len()
    }
}
