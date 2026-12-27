//! K11 第三片：独立 crate `rusera-kernel-jni` 的 Android JNI 启动薄层。
//!
//! 本 crate 只依赖 kernel-ffi 的公共 C ABI（单向依赖，无循环），经 JNI 暴露
//! `KernelBoot` 的七个符号：
//!
//! - `abiVersion(): Int` —— 装载/符号绑定自检（转发 `rusera_kernel_abi_version`）；
//! - `open(cfg: ByteArray): Long` —— wire 编码 `KernelConfig` 打开会话句柄（`0` = 失败）；
//! - `call(handle, request, statusOut): ByteArray` —— 转发 `rusera_kernel_call`，回复信封字节；
//! - `drain(handle, statusOut): ByteArray` —— 转发 `rusera_kernel_drain`，事件批信封字节；
//! - `abort(handle)` —— 转发 `rusera_kernel_abort`（跨线程协作中止，可从非 owner 线程调用）；
//! - `close(handle)` —— 转发 `rusera_kernel_close`（释放句柄）；
//! - `lastError(handle): String?` —— 转发 `rusera_kernel_last_error`（UTF-8 诊断，无错回 null）。
//!
//! `call`/`drain` 的 c-abi 出参 `RuseraByteBuf` 由本层在 JNI 函数内直接经 `set_byte_array_region`
//! 拷入 Java `byte[]`（不经中间 `Vec<u8>` 二次分配与拷贝）并立即 `rusera_kernel_buf_free`；状态码经 `statusOut[0]` 回传。
//! 线程/所有权语义与 c-abi 一致：句柄只在 open 所在线程使用；本层不持锁、不解析信封字节。
//! Kotlin 真源：`app/src/main/kotlin/com/rusera/port/android/kernel/KernelBoot.kt`。
//! 打包兼容：Cargo 库名为 `rusera_kernel_jni`，Android 交叉脚本把 `librusera_kernel_jni.so`
//! 复制为 `librusera_kernel_ffi.so`；JNI 符号名与 `System.loadLibrary("rusera_kernel_ffi")` 不变。

use std::ffi::c_char;

use jni::errors::{Result as JniResult, ThrowRuntimeExAndDefault};
use jni::objects::{JByteArray, JClass, JIntArray};
use jni::sys::{jbyteArray, jint, jlong, jstring};
use jni::EnvUnowned;

use rusera_kernel_ffi::exports::{
    rusera_kernel_abi_version, rusera_kernel_abort, rusera_kernel_buf_free, rusera_kernel_call,
    rusera_kernel_close, rusera_kernel_drain, rusera_kernel_last_error, rusera_kernel_open,
    RuseraByteBuf,
};
use rusera_kernel_ffi::handle::RuseraKernel;

/// JNI 导出符号清单（与 Kotlin `KernelBoot` external fun 逐方法对应）。
pub const JNI_EXPORTS: &[&str] = &[
    "Java_com_rusera_port_android_kernel_KernelBoot_abiVersion",
    "Java_com_rusera_port_android_kernel_KernelBoot_open",
    "Java_com_rusera_port_android_kernel_KernelBoot_call",
    "Java_com_rusera_port_android_kernel_KernelBoot_drain",
    "Java_com_rusera_port_android_kernel_KernelBoot_abort",
    "Java_com_rusera_port_android_kernel_KernelBoot_close",
    "Java_com_rusera_port_android_kernel_KernelBoot_lastError",
];

/// 内核 ABI 版本字（`0x0001_0000`）。
#[no_mangle]
pub extern "system" fn Java_com_rusera_port_android_kernel_KernelBoot_abiVersion<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
) -> jint {
    env.with_env(|_env| -> JniResult<jint> { Ok(rusera_kernel_abi_version() as jint) })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// 打开内核会话：`cfg` 为 wire 编码 `KernelConfig`；成功返回不透明句柄（非 0），失败回 0。
#[no_mangle]
pub extern "system" fn Java_com_rusera_port_android_kernel_KernelBoot_open<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    cfg: JByteArray<'local>,
) -> jlong {
    env.with_env(|env| -> JniResult<jlong> {
        let bytes = env.convert_byte_array(&cfg)?;
        if bytes.is_empty() {
            return Ok(0);
        }
        let mut out: *mut RuseraKernel = std::ptr::null_mut();
        // Safety: `bytes` 在调用期间存活且其指针/长度有效；`out` 是有效可写指针。
        let rc = unsafe { rusera_kernel_open(bytes.as_ptr(), bytes.len() as u32, &mut out) };
        Ok(if rc == 0 { out as usize as jlong } else { 0 })
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// 业务调用：`request` 为 wire 请求字节；`statusOut[0]` 回 c-abi 状态码；返回回复信封字节。
#[no_mangle]
pub extern "system" fn Java_com_rusera_port_android_kernel_KernelBoot_call<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    request: JByteArray<'local>,
    status_out: JIntArray<'local>,
) -> jbyteArray {
    env.with_env(|env| -> JniResult<jbyteArray> {
        let req = env.convert_byte_array(&request)?;
        let mut buf = RuseraByteBuf::empty();
        // Safety: `req` 在调用期间存活；`buf` 为有效可写出参；c-abi 内部校验句柄与重入。
        let rc = unsafe {
            rusera_kernel_call(
                handle as usize as *mut RuseraKernel,
                req.as_ptr(),
                req.len() as u32,
                &mut buf,
            )
        };
        let reply = unsafe { take_byte_buf_into_jbyte_array(env, &mut buf)? };
        #[allow(deprecated)]
        if !status_out.is_null() {
            env.set_int_array_region(&status_out, 0, &[rc])?;
        }
        Ok(reply)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// 拉取事件批：`statusOut[0]` 回状态码；返回 drain 回复信封字节。
#[no_mangle]
pub extern "system" fn Java_com_rusera_port_android_kernel_KernelBoot_drain<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    status_out: JIntArray<'local>,
) -> jbyteArray {
    env.with_env(|env| -> JniResult<jbyteArray> {
        let mut buf = RuseraByteBuf::empty();
        // Safety: `buf` 为有效可写出参；c-abi 内部校验句柄与重入。
        let rc = unsafe { rusera_kernel_drain(handle as usize as *mut RuseraKernel, &mut buf) };
        let reply = unsafe { take_byte_buf_into_jbyte_array(env, &mut buf)? };
        #[allow(deprecated)]
        if !status_out.is_null() {
            env.set_int_array_region(&status_out, 0, &[rc])?;
        }
        Ok(reply)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// 跨线程协作中止：可从任意线程调用，置位当前活动内核的 abort 原子标志，立即打断正在
/// 执行的 `call`/`SessionTick`；已 close / 无效句柄安全 no-op。
#[no_mangle]
pub extern "system" fn Java_com_rusera_port_android_kernel_KernelBoot_abort<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    env.with_env(|_env| -> JniResult<()> {
        unsafe { rusera_kernel_abort(handle as usize as *mut RuseraKernel) };
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// 关闭并释放句柄（非所有者线程 / 坏句柄在 c-abi 内 no-op）。
#[no_mangle]
pub extern "system" fn Java_com_rusera_port_android_kernel_KernelBoot_close<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    env.with_env(|_env| -> JniResult<()> {
        unsafe { rusera_kernel_close(handle as usize as *mut RuseraKernel) };
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// 取最近一次错误诊断（UTF-8）；无错误 / 坏句柄返回 null（Kotlin 侧 `String?`）。
#[no_mangle]
pub extern "system" fn Java_com_rusera_port_android_kernel_KernelBoot_lastError<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jstring {
    env.with_env(|env| -> JniResult<jstring> {
        let mut needed: u32 = 0;
        // 第一次：cap=0 / out=null 仅取所需字节数（c-abi 约定不拷贝）。
        let rc0 = unsafe {
            rusera_kernel_last_error(
                handle as usize as *const RuseraKernel,
                std::ptr::null_mut(),
                0,
                &mut needed,
            )
        };
        if rc0 != 0 || needed == 0 {
            return Ok(std::ptr::null_mut());
        }
        let mut storage = vec![0u8; needed as usize];
        let mut len: u32 = 0;
        let rc = unsafe {
            rusera_kernel_last_error(
                handle as usize as *const RuseraKernel,
                storage.as_mut_ptr() as *mut c_char,
                needed,
                &mut len,
            )
        };
        if rc != 0 || len == 0 {
            return Ok(std::ptr::null_mut());
        }
        let copied = (len as usize).min(storage.len());
        let text = String::from_utf8_lossy(&storage[..copied]);
        match env.new_string(text.as_ref()) {
            Ok(s) => Ok(s.into_raw()),
            Err(_) => Ok(std::ptr::null_mut()),
        }
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// 把 c-abi 写出的 `RuseraByteBuf` 直接经 JNI `set_byte_array_region` 拷进新建 Java `byte[]`
/// 并立即释放原生缓冲。相比旧「`buf.to_vec()` → `new_byte_array_from_u8`」链路，每次回复
/// 省掉一次完整缓冲区的原生 `Vec` 分配与 memcpy（只保留直达 Java 数组的一次拷贝）。
///
/// # Safety
/// `buf` 必须由 `rusera_kernel_call`/`rusera_kernel_drain` 填充且尚未 `rusera_kernel_buf_free`。
unsafe fn take_byte_buf_into_jbyte_array<'local>(
    env: &mut jni::Env<'local>,
    buf: &mut RuseraByteBuf,
) -> JniResult<jbyteArray> {
    if buf.ptr.is_null() || buf.len > buf.cap || buf.len == 0 {
        let arr = env.new_byte_array(0)?;
        unsafe { rusera_kernel_buf_free(buf) };
        return Ok(arr.into_raw());
    }
    let arr_res = env.new_byte_array(buf.len as usize);
    let arr = match arr_res {
        Ok(a) => a,
        Err(e) => {
            unsafe { rusera_kernel_buf_free(buf) };
            return Err(e);
        }
    };
    let signed: &[i8] =
        unsafe { std::slice::from_raw_parts(buf.ptr as *const i8, buf.len as usize) };
    #[allow(deprecated)]
    let put_res = env.set_byte_array_region(&arr, 0, signed);
    unsafe { rusera_kernel_buf_free(buf) };
    put_res?;
    Ok(arr.into_raw())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abi_version_forwarded_nonzero() {
        assert_eq!(rusera_kernel_abi_version(), rusera_kernel_wire::ABI_VERSION);
    }

    #[test]
    fn export_names_match_kotlin_class() {
        assert_eq!(JNI_EXPORTS.len(), 7);
        let expected = [
            "Java_com_rusera_port_android_kernel_KernelBoot_abiVersion",
            "Java_com_rusera_port_android_kernel_KernelBoot_open",
            "Java_com_rusera_port_android_kernel_KernelBoot_call",
            "Java_com_rusera_port_android_kernel_KernelBoot_drain",
            "Java_com_rusera_port_android_kernel_KernelBoot_abort",
            "Java_com_rusera_port_android_kernel_KernelBoot_close",
            "Java_com_rusera_port_android_kernel_KernelBoot_lastError",
        ];
        assert_eq!(JNI_EXPORTS, &expected);
    }
}
