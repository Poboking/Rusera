//! C ABI 1.0 导出符号（`#[no_mangle] extern "C"`），与 `include/rusera_kernel.h` 声明一一对应。
//!
//! 约定（契约 §2.5.2 / 双跑设计 §7.5–7.7）：
//!
//! - 每个导出入口 `catch_unwind`，panic → `RUSERA_STATUS_PANIC`（11）+ `last_error` `panic: …`。
//! - 入参 null / 越界 → `RUSERA_STATUS_INVALID_ARG`（1），不解引用；无效/已关闭句柄 →
//!   `RUSERA_STATUS_INVALID_HANDLE`（3）；非所有者线程 → `RUSERA_STATUS_WRONG_THREAD`（12）。
//! - 句柄为全局注册表内**单调唯一、永不复用**的整数 token（经 `*mut RuseraKernel` 透传但绝不解引用
//!   指针本身指向的内存）：`close` 从注册表摘除并延迟到所有在途 `Arc<HandleSlot>` 引用释放后析构，
//!   天然免疫 double-close、close 后调用与伪造指针的 UAF/ABA。
//! - `call` 成功后 `out` 是 `ReplyEnvelope`（wire crate 编码），调用方 `buf_free` 释放；
//!   业务错误码同时写回错误信封（`ReplyEnvelope::error(status)`）。
//! - `abort` 是唯一允许跨线程的导出：只从句柄槽的 `abort_target` 克隆独立 `Arc<AtomicBool>` 并置位，
//!   完全不读写 `RuseraKernel` 本体，与 VM 析构并发安全。
//! - `open` 失败时 `*out` 保持 null；`close` 非所有者线程调用直接 no-op（不释放）。

use core::ffi::c_char;
use core::ptr;
use core::slice;
use core::sync::atomic::Ordering;
use std::panic::AssertUnwindSafe;
use std::thread::ThreadId;

use rusera_kernel_wire as w;

use crate::error::*;
use crate::handle::{dispatch, drain_events, envelope_for, RuseraKernel};
use crate::registry::{self, HandleSlot};

/// `out` 缓冲（`RuseraByteBuf`）：`ptr` 由内核分配（Vec），调用方用 [`rusera_kernel_buf_free`] 释放。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RuseraByteBuf {
    pub ptr: *mut u8,
    pub len: u32,
    pub cap: u32,
}

impl RuseraByteBuf {
    /// 空缓冲（`ptr = null, len = cap = 0`）。
    pub const fn empty() -> Self {
        RuseraByteBuf {
            ptr: ptr::null_mut(),
            len: 0,
            cap: 0,
        }
    }
}

/// 导出符号清单（与 `include/rusera_kernel.h` 的声明一一对应；头一致性测试对拍）。
pub const EXPORTED_FUNCTIONS: &[&str] = &[
    "rusera_kernel_abi_version",
    "rusera_kernel_abi_version_string",
    "rusera_kernel_open",
    "rusera_kernel_call",
    "rusera_kernel_drain",
    "rusera_kernel_abort",
    "rusera_kernel_buf_free",
    "rusera_kernel_close",
    "rusera_kernel_last_error",
];

// ---------------------------------------------------------------------------
// 内部辅助
// ---------------------------------------------------------------------------

fn current_thread() -> ThreadId {
    std::thread::current().id()
}

/// 查表并校验句柄存活与所有者线程（重入闸 `in_call` 由 `call`/`drain`/`last_error` 各自按语义检查）。
fn lookup_owner_slot(k: *mut RuseraKernel) -> Result<std::sync::Arc<HandleSlot>, i32> {
    let slot = registry::lookup(k).ok_or(STATUS_INVALID_HANDLE)?;
    if slot.closed.load(Ordering::Acquire) {
        return Err(STATUS_INVALID_HANDLE);
    }
    if slot.owner != current_thread() {
        return Err(STATUS_WRONG_THREAD);
    }
    Ok(slot)
}

fn panic_text(payload: &(dyn core::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

/// 把已编码的字节流锁进调用方提供的 `RuseraByteBuf`（`Vec` 转裸指针，调用方 `buf_free`）。
unsafe fn store_bytes(out: *mut RuseraByteBuf, mut bytes: Vec<u8>) -> i32 {
    let len = bytes.len();
    let cap = bytes.capacity();
    if len > u32::MAX as usize || cap > u32::MAX as usize {
        return STATUS_INVALID_ARG;
    }
    let p = bytes.as_mut_ptr();
    std::mem::forget(bytes);
    unsafe {
        *out = RuseraByteBuf {
            ptr: p,
            len: len as u32,
            cap: cap as u32,
        };
    }
    STATUS_OK
}

/// 把编码好的信封写进 `RuseraByteBuf`；编码失败把原始 [`w::WireError`] 交还调用方记录。
unsafe fn store_envelope(
    out: *mut RuseraByteBuf,
    env: w::ReplyEnvelope,
) -> Result<i32, w::WireError> {
    let bytes = env.encode()?;
    Ok(unsafe { store_bytes(out, bytes) })
}

/// 写一个错误信封（`status` 进 `ReplyEnvelope.status`，无 reply/events），返回实际交付状态码。
unsafe fn write_error_env(out: *mut RuseraByteBuf, status: i32) -> i32 {
    if out.is_null() {
        return STATUS_INVALID_ARG;
    }
    let env = w::ReplyEnvelope::error(status);
    match unsafe { store_envelope(out, env) } {
        Ok(put) if put != STATUS_OK => put,
        Ok(_) => status,
        Err(e) => e.status_code(),
    }
}

struct InCallGuard<'a>(&'a core::sync::atomic::AtomicBool);

impl Drop for InCallGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

// ---------------------------------------------------------------------------
// 导出：版本
// ---------------------------------------------------------------------------

/// `RUSERA_KERNEL_ABI_VERSION`（`0x0001_0000`）。
#[no_mangle]
pub extern "C" fn rusera_kernel_abi_version() -> u32 {
    std::panic::catch_unwind(AssertUnwindSafe(|| w::ABI_VERSION)).unwrap_or(w::ABI_VERSION)
}

/// 静态版本字符串 `"1.0"`（NUL 结尾，生命周期 = 进程）。
#[no_mangle]
pub extern "C" fn rusera_kernel_abi_version_string() -> *const c_char {
    std::panic::catch_unwind(AssertUnwindSafe(|| {
        w::ABI_VERSION_STRING.as_ptr() as *const c_char
    }))
    .unwrap_or_else(|_| w::ABI_VERSION_STRING.as_ptr() as *const c_char)
}

// ---------------------------------------------------------------------------
// 导出：open / close
// ---------------------------------------------------------------------------

/// 打开一个内核会话句柄。`cfg` 是 wire 编码的 `KernelConfig`；失败返回非 OK 且 `*out = null`。
///
/// # Safety
/// `out` 必须是指向可写 `*mut RuseraKernel` 的有效指针；`cfg` 为 null 时 `cfg_len` 被忽略并报
/// `INVALID_ARG`；非 null 时 `cfg[0..cfg_len]` 必须可读。
#[no_mangle]
pub unsafe extern "C" fn rusera_kernel_open(
    cfg: *const u8,
    cfg_len: u32,
    out: *mut *mut RuseraKernel,
) -> i32 {
    if out.is_null() {
        return STATUS_INVALID_ARG;
    }
    unsafe {
        *out = ptr::null_mut();
    }
    let res = std::panic::catch_unwind(AssertUnwindSafe(|| unsafe {
        if cfg.is_null() {
            return STATUS_INVALID_ARG;
        }
        let bytes = slice::from_raw_parts(cfg, cfg_len as usize);
        let config = match w::KernelConfig::decode(bytes) {
            Ok(c) => c,
            Err(e) => return e.status_code(),
        };
        if let Err(msg) = crate::handle::validate_config(&config) {
            // 尚未注册句柄，没有句柄级 last_error；错误原因由调用方按 INVALID_ARG 诊断。
            let _ = msg;
            return STATUS_INVALID_ARG;
        }
        let h = RuseraKernel::new(&config);
        let token = registry::insert(h);
        if token.is_null() {
            return STATUS_OOM;
        }
        *out = token;
        STATUS_OK
    }));
    match res {
        Ok(s) => s,
        Err(_) => STATUS_PANIC,
    }
}

/// 关闭并释放句柄（从注册表摘除；内存由 `Arc` 延迟到最后一个引用释放）。非所有者线程调用
/// 直接 no-op（不释放）；null / 已关闭 / 伪造 token 同样 no-op（幂等安全）。
///
/// # Safety
/// `k` 只作为整数 token 查表，不解引用指针指向的内存；可传 null。
#[no_mangle]
pub unsafe extern "C" fn rusera_kernel_close(k: *mut RuseraKernel) {
    let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let Some(slot) = registry::lookup(k) else {
            return;
        };
        if slot.owner != current_thread() {
            return;
        }
        if slot.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        // 先摘除注册表再释放本函数的 Arc：此后新发起的 call/drain/last_error/abort 一律查不到 token。
        drop(registry::remove(k));
    }));
}

// ---------------------------------------------------------------------------
// 导出：call / drain
// ---------------------------------------------------------------------------

/// 业务入口：解码一条 wire 请求、分发、写回 wire 回复信封。
///
/// # Safety
/// `k` 必须是 `rusera_kernel_open` 返回的句柄值（仅作 token 查表）；`input` 非 null 时
/// `input[0..in_len]` 必须可读；`out` 必须可写。
#[no_mangle]
pub unsafe extern "C" fn rusera_kernel_call(
    k: *mut RuseraKernel,
    input: *const u8,
    in_len: u32,
    out: *mut RuseraByteBuf,
) -> i32 {
    if out.is_null() {
        return STATUS_INVALID_ARG;
    }
    unsafe {
        *out = RuseraByteBuf::empty();
    }
    let res = std::panic::catch_unwind(AssertUnwindSafe(|| unsafe {
        let slot = match lookup_owner_slot(k) {
            Ok(s) => s,
            Err(code) => return write_error_env(out, code),
        };
        if slot.in_call.swap(true, Ordering::AcqRel) {
            return write_error_env(out, STATUS_REENTRANT);
        }
        let _in_call = InCallGuard(&slot.in_call);
        let r = std::panic::catch_unwind(AssertUnwindSafe(|| {
            slot.with_inner(|h| call_dispatch(h, input, in_len, out))
        }));
        match r {
            Ok(status) => status,
            Err(payload) => {
                let msg = panic_text(&*payload);
                slot.with_inner(|h| {
                    h.poison_after_panic();
                    h.set_error_fmt(format_args!("panic: {}", msg));
                });
                let put = write_error_env(out, STATUS_PANIC);
                if put != STATUS_OK {
                    put
                } else {
                    STATUS_PANIC
                }
            }
        }
    }));
    match res {
        Ok(status) => status,
        Err(payload) => {
            // lookup/锁/内存分配等壳层 panic：out 已清零，仍返回稳定 PANIC 错误信封。
            let msg = panic_text(&*payload);
            let _ = msg;
            let put = unsafe { write_error_env(out, STATUS_PANIC) };
            if put != STATUS_OK {
                put
            } else {
                STATUS_PANIC
            }
        }
    }
}

unsafe fn call_dispatch(
    h: &mut RuseraKernel,
    input: *const u8,
    in_len: u32,
    out: *mut RuseraByteBuf,
) -> i32 {
    if input.is_null() {
        h.set_error_fmt(format_args!("request: null input"));
        return unsafe { write_error_env(out, STATUS_INVALID_ARG) };
    }
    let req = unsafe { slice::from_raw_parts(input, in_len as usize) };
    let cmd = match w::Cmd::decode_request(req) {
        Ok(c) => c,
        Err(e) => {
            let status = e.status_code();
            h.set_error_fmt(format_args!("request: {}", e));
            return unsafe { write_error_env(out, status) };
        }
    };
    let result = dispatch(h, cmd);
    let status = result.status;
    // 精确命中显示缓存时已直接产出编码信封字节：一次连续拷贝交付，零二次编码、零 wire 重组。
    if let Some(bytes) = h.pending_wire_envelope.take() {
        let put = unsafe { store_bytes(out, bytes) };
        return if put != STATUS_OK { put } else { status };
    }
    let env = match envelope_for(result) {
        Ok(env) => env,
        Err(e) => {
            let code = e.status_code();
            h.set_error_fmt(format_args!("response: encode reply failed: {e}"));
            return unsafe { write_error_env(out, code) };
        }
    };
    match unsafe { store_envelope(out, env) } {
        Ok(put) if put != STATUS_OK => {
            h.set_error_fmt(format_args!(
                "response: store envelope failed: status {put}"
            ));
            put
        }
        Ok(_) => status,
        Err(e) => {
            let code = e.status_code();
            h.set_error_fmt(format_args!("response: encode envelope failed: {e}"));
            let put = unsafe { write_error_env(out, code) };
            if put != STATUS_OK {
                put
            } else {
                code
            }
        }
    }
}

/// 拉取尚未被 call 回复带走的事件批；Poisoned → `STATUS_POISONED`。
///
/// # Safety
/// `k` 必须是 `rusera_kernel_open` 返回的句柄值（仅作 token 查表）；`out` 必须可写。
#[no_mangle]
pub unsafe extern "C" fn rusera_kernel_drain(k: *mut RuseraKernel, out: *mut RuseraByteBuf) -> i32 {
    if out.is_null() {
        return STATUS_INVALID_ARG;
    }
    unsafe {
        *out = RuseraByteBuf::empty();
    }
    let mut panicked_slot: Option<std::sync::Arc<HandleSlot>> = None;
    let res = std::panic::catch_unwind(AssertUnwindSafe(|| unsafe {
        let slot = match lookup_owner_slot(k) {
            Ok(s) => s,
            Err(code) => return write_error_env(out, code),
        };
        panicked_slot = Some(slot.clone());
        if slot.in_call.load(Ordering::Acquire) {
            return write_error_env(out, STATUS_REENTRANT);
        }
        slot.with_inner(|h| {
            if h.is_poisoned() {
                return write_error_env(out, STATUS_POISONED);
            }
            let events = match drain_events(h) {
                Ok(events) => events,
                Err(e) => {
                    let code = e.status_code();
                    h.set_error_fmt(format_args!("drain: encode event failed: {e}"));
                    return write_error_env(out, code);
                }
            };
            let env = w::ReplyEnvelope::drain(events);
            match store_envelope(out, env) {
                Ok(put) if put != STATUS_OK => {
                    h.set_error_fmt(format_args!("drain: store envelope failed: status {put}"));
                    put
                }
                Ok(_) => STATUS_OK,
                Err(e) => {
                    let code = e.status_code();
                    h.set_error_fmt(format_args!("drain: encode envelope failed: {e}"));
                    write_error_env(out, code)
                }
            }
        })
    }));
    match res {
        Ok(s) => s,
        Err(payload) => {
            let msg = panic_text(&*payload);
            if let Some(slot) = panicked_slot {
                if slot.owner == current_thread() && !slot.in_call.load(Ordering::Acquire) {
                    slot.with_inner(|h| h.set_error_fmt(format_args!("panic: {}", msg)));
                }
            }
            let put = unsafe { write_error_env(out, STATUS_PANIC) };
            if put != STATUS_OK {
                put
            } else {
                STATUS_PANIC
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 导出：abort（任意线程安全）
// ---------------------------------------------------------------------------

/// 置当前活动 VM 的 abort 原子标志（任意线程可调；`call` 在下个检查点返回
/// `RUSERA_STATUS_ABORTED`）。只克隆 `abort_target` 里的独立 `Arc<AtomicBool>` 并锁外置位，
/// 绝不解引用 `k` 指向的内存、不读写 `RuseraKernel` 字段：null / 已关闭 / 伪造 token 直接 no-op，
/// 与并发 `close` 完全安全。
///
/// # Safety
/// `k` 仅作为整数 token 查表，可传 null 或任意值而不解引用。
#[no_mangle]
pub unsafe extern "C" fn rusera_kernel_abort(k: *mut RuseraKernel) {
    let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let Some(slot) = registry::lookup(k) else {
            return;
        };
        let flag = slot.abort_flag_clone();
        flag.store(true, Ordering::Relaxed);
    }));
}

// ---------------------------------------------------------------------------
// 导出：buf_free / last_error
// ---------------------------------------------------------------------------

/// 释放 `call`/`drain` 写出的 `RuseraByteBuf`（`Vec` 还原并 drop），并把 buf 清零。
///
/// # Safety
/// `buf` 必须由本库的 `call`/`drain` 填充且尚未释放（或 null / 已清零）。
#[no_mangle]
pub unsafe extern "C" fn rusera_kernel_buf_free(buf: *mut RuseraByteBuf) {
    let _ = std::panic::catch_unwind(AssertUnwindSafe(|| unsafe {
        if buf.is_null() {
            return;
        }
        let b = &mut *buf;
        if !b.ptr.is_null() && b.len <= b.cap {
            let v = Vec::from_raw_parts(b.ptr, b.len as usize, b.cap as usize);
            drop(v);
        }
        b.ptr = ptr::null_mut();
        b.len = 0;
        b.cap = 0;
    }));
}

/// UTF-8 诊断文本拷贝进 `out`；`*len = 所需字节数`，最多拷 `min(cap, 所需)` 字节（不写 NUL）。
///
/// # Safety
/// `len` 必须可写；`out` 非 null 且 `cap > 0` 时 `out[0..cap]` 必须可写；`k` 仅作 token 查表。
#[no_mangle]
pub unsafe extern "C" fn rusera_kernel_last_error(
    k: *const RuseraKernel,
    out: *mut c_char,
    cap: u32,
    len: *mut u32,
) -> i32 {
    let res = std::panic::catch_unwind(AssertUnwindSafe(|| unsafe {
        if len.is_null() {
            return STATUS_INVALID_ARG;
        }
        *len = 0;
        let slot = match lookup_owner_slot(k as *mut RuseraKernel) {
            Ok(s) => s,
            Err(code) => return code,
        };
        // `UnsafeCell` 读取期间必须保证同一线程没有在执行的 `&mut RuseraKernel`（重入保护）。
        if slot.in_call.load(Ordering::Acquire) {
            return STATUS_REENTRANT;
        }
        slot.with_inner(|h| {
            let bytes = h.last_error_bytes();
            let needed = bytes.len() as u32;
            if cap > 0 && out.is_null() {
                return STATUS_INVALID_ARG;
            }
            let n = needed.min(cap) as usize;
            if n > 0 {
                ptr::copy_nonoverlapping(bytes.as_ptr(), out as *mut u8, n);
            }
            *len = needed;
            STATUS_OK
        })
    }));
    match res {
        Ok(s) => s,
        Err(_) => STATUS_PANIC,
    }
}

/// 仅供集成测试模拟「同线程重入」置位句柄槽重入闸（普通 Rust 函数、非 `extern "C"` 导出，
/// 不进入 C 符号表；token 句柄本身不可解引用）。
#[doc(hidden)]
#[cfg(feature = "test-hooks")]
pub fn __test_set_in_call(k: *mut RuseraKernel, v: bool) -> bool {
    match crate::registry::lookup(k) {
        Some(slot) => {
            if slot.closed.load(Ordering::Acquire) || slot.owner != current_thread() {
                return false;
            }
            slot.in_call.store(v, Ordering::Release);
            true
        }
        None => false,
    }
}

/// 仅供基准/测试清空显示缓存以测量未命中编码路径（非导出 C 符号）。
#[doc(hidden)]
#[cfg(feature = "test-hooks")]
pub fn __test_clear_display_cache(k: *mut RuseraKernel) {
    if let Some(slot) = crate::registry::lookup(k) {
        if !slot.closed.load(Ordering::Acquire)
            && slot.owner == std::thread::current().id()
            && !slot.in_call.load(Ordering::Acquire)
        {
            slot.with_inner(|h| {
                h.display_cache = None;
                h.pending_wire_envelope = None;
            });
        }
    }
}
