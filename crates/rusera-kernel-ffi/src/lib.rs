//! rusera-kernel-ffi —— rusera Rust 内核 C ABI 1.0 的导出面（M0 最小集）。
//!
//! 契约：`docs/agent/CONTRACT-RUST-KERNEL.md` §2.5.2（`rusera_kernel.h`）/ §2.5.3（wire）/
//! §4.3（冻结签名）/ §4.6（M0 判据）。实现口径：
//!
//! - **单线程会话**：一个 `RuseraKernel` 句柄只允许在 `open` 所在线程调用；唯一可跨线程的
//!   导出是 [`exports::rusera_kernel_abort`]（只写原子标志）。非所有者线程调用返回
//!   [`error::STATUS_WRONG_THREAD`]（12）。
//! - **无 panic 穿透**：每个导出入口统一 `catch_unwind`，panic 折叠为
//!   [`error::STATUS_PANIC`]（11）+ `last_error` 里的 `panic: ...` 稳定前缀。
//! - **零分配 OOM 诊断**：OOM 路径的 `last_error`（`class=… requested=… committed=… limit=…`）
//!   用栈上缓冲格式化，不经过堆。
//! - 句柄：C ABI 返回的 `*mut RuseraKernel` 是全局注册表中的单调唯一整数 token（不解引用），
//!   由 `registry::HandleSlot` 持有内核实例与共享 `Arc<AtomicBool>` 中止目标；关闭即从注册表
//!   摘除，坏 token / 已关闭 token / 伪造地址一律返回 `RUSERA_STATUS_INVALID_HANDLE`。
//!
//! C 头文档见 `include/rusera_kernel.h`；头一致性测试见 `tests/abi_header.rs`。
#![deny(unsafe_op_in_unsafe_fn)]

//! ## C API 退场（M6）
//!
//! 导出面由 cargo feature `c-abi`（默认开）控制：`--no-default-features` 时本 crate
//! 只保留 Rust 侧句柄/分发（[`handle`]、[`error`]），不导出 `extern "C"` 符号。
//! 生产 Rust 宿主（`crates/rusera-desktop`）直接链 `rusera-vm-runtime`，不依赖本 crate；
//! `include/rusera_kernel.h` 保留为对照桥。三条件（双路等价 / Rust 桌面默认 / Android
//! 薄壳切换）见 `rusera-present::RETIREMENT_GATES`。
//!
//! **当前口径（W6，未退场）**：`c-abi` 仍在 `Cargo.toml` 的 `default` 里，保留供
//! `rusera-desktop/tests/parity.rs` 双路自测、与 `rusera_kernel.h` 的对照桥以及可选的
//! C ABI 嵌入/调试面。**退场动作**（仅在 `RETIREMENT_GATES` 三门全 `true` 后执行）：
//! 把 `c-abi` 移出 `default`（`default = []`），`c-abi` 作为显式可选 feature 保留；
//! 届时默认构建只剩 Rust 侧 `handle`/`error`，C 导出符号为 0。
//! 在门全绿之前不得改 `default`、不得删 [`exports`] 模块与 `include/rusera_kernel.h`。

pub mod backend;
pub mod error;
#[cfg(feature = "c-abi")]
pub mod exports;
pub mod handle;
pub mod host_fs;
#[cfg(feature = "c-abi")]
mod registry;

// Android `KernelBoot` JNI 启动薄层已迁到独立 workspace crate `rusera-kernel-jni`
// （单向依赖本 crate 的公共 C ABI）；本 crate 不再编译/依赖 `jni`，C ABI 导出不变。

#[cfg(feature = "c-abi")]
pub use exports::*;

#[cfg(test)]
mod feature_gate_tests {
    use super::*;

    /// 钉住「`c-abi` 仍在 default」：任何把 `c-abi` 移出 default 的退场改动
    /// 都必须先翻 `rusera-present::RETIREMENT_GATES` 三门，并同步改本测试与退场文档。
    #[test]
    fn default_feature_keeps_c_abi_until_retirement() {
        let manifest = include_str!("../Cargo.toml").replace("\r\n", "\n");
        let default_lines: Vec<&str> = manifest
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("default"))
            .collect();
        assert_eq!(
            default_lines,
            vec!["default = [\"c-abi\"]"],
            "W6: c-abi must stay in default until all retirement gates are green"
        );
        assert!(
            manifest.contains("c-abi = [\"std-fs\"]") && manifest.contains("std-fs = []"),
            "c-abi stays optional; default host pulls the std-fs boundary implementation"
        );
    }

    /// 开 `c-abi`：9 个 C 导出符号清单可见。
    #[cfg(feature = "c-abi")]
    #[test]
    fn c_abi_export_surface_is_present_when_feature_enabled() {
        assert!(cfg!(feature = "c-abi"));
        assert_eq!(EXPORTED_FUNCTIONS.len(), 9);
        assert!(EXPORTED_FUNCTIONS.contains(&"rusera_kernel_call"));
        assert_eq!(rusera_kernel_abi_version(), rusera_kernel_wire::ABI_VERSION);
        assert_eq!(
            unsafe { core::ffi::CStr::from_ptr(rusera_kernel_abi_version_string()) },
            c"1.0"
        );
    }

    /// 关 `c-abi`：`exports` 模块不被编译（`EXPORTED_FUNCTIONS` 引用会编译失败），
    /// Rust 侧 `handle` / `error` 仍在；`--no-default-features` 构建的 cdylib 导出表为
    /// 0 个 `rusera_kernel_*` 符号（PE 导出表读数见 `docs/agent/REPORT-W6-CABI.md`）。
    #[cfg(not(feature = "c-abi"))]
    #[test]
    fn no_c_abi_feature_keeps_only_rust_surface() {
        assert!(!cfg!(feature = "c-abi"));
        assert_eq!(error::STATUS_OK, 0);
        assert_eq!(error::STATUS_WRONG_THREAD, 12);
    }
}
