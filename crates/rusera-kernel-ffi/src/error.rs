//! 状态码（与 `rusera_kernel.h` 的 `RUSERA_STATUS_*` 一一对应）与错误映射辅助。
//!
//! `rusera-kernel-wire` 的 `STATUS_*` 覆盖 0..11；本 crate 追加
//! [`STATUS_WRONG_THREAD`] = 12（单线程会话约束：非所有者线程调用）。

pub use rusera_kernel_wire::{
    RUSERA_STATUS_ABORTED, RUSERA_STATUS_BAD_ABI, RUSERA_STATUS_INVALID_ARG,
    RUSERA_STATUS_INVALID_HANDLE, RUSERA_STATUS_LOAD_ERROR, RUSERA_STATUS_NOT_OPEN, RUSERA_STATUS_OK,
    RUSERA_STATUS_OOM, RUSERA_STATUS_PANIC, RUSERA_STATUS_POISONED, RUSERA_STATUS_REENTRANT,
    RUSERA_STATUS_SCRIPT_ERROR, STATUS_ABORTED, STATUS_BAD_ABI, STATUS_INVALID_ARG,
    STATUS_INVALID_HANDLE, STATUS_LOAD_ERROR, STATUS_NOT_OPEN, STATUS_OK, STATUS_OOM, STATUS_PANIC,
    STATUS_POISONED, STATUS_REENTRANT, STATUS_SCRIPT_ERROR,
};

/// 非所有者线程调用句柄（`rusera_kernel.h` 扩展项；双跑契约 §7.7 F3）。
pub const STATUS_WRONG_THREAD: i32 = 12;

/// 状态码的稳定小写名（`status_name` + 本 crate 的 `wrong_thread`）。
pub fn status_name_ext(code: i32) -> &'static str {
    if code == STATUS_WRONG_THREAD {
        "wrong_thread"
    } else {
        rusera_kernel_wire::status_name(code)
    }
}
