//! `rusera-vm-ir`：内核装载面（K0 / M0）。
//!
//! - erbc v1/v2 只读容器校验与段读取（`container`，判据同 Kotlin `ErbcFormat.kt`
//!   与 erbcc-rs 解码器）；
//! - `ProgramStrings`：段 0 UTF-8 串池 → UTF-16 扁平 arena；
//! - `StmtIdx`：`program.stmt.idx` 侧车（ERSTMT01 v1/v2，偏移/recordBytes/CRC32）；
//! - `BootMeta`：`program.meta` text v3 严格表解码（未知段拒绝）；
//! - `ProgramImage`：四件套只读句柄（函数表/指令流/常量/行号/按块解语句）；
//! - `Block` + `FlatStmt` + `FlatStmtSource`：块内扁平 SoA，`FlatStmt` 为 `Copy`
//!   小记录，pc 恒为全局 32 位语句下标；
//! - `BlockWindow`：按 `max_blocks` 的 LRU 块窗 + `WindowBudget` 预算门（逐出/重建）。
//!
//! M0 边界（写进交付报告的欠账）：`Block.ops` 的 OpCode 槽位表（k3-tables 导出）
//! 与 `Block.nodes` 表达式 arena 物化留待后续接线；语句池解码按块进行，整程序
//! 语义校验（`validate_stmt_refs`）在 M1 对接 `exec` 时补。

// 全局 deny(unsafe_code)，仅两处经审计的段 5/段 6 定长整块拷贝显式 `allow`：
// `program::code_units_copy` 与 `program::lines_units_copy`（长度/对齐/位模式前提写在各自
// SAFETY 注释）。原先 image.rs 的两处放行（mmap 与未对齐 Inst 借用）已随对齐私有快照与
// 安全 Pod 零拷贝视图移除（`code_units_copy` 仅保留作非小端/未对齐回退）。
#![deny(unsafe_code)]

pub mod block;
pub mod boot_failure;
pub mod builder;
pub mod compile_error;
pub mod container;
pub mod error;
pub mod flat_pool_budget;
mod fxhash;
mod image;
pub mod mapped_pool;
pub mod java_unicode_upper;
pub mod meta;
mod pipeline;
pub mod program;
pub mod tags;
// [W28-L3] code 包补齐：LSC 符号目录（code/SymbolCatalog.kt 纯构建器）。
pub mod symbol_catalog;
// [W28-R2-L3 r12] 事件四桶执行序派生视图（code/EventRegistry.kt）。
pub mod event_registry;
// [W28-L3] legacy 二进制补丁叠加（code/ProgramOverlay.kt 机械面：基线对齐 + 池拼接）。
pub mod program_overlay;
pub mod stmtidx;
// 补丁基线值对象（code/ProgramBase.kt）与槽操作数编码（code/Instruction.kt SlotAddr）。
pub mod program_base;
pub mod slot_addr;
// 旧波次路径兼容别名；新代码只用领域模块名。
pub use program_base as w26_l3_program_base;
pub use slot_addr as w26_l3_slot_addr;
pub mod strings;
mod timing;
mod types;
pub mod window;

pub use block::{
    arg_body_kind, body_kind, jump_kind, Block, ExprRec, FlatStmt, FlatStmtSource, JumpEntry,
    StmtPc, WindowBudget, NO_TARGET,
};
pub use builder::BlockBuilder;
pub use boot_failure::{BootFailure, BootFailureKind, HEAP_SHORTAGE_TEXT};
pub use compile_error::CompileError;
pub use error::{LoadError, Lookup};
pub use mapped_pool::{MappedExprPool, MappedStmtPool};
pub use flat_pool_budget::FlatPoolBudget;
pub use image::{
    FuncId, FuncMeta, LoadOptions, ProgramImage, ProgramStats, StmtSummary, BLOCK_STMTS,
    DEFAULT_MAX_BLOCKS,
};
pub use meta::{
    BootMeta, BootMetaCounts, DimParseConfig, FunctionMeta, GlobalDim, PrivateDim, PrivateDimSpec,
};
pub use stmtidx::StmtIdx;
pub use strings::ProgramStrings;
pub use window::BlockWindow;

/// 展开到 FFI/exec 的 `StmtIdx` 别名：全局 32 位语句下标（pc）。
pub type StmtIndex = u32;
