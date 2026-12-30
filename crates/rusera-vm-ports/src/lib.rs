//! 端口层（蓝图 §2.4 / §4.2）。
//!
//! 内容：宿主/状态端口（`host_state`）、单线程预算账本（`HeapBudget` / `BudgetClass` /
//! `BlockWindowBudget`）与桥接端口（`sharp_call` / `system_ops`）。预算账本落在 ports
//! （而非另建 rusera-vm-mem）：蓝图 §3.3 把 ports 划给 k0-exec。
//! 未接线的 M0 占位符号（日志口 / `KernelAlloc` / `abi_header_compatible`）已删除，
//! 不再以「现行端口面」误导消费方。
//!
//! 计数策略（rust-mem-budget-design）：单线程内核，计数一律 `Cell` 非原子；
//! 释放递减；软上限只做 try_charge 判定，不参与 native 内存回收。
//! 本 crate 不依赖 `rusera-kernel-wire` / `rusera-vm-ir`（同序与桥接由
//! `tests/wire_alignment.rs`、`tests/ir_window_bridge.rs` 经 dev-dependency 钉住）。
#![forbid(unsafe_code)]

/// RA2-B：跨语言 aux 槽名唯一真相（导出 TSV 给 Kotlin `AuxSlotContractTest` 对账）。
pub mod aux_slots;
pub mod host_state;
pub use host_state::{
    DebugContext, FontMeasurePort, HostQueryPort, LastLoadInfo, TextMeasureRequest,
};
/// 单线程预算账本（HeapBudget/BudgetClass）；与其它公开域模块风格统一，仍保留 re-export。
pub mod budget;
/// 角色显示数据家族（`CharaDataKind`）：host/exec/present 共用的唯一语义枚举（L26-P3-1）。
pub mod chara_kind;
/// 角色显示数据契约条目（`CharaStatEntry` / `CharaPalamEntry`）：exec 端口、session 适配与 host store 共用（L35-P3-5）。
pub mod chara_data;
pub mod save;
/// W28-L2：CALLSHARP 宿主原生方法桥（按名分派 / 实参转换 / by-ref 回写）。
pub mod sharp_call;
/// W28-L2：UPDATECHECK 与 DOTRAIN/CALLTRAIN 宿主系统操作端口。
pub mod system_ops;
/// 变量存储 / 符号查询端口（W28-L3；DT 写回、ISDEFINED、ENUM 家族）。
pub mod variable_store;
/// 块窗 LRU 预算（BlockWindowBudget）。
pub mod window;

pub use budget::{
    string_bytes, string_live_bytes, BudgetClass, BudgetError, BudgetGrant, BudgetOp,
    BudgetSnapshot, BudgetState, HeapBudget, OomReport,
};
pub use chara_kind::CharaDataKind;
pub use chara_data::{CharaPalamEntry, CharaStatEntry};
pub use sharp_call::{SharpCallError, SharpCallPort, SharpValue};
pub use system_ops::{TrainPort, UpdateCheckPort};
pub use variable_store::{EnumAction, EnumKind, UserFuncKind, VariableStorePort};
pub use window::{BlockWindowBudget, WindowAdmitError};
