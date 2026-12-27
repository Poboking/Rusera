//! 版本化 ABI 常量（rusera-mod ABI v1）。
//!
//! M5b 只接受 WASM（`wasm32`）mod；ABI 面刻意做成一个极小的
//! 线性内存 + 整数标量协议，宿主侧由 `rusera-mod-wasm` 桥接到
//! 既有 `rusera-vm-*` 世界状态。所有指针都是 guest 线性内存内的
//! 32 位偏移，所有结构走 `wire` 的显式二进制编码，不用任何
//! 平台相关的结构体布局。

/// 当前 ABI 版本。任何 guest/manifest 与它不一致都在装载期拒绝。
pub const ABI_VERSION: u32 = 1;

/// guest 通过 `#[link(wasm_import_module = "rusera")]` 导入的宿主模块名。
pub const HOST_MODULE: &str = "rusera";

/// guest 必须导出的符号名。
pub const EXPORT_ABI_VERSION: &str = "rusera_abi_version";
pub const EXPORT_STATE_SCHEMA: &str = "rusera_state_schema";
pub const EXPORT_ALLOC: &str = "rusera_alloc";
pub const EXPORT_FREE: &str = "rusera_free";
pub const EXPORT_INIT: &str = "rusera_init";
pub const EXPORT_ON_HOOK: &str = "rusera_on_hook";
pub const EXPORT_SNAPSHOT: &str = "rusera_snapshot";
pub const EXPORT_RESTORE: &str = "rusera_restore";

/// 宿主向 guest 提供的能力导入符号名（都在 [`HOST_MODULE`] 模块下）。
pub const IMPORT_LOG: &str = "host_log";
pub const IMPORT_EMIT_COMMANDS: &str = "host_emit_commands";
pub const IMPORT_HANDLE_OPEN: &str = "host_handle_open";
pub const IMPORT_HANDLE_CALL: &str = "host_handle_call";

/// manifest 能力白名单（M5b 全量）。
pub const CAP_LOG: &str = "log";
pub const CAP_CONSOLE_WRITE: &str = "console.write";
pub const CAP_VAR_READ: &str = "var.read";
pub const CAP_VAR_WRITE: &str = "var.write";
pub const CAP_SCHEDULE: &str = "schedule";
pub const CAP_NOTIFY: &str = "notify";
pub const CAP_HANDLE_VAR: &str = "handle.var";

/// 全部合法能力名；manifest 里出现表外能力名即拒载。
pub const ALL_CAPABILITIES: &[&str] = &[
    CAP_LOG,
    CAP_CONSOLE_WRITE,
    CAP_VAR_READ,
    CAP_VAR_WRITE,
    CAP_SCHEDULE,
    CAP_NOTIFY,
    CAP_HANDLE_VAR,
];

/// 宿主 handle 错误码（负值；guest SDK 侧翻转成正的 [`crate::guest::ModGuestError`] 码）。
pub const ERR_DENIED: i32 = -1;
pub const ERR_INVALID_HANDLE: i32 = -2;
pub const ERR_STALE_HANDLE: i32 = -3;
pub const ERR_BAD_ARGS: i32 = -4;
pub const ERR_NOT_FOUND: i32 = -5;
pub const ERR_TOO_MANY_COMMANDS: i32 = -6;

/// handle 类型名（`host_handle_open` 的 kind 参数）。
pub const HANDLE_KIND_VAR: &str = "var";

/// handle 操作码（`host_handle_call` 的 op 参数）。
pub const OP_VAR_GET: u32 = 1;
pub const OP_VAR_SET: u32 = 2;

/// 宿主单次调用读取/输出的大小硬上限，防止恶意 guest 用超大长度骗宿主分配。
pub const MAX_HOST_BUFFER_BYTES: usize = 1 << 20;
/// 句柄 kind 字段的字节上限。
pub const MAX_HANDLE_KIND_BYTES: usize = 64;
/// 句柄 name 字段的字节上限。
pub const MAX_HANDLE_NAME_BYTES: usize = 1024;
/// 单个 hook 名的字节上限。
pub const MAX_HOOK_NAME_BYTES: usize = 255;
/// 命令流里单个字符串字段的字节上限。
pub const MAX_COMMAND_STR_BYTES: usize = 64 * 1024;
/// 命令流里 notify payload 的字节上限。
pub const MAX_COMMAND_PAYLOAD_BYTES: usize = 256 * 1024;
