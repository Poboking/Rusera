//! rusera-vm-session：游戏会话状态机（W2 清单 A5 落点，lane `w2-session`）。
//!
//! 把 `rusera-vm-runtime` 的适配器（`AdaptedImage`）与 `rusera-vm-exec` 的 `KernelExec`
//! 组织成一个可驱动的 `Session`：打开 erbc → 发起标题入口调用 → 状态机推进（含预算
//! 耗尽续跑）→ 控制台/事件读出 → 输入提交 seam → 错误锁存（`ErbError`，不 panic）。
//!
//! ## 公开 API 速览
//! - [`Session::open`]（`AdaptedImage`）：读 erbc 目录建会话并起 `SYSTEM_TITLE`；
//!   [`Session::from_image`]：任意 `FlatStmtSource`（测试/上层装配）。
//! - [`Session::tick`]：时间片推进；预算耗尽停在 `Running`，下次续跑；
//!   `WAIT_INPUT` / `TWAIT` / 开屏菜单按 [`InputEvent`] 与 `now_ms` 恢复。
//! - [`Session::submit_input`] + [`InputEvent`]/[`InputQueue`]：VM 语句输入唯一生产入口，
//!   入队后由 `tick` 的 `WaitMachine` 归一（按键/文本/超时）并经 `KernelExec::resume_with`
//!   写回 `RESULT`/`RESULTS`；原始 Vm 事件走 [`Session::feed_vm_event`] 直喂等待机。
//! - [`Session::take_console_text`] / [`Session::take_console_delta`] /
//!   [`Session::take_events`]：控制台与状态机事件读出。
//! - [`SessionError`]：适配错误、调用错误、会话层合成的 `ErbError`、状态忙；
//!   `Fault` 后锁存并由后续 `tick` 原样返回。
//!
//! ## 状态机语义锚（Kotlin / C#）
//! - 启动不是 `entry_function`，而是 `begin(TITLE)` 后 `callFunction("SYSTEM_TITLE", force=false)`
//!   （`core-vm/.../proc/BeginFlow.kt:1050-1091`、`BeginType.kt:31`、`ProcessRuntime.kt:6581,6661`、
//!   `SystemStateGraph.kt:89-93`）。
//! - `SYSTEM_TITLE` 缺失：画默认标题 + 等开屏菜单输入，不是错误（`BeginFlow.kt:1059-1096`、
//!   `Process.cs:2141-2165`）；开屏菜单 0 → 新游戏 `First_Begin`（`Process.cs:2169-2180`），
//!   1 → 读档（`Process.cs:2181-2190`），其他 → 删行重等（`Process.cs:2192-2198`）。
//! - `First_Begin` 派发 `EVENTFIRST` 为 `force=true`，缺失是 `CodeEE`（`Process.cs:2207`）。
//! - 脚本 `BEGIN <tag>` 经 `handle_begin_request`（`session/begin_dispatch.rs`）复用 exec
//!   `BeginType`/`SystemStateGraph` 单一源；系统菜单/商店整数输入由
//!   `session/begin_flow.rs` 的 `SessionBeginHost` 承接。标题读档编排、异步等待泵等
//!   跨 host/exec 面余项见交付清单。
#![forbid(unsafe_code)]

pub mod boot;
mod boot_hosts;
mod console_delegate;
mod console_host;
mod console_textbox;
mod game_session;
mod host_query;
mod input;
mod kernel_adapters;
mod scene_change;
mod session;
mod session_ports;

pub use boot::{BootTimings, BootedSession, SessionBootError, SessionBootSpec};
pub use input::{InputEvent, InputQueue, PointerInputState, CBG_MOUSE_BUTTON_LEFT_BITS};
// W28-L4：场景切换请求的语句边界一次性消费（ProcessRuntime.kt:2198-2211）。
pub use scene_change::SceneChangeBoundary;
// W28-L4：控制台文本框内存态（ConsoleBuiltinHost.kt:425-458）。
pub use console_textbox::{ConsoleTextBox, TextBoxHost};
// W28-L4 第三批：ConsoleBuiltinHost 写闸/文件端口与装配袋（ConsoleBuiltinHost.kt:119-418,498-558）。
pub use console_host::{
    BinaryWriteOps, ConsoleBuiltinHost, ConsoleBuiltinHostConfig, ConsoleScreenQuery,
    DirectoryProbeOps, FileReadOps, FileWriteOps, WriteBlockedFileOps,
};
pub use host_query::SessionHostQuery;
// W28-L4 第四批：ConsoleBuiltinHost 控制台委托（HostBundle 可执行适配，ConsoleBuiltinHost.kt:249-377）。
pub use console_delegate::{config_overrides_from_map, SessionConsoleDelegate};
// W28-L4 第四批：session 持有的 l1 host 组件（CharaDisplay/AsyncWait）。
pub use session_ports::{
    ComposedStoreReset, GameDataResetPort, GotoTitleHostHooks, SessionHostPorts, SessionSaveBinding,
};
// W28-L4 第五批：session→exec kernel 端口适配器（CharaDisplay/AsyncCall）。
pub use kernel_adapters::wire_kernel_ports;
// W28-L4 第三批：BootHosts 根内文件宿主（BootHosts.kt:61-198）+ 三层配置合并守卫（:774-777）。
pub use boot_hosts::{merged_override_map, ConfigOverrideLayer, RootedFileOps};
// W28-L4 第三批：GameSession 自包含装配（NoSaveSystemOps/relationFoldTables/SessionUi/SessionRuntime）。
// r7：SessionIdentity（BootMeta/ConfigStore/GameBaseConsts）+ SessionAssembly（聚合 + SQL/身份注入）。
pub use game_session::{
    relation_fold_tables, NoSaveSystemOps, SessionAssembly, SessionIdentity, SessionRuntimeConfig,
    SessionUiConfig,
};
// W2-wire：realturn 等宿主经 `InputEvent::Vm` 构造归一事件时需要命名其类型；
// 不要求宿主直接依赖 rusera-vm-input（realturn/Cargo.toml 不在 L2 所有权内）。
pub use rusera_vm_exec::KeywordTables;
pub use rusera_vm_input;
pub use session::command::{SessionCommand, SessionCommandOutcome};
pub use session::save_api::{
    decode_snapshot, encode_snapshot, SessionSaveError, SessionSaveState, SessionSlotSaveOutcome,
    SessionSnapshot, SessionSnapshotRestore,
};
pub use session::{
    Session, SessionError, SessionEvent, SessionOptions, SessionState, TickReport, WaitKind,
};
// W27-L4：SAVEGAME/LOADGAME/SAVELOADGAME 的 headless 自动槽菜单宿主。
pub use session::game_menu::HeadlessGameMenu;

#[cfg(test)]
mod semantic_paths_tests;
