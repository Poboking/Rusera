//! 句柄 `RuseraKernel` 与 wire 命令分发（单线程会话；`last_error` 固定栈缓冲）。
//!
//! 分发语义（契约 §4.3 / 设计 §7.5–7.7）：
//!
//! - Poisoned 后只放行 `OP_STATS`，其余命令（含 `OP_LOAD_ARTIFACT` / `OP_SET_HEAP_LIMIT` /
//!   `OP_CALL_FUNCTION` / `OP_STEP` / `OP_GET_CONSOLE`）与 `drain` 一律返回
//!   `STATUS_POISONED`（9）。`last_error` / `close` 永远可用。
//! - `OP_CALL_FUNCTION` 在运行中（预算让步后）返回 `STATUS_INVALID_ARG`（1），这是 M0 固定口径；
//!   每次新调用把 abort 标志清零（一次性取消语义），并重置该次调用的 `executed` 累计。
//! - `OP_STEP` 的 `executed` 按「本次 call 累计语句数」上报（`call_executed` 累加）。
//! - `LoadArtifact`：重复装载 → `STATUS_INVALID_ARG`；文件不可读 / 解码失败 →
//!   `STATUS_LOAD_ERROR`（6）+ `last_error` 以 `load: ` 开头；坏产物 **不** Poison 会话。
//!   真实 erbc.v1（`ERBC` 魔数）经 `rusera_vm_runtime::RuntimeBoot::open` 门面装载
//!   （`ProgramImage::open` + lazy `AdaptedImage::from_image` + game_data/global_plan 装配）；
//!   其余仍按既有 ERIM 测试镜像 `ProgramBuilder::decode` 装载，两条路径共享同一套 C ABI 语义。

use core::fmt;
use core::sync::atomic::Ordering;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool as CoreAtomicBool;
use std::sync::{Arc, RwLock};
use std::thread::ThreadId;

use rusera_kernel_wire as w;
use rusera_vm_config::settings::{SettingsResetScope, SettingsSession};
use rusera_vm_config::settings_wire;
use rusera_vm_config::std_fs::StdConfigFs;
use rusera_vm_config::{ConfigKey, ConfigValue};
use rusera_vm_exec::{
    CallError, ConsoleChunk as ExecConsoleChunk, ConsoleDelta, ExecConfig, ExecStats, KernelExec,
    PrintKind, ProgramBuilder, StepOutcome, WaitSpec, YieldKind,
};
use rusera_vm_host::host_logic::console_model::ConsoleDisplayLine as CachedDisplayLine;
use rusera_vm_input::event::{
    ElementState as VmElementState, InputEvent as VmInputEvent, KeyEvent, MouseButton, TouchPhase,
    WheelUnit,
};
use rusera_vm_input::keymap::{Modifiers as VmModifiers, VirtualKey};
use rusera_vm_ir::LoadOptions;
use rusera_vm_runtime::RuntimeBoot;
use rusera_vm_save::bridge::{BridgeOptions, SaveMeta};
use rusera_vm_save::text::{TextExtensionSegments, TextReadOptions};
use rusera_vm_save::GameBaseData;
use rusera_vm_session::{
    InputEvent as SessionInputEvent, Session, SessionCommand, SessionCommandOutcome, SessionError,
    SessionEvent, SessionOptions, SessionSaveError, SessionState, TickReport, WaitKind,
};
use rusera_vm_types::{ErbError, ExecErrorKind};

use crate::error::*;
#[cfg(test)]
use crate::host_fs;
#[cfg(test)]
use crate::host_fs::read_artifact_probe;
use crate::host_fs::{HostFs, ResolvedErbcPaths, StdHostFs};

/// `last_error` 固定缓冲字节数（尾随不写 NUL；`last_error` 导出负责 `len=所需`）。
pub const LAST_ERROR_CAP: usize = 512;
/// 未指定时的会话客户区列数（与 Kotlin 壳默认宽度一致）。
const DEFAULT_CLIENT_COLUMNS: i32 = 199;
/// 会话行缓冲默认上限。
const DEFAULT_MAX_LINES: usize = 10_000;
/// 会话默认指令预算（wire 0 为缺省标记）。
const DEFAULT_SESSION_MAX_INSTRUCTIONS: u64 = 2_000_000;

pub use crate::backend::{
    boxed_exec, boxed_session, ExecBackend, ExecHandle, KernelSession, Loaded, SessionBackend,
    SessionHandle,
};
/// 内核会话句柄（C ABI 侧 opaque；只经注册表 token 查表访问，不暴露内存布局）。
pub struct RuseraKernel {
    pub owner: ThreadId,
    /// 统一运行上下文：原语 exec 与完整 session 两种后端能力由同一类型擦除接口管理。
    pub runtime: KernelSession,
    /// 堆软上限（`open` 的 `KernelConfig.heap_soft_limit_bytes`；`OP_SET_HEAP_LIMIT` 更新）。
    pub heap_limit: u64,
    /// 块窗驻留上限（`open` 的 `KernelConfig.window_max_blocks`；exec 轨装载时透传 LoadOptions）。
    pub window_max_blocks: u32,
    /// 游戏根目录（`open` 的 `KernelConfig.game_root`；`None`/空 = 哨兵空根，
    /// `RuntimeBoot` 对缺失 CSV 回默认 bundle）。exec/session 两轨装载时透传给 [`open_erbc_boot`]。
    pub game_root: Option<w::Text>,
    /// 设置页会话（op 25..29 的状态；SETTINGS_SNAPSHOT 装载、SAVE/DISCARD 之后仍保留到下次装载）。
    ///
    /// 进程级而不是会话级：设置页在没有跑游戏时也要能读/改 emuera.config，所以状态挂在句柄上，
    /// 与 exec/session 两轨互不影响（rusera_vm_config::settings::SettingsSession）。
    pub settings: Option<SettingsSession>,
    /// 当前活动执行体（exec 轨或 session 轨）的共享中止目标。跨线程 abort 只从该锁
    /// 克隆内部 `Arc<AtomicBool>` 并锁外置位，从不触碰 `RuseraKernel` 本体（零 UAF）。
    pub abort_target: Arc<RwLock<Arc<CoreAtomicBool>>>,
    /// `SessionDisplay` 精确相等编码缓存（确定性逐字段比较，不用概率哈希键）。
    pub display_cache: Option<DisplayCache>,
    /// 已编码完成、待 `rusera_kernel_call` 直接交付的回复信封字节（跳过二次编码）。
    pub pending_wire_envelope: Option<Vec<u8>>,
    pub last_error: [u8; LAST_ERROR_CAP],
    pub last_error_len: u32,
    pub next_program_id: u64,
    /// 上一次 dispatch panic 后内核状态可能半更新，永久拒绝后续命令（仅 stats/last_error 放行）。
    pub dispatch_poisoned: bool,
    /// 宿主文件/保存端口；默认真实 std 适配器，可在构造句柄时注入替代实现。
    pub host_fs: Arc<dyn HostFs>,
}

/// `SessionDisplay` 编码缓存：命中判据是**确定性精确相等**（不依赖哈希值相等）。
///
/// 正确性依据：缓存保存整行值的快照并逐字段 `==`，不依赖“已入表行永不原地修改”的外部约定；
/// 即使行被原地改写且 serial 不变也会失效。`pending`（可原地增长）、`options`、`style`
/// 与所有回复标量字段同样按值精确比较。跨 `SessionLoad`/快照恢复时缓存整体清空。
pub struct DisplayCache {
    encoded_env: w::PageBuf,
    text_box_text: String,
    lines: Vec<CachedDisplayLine>,
    deleted_lines: u64,
    pending: Option<rusera_vm_host::host_logic::console_model::ConsoleDisplayLine>,
    options: Vec<rusera_vm_host::host_logic::console_model::ConsoleOptionSnapshot>,
    style: rusera_vm_host::host_logic::console_sink::ConsoleStyleState,
    generation: i64,
    width: i32,
    state: u8,
    wait_kind: u8,
    has_value: u8,
    finished_value: i64,
    executed: u64,
    input_kind: u8,
    input_flags: u8,
    input_timeout_ms: u64,
    input_def: i64,
    wait_until_ms: u64,
}

/// 命令分发结果：状态码 + 可选回复载荷（Aborted 也带 `StepReport`）。
pub struct DispatchResult {
    pub status: i32,
    pub reply: Option<w::Reply>,
}

impl DispatchResult {
    pub fn ok(reply: w::Reply) -> Self {
        DispatchResult {
            status: STATUS_OK,
            reply: Some(reply),
        }
    }
    pub fn fail(status: i32) -> Self {
        DispatchResult {
            status,
            reply: None,
        }
    }
}

struct FmtBuf {
    buf: [u8; LAST_ERROR_CAP],
    len: usize,
}

impl fmt::Write for FmtBuf {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if self.len >= LAST_ERROR_CAP {
            return Ok(());
        }
        let bytes = s.as_bytes();
        let room = LAST_ERROR_CAP - self.len;
        let mut end = room.min(bytes.len());
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        self.buf[self.len..self.len + end].copy_from_slice(&bytes[..end]);
        self.len += end;
        Ok(())
    }
}

/// 校验 open 时的配置：当前内核没有日志汇聚端口，拒绝无法兑现的字段而不静默丢弃；
/// `window_max_blocks` 由句柄保存并在 exec 装载时真正传给 `LoadOptions`。
pub fn validate_config(cfg: &w::KernelConfig) -> Result<(), &'static str> {
    if cfg.log_level != 0 {
        return Err("KernelConfig.log_level: this build has no kernel log port (must be 0)");
    }
    if cfg.log_path.is_some() {
        return Err("KernelConfig.log_path: this build has no kernel log port");
    }
    if cfg.flags != w::KERNEL_FLAGS_NONE {
        return Err("KernelConfig.flags: unsupported flag bits");
    }
    Ok(())
}

impl RuseraKernel {
    /// 新建句柄（`open` 成功路径）。`owner` 为当前线程。
    pub fn new(cfg: &w::KernelConfig) -> Self {
        Self::new_with_host_fs(cfg, Arc::new(StdHostFs))
    }

    /// 以自定义文件/保存端口新建句柄（测试内存宿主、平台 SAF/URI 适配器等）。
    pub fn new_with_host_fs(cfg: &w::KernelConfig, host_fs: Arc<dyn HostFs>) -> Self {
        let mut h = RuseraKernel {
            owner: std::thread::current().id(),
            runtime: KernelSession::default(),
            heap_limit: cfg.heap_soft_limit_bytes,
            window_max_blocks: cfg.window_max_blocks,
            game_root: cfg.game_root.clone(),
            settings: None,
            abort_target: Arc::new(RwLock::new(Arc::new(CoreAtomicBool::new(false)))),
            display_cache: None,
            pending_wire_envelope: None,
            last_error: [0u8; LAST_ERROR_CAP],
            last_error_len: 0,
            next_program_id: 1,
            dispatch_poisoned: false,
            host_fs,
        };
        h.last_error_len = 0;
        h
    }

    /// 是否已 Poisoned（OOM）；未装载时为 false。
    pub fn is_poisoned(&self) -> bool {
        if self.dispatch_poisoned {
            return true;
        }
        if let Some(l) = &self.runtime.loaded {
            if l.exec.is_poisoned() {
                return true;
            }
        }
        self.runtime
            .session
            .as_ref()
            .map(|s| s.is_poisoned())
            .unwrap_or(false)
    }

    pub fn poison_after_panic(&mut self) {
        self.dispatch_poisoned = true;
    }

    /// 切换共享中止目标；写锁若被此前 panic 中毒，取回内部值继续接线而不是静默失败。
    pub(crate) fn set_abort_target(&self, flag: Arc<CoreAtomicBool>) {
        *self
            .abort_target
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = flag;
    }

    /// 克隆当前活动执行体的中止标志；读锁中毒同样恢复内部值，供跨线程 abort 导出使用。
    #[cfg(test)]
    pub(crate) fn abort_flag_clone(&self) -> Arc<CoreAtomicBool> {
        self.abort_target
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// `last_error` 当前字节（UTF-8，可能截断于 512 字节边界）。
    pub fn last_error_bytes(&self) -> &[u8] {
        &self.last_error[..self.last_error_len as usize]
    }

    /// 写入 `last_error`（栈上格式化，零分配；超长截断）。
    pub fn set_error_fmt(&mut self, args: fmt::Arguments<'_>) {
        let mut f = FmtBuf {
            buf: [0u8; LAST_ERROR_CAP],
            len: 0,
        };
        let _ = fmt::write(&mut f, args);
        self.last_error[..f.len].copy_from_slice(&f.buf[..f.len]);
        self.last_error_len = f.len as u32;
    }

    /// `KernelStats` 快照（未装载时返回 `abi` + `heap_soft_limit` 的零值快照）。
    pub fn stats(&self) -> w::KernelStats {
        if let Some(l) = &self.runtime.loaded {
            return kernel_stats_from(&l.exec.stats());
        }
        if let Some(sess) = &self.runtime.session {
            return kernel_stats_from(&sess.stats());
        }
        let mut s = w::KernelStats::default();
        s.heap_soft_limit = self.heap_limit;
        s
    }
}

/// `ExecStats` → wire `KernelStats`。
pub fn kernel_stats_from(s: &ExecStats) -> w::KernelStats {
    w::KernelStats {
        abi_major: w::ABI_MAJOR,
        abi_minor: w::ABI_MINOR,
        heap_used: s.heap_used,
        heap_peak: s.heap_peak,
        alloc_count: s.alloc_count,
        heap_soft_limit: s.heap_soft_limit,
        class_committed: s.class_committed,
        mapped_program_bytes: s.mapped_program_bytes,
        program_strings_bytes: s.program_strings_bytes,
        block_window_bytes: s.block_window_bytes,
        block_blocks: s.block_blocks,
        variables_bytes: s.variables_bytes,
        strings_live_bytes: s.strings_live_bytes,
        strings_live_count: s.strings_live_count,
        console_bytes: s.console_bytes,
        module_bytes: s.module_bytes,
        poisoned: if s.poisoned { 1 } else { 0 },
        poison_class: s.poison_class,
    }
}

/// 分发一条已解码的 wire 命令（`call` 的业务主体；`drain` 不走这里）。
pub fn dispatch(h: &mut RuseraKernel, cmd: w::Cmd) -> DispatchResult {
    if h.is_poisoned() && !matches!(cmd, w::Cmd::Stats) {
        return DispatchResult::fail(STATUS_POISONED);
    }
    if matches!(
        cmd,
        w::Cmd::SessionLoad(_)
            | w::Cmd::SessionRestoreSnapshot(_)
            | w::Cmd::SessionImportSnapshot(_)
    ) {
        h.display_cache = None;
        h.pending_wire_envelope = None;
    }
    match cmd {
        w::Cmd::Stats => DispatchResult::ok(w::Reply::Stats(h.stats())),
        w::Cmd::SetHeapLimit(l) => {
            h.heap_limit = l.bytes;
            if let Some(loaded) = h.runtime.loaded.as_mut() {
                loaded.exec.set_heap_limit(l.bytes);
            }
            if let Some(sess) = h.runtime.session.as_mut() {
                sess.set_heap_limit(l.bytes);
            }
            DispatchResult::ok(w::Reply::Empty)
        }
        w::Cmd::LoadArtifact(a) => load_artifact(h, &a),
        w::Cmd::CallFunction(c) => call_function(h, &c),
        w::Cmd::Step(s) => step(h, &s),
        w::Cmd::GetConsole(g) => get_console(h, g.since_seq),
        w::Cmd::SessionLoad(a) => session_load(h, &a),
        w::Cmd::SessionTick(s) => session_tick(h, &s),
        w::Cmd::SessionInput(i) => session_input(h, &i),
        w::Cmd::SessionDisplay => session_display(h),
        w::Cmd::SessionState => session_state_only(h),
        w::Cmd::SessionTextBox(t) => session_text_box(h, &t),
        w::Cmd::SessionInputValue(v) => session_input_value(h, &v),
        w::Cmd::SessionConsole(g) => session_console(h, g.since_seq),
        w::Cmd::SessionAbort => session_abort(h),
        w::Cmd::SessionConfig(c) => session_config(h, &c),
        w::Cmd::SessionCall(c) => session_call(h, &c),
        w::Cmd::SessionSaveSnapshot(c) => session_save_snapshot(h, &c),
        w::Cmd::SessionRestoreSnapshot(c) => session_restore_snapshot(h, &c),
        w::Cmd::SessionSaveSlot(c) => session_save_slot(h, &c),
        w::Cmd::SessionLoadSlot(c) => session_load_slot(h, &c),
        w::Cmd::SessionFeedVm(c) => session_feed_vm(h, &c),
        w::Cmd::SessionExportSnapshot(_) => session_export_snapshot(h),
        w::Cmd::SessionImportSnapshot(c) => session_import_snapshot(h, &c),
        w::Cmd::SettingsSnapshot(r) => settings_snapshot(h, &r),
        w::Cmd::SettingsApply(a) => settings_apply(h, &a),
        w::Cmd::SettingsReset(r) => settings_reset(h, &r),
        w::Cmd::SettingsSave(_) => settings_save(h),
        w::Cmd::SettingsDiscard(_) => settings_discard(h),
    }
}

// ===== 设置面（op 25..29）：进程级设置会话 =====

/// 请求文本严格按 UTF-16 解码：孤立代理是调用方线协议错误，拒绝整条请求，
/// 不把它替换成 U+FFFD 后悄悄交给 VM/配置键值（那会污染文本与键空间）。
fn decode_request_text(units: &[u16], field: &str) -> Result<String, String> {
    String::from_utf16(units)
        .map_err(|_| format!("{field}: invalid UTF-16 (unpaired surrogate at code unit boundary)"))
}

fn request_text_or_fail(
    h: &mut RuseraKernel,
    units: &[u16],
    field: &str,
) -> Result<String, DispatchResult> {
    decode_request_text(units, field).map_err(|e| {
        h.set_error_fmt(format_args!("{e}"));
        DispatchResult::fail(STATUS_INVALID_ARG)
    })
}

/// 测试用薄包装：校验三份显式路径都是可解析的普通文件；生产装载直接经
/// [`HostFs::resolve_erbc_paths`] 取 canonical 路径并传给显式三文件 boot。
#[cfg(test)]
fn validate_erbc_sidecars(erbc_path: &str, meta_path: &str, stmt_path: &str) -> Result<(), String> {
    host_fs::validate_erbc_sidecars(erbc_path, meta_path, stmt_path)
}

/// 句柄上的游戏根目录（`KernelConfig.game_root`，UTF-16 → PathBuf；空串/None = 无根）。
fn settings_game_root(h: &RuseraKernel) -> Result<Option<std::path::PathBuf>, String> {
    match h.game_root.as_deref().filter(|r| !r.is_empty()) {
        Some(u) => {
            decode_request_text(u, "settings game_root").map(|s| Some(std::path::PathBuf::from(s)))
        }
        None => Ok(None),
    }
}

/// Android/FFI composition-root calibration (`PortFactoryConfig.OVERLAY`):
/// legitimate long corpus entry chains exceed the engine's desktop 5 s default.
fn settings_platform_defaults() -> BTreeMap<ConfigKey, ConfigValue> {
    BTreeMap::from([(
        ConfigKey::InfiniteLoopAlertTime,
        ConfigValue::IntValue(360_000),
    )])
}

/// `OP_SETTINGS_SNAPSHOT`（25）：按 game_root 的 `emuera.config` 重建设置会话并回全幅快照。
///
/// 出厂配置字节由调用方（Kotlin 侧 APK assets）原样喂入，Rust 用同一把尺解析 ——
/// 于是「出厂缺省」只有一份实现，Kotlin 不再解析也不持有目标表。
fn settings_snapshot(h: &mut RuseraKernel, req: &w::SettingsSnapshotReq) -> DispatchResult {
    let root = match settings_game_root(h) {
        Ok(r) => r,
        Err(e) => {
            h.set_error_fmt(format_args!("{e}"));
            return DispatchResult::fail(STATUS_INVALID_ARG);
        }
    };
    let factory = if req.factory_config.is_empty() {
        None
    } else {
        Some(req.factory_config.as_slice())
    };
    let session = SettingsSession::load_with_ports(
        root.as_deref(),
        factory,
        Arc::new(StdConfigFs),
        settings_platform_defaults(),
    );
    let mut snapshot = session.snapshot();
    // FFI v1 的字符串槽保留旧日文语料，供 Android 现有 reason/detail 三语映射消费；
    // 内核 diagnostics 本身只保留结构化 LangKey。
    rusera_vm_host::settings_copy::localize_settings_diagnostics(
        &mut snapshot.diagnostics,
        rusera_vm_host::settings_copy::SettingsUiLanguage::Ja,
    );
    let blob = settings_wire::encode_snapshot(&snapshot);
    h.settings = Some(session);
    DispatchResult::ok(w::Reply::Settings(w::SettingsBlob { bytes: blob }))
}

/// `OP_SETTINGS_APPLY`（26）：一次文本提交；校验梯与 Kotlin `SettingsModel.set` 同源。
fn settings_apply(h: &mut RuseraKernel, req: &w::SettingsApply) -> DispatchResult {
    let Some(session) = h.settings.as_mut() else {
        return DispatchResult::fail(w::STATUS_NOT_OPEN);
    };
    let key = match decode_request_text(&req.key, "settings key") {
        Ok(s) => s,
        Err(e) => {
            h.set_error_fmt(format_args!("{e}"));
            return DispatchResult::fail(STATUS_INVALID_ARG);
        }
    };
    let value = match decode_request_text(&req.value, "settings value") {
        Ok(s) => s,
        Err(e) => {
            h.set_error_fmt(format_args!("{e}"));
            return DispatchResult::fail(STATUS_INVALID_ARG);
        }
    };
    let result = session.set(&key, &value);
    let legacy_message = rusera_vm_host::settings_copy::rejected_detail_text(
        &result,
        rusera_vm_host::settings_copy::SettingsUiLanguage::Ja,
    )
    .unwrap_or_default();
    let blob = settings_wire::encode_apply_reply(&result, &legacy_message);
    DispatchResult::ok(w::Reply::Settings(w::SettingsBlob { bytes: blob }))
}

/// `OP_SETTINGS_RESET`（27）：按范围码重置（0 = 不重置 / 1 = 出厂组）。
fn settings_reset(h: &mut RuseraKernel, req: &w::SettingsReset) -> DispatchResult {
    let Some(session) = h.settings.as_mut() else {
        return DispatchResult::fail(w::STATUS_NOT_OPEN);
    };
    let scope = if req.scope == 1 {
        SettingsResetScope::Factory
    } else {
        SettingsResetScope::None
    };
    let outcome = session.reset(scope);
    let blob = settings_wire::encode_reset_reply(outcome);
    DispatchResult::ok(w::Reply::Settings(w::SettingsBlob { bytes: blob }))
}

/// `OP_SETTINGS_SAVE`（28）：合并写回 `<gameRoot>/emuera.config`（保留未知键/注释/行序）。
fn settings_save(h: &mut RuseraKernel) -> DispatchResult {
    let Some(session) = h.settings.as_mut() else {
        return DispatchResult::fail(w::STATUS_NOT_OPEN);
    };
    let outcome = session.save();
    let blob = settings_wire::encode_save_reply(&outcome);
    DispatchResult::ok(w::Reply::Settings(w::SettingsBlob { bytes: blob }))
}

/// `OP_SETTINGS_DISCARD`（29）：丢弃未保存改动，回滚到会话基线。
fn settings_discard(h: &mut RuseraKernel) -> DispatchResult {
    let Some(session) = h.settings.as_mut() else {
        return DispatchResult::fail(w::STATUS_NOT_OPEN);
    };
    let restored = session.discard();
    let blob = settings_wire::encode_discard_reply(restored);
    DispatchResult::ok(w::Reply::Settings(w::SettingsBlob { bytes: blob }))
}

fn step_report(out: StepOutcome, executed: u64) -> (i32, w::Reply) {
    match out.kind {
        YieldKind::Returned { has_value, int } => (
            STATUS_OK,
            w::Reply::Step(w::StepReport::returned(
                has_value,
                int,
                executed,
                out.console_seq,
            )),
        ),
        YieldKind::BudgetExhausted { .. } => (
            STATUS_OK,
            w::Reply::Step(w::StepReport::budget_exhausted(executed, out.console_seq)),
        ),
        YieldKind::Aborted => (
            STATUS_ABORTED,
            w::Reply::Step(w::StepReport::aborted(executed, out.console_seq)),
        ),
    }
}

/// 缺省游戏根哨兵：`KernelConfig.game_root` 为 `None`/空时使用。[`RuntimeBoot::open`]
/// 的 `game_root` 对缺失目录 infallible 回默认 bundle（与 desktop `NO_GAME_ROOT` 同口径），
/// 故这个不可能存在的目录作空根：exec 轨 `KernelExec` 不消费 game_data；session 轨经
/// [`build_erbc_session_options`] 注入哨兵下的默认 bundle 与空 effective config，投影值等价
/// Session 出厂默认。
const NO_GAME_ROOT: &str = "__rusera-kernel-ffi-no-game-root__";

/// 经 [`RuntimeBoot::open`] 统一装载真实 erbc 容器（与 desktop/realturn 同一条门面链）。
///
/// `game_root` 来自 `rusera_kernel_open` 的 `KernelConfig.game_root`（UTF-16 路径）：
/// `Some` 非空时透传给门面做 CSV/ERD/`pc_dim_parse_config` 投影装配；`None`/空走
/// [`NO_GAME_ROOT`] 哨兵（缺失目录 infallible 回默认 bundle）。
///
/// `prefix` 仅用于错误文案（exec 轨 `"load"`、session 轨 `"session"`），对齐旧手工轨的
/// `load: erbc:` / `load: adapter:` 与 `session: erbc:` / `session: adapter:` 前缀。
/// 硬错误（IR 打开 / lazy 适配）返回带前缀的 `Err`；游戏数据 bundle 缺失不产生硬错误。
/// 使用调用方经 canonicalize 解析后的显式三文件路径，经 `RuntimeBoot::open_with_paths`
/// 与标准入口共用同一校验/适配链；任意文件名不再被标准三件套约定覆盖。
fn open_erbc_boot(
    paths: &ResolvedErbcPaths,
    prefix: &str,
    game_root: Option<&[u16]>,
    window_max_blocks: u32,
) -> Result<RuntimeBoot, String> {
    let root = match game_root {
        Some(units) if !units.is_empty() => {
            PathBuf::from(decode_request_text(units, "kernel game_root")?)
        }
        _ => PathBuf::from(NO_GAME_ROOT),
    };
    let options = LoadOptions {
        window_max_blocks,
        block_stmts: 0,
    };
    RuntimeBoot::open_with_paths(
        &paths.erbc,
        &paths.meta,
        &paths.stmt_idx,
        root.as_path(),
        false,
        options,
    )
    .map_err(|e| match e {
        rusera_vm_runtime::RuntimeBootError::Load(load_err) => {
            format!("{prefix}: erbc: {load_err}")
        }
        rusera_vm_runtime::RuntimeBootError::Adapt(adapt_err) => {
            format!("{prefix}: adapter: {adapt_err}")
        }
    })
}

fn load_artifact(h: &mut RuseraKernel, a: &w::LoadArtifact) -> DispatchResult {
    if h.runtime.loaded.is_some() {
        h.set_error_fmt(format_args!("load: program already loaded"));
        return DispatchResult::fail(STATUS_INVALID_ARG);
    }
    let path = match request_text_or_fail(h, &a.erbc, "load erbc path") {
        Ok(v) => v,
        Err(r) => return r,
    };
    if path.is_empty() {
        h.set_error_fmt(format_args!("load: empty erbc path"));
        return DispatchResult::fail(STATUS_INVALID_ARG);
    }
    let (is_erbc, bytes) = match h.host_fs.open_artifact_probe(&path) {
        Ok(v) => v,
        Err(e) => {
            h.set_error_fmt(format_args!("load: cannot read {}: {}", path, e));
            return DispatchResult::fail(STATUS_LOAD_ERROR);
        }
    };
    // 真实 erbc.v1 与 M0 既有 ERIM 测试镜像分流：只在本装载装配层分支，二者在装载后使用同一
    // 套 C ABI 语义。ERBC 魔数只用于识别真实容器，坏 ERIM 样本仍落既有 errbuf 文案。
    let mut exec = if is_erbc {
        let meta_path = match request_text_or_fail(h, &a.meta, "load meta path") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let stmt_path = match request_text_or_fail(h, &a.stmt_idx, "load stmt_idx path") {
            Ok(v) => v,
            Err(r) => return r,
        };
        if meta_path.is_empty() || stmt_path.is_empty() {
            h.set_error_fmt(format_args!(
                "load: erbc requires program.meta and program.stmt.idx paths"
            ));
            return DispatchResult::fail(STATUS_LOAD_ERROR);
        }
        let resolved = match h.host_fs.resolve_erbc_paths(&path, &meta_path, &stmt_path) {
            Ok(v) => v,
            Err(msg) => {
                h.set_error_fmt(format_args!("load: {msg}"));
                return DispatchResult::fail(STATUS_LOAD_ERROR);
            }
        };
        // 统一走 RuntimeBoot 门面（与 desktop/realturn 同一条装载链）；game_root 取 open 配置，
        // None/空由 [`open_erbc_boot`] 落哨兵。boot.adapted 移入 KernelExec，其余 boot 部件 exec 轨不消费。
        let boot = match open_erbc_boot(
            &resolved,
            "load",
            h.game_root.as_deref(),
            h.window_max_blocks,
        ) {
            Ok(boot) => boot,
            Err(msg) => {
                h.set_error_fmt(format_args!("{msg}"));
                return DispatchResult::fail(STATUS_LOAD_ERROR);
            }
        };
        boxed_exec(KernelExec::new(boot.adapted, ExecConfig::default()))
    } else {
        let image = match ProgramBuilder::decode(&bytes) {
            Ok(img) => img,
            Err(msg) => {
                h.set_error_fmt(format_args!("load: {}", msg));
                return DispatchResult::fail(STATUS_LOAD_ERROR);
            }
        };
        boxed_exec(KernelExec::new(image, ExecConfig::default()))
    };
    exec.set_heap_limit(h.heap_limit);
    let pid = h.next_program_id.max(1);
    h.next_program_id = pid.wrapping_add(1);
    let loaded = Loaded {
        exec,
        program_id: pid,
        call_executed: 0,
    };
    let exec_abort_arc = loaded.exec.abort_arc();
    h.runtime.loaded = Some(loaded);
    // 共享中止目标直接持有 VM abort 标志的独立 `Arc`：不存在取局部变量地址后移入失效的问题。
    h.set_abort_target(exec_abort_arc);
    DispatchResult::ok(w::Reply::Load(w::LoadReply { program_id: pid }))
}

fn map_call_error(h: &mut RuseraKernel, e: CallError) -> DispatchResult {
    match e {
        CallError::Erb(erb) => match &erb {
            ErbError::Aborted => DispatchResult::fail(STATUS_ABORTED),
            ErbError::Exec { kind, .. } if matches!(kind, ExecErrorKind::OutOfMemory) => {
                let rep = h.runtime.loaded.as_ref().and_then(|l| l.exec.oom_report());
                match rep {
                    Some(r) => h.set_error_fmt(format_args!(
                        "class={} requested={} committed={} limit={}",
                        r.class, r.requested, r.committed, r.limit
                    )),
                    None => h.set_error_fmt(format_args!("{}", erb.display_text())),
                }
                DispatchResult::fail(STATUS_OOM)
            }
            _ => {
                h.set_error_fmt(format_args!("{}", erb.display_text()));
                DispatchResult::fail(STATUS_SCRIPT_ERROR)
            }
        },
        CallError::NoSuchFunction(name) => {
            h.set_error_fmt(format_args!("script: no such function: {}", name));
            DispatchResult::fail(STATUS_SCRIPT_ERROR)
        }
        CallError::InCall => {
            h.set_error_fmt(format_args!("call: already in call"));
            DispatchResult::fail(STATUS_INVALID_ARG)
        }
        CallError::NotInCall => {
            h.set_error_fmt(format_args!("call: not in call"));
            DispatchResult::fail(STATUS_INVALID_ARG)
        }
    }
}

fn call_function(h: &mut RuseraKernel, c: &w::CallFunction) -> DispatchResult {
    if h.runtime.loaded.is_none() {
        h.set_error_fmt(format_args!("call: not open (OP_LOAD_ARTIFACT first)"));
        return DispatchResult::fail(STATUS_NOT_OPEN);
    }
    let name = match request_text_or_fail(h, &c.name, "call function name") {
        Ok(v) => v,
        Err(r) => return r,
    };
    let name_ref: &str = name.as_str();

    let running = {
        let loaded = h.runtime.loaded.as_ref().unwrap();
        loaded.exec.is_running()
    };
    if running {
        h.set_error_fmt(format_args!("call: already running (use OP_STEP)"));
        return DispatchResult::fail(STATUS_INVALID_ARG);
    }

    let outcome = {
        let loaded = h.runtime.loaded.as_mut().unwrap();
        // 新调用：一次性取消语义，清掉上一次 abort 标志；累计 executed 归零。
        loaded.exec.abort_flag().store(false, Ordering::Relaxed);
        loaded.call_executed = 0;
        loaded
            .exec
            .call_function(name_ref, c.max_instructions, c.now_ms)
    };

    match outcome {
        Ok(out) => {
            let executed = out.executed;
            let (status, reply) = step_report(out, executed);
            if let Some(loaded) = h.runtime.loaded.as_mut() {
                loaded.call_executed = executed;
            }
            DispatchResult {
                status,
                reply: Some(reply),
            }
        }
        Err(e) => map_call_error(h, e),
    }
}

fn step(h: &mut RuseraKernel, s: &w::Step) -> DispatchResult {
    if h.runtime.loaded.is_none() {
        h.set_error_fmt(format_args!("step: not open (OP_LOAD_ARTIFACT first)"));
        return DispatchResult::fail(STATUS_NOT_OPEN);
    }
    let outcome = {
        let loaded = h.runtime.loaded.as_mut().unwrap();
        loaded.exec.step(s.max_instructions, s.now_ms)
    };
    match outcome {
        Ok(out) => {
            let total = {
                let loaded = h.runtime.loaded.as_mut().unwrap();
                loaded.call_executed = loaded.call_executed.saturating_add(out.executed);
                loaded.call_executed
            };
            let (status, reply) = step_report(out, total);
            DispatchResult {
                status,
                reply: Some(reply),
            }
        }
        Err(e) => map_call_error(h, e),
    }
}

/// exec `ConsoleChunk` 的 RGB 通道 → wire 打包色：`None`（未设/继承默认）= `0`，
/// `Some` = `0xFF` 不透明 ARGB（与 desktop `DisplayModel`/present `color::UNSET` 同口径）。
fn wire_color(c: Option<(u8, u8, u8)>) -> u32 {
    match c {
        Some((r, g, b)) => 0xFF00_0000 | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32),
        None => 0,
    }
}

/// exec/session 控制台片段 → wire `ConsoleDelta`（两条轨共用同一套颜色/字体打包口径）。
fn exec_console_to_wire(delta: &ConsoleDelta) -> w::ConsoleDelta {
    let chunks: Vec<w::ConsoleChunk> = delta
        .chunks
        .iter()
        .map(|c: &ExecConsoleChunk| w::ConsoleChunk {
            seq: c.seq,
            kind: match c.kind {
                PrintKind::Text => w::PrintKind::Text,
                PrintKind::Newline => w::PrintKind::Newline,
            },
            text: c.text.units().to_vec(),
            fore: wire_color(c.fore),
            back: wire_color(c.back),
            text_bg: c.text_bg,
            font_style: c.font_style,
            font_face: c.font_face.units().to_vec(),
            alignment: c.alignment,
        })
        .collect();
    w::ConsoleDelta {
        seq_base: delta.seq_base,
        chunks,
    }
}

fn get_console(h: &mut RuseraKernel, since_seq: u64) -> DispatchResult {
    let Some(loaded) = h.runtime.loaded.as_mut() else {
        h.set_error_fmt(format_args!("console: not open (OP_LOAD_ARTIFACT first)"));
        return DispatchResult::fail(STATUS_NOT_OPEN);
    };
    let delta = loaded.exec.console_delta(since_seq);
    DispatchResult::ok(w::Reply::Console(exec_console_to_wire(&delta)))
}

/// 测试辅助：直接以 `(status, ReplyEnvelope)` 形式分发（`call`/`drain` 共用组包逻辑）。
pub fn envelope_for(result: DispatchResult) -> Result<w::ReplyEnvelope, w::WireError> {
    match result.reply {
        Some(reply) => {
            let mut env = reply.envelope()?;
            if result.status != STATUS_OK {
                env.status = result.status;
            }
            Ok(env)
        }
        None => Ok(w::ReplyEnvelope::error(result.status)),
    }
}

// ---------------------------------------------------------------------------
// 会话轨（rusera-vm-session::Session）：OP_SESSION_*
// ---------------------------------------------------------------------------

/// `rusera_kernel_drain` 的事件批：会话轨把新增控制台片段（tag1）与会话状态事件（tag2）
/// 合并成 `Event` 批，使壳层不经 `call` 也能 drain 到控制台帧与状态迁移；M0 exec 轨保持
/// 空事件批（既有契约不变）。同一 drain 批次内控制台帧在前、状态事件按 `take_events` 顺序
/// 在后；两队列在 session 内独立、无统一时间戳，跨队列全局交错序由壳层按 tag 分流消费。
pub fn drain_events(h: &mut RuseraKernel) -> Result<Vec<w::Event>, w::WireError> {
    let Some(sess) = h.runtime.session.as_mut() else {
        return Ok(Vec::new());
    };
    let mut events = Vec::new();
    // 1) 控制台增量（tag1，既有契约）。
    let delta = sess.take_console_delta();
    if !delta.chunks.is_empty() {
        let wire_delta = exec_console_to_wire(&delta);
        let mut bytes = Vec::new();
        wire_delta.encode_into(&mut bytes)?;
        events.push(w::Event::new(w::EVENT_TAG_CONSOLE, bytes));
    }
    // 2) 会话状态事件（tag2；`take_events` 保序；r15 起 15 个变体全覆盖，仅编码失败才跳过）。
    //    RA2-A 过渡期双写：Fault 事件同时发旧 `Fault { message }` 与结构化 `FaultV2 { fault }`。
    for ev in sess.take_events() {
        let wires: Vec<w::SessionEventWire> = match session_event_to_wire(&ev) {
            Some(w::SessionEventWire::Fault { message }) => {
                let structured = sess
                    .fault()
                    .map(fault_wire_from_error)
                    .unwrap_or_else(|| fault_wire_fallback(&message));
                vec![
                    w::SessionEventWire::Fault { message },
                    w::SessionEventWire::FaultV2 { fault: structured },
                ]
            }
            Some(other) => vec![other],
            None => Vec::new(),
        };
        for wire_ev in wires {
            let mut bytes = Vec::new();
            wire_ev.encode_into(&mut bytes)?;
            events.push(w::Event::new(w::EVENT_TAG_SESSION, bytes));
        }
    }
    Ok(events)
}

/// RA2-A：`SessionError` → 结构化 `FaultWire`（`code` 是唯一分支依据；`message` 只给人看）。
///
/// `lang_key`/`lang_args`/`func_name`/`pc`/算术取证三件套当前尚无上游字段，固定给 0/空；
/// `line` 取 `ErbError` 的 0 基行，`display_line = line + 1`（唯一 1 基出口）。
fn fault_wire_from_error(err: &SessionError) -> w::FaultWire {
    let (code, line) = match err.erb() {
        Some(ErbError::Exec { kind, line, .. }) => (exec_error_fault_code(*kind), *line),
        Some(ErbError::Code { line, .. }) => (w::FAULT_CODE_SCRIPT_ERROR, *line),
        Some(ErbError::Internal { .. }) => (w::FAULT_CODE_OTHER, -1),
        Some(ErbError::Aborted) => (w::FAULT_CODE_OTHER, -1),
        Some(_) => (w::FAULT_CODE_OTHER, -1),
        None => match err {
            SessionError::Call(CallError::NoSuchFunction(_)) => (w::FAULT_CODE_UNDEF_FUNC, -1),
            SessionError::Call(CallError::Erb(e)) => match e {
                ErbError::Exec { kind, line, .. } => (exec_error_fault_code(*kind), *line),
                ErbError::Code { line, .. } => (w::FAULT_CODE_SCRIPT_ERROR, *line),
                _ => (w::FAULT_CODE_OTHER, -1),
            },
            SessionError::Erb(e) => match e {
                ErbError::Exec { kind, line, .. } => (exec_error_fault_code(*kind), *line),
                ErbError::Code { line, .. } => (w::FAULT_CODE_SCRIPT_ERROR, *line),
                _ => (w::FAULT_CODE_OTHER, -1),
            },
            _ => (w::FAULT_CODE_OTHER, -1),
        },
    };
    let display_line = if line >= 0 {
        line.saturating_add(1)
    } else {
        -1
    };
    w::FaultWire {
        code,
        lang_key: 0,
        lang_args: Vec::new(),
        message: utf16_text(&err.to_string()),
        func_name: Vec::new(),
        line,
        display_line,
        pc: -1,
        script_file: Vec::new(),
        operand_a: None,
        operand_b: None,
        expr_text: Vec::new(),
    }
}

/// `SessionError` 不可达时的兜底：只带 message，`code = OTHER`。
fn fault_wire_fallback(message: &[u16]) -> w::FaultWire {
    w::FaultWire {
        code: w::FAULT_CODE_OTHER,
        lang_key: 0,
        lang_args: Vec::new(),
        message: message.to_vec(),
        func_name: Vec::new(),
        line: -1,
        display_line: -1,
        pc: -1,
        script_file: Vec::new(),
        operand_a: None,
        operand_b: None,
        expr_text: Vec::new(),
    }
}

/// `ExecErrorKind` → `FAULT_CODE_*`（RA2-A 映射表；未知一切归 SCRIPT_ERROR / OTHER）。
fn exec_error_fault_code(kind: ExecErrorKind) -> u16 {
    match kind {
        ExecErrorKind::DivisionByZero => w::FAULT_CODE_DIV_ZERO,
        ExecErrorKind::UnknownFunction => w::FAULT_CODE_UNDEF_FUNC,
        ExecErrorKind::StackOverflow => w::FAULT_CODE_STACK_OVERFLOW,
        ExecErrorKind::OutOfMemory => w::FAULT_CODE_OOM,
        ExecErrorKind::ArgumentCount | ExecErrorKind::InvalidOperand => w::FAULT_CODE_TYPE_MISMATCH,
        _ => w::FAULT_CODE_SCRIPT_ERROR,
    }
}

/// UTF-8 字符串 → wire Text 代码元（UTF-16LE）。
fn utf16_text(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// 会话状态枚举 → wire 状态码（与 `SessionStateReply` 同口径）。
fn session_state_code(s: SessionState) -> u8 {
    match s {
        SessionState::Title => 0,
        SessionState::Initialize => 1,
        SessionState::Running => 2,
        SessionState::WaitInput => 3,
        SessionState::Finished => 4,
        SessionState::Fault => 5,
    }
}

/// 等待种类 → (wire 码, `Time.until_ms`)；`None` 由调用方映射为 `(0, 0)`。
fn wait_kind_code(w: WaitKind) -> (u8, u64) {
    match w {
        WaitKind::Input => (1, 0),
        WaitKind::Time { until_ms } => (2, until_ms),
        WaitKind::OpeningMenu => (3, 0),
    }
}

/// `WaitSpec` → wire DTO（wire 不依赖 exec crate）。
fn wait_spec_to_wire(spec: &WaitSpec) -> w::WaitSpecWire {
    use w::WaitSpecWire as W;
    match spec {
        WaitSpec::AnyKey => W::AnyKey,
        WaitSpec::EnterKey { stop_mes_skip } => W::EnterKey {
            stop_mes_skip: *stop_mes_skip as u8,
        },
        WaitSpec::Text {
            max_len,
            timeout_ms,
        } => W::Text {
            max_len: *max_len as u64,
            timeout_ms: *timeout_ms,
        },
        WaitSpec::Number {
            min,
            max,
            timeout_ms,
        } => W::Number {
            min: *min,
            max: *max,
            timeout_ms: *timeout_ms,
        },
        WaitSpec::WaitKey => W::WaitKey,
        WaitSpec::Click { regions } => W::Click {
            regions: regions
                .iter()
                .map(|r| w::HitRegionWire {
                    id: r.id,
                    x: r.x,
                    y: r.y,
                    w: r.w,
                    h: r.h,
                })
                .collect(),
        },
        WaitSpec::TimedAnyKey { timeout_ms } => W::TimedAnyKey {
            timeout_ms: *timeout_ms,
        },
        WaitSpec::Void { timeout_ms } => W::Void {
            timeout_ms: *timeout_ms,
        },
        WaitSpec::TimedWaitKey { timeout_ms } => W::TimedWaitKey {
            timeout_ms: *timeout_ms,
        },
    }
}

/// `SessionEvent` → wire DTO；`InputConsumed`（kind=15，含 Vm 富事件）经 [`session_input_to_wire`] 编码。
fn session_event_to_wire(ev: &SessionEvent) -> Option<w::SessionEventWire> {
    use w::SessionEventWire as E;
    let wire = match ev {
        SessionEvent::EntryStarted { entry } => E::EntryStarted {
            entry: utf16_text(entry),
        },
        SessionEvent::StateChanged { from, to } => E::StateChanged {
            from: session_state_code(*from),
            to: session_state_code(*to),
        },
        SessionEvent::DefaultTitle => E::DefaultTitle,
        SessionEvent::NewGameSelected => E::NewGameSelected,
        SessionEvent::LoadGameRequested => E::LoadGameRequested,
        SessionEvent::InputConsumed(input) => E::InputConsumed {
            input: session_input_to_wire(input),
        },
        SessionEvent::BudgetExhausted { executed } => E::BudgetExhausted {
            executed: *executed,
        },
        SessionEvent::Finished { value } => E::Finished {
            has_value: value.is_some() as u8,
            value: value.unwrap_or(0),
        },
        SessionEvent::Aborted => E::Aborted,
        SessionEvent::Fault { message } => E::Fault {
            message: utf16_text(message),
        },
        SessionEvent::InputWait {
            spec,
            macro_enabled,
            prefill,
        } => E::InputWait {
            spec: wait_spec_to_wire(spec),
            macro_enabled: *macro_enabled as u8,
            has_prefill: prefill.is_some() as u8,
            prefill: prefill
                .as_ref()
                .map(|e| e.units().to_vec())
                .unwrap_or_default(),
        },
        SessionEvent::SlotSaved {
            slot,
            bytes,
            backup_path,
        } => E::SlotSaved {
            slot: *slot,
            bytes: *bytes as u64,
            has_backup: backup_path.is_some() as u8,
            backup_path: backup_path
                .as_ref()
                .map(|s| utf16_text(s))
                .unwrap_or_default(),
        },
        SessionEvent::SlotLoaded {
            slot,
            unique_code,
            script_version,
            applied,
        } => E::SlotLoaded {
            slot: *slot,
            unique_code: *unique_code,
            script_version: *script_version,
            applied: *applied as u64,
        },
        SessionEvent::SnapshotSaved { slot, path, bytes } => E::SnapshotSaved {
            slot: *slot,
            path: utf16_text(path),
            bytes: *bytes,
        },
        SessionEvent::SnapshotRestored {
            slot,
            state,
            wait,
            kernel_rng_restored,
            host_rng_restored,
            config_restored,
        } => {
            let (wait_kind, wait_until_ms) = match wait {
                None => (0, 0),
                Some(w) => wait_kind_code(*w),
            };
            E::SnapshotRestored {
                slot: *slot,
                state: session_state_code(*state),
                has_wait: wait.is_some() as u8,
                wait_kind,
                wait_until_ms,
                kernel_rng: *kernel_rng_restored as u8,
                host_rng: *host_rng_restored as u8,
                config_restored: *config_restored as u8,
            }
        }
    };
    Some(wire)
}

/// session 层输入联合 → wire [`w::SessionInputWire`]（事件方向；与请求方向 [`build_vm_input`] 反向）。
fn session_input_to_wire(input: &SessionInputEvent) -> w::SessionInputWire {
    match input {
        SessionInputEvent::Line(s) => w::SessionInputWire::Line {
            text: utf16_text(s),
        },
        SessionInputEvent::Choice(n) => w::SessionInputWire::Choice { value: *n },
        SessionInputEvent::Cancel => w::SessionInputWire::Cancel,
        SessionInputEvent::Vm(vm) => w::SessionInputWire::Vm {
            vm: vm_input_to_wire(vm),
        },
    }
}

/// `rusera-vm-input` 富事件 → wire [`w::VmInputWire`]；判别码与请求方向 `build_vm_input` 对齐。
fn vm_input_to_wire(ev: &VmInputEvent) -> w::VmInputWire {
    match ev {
        VmInputEvent::Key(k) => w::VmInputWire::Key {
            key: u32::from(k.key.code()),
            modifiers: encode_modifiers(k.modifiers),
            state: match k.state {
                VmElementState::Pressed => 0,
                VmElementState::Released => 1,
            },
            repeat: k.repeat as u8,
            text: k.text.clone(),
        },
        VmInputEvent::PointerMoved { x, y } => w::VmInputWire::PointerMoved { x: *x, y: *y },
        VmInputEvent::MouseInput { state, button } => {
            let (button, button_code) = mouse_button_to_wire(*button);
            w::VmInputWire::MouseInput {
                state: match state {
                    VmElementState::Pressed => 0,
                    VmElementState::Released => 1,
                },
                button,
                button_code,
            }
        }
        VmInputEvent::Wheel {
            delta_x,
            delta_y,
            unit,
        } => w::VmInputWire::Wheel {
            delta_x: *delta_x,
            delta_y: *delta_y,
            unit: match unit {
                WheelUnit::Line => 0,
                WheelUnit::Pixel => 1,
            },
        },
        VmInputEvent::Resized { width, height } => w::VmInputWire::Resized {
            width: *width,
            height: *height,
        },
        VmInputEvent::ImeCommit { text } => w::VmInputWire::ImeCommit { text: text.clone() },
        VmInputEvent::Focused(focused) => w::VmInputWire::Focused {
            focused: *focused as u8,
        },
        VmInputEvent::Touch { phase, id, x, y } => w::VmInputWire::Touch {
            phase: match phase {
                TouchPhase::Started => 0,
                TouchPhase::Moved => 1,
                TouchPhase::Ended => 2,
                TouchPhase::Cancelled => 3,
            },
            id: *id,
            x: *x,
            y: *y,
        },
    }
}

/// 鼠标按钮域值 → `(button 判别码, button_code)`；唯一出站映射。
fn mouse_button_to_wire(button: MouseButton) -> (u8, u16) {
    match button {
        MouseButton::Left => (0, 0),
        MouseButton::Right => (1, 0),
        MouseButton::Middle => (2, 0),
        MouseButton::Back => (3, 0),
        MouseButton::Forward => (4, 0),
        MouseButton::Other(code) => (5, code),
    }
}

/// `(button 判别码, button_code)` → 鼠标按钮域值；唯一入站映射，与出站严格互逆。
fn mouse_button_from_wire(button: u8, code: u16) -> Result<MouseButton, &'static str> {
    match button {
        0 => Ok(MouseButton::Left),
        1 => Ok(MouseButton::Right),
        2 => Ok(MouseButton::Middle),
        3 => Ok(MouseButton::Back),
        4 => Ok(MouseButton::Forward),
        5 => Ok(MouseButton::Other(code)),
        _ => Err("mouse button must be 0..=5"),
    }
}

/// 修饰键三位 → 位掩码（bit0 Shift / bit1 Control / bit2 Alt），与 `build_vm_input` 反向。
fn encode_modifiers(m: VmModifiers) -> u8 {
    let mut bits = 0u8;
    if m.shift {
        bits |= 1;
    }
    if m.control {
        bits |= 2;
    }
    if m.alt {
        bits |= 4;
    }
    bits
}

fn map_session_error(h: &mut RuseraKernel, e: SessionError) -> DispatchResult {
    // 与 exec 轨 `map_call_error` 对齐：中止 → STATUS_ABORTED；OOM → STATUS_OOM + 栈格式化预算明细；
    // 适配/装载失败归 LOAD_ERROR；其余脚本/状态忙归 SCRIPT_ERROR。
    if let Some(erb) = e.erb() {
        match erb {
            ErbError::Aborted => return DispatchResult::fail(STATUS_ABORTED),
            ErbError::Exec { kind, .. } if matches!(kind, ExecErrorKind::OutOfMemory) => {
                let rep = h
                    .runtime
                    .session
                    .as_ref()
                    .and_then(|s| s.oom_report())
                    .or_else(|| h.runtime.loaded.as_ref().and_then(|l| l.exec.oom_report()))
                    .map(|r| (r.class, r.requested, r.committed, r.limit));
                match rep {
                    Some((class, requested, committed, limit)) => h.set_error_fmt(format_args!(
                        "class={} requested={} committed={} limit={}",
                        class, requested, committed, limit
                    )),
                    None => h.set_error_fmt(format_args!("{}", erb.display_text())),
                }
                return DispatchResult::fail(STATUS_OOM);
            }
            _ => {}
        }
    }
    let status = match &e {
        SessionError::Adapter(_) => STATUS_LOAD_ERROR,
        _ => STATUS_SCRIPT_ERROR,
    };
    h.set_error_fmt(format_args!("session: {}", e));
    DispatchResult::fail(status)
}

/// 会话状态机 → wire `SessionStateReply`（纯数据映射；wire 不依赖 session crate）。
fn session_state_reply(sess: &SessionHandle, report: Option<&TickReport>) -> w::SessionStateReply {
    let state = session_state_code(sess.state());
    let wait_kind = sess.waiting().map_or(0, |w| wait_kind_code(w).0);
    let returned = report.and_then(|r| r.returned);
    let budget = report.map(|r| r.budget_exhausted).unwrap_or(false);
    let aborted = report.map(|r| r.aborted).unwrap_or(false);
    let yield_kind = if returned.is_some() {
        w::YIELD_RETURNED
    } else if budget {
        w::YIELD_BUDGET_EXHAUSTED
    } else if aborted {
        w::YIELD_ABORTED
    } else {
        0
    };
    let (finished_value, has_value) = match returned {
        Some(v) => (v, 1u8),
        None => match sess.finished_value() {
            Some(v) => (v, 1u8),
            None => (0, 0u8),
        },
    };
    w::SessionStateReply {
        state,
        wait_kind,
        yield_kind,
        executed: sess.total_executed(),
        console_seq: sess.console_cursor(),
        finished_value,
        has_value,
        budget_exhausted: budget as u8,
        wait_gen: sess.wait_gen(),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_session_boot_spec(
    erbc_dir: PathBuf,
    game_root: PathBuf,
    write_root: Option<PathBuf>,
    entry: String,
    max_instructions: u64,
    client_columns: i32,
    flags: u32,
    config_overrides: Vec<(String, String)>,
) -> rusera_vm_session::SessionBootSpec {
    rusera_vm_session::SessionBootSpec {
        erbc_dir,
        game_root,
        write_root,
        entry,
        use_erd: None,
        max_instructions,
        continue_on_gap: false,
        client_columns,
        max_lines: DEFAULT_MAX_LINES,
        raw_html_delta: false,
        rand_seed: None,
        fixed_clock_ms: None,
        start_ms: 0,
        no_save_global: flags & 1 != 0,
        install_title_save_binding: flags & 2 == 0,
        title_load_slot: 0,
        headless_game_menu_slot: None,
        config_overrides,
    }
}

fn session_load(h: &mut RuseraKernel, a: &w::SessionLoad) -> DispatchResult {
    let configured_window = h.window_max_blocks;
    if configured_window != 0 {
        h.set_error_fmt(format_args!(
            "SessionLoad: window_max_blocks={} is not supported by session track",
            configured_window
        ));
        return DispatchResult::fail(STATUS_INVALID_ARG);
    }
    let erbc_path = PathBuf::from(
        match request_text_or_fail(h, &a.erbc, "session load erbc path") {
            Ok(v) => v,
            Err(r) => return r,
        },
    );
    let configured_game_root = match h.game_root.as_deref().filter(|r| !r.is_empty()) {
        Some(u) => match decode_request_text(u, "session load game_root") {
            Ok(v) => Some(PathBuf::from(v)),
            Err(e) => {
                h.set_error_fmt(format_args!("{e}"));
                return DispatchResult::fail(STATUS_INVALID_ARG);
            }
        },
        None => None,
    };
    // 魔数只读首 4 字节：program.erbc 可达数百 MB，严禁 std::fs::read 整读进内存。
    let magic = h.host_fs.read_magic4(&erbc_path);

    if magic.as_ref() == Some(b"ERBC") {
        let meta_path = match request_text_or_fail(h, &a.meta, "session load meta path") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let stmt_path = match request_text_or_fail(h, &a.stmt_idx, "session load stmt_idx path") {
            Ok(v) => v,
            Err(r) => return r,
        };
        if meta_path.is_empty() || stmt_path.is_empty() {
            h.set_error_fmt(format_args!(
                "SessionLoad: erbc requires program.meta and program.stmt.idx paths"
            ));
            return DispatchResult::fail(STATUS_LOAD_ERROR);
        }
        let resolved =
            match h
                .host_fs
                .resolve_erbc_paths(&erbc_path.to_string_lossy(), &meta_path, &stmt_path)
            {
                Ok(v) => v,
                Err(msg) => {
                    h.set_error_fmt(format_args!("SessionLoad: {msg}"));
                    return DispatchResult::fail(STATUS_LOAD_ERROR);
                }
            };
        let Some(game_root) = configured_game_root.clone() else {
            h.set_error_fmt(format_args!(
                "SessionLoad: erbc production load requires non-empty KernelConfig.game_root"
            ));
            return DispatchResult::fail(STATUS_LOAD_ERROR);
        };
        let erbc_dir = resolved
            .erbc
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let entry = match request_text_or_fail(h, &a.entry, "session load erbc entry") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let write_root = if a.write_root.is_empty() {
            None
        } else {
            Some(PathBuf::from(
                match request_text_or_fail(h, &a.write_root, "session load write_root") {
                    Ok(v) => v,
                    Err(r) => return r,
                },
            ))
        };
        let client_columns: i32 = if a.client_columns <= 0 {
            DEFAULT_CLIENT_COLUMNS
        } else {
            a.client_columns
        };
        let mut overrides = Vec::new();
        for (k, v) in &a.config_overrides {
            let k = match request_text_or_fail(h, k, "session load config key") {
                Ok(v) => v,
                Err(r) => return r,
            };
            let v = match request_text_or_fail(h, v, "session load config value") {
                Ok(v) => v,
                Err(r) => return r,
            };
            overrides.push((k, v));
        }
        let spec = build_session_boot_spec(
            erbc_dir,
            game_root,
            write_root,
            if entry.is_empty() {
                "SYSTEM_TITLE".to_string()
            } else {
                entry
            },
            if a.max_instructions == 0 {
                DEFAULT_SESSION_MAX_INSTRUCTIONS
            } else {
                a.max_instructions
            },
            client_columns,
            a.flags,
            overrides,
        );
        return match spec.open_erbc_with_paths(&resolved.erbc, &resolved.meta, &resolved.stmt_idx) {
            Ok(booted) => {
                let mut rt = boxed_session(booted.session);
                finish_session_open(h, &mut rt);
                h.runtime.session = Some(rt);
                DispatchResult::ok(w::Reply::SessionState(session_state_reply(
                    h.runtime.session.as_ref().unwrap(),
                    None,
                )))
            }
            Err(err) => {
                h.set_error_fmt(format_args!("SessionLoad erbc boot failed: {err}"));
                DispatchResult::fail(STATUS_LOAD_ERROR)
            }
        };
    }

    if !a.meta.is_empty() || !a.stmt_idx.is_empty() {
        h.set_error_fmt(format_args!(
            "SessionLoad: ERIM image does not consume meta/stmt_idx; leave both empty"
        ));
        return DispatchResult::fail(STATUS_INVALID_ARG);
    }

    // ERIM 内存镜像路径（测试/合成最小程序）。
    let bytes = match h.host_fs.read_file(&erbc_path) {
        Ok(b) => b,
        Err(err) => {
            h.set_error_fmt(format_args!(
                "SessionLoad read {}: {err}",
                erbc_path.display()
            ));
            return DispatchResult::fail(STATUS_LOAD_ERROR);
        }
    };
    let program = match ProgramBuilder::decode(&bytes) {
        Ok(p) => p,
        Err(err) => {
            h.set_error_fmt(format_args!(
                "SessionLoad decode program.erbc failed: {err}"
            ));
            return DispatchResult::fail(STATUS_LOAD_ERROR);
        }
    };
    let image = program;
    let entry = match request_text_or_fail(h, &a.entry, "session load entry") {
        Ok(v) => v,
        Err(r) => return r,
    };
    let max_instructions = if a.max_instructions == 0 {
        DEFAULT_SESSION_MAX_INSTRUCTIONS
    } else {
        a.max_instructions
    };
    let game_root_path = configured_game_root;
    let has_game_root = game_root_path.is_some();
    if has_game_root {
        let write_root = if a.write_root.is_empty() {
            None
        } else {
            Some(PathBuf::from(
                match request_text_or_fail(h, &a.write_root, "session load write_root") {
                    Ok(v) => v,
                    Err(r) => return r,
                },
            ))
        };
        let mut overrides = Vec::new();
        for (k, v) in &a.config_overrides {
            let k = match request_text_or_fail(h, k, "session load config key") {
                Ok(v) => v,
                Err(r) => return r,
            };
            let v = match request_text_or_fail(h, v, "session load config value") {
                Ok(v) => v,
                Err(r) => return r,
            };
            overrides.push((k, v));
        }
        let spec = build_session_boot_spec(
            PathBuf::new(),
            game_root_path.unwrap(),
            write_root,
            if entry.is_empty() {
                "SYSTEM_TITLE".to_string()
            } else {
                entry
            },
            max_instructions,
            if a.client_columns <= 0 {
                DEFAULT_CLIENT_COLUMNS
            } else {
                a.client_columns
            },
            a.flags,
            overrides,
        );
        return match spec.assemble_image(image) {
            Ok(booted) => {
                let mut rt = boxed_session(booted.session);
                finish_session_open(h, &mut rt);
                h.runtime.session = Some(rt);
                DispatchResult::ok(w::Reply::SessionState(session_state_reply(
                    h.runtime.session.as_ref().unwrap(),
                    None,
                )))
            }
            Err(err) => {
                h.set_error_fmt(format_args!("SessionLoad ERIM assemble failed: {err}"));
                DispatchResult::fail(STATUS_LOAD_ERROR)
            }
        };
    }
    let options = SessionOptions {
        max_instructions,
        entry: if entry.is_empty() {
            "SYSTEM_TITLE".to_string()
        } else {
            entry
        },
        ..SessionOptions::default()
    };
    match Session::from_image(image, options) {
        Ok(s) => {
            let mut rt = boxed_session(s);
            finish_session_open(h, &mut rt);
            h.runtime.session = Some(rt);
            DispatchResult::ok(w::Reply::SessionState(session_state_reply(
                h.runtime.session.as_ref().unwrap(),
                None,
            )))
        }
        Err(err) => {
            h.set_error_fmt(format_args!("SessionLoad ERIM failed: {err}"));
            DispatchResult::fail(STATUS_LOAD_ERROR)
        }
    }
}

/// Session 装载成功后的统一控制面接线：堆预算落到 session 内核、共享中止目标切到该内核的
/// `abort` 原子标志，并清空显示缓存。
fn finish_session_open(h: &mut RuseraKernel, rt: &mut SessionHandle) {
    rt.set_heap_limit(h.heap_limit);
    let abort_arc = rt.abort_arc();
    h.set_abort_target(abort_arc);
    h.display_cache = None;
    h.pending_wire_envelope = None;
}

fn wire_rgb(color: Option<i32>) -> i32 {
    color.map_or(-1, |c| c & 0x00FF_FFFF)
}

fn wire_style_flags(style: &rusera_vm_host::host_logic::console_sink::ConsoleStyleState) -> u8 {
    let mut flags = 0u8;
    if style.bold {
        flags |= w::display::STYLE_FLAG_BOLD;
    }
    if style.italic {
        flags |= w::display::STYLE_FLAG_ITALIC;
    }
    if style.strike {
        flags |= w::display::STYLE_FLAG_STRIKE;
    }
    if style.underline {
        flags |= w::display::STYLE_FLAG_UNDERLINE;
    }
    flags
}

fn wire_rgb_value(color: i32) -> i32 {
    color & 0x00FF_FFFF
}

fn wire_deadline(now_ms: u64, timeout_ms: u64) -> u64 {
    now_ms.saturating_add(timeout_ms)
}

fn cached_lines_equal(cached: &[CachedDisplayLine], current: &[CachedDisplayLine]) -> bool {
    cached == current
}

/// `ConsoleDisplayLine` → wire 显示行（`SESSION_DISPLAY` 回复的行块，含按钮 `text_start/text_end` 透传）。
fn display_line_to_wire(
    l: &rusera_vm_host::host_logic::console_model::ConsoleDisplayLine,
) -> w::DisplayLineWire {
    use rusera_vm_host::host_logic::console_model::{ButtonValue, LineAlign, SegmentKind};
    let alignment = match l.alignment {
        LineAlign::Left => 0,
        LineAlign::Center => 1,
        LineAlign::Right => 2,
    };
    let flags = (l.is_line_end as u16)
        | ((l.is_logical_line as u16) << 1)
        | ((l.is_temporary as u16) << 2)
        | ((l.no_break as u16) << 3);
    let segments = l
        .segments
        .iter()
        .map(|s| w::DisplaySegmentWire {
            text: utf16_text(&s.text),
            fore_color: wire_rgb_value(s.fore_color),
            style_mask: s.style_mask,
            font_name: utf16_text(&s.font_name),
            kind: match s.kind {
                SegmentKind::Text => 0,
                SegmentKind::Button => 1,
                SegmentKind::Plain => 2,
                SegmentKind::Html => 3,
                SegmentKind::Error => 4,
            },
            html_option: s.html_option as u8,
        })
        .collect();
    let buttons = l
        .buttons
        .iter()
        .map(|b| {
            let (value_kind, int_value, str_value) = match &b.value {
                ButtonValue::Int(v) => (0, *v, Vec::new()),
                ButtonValue::Str(s) => (1, 0, utf16_text(s)),
            };
            w::DisplayButtonWire {
                start_col: b.start_col,
                end_col: b.end_col,
                value_kind,
                int_value,
                str_value,
                label: utf16_text(&b.label),
                generation: b.generation,
                group_id: b.group_id,
                color_rgb: wire_rgb(b.color_rgb),
                text_start: b.text_start,
                text_end: b.text_end,
            }
        })
        .collect();
    let images = l
        .images
        .iter()
        .map(|im| {
            let mut px = 0u8;
            if im.w_is_px {
                px |= 1;
            }
            if im.h_is_px {
                px |= 2;
            }
            if im.y_is_px {
                px |= 4;
            }
            w::DisplayImageWire {
                src: utf16_text(&im.src),
                flags: px,
                x: im.x,
                y: im.y,
                w: im.w,
                h: im.h,
                alt: utf16_text(&im.alt),
            }
        })
        .collect();
    w::DisplayLineWire {
        flags,
        alignment,
        back_color: wire_rgb(l.back_color),
        serial: l.serial,
        segments,
        buttons,
        images,
    }
}

fn session_display(h: &mut RuseraKernel) -> DispatchResult {
    use rusera_vm_host::host_logic::console_model::{ButtonValue, LineAlign};
    let Some(sess) = h.runtime.session.as_mut() else {
        return DispatchResult::fail(STATUS_NOT_OPEN);
    };
    let st = session_state_reply(sess, None);
    let text_box_str = sess.text_box_text();
    let sink = sess.host().console().line_sink();
    let style = sink.style();

    // 帧门开（Normal / 输入等待直通）：发当前活表 + 在途续行；帧门关（REDRAW 0 冻结段）：
    // 只发帧门已发布快照 published（与 Kotlin publishedLines 快照口径一致），绝不外发
    // CLEARLINE 后的半页活表与在途 pending（C# EmueraConsole.cs:1805-1806）。
    let gate_open = sink.frame_gate().is_open();
    let lines_src = if gate_open {
        sink.lines_slice()
    } else {
        sink.published_slice()
    };
    let options_src = sink.options_slice();
    let pending_src = if gate_open {
        sink.pending_line()
            .filter(|p| !p.segments.is_empty() || !p.images.is_empty() || !p.buttons.is_empty())
    } else {
        None
    };

    let style_flags = wire_style_flags(style);
    let alignment = match style.alignment {
        LineAlign::Left => 0,
        LineAlign::Center => 1,
        LineAlign::Right => 2,
    };
    let (finished_value, has_value) = match sess.finished_value() {
        Some(v) => (v, 1),
        None => (0, 0),
    };

    let mut wait_until_ms = match sess.waiting() {
        Some(WaitKind::Time { until_ms }) => until_ms,
        _ => 0,
    };
    let mut input_kind = w::display::INPUT_KIND_NONE;
    let mut input_flags = if sess.input_macro_enabled() { 1u8 } else { 0u8 };
    let mut input_timeout_ms = 0u64;
    let mut input_def = 0i64;
    if sess.state() == SessionState::WaitInput && matches!(sess.waiting(), Some(WaitKind::Input)) {
        if let Some(spec) = sess.wait_spec() {
            match spec {
                WaitSpec::AnyKey | WaitSpec::TimedAnyKey { .. } => {
                    input_kind = w::display::INPUT_KIND_ANY_KEY;
                }
                WaitSpec::EnterKey { stop_mes_skip } => {
                    input_kind = w::display::INPUT_KIND_ANY_KEY;
                    if *stop_mes_skip {
                        input_flags |= w::display::INPUT_FLAG_STOP_MES_SKIP;
                    }
                }
                WaitSpec::Number { .. } => {
                    input_kind = w::display::INPUT_KIND_INT;
                    input_flags |= w::display::INPUT_FLAG_HAS_DEF;
                    input_def = sess.wait_default_int();
                }
                WaitSpec::Text { .. } => {
                    input_kind = w::display::INPUT_KIND_STR;
                    input_flags |= w::display::INPUT_FLAG_HAS_DEF;
                }
                WaitSpec::WaitKey | WaitSpec::TimedWaitKey { .. } | WaitSpec::Click { .. } => {
                    input_kind = w::display::INPUT_KIND_KEY;
                }
                WaitSpec::Void { .. } => {}
            }
            input_timeout_ms = match spec {
                WaitSpec::Text { timeout_ms, .. }
                | WaitSpec::Number { timeout_ms, .. }
                | WaitSpec::TimedAnyKey { timeout_ms }
                | WaitSpec::Void { timeout_ms }
                | WaitSpec::TimedWaitKey { timeout_ms } => *timeout_ms,
                _ => 0,
            };
            if input_timeout_ms > 0 {
                wait_until_ms = wire_deadline(sess.now_clock_ms(), input_timeout_ms);
            }
        }
    }

    let generation = sink.current_button_generation();
    let deleted_lines = sink.deleted_lines() as u64;
    let width = sink.width();
    let style_flags_final = style_flags;
    let fore_color = wire_rgb(style.fore);
    let back_color = wire_rgb(style.back);

    // 精确命中检查（零 Vec 分配）：全部字段逐一相等才复用编码字节。
    if let Some(c) = h.display_cache.as_ref() {
        if cached_lines_equal(&c.lines, lines_src)
            && c.text_box_text == text_box_str
            && c.deleted_lines == deleted_lines
            && c.pending.as_ref() == pending_src
            && c.options.as_slice() == options_src
            && c.style == *style
            && c.generation == generation
            && c.width == width
            && c.state == st.state
            && c.wait_kind == st.wait_kind
            && c.has_value == has_value
            && c.finished_value == finished_value
            && c.executed == st.executed
            && c.input_kind == input_kind
            && c.input_flags == input_flags
            && c.input_timeout_ms == input_timeout_ms
            && c.input_def == input_def
            && c.wait_until_ms == wait_until_ms
        {
            let bytes = c.encoded_env.copy_to_vec();
            h.pending_wire_envelope = Some(bytes);
            return DispatchResult {
                status: STATUS_OK,
                reply: None,
            };
        }
    }

    // 未命中：借用切片构建 wire 行（不调用 sink.lines() 深克隆整表）。
    let mut lines: Vec<w::DisplayLineWire> = lines_src.iter().map(display_line_to_wire).collect();
    if let Some(p) = pending_src {
        lines.push(display_line_to_wire(p));
    }
    let options: Vec<w::DisplayOptionWire> = options_src
        .iter()
        .map(|o| {
            let (value_kind, int_value, str_value) = match &o.value {
                ButtonValue::Int(v) => (0, *v, Vec::new()),
                ButtonValue::Str(s) => (1, 0, utf16_text(s)),
            };
            w::DisplayOptionWire {
                label: utf16_text(&o.label),
                value_kind,
                int_value,
                str_value,
                generation: o.generation,
                group_id: o.group_id,
                color_rgb: wire_rgb(o.color_rgb),
            }
        })
        .collect();

    let reply = w::SessionDisplayReply {
        state: st.state,
        wait_kind: st.wait_kind,
        has_value,
        style_flags: style_flags_final,
        alignment,
        fore_color,
        back_color,
        client_width: width,
        wait_until_ms,
        executed: st.executed,
        finished_value,
        deleted_lines,
        generation,
        font_name: utf16_text(&style.font_name),
        lines,
        options,
        input_kind,
        input_flags,
        input_timeout_ms,
        input_def,
        text_box: utf16_text(&text_box_str),
    };
    let env = match envelope_for(DispatchResult::ok(w::Reply::Display(reply))) {
        Ok(env) => env,
        Err(e) => {
            let status = e.status_code();
            h.set_error_fmt(format_args!("display: encode reply envelope failed: {e}"));
            return DispatchResult::fail(status);
        }
    };
    let mut encoded_env = w::PageBuf::default();
    match env.encode_into(&mut encoded_env) {
        Ok(()) => {
            let bytes = encoded_env.copy_to_vec();
            h.display_cache = Some(DisplayCache {
                encoded_env,
                text_box_text: text_box_str,
                lines: lines_src.to_vec(),
                deleted_lines,
                pending: pending_src.cloned(),
                options: options_src.to_vec(),
                style: style.clone(),
                generation,
                width,
                state: st.state,
                wait_kind: st.wait_kind,
                has_value,
                finished_value,
                executed: st.executed,
                input_kind,
                input_flags,
                input_timeout_ms,
                input_def,
                wait_until_ms,
            });
            h.pending_wire_envelope = Some(bytes);
            DispatchResult {
                status: STATUS_OK,
                reply: None,
            }
        }
        Err(e) => {
            let status = e.status_code();
            h.set_error_fmt(format_args!("display: encode reply failed: {e}"));
            DispatchResult::fail(status)
        }
    }
}

fn session_state_only(h: &mut RuseraKernel) -> DispatchResult {
    match h.runtime.session.as_ref() {
        Some(sess) => DispatchResult::ok(w::Reply::SessionState(session_state_reply(sess, None))),
        None => DispatchResult::fail(STATUS_NOT_OPEN),
    }
}

fn session_tick(h: &mut RuseraKernel, s: &w::Step) -> DispatchResult {
    let Some(sess) = h.runtime.session.as_mut() else {
        h.set_error_fmt(format_args!("session: not open (OP_SESSION_LOAD first)"));
        return DispatchResult::fail(STATUS_NOT_OPEN);
    };
    // 会话预算在 OP_SESSION_LOAD 的 SessionOptions 固定；tick 载荷的 max_instructions 预留
    // （Session::tick 内部读 options.max_instructions），now_ms 驱动等待状态机时钟。
    match sess.tick(s.now_ms) {
        Ok(report) => {
            let reply = session_state_reply(sess, Some(&report));
            DispatchResult::ok(w::Reply::SessionState(reply))
        }
        Err(e) => map_session_error(h, e),
    }
}

fn session_input(h: &mut RuseraKernel, i: &w::SessionInput) -> DispatchResult {
    let Some(sess) = h.runtime.session.as_mut() else {
        h.set_error_fmt(format_args!("session: not open (OP_SESSION_LOAD first)"));
        return DispatchResult::fail(STATUS_NOT_OPEN);
    };
    let event = match i.kind {
        0 => {
            let text = match decode_request_text(&i.text, "session input") {
                Ok(s) => s,
                Err(e) => {
                    h.set_error_fmt(format_args!("{e}"));
                    return DispatchResult::fail(STATUS_INVALID_ARG);
                }
            };
            if sess.waiting() == Some(rusera_vm_session::WaitKind::OpeningMenu) {
                let trimmed = text.trim();
                let choice = trimmed.parse::<i64>().unwrap_or(i.int_value);
                SessionInputEvent::Choice(choice)
            } else {
                SessionInputEvent::Line(text)
            }
        }
        1 => SessionInputEvent::Choice(i.int_value),
        2 => SessionInputEvent::Cancel,
        other => {
            h.set_error_fmt(format_args!("session: unknown input kind {}", other));
            return DispatchResult::fail(STATUS_INVALID_ARG);
        }
    };
    // 输入入本地队列，下一次 OP_SESSION_TICK 由 Session 等待状态机消费（now_ms 随 tick 传入）。
    sess.submit_input(event);
    let reply = session_state_reply(sess, None);
    DispatchResult::ok(w::Reply::SessionState(reply))
}

fn session_console(h: &mut RuseraKernel, since_seq: u64) -> DispatchResult {
    let Some(sess) = h.runtime.session.as_mut() else {
        h.set_error_fmt(format_args!("session: not open (OP_SESSION_LOAD first)"));
        return DispatchResult::fail(STATUS_NOT_OPEN);
    };
    let delta = sess.console_delta(since_seq);
    DispatchResult::ok(w::Reply::Console(exec_console_to_wire(&delta)))
}

fn session_abort(h: &mut RuseraKernel) -> DispatchResult {
    if let Some(sess) = h.runtime.session.as_ref() {
        sess.request_abort();
    }
    DispatchResult::ok(w::Reply::Empty)
}

fn session_config(h: &mut RuseraKernel, c: &w::SessionConfig) -> DispatchResult {
    let Some(sess) = h.runtime.session.as_mut() else {
        h.set_error_fmt(format_args!("session: not open (OP_SESSION_LOAD first)"));
        return DispatchResult::fail(STATUS_NOT_OPEN);
    };
    let key = match decode_request_text(&c.key, "session config key") {
        Ok(s) => s,
        Err(e) => {
            h.set_error_fmt(format_args!("{e}"));
            return DispatchResult::fail(STATUS_INVALID_ARG);
        }
    };
    let value = match decode_request_text(&c.value, "session config value") {
        Ok(s) => s,
        Err(e) => {
            h.set_error_fmt(format_args!("{e}"));
            return DispatchResult::fail(STATUS_INVALID_ARG);
        }
    };
    sess.set_config_value(key, value);
    DispatchResult::ok(w::Reply::Empty)
}

fn session_text_box(h: &mut RuseraKernel, c: &w::SessionTextBox) -> DispatchResult {
    let Some(sess) = h.runtime.session.as_mut() else {
        h.set_error_fmt(format_args!("session: not open (OP_SESSION_LOAD first)"));
        return DispatchResult::fail(STATUS_NOT_OPEN);
    };
    let text = match decode_request_text(&c.text, "session text_box text") {
        Ok(v) => v,
        Err(e) => {
            h.set_error_fmt(format_args!("{e}"));
            return DispatchResult::fail(STATUS_INVALID_ARG);
        }
    };
    sess.set_text_box_text(&text);
    DispatchResult::ok(w::Reply::Empty)
}

fn session_input_value(h: &mut RuseraKernel, c: &w::SessionInputValue) -> DispatchResult {
    let Some(sess) = h.runtime.session.as_mut() else {
        h.set_error_fmt(format_args!("session: not open (OP_SESSION_LOAD first)"));
        return DispatchResult::fail(STATUS_NOT_OPEN);
    };
    let r = match c.kind {
        w::INPUT_VALUE_PRIMITIVE => match c.pointer {
            Some(p) => sess.submit_cbg_button(
                c.value,
                p.client_x,
                p.client_y_from_top,
                p.client_height_px,
                p.mouse_button_bits,
            ),
            None => sess.submit_primitive_value(c.value),
        },
        w::INPUT_VALUE_MAPPED_COLOR => match c.pointer {
            Some(p) => sess.submit_mapped_color_with_pointer(
                c.value,
                p.client_x,
                p.client_y_from_top,
                p.client_height_px,
                p.mouse_button_bits,
            ),
            None => sess.submit_mapped_color(c.value),
        },
        other => {
            h.set_error_fmt(format_args!("unknown SessionInputValue kind={other}"));
            return DispatchResult::fail(STATUS_INVALID_ARG);
        }
    };
    match r {
        Ok(_) => DispatchResult::ok(w::Reply::SessionState(session_state_reply(sess, None))),
        Err(e) => map_session_error(h, e),
    }
}

fn session_call(h: &mut RuseraKernel, c: &w::CallFunction) -> DispatchResult {
    let Some(sess) = h.runtime.session.as_mut() else {
        h.set_error_fmt(format_args!("session: not open (OP_SESSION_LOAD first)"));
        return DispatchResult::fail(STATUS_NOT_OPEN);
    };
    let name = match decode_request_text(&c.name, "session call name") {
        Ok(v) => v,
        Err(e) => {
            h.set_error_fmt(format_args!("{e}"));
            return DispatchResult::fail(STATUS_INVALID_ARG);
        }
    };
    match sess.call_function(&name, c.now_ms) {
        Ok(report) => {
            let reply = session_state_reply(sess, Some(&report));
            DispatchResult::ok(w::Reply::SessionState(reply))
        }
        Err(e) => map_session_error(h, e),
    }
}

fn session_save_snapshot(h: &mut RuseraKernel, c: &w::SessionSaveSnapshot) -> DispatchResult {
    let Some(sess) = h.runtime.session.as_mut() else {
        h.set_error_fmt(format_args!("session: not open (OP_SESSION_LOAD first)"));
        return DispatchResult::fail(STATUS_NOT_OPEN);
    };
    let path = PathBuf::from(match decode_request_text(&c.path, "session save path") {
        Ok(v) => v,
        Err(e) => {
            h.set_error_fmt(format_args!("{e}"));
            return DispatchResult::fail(STATUS_INVALID_ARG);
        }
    });
    // 目录布局由注入 HostFs 决定；kernel 只传快照路径与快照字节。
    let mut port = match h.host_fs.create_snapshot_port(&path) {
        Ok(p) => p,
        Err(msg) => {
            h.set_error_fmt(format_args!("session save port: {msg}"));
            return DispatchResult::fail(STATUS_LOAD_ERROR);
        }
    };
    let mut backup = match h.host_fs.create_snapshot_backup_port(&path) {
        Ok(b) => b,
        Err(msg) => {
            h.set_error_fmt(format_args!("session save backup port: {msg}"));
            return DispatchResult::fail(STATUS_LOAD_ERROR);
        }
    };
    // wire 用无符号编码；save 域 GameBaseData/SaveMeta 为 i64（游戏码/版本均为正整数）。
    let game_base = GameBaseData::new(c.unique_code as i64, c.script_version as i64)
        .with_version_defined(Some(true));
    let meta = SaveMeta {
        unique_code: c.unique_code as i64,
        script_version: c.script_version as i64,
        description: match decode_request_text(&c.description, "session save description") {
            Ok(v) => v,
            Err(e) => {
                h.set_error_fmt(format_args!("{e}"));
                return DispatchResult::fail(STATUS_INVALID_ARG);
            }
        },
    };
    let command = SessionCommand::SaveSnapshot {
        path: &path,
        slot: c.slot,
        port: port.as_mut(),
        backup: Some(backup.as_mut()),
        game_base,
        meta,
        options: BridgeOptions::default(),
        compress: c.compress != 0,
    };
    match sess.handle_command(command) {
        Ok(SessionCommandOutcome::SnapshotSaved(_bytes)) => DispatchResult::ok(w::Reply::Empty),
        Ok(_) => {
            h.set_error_fmt(format_args!("session save: unexpected command outcome"));
            DispatchResult::fail(STATUS_SCRIPT_ERROR)
        }
        Err(e) => map_save_error(h, e),
    }
}

fn session_restore_snapshot(h: &mut RuseraKernel, c: &w::SessionRestoreSnapshot) -> DispatchResult {
    let Some(sess) = h.runtime.session.as_mut() else {
        h.set_error_fmt(format_args!("session: not open (OP_SESSION_LOAD first)"));
        return DispatchResult::fail(STATUS_NOT_OPEN);
    };
    let path = PathBuf::from(match decode_request_text(&c.path, "session restore path") {
        Ok(v) => v,
        Err(e) => {
            h.set_error_fmt(format_args!("{e}"));
            return DispatchResult::fail(STATUS_INVALID_ARG);
        }
    });
    let mut port = match h.host_fs.create_snapshot_port(&path) {
        Ok(p) => p,
        Err(msg) => {
            h.set_error_fmt(format_args!("session restore port: {msg}"));
            return DispatchResult::fail(STATUS_LOAD_ERROR);
        }
    };
    let game_base = GameBaseData::new(c.unique_code as i64, c.script_version as i64)
        .with_version_defined(Some(true));
    let command = SessionCommand::RestoreSnapshot {
        path: &path,
        slot: c.slot,
        port: port.as_mut(),
        game_base,
    };
    match sess.handle_command(command) {
        Ok(SessionCommandOutcome::SnapshotRestored(_)) => DispatchResult::ok(w::Reply::Empty),
        Ok(_) => {
            h.set_error_fmt(format_args!("session restore: unexpected command outcome"));
            DispatchResult::fail(STATUS_SCRIPT_ERROR)
        }
        Err(e) => map_save_error(h, e),
    }
}

fn session_export_snapshot(h: &mut RuseraKernel) -> DispatchResult {
    let Some(sess) = h.runtime.session.as_mut() else {
        h.set_error_fmt(format_args!("session: not open (OP_SESSION_LOAD first)"));
        return DispatchResult::fail(STATUS_NOT_OPEN);
    };
    match sess.export_snapshot() {
        Ok(bytes) => DispatchResult::ok(w::Reply::SnapshotBlob(w::SnapshotBlob { bytes })),
        Err(e) => map_save_error(h, e),
    }
}

fn session_import_snapshot(h: &mut RuseraKernel, c: &w::SessionImportSnapshot) -> DispatchResult {
    let Some(sess) = h.runtime.session.as_mut() else {
        h.set_error_fmt(format_args!("session: not open (OP_SESSION_LOAD first)"));
        return DispatchResult::fail(STATUS_NOT_OPEN);
    };
    match sess.import_snapshot(&c.bytes) {
        Ok(()) => DispatchResult::ok(w::Reply::Empty),
        Err(e) => map_save_error(h, e),
    }
}

fn map_save_error(h: &mut RuseraKernel, e: SessionSaveError) -> DispatchResult {
    use rusera_vm_save::slot_service::SlotSaveError;
    let status = match &e {
        SessionSaveError::Io(_) | SessionSaveError::Port(_) | SessionSaveError::Write(_) => {
            STATUS_LOAD_ERROR
        }
        SessionSaveError::Snapshot(_) | SessionSaveError::RngLength { .. } => STATUS_LOAD_ERROR,
        SessionSaveError::Slot(slot) => match slot {
            SlotSaveError::Port(_)
            | SlotSaveError::Codec(_)
            | SlotSaveError::NotFound(_)
            | SlotSaveError::NotBinary
            | SlotSaveError::Backup(_) => STATUS_LOAD_ERROR,
            SlotSaveError::WrongFileType { .. }
            | SlotSaveError::UniqueCodeMismatch { .. }
            | SlotSaveError::VersionMismatch { .. } => STATUS_INVALID_ARG,
            SlotSaveError::Bridge(_) => STATUS_SCRIPT_ERROR,
        },
    };
    h.set_error_fmt(format_args!("{e}"));
    DispatchResult::fail(status)
}

fn session_save_slot(h: &mut RuseraKernel, c: &w::SessionSaveSlot) -> DispatchResult {
    let Some(sess) = h.runtime.session.as_mut() else {
        h.set_error_fmt(format_args!("session: not open (OP_SESSION_LOAD first)"));
        return DispatchResult::fail(STATUS_NOT_OPEN);
    };
    let root = PathBuf::from(match decode_request_text(&c.root, "session save root") {
        Ok(v) => v,
        Err(e) => {
            h.set_error_fmt(format_args!("{e}"));
            return DispatchResult::fail(STATUS_INVALID_ARG);
        }
    });
    let mut port = match h.host_fs.create_save_port(root.clone()) {
        Ok(p) => p,
        Err(msg) => {
            h.set_error_fmt(format_args!("session save_slot port: {msg}"));
            return DispatchResult::fail(STATUS_LOAD_ERROR);
        }
    };
    let mut backup = match h.host_fs.create_backup_port(root) {
        Ok(b) => b,
        Err(msg) => {
            h.set_error_fmt(format_args!("session save_slot backup port: {msg}"));
            return DispatchResult::fail(STATUS_LOAD_ERROR);
        }
    };
    let game_base = GameBaseData::new(c.unique_code as i64, c.script_version as i64)
        .with_version_defined(Some(true));
    let meta = SaveMeta {
        unique_code: c.unique_code as i64,
        script_version: c.script_version as i64,
        description: match decode_request_text(&c.description, "session save_slot description") {
            Ok(v) => v,
            Err(e) => {
                h.set_error_fmt(format_args!("{e}"));
                return DispatchResult::fail(STATUS_INVALID_ARG);
            }
        },
    };
    let command = SessionCommand::SaveToSlot {
        slot: c.slot,
        port: port.as_mut(),
        backup: Some(backup.as_mut()),
        game_base,
        meta,
        options: BridgeOptions::default(),
        compress: c.compress != 0,
    };
    match sess.handle_command(command) {
        Ok(SessionCommandOutcome::SlotSaved(_)) => DispatchResult::ok(w::Reply::Empty),
        Ok(_) => {
            h.set_error_fmt(format_args!(
                "session save slot: unexpected command outcome"
            ));
            DispatchResult::fail(STATUS_SCRIPT_ERROR)
        }
        Err(e) => map_save_error(h, e),
    }
}

fn session_load_slot(h: &mut RuseraKernel, c: &w::SessionLoadSlot) -> DispatchResult {
    let Some(sess) = h.runtime.session.as_mut() else {
        h.set_error_fmt(format_args!("session: not open (OP_SESSION_LOAD first)"));
        return DispatchResult::fail(STATUS_NOT_OPEN);
    };
    // text_mode：0=Classic6（None，走 save crate 默认段集），1=Float9；其余非法。
    let text_read_options = match c.text_mode {
        0 => None,
        1 => Some(TextReadOptions {
            segments: TextExtensionSegments::Float9,
            ..TextReadOptions::default()
        }),
        other => {
            h.set_error_fmt(format_args!(
                "session load slot: unsupported text_mode {other}"
            ));
            return DispatchResult::fail(STATUS_INVALID_ARG);
        }
    };
    let root = PathBuf::from(
        match decode_request_text(&c.root, "session load_slot root") {
            Ok(v) => v,
            Err(e) => {
                h.set_error_fmt(format_args!("{e}"));
                return DispatchResult::fail(STATUS_INVALID_ARG);
            }
        },
    );
    let mut port = match h.host_fs.create_save_port(root) {
        Ok(p) => p,
        Err(msg) => {
            h.set_error_fmt(format_args!("session load_slot port: {msg}"));
            return DispatchResult::fail(STATUS_LOAD_ERROR);
        }
    };
    let game_base = GameBaseData::new(c.unique_code as i64, c.script_version as i64)
        .with_version_defined(Some(true));
    let command = SessionCommand::LoadFromSlotWithTextOptions {
        slot: c.slot,
        port: port.as_mut(),
        game_base,
        text_read_options,
    };
    match sess.handle_command(command) {
        Ok(SessionCommandOutcome::SlotLoaded(_)) => DispatchResult::ok(w::Reply::Empty),
        Ok(_) => {
            h.set_error_fmt(format_args!(
                "session load slot: unexpected command outcome"
            ));
            DispatchResult::fail(STATUS_SCRIPT_ERROR)
        }
        Err(e) => map_save_error(h, e),
    }
}

fn session_feed_vm(h: &mut RuseraKernel, c: &w::SessionVmInput) -> DispatchResult {
    let Some(sess) = h.runtime.session.as_mut() else {
        h.set_error_fmt(format_args!("session: not open (OP_SESSION_LOAD first)"));
        return DispatchResult::fail(STATUS_NOT_OPEN);
    };
    let event = match build_vm_input(c) {
        Ok(ev) => ev,
        Err(msg) => {
            h.set_error_fmt(format_args!("session feed vm: {msg}"));
            return DispatchResult::fail(STATUS_INVALID_ARG);
        }
    };
    match sess.feed_vm_event(&event, c.now_ms) {
        Ok(report) => {
            let reply = session_state_reply(sess, Some(&report));
            DispatchResult::ok(w::Reply::SessionState(reply))
        }
        Err(e) => map_session_error(h, e),
    }
}

/// wire 归一输入标签联合 → `rusera-vm-input` 事件；非法枚举/键码返回 `Err`（不伪造事件）。
fn build_vm_input(c: &w::SessionVmInput) -> Result<VmInputEvent, &'static str> {
    match c.kind {
        w::VM_INPUT_KEY => {
            let key = VirtualKey::new(c.key as i32).ok_or("key code out of 0..=255")?;
            let state = match c.state {
                0 => VmElementState::Pressed,
                1 => VmElementState::Released,
                _ => return Err("key state must be 0 (pressed) or 1 (released)"),
            };
            let modifiers = VmModifiers {
                shift: c.modifiers & 1 != 0,
                control: c.modifiers & 2 != 0,
                alt: c.modifiers & 4 != 0,
            };
            Ok(VmInputEvent::Key(KeyEvent {
                key,
                modifiers,
                state,
                text: c.text.clone(),
                repeat: c.repeat != 0,
            }))
        }
        w::VM_INPUT_POINTER_MOVED => Ok(VmInputEvent::PointerMoved { x: c.x, y: c.y }),
        w::VM_INPUT_MOUSE => {
            let state = match c.state {
                0 => VmElementState::Pressed,
                1 => VmElementState::Released,
                _ => return Err("mouse state must be 0 or 1"),
            };
            let button = mouse_button_from_wire(c.button, c.button_code)?;
            Ok(VmInputEvent::MouseInput { state, button })
        }
        w::VM_INPUT_WHEEL => {
            let unit = match c.unit {
                0 => WheelUnit::Line,
                1 => WheelUnit::Pixel,
                _ => return Err("wheel unit must be 0 (line) or 1 (pixel)"),
            };
            Ok(VmInputEvent::Wheel {
                delta_x: c.delta_x,
                delta_y: c.delta_y,
                unit,
            })
        }
        w::VM_INPUT_TOUCH => {
            let phase = match c.state {
                0 => TouchPhase::Started,
                1 => TouchPhase::Moved,
                2 => TouchPhase::Ended,
                3 => TouchPhase::Cancelled,
                _ => return Err("touch phase must be 0..=3"),
            };
            Ok(VmInputEvent::Touch {
                phase,
                id: c.touch_id,
                x: c.x,
                y: c.y,
            })
        }
        w::VM_INPUT_RESIZED => Ok(VmInputEvent::Resized {
            width: c.width,
            height: c.height,
        }),
        w::VM_INPUT_IME_COMMIT => Ok(VmInputEvent::ImeCommit {
            text: c.text.clone(),
        }),
        w::VM_INPUT_FOCUSED => Ok(VmInputEvent::Focused(c.state != 0)),
        _ => Err("unknown vm input kind"),
    }
}

#[cfg(test)]
mod session_game_data_projection_tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    fn fixtures_erbc_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/kernel-m0/erbc-out")
    }

    fn write_temp_game_root(tag: &str, game_base_csv: &str, emuera_config: &str) -> PathBuf {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("rusera-ffi-r21-{tag}-{}-{seq}", std::process::id()));
        std::fs::create_dir_all(root.join("CSV")).expect("create CSV dir");
        std::fs::write(root.join("CSV/GameBase.csv"), game_base_csv).expect("write GameBase.csv");
        std::fs::write(root.join("emuera.config"), emuera_config).expect("write emuera.config");
        root
    }

    /// r21：ffi session 轨（ERBC）带 game_root 时，RuntimeBoot 装配的 CSV/config 投影必须
    /// 进 SessionOptions 并经 Session 注入 kernel（非默认空表）；与 desktop/realturn 同口径。
    /// 入口用夹具确定存在的 MAIN（投影断言与入口无关），避开开屏菜单入口的状态不确定性。
    #[test]
    fn session_track_projects_game_root_csv_and_config() {
        let erbc_dir = fixtures_erbc_dir();
        let erbc_path = erbc_dir.join("program.erbc");
        assert!(
            erbc_path.is_file(),
            "真实 kernel-m0 夹具缺失: {}",
            erbc_path.display()
        );
        let root = write_temp_game_root(
            "proj",
            "タイトル,PROBE_TITLE\nバージョン,777\n",
            "PROBE_CONFIG_KEY:PROBE_CONFIG_VALUE\n",
        );
        let spec = rusera_vm_session::SessionBootSpec {
            erbc_dir: erbc_dir.clone(),
            game_root: root.clone(),
            write_root: Some(root.join("write")),
            entry: "MAIN".to_string(),
            use_erd: None,
            max_instructions: 100_000,
            continue_on_gap: false,
            client_columns: 199,
            max_lines: DEFAULT_MAX_LINES,
            raw_html_delta: false,
            rand_seed: None,
            fixed_clock_ms: None,
            start_ms: 0,
            no_save_global: true,
            install_title_save_binding: false,
            title_load_slot: 0,
            headless_game_menu_slot: None,
            config_overrides: Vec::new(),
        };
        let booted = spec
            .open_erbc()
            .expect("SessionBootSpec::open_erbc 真实 erbc 装配成功");
        let config_map = booted.session.config_map();
        assert_eq!(
            config_map.get("PROBE_CONFIG_KEY").map(String::as_str),
            Some("PROBE_CONFIG_VALUE"),
            "session config_map 应含 game_root emuera.config 常量，实际 {config_map:?}"
        );
        let mut h = RuseraKernel::new(&w::KernelConfig::default());
        h.runtime.session = Some(boxed_session(booted.session));
        let r = session_config(
            &mut h,
            &w::SessionConfig {
                key: utf16_text("PROBE_CONFIG_KEY"),
                value: utf16_text("PROBE_CONFIG_UPDATED"),
            },
        );
        assert_eq!(r.status, STATUS_OK);
        assert_eq!(
            h.runtime
                .session
                .as_ref()
                .unwrap()
                .config_map()
                .get("PROBE_CONFIG_KEY")
                .map(String::as_str),
            Some("PROBE_CONFIG_UPDATED"),
            "单键热更新必须同时更新会话配置真值（此前只改 kernel 副本，快照/投影仍旧）"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    struct CountingCursor {
        inner: std::io::Cursor<Vec<u8>>,
        read: usize,
    }
    impl std::io::Read for CountingCursor {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.read += n;
            Ok(n)
        }
    }

    #[test]
    fn erbc_probe_reads_only_magic_not_whole_artifact() {
        let mut reader = CountingCursor {
            inner: std::io::Cursor::new(b"ERBC".iter().copied().chain(vec![0u8; 4096]).collect()),
            read: 0,
        };
        let (is_erbc, bytes) = read_artifact_probe(&mut reader).unwrap();
        assert!(is_erbc);
        assert!(bytes.is_empty());
        assert_eq!(reader.read, 4, "ERBC sniff must not read the payload");

        let payload = b"ERIMshort".to_vec();
        let mut reader = CountingCursor {
            inner: std::io::Cursor::new(payload.clone()),
            read: 0,
        };
        let (is_erbc, full) = read_artifact_probe(&mut reader).unwrap();
        assert!(!is_erbc);
        assert_eq!(full, payload);
    }

    struct CountingHostFs {
        probes: AtomicUsize,
        resolves: AtomicUsize,
        save_ports: AtomicUsize,
        deny_saves: bool,
    }

    impl HostFs for CountingHostFs {
        fn open_artifact_probe(&self, path: &str) -> std::io::Result<(bool, Vec<u8>)> {
            self.probes.fetch_add(1, Ordering::Relaxed);
            StdHostFs.open_artifact_probe(path)
        }
        fn read_magic4(&self, path: &Path) -> Option<[u8; 4]> {
            StdHostFs.read_magic4(path)
        }
        fn read_file(&self, path: &Path) -> std::io::Result<Vec<u8>> {
            StdHostFs.read_file(path)
        }
        fn resolve_erbc_paths(
            &self,
            erbc_path: &str,
            meta_path: &str,
            stmt_path: &str,
        ) -> Result<ResolvedErbcPaths, String> {
            self.resolves.fetch_add(1, Ordering::Relaxed);
            StdHostFs.resolve_erbc_paths(erbc_path, meta_path, stmt_path)
        }
        fn create_save_port(
            &self,
            root: PathBuf,
        ) -> Result<Box<dyn rusera_vm_ports::save::SavePort>, String> {
            self.save_ports.fetch_add(1, Ordering::Relaxed);
            if self.deny_saves {
                Err("injected save port unavailable".to_string())
            } else {
                StdHostFs.create_save_port(root)
            }
        }
        fn create_backup_port(
            &self,
            root: PathBuf,
        ) -> Result<Box<dyn rusera_vm_save::slot_service::SlotBackup>, String> {
            if self.deny_saves {
                Err("injected backup port unavailable".to_string())
            } else {
                StdHostFs.create_backup_port(root)
            }
        }
    }

    #[test]
    #[cfg(feature = "std-fs")]
    fn injected_host_fs_serves_load_and_injected_save_port_failure_is_not_bypassed() {
        let erbc_dir = fixtures_erbc_dir();
        let erbc = erbc_dir.join("program.erbc");
        let meta = erbc_dir.join("program.meta");
        let stmt = erbc_dir.join("program.stmt.idx");
        assert!(erbc.is_file() && meta.is_file() && stmt.is_file());

        let host = Arc::new(CountingHostFs {
            probes: AtomicUsize::new(0),
            resolves: AtomicUsize::new(0),
            save_ports: AtomicUsize::new(0),
            deny_saves: false,
        });
        let mut h = RuseraKernel::new_with_host_fs(&w::KernelConfig::default(), host.clone());
        let r = load_artifact(
            &mut h,
            &w::LoadArtifact {
                erbc: utf16_text(&erbc.to_string_lossy()),
                meta: utf16_text(&meta.to_string_lossy()),
                stmt_idx: utf16_text(&stmt.to_string_lossy()),
            },
        );
        assert_eq!(
            r.status,
            STATUS_OK,
            "load failed: {}",
            std::str::from_utf8(h.last_error_bytes()).unwrap()
        );
        assert_eq!(host.probes.load(Ordering::Relaxed), 1);
        assert_eq!(host.resolves.load(Ordering::Relaxed), 1);

        // 注入会拒绝保存端口的宿主：槽位写档必须在创建端口失败处返回，不能绕过 trait 直连 std。
        let deny = Arc::new(CountingHostFs {
            probes: AtomicUsize::new(0),
            resolves: AtomicUsize::new(0),
            save_ports: AtomicUsize::new(0),
            deny_saves: true,
        });
        let root = write_temp_game_root("injected-save", "タイトル,PROBE_TITLE\n", "");
        let spec = rusera_vm_session::SessionBootSpec {
            erbc_dir: erbc_dir.clone(),
            game_root: root.clone(),
            write_root: Some(root.join("write")),
            entry: "MAIN".to_string(),
            max_instructions: 100_000,
            no_save_global: true,
            install_title_save_binding: false,
            ..Default::default()
        };
        let booted = spec.open_erbc().expect("real fixture session open");
        let mut h = RuseraKernel::new_with_host_fs(&w::KernelConfig::default(), deny.clone());
        h.runtime.session = Some(boxed_session(booted.session));
        let r = session_save_slot(
            &mut h,
            &w::SessionSaveSlot {
                root: utf16_text(&root.to_string_lossy()),
                slot: 0,
                unique_code: 1,
                script_version: 1,
                description: utf16_text("injected save"),
                compress: 0,
            },
        );
        assert_eq!(r.status, STATUS_LOAD_ERROR);
        assert!(std::str::from_utf8(h.last_error_bytes())
            .unwrap()
            .contains("injected save port unavailable"));
        assert_eq!(deny.save_ports.load(Ordering::Relaxed), 1);
        let snapshot_path = root.join("injected-probe.snap");
        let r = session_save_snapshot(
            &mut h,
            &w::SessionSaveSnapshot {
                path: utf16_text(&snapshot_path.to_string_lossy()),
                slot: 0,
                unique_code: 1,
                script_version: 1,
                description: utf16_text("injected snapshot"),
                compress: 0,
            },
        );
        assert_eq!(r.status, STATUS_LOAD_ERROR);
        assert!(std::str::from_utf8(h.last_error_bytes())
            .unwrap()
            .contains("injected save port unavailable"));
        assert_eq!(
            deny.save_ports.load(Ordering::Relaxed),
            2,
            "snapshot handler must create its port through HostFs trait policy"
        );
        // L25-P3-11：扩展坐标段经 FFI 转发至 session；当前真实 fixture 非 CBG 等待时
        // 合法请求返回 SessionState（消费=false），不再在 FFI 前置 INVALID_ARG。
        let r = session_input_value(
            &mut h,
            &w::SessionInputValue {
                kind: w::INPUT_VALUE_PRIMITIVE,
                value: 42,
                pointer: Some(w::InputPointerWire {
                    client_x: 123,
                    client_y_from_top: 456,
                    client_height_px: 1080,
                    ..Default::default()
                }),
            },
        );
        assert_eq!(
            r.status, STATUS_OK,
            "pointer request reaches session handler"
        );
        assert!(matches!(r.reply, Some(w::Reply::SessionState(_))));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    #[cfg(feature = "std-fs")]
    fn explicit_nonstandard_sidecars_work_end_to_end_and_missing_stays_load_error() {
        let fx = fixtures_erbc_dir();
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let custom =
            std::env::temp_dir().join(format!("rusera-ffi-explicit-{}-{seq}", std::process::id()));
        std::fs::create_dir_all(&custom).unwrap();
        let erbc = custom.join("not-default-name.erbc");
        let meta = custom.join("alt-name.meta");
        let stmt = custom.join("alt-name.idx");
        for (src, dst) in [
            ("program.erbc", &erbc),
            ("program.meta", &meta),
            ("program.stmt.idx", &stmt),
        ] {
            std::fs::copy(fx.join(src), dst).expect("copy real fixture sidecar");
        }
        let e = utf16_text(&erbc.to_string_lossy());
        let m = utf16_text(&meta.to_string_lossy());
        let s = utf16_text(&stmt.to_string_lossy());
        let missing_meta = utf16_text(&custom.join("absent.meta").to_string_lossy());

        // exec 轨：load_artifact 必须真正用自定义 ERBC/meta/idx 三路径进 RuntimeBoot。
        let mut h = RuseraKernel::new(&w::KernelConfig::default());
        let r = load_artifact(
            &mut h,
            &w::LoadArtifact {
                erbc: e.clone(),
                meta: m.clone(),
                stmt_idx: s.clone(),
            },
        );
        assert_eq!(
            r.status,
            STATUS_OK,
            "exec explicit load failed: {}",
            std::str::from_utf8(h.last_error_bytes()).unwrap()
        );
        assert!(h.runtime.loaded.is_some());
        let mut missing_h = RuseraKernel::new(&w::KernelConfig::default());
        let r = load_artifact(
            &mut missing_h,
            &w::LoadArtifact {
                erbc: e.clone(),
                meta: missing_meta.clone(),
                stmt_idx: s.clone(),
            },
        );
        assert_eq!(r.status, STATUS_LOAD_ERROR);
        assert!(std::str::from_utf8(missing_h.last_error_bytes())
            .unwrap()
            .contains("unavailable"));

        // session 轨：SessionBootSpec::open_erbc_with_paths 同一显式路径链。
        let game = write_temp_game_root(
            "explicit-sidecar-game",
            "タイトル,PROBE_TITLE\nバージョン,777\n",
            "PROBE_CONFIG_KEY:PROBE_CONFIG_VALUE\n",
        );
        let mut cfg = w::KernelConfig::default();
        cfg.game_root = Some(utf16_text(&game.to_string_lossy()));
        let req = w::SessionLoad {
            erbc: e,
            meta: m,
            stmt_idx: s,
            entry: utf16_text("MAIN"),
            max_instructions: 100_000,
            flags: 3,
            write_root: utf16_text(&game.join("write").to_string_lossy()),
            client_columns: 0,
            config_overrides: Vec::new(),
        };
        let mut hs = RuseraKernel::new(&cfg);
        let r = session_load(&mut hs, &req);
        assert_eq!(
            r.status,
            STATUS_OK,
            "session explicit load failed: {}",
            std::str::from_utf8(hs.last_error_bytes()).unwrap()
        );
        assert!(hs.runtime.session.is_some());
        let mut missing_hs = RuseraKernel::new(&cfg);
        let bad = w::SessionLoad {
            meta: missing_meta,
            ..req
        };
        let r = session_load(&mut missing_hs, &bad);
        assert_eq!(r.status, STATUS_LOAD_ERROR);
        assert!(std::str::from_utf8(missing_hs.last_error_bytes())
            .unwrap()
            .contains("unavailable"));

        let _ = std::fs::remove_dir_all(&custom);
        let _ = std::fs::remove_dir_all(&game);
    }
}

#[cfg(test)]
mod shell_ui_wire_color_tests {
    use super::*;

    #[test]
    fn session_display_wire_colors_are_minus_one_or_24bit_positive() {
        assert_eq!(wire_rgb(None), -1);
        assert_eq!(wire_rgb(Some(0)), 0);
        assert_eq!(wire_rgb(Some(0x12_3456)), 0x12_3456);
        // host 的 ARGB 0xFFC0C0C0 as i32 是负数；线上必须压成 0x00C0C0C0。
        assert_eq!(wire_rgb(Some(0xFFC0_C0C0u32 as i32)), 0x00C0_C0C0);
        let signed_raw = 0xFFC0_C0C0u32 as i32;
        assert_eq!(wire_rgb_value(signed_raw), 0x00C0_C0C0);
        assert!((-1..=0x00FF_FFFF).contains(&wire_rgb_value(-1)));
        assert_eq!(wire_deadline(u64::MAX - 5, 10), u64::MAX);
        assert_eq!(wire_deadline(100, 25), 125);
    }

    #[test]
    fn display_cache_detects_in_place_line_change_even_with_same_serial() {
        let mut cached = CachedDisplayLine::default();
        cached.serial = 42;
        cached.is_line_end = true;
        let mut current = cached.clone();
        assert!(cached_lines_equal(&[cached.clone()], &[current.clone()]));
        current.back_color = Some(0x0012_3456);
        assert_eq!(
            current.serial, cached.serial,
            "serial deliberately unchanged"
        );
        assert!(!cached_lines_equal(&[cached.clone()], &[current.clone()]));
        current.back_color = None;
        current.is_line_end = false;
        assert!(!cached_lines_equal(&[cached], &[current]));
    }

    #[test]
    fn poison_after_panic_sticks_and_blocks_dispatch_except_stats() {
        let mut h = RuseraKernel::new(&w::KernelConfig::default());
        assert!(!h.is_poisoned());
        h.poison_after_panic();
        assert!(
            h.is_poisoned(),
            "panic poisoning must persist on the handle"
        );
        let blocked = dispatch(&mut h, w::Cmd::SessionAbort);
        assert_eq!(
            blocked.status, STATUS_POISONED,
            "mutating commands must be refused"
        );
        assert!(matches!(
            dispatch(&mut h, w::Cmd::Stats).reply,
            Some(w::Reply::Stats(_))
        ));
        assert!(h.is_poisoned(), "read-only stats must not clear the poison");
    }

    #[test]
    fn poisoned_abort_target_recovers_for_rebind_and_cross_thread_abort_clone() {
        let h = RuseraKernel::new(&w::KernelConfig::default());
        let before = h.abort_flag_clone();
        let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = h.abort_target.read().unwrap();
            panic!("poison abort target probe");
        }));
        assert!(
            poisoned.is_err(),
            "read guard must really poison the RwLock"
        );
        let fresh = Arc::new(CoreAtomicBool::new(false));
        h.set_abort_target(Arc::clone(&fresh));
        let exported = h.abort_flag_clone();
        assert!(
            Arc::ptr_eq(&exported, &fresh),
            "write/read poison recovery must rebind to new VM flag"
        );
        exported.store(true, Ordering::Relaxed);
        assert!(fresh.load(Ordering::Relaxed));
        assert!(
            !before.load(Ordering::Relaxed),
            "old VM flag must not be the rebound target"
        );
    }

    #[test]
    fn request_text_rejects_unpaired_surrogates_instead_of_replacing_with_fffd() {
        assert_eq!(
            decode_request_text(&[0x3042, 0x3044], "field").unwrap(),
            "あい"
        );
        // 合法代理对仍解码为单个标量。
        assert_eq!(
            decode_request_text(&[0xD83D, 0xDE00], "field").unwrap(),
            "😀"
        );
        for bad in [
            &[0xD800u16][..],
            &[0xDC00][..],
            &[0x3042, 0xD800, 0x3044][..],
        ] {
            let err = decode_request_text(bad, "session input").unwrap_err();
            assert!(
                err.contains("session input") && err.contains("UTF-16"),
                "{err}"
            );
        }
    }

    #[test]
    fn enterkey_wait_spec_maps_stop_mes_skip_to_distinct_wire_variant() {
        use rusera_vm_exec::WaitSpec;
        assert_eq!(
            wait_spec_to_wire(&WaitSpec::EnterKey {
                stop_mes_skip: true
            }),
            w::WaitSpecWire::EnterKey { stop_mes_skip: 1 }
        );
        assert_eq!(
            wait_spec_to_wire(&WaitSpec::EnterKey {
                stop_mes_skip: false
            }),
            w::WaitSpecWire::EnterKey { stop_mes_skip: 0 }
        );
        assert_ne!(
            wait_spec_to_wire(&WaitSpec::EnterKey {
                stop_mes_skip: false
            }),
            w::WaitSpecWire::AnyKey
        );
    }

    #[test]
    fn style_flags_keep_strike_bit2_and_underline_bit3() {
        let style = rusera_vm_host::host_logic::console_sink::ConsoleStyleState {
            bold: true,
            italic: false,
            strike: true,
            underline: true,
            ..Default::default()
        };
        assert_eq!(wire_style_flags(&style), 1 | 4 | 8);
        assert_eq!(w::display::STYLE_FLAG_STRIKE, 4);
        assert_eq!(w::display::STYLE_FLAG_UNDERLINE, 8);
    }

    #[test]
    fn fmtbuf_truncation_stays_on_utf8_boundary() {
        use core::fmt::Write as _;
        let mut f = FmtBuf {
            buf: [0u8; LAST_ERROR_CAP],
            len: 0,
        };
        for _ in 0..LAST_ERROR_CAP {
            let _ = f.write_str("あ");
        }
        assert!(f.len <= LAST_ERROR_CAP);
        assert!(std::str::from_utf8(&f.buf[..f.len]).is_ok());
        assert!(f.len >= LAST_ERROR_CAP - 3);
    }

    #[test]
    fn config_rejects_unported_log_and_flags_but_keeps_window_budget() {
        let mut cfg = w::KernelConfig::default();
        assert!(validate_config(&cfg).is_ok());
        cfg.log_level = 1;
        assert!(validate_config(&cfg).is_err());
        cfg.log_level = 0;
        cfg.log_path = Some("k.log".encode_utf16().collect());
        assert!(validate_config(&cfg).is_err());
        cfg.log_path = None;
        cfg.flags = 1;
        assert!(validate_config(&cfg).is_err());
        cfg.flags = 0;
        cfg.window_max_blocks = 3;
        assert!(validate_config(&cfg).is_ok());
        assert_eq!(RuseraKernel::new(&cfg).window_max_blocks, 3);
    }

    #[test]
    #[cfg(feature = "std-fs")]
    fn explicit_sidecars_accept_nonstandard_regular_files_and_resolve_canonical() {
        let root = std::env::temp_dir().join(format!(
            "rusera-ffi-sidecar-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let erbc = root.join("program.erbc");
        let meta = root.join("custom-names.meta");
        let idx = root.join("custom-names.idx");
        for p in [&erbc, &meta, &idx] {
            std::fs::write(p, b"x").unwrap();
        }
        let e = erbc.to_string_lossy().into_owned();
        let m = meta.to_string_lossy().into_owned();
        let s = idx.to_string_lossy().into_owned();
        let resolved =
            host_fs::resolve_erbc_paths(&e, &m, &s).expect("arbitrary regular filenames");
        assert_eq!(resolved.erbc, erbc.canonicalize().unwrap());
        assert_eq!(resolved.meta, meta.canonicalize().unwrap());
        assert_eq!(resolved.stmt_idx, idx.canonicalize().unwrap());
        let missing =
            host_fs::resolve_erbc_paths(&e, &m, &root.join("missing.idx").to_string_lossy())
                .unwrap_err();
        assert!(
            missing.contains("supplied sidecar") && missing.contains("unavailable"),
            "{missing}"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn save_io_is_load_error_and_gate_mismatch_is_invalid_arg() {
        let mut h = RuseraKernel::new(&w::KernelConfig::default());
        let io = SessionSaveError::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "denied",
        ));
        let r = map_save_error(&mut h, io);
        assert_eq!(r.status, STATUS_LOAD_ERROR);
        assert!(std::str::from_utf8(h.last_error_bytes())
            .unwrap()
            .contains("denied"));
        let gate = SessionSaveError::Slot(
            rusera_vm_save::slot_service::SlotSaveError::UniqueCodeMismatch {
                expected: 1,
                found: 2,
            },
        );
        assert_eq!(map_save_error(&mut h, gate).status, STATUS_INVALID_ARG);
        let bad = SessionSaveError::Snapshot("bad envelope".into());
        assert_eq!(map_save_error(&mut h, bad).status, STATUS_LOAD_ERROR);
    }

    #[test]
    fn mouse_button_wire_mapping_is_bijective_including_vendor_codes() {
        let all = [
            MouseButton::Left,
            MouseButton::Right,
            MouseButton::Middle,
            MouseButton::Back,
            MouseButton::Forward,
            MouseButton::Other(0x1234),
        ];
        for button in all {
            let (code, extra) = mouse_button_to_wire(button);
            assert_eq!(mouse_button_from_wire(code, extra), Ok(button));
        }
        assert_eq!(mouse_button_to_wire(MouseButton::Left), (0, 0));
        assert_eq!(mouse_button_to_wire(MouseButton::Other(7)), (5, 7));
        assert!(mouse_button_from_wire(6, 0).is_err());
    }

    #[test]
    #[cfg(feature = "std-fs")]
    fn sidecar_validation_canonicalizes_alias_and_rejects_missing_or_non_regular() {
        let root = std::env::temp_dir().join(format!(
            "rusera-ffi-sidecar-canon-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let erbc = root.join("program.erbc");
        let meta = root.join("program.meta");
        let idx = root.join("program.stmt.idx");
        let other = root.join("other.meta");
        for p in [&erbc, &meta, &idx, &other] {
            std::fs::write(p, b"x").unwrap();
        }
        let e = erbc.to_string_lossy().into_owned();
        // `.` 与绝对路径都 canonicalize 到同一个真实文件。
        let alias = root.join(".").join("program.meta");
        assert!(
            validate_erbc_sidecars(&e, &alias.to_string_lossy(), &idx.to_string_lossy()).is_ok()
        );

        let resolved =
            host_fs::resolve_erbc_paths(&e, &alias.to_string_lossy(), &idx.to_string_lossy())
                .expect("`.` alias resolves to the same regular file");
        assert_eq!(resolved.meta, meta.canonicalize().unwrap());
        assert!(
            validate_erbc_sidecars(&e, &other.to_string_lossy(), &idx.to_string_lossy()).is_ok()
        );
        let missing = validate_erbc_sidecars(
            &e,
            &meta.to_string_lossy(),
            &root.join("missing.idx").to_string_lossy(),
        )
        .unwrap_err();
        assert!(missing.contains("unavailable"), "{missing}");

        std::fs::remove_file(&meta).unwrap();
        std::fs::create_dir(&meta).unwrap();
        let dir = host_fs::resolve_erbc_paths(&e, &meta.to_string_lossy(), &idx.to_string_lossy())
            .unwrap_err();
        assert!(
            dir.contains("meta") && dir.contains("is not a regular file"),
            "{dir}"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn state_and_wait_wire_codes_have_one_exhaustive_mapping() {
        let states = [
            (SessionState::Title, 0),
            (SessionState::Initialize, 1),
            (SessionState::Running, 2),
            (SessionState::WaitInput, 3),
            (SessionState::Finished, 4),
            (SessionState::Fault, 5),
        ];
        for (state, code) in states {
            assert_eq!(session_state_code(state), code);
        }
        assert_eq!(wait_kind_code(WaitKind::Input), (1, 0));
        assert_eq!(
            wait_kind_code(WaitKind::Time { until_ms: u64::MAX }),
            (2, u64::MAX)
        );
        assert_eq!(wait_kind_code(WaitKind::OpeningMenu), (3, 0));
    }
}

/// 不依赖 `std-fs` 的纯内存宿主：证明拿掉标准文件实现后，分发仍只经注入 trait 完成
/// ERIM 装载与槽位保存（同时覆盖 `--no-default-features` 单元测试）。
#[cfg(test)]
mod memory_host_injection_tests {
    use super::*;
    use rusera_vm_exec::{FuncMeta, Site, INPUT_KIND_MOUSEKEY, NO_EXPR, OP_RETURN, OP_WAIT_INPUT};
    use rusera_vm_ports::save::{SavePort, SavePortError, SaveSlot};
    use rusera_vm_save::slot_service::SlotBackup;
    use std::collections::HashMap;
    use std::sync::Mutex;

    struct MemorySavePort {
        slots: Arc<Mutex<HashMap<i32, Vec<u8>>>>,
    }

    impl SavePort for MemorySavePort {
        fn save_slot(&mut self, slot: i32, payload: &[u8]) -> Result<(), SavePortError> {
            self.slots.lock().unwrap().insert(slot, payload.to_vec());
            Ok(())
        }
        fn load_slot(&mut self, slot: i32) -> Result<Option<Vec<u8>>, SavePortError> {
            Ok(self.slots.lock().unwrap().get(&slot).cloned())
        }
        fn list_slots(&mut self) -> Result<Vec<SaveSlot>, SavePortError> {
            Ok(self
                .slots
                .lock()
                .unwrap()
                .iter()
                .map(|(id, bytes)| SaveSlot {
                    id: *id,
                    name: format!("mem-{id}"),
                    bytes: bytes.len() as u64,
                })
                .collect())
        }
        fn exists(&mut self, slot: i32) -> Result<bool, SavePortError> {
            Ok(self.slots.lock().unwrap().contains_key(&slot))
        }
        fn delete(&mut self, slot: i32) -> Result<bool, SavePortError> {
            Ok(self.slots.lock().unwrap().remove(&slot).is_some())
        }
        fn text_save(&mut self, _text: &str) -> Result<(), SavePortError> {
            Err(SavePortError::Unsupported("text_save"))
        }
        fn text_load(&mut self) -> Result<Option<String>, SavePortError> {
            Ok(None)
        }
    }

    struct MemoryBackup;

    impl SlotBackup for MemoryBackup {
        fn rotate_before_write(
            &mut self,
            _slot: i32,
            _keep: usize,
        ) -> Result<Option<String>, std::io::Error> {
            Ok(None)
        }
        fn commit_rotation(&mut self, _slot: i32) -> Result<(), std::io::Error> {
            Ok(())
        }
        fn abort_rotation(&mut self, _slot: i32) -> Result<(), std::io::Error> {
            Ok(())
        }
        fn restore_latest_backup(&mut self, _slot: i32) -> Result<bool, std::io::Error> {
            Ok(false)
        }
    }

    struct MemoryHost {
        image: Vec<u8>,
        slots: Arc<Mutex<HashMap<i32, Vec<u8>>>>,
        roots: Mutex<Vec<PathBuf>>,
    }

    impl MemoryHost {
        fn new(image: Vec<u8>) -> Self {
            Self {
                image,
                slots: Arc::new(Mutex::new(HashMap::new())),
                roots: Mutex::new(Vec::new()),
            }
        }
    }

    impl HostFs for MemoryHost {
        fn open_artifact_probe(&self, path: &str) -> std::io::Result<(bool, Vec<u8>)> {
            if path == "mem://image" {
                Ok((false, self.image.clone()))
            } else {
                Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "not in memory host",
                ))
            }
        }
        fn read_magic4(&self, _path: &Path) -> Option<[u8; 4]> {
            None
        }
        fn read_file(&self, path: &Path) -> std::io::Result<Vec<u8>> {
            if path == Path::new("mem://image") {
                Ok(self.image.clone())
            } else {
                Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "not in memory host",
                ))
            }
        }
        fn resolve_erbc_paths(
            &self,
            _erbc_path: &str,
            _meta_path: &str,
            _stmt_path: &str,
        ) -> Result<ResolvedErbcPaths, String> {
            Err("memory host serves ERIM bytes, not ERBC paths".to_string())
        }
        fn create_save_port(&self, root: PathBuf) -> Result<Box<dyn SavePort>, String> {
            self.roots.lock().unwrap().push(root);
            Ok(Box::new(MemorySavePort {
                slots: self.slots.clone(),
            }))
        }
        fn create_backup_port(&self, root: PathBuf) -> Result<Box<dyn SlotBackup>, String> {
            self.roots.lock().unwrap().push(root);
            Ok(Box::new(MemoryBackup))
        }
    }

    fn minimal_idle_erim() -> Vec<u8> {
        let mut b = ProgramBuilder::new();
        b.globals(0, 0);
        b.add_func(FuncMeta {
            name: "MAIN".to_string(),
            entry: 0,
            end: 1,
            local_int: 0,
            local_str: 0,
            arg_int: 0,
            arg_str: 0,
            int_required: 0,
            str_required: 0,
            int_defaults: Vec::new(),
            str_defaults: Vec::new(),
        });
        b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
        b.encode().expect("encode minimal in-memory ERIM")
    }

    fn mousekey_erim(time_ms: Option<i64>) -> Vec<u8> {
        let mut b = ProgramBuilder::new();
        b.globals(8, 0);
        let time = match time_ms {
            Some(ms) => b.int_const(ms),
            None => NO_EXPR,
        };
        b.add_func(FuncMeta {
            name: "MAIN".to_string(),
            entry: 0,
            end: 2,
            local_int: 0,
            local_str: 0,
            arg_int: 0,
            arg_str: 0,
            int_required: 0,
            str_required: 0,
            int_defaults: Vec::new(),
            str_defaults: Vec::new(),
        });
        b.add_stmt(
            OP_WAIT_INPUT,
            Site::Input {
                kind: INPUT_KIND_MOUSEKEY,
                time,
                def: NO_EXPR,
            },
        );
        b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
        b.encode().expect("encode in-memory mousekey ERIM")
    }

    fn load_memory_mousekey(time_ms: Option<i64>) -> RuseraKernel {
        let host = Arc::new(MemoryHost::new(mousekey_erim(time_ms)));
        let mut h = RuseraKernel::new_with_host_fs(&w::KernelConfig::default(), host);
        let loaded = session_load(
            &mut h,
            &w::SessionLoad {
                erbc: utf16_text("mem://image"),
                meta: Vec::new(),
                stmt_idx: Vec::new(),
                entry: utf16_text("MAIN"),
                max_instructions: 100_000,
                flags: 3,
                write_root: Vec::new(),
                client_columns: 0,
                config_overrides: Vec::new(),
            },
        );
        assert_eq!(
            loaded.status,
            STATUS_OK,
            "in-memory mousekey load: {}",
            std::str::from_utf8(h.last_error_bytes()).unwrap()
        );
        let sess = h.runtime.session.as_ref().expect("session loaded");
        assert_eq!(sess.state(), SessionState::WaitInput);
        assert_eq!(sess.waiting(), Some(WaitKind::Input));
        assert!(matches!(sess.wait_spec(), Some(WaitSpec::WaitKey)));
        h
    }

    fn ffi_result_slots(h: &RuseraKernel) -> [i64; 6] {
        let sess = h.runtime.session.as_ref().expect("session loaded");
        std::array::from_fn(|i| sess.global_int(i as u32).expect("legacy RESULT mirror"))
    }

    #[test]
    fn ffi_pointer_submit_forwards_default_left_and_right_to_exec_result_group() {
        for (value, x, y_top, height, buttons, expected) in [
            (
                0x0012_3456,
                120,
                300,
                900u32,
                w::INPUT_MOUSE_BUTTON_LEFT_BITS,
                [1, 0x10_0000, 120, -600, 0x0012_3456, 0],
            ),
            (
                0x00FF_00A5,
                -12,
                40,
                1080u32,
                w::INPUT_MOUSE_BUTTON_RIGHT_BITS,
                [1, 0x20_0000, -12, -1040, 0x00FF_00A5, 0],
            ),
        ] {
            let mut h = load_memory_mousekey(None);
            let cmd = w::SessionInputValue {
                kind: w::INPUT_VALUE_PRIMITIVE,
                value,
                pointer: Some(w::InputPointerWire {
                    client_x: x,
                    client_y_from_top: y_top,
                    client_height_px: height,
                    mouse_button_bits: buttons,
                }),
            };
            // 与真实 OP_SESSION_INPUT_VALUE 相同：载荷编码→解码后再进 FFI 分发。
            let decoded = w::SessionInputValue::decode(&cmd.encode().expect("encode")).unwrap();
            let r = session_input_value(&mut h, &decoded);
            assert_eq!(
                r.status,
                STATUS_OK,
                "pointer request must reach session: {}",
                std::str::from_utf8(h.last_error_bytes()).unwrap()
            );
            assert!(matches!(r.reply, Some(w::Reply::SessionState(_))));
            assert_eq!(ffi_result_slots(&h), expected);
            let sess = h.runtime.session.as_ref().unwrap();
            assert_eq!(sess.state(), SessionState::Finished);
            assert_eq!(
                sess.last_pointer_state().unwrap().mouse_button_bits,
                buttons
            );
        }
    }

    #[test]
    fn ffi_legacy_nine_byte_primitive_still_writes_only_result_zero() {
        let mut h = load_memory_mousekey(None);
        let sess = h.runtime.session.as_mut().unwrap();
        for i in 1..6 {
            sess.write_global_int(i, 77).unwrap();
        }
        let legacy = w::SessionInputValue {
            kind: w::INPUT_VALUE_PRIMITIVE,
            value: 4242,
            pointer: None,
        };
        let bytes = legacy.encode().unwrap();
        assert_eq!(bytes.len(), 9);
        let decoded = w::SessionInputValue::decode(&bytes).unwrap();
        let r = session_input_value(&mut h, &decoded);
        assert_eq!(r.status, STATUS_OK);
        assert_eq!(ffi_result_slots(&h), [4242, 77, 77, 77, 77, 77]);
        let sess = h.runtime.session.as_ref().unwrap();
        assert!(sess.last_pointer_state().is_none());
    }

    #[test]
    fn ffi_pointer_for_mapped_color_is_forwarded_but_keeps_color_semantics() {
        let color = 0x1A2B;
        let mut h = load_memory_mousekey(None);
        let sess = h.runtime.session.as_mut().unwrap();
        for i in 1..6 {
            sess.write_global_int(i, 77).unwrap();
        }
        let cmd = w::SessionInputValue {
            kind: w::INPUT_VALUE_MAPPED_COLOR,
            value: color,
            pointer: Some(w::InputPointerWire {
                client_x: 11,
                client_y_from_top: 22,
                client_height_px: 33,
                mouse_button_bits: w::INPUT_MOUSE_BUTTON_RIGHT_BITS,
            }),
        };
        let r = session_input_value(&mut h, &cmd);
        assert_eq!(r.status, STATUS_OK);
        assert_eq!(ffi_result_slots(&h), [color, 77, 77, 77, 77, 77]);
        let sess = h.runtime.session.as_ref().unwrap();
        assert_eq!(sess.last_pointer_state().unwrap().client_x, 11);
    }

    #[test]
    fn memory_host_fs_and_save_port_work_through_dispatch_without_std_fs() {
        let host = Arc::new(MemoryHost::new(minimal_idle_erim()));
        let mut h = RuseraKernel::new_with_host_fs(&w::KernelConfig::default(), host.clone());
        let loaded = session_load(
            &mut h,
            &w::SessionLoad {
                erbc: utf16_text("mem://image"),
                meta: Vec::new(),
                stmt_idx: Vec::new(),
                entry: utf16_text("MAIN"),
                max_instructions: 100_000,
                flags: 3,
                write_root: Vec::new(),
                client_columns: 0,
                config_overrides: Vec::new(),
            },
        );
        assert_eq!(
            loaded.status,
            STATUS_OK,
            "in-memory session load: {}",
            std::str::from_utf8(h.last_error_bytes()).unwrap()
        );

        let saved = session_save_slot(
            &mut h,
            &w::SessionSaveSlot {
                root: utf16_text("virtual-save-root"),
                slot: 7,
                unique_code: 1,
                script_version: 1,
                description: utf16_text("in-memory slot"),
                compress: 0,
            },
        );
        assert_eq!(
            saved.status,
            STATUS_OK,
            "in-memory slot save: {}",
            std::str::from_utf8(h.last_error_bytes()).unwrap()
        );
        let roots = host.roots.lock().unwrap();
        assert_eq!(roots.len(), 2, "one save port + one backup port");
        assert!(roots.iter().all(|r| r == Path::new("virtual-save-root")));
        let slots = host.slots.lock().unwrap();
        let payload = slots.get(&7).expect("in-memory SavePort received slot 7");
        assert!(
            !payload.is_empty(),
            "slot payload must be written through injected port"
        );
    }
}

#[cfg(test)]
mod display_text_span_wire_tests {
    use super::*;
    use rusera_vm_host::host_logic::console_model::{ButtonValue as HostButtonValue, HtmlOption};
    use rusera_vm_host::host_logic::console_sink::LineBufferConsole;

    /// RA2-E：`print_button` 的精确 UTF-16 文本区间（重复 label 也直指自己的那段）随 wire 往返；
    /// HTML 抽取器按钮无精确文本位 → `text_start/text_end = -1`，`start_col/end_col` 原样保留。
    #[test]
    fn print_button_exact_span_roundtrips_through_wire_and_html_button_stays_unknown() {
        let mut c = LineBufferConsole::new(80, 100);
        c.print("继续 / 请选择 ");
        c.print_button("继续", HostButtonValue::Int(1));
        c.push_html_option(&HtmlOption {
            value: HostButtonValue::Int(2),
            label: "继续".to_string(),
            generation: 0,
            start_col: 10,
            end_col: 12,
            group_id: 0,
            color_rgb: None,
        });
        c.new_line();
        let lines = c.lines();
        let line = lines.last().unwrap();
        let units: Vec<u16> = line.text_of().encode_utf16().collect();
        assert_eq!(line.buttons.len(), 2);
        let explicit = line.buttons[0].clone();
        assert_eq!((explicit.text_start, explicit.text_end), (9, 11));
        assert_eq!(
            String::from_utf16(&units[explicit.text_start as usize..explicit.text_end as usize]).unwrap(),
            "继续"
        );
        // 精确指向第二次出现的「继续」，不是 indexOf 会命中的第一次。
        assert_eq!(String::from_utf16(&units[..explicit.text_start as usize]).unwrap(), "继续 / 请选择 ");
        let html = &line.buttons[1];
        assert_eq!((html.text_start, html.text_end), (-1, -1));
        assert_eq!((html.start_col, html.end_col), (10, 12));

        let reply = w::SessionDisplayReply {
            lines: vec![display_line_to_wire(line)],
            ..Default::default()
        };
        let bytes = reply.encode().unwrap();
        let back = w::SessionDisplayReply::decode(&bytes).unwrap();
        let b0 = &back.lines[0].buttons[0];
        assert_eq!((b0.text_start, b0.text_end), (explicit.text_start, explicit.text_end));
        let b1 = &back.lines[0].buttons[1];
        assert_eq!((b1.text_start, b1.text_end), (-1, -1));
        assert_eq!((b1.start_col, b1.end_col), (10, 12));
        let back_units: Vec<u16> = back.lines[0]
            .segments
            .iter()
            .flat_map(|seg| seg.text.iter().copied())
            .collect();
        assert_eq!(
            String::from_utf16(&back_units[b0.text_start as usize..b0.text_end as usize]).unwrap(),
            "继续"
        );
    }
}
