//! rusera-present —— 呈现抽象（M6，K9 lane）。
//!
//! 目标：把**内核状态**与 **canvas/wgpu 呈现**隔开。
//!
//! 分层（CONTRACT-RUST-KERNEL §2.5.1 / §2.6.2）：
//!
//! ```text
//!  rusera-vm-runtime / rusera-vm-exec          （内核：KernelExec，单线程）
//!        │  泵所有者线程把内核状态投影成快照
//!        ▼
//!  rusera-present::DisplaySnapshot            （纯数据：console.lines / wait_state / generation）
//!        │  ConsoleFrameComposer（本 crate）
//!        ▼
//!  rusera-present::ComposedFrame              （FrameIR v5 字节 + 行级脏矩形）
//!        │  Presenter trait（本 crate）；实现 = rusera-desktop 的 WgpuPresenter
//!        ▼
//!  crates/canvas（wgpu）+ winit              （现有渲染管线，ABI 未改）
//! ```
//!
//! 本 crate 只依赖 `frame-ir`（纯数据格式），**不依赖**任何 `rusera-vm-*`、
//! `wgpu`、`winit`、`rusera-kernel-ffi`。呈现抽象面 = [`DisplaySource`]（内核侧
//! 出口）与 [`Presenter`]（后端入口），两种 trait 在数据类型上只交于
//! [`DisplaySnapshot`] / [`ComposedFrame`]。
//!
//! ## C API 退场（静态/代码层，详见 crate `rusera-desktop` 顶层文档）
//!
//! `rusera_kernel.h` / `rusera-kernel-ffi` 收敛为「对照桥 + 可选 `c-abi` feature
//! 的嵌入/调试面」；生产桌面路径（本 crate + `rusera-desktop`）默认**不经过**
//! C ABI / wire 编解码。退役三条件（双路等价、Rust 桌面默认、Android 薄壳切换）
//! 的逐条状态见本 crate 的 [`RETIREMENT_GATES`]（`rusera-desktop/src/lib.rs` 文档同步说明）。
//! 注意：当前 `RETIREMENT_GATES` **不是**「可退场」清单——只有第一门是 `true`，
//! 且它只是旧链 fixture 级读数（见该常量文档），后两门都是 `false`；三门的现值
//! 只描述现状，**不构成**删除生产 C ABI / 翻 `c-abi` 默认值的许可。

#![forbid(unsafe_code)]

pub mod buttons;
pub mod chara_panel;
pub mod compose;
pub mod metrics;
pub mod model;
pub mod presenter;

pub use buttons::{button_hit_areas, button_rects, hit_test_button, ButtonHitArea, ButtonRect};
pub use chara_panel::{
    palam_bar_text, render_chara_panel, CharaBar, CharaPanelData, CharaPanelFamily, CharaPanelRow,
};
pub use compose::{
    fnv1a64, is_halfwidth, resolve_line_spans, unit_prefix_widths, ComposedFrame, Composer,
    ComposerConfig, ConsoleFrameComposer, DirtyKind, DirtyLine, DirtyRegion, GfxBlobSource,
    LineLayout, ResolvedSpan,
};
pub use metrics::{estimate_metrics, EstimateGlyphMetrics, GlyphMetrics, SharedGlyphMetrics};
pub use model::{
    color, gfx_format, style_kind, style_mask, BlobId, ButtonValue, ConsoleButton, ConsoleImage,
    ConsoleView, Cursor, DisplaySnapshot, DisplaySource, DisplayState, GfxBufferRef,
    GfxComponentKind, InputForm, InputKind, InputRequest, ScrollState, StyleRun, TextLine,
    WaitState,
};
pub use presenter::{
    CapturedImage, GenerationTracker, PresentError, PresentEvent, PresentOutcome, PresentStats,
    Presenter,
};

/// 退役三条件的静态闸位（编译期常量，供宿主与控制面读取）。
///
/// | 门 | 含义 | 当前值（W6 复核时，未翻） |
/// |----|------|--------------------------|
/// | `dual-path-equivalent` | C ABI 对照桥在 m0 / m0-big 夹具上对 Kotlin golden 逐字节一致 | `true` —— **仅 fixture 级 / C ABI 对照口径（半真）**：只覆盖 `rusera-desktop/tests/parity.rs` 的 m0 夹具（`fixtures/kernel-m0` + `fixtures/kernel-golden`），不覆盖生产桌面入口（Kotlin KMP/JNA）、Android 旧 JNI 薄壳与其它语料；**不能**读作「C ABI 已在生产面全等价」 |
/// | `rust-desktop-default` | 生产桌面默认改走 Rust 直连（Kotlin KMP/JNA 壳不再是默认入口） | `false` —— 生产入口仍是 Kotlin KMP `:desktop:run`（JNA → `rusera_host_ffi.dll`）；Rust 宿主是独立的 `rusera-desktop-native` 可执行体，尚未接替默认启动链 |
/// | `android-thin-shell-switched` | Android 薄壳切到 Rust 内核（旧 JNI 桥 → `rusera-kernel-ffi`） | `false` —— 旧预置 JNI 薄壳（app 侧 external 声明、配套 cdylib 与 Gradle 预置开关）已于 K11 第一片拆除；新 Rust 主链尚未接入默认 APK，门未达成 |
///
/// 三条件全 `true` 之前，**不得**删生产 C ABI（`rusera_kernel.h` / `exports.rs`）
/// 与 JNA / Kotlin 壳；`c-abi` feature 默认保持开启。读本表时把「门名」与
/// 「门已达成的覆盖范围」分开看：第一门的 `true` 只证明夹具对照，不等于退场就绪。
pub const RETIREMENT_GATES: [(&str, bool); 3] = [
    ("dual-path-equivalent", true),
    ("rust-desktop-default", false),
    ("android-thin-shell-switched", false),
];

/// 三条件是否已全部达成（达成才允许进入「删生产 C ABI」步骤）。
pub fn retirement_ready() -> bool {
    retirement_ready_for(RETIREMENT_GATES)
}

/// 行为判定本体：三门全 `true` 才就绪（`retirement_ready` 与单测共用这一份逻辑）。
fn retirement_ready_for(gates: [(&str, bool); 3]) -> bool {
    gates.iter().all(|(_, ok)| *ok)
}

/// `dual-path-equivalent` 门当前 `true` 的覆盖范围（内部记账，供单测钉住口径）。
///
/// 前缀 `fixture-only` 是机器可读标记：只有旧链夹具对照，不是生产全路径等价。
/// 仅测试模块钉口径用，故 `#[cfg(test)]` 收敛（非 test 构建不产出 dead_code 警告）。
#[cfg(test)]
const DUAL_PATH_EQUIVALENT_SCOPE: &str =
    "fixture-only / c-abi-vs-golden: rusera-desktop/tests/parity.rs (C ABI bridge vs Kotlin golden, m0 + m0-big fixtures)";

#[cfg(test)]
mod retirement_gate_tests {
    use super::*;

    /// 退役闸行为：任一门为 false 都不得就绪；三门全 true 才就绪。
    /// 不再把常量数组与自身字面量比较（那种断言测的是常量本身，不是行为）。
    #[test]
    fn gates_pin_current_non_retirement_state() {
        assert!(!retirement_ready());
        assert!(!retirement_ready_for([
            ("dual-path-equivalent", false),
            ("rust-desktop-default", false),
            ("android-thin-shell-switched", false),
        ]));
        assert!(!retirement_ready_for([
            ("dual-path-equivalent", true),
            ("rust-desktop-default", true),
            ("android-thin-shell-switched", false),
        ]));
        assert!(retirement_ready_for([
            ("dual-path-equivalent", true),
            ("rust-desktop-default", true),
            ("android-thin-shell-switched", true),
        ]));
    }

    /// 第一门的 `true` 是半真：范围字符串必须标明 fixture-only 与 C ABI 对照口径，
    /// 防止后续把 `dual-path-equivalent=true` 误读为生产双路等价。
    #[test]
    fn dual_path_true_is_fixture_scoped_cabi_bridge_only() {
        assert!(DUAL_PATH_EQUIVALENT_SCOPE.starts_with("fixture-only"));
        assert!(DUAL_PATH_EQUIVALENT_SCOPE.contains("C ABI"));
        assert!(DUAL_PATH_EQUIVALENT_SCOPE.contains("parity.rs"));
        assert!(!DUAL_PATH_EQUIVALENT_SCOPE.contains("production"));
    }

    /// 门名稳定且唯一（宿主/控制面按名读表，改名会破坏外部读法）。
    #[test]
    fn gate_names_are_stable_and_unique() {
        let names: Vec<&str> = RETIREMENT_GATES.iter().map(|(n, _)| *n).collect();
        assert_eq!(
            names,
            vec![
                "dual-path-equivalent",
                "rust-desktop-default",
                "android-thin-shell-switched",
            ]
        );
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len());
    }
}
