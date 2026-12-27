//! rusera-kernel-jni —— Android `KernelBoot` 的独立 JNI 启动薄层。
//!
//! 依赖方向单向：本 crate 只调用 `rusera-kernel-ffi` 的公共 C ABI 导出
//! （`rusera_kernel_*` 与 `RuseraByteBuf`），kernel-ffi 不再依赖 `jni`。
//! 7 个 `Java_com_rusera_port_android_kernel_KernelBoot_*` 符号与 Kotlin
//! `app/.../kernel/KernelBoot.kt` 逐方法对应；C ABI 函数名、wire 字节和
//! Android 包内库文件名 `librusera_kernel_ffi.so` 保持兼容。

#![deny(unsafe_op_in_unsafe_fn)]

pub mod android_jni;

pub use android_jni::JNI_EXPORTS;
