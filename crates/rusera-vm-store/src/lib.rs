//! `rusera-vm-store` — 变量存储核心（K0 蓝图 §2.2.3 / §3.3 `k2-store`）。
//!
//! 职责边界：只做存储（稠密向量列、稀疏 1D 覆盖层、字符变量二维表、StringTable 池、
//! def 缓存、REF 位置描述符、预算记账接入点），**无求值逻辑**（蓝图 §1 模块表）。
//!
//! 语义来源：`poc/poc-varstore.md` 116 向量 + `recon/core-vars-entity.md` 的 C#/Kotlin 锚。
//! 兄弟 crate 接线点见 `src/types.rs` 顶部注释（`rusera_vm_types` 占位）与
//! `src/budget.rs`（`HeapBudget` → `BudgetSink` 适配器）。

pub mod aux_slot;
pub mod budget;
pub mod error;
pub mod layout;
pub mod layout_generated;
pub mod pool;
pub mod store;
pub mod types;
pub mod var_size;

pub use aux_slot::{AuxSlotError, AuxSlotMap};
pub use budget::{BudgetSink, LedgerBudget};
pub use error::{BudgetClass, OutOfMem, StoreFault};
pub use layout::{
    chara_int1d_default, code_dimension, code_is_const, code_is_global, code_is_savedata,
    code_low_index, csv_const_name, csv_file_name, int1d_default, lookup_keyword, lookup_pseudo,
    make_def, named_system_defs, str1d_default, system_defs, KeywordSpec, NamedVarDef, PseudoKind,
    Storage, VarDef, VarType, CHARA_INT2D_DIMS, FLOAT_DEFAULT_SIZE, INT2D_DIMS, INT3D_DIMS,
    MAX_DATA, SPARSE_LIMIT,
};
pub use pool::StringTable;
pub use store::{
    resolve_local_float_size, RefVal, SKey, StoreTransactionError, VarLoc, VariableStore,
};
pub use types::{ErbInt, ErbReal, ErbStr, StrId, SymbolMetadata, SymbolService};
pub use var_size::VariableSizes;
