//! `rusera-kernel-wire` —— Rust 内核 C ABI 1.0 的 wire 编解码（M0 冻结面；零业务、零第三方依赖）。
//!
//! 契约：`docs/agent/CONTRACT-RUST-KERNEL.md` §2.5.3（编码规则 / M0 op / KernelConfig）、
//! §4.3（M0 硬签名 / tag 表）、§2.5.2（`rusera_kernel.h` 状态码）、§2.6.1（`KernelStats`）。
//!
//! # 编码规则（全部小端）
//!
//! - 标量：定长小端（`u8`/`u16`/`u32`/`u64`/`i32`/`i64`）。
//! - `Text`：`u32 units_len` + `units_len × 2` 字节 UTF-16LE 代码元。
//!   **不做 UTF-16 合法性校验**：孤立代理、反向代理对等任意 `u16` 序列原样存储、原样往返；
//!   编解码路径上绝不把 unit 流转成 Rust `String`（会丢孤立代理）。
//! - `Bytes`：`u32 len` + 原始字节。
//! - `Seq<T>`：`u32 count` + 重复 T。
//!
//! # 信封
//!
//! 请求（`rusera_kernel_call` 的 `in`）：[`Request`]，见 [`envelope`] 模块文档。
//! 回复（`call` 的 `out` 与 `drain` 的 `out`）：[`ReplyEnvelope`]。
//! `drain` 信封 = [`ReplyEnvelope::drain`]（`status=OK, reply_tag=0, reply_len=0, events_count=n`）。
//!
//! # C ABI 入口与 wire 面（`rusera_kernel.h` ABI 1.0，合同 §2.5.2）
//!
//! | 入口 | wire 面 |
//! |---|---|
//! | `rusera_kernel_open(cfg, cfg_len, &out)` | `cfg` = [`KernelConfig`] 的 wire 编码（[`KernelConfig::encode`] / [`KernelConfig::decode`]） |
//! | `rusera_kernel_call(k, in, in_len, out)` | `in` = [`Request`] / [`Cmd::decode_request`]；`out` = [`ReplyEnvelope`]，成功时 `reply` 为 [`Reply`] 载荷 |
//! | `rusera_kernel_drain(k, out)` | `out` = [`ReplyEnvelope::drain`] |
//! | `rusera_kernel_abort(k)` / `rusera_kernel_close(k)` / `rusera_kernel_buf_free(buf)` | 无 wire 载荷（`void`；置 abort 标志 / 释放句柄 / 释放 `RuseraByteBuf`） |
//! | `rusera_kernel_last_error(k, out, cap, len)` | C 缓冲拷贝的 UTF-8 诊断文本（非 wire）；状态名用 [`status_name`] |
//! | `rusera_kernel_abi_version()` | 返回 [`ABI_VERSION`]（`0x0001_0000`）；字符串用 [`ABI_VERSION_STRING`] |
//!
//! # op / 回复 tag 表（常量在本文件）
//!
//! op 1..=29 的 `(op, 稳定名字, 成功 reply_tag)` 唯一真相是 [`cmd::CMD_TABLE`]；
//! 各命令载荷类型见 [`Cmd`]，回复载荷见 [`Reply`]：
//! - 1..=6：核心轨 LoadArtifact / CallFunction / Step / GetConsole / SetHeapLimit / Stats；
//! - 7..=24：会话轨 SessionLoad/Tick/Input/Console/Abort/Config/Call/
//!   SaveSnapshot/RestoreSnapshot/SaveSlot/LoadSlot/FeedVm/ExportSnapshot/ImportSnapshot/
//!   Display/State/TextBox/InputValue；
//! - 25..=29：设置轨 SettingsSnapshot/Apply/Reset/Save/Discard。
//!
//! 事件批（[`ReplyEnvelope::events`]）：`ev_tag = 1` 会话控制台帧（[`ConsoleDelta`]），
//! `ev_tag = 2` 会话状态事件（[`SessionEventWire`]）；`ev_tag = 0` 预留未知事件忽略。
//!
//! # 典型用法
//!
//! ```
//! use rusera_kernel_wire::{Cmd, Reply, ReplyEnvelope, Request, StepReport, STATUS_OK};
//!
//! // 壳：构造 OP_STEP 请求
//! let cmd = Cmd::Step(Default::default());
//! let in_bytes = cmd.request().unwrap().encode().unwrap();
//!
//! // 内核 ffI：解请求 → 组回复
//! let decoded = Cmd::decode_request(&in_bytes).unwrap();
//! assert_eq!(decoded, cmd);
//! let reply = Reply::Step(StepReport::returned(true, 42, 3, 3));
//! let out_bytes = reply.envelope().unwrap().encode().unwrap();
//!
//! // 壳：解回复
//! let env = ReplyEnvelope::decode(&out_bytes).unwrap();
//! assert_eq!(env.status, STATUS_OK);
//! assert_eq!(Reply::decode(env.reply_tag, &env.reply).unwrap(), reply);
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

/// 分页输出缓冲 [`PageBuf`]。
pub mod buf;
/// 命令载荷（`Cmd`）与 `KernelConfig`。
pub mod cmd;
/// 基本编解码原语（[`WireOut`] / [`Reader`] / `Text`）。
pub mod codec;
/// 交互显示快照 DTO（显示行、按钮、图片、输入等待）。
pub mod display;
/// 请求/回复信封与事件批。
pub mod envelope;
/// 状态码与 [`WireError`]。
pub mod error;
/// 回复载荷（[`Reply`] / [`StepReport`] / [`ConsoleDelta`]）。
pub mod reply;
/// 会话状态事件（信封 `ev_tag = 2` 的 [`SessionEventWire`] DTO）。
pub mod session_event;
/// `KernelStats` 与 `BudgetClass` 序号。
pub mod stats;

pub use buf::PageBuf;
pub use cmd::{
    op_name, CallFunction, Cmd, GetConsole, InputPointerWire, KernelConfig, LoadArtifact,
    SessionConfig, SessionExportSnapshot, SessionImportSnapshot, SessionInput, SessionInputValue,
    SessionLoad, SessionLoadSlot, SessionRestoreSnapshot, SessionSaveSlot, SessionSaveSnapshot,
    SessionTextBox, SessionVmInput, SetHeapLimit, SettingsApply, SettingsDiscardReq, SettingsReset,
    SettingsSaveReq, SettingsSnapshotReq, Step, Text, INPUT_MOUSE_BUTTON_LEFT_BITS,
    INPUT_MOUSE_BUTTON_RIGHT_BITS, INPUT_VALUE_MAPPED_COLOR, INPUT_VALUE_PRIMITIVE,
    KERNEL_CONFIG_FIXED_LEN, KERNEL_CONFIG_GAME_ROOT_NONE, KERNEL_CONFIG_GAME_ROOT_PRESENT,
    KERNEL_CONFIG_LOG_PATH_NONE, KERNEL_CONFIG_LOG_PATH_PRESENT, KERNEL_FLAGS_NONE,
    VM_INPUT_FOCUSED, VM_INPUT_IME_COMMIT, VM_INPUT_KEY, VM_INPUT_MOUSE, VM_INPUT_POINTER_MOVED,
    VM_INPUT_RESIZED, VM_INPUT_TOUCH, VM_INPUT_WHEEL,
};
pub use codec::{get_text, put_blob, put_seq_len, put_text, Reader, WireOut};
pub use display::{
    DisplayButtonWire, DisplayImageWire, DisplayLineWire, DisplayOptionWire, DisplaySegmentWire,
    SessionDisplayReply,
};
pub use envelope::{
    Event, ReplyEnvelope, Request, EVENT_HEADER_LEN, REPLY_HEADER_LEN, REQUEST_HEADER_LEN,
};
pub use error::{
    status_name, WireError, RUSERA_STATUS_ABORTED, RUSERA_STATUS_BAD_ABI, RUSERA_STATUS_INVALID_ARG,
    RUSERA_STATUS_INVALID_HANDLE, RUSERA_STATUS_LOAD_ERROR, RUSERA_STATUS_NOT_OPEN, RUSERA_STATUS_OK,
    RUSERA_STATUS_OOM, RUSERA_STATUS_PANIC, RUSERA_STATUS_POISONED, RUSERA_STATUS_REENTRANT,
    RUSERA_STATUS_SCRIPT_ERROR, STATUS_ABORTED, STATUS_BAD_ABI, STATUS_INVALID_ARG,
    STATUS_INVALID_HANDLE, STATUS_LOAD_ERROR, STATUS_NOT_OPEN, STATUS_OK, STATUS_OOM, STATUS_PANIC,
    STATUS_POISONED, STATUS_REENTRANT, STATUS_SCRIPT_ERROR,
};
pub use reply::{
    reply_tag_for_op, reply_tag_name, ConsoleChunk, ConsoleDelta, LoadReply, PrintKind, Reply,
    SessionStateReply, SettingsBlob, SnapshotBlob, StepReport, ValueKind, YieldKind,
    PRINT_KIND_NEWLINE, PRINT_KIND_TEXT, SESSION_STATE_WIRE_LEN, STEP_REPORT_WIRE_LEN, VALUE_INT,
    VALUE_NONE, YIELD_ABORTED, YIELD_BUDGET_EXHAUSTED, YIELD_RESERVED, YIELD_RETURNED,
};
pub use session_event::{
    FaultWire, HitRegionWire, SessionEventWire, SessionInputWire, VmInputWire, WaitSpecWire,
    EVENT_TAG_CONSOLE, EVENT_TAG_SESSION, FAULT_CODE_ARRAY_INDEX, FAULT_CODE_ASSERT,
    FAULT_CODE_DIV_ZERO, FAULT_CODE_IO, FAULT_CODE_MOD_ZERO, FAULT_CODE_OOM, FAULT_CODE_OTHER,
    FAULT_CODE_SCRIPT_ERROR, FAULT_CODE_STACK_OVERFLOW, FAULT_CODE_STEP_LIMIT,
    FAULT_CODE_TYPE_MISMATCH, FAULT_CODE_UNDEF_FUNC, SEV_ABORTED, SEV_BUDGET_EXHAUSTED,
    SEV_DEFAULT_TITLE, SEV_ENTRY_STARTED, SEV_FAULT, SEV_FAULT_V2, SEV_FINISHED,
    SEV_INPUT_CONSUMED, SEV_INPUT_WAIT, SEV_LOAD_GAME_REQUESTED, SEV_NEW_GAME_SELECTED,
    SEV_SLOT_LOADED, SEV_SLOT_SAVED, SEV_SNAPSHOT_RESTORED, SEV_SNAPSHOT_SAVED, SEV_STATE_CHANGED,
    SIW_CANCEL, SIW_CHOICE, SIW_LINE, SIW_VM, VIE_FOCUSED, VIE_IME_COMMIT, VIE_KEY,
    VIE_MOUSE_INPUT, VIE_POINTER_MOVED, VIE_RESIZED, VIE_TOUCH, VIE_WHEEL,
};
pub use stats::{
    budget_class_name, KernelStats, BUDGET_CLASS_BLOCK_WINDOW, BUDGET_CLASS_CONSOLE,
    BUDGET_CLASS_COUNT, BUDGET_CLASS_MEDIA, BUDGET_CLASS_MODULES, BUDGET_CLASS_NAMES,
    BUDGET_CLASS_PROGRAM_RESIDENT, BUDGET_CLASS_SAVES, BUDGET_CLASS_STRINGS,
    BUDGET_CLASS_VARIABLES, STATS_WIRE_LEN,
};

// ---------------------------------------------------------------------------
// ABI 版本（与 `rusera_kernel.h` 的 RUSERA_KERNEL_ABI_* 宏一致）
// ---------------------------------------------------------------------------

/// ABI major（`RUSERA_KERNEL_ABI_MAJOR`）。
pub const ABI_MAJOR: u16 = 1;
/// ABI minor（`RUSERA_KERNEL_ABI_MINOR`）。
pub const ABI_MINOR: u16 = 0;
/// 版本字：`(major << 16) | minor` == `0x0001_0000`（`RUSERA_KERNEL_ABI_VERSION`）。
pub const ABI_VERSION: u32 = ((ABI_MAJOR as u32) << 16) | (ABI_MINOR as u32);
/// 版本字符串（`rusera_kernel_abi_version_string` 的返回内容）。
pub const ABI_VERSION_STRING: &str = "1.0\0";

// ---------------------------------------------------------------------------
// M0 op tag（`OP_*`）
// ---------------------------------------------------------------------------

/// `OP_LOAD_ARTIFACT`：`{ erbc: Text, meta: Text, stmt_idx: Text }` → `REPLY_LOAD`。
pub const OP_LOAD_ARTIFACT: u32 = 1;
/// `OP_CALL_FUNCTION`：`{ name: Text, max_instructions: u64, now_ms: u64 }` → `REPLY_STEP`。
pub const OP_CALL_FUNCTION: u32 = 2;
/// `OP_STEP`：`{ max_instructions: u64, now_ms: u64 }` → `REPLY_STEP`。
pub const OP_STEP: u32 = 3;
/// `OP_GET_CONSOLE`：`{ since_seq: u64 }` → `REPLY_CONSOLE`。
pub const OP_GET_CONSOLE: u32 = 4;
/// `OP_SET_HEAP_LIMIT`：`{ bytes: u64 }` → `REPLY_EMPTY`。
pub const OP_SET_HEAP_LIMIT: u32 = 5;
/// `OP_STATS`：空载荷 → `REPLY_STATS`。
pub const OP_STATS: u32 = 6;

/// `OP_SESSION_LOAD`：`{ erbc, meta, stmt_idx, entry: Text, max_instructions: u64, flags: u32 }`
/// → `REPLY_SESSION_STATE`。在会话轨（`rusera-vm-session::Session`）上装载镜像并发起标题入口。
pub const OP_SESSION_LOAD: u32 = 7;
/// `OP_SESSION_TICK`：`{ max_instructions: u64, now_ms: u64 }`（载荷复用 [`Step`]）→ `REPLY_SESSION_STATE`。
pub const OP_SESSION_TICK: u32 = 8;
/// `OP_SESSION_INPUT`：`{ kind: u8, text: Text, int_value: i64, now_ms: u64 }` → `REPLY_SESSION_STATE`。
pub const OP_SESSION_INPUT: u32 = 9;
/// `OP_SESSION_CONSOLE`：`{ since_seq: u64 }`（载荷复用 [`GetConsole`]）→ `REPLY_CONSOLE`。
pub const OP_SESSION_CONSOLE: u32 = 10;
/// `OP_SESSION_ABORT`：空载荷 → `REPLY_EMPTY`（置会话内核 abort 标志）。
pub const OP_SESSION_ABORT: u32 = 11;
/// `OP_SESSION_CONFIG`：`{ key: Text, value: Text }` → `REPLY_EMPTY`（合并进会话 GETCONFIG 表）。
pub const OP_SESSION_CONFIG: u32 = 12;
/// `OP_SESSION_CALL`：`{ name: Text, max_instructions: u64, now_ms: u64 }`（载荷复用 [`CallFunction`]）
/// → `REPLY_SESSION_STATE`。在会话轨发起一次顶层调用（仅 Title/Finished 态可调用，否则 Busy）。
pub const OP_SESSION_CALL: u32 = 13;
/// `OP_SESSION_SAVE_SNAPSHOT`：`{ path: Text, slot: i32, unique_code: u64, script_version: u32, description: Text, compress: u8 }`
/// → `REPLY_EMPTY`。经 `Session::handle_command(SaveSnapshot)` 写会话快照文件（内部 encode_snapshot）。
pub const OP_SESSION_SAVE_SNAPSHOT: u32 = 14;
/// `OP_SESSION_RESTORE_SNAPSHOT`：`{ path: Text, slot: i32, unique_code: u64, script_version: u32 }`
/// → `REPLY_EMPTY`。经 `Session::handle_command(RestoreSnapshot)` 从快照文件恢复（内部 decode_snapshot）。
pub const OP_SESSION_RESTORE_SNAPSHOT: u32 = 15;
/// `OP_SESSION_SAVE_SLOT`：`{ root: Text, slot: i32, unique_code: u64, script_version: u32, description: Text, compress: u8 }`
/// → `REPLY_EMPTY`。经 `Session::handle_command(SaveToSlot)` 写 Normal 槽位 `.sav`（`FsSavePort` 根 = `root`）。
pub const OP_SESSION_SAVE_SLOT: u32 = 16;
/// `OP_SESSION_LOAD_SLOT`：`{ root: Text, slot: i32, unique_code: u64, script_version: u32 }`
/// → `REPLY_EMPTY`。经 `Session::handle_command(LoadFromSlot)` 读槽位并 apply 进系统变量仓储。
pub const OP_SESSION_LOAD_SLOT: u32 = 17;
/// `OP_SESSION_FEED_VM`：归一输入事件标签联合（Key/Pointer/Mouse/Wheel/Touch）→ `REPLY_SESSION_STATE`。
/// 经 `Session::feed_vm_event` 直喂等待状态机（仅 WaitInput 态消费，其余态回 idle 报告）。
pub const OP_SESSION_FEED_VM: u32 = 18;
/// `OP_SESSION_EXPORT_SNAPSHOT`：空请求 → `REPLY_SNAPSHOT_BLOB`。经 `Session::export_snapshot`
/// 导出内存快照 blob（纯内存 `MemorySavePort`，无文件 IO）。
pub const OP_SESSION_EXPORT_SNAPSHOT: u32 = 19;
/// `OP_SESSION_IMPORT_SNAPSHOT`：`{ bytes: Blob }` → `REPLY_EMPTY`。经 `Session::import_snapshot`
/// 导入内存快照 blob（`decode_snapshot` + 内存端口恢复）。
pub const OP_SESSION_IMPORT_SNAPSHOT: u32 = 20;
/// `OP_SESSION_DISPLAY`：空请求 → `REPLY_DISPLAY`。返回会话状态 + 等待 + 当前完整显示行快照。
pub const OP_SESSION_DISPLAY: u32 = 21;
/// `OP_SESSION_STATE`：空请求 → `REPLY_SESSION_STATE`。只读查询当前会话状态，不推进 tick。
pub const OP_SESSION_STATE: u32 = 22;
/// `OP_SESSION_TEXT_BOX`：`{ text: Text }`（覆写控制台文本框）→ `REPLY_EMPTY`。
pub const OP_SESSION_TEXT_BOX: u32 = 23;
/// `OP_SESSION_INPUT_VALUE`：`{ kind: u8, value: i64 }`（原语值/映射色输入）→ `REPLY_SESSION_STATE`。
pub const OP_SESSION_INPUT_VALUE: u32 = 24;

/// `OP_SETTINGS_SNAPSHOT`：`{ factory_config: Blob }` → `REPLY_SETTINGS`（设置面板全幅快照）。
///
/// 载荷/回复的业务字节由 `rusera-vm-config::settings_wire` 定义；本 crate 只做信封与 blob 搬运。
pub const OP_SETTINGS_SNAPSHOT: u32 = 25;

/// `OP_SETTINGS_APPLY`：`{ key: Text, value: Text }` → `REPLY_SETTINGS`（校验结果 + 拒因码）。
pub const OP_SETTINGS_APPLY: u32 = 26;

/// `OP_SETTINGS_RESET`：`{ scope: u8 }` → `REPLY_SETTINGS`（写入/钉住条数）。
pub const OP_SETTINGS_RESET: u32 = 27;

/// `OP_SETTINGS_SAVE`：空请求 → `REPLY_SETTINGS`（写盘结果 + 热更/重启分桶）。
pub const OP_SETTINGS_SAVE: u32 = 28;

/// `OP_SETTINGS_DISCARD`：空请求 → `REPLY_SETTINGS`（回滚条数）。
pub const OP_SETTINGS_DISCARD: u32 = 29;

// ---------------------------------------------------------------------------
// M0 回复 tag（`REPLY_*`）
// ---------------------------------------------------------------------------

/// `REPLY_EMPTY`：空载荷（`OP_SET_HEAP_LIMIT` 的回复，也用于 `drain` 信封的 `reply_tag`）。
pub const REPLY_EMPTY: u32 = 0;
/// `REPLY_LOAD`：`LoadReply { program_id: u64 }`。
pub const REPLY_LOAD: u32 = 1;
/// `REPLY_STEP`：`StepReport`（26 字节）。
pub const REPLY_STEP: u32 = 2;
/// `REPLY_CONSOLE`：`ConsoleDelta`。
pub const REPLY_CONSOLE: u32 = 3;
/// `REPLY_STATS`：`KernelStats`（170 字节）。
pub const REPLY_STATS: u32 = 4;
/// `REPLY_SESSION_STATE`：`SessionStateReply`（固定 37 字节；会话装载/步进/输入回复）。
pub const REPLY_SESSION_STATE: u32 = 5;
/// `REPLY_SNAPSHOT_BLOB`：`SnapshotBlob`（`u32 len` + 快照字节；`OP_SESSION_EXPORT_SNAPSHOT` 回复）。
pub const REPLY_SNAPSHOT_BLOB: u32 = 6;
/// `REPLY_DISPLAY`：`SessionDisplayReply`（`OP_SESSION_DISPLAY` 回复）。
pub const REPLY_DISPLAY: u32 = 7;

/// `REPLY_SETTINGS`（8）：设置面 blob（op 25..29 共用一个标签，载荷 `{ bytes: Blob }`）。
pub const REPLY_SETTINGS: u32 = 8;
