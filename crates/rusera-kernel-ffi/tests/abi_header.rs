#![cfg(feature = "c-abi")]
//! C 头与 Rust 导出面的一致性测试（契约 §2.5.2 / §4.3）。
//!
//! 不跑 C 编译器：解析 `include/rusera_kernel.h` 的宏、枚举、函数声明与字节缓冲布局，
//! 逐项对照 Rust 侧的常量与 `#[repr(C)]` 结构。头里写死的数值如果和 Rust 漂移，
//! 这里必须红——下游 C/JNI 调用方以头为准。
#![forbid(unsafe_code)]

use rusera_kernel_ffi::error::STATUS_WRONG_THREAD;
use rusera_kernel_ffi::exports::{RuseraByteBuf, EXPORTED_FUNCTIONS};
use rusera_kernel_wire as w;

const HEADER: &str = include_str!("../include/rusera_kernel.h");

fn has_macro(name: &str, value: &str) -> bool {
    let needle = format!("#define {name} {value}");
    HEADER.lines().any(|l| l.trim() == needle)
}

/// 抽出头里的全部 `rusera_kernel_*` 函数声明名（带 `(` 且以 `;` 结尾的行）。
fn header_function_names() -> Vec<String> {
    let mut names = Vec::new();
    for line in HEADER.lines() {
        let t = line.trim();
        if !t.contains("rusera_kernel_") || !t.contains('(') || !t.ends_with(';') {
            continue;
        }
        if let Some(start) = t.find("rusera_kernel_") {
            let rest = &t[start..];
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            names.push(rest[..end].to_string());
        }
    }
    names
}

#[test]
fn header_macros_match_wire_abi() {
    assert!(has_macro("RUSERA_KERNEL_ABI_MAJOR", "1u"));
    assert!(has_macro("RUSERA_KERNEL_ABI_MINOR", "0u"));
    assert!(has_macro("RUSERA_KERNEL_ABI_VERSION", "0x00010000u"));
    // 头宏 == Rust 常量。
    assert_eq!(RUSERA_MAJOR, w::ABI_MAJOR as u32);
    assert_eq!(RUSERA_MINOR, w::ABI_MINOR as u32);
    assert_eq!(RUSERA_VERSION, w::ABI_VERSION);
    assert_eq!(w::ABI_VERSION, 0x0001_0000);
    assert_eq!(w::ABI_VERSION_STRING, "1.0\0");
    assert_eq!(rusera_kernel_ffi::rusera_kernel_abi_version(), w::ABI_VERSION);
    // 头里的函数声明返回 `const char *`；字符串常量本身的契约在这里钉死（含结尾 NUL）。
    assert_eq!(w::ABI_VERSION_STRING.as_bytes(), b"1.0\0");
}

const RUSERA_MAJOR: u32 = 1;
const RUSERA_MINOR: u32 = 0;
const RUSERA_VERSION: u32 = 0x0001_0000;

#[test]
fn header_functions_match_exported_list() {
    let mut declared = header_function_names();
    declared.sort();
    let mut exported: Vec<String> = EXPORTED_FUNCTIONS.iter().map(|s| s.to_string()).collect();
    exported.sort();
    // 头里每个声明都必须有导出；导出清单里每个名字都必须出现在头里。
    assert_eq!(declared, exported, "头与 EXPORTED_FUNCTIONS 漂移");
    // 契约 §4.3 的冻结 9 个名字。
    for name in [
        "rusera_kernel_abi_version",
        "rusera_kernel_abi_version_string",
        "rusera_kernel_open",
        "rusera_kernel_call",
        "rusera_kernel_drain",
        "rusera_kernel_abort",
        "rusera_kernel_buf_free",
        "rusera_kernel_close",
        "rusera_kernel_last_error",
    ] {
        assert!(exported.iter().any(|n| n == name), "缺导出 {name}");
        assert!(declared.iter().any(|n| n == name), "头里缺声明 {name}");
    }
}

#[test]
fn header_status_enum_matches_rust() {
    // 头里的 `RUSERA_STATUS_<X> = <n>` ↔ Rust 常量。
    let expected: &[(&str, i32)] = &[
        ("RUSERA_STATUS_OK", 0),
        ("RUSERA_STATUS_INVALID_ARG", 1),
        ("RUSERA_STATUS_BAD_ABI", 2),
        ("RUSERA_STATUS_INVALID_HANDLE", 3),
        ("RUSERA_STATUS_REENTRANT", 4),
        ("RUSERA_STATUS_NOT_OPEN", 5),
        ("RUSERA_STATUS_LOAD_ERROR", 6),
        ("RUSERA_STATUS_SCRIPT_ERROR", 7),
        ("RUSERA_STATUS_OOM", 8),
        ("RUSERA_STATUS_POISONED", 9),
        ("RUSERA_STATUS_ABORTED", 10),
        ("RUSERA_STATUS_PANIC", 11),
        ("RUSERA_STATUS_WRONG_THREAD", 12),
    ];
    for (name, value) in expected {
        let needle = format!("{name} = {value}");
        assert!(
            HEADER.contains(&needle),
            "头里缺/漂移状态枚举 {name} = {value}"
        );
    }
    assert_eq!(STATUS_WRONG_THREAD, 12);
    assert_eq!(w::STATUS_OK, 0);
    assert_eq!(w::STATUS_INVALID_ARG, 1);
    assert_eq!(w::STATUS_BAD_ABI, 2);
    assert_eq!(w::STATUS_INVALID_HANDLE, 3);
    assert_eq!(w::STATUS_REENTRANT, 4);
    assert_eq!(w::STATUS_NOT_OPEN, 5);
    assert_eq!(w::STATUS_LOAD_ERROR, 6);
    assert_eq!(w::STATUS_SCRIPT_ERROR, 7);
    assert_eq!(w::STATUS_OOM, 8);
    assert_eq!(w::STATUS_POISONED, 9);
    assert_eq!(w::STATUS_ABORTED, 10);
    assert_eq!(w::STATUS_PANIC, 11);
}

#[test]
fn byte_buf_layout_matches_header() {
    assert_eq!(
        HEADER.trim().matches("typedef struct RuseraByteBuf").count(),
        1
    );
    assert!(HEADER.contains("uint8_t *ptr; uint32_t len; uint32_t cap;"));
    // repr(C): u8* (8 字节，对齐 8) + u32 + u32 = 16 字节，偏移 0/8/12。
    assert_eq!(std::mem::size_of::<RuseraByteBuf>(), 16);
    assert_eq!(std::mem::align_of::<RuseraByteBuf>(), 8);
    assert_eq!(std::mem::offset_of!(RuseraByteBuf, ptr), 0);
    assert_eq!(std::mem::offset_of!(RuseraByteBuf, len), 8);
    assert_eq!(std::mem::offset_of!(RuseraByteBuf, cap), 12);
    let empty = RuseraByteBuf::empty();
    assert!(empty.ptr.is_null());
    assert_eq!(empty.len, 0);
    assert_eq!(empty.cap, 0);
}
