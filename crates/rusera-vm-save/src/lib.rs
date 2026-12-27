//! 存档层兼容导出面。
//!
//! - 纯容器/值/文本/MST/R2CV/entity-ref 编解码与内存实体内核位于
//!   [`rusera_vm_save_codec`]，无文件系统或运行时依赖；
//! - store 桥、文件系统/端口适配与槽位事务恢复位于 [`rusera_vm_save_host`]；
//! - 本 crate 只做稳定 re-export，保留既有 `rusera_vm_save::*` 与
//!   `#[doc(hidden)]` 波次模块路径，不新增实现。

#![forbid(unsafe_code)]

pub use rusera_vm_save_codec as codec;
pub use rusera_vm_save_host::*;
