//! 分片惰性扁平池的内存预算（移植自 core/code/FlatPoolBudget.kt:41-104）。
//!
//! 纯判式：不读进程读数，堆上限与档位由调用方传入。`resident_bytes` 是片缓存份额
//! （随片数缩放），`reserve_bytes` 是实测总增量上界（不随片数缩放，大头是执行路径固定开销）。

/// 分片扁平池预算：片数上限、每片语句数、两笔字节读数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlatPoolBudget {
    /// 同时驻留的片数上限（LRU）；0 = 不开放。
    pub max_segments: u32,
    /// 每片语句数（与 [`SEGMENT_STATEMENTS`] 同值）。
    pub segment_statements: u32,
    /// 片缓存份额（诊断/报告面读数，不参与预检）。
    pub resident_bytes: u64,
    /// 预检要记的总增量预留（不随片数缩放）。
    pub reserve_bytes: u64,
}

impl FlatPoolBudget {
    /// 每片语句数：与 `SegmentedFlatStmt.kt` 的 `DEFAULT_SEGMENT_STATEMENTS` 同值（4096）。
    pub const SEGMENT_STATEMENTS: u32 = 4096;
    /// 片内平均常驻向上取整读数：1 MiB（真语料摊薄 ≈0.94 MB，留余量）。
    pub const SEGMENT_ESTIMATED_BYTES: u64 = 1024 * 1024;
    /// 真机实测开池增量上界：≈114 MiB（vivo V2199A / 512 MiB / 2026-10-29 干净窗口）。
    pub const MEASURED_INCREMENT_BYTES: u64 = 114 * 1024 * 1024;
    /// 保守档片数上限（堆 ≥ 512 MiB、档位不放开时）。
    pub const CONSERVATIVE_MAX_SEGMENTS: u32 = 32;
    /// 放开档片数上限（`MemoryTier.isGenerous` 为真时）。
    pub const GENEROUS_MAX_SEGMENTS: u32 = 64;
    /// 开放分片池的堆下限：低于它一律 [`FlatPoolBudget::DISABLED`]。
    pub const MIN_HEAP_BYTES: u64 = 512 * 1024 * 1024;

    /// 不开放：片数 0、两个字节读数 0。
    pub const DISABLED: FlatPoolBudget = FlatPoolBudget {
        max_segments: 0,
        segment_statements: Self::SEGMENT_STATEMENTS,
        resident_bytes: 0,
        reserve_bytes: 0,
    };

    /// 是否开放分片池（`max_segments > 0`）。
    pub fn enabled(&self) -> bool {
        self.max_segments > 0
    }

    /// 按堆上限与档位判一次预算（纯函数，无进程读数）。
    ///
    /// 锚：core/code/FlatPoolBudget.kt:94-103。`max_memory_bytes` 生产 = `Runtime.maxMemory()`，
    /// 测试可注入；`generous` 必须按同一个堆读数判定。
    pub fn for_heap(max_memory_bytes: u64, generous: bool) -> FlatPoolBudget {
        if max_memory_bytes < Self::MIN_HEAP_BYTES {
            return Self::DISABLED;
        }
        let segments = if generous {
            Self::GENEROUS_MAX_SEGMENTS
        } else {
            Self::CONSERVATIVE_MAX_SEGMENTS
        };
        FlatPoolBudget {
            max_segments: segments,
            segment_statements: Self::SEGMENT_STATEMENTS,
            resident_bytes: u64::from(segments) * Self::SEGMENT_ESTIMATED_BYTES,
            reserve_bytes: Self::MEASURED_INCREMENT_BYTES,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn below_min_heap_is_disabled() {
        let b = FlatPoolBudget::for_heap(FlatPoolBudget::MIN_HEAP_BYTES - 1, false);
        assert!(!b.enabled());
        assert_eq!(b.max_segments, 0);
        assert_eq!(b.resident_bytes, 0);
        assert_eq!(b.reserve_bytes, 0);
        assert_eq!(b.segment_statements, FlatPoolBudget::SEGMENT_STATEMENTS);
    }

    #[test]
    fn conservative_and_generous_tiers() {
        let c = FlatPoolBudget::for_heap(FlatPoolBudget::MIN_HEAP_BYTES, false);
        assert_eq!(c.max_segments, 32);
        assert_eq!(c.resident_bytes, 32 * 1024 * 1024);
        assert_eq!(c.reserve_bytes, 114 * 1024 * 1024);
        assert!(c.enabled());

        let g = FlatPoolBudget::for_heap(2 * 1024 * 1024 * 1024, true);
        assert_eq!(g.max_segments, 64);
        assert_eq!(g.resident_bytes, 64 * 1024 * 1024);
        assert_eq!(g.reserve_bytes, 114 * 1024 * 1024);
    }
}
