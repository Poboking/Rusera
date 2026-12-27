//! 值原语 re-export：store 与 exec/runtime 共用 `rusera_vm_types` 的冻结定义。
//!
//! `ErbInt` / `ErbReal` / `ErbStr` / `StrId` 的唯一实现在 `rusera-vm-types`
//! （`CONTRACT-RUST-KERNEL.md` §2.2.1）；store 内部只通过本模块引用，避免两套
//! `ErbStr`/`ErbReal` 造成跨 crate 类型不兼容。

pub use rusera_vm_types::{ErbInt, ErbReal, ErbStr, StrId, SymbolMetadata, SymbolService};
