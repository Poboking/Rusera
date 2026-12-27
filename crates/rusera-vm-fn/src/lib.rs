//! rusera-vm-fn：`core/fn` 运行时服务中**可离线纯逻辑化**的部分（W28-L5 轮2）。
//!
//! 覆盖（Kotlin → Rust）：
//! - [`background_admission`]：`BackgroundAdmission.kt`（SETBGIMAGE 五态准入）。
//! - [`compati_options`]：`CompatiOptions.kt`（SP 角色开关 + 两条错误文案）。
//! - [`time_memory`]：`TimeMethods.kt` 的 `parseVmRssBytes`/`MemoryCounter`/`MemoryUsageReading`。
//! - [`host_path`]：`HostMethods.kt` 的 BOM/合法路径/扩展名白名单/BAR 字符纯助手。
//! - [`debug_text`]：`DebugMiscMethods.kt` 的绝对路径/`getStBar`/等宽近似。
//! - [`html_display`]：`HtmlDisplay.kt` 的 HTML_PRINT 显示行三层数据模型。
//! - [`key_event_input`]：`KeyEventInputState.kt` 离散按键状态机 + 执行期点击意图单槽 +
//!   [`key_event_input::InputMirrorPort`] 镜像端口 trait（真机 InputPort 适配留接线）。
//! - [`host_expr_fn`]：`HostExpressionFunctions.kt` 宿主表达式函数注册表纯核（校验/冲突/代数/
//!   撤销身份/用户函数对账；求值闭包与 RuntimeAux 槽留 exec/host 接线）。
//! - [`native_ui_method`]：`NativeUiMethod.kt` 的桥结果→出参/让出/诊断纯决策（bridge/出参槽留接线）。
//! - [`engine_surface`]：`EngineSurface.kt` 编译期函数面门控纯集合判决（CompileBuiltinView 留 erbcc）。
//! - [`html_strict`]：`HtmlStrict.kt` 严格 HTML 解析/量宽/显示行一遍扫描（measure/unescape 注入）。
//! - [`mouse_methods`]：`MouseMethods.kt` 弃用警告模板纯函数（MOUSEX/Y/B 现场在 rusera-vm-host）。
//! - [`plugin_methods`]：`PluginMethods.kt` 的 `NativeParam` 出参槽 + `NativeMethodRegistry` 纯核
//!   （令牌身份；aux 槽/BlockingNativeMethod/SharpLink 裁决留 host/exec 接线）。
//!
//! 纯 core 层：无 Android API、无静态可变全局；通用宽度/布尔解析复用 `rusera-vm-text`、
//! `rusera-vm-config`，不重复造表。
//!
//! # 未在本 crate 落地的 fn 文件（已核对，原因见交付报告「需接线」）
//! - **注册胶水**（`registerXxxMethods(r: BuiltinRegistry)`）：`AudioMethods`/`CharaFileMethods`/
//!   `SaveMethods`/`MouseMethods`/`DebugMiscMethods`/`HostMethods`/`PluginMethods` 等的方法表
//!   注册闭包依赖 `rusera-vm-builtins` 的 `BuiltinRegistry`/`BuiltinContext`/`Value` 与 exec 派发，
//!   且 `builtins/**`、`exec/dispatch.rs` 属本 lane 禁改面；其宿主状态面已在
//!   `rusera-vm-builtins/src/stateful/{audio,input,savefile,debug,time,character,...}.rs` 有近似落点。
//! - **宿主桥/状态机（纯核已落，装配留接线）**：
//!   `NativeUiMethod` 的结果决策在 [`native_ui_method`]（bridge await / `NativeParam` 写回 /
//!   注册闭包留 host/exec）；`HostExpressionFunctions` 的注册校验/代数/对账在 [`host_expr_fn`]
//!   （`BuiltinMethod` 求值闭包 / `RuntimeAux` 槽 / exec 派发留接线）；`KeyEventInputState` 状态机
//!   在 [`key_event_input`]（`rusera-vm-ports::InputPort` 适配与 `rusera-vm-input` 事件归一留接线）；
//!   `EngineSurface` 门控集合判决在 [`engine_surface`]（`CompileBuiltinView`/`FullRegistryView`/
//!   `EngineProfileData` 名单属 erbcc 编译期装配）。
//! - **`HtmlStrict.kt`（约 1495 行解析器）**：见 [`html_strict`]（W28-L5 轮3 落地）。

pub mod background_admission;
pub mod compati_options;
mod config_lookup;
pub mod debug_text;
pub mod dim_pc_config;
pub mod engine_surface;
pub mod float_conversion;
pub mod host_expr_fn;
pub mod host_path;
pub mod html_display;
pub mod html_entities;
pub mod html_strict;
pub mod html_strict_defaults;
pub mod html_substring;
pub mod key_event_input;
pub mod method_signatures;
pub mod mouse_methods;
pub mod native_ui_method;
pub mod plugin_methods;
pub mod time_memory;
mod token_registry;

pub use background_admission::{BackgroundSpriteView, admissible};
pub use compati_options::{
    SP_CHARA_CONFIG_IS_OFF, SP_CHARACTER_FEATURE_DISABLED, sp_chara_enabled,
};
pub use debug_text::{approx_display_width, build_st_bar_text, is_absolute_path};
// PC 基准 #DIM 纯静态折叠一行接线（颜色表投影 + console_width=199 + 可注入 cell width）。
pub use dim_pc_config::{
    pc_dim_parse_config, pc_dim_parse_config_shared, PC_DIM_CONSOLE_WIDTH_CELLS,
};
pub use host_path::{
    DEFAULT_VALID_EXTENSIONS, bar_chars, ensure_txt_extension, ext_of, get_valid_path,
    has_valid_extension, strip_leading_bom, valid_extensions,
};
pub use html_display::{
    HtmlAlign, HtmlPrintButton, HtmlPrintDoc, HtmlPrintRow, HtmlPrintRun, HtmlPrintStyle,
    HtmlRunKind, html_style_bits,
};
pub use time_memory::{MemoryCounter, MemoryUsageReading, parse_vm_rss_bytes};
pub use key_event_input::{InputMirrorPort, KeyEventInputState, VK_LBUTTON, VK_RETURN};
pub use host_expr_fn::{
    HostExprEntry, HostExprRegisterError, HostExprRegistration, HostExprRegistry, HOST_EXPR_FN_SLOT,
};
pub use native_ui_method::{
    plan_native_ui_call, NativeUiCode, NativeUiDispatch, NativeUiOutcome, NativeUiRequest,
    DEFAULT_TIMEOUT_MS,
};
pub use engine_surface::EngineSurfaceGate;
pub use mouse_methods::{
    func_deprecated_warning, mouseskip_warning, FUNC_DEPRECATED_TEMPLATE, MOUSESKIP_WARNING_TEXT,
};
pub use plugin_methods::{NativeMethodRegistry, NativeParam, NativeRegistryError};
pub use html_strict::{
    HtmlStrictError, HtmlStrictParser, ImagePixelSize, DEFAULT_DRAWABLE_WIDTH_PX,
};
// 颜色名表公共导出（轮3 从 builtins 复制的 140 色生成表；builtins 表 pub(super) 不可见且禁改，
// 此后接线统一引用本导出，不再复制第二份）。
pub use html_strict::html_strict_colors::HTML_STRICT_COLOR_NAMES;
// HtmlStrict 自包含默认适配（无宿主时可构造；生产仍应注入真实度量/实体/图元）。
pub use html_strict_defaults::{
    default_html_unescape, default_measure_styled, default_text_width, image_size_from_bytes,
    DEFAULT_FONT_SIZE_PX,
};
// HTML 实体忠实移植（Kotlin HtmlMethods.htmlUnescape：6 命名 + 数字引用 + 错误语义）。
pub use html_entities::{html_unescape_lenient, html_unescape_strict, HtmlUnescapeError};
// HTML_SUBSTRING/STRINGLINES/STRINGLEN 注入式按宽截断纯核（UTF-16 切点 + 度量 trait）。
pub use html_substring::{
    html_string_length, html_string_lines, html_substring, HtmlTextMeasure, StrictHtmlMeasure,
};
// Audio/CharaFile/Save/DebugMisc 注册纯签名表（求值闭包归 builtins/exec 接线）。
pub use method_signatures::{
    find_method, find_method_any, group_methods, MethodGroup, MethodReturn, MethodSignature,
    AUDIO_METHODS, CHARA_FILE_METHODS, DEBUG_MISC_METHODS, SAVE_METHODS,
};
// TOFLOAT 字符串解析纯核（Kotlin FloatConversion.kt，ROOT 文化 + 可注入符号/长度门）。
pub use float_conversion::{
    parse_double, parse_double_current_culture, to_float_of_string, to_float_of_string_lenient,
    NumberCulture,
};
// TOSTR/MONEYSTR 共用的 .NET 整数标准数字格式纯核（Kotlin PureMethods.kt:95-294）。
pub mod dotnet_number_format;
pub use dotnet_number_format::{format_dotnet, NumberFormatError, NumberFormatErrorKind};
