//! W25-L2 数组区间折叠/计数纯核心。
//!
//! 规格：Kotlin `core-vm/src/jvmMain/kotlin/com/rusera/port/core/fn/VarMethods.kt`
//! - `rangeFold`（SUMARRAY/MAXARRAY/MINARRAY）：VarMethods.kt:420-463
//! - `charaRangeFold`（SUMCARRAY/MAXCARRAY/MINCARRAY）：VarMethods.kt:466-500
//! - `matchCount`（MATCH/CMATCH）：VarMethods.kt:510-562
//! - `inRangeCount`（INRANGEARRAY/INRANGECARRAY）：VarMethods.kt:688-726
//!
//! 本模块只放共享的 [`ArrayFold`] 模式枚举；数组/角色变量解析、存储读取与实际折叠算法
//! 由 `expr.rs` 的 `eval_int_array_extreme` / `eval_chara_int_fold` 生产路径唯一实现。
//! 不再保留只在 `cfg(test)` 编译的平行切片实现（曾导致单测只验证测试专用副本）。
#![forbid(unsafe_code)]

/// 折叠模式（对应 Kotlin `rangeFold`/`charaRangeFold` 的 initial 与 op，VarMethods.kt:420-427）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ArrayFold {
    /// initial=0，加法（SUMARRAY/SUMCARRAY）。
    Sum,
    /// initial=null，取最大（MAXARRAY/MAXCARRAY）。
    Max,
    /// initial=null，取最小（MINARRAY/MINCARRAY）。
    Min,
}
