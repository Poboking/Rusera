// unsafe 面刻意收窄在：wasm32 宿主导入 FFI（host.rs）与 `rusera_mod!` 生成的导出胶水
//（guest.rs / 本文件宏正文：ABI 指针打包、线性内存读写）。其余代码全部安全 Rust。
#![deny(unsafe_op_in_unsafe_fn)]
//! # rusera-mod-sdk —— M5b WASM-only mod 的第一方 guest SDK（Rust）
//!
//! 设计要点：
//! - **无 WIT**：WIT/组件模型绑定的是 wasmtime 的 component 世界，M5b 宿主默认
//!   引擎是纯 Rust 解释器 `wasmi`（core wasm）。这里用一份**版本化、显式编码的
//!   wire 协议**（[`abi`] + [`wire`] + [`commands`]），ABI 版本号 `ABI_VERSION = 1`
//!   同时写进 manifest 与 guest 导出 `rusera_abi_version`，装载期双向核对。
//! - **能力白名单**在 manifest 里声明，宿主逐命令 / 逐句柄校验；guest 侧无法自授权。
//! - **事务命令流**：hook 里所有副作用攒进 [`CommandBuffer`]，一次 `flush` 提交；
//!   宿主整批校验，只有 hook 正常返回才落到世界，trap/拒绝/错误整批丢弃。
//! - **编译期第一方面**：高频第一方扩展直接 `impl ModGuest for T`，用
//!   [`rusera_mod!`] 生成 wasm 导出；无 Kotlin 反射、无类加载、无 Java 序列化。
//! - **语义快照**：guest 只导出内部状态字节，schema 由宿主信封携带并在热替换时
//!   走宿主侧迁移链（见 `rusera-mod-wasm` 的 `SnapshotMigrator`）。
//!
//! 原生目标编译时宿主 API 走 [`host::NativeHost`] 线程局部桥，只服务 SDK 单测 /
//! Mock host；真实宿主是 `rusera-mod-wasm`，wasm32 目标直接导入 `rusera` 模块。

pub mod abi;
pub mod commands;
pub mod guest;
pub mod host;
pub mod wire;

pub use commands::{decode_commands, encode_commands, Command};
pub use guest::{CommandBuffer, ModGuest, ModGuestError};
pub use host::{handle_call, handle_open_var, Handle, HostError};

/// 为 guest 类型生成全部 wasm ABI 导出符号。
///
/// 用法：
/// ```ignore
/// use rusera_mod_sdk::prelude::*;
/// struct MyMod { /* ... */ }
/// impl ModGuest for MyMod { /* ... */ }
/// rusera_mod!(MyMod);
/// ```
///
/// 生成符号：`rusera_abi_version` / `rusera_state_schema` / `rusera_alloc` /
/// `rusera_free` / `rusera_init` / `rusera_on_hook` / `rusera_snapshot` / `rusera_restore`，
/// 以及内存导出 `memory`（Rust wasm 目标默认自带）。
///
/// 约定：同一 guest crate 只调用一次（状态静态单元是模块私有名字）。
#[macro_export]
macro_rules! rusera_mod {
    ($ty:ty) => {
        #[doc(hidden)]
        mod __rusera_guest_exports {
            // `$ty` 在宏展开的子模块里按词法作用域解析：把调用点的类型名引进作用域。
            #[allow(unused_imports)]
            use super::*;

            struct __RuseraStateCell {
                value: ::core::cell::UnsafeCell<::core::option::Option<$ty>>,
                busy: ::core::sync::atomic::AtomicBool,
            }

            // SAFETY: every state access goes through `enter`, whose atomic `busy`
            // guard admits exactly one mutable borrow at a time (including across
            // unwind, because `Guard::drop` clears it). On wasm32 there is one guest
            // thread and no safe capability to move the state to another thread.
            // Native Mock builds require `Send`, so exclusive access is sufficient
            // for `Sync`.
            #[cfg(target_arch = "wasm32")]
            unsafe impl ::core::marker::Sync for __RuseraStateCell {}
            #[cfg(not(target_arch = "wasm32"))]
            unsafe impl ::core::marker::Sync for __RuseraStateCell where $ty: Send {}

            impl __RuseraStateCell {
                const fn new() -> Self {
                    Self {
                        value: ::core::cell::UnsafeCell::new(::core::option::Option::None),
                        busy: ::core::sync::atomic::AtomicBool::new(false),
                    }
                }

                #[inline]
                fn enter<R>(&self, f: impl ::core::ops::FnOnce(&mut ::core::option::Option<$ty>) -> R) -> R {
                    struct __Guard<'a>(&'a ::core::sync::atomic::AtomicBool);
                    impl ::core::ops::Drop for __Guard<'_> {
                        fn drop(&mut self) {
                            self.0.store(false, ::core::sync::atomic::Ordering::Release);
                        }
                    }
                    // wasm guest 用 panic=abort：一次 trap 不会运行 Guard::drop，可能把
                    // busy 留在 true。宿主串行调用导出且不允许回调 guest，所以每次
                    // 新导出入口都可安全清除上一次已终止调用的残留租约。
                    #[cfg(target_arch = "wasm32")]
                    self.busy.store(false, ::core::sync::atomic::Ordering::Release);
                    if self.busy.swap(true, ::core::sync::atomic::Ordering::AcqRel) {
                        panic!("rusera_mod: reentrant guest state access");
                    }
                    let _guard = __Guard(&self.busy);
                    // SAFETY: `busy` was acquired above and is released only after `f`
                    // returns or unwinds; no other reference to `value` can coexist.
                    unsafe { f(&mut *self.value.get()) }
                }
            }

            static __RUSERA_STATE: __RuseraStateCell = __RuseraStateCell::new();

            #[inline]
            fn __catch<R>(
                fallback: R,
                f: impl ::core::ops::FnOnce() -> R,
            ) -> R {
                match ::std::panic::catch_unwind(::std::panic::AssertUnwindSafe(f)) {
                    ::core::result::Result::Ok(value) => value,
                    ::core::result::Result::Err(_) => fallback,
                }
            }

            #[no_mangle]
            pub extern "C" fn rusera_abi_version() -> u32 {
                __catch(0, || $crate::abi::ABI_VERSION)
            }

            #[no_mangle]
            pub extern "C" fn rusera_state_schema() -> u32 {
                __catch(0, || <$ty as $crate::guest::ModGuest>::STATE_SCHEMA as u32)
            }

            #[no_mangle]
            pub extern "C" fn rusera_alloc(len: u32) -> u32 {
                __catch(0, || {
                    let v = ::std::vec![0u8; len as usize];
                    let b = ::std::vec::Vec::into_boxed_slice(v);
                    ::std::boxed::Box::into_raw(b) as *mut u8 as u32
                })
            }

            #[no_mangle]
            pub extern "C" fn rusera_free(ptr: u32, len: u32) {
                __catch((), || {
                    if ptr == 0 || len == 0 {
                        return;
                    }
                    let raw = ::core::ptr::slice_from_raw_parts_mut(ptr as *mut u8, len as usize);
                    // SAFETY: the host only frees pointers returned by `rusera_alloc`
                    // (or `pack_ok`) with the matching length; null/empty is ignored.
                    unsafe {
                        drop(::std::boxed::Box::from_raw(raw));
                    }
                })
            }

            #[no_mangle]
            pub extern "C" fn rusera_init() -> i32 {
                let fallback = -$crate::guest::ModGuestError::internal().code();
                __catch(fallback, || {
                    __RUSERA_STATE.enter(|slot| {
                        *slot = ::core::option::Option::Some(
                            <$ty as $crate::guest::ModGuest>::new(),
                        );
                        let state = slot.as_mut().expect("state was just initialized");
                        let mut cb = $crate::guest::CommandBuffer::new();
                        match <$ty as $crate::guest::ModGuest>::init(state, &mut cb) {
                            ::core::result::Result::Ok(()) => match cb.flush() {
                                ::core::result::Result::Ok(()) => 0,
                                ::core::result::Result::Err(e) => -e.code(),
                            },
                            ::core::result::Result::Err(e) => -e.code(),
                        }
                    })
                })
            }

            #[no_mangle]
            pub extern "C" fn rusera_on_hook(ptr: u32, len: u32) -> i64 {
                let fallback = $crate::guest::pack_error(
                    $crate::guest::ModGuestError::internal().code(),
                );
                __catch(fallback, || {
                    let input: &[u8] = if len == 0 {
                        &[]
                    } else {
                        // SAFETY: host validates ptr/len against guest linear memory
                        // before invoking this export; `ptr` is its allocation.
                        unsafe { ::core::slice::from_raw_parts(ptr as *const u8, len as usize) }
                    };
                    let (hook, payload) = match $crate::guest::decode_hook_input(input) {
                        ::core::result::Result::Ok(x) => x,
                        ::core::result::Result::Err(_) => {
                            return $crate::guest::pack_error(
                                $crate::guest::ModGuestError::invalid_hook().code(),
                            )
                        }
                    };
                    __RUSERA_STATE.enter(|slot| {
                        let st = slot
                            .as_mut()
                            .expect("rusera_mod: guest state used before init");
                        let mut cb = $crate::guest::CommandBuffer::new();
                        match <$ty as $crate::guest::ModGuest>::on_hook(st, hook, payload, &mut cb) {
                            ::core::result::Result::Ok(out) => match cb.flush() {
                                ::core::result::Result::Ok(()) => $crate::guest::pack_ok(&out),
                                ::core::result::Result::Err(e) => {
                                    $crate::guest::pack_error(e.code())
                                }
                            },
                            ::core::result::Result::Err(e) => {
                                $crate::guest::pack_error(e.code())
                            }
                        }
                    })
                })
            }

            #[no_mangle]
            pub extern "C" fn rusera_snapshot() -> i64 {
                let fallback = $crate::guest::pack_error(
                    $crate::guest::ModGuestError::internal().code(),
                );
                __catch(fallback, || {
                    __RUSERA_STATE.enter(|slot| {
                        let st = slot
                            .as_mut()
                            .expect("rusera_mod: guest state used before init");
                        let out = <$ty as $crate::guest::ModGuest>::snapshot(st);
                        $crate::guest::pack_ok(&out)
                    })
                })
            }

            #[no_mangle]
            pub extern "C" fn rusera_restore(ptr: u32, len: u32) -> i32 {
                let fallback = -$crate::guest::ModGuestError::internal().code();
                __catch(fallback, || {
                    let data: &[u8] = if len == 0 {
                        &[]
                    } else {
                        // SAFETY: host validates ptr/len against guest linear memory
                        // before invoking this export; `ptr` is its allocation.
                        unsafe { ::core::slice::from_raw_parts(ptr as *const u8, len as usize) }
                    };
                    __RUSERA_STATE.enter(|slot| {
                        let st = slot
                            .as_mut()
                            .expect("rusera_mod: guest state used before init");
                        match <$ty as $crate::guest::ModGuest>::restore(st, data) {
                            ::core::result::Result::Ok(()) => 0,
                            ::core::result::Result::Err(e) => -e.code(),
                        }
                    })
                })
            }
        }
    };
}

/// 常用导入集合。
pub mod prelude {
    pub use crate::abi::{
        ABI_VERSION, CAP_CONSOLE_WRITE, CAP_HANDLE_VAR, CAP_LOG, CAP_NOTIFY, CAP_SCHEDULE,
        CAP_VAR_READ, CAP_VAR_WRITE, OP_VAR_GET, OP_VAR_SET,
    };
    pub use crate::guest::{CommandBuffer, ModGuest, ModGuestError};
    pub use crate::host::{handle_open_var, Handle, HostError};
    pub use crate::wire::{Reader, Writer};
    pub use crate::rusera_mod;
}
