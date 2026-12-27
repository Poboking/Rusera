//! 「这台机能不能多占内存」的档位：三道自家内存闸共用的唯一判式。
//!
//! 移植自 `core/host/MemoryTier.kt:54-88`。放开档需同时满足 Android API >= 26 与
//! `Runtime.maxMemory() >= 512 MiB`。core 层禁读 Android API / JVM 系统属性，故
//! `sdk_int` 由宿主在进程启动时落成参数注入；读不到一律按保守档（`sdk_int=0`）。
//! Rust headless/桌面无此性质，默认 `is_generous(0, _)` = false，行为与加本模块前一致。

/// 宿主落下的 API 级别性质名（JVM 侧为系统属性键；Rust 侧由宿主注入同值）。锚：MemoryTier.kt:57。
pub const SDK_INT_PROPERTY: &str = "rusera.device.sdkInt";
/// 性质缺失读数：任何真实机型 API > 0，0 表示「不知道」（保守档）。锚：MemoryTier.kt:60。
pub const SDK_INT_UNKNOWN: i32 = 0;
/// 放开档版本线：Android 8.0（位图像素离开本挡 Java 堆的那一版）。锚：MemoryTier.kt:63。
pub const GENEROUS_FROM_SDK_INT: i32 = 26;
/// 放开档堆线（MiB）：低于不放开。锚：MemoryTier.kt:66。
pub const GENEROUS_MIN_MAX_MEM_MIB: i64 = 512;
const MIB: i64 = 1024 * 1024;

/// 两入参纯判式（单测钉两条线边界；`max_memory_bytes` 可被装载预检注入）。
/// 锚：MemoryTier.kt:77-78。
pub fn is_generous(sdk_int: i32, max_memory_bytes: i64) -> bool {
    sdk_int >= GENEROUS_FROM_SDK_INT
        && max_memory_bytes >= GENEROUS_MIN_MAX_MEM_MIB * MIB
}
