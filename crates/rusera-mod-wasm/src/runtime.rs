//! WASM mod 宿主运行时：`wasmi` 2.x 解释执行 + 能力闸 + 事务命令 + 代际热替换。
//!
//! # 生命周期
//! 1. [`ModRuntime::load_mod`] / [`ModRuntime::load_all`]：manifest 校验 → 依赖版本
//!    检查 → `wasmi::Module` 验证 → 每 mod 独立 `Store` 实例化（`rusera_init`）。
//! 2. [`ModRuntime::call_hook`]：每次调用前重置 fuel；guest 返回值是打包输出或负错误码；
//!    trap / 超 fuel / 超内存把实例标记为 poisoned（不再接受调用），其它实例不受影响。
//! 3. [`ModRuntime::snapshot_mod`] 读出语义快照（不含 fuel，fuel 计数不进快照）。
//! 4. [`ModRuntime::replace_mod`] 读取旧实例快照 → schema 迁移 → 新实例
//!    `init` + `restore` → 整体换入并递增代际；任何一步失败旧实例原样保留。
//!    旧代句柄仍留在宿主表里，按代际校验返回 `ERR_STALE_HANDLE`。
//! 5. [`ModRuntime::unload_mod`] 卸载；重新装载得到新代际与全新状态。

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::rc::Rc;

use rusera_mod_sdk::abi::{
    ABI_VERSION, CAP_HANDLE_VAR, CAP_LOG, CAP_VAR_READ, CAP_VAR_WRITE, ERR_BAD_ARGS, ERR_DENIED,
    ERR_INVALID_HANDLE, ERR_NOT_FOUND, ERR_STALE_HANDLE,
    ERR_TOO_MANY_COMMANDS, EXPORT_ABI_VERSION, EXPORT_ALLOC, EXPORT_FREE, EXPORT_INIT,
    EXPORT_ON_HOOK, EXPORT_RESTORE, EXPORT_SNAPSHOT, EXPORT_STATE_SCHEMA, HANDLE_KIND_VAR,
    HOST_MODULE, IMPORT_EMIT_COMMANDS, IMPORT_HANDLE_CALL, IMPORT_HANDLE_OPEN, IMPORT_LOG,
    MAX_HANDLE_KIND_BYTES, MAX_HANDLE_NAME_BYTES, MAX_HOST_BUFFER_BYTES, OP_VAR_GET, OP_VAR_SET,
};
use rusera_mod_sdk::commands::{decode_commands, Command};
use rusera_mod_sdk::guest::encode_hook_input;
use wasmi::errors::{ErrorKind, InstantiationError};
use wasmi::{
    Caller, CompilationMode, Config, EnforcedLimits, Engine, Error as WasmiError, Extern, Linker,
    Memory, Module, ResourceLimiter, Store, StoreLimits, StoreLimitsBuilder, TrapCode, TypedFunc,
};

use crate::manifest::{plan_load_order, LoadOrderError, Manifest, ManifestError, Version};
use crate::snapshot::{ModSnapshot, SnapshotError, SnapshotMigrator, MAX_SNAPSHOT_PAYLOAD};
use crate::world::{HandleRecord, World, WorldChange, WorldError};

/// guest 必须导出的线性内存名（`wasm32-unknown-unknown` 默认导出 `memory`）。
pub const HOST_MEMORY_EXPORT: &str = "memory";
/// 单实例表元素上限（防御性硬上限，不随 manifest 配置）。
pub const MAX_TABLE_ELEMENTS: usize = 4096;
/// 单个 wasm 模块字节上限（装载前硬上限）。
pub const MAX_WASM_BYTES: usize = 32 * 1024 * 1024;
/// 一次事务最多暂存的「待提交世界变更」编码估算字节数，防止 guest 在一个 hook
/// 内反复 emit 把宿主堆撑满（命令条数另有 manifest 上限）。
pub const MAX_PENDING_EFFECT_BYTES: usize = 16 * 1024 * 1024;
/// 单条宿主日志消息的字节上限（与 guest 命令字符串上限对齐）。
pub const MAX_HOST_LOG_BYTES: usize = 64 * 1024;

/// 一次 [`ModRuntime::call_hook`] 的成功结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookResult {
    /// guest 返回的线协议字节。
    pub output: Vec<u8>,
    /// 本次调用消耗的 fuel（`fuel_per_call - 调用后剩余`；只做观测，不进快照）。
    pub fuel_used: u64,
    /// 本次调用提交并被宿主应用的命令数。
    pub commands_applied: usize,
}

/// 宿主运行时错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModError {
    /// manifest 解析/校验失败。
    Manifest(ManifestError),
    /// 批量装载的依赖拓扑排序失败。
    LoadOrder(LoadOrderError),
    /// wasmi 模块编译/实例化失败。
    Wasm(String),
    /// 缺少 ABI 要求的导出项。
    MissingExport(&'static str),
    /// guest 导出的 ABI 版本与宿主不一致。
    AbiMismatch { declared: u32, expected: u32 },
    /// guest 导出的 state_schema 与 manifest 声明不一致。
    StateSchemaMismatch { declared: u16, expected: u16 },
    /// hook 未在 manifest `hooks` 中声明。
    HookNotDeclared(String),
    /// 未装载的 mod id。
    UnknownMod(String),
    /// mod id 已装载。
    AlreadyLoaded(String),
    /// 依赖未装载或版本不满足。
    DependencyUnsatisfied {
        mod_id: String,
        dependency: String,
        required: Version,
    },
    /// 热替换传入的 manifest id 与目标 mod id 不一致。
    ReplacementIdMismatch { expected: String, found: String },
    /// `rusera_init` 返回非零（携带 guest 错误码）。
    InitFailed { mod_id: String, code: i32 },
    /// guest 主动返回错误（`rusera_on_hook` / `rusera_restore` 负返回码翻正）。
    GuestError { mod_id: String, code: i32 },
    /// guest 执行 trap（panic / 越界 / 除零 / unreachable 等非 fuel/内存类）。
    Trap { mod_id: String, message: String },
    /// 单次调用 fuel 耗尽。
    FuelExhausted { mod_id: String },
    /// 线性内存/表增长越过配额或分配失败。
    MemoryLimit { mod_id: String, message: String },
    /// guest 线性内存读写/分配越界或超过宿主缓冲上限。
    GuestMemory { mod_id: String, what: &'static str },
    /// 实例已因 fatal 错误被 poison，需替换或卸载后重载。
    Poisoned(String),
    /// 语义副作用越权（命令/宿主调用缺能力），整批拒绝并已记账。
    Unauthorized {
        mod_id: String,
        action: String,
        capability: String,
    },
    /// 快照/迁移失败。
    Snapshot(SnapshotError),
    /// 世界累计保留状态或事务暂存越过宿主硬配额；事务整批丢弃。
    WorldQuota { mod_id: String, resource: &'static str },
}

impl fmt::Display for ModError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ModError::Manifest(e) => write!(f, "{e}"),
            ModError::LoadOrder(e) => write!(f, "{e}"),
            ModError::Wasm(m) => write!(f, "wasm error: {m}"),
            ModError::MissingExport(name) => write!(f, "missing guest export {name:?}"),
            ModError::AbiMismatch { declared, expected } => {
                write!(f, "abi version mismatch: guest {declared}, host {expected}")
            }
            ModError::StateSchemaMismatch { declared, expected } => {
                write!(f, "state schema mismatch: guest {declared}, manifest {expected}")
            }
            ModError::HookNotDeclared(h) => write!(f, "hook {h:?} not declared in manifest"),
            ModError::UnknownMod(id) => write!(f, "unknown mod {id:?}"),
            ModError::AlreadyLoaded(id) => write!(f, "mod {id:?} already loaded"),
            ModError::DependencyUnsatisfied {
                mod_id,
                dependency,
                required,
            } => write!(
                f,
                "mod {mod_id:?} requires {dependency:?} >= {required}"
            ),
            ModError::ReplacementIdMismatch { expected, found } => {
                write!(f, "replacement manifest id {found:?} != target {expected:?}")
            }
            ModError::InitFailed { mod_id, code } => {
                write!(f, "mod {mod_id:?} init failed with guest code {code}")
            }
            ModError::GuestError { mod_id, code } => {
                write!(f, "mod {mod_id:?} returned guest error {code}")
            }
            ModError::Trap { mod_id, message } => write!(f, "mod {mod_id:?} trapped: {message}"),
            ModError::FuelExhausted { mod_id } => write!(f, "mod {mod_id:?} exhausted its fuel"),
            ModError::MemoryLimit { mod_id, message } => {
                write!(f, "mod {mod_id:?} hit memory limit: {message}")
            }
            ModError::GuestMemory { mod_id, what } => {
                write!(f, "mod {mod_id:?} guest memory violation: {what}")
            }
            ModError::Poisoned(id) => write!(f, "mod {id:?} is poisoned; replace or reload it"),
            ModError::Unauthorized {
                mod_id,
                action,
                capability,
            } => write!(
                f,
                "mod {mod_id:?} denied {action:?}: missing capability {capability:?}"
            ),
            ModError::Snapshot(e) => write!(f, "{e}"),
            ModError::WorldQuota { mod_id, resource } => {
                write!(f, "mod {mod_id:?} exceeded world quota: {resource}")
            }
        }
    }
}

impl std::error::Error for ModError {}

/// 单实例 store 里的宿主数据：能力快照、世界引用、配额与待提交命令。
pub(crate) struct HostState {
    pub(crate) mod_id: String,
    pub(crate) generation: u64,
    pub(crate) capabilities: BTreeSet<String>,
    pub(crate) world: Rc<RefCell<World>>,
    pub(crate) limits: StoreLimits,
    pub(crate) pending: Vec<WorldChange>,
    pub(crate) pending_bytes: usize,
    pub(crate) pending_commands: usize,
    pub(crate) max_pending: usize,
    pub(crate) quota_error: Option<&'static str>,
}

impl HostState {
    fn has_cap(&self, cap: &str) -> bool {
        self.capabilities.contains(cap)
    }

    /// 记录一次越权审计（动作名 + 缺失能力）。
    fn deny(&mut self, action: &str, capability: &str) -> Result<(), WorldError> {
        self.world
            .borrow_mut()
            .record_denial(&self.mod_id, self.generation, action, capability)
    }

    fn queue(&mut self, change: WorldChange, bytes: usize) -> Result<(), WorldError> {
        let next = self
            .pending_bytes
            .checked_add(bytes)
            .ok_or(WorldError::QuotaExceeded("pending transaction bytes"))?;
        if next > MAX_PENDING_EFFECT_BYTES {
            return Err(WorldError::QuotaExceeded("pending transaction bytes"));
        }
        if matches!(change, WorldChange::Command(_)) {
            if self.pending_commands >= self.max_pending {
                return Err(WorldError::QuotaExceeded("pending commands"));
            }
            self.pending_commands += 1;
        }
        self.pending.push(change);
        self.pending_bytes = next;
        Ok(())
    }

    fn note_quota(&mut self, error: WorldError) {
        let WorldError::QuotaExceeded(resource) = error;
        self.quota_error = Some(resource);
    }

    fn reset_transaction(&mut self) {
        self.pending.clear();
        self.pending_bytes = 0;
        self.pending_commands = 0;
        self.quota_error = None;
    }
}

/// 一个已装载的 mod 实例。
struct ModEntry {
    manifest: Manifest,
    store: Store<HostState>,
    memory: Memory,
    f_alloc: TypedFunc<u32, u32>,
    f_free: TypedFunc<(u32, u32), ()>,
    f_init: TypedFunc<(), i32>,
    f_on_hook: TypedFunc<(u32, u32), i64>,
    f_snapshot: TypedFunc<(), i64>,
    f_restore: TypedFunc<(u32, u32), i32>,
    poisoned: bool,
}

impl ModEntry {
    fn mod_id(&self) -> String {
        self.store.data().mod_id.clone()
    }

    fn generation(&self) -> u64 {
        self.store.data().generation
    }

    fn set_fuel(&mut self, fuel: u64, mod_id: &str) -> Result<(), ModError> {
        self.store
            .set_fuel(fuel)
            .map_err(|e| classify_wasm(mod_id, &e))
    }

    fn remaining_fuel(&self, mod_id: &str) -> Result<u64, ModError> {
        self.store
            .get_fuel()
            .map_err(|e| ModError::Wasm(format!("fuel accounting unavailable for {mod_id}: {e}")))
    }

    /// 把 `bytes` 写入 guest 线性内存：`rusera_alloc(len)` → `memory.write`。
    /// 空 slice 返回 `(0, 0)`，不调用 alloc。
    /// fuel 已由最外层调用设置，这里与后续 guest 调用共享同一份调用预算。
    fn write_input(&mut self, bytes: &[u8], max_bytes: usize) -> Result<(u32, u32), ModError> {
        if bytes.is_empty() {
            return Ok((0, 0));
        }
        let mod_id = self.mod_id();
        if bytes.len() > max_bytes {
            return Err(ModError::GuestMemory {
                mod_id,
                what: "input buffer exceeds host limit",
            });
        }
        let r = self.f_alloc.call(&mut self.store, bytes.len() as u32);
        let ptr = match r {
            Ok(p) => p,
            Err(e) => return Err(classify_wasm(&mod_id, &e)),
        };
        if ptr == 0 {
            return Err(ModError::GuestMemory {
                mod_id,
                what: "guest alloc returned null",
            });
        }
        let r = self.memory.write(&mut self.store, ptr as usize, bytes);
        if r.is_err() {
            return Err(ModError::GuestMemory {
                mod_id,
                what: "guest memory write failed",
            });
        }
        Ok((ptr, bytes.len() as u32))
    }

    /// 归还 guest 侧输入缓冲（`rusera_free(ptr, len)`）；空缓冲不调用。
    fn free_input(&mut self, ptr: u32, len: u32) -> Result<(), ModError> {
        if len == 0 {
            return Ok(());
        }
        let mod_id = self.mod_id();
        let r = self.f_free.call(&mut self.store, (ptr, len));
        match r {
            Ok(()) => Ok(()),
            Err(e) => Err(classify_wasm(&mod_id, &e)),
        }
    }

    /// 读取并释放 guest 返回的打包输出：低 32 位 ptr、高 32 位 len；
    /// 负数表示 guest 错误码；0 表示空输出。读取后调用 `rusera_free` 归还。
    fn read_output(
        &mut self,
        packed: i64,
        mod_id: &str,
        max_bytes: usize,
    ) -> Result<Vec<u8>, ModError> {
        if packed < 0 {
            return Err(ModError::GuestError {
                mod_id: mod_id.to_string(),
                code: packed_guest_error_code(packed),
            });
        }
        if packed == 0 {
            return Ok(Vec::new());
        }
        let bits = packed as u64;
        let ptr = (bits & 0xFFFF_FFFF) as u32;
        let len = (bits >> 32) as u32;
        let len_usize = len as usize;
        if len_usize > max_bytes {
            return Err(ModError::GuestMemory {
                mod_id: mod_id.to_string(),
                what: "guest output exceeds host limit",
            });
        }
        let mut buf = vec![0u8; len_usize];
        let read = self.memory.read(&self.store, ptr as usize, &mut buf);
        if read.is_err() {
            return Err(ModError::GuestMemory {
                mod_id: mod_id.to_string(),
                what: "guest output read failed",
            });
        }
        // 释放输出同样消耗本次调用的剩余 fuel；不足/失败必须向外传播。
        let r = self.f_free.call(&mut self.store, (ptr, len));
        if let Err(e) = r {
            return Err(classify_wasm(mod_id, &e));
        }
        Ok(buf)
    }

    fn take_pending(&mut self) -> (Vec<WorldChange>, Option<&'static str>) {
        let state = self.store.data_mut();
        let quota_error = state.quota_error.take();
        state.pending_bytes = 0;
        state.pending_commands = 0;
        (std::mem::take(&mut state.pending), quota_error)
    }

    fn discard_pending(&mut self) {
        self.store.data_mut().reset_transaction();
    }

    fn poison(&mut self) {
        self.poisoned = true;
    }

    /// 执行一次 hook：写输入 → 调 `rusera_on_hook` → 归还输入 → 读/归还输出。
    fn invoke_hook(&mut self, hook: &str, input: &[u8]) -> Result<(Vec<u8>, u64), ModError> {
        let mod_id = self.mod_id();
        let fuel_limit = self.manifest.limits.fuel_per_call;
        let hook_input = encode_hook_input(hook, input).map_err(|_| ModError::HookNotDeclared(
            hook.to_string(),
        ))?;
        self.set_fuel(fuel_limit, &mod_id)?;
        let (ptr, len) = match self.write_input(&hook_input, MAX_HOST_BUFFER_BYTES) {
            Ok(v) => v,
            Err(e) => {
                self.discard_pending();
                return Err(e);
            }
        };
        let r = self.f_on_hook.call(&mut self.store, (ptr, len));
        let packed = match r {
            Ok(v) => v,
            // wasmi 调用错误必为 fatal；实例将被 poison，随后丢弃，不再用已经
            // 耗尽的预算调用 guest free（否则会掩盖首要 trap 原因）。
            Err(e) => return Err(classify_wasm(&mod_id, &e)),
        };
        self.free_input(ptr, len)?;
        let output = self.read_output(packed, &mod_id, MAX_HOST_BUFFER_BYTES)?;
        let remaining = self.remaining_fuel(&mod_id)?;
        let fuel_used = fuel_limit.saturating_sub(remaining);
        Ok((output, fuel_used))
    }

    /// 调 `rusera_snapshot` 并读/归还输出。
    fn invoke_snapshot(&mut self) -> Result<Vec<u8>, ModError> {
        let mod_id = self.mod_id();
        let fuel_limit = self.manifest.limits.fuel_per_call;
        self.set_fuel(fuel_limit, &mod_id)?;
        let result = (|| {
            let packed = self
                .f_snapshot
                .call(&mut self.store, ())
                .map_err(|e| classify_wasm(&mod_id, &e))?;
            self.read_output(packed, &mod_id, MAX_SNAPSHOT_PAYLOAD)
        })();
        // 快照必须无副作用：即使 guest 在 snapshot 里 emit 命令或写句柄，也一律丢弃。
        self.discard_pending();
        result
    }
}

fn packed_guest_error_code(packed: i64) -> i32 {
    packed.unsigned_abs().min(i32::MAX as u64) as i32
}

fn guest_error_code(rc: i32) -> i32 {
    rc.unsigned_abs().min(i32::MAX as u32) as i32
}

fn is_fatal(err: &ModError) -> bool {
    matches!(
        err,
        ModError::Trap { .. }
            | ModError::FuelExhausted { .. }
            | ModError::MemoryLimit { .. }
            | ModError::Wasm(_)
            | ModError::GuestMemory { .. }
            | ModError::WorldQuota { .. }
    )
}

/// 把 wasmi 错误归类为 fuel / 内存 / 普通 trap。
///
/// 依据 wasmi 2.0.6 源码：fuel 耗尽 → `TrapCode::OutOfFuel` / `ErrorKind::Fuel`；
/// `StoreLimits::trap_on_grow_failure(true)` 下内存增长被拒 → `TrapCode::GrowthOperationLimited`
/// （`wasmi/src/engine/executor/handler/exec.rs:457`），错误文案含
/// `MemoryError::ResourceLimiterDeniedAllocation`（"resource limiter denied allocation"）。
fn classify_wasm(mod_id: &str, err: &WasmiError) -> ModError {
    if let Some(code) = err.as_trap_code() {
        if code == TrapCode::OutOfFuel {
            return ModError::FuelExhausted {
                mod_id: mod_id.to_string(),
            };
        }
        if code == TrapCode::GrowthOperationLimited {
            return ModError::MemoryLimit {
                mod_id: mod_id.to_string(),
                message: err.to_string(),
            };
        }
    }
    match err.kind() {
        ErrorKind::Fuel(_) => ModError::FuelExhausted {
            mod_id: mod_id.to_string(),
        },
        ErrorKind::Memory(_)
        | ErrorKind::Instantiation(
            InstantiationError::FailedToInstantiateMemory(_)
            | InstantiationError::FailedToInstantiateTable(_),
        ) => ModError::MemoryLimit {
            mod_id: mod_id.to_string(),
            message: err.to_string(),
        },
        _ => ModError::Trap {
            mod_id: mod_id.to_string(),
            message: err.to_string(),
        },
    }
}

// ---------------------------------------------------------------------------
// 宿主导入函数（模块名 "rusera"）
// ---------------------------------------------------------------------------

fn read_guest(caller: &Caller<'_, HostState>, ptr: u32, len: u32) -> Result<Vec<u8>, i32> {
    let len_usize = len as usize;
    if len_usize > MAX_HOST_BUFFER_BYTES {
        return Err(ERR_BAD_ARGS);
    }
    if len_usize == 0 {
        return Ok(Vec::new());
    }
    let Some(Extern::Memory(memory)) = caller.get_export(HOST_MEMORY_EXPORT) else {
        return Err(ERR_BAD_ARGS);
    };
    let mut buf = vec![0u8; len_usize];
    memory
        .read(caller, ptr as usize, &mut buf)
        .map_err(|_| ERR_BAD_ARGS)?;
    Ok(buf)
}

fn write_guest(caller: &mut Caller<'_, HostState>, ptr: u32, bytes: &[u8]) -> Result<(), i32> {
    if bytes.is_empty() {
        return Ok(());
    }
    let Some(Extern::Memory(memory)) = caller.get_export(HOST_MEMORY_EXPORT) else {
        return Err(ERR_BAD_ARGS);
    };
    memory
        .write(caller, ptr as usize, bytes)
        .map_err(|_| ERR_BAD_ARGS)
}

fn host_log(mut caller: Caller<'_, HostState>, level: u32, ptr: u32, len: u32) {
    if !caller.data().has_cap(CAP_LOG) {
        if let Err(error) = caller.data_mut().deny("host_log", CAP_LOG) {
            caller.data_mut().note_quota(error);
        }
        return;
    }
    let bytes = match read_guest(&caller, ptr, len) {
        Ok(b) => b,
        Err(_) => {
            // host_log 的 ABI 返回 void；越界输入不能变成可信日志，也不能 panic。
            return;
        }
    };
    if bytes.len() > MAX_HOST_LOG_BYTES {
        caller.data_mut().note_quota(WorldError::QuotaExceeded("host log bytes"));
        return;
    }
    let message = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(_) => return,
    };
    let level = level.clamp(0, 255) as u8;
    let bytes = message.len() + 1;
    if let Err(error) = caller
        .data_mut()
        .queue(WorldChange::HostLog { level, message }, bytes)
    {
        caller.data_mut().note_quota(error);
    }
}

fn host_emit_commands(mut caller: Caller<'_, HostState>, ptr: u32, len: u32) -> i32 {
    let bytes = match read_guest(&caller, ptr, len) {
        Ok(b) => b,
        Err(e) => return e,
    };
    let remaining = caller
        .data()
        .max_pending
        .saturating_sub(caller.data().pending_commands);
    let cmds = match decode_commands(&bytes, remaining) {
        Ok(c) => c,
        Err(rusera_mod_sdk::wire::WireError::TooManyCommands { .. }) => {
            return ERR_TOO_MANY_COMMANDS
        }
        Err(_) => return ERR_BAD_ARGS,
    };
    // 能力闸：整批先验证，任一缺失则整批拒绝并记账（不部分入队）。
    if let Some(cmd) = cmds
        .iter()
        .find(|c| !caller.data().has_cap(c.required_capability()))
    {
        let action = cmd.action_name();
        let capability = cmd.required_capability();
        if let Err(error) = caller.data_mut().deny(action, capability) {
            caller.data_mut().note_quota(error);
        }
        return ERR_DENIED;
    }
    let count = cmds.len();
    let estimated = bytes.len();
    let state = caller.data_mut();
    let Some(next_bytes) = state.pending_bytes.checked_add(estimated) else {
        state.note_quota(WorldError::QuotaExceeded("pending transaction bytes"));
        return ERR_TOO_MANY_COMMANDS;
    };
    if next_bytes > MAX_PENDING_EFFECT_BYTES
        || state
            .pending_commands
            .checked_add(count)
            .is_none_or(|total| total > state.max_pending)
    {
        state.note_quota(WorldError::QuotaExceeded("pending transaction bytes"));
        return ERR_TOO_MANY_COMMANDS;
    }
    state.pending_bytes = next_bytes;
    state.pending_commands += count;
    state
        .pending
        .extend(cmds.into_iter().map(WorldChange::Command));
    0
}

fn pending_var(state: &HostState, name: &str) -> Option<i64> {
    state.pending.iter().rev().find_map(|change| match change {
        WorldChange::Command(Command::SetVar {
            name: pending,
            value,
        })
        | WorldChange::HostSetVar {
            name: pending,
            value,
        } if pending == name => Some(*value),
        _ => None,
    })
}

fn pending_handle(state: &HostState, id: u64) -> Option<HandleRecord> {
    state.pending.iter().rev().find_map(|change| match change {
        WorldChange::OpenHandle(record) if record.id == id => Some(record.clone()),
        _ => None,
    })
}

fn host_handle_open(
    mut caller: Caller<'_, HostState>,
    kind_ptr: u32,
    kind_len: u32,
    name_ptr: u32,
    name_len: u32,
) -> i64 {
    let kind_bytes = match read_guest(&caller, kind_ptr, kind_len) {
        Ok(b) => b,
        Err(e) => return e as i64,
    };
    let name_bytes = match read_guest(&caller, name_ptr, name_len) {
        Ok(b) => b,
        Err(e) => return e as i64,
    };
    if kind_bytes.len() > MAX_HANDLE_KIND_BYTES || name_bytes.len() > MAX_HANDLE_NAME_BYTES {
        return ERR_BAD_ARGS as i64;
    }
    let kind = match std::str::from_utf8(&kind_bytes) {
        Ok(s) => s,
        Err(_) => return ERR_BAD_ARGS as i64,
    };
    let name = match std::str::from_utf8(&name_bytes) {
        Ok(s) => s,
        Err(_) => return ERR_BAD_ARGS as i64,
    };
    if kind != HANDLE_KIND_VAR || name.is_empty() {
        return ERR_BAD_ARGS as i64;
    }
    if !caller.data().has_cap(CAP_HANDLE_VAR) {
        if let Err(error) = caller.data_mut().deny("handle.open", CAP_HANDLE_VAR) {
            caller.data_mut().note_quota(error);
        }
        return ERR_DENIED as i64;
    }
    let record = {
        let state = caller.data();
        let world = state.world.borrow();
        if world.var(name).is_none() && pending_var(state, name).is_none() {
            return ERR_NOT_FOUND as i64;
        }
        let mut id = world.next_handle_id();
        for change in &state.pending {
            if let WorldChange::OpenHandle(pending) = change {
                if pending.id >= id {
                    let Some(next) = pending.id.checked_add(1) else {
                        return ERR_TOO_MANY_COMMANDS as i64;
                    };
                    id = next;
                }
            }
        }
        if i64::try_from(id).is_err() {
            return ERR_TOO_MANY_COMMANDS as i64;
        }
        HandleRecord {
            id,
            mod_id: state.mod_id.clone(),
            generation: state.generation,
            kind: kind.to_string(),
            name: name.to_string(),
        }
    };
    let id = record.id;
    let bytes = record.mod_id.len() + record.kind.len() + record.name.len() + 64;
    if let Err(error) = caller
        .data_mut()
        .queue(WorldChange::OpenHandle(record), bytes)
    {
        caller.data_mut().note_quota(error);
        return ERR_TOO_MANY_COMMANDS as i64;
    }
    id as i64
}

fn host_handle_call(
    mut caller: Caller<'_, HostState>,
    handle: i64,
    op: u32,
    in_ptr: u32,
    in_len: u32,
    out_ptr: u32,
    out_cap: u32,
) -> i32 {
    let input = match read_guest(&caller, in_ptr, in_len) {
        Ok(b) => b,
        Err(e) => return e,
    };
    let cap = match op {
        OP_VAR_GET => CAP_VAR_READ,
        OP_VAR_SET => CAP_VAR_WRITE,
        _ => return ERR_BAD_ARGS,
    };
    if !caller.data().has_cap(cap) {
        if let Err(error) = caller.data_mut().deny("handle.call", cap) {
            caller.data_mut().note_quota(error);
        }
        return ERR_DENIED;
    }
    if handle <= 0 {
        return ERR_INVALID_HANDLE;
    }
    let handle_id = handle as u64;
    let rec = if let Some(rec) = pending_handle(caller.data(), handle_id) {
        rec
    } else {
        let state = caller.data();
        let old = state.world.borrow().handle(handle_id).cloned();
        match old {
            Some(rec) => rec,
            None => return ERR_INVALID_HANDLE,
        }
    };
    let state = caller.data();
    if rec.mod_id != state.mod_id {
        return ERR_INVALID_HANDLE;
    }
    if rec.kind != HANDLE_KIND_VAR {
        return ERR_BAD_ARGS;
    }
    if rec.generation != state.generation {
        return ERR_STALE_HANDLE;
    }
    match op {
        OP_VAR_GET => {
            if !input.is_empty() || out_cap < 8 {
                return ERR_BAD_ARGS;
            }
            let value = match pending_var(state, &rec.name) {
                Some(value) => Some(value),
                None => state.world.borrow().var(&rec.name),
            };
            let Some(value) = value else {
                return ERR_NOT_FOUND;
            };
            let bytes = value.to_le_bytes();
            if let Err(e) = write_guest(&mut caller, out_ptr, &bytes) {
                return e;
            }
            8
        }
        OP_VAR_SET => {
            if input.len() != 8 {
                return ERR_BAD_ARGS;
            }
            let mut a = [0u8; 8];
            a.copy_from_slice(&input);
            let value = i64::from_le_bytes(a);
            let name = rec.name;
            let cost = name.len() + 8;
            if let Err(error) = caller
                .data_mut()
                .queue(WorldChange::HostSetVar { name, value }, cost)
            {
                caller.data_mut().note_quota(error);
                return ERR_TOO_MANY_COMMANDS;
            }
            0
        }
        _ => ERR_BAD_ARGS,
    }
}

// ---------------------------------------------------------------------------
// 命令应用（事务式）
// ---------------------------------------------------------------------------

/// 把事务中暂存的世界变更整批预检并提交；命令能力入队时已校验。
fn apply_changes(
    world: &mut World,
    mod_id: &str,
    generation: u64,
    capabilities: &BTreeSet<String>,
    changes: Vec<WorldChange>,
) -> Result<usize, ModError> {
    let missing = changes
        .iter()
        .filter_map(|change| match change {
            WorldChange::Command(cmd) => Some(cmd),
            _ => None,
        })
        .find(|cmd| !capabilities.contains(cmd.required_capability()));
    if let Some(missing) = missing {
        let cap = missing.required_capability();
        let action = missing.action_name();
        world
            .record_denial(mod_id, generation, action, cap)
            .map_err(|e| world_quota(mod_id, e))?;
        return Err(ModError::Unauthorized {
            mod_id: mod_id.to_string(),
            action: action.to_string(),
            capability: cap.to_string(),
        });
    }
    world
        .commit_changes(changes)
        .map_err(|e| world_quota(mod_id, e))
}

fn world_quota(mod_id: &str, error: WorldError) -> ModError {
    match error {
        WorldError::QuotaExceeded(resource) => ModError::WorldQuota {
            mod_id: mod_id.to_string(),
            resource,
        },
    }
}

// ---------------------------------------------------------------------------
// 运行时
// ---------------------------------------------------------------------------

/// M5b WASM-only mod 运行时。
pub struct ModRuntime {
    engine: Engine,
    linker: Linker<HostState>,
    world: Rc<RefCell<World>>,
    mods: BTreeMap<String, ModEntry>,
    next_generation: u64,
    migrator: SnapshotMigrator,
}

impl fmt::Debug for ModRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModRuntime")
            .field("mods", &self.mods.keys().collect::<Vec<_>>())
            .field("next_generation", &self.next_generation)
            .finish()
    }
}

impl Default for ModRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl ModRuntime {
    /// 新建运行时（空迁移表）。
    pub fn new() -> Self {
        Self::with_migrator(SnapshotMigrator::new())
    }

    /// 新建运行时并安装语义快照迁移表。
    pub fn with_migrator(migrator: SnapshotMigrator) -> Self {
        let mut config = Config::default();
        // 每次 guest 调用都消耗 fuel；配额按 manifest 由宿主逐次设置。
        config.consume_fuel(true);
        // wasm start section 一律拒绝：初始化必须经显式 `rusera_init`，便于能力/事务/失败回滚。
        config.allow_start_fn(false);
        // 编译/校验发生在 Store/fuel 之外。wasmi 官方 strict 限定额（函数数/段数/
        // 局部与平均函数体大小等）把不可信模块的翻译工作压到有界规模，并启用 eager
        // 翻译，避免把不可控的首次翻译成本拖到带 fuel 的 guest 调用里。
        config.enforced_limits(EnforcedLimits::strict());
        config.compilation_mode(CompilationMode::Eager);
        let engine = Engine::new(&config);
        let mut linker = Linker::<HostState>::new(&engine);
        linker
            .func_wrap(HOST_MODULE, IMPORT_LOG, host_log)
            .expect("define host_log");
        linker
            .func_wrap(HOST_MODULE, IMPORT_EMIT_COMMANDS, host_emit_commands)
            .expect("define host_emit_commands");
        linker
            .func_wrap(HOST_MODULE, IMPORT_HANDLE_OPEN, host_handle_open)
            .expect("define host_handle_open");
        linker
            .func_wrap(HOST_MODULE, IMPORT_HANDLE_CALL, host_handle_call)
            .expect("define host_handle_call");
        Self {
            engine,
            linker,
            world: Rc::new(RefCell::new(World::new())),
            mods: BTreeMap::new(),
            next_generation: 1,
            migrator,
        }
    }

    /// 只读借用语义世界（日志/控制台/变量/句柄表/越权审计）。
    pub fn world(&self) -> std::cell::Ref<'_, World> {
        self.world.borrow()
    }

    /// 需要 `&mut ModuleHost` 的宿主初始化入口；运行期 guest 无任何 `World` 写句柄。
    pub fn world_mut(&mut self) -> std::cell::RefMut<'_, World> {
        self.world.borrow_mut()
    }

    /// 已装载 mod 的当前代际。
    pub fn generation(&self, mod_id: &str) -> Option<u64> {
        self.mods.get(mod_id).map(|e| e.generation())
    }

    /// mod 线性内存当前字节数（配额验证用）。
    pub fn memory_size_bytes(&self, mod_id: &str) -> Option<usize> {
        self.mods
            .get(mod_id)
            .map(|e| e.memory.data_size(&e.store))
    }

    /// 已装载 mod id 列表（字典序）。
    pub fn mod_ids(&self) -> Vec<String> {
        self.mods.keys().cloned().collect()
    }

    /// 解析 manifest 并装载单个 mod；返回新代际。
    pub fn load_mod(&mut self, manifest_json: &str, wasm: &[u8]) -> Result<u64, ModError> {
        let manifest = Manifest::parse(manifest_json).map_err(ModError::Manifest)?;
        self.load_mod_with(manifest, wasm)
    }

    /// 用已解析的 manifest 装载单个 mod；依赖必须已在运行时中且版本满足。
    pub fn load_mod_with(&mut self, manifest: Manifest, wasm: &[u8]) -> Result<u64, ModError> {
        self.load_mod_with_restore(manifest, wasm, None)
    }

    /// 装载单个 mod 并在 `rusera_init` 后用给定 guest payload 执行 `rusera_restore`
    /// （存档恢复路径；W15-M ③ 供 ModuleHost 接 rusera-vm-save）。
    /// `restore_payload=None` 等价全新装载。恢复失败时实例不入表，旧运行时状态不变。
    pub fn load_mod_with_restore(
        &mut self,
        manifest: Manifest,
        wasm: &[u8],
        restore_payload: Option<Vec<u8>>,
    ) -> Result<u64, ModError> {
        if self.mods.contains_key(&manifest.id) {
            return Err(ModError::AlreadyLoaded(manifest.id));
        }
        self.check_dependencies(&manifest)?;
        let (entry, generation) =
            self.prepare_instance(manifest, wasm, restore_payload.as_deref())?;
        let id = entry.manifest.id.clone();
        self.mods.insert(id, entry);
        Ok(generation)
    }

    /// 装载 mod 并从宿主快照信封恢复：schema 一致直接 restore；不一致经
    /// [`SnapshotMigrator`] 迁移到当前 manifest schema 后 restore。
    /// `snapshot=None` 走全新 init。快照损坏/迁移失败返回 [`ModError::Snapshot`]。
    pub fn load_mod_with_snapshot(
        &mut self,
        manifest: Manifest,
        wasm: &[u8],
        snapshot: Option<ModSnapshot>,
    ) -> Result<u64, ModError> {
        let payload = match snapshot {
            None => None,
            Some(snapshot) if snapshot.mod_id != manifest.id => {
                return Err(ModError::Snapshot(SnapshotError::ModIdMismatch {
                    expected: manifest.id,
                    found: snapshot.mod_id,
                }))
            }
            Some(snapshot) if snapshot.state_schema == manifest.state_schema => {
                Some(snapshot.payload)
            }
            Some(snapshot) => {
                let migrated = self
                    .migrator
                    .migrate(snapshot.state_schema, manifest.state_schema, &snapshot.payload)
                    .map_err(ModError::Snapshot)?;
                Some(migrated)
            }
        };
        self.load_mod_with_restore(manifest, wasm, payload)
    }

    /// 批量装载：解析全部 manifest → 依赖拓扑排序（依赖先于依赖者）→ 整批预校验
    /// 依赖版本 → 按序装载。排序/版本错误在装载任何实例前返回；若某个 wasm 编译
    /// 失败，此前已成功装载的实例保留在运行时里。
    ///
    /// `mods` 的每项是 `(manifest_json, wasm_bytes)`；返回实际装载顺序。
    pub fn load_all(&mut self, mods: &[(String, Vec<u8>)]) -> Result<Vec<String>, ModError> {
        let mut parsed: Vec<(Manifest, &[u8])> = Vec::with_capacity(mods.len());
        for (json, wasm) in mods {
            let m = Manifest::parse(json).map_err(ModError::Manifest)?;
            if self.mods.contains_key(&m.id) {
                return Err(ModError::AlreadyLoaded(m.id.clone()));
            }
            parsed.push((m, wasm));
        }
        let manifests: Vec<Manifest> = parsed.iter().map(|(m, _)| m.clone()).collect();
        let order = plan_load_order(&manifests).map_err(ModError::LoadOrder)?;
        let by_id: BTreeMap<&str, &(Manifest, &[u8])> =
            parsed.iter().map(|p| (p.0.id.as_str(), p)).collect();
        for (m, _) in &parsed {
            for dep in &m.dependencies {
                let Some((dep_manifest, _)) = by_id.get(dep.id.as_str()) else {
                    // plan_load_order 已保证不会走到这里。
                    return Err(ModError::DependencyUnsatisfied {
                        mod_id: m.id.clone(),
                        dependency: dep.id.clone(),
                        required: dep.min_version,
                    });
                };
                if dep_manifest.version < dep.min_version {
                    return Err(ModError::DependencyUnsatisfied {
                        mod_id: m.id.clone(),
                        dependency: dep.id.clone(),
                        required: dep.min_version,
                    });
                }
            }
        }
        // 批量装载是原子操作：任一实例准备失败，移除本批已入表实例并恢复世界与
        // 代际计数，不能留下半批 mod 或 init 阶段写出的半截副作用。
        let world_backup = self.world.borrow().clone();
        let next_generation_backup = self.next_generation;
        let mut loaded = Vec::with_capacity(order.len());
        for id in order {
            let (manifest, wasm) = match by_id.get(id.as_str()).map(|(m, w)| ((*m).clone(), *w)) {
                Some(entry) => entry,
                None => {
                    return Err(ModError::Wasm(format!(
                        "internal load order references unknown mod {id:?}"
                    )))
                }
            };
            if let Err(error) = self.load_mod_with(manifest, wasm) {
                for loaded_id in &loaded {
                    self.mods.remove(loaded_id);
                }
                *self.world.borrow_mut() = world_backup;
                self.next_generation = next_generation_backup;
                return Err(error);
            }
            loaded.push(id);
        }
        Ok(loaded)
    }

    /// 卸载 mod；其句柄记录保留，后续旧句柄调用按代际得到 `ERR_STALE_HANDLE`。
    pub fn unload_mod(&mut self, mod_id: &str) -> Result<(), ModError> {
        match self.mods.remove(mod_id) {
            Some(_) => Ok(()),
            None => Err(ModError::UnknownMod(mod_id.to_string())),
        }
    }

    /// 调用 mod 的具名 hook；返回输出与本次 fuel 消耗、实际应用命令数。
    ///
    /// - `HookNotDeclared`：hook 未在 manifest `hooks` 声明；
    /// - `GuestError`：guest 主动返回错误（副作用整批丢弃）；
    /// - `Unauthorized`：pending 中出现 manifest 未授权能力的命令（防御性二次校验；正常路径
    ///   在 `host_emit_commands` 已按批拒绝并让 guest 拿到 `ERR_DENIED`）；
    /// - fatal 错误（trap/fuel/内存/guest 内存违规）会把实例 poisoned，
    ///   之后调用返回 `Poisoned`；恢复路径是 `unload_mod` 后重新 `load_mod`
    ///   （poisoned 实例的 `replace_mod` 同样被拒，防止从损坏状态取快照）。
    pub fn call_hook(
        &mut self,
        mod_id: &str,
        hook: &str,
        input: &[u8],
    ) -> Result<HookResult, ModError> {
        let Some(entry) = self.mods.get_mut(mod_id) else {
            return Err(ModError::UnknownMod(mod_id.to_string()));
        };
        if entry.poisoned {
            return Err(ModError::Poisoned(mod_id.to_string()));
        }
        if !entry.manifest.has_hook(hook) {
            return Err(ModError::HookNotDeclared(hook.to_string()));
        }
        let generation = entry.generation();
        match entry.invoke_hook(hook, input) {
            Ok((output, fuel_used)) => {
                let (pending, quota_error) = entry.take_pending();
                if let Some(resource) = quota_error {
                    entry.poison();
                    return Err(ModError::WorldQuota {
                        mod_id: mod_id.to_string(),
                        resource,
                    });
                }
                let applied = {
                    let mut world = self.world.borrow_mut();
                    apply_changes(
                        &mut world,
                        mod_id,
                        generation,
                        &entry.manifest.capabilities,
                        pending,
                    )
                };
                match applied {
                    Ok(commands_applied) => Ok(HookResult {
                        output,
                        fuel_used,
                        commands_applied,
                    }),
                    Err(e) => {
                        if matches!(e, ModError::WorldQuota { .. }) {
                            entry.poison();
                        }
                        Err(e)
                    }
                }
            }
            Err(e) => {
                entry.discard_pending();
                if is_fatal(&e) {
                    entry.poison();
                }
                Err(e)
            }
        }
    }

    /// 读取 mod 当前语义快照（宿主信封 + guest payload；不含 fuel）。
    pub fn snapshot_mod(&mut self, mod_id: &str) -> Result<ModSnapshot, ModError> {
        let Some(entry) = self.mods.get_mut(mod_id) else {
            return Err(ModError::UnknownMod(mod_id.to_string()));
        };
        if entry.poisoned {
            return Err(ModError::Poisoned(mod_id.to_string()));
        }
        let generation = entry.generation();
        let state_schema = entry.manifest.state_schema;
        match entry.invoke_snapshot() {
            Ok(payload) => Ok(ModSnapshot::new(mod_id, generation, state_schema, payload)),
            Err(e) => {
                if is_fatal(&e) {
                    entry.poison();
                }
                Err(e)
            }
        }
    }

    /// 解析 manifest JSON 并热替换已装载 mod；返回新代际。
    pub fn replace_mod(
        &mut self,
        mod_id: &str,
        manifest_json: &str,
        wasm: &[u8],
    ) -> Result<u64, ModError> {
        let manifest = Manifest::parse(manifest_json).map_err(ModError::Manifest)?;
        self.replace_mod_with(mod_id, manifest, wasm)
    }

    /// 用已解析 manifest 热替换：旧快照 →（schema 不同则迁移）→ 新实例
    /// `init` + `restore` → 换入。任何失败旧实例保持原样可继续使用。
    pub fn replace_mod_with(
        &mut self,
        mod_id: &str,
        manifest: Manifest,
        wasm: &[u8],
    ) -> Result<u64, ModError> {
        if manifest.id != mod_id {
            return Err(ModError::ReplacementIdMismatch {
                expected: mod_id.to_string(),
                found: manifest.id,
            });
        }
        let Some(old) = self.mods.get(mod_id) else {
            return Err(ModError::UnknownMod(mod_id.to_string()));
        };
        if old.poisoned {
            return Err(ModError::Poisoned(mod_id.to_string()));
        }
        self.check_dependencies(&manifest)?;
        // 读取旧快照属于热替换的准备步骤；失败时不能把旧实例 poison，否则违背
        // 「任何失败旧实例仍可继续使用」。快照调用的暂存副作用由 invoke_snapshot 丢弃。
        let (old_schema, old_payload) = {
            let Some(old) = self.mods.get_mut(mod_id) else {
                return Err(ModError::UnknownMod(mod_id.to_string()));
            };
            let schema = old.manifest.state_schema;
            match old.invoke_snapshot() {
                Ok(payload) => (schema, payload),
                Err(error) => return Err(error),
            }
        };
        let migrated = if old_schema == manifest.state_schema {
            old_payload
        } else {
            self.migrator
                .migrate(old_schema, manifest.state_schema, &old_payload)
                .map_err(ModError::Snapshot)?
        };
        let (entry, generation) = self.prepare_instance(manifest, wasm, Some(&migrated))?;
        self.mods.insert(mod_id.to_string(), entry);
        Ok(generation)
    }

    /// 读取内部世界（测试/集成用）：返回 RefCell 借用守卫。
    pub fn world_borrow(&self) -> std::cell::Ref<'_, World> {
        self.world.borrow()
    }

    // ---- 内部 ----

    fn check_dependencies(&self, manifest: &Manifest) -> Result<(), ModError> {
        for dep in &manifest.dependencies {
            let Some(loaded) = self.mods.get(&dep.id) else {
                return Err(ModError::DependencyUnsatisfied {
                    mod_id: manifest.id.clone(),
                    dependency: dep.id.clone(),
                    required: dep.min_version,
                });
            };
            if loaded.manifest.version < dep.min_version {
                return Err(ModError::DependencyUnsatisfied {
                    mod_id: manifest.id.clone(),
                    dependency: dep.id.clone(),
                    required: dep.min_version,
                });
            }
        }
        Ok(())
    }

    fn compile(&self, wasm: &[u8]) -> Result<Module, ModError> {
        if wasm.len() > MAX_WASM_BYTES {
            return Err(ModError::Wasm(format!(
                "module too large: {} bytes (limit {MAX_WASM_BYTES})",
                wasm.len()
            )));
        }
        Module::new(&self.engine, wasm).map_err(|e| ModError::Wasm(e.to_string()))
    }

    /// 编译 → 实例化 → 收集导出 → 校验 ABI/schema → `init` → 可选 `restore` →
    /// 应用 init 阶段命令；全部成功才递增代际。
    fn prepare_instance(
        &mut self,
        manifest: Manifest,
        wasm: &[u8],
        restore_payload: Option<&[u8]>,
    ) -> Result<(ModEntry, u64), ModError> {
        let module = self.compile(wasm)?;
        let generation = self.next_generation;
        let mut entry = self.build_entry(&manifest, module, generation)?;
        self.prepare_entry(&mut entry, restore_payload)?;
        self.next_generation += 1;
        Ok((entry, generation))
    }

    fn build_entry(
        &self,
        manifest: &Manifest,
        module: Module,
        generation: u64,
    ) -> Result<ModEntry, ModError> {
        let mod_id = manifest.id.clone();
        let limits = StoreLimitsBuilder::new()
            .memory_size(manifest.limits.memory_bytes)
            .table_elements(MAX_TABLE_ELEMENTS)
            .instances(1)
            .memories(1)
            .tables(1)
            .trap_on_grow_failure(true)
            .build();
        let state = HostState {
            mod_id: mod_id.clone(),
            generation,
            capabilities: manifest.capabilities.clone(),
            world: Rc::clone(&self.world),
            limits,
            pending: Vec::new(),
            pending_bytes: 0,
            pending_commands: 0,
            max_pending: manifest.limits.max_commands_per_flush,
            quota_error: None,
        };
        let mut store = Store::new(&self.engine, state);
        store.limiter(|s: &mut HostState| -> &mut dyn ResourceLimiter { &mut s.limits });
        store
            .set_fuel(manifest.limits.fuel_per_call)
            .map_err(|e| classify_wasm(&mod_id, &e))?;
        let instance = self
            .linker
            .instantiate_and_start(&mut store, &module)
            .map_err(|e| classify_wasm(&mod_id, &e))?;

        let memory = match instance.get_export(&store, HOST_MEMORY_EXPORT) {
            Some(Extern::Memory(m)) => m,
            _ => return Err(ModError::MissingExport(HOST_MEMORY_EXPORT)),
        };
        let f_abi: TypedFunc<(), u32> = instance
            .get_typed_func(&store, EXPORT_ABI_VERSION)
            .map_err(|_| ModError::MissingExport(EXPORT_ABI_VERSION))?;
        let f_schema: TypedFunc<(), u32> = instance
            .get_typed_func(&store, EXPORT_STATE_SCHEMA)
            .map_err(|_| ModError::MissingExport(EXPORT_STATE_SCHEMA))?;
        let f_alloc: TypedFunc<u32, u32> = instance
            .get_typed_func(&store, EXPORT_ALLOC)
            .map_err(|_| ModError::MissingExport(EXPORT_ALLOC))?;
        let f_free: TypedFunc<(u32, u32), ()> = instance
            .get_typed_func(&store, EXPORT_FREE)
            .map_err(|_| ModError::MissingExport(EXPORT_FREE))?;
        let f_init: TypedFunc<(), i32> = instance
            .get_typed_func(&store, EXPORT_INIT)
            .map_err(|_| ModError::MissingExport(EXPORT_INIT))?;
        let f_on_hook: TypedFunc<(u32, u32), i64> = instance
            .get_typed_func(&store, EXPORT_ON_HOOK)
            .map_err(|_| ModError::MissingExport(EXPORT_ON_HOOK))?;
        let f_snapshot: TypedFunc<(), i64> = instance
            .get_typed_func(&store, EXPORT_SNAPSHOT)
            .map_err(|_| ModError::MissingExport(EXPORT_SNAPSHOT))?;
        let f_restore: TypedFunc<(u32, u32), i32> = instance
            .get_typed_func(&store, EXPORT_RESTORE)
            .map_err(|_| ModError::MissingExport(EXPORT_RESTORE))?;

        // ABI 与 state_schema 在 init 前校验：不一致不产生任何副作用。
        let abi = f_abi
            .call(&mut store, ())
            .map_err(|e| classify_wasm(&mod_id, &e))?;
        if abi != ABI_VERSION {
            return Err(ModError::AbiMismatch {
                declared: abi,
                expected: ABI_VERSION,
            });
        }
        let schema = f_schema
            .call(&mut store, ())
            .map_err(|e| classify_wasm(&mod_id, &e))?;
        if schema != manifest.state_schema as u32 {
            return Err(ModError::StateSchemaMismatch {
                declared: schema.min(u16::MAX as u32) as u16,
                expected: manifest.state_schema,
            });
        }
        // ABI/schema 探测函数不是初始化阶段，不得把其中偷跑的命令留到 init。
        store.data_mut().reset_transaction();

        Ok(ModEntry {
            manifest: manifest.clone(),
            store,
            memory,
            f_alloc,
            f_free,
            f_init,
            f_on_hook,
            f_snapshot,
            f_restore,
            poisoned: false,
        })
    }

    /// 实例初始化：`rusera_init` → 可选 `rusera_restore` → 应用 init 命令。
    fn prepare_entry(
        &mut self,
        entry: &mut ModEntry,
        restore_payload: Option<&[u8]>,
    ) -> Result<(), ModError> {
        let mod_id = entry.mod_id();
        let fuel = entry.manifest.limits.fuel_per_call;
        entry.set_fuel(fuel, &mod_id)?;
        let rc = match entry.f_init.call(&mut entry.store, ()) {
            Ok(v) => v,
            Err(e) => return Err(classify_wasm(&mod_id, &e)),
        };
        if rc != 0 {
            return Err(ModError::InitFailed {
                mod_id,
                code: guest_error_code(rc),
            });
        }
        if let Some(payload) = restore_payload {
            if payload.len() > MAX_SNAPSHOT_PAYLOAD {
                return Err(ModError::Snapshot(SnapshotError::PayloadTooLarge));
            }
            entry.set_fuel(fuel, &mod_id)?;
            let (ptr, len) = entry.write_input(payload, MAX_SNAPSHOT_PAYLOAD)?;
            let rc = match entry.f_restore.call(&mut entry.store, (ptr, len)) {
                Ok(v) => v,
                Err(e) => return Err(classify_wasm(&mod_id, &e)),
            };
            entry.free_input(ptr, len)?;
            if rc != 0 {
                return Err(ModError::GuestError {
                    mod_id,
                    code: guest_error_code(rc),
                });
            }
        }
        let (pending, quota_error) = entry.take_pending();
        if let Some(resource) = quota_error {
            return Err(ModError::WorldQuota {
                mod_id,
                resource,
            });
        }
        if !pending.is_empty() {
            let gen = entry.generation();
            let mut world = self.world.borrow_mut();
            apply_changes(
                &mut world,
                &mod_id,
                gen,
                &entry.manifest.capabilities,
                pending,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusera_mod_sdk::abi::{CAP_CONSOLE_WRITE, CAP_NOTIFY, CAP_SCHEDULE};

    #[test]
    fn apply_commands_rejects_whole_batch_when_any_capability_missing() {
        let mut world = World::new();
        let mut caps = BTreeSet::new();
        caps.insert(CAP_LOG.to_string());
        let cmds = vec![
            Command::Log {
                level: 1,
                message: "ok".into(),
            },
            Command::SetVar {
                name: "affection".into(),
                value: 99,
            },
        ];
        let changes = cmds.into_iter().map(WorldChange::Command).collect();
        let err = apply_changes(&mut world, "m", 1, &caps, changes).unwrap_err();
        match err {
            ModError::Unauthorized {
                mod_id,
                action,
                capability,
            } => {
                assert_eq!(mod_id, "m");
                assert_eq!(action, "cmd.var.write");
                assert_eq!(capability, CAP_VAR_WRITE);
            }
            other => panic!("unexpected error: {other:?}"),
        }
        // 整批拒绝：日志没进、变量没改、未计已应用命令；越权已记账。
        assert!(world.logs().is_empty());
        assert_eq!(world.var("affection"), None);
        assert_eq!(world.applied_commands(), 0);
        assert_eq!(world.denied().len(), 1);
    }

    #[test]
    fn apply_commands_applies_in_order_and_counts() {
        let mut world = World::new();
        let mut caps = BTreeSet::new();
        for c in [
            CAP_LOG,
            CAP_CONSOLE_WRITE,
            CAP_VAR_WRITE,
            CAP_SCHEDULE,
            CAP_NOTIFY,
        ] {
            caps.insert(c.to_string());
        }
        let cmds = vec![
            Command::Log {
                level: 2,
                message: "hi".into(),
            },
            Command::WriteConsole("line".into()),
            Command::SetVar {
                name: "affection".into(),
                value: 7,
            },
            Command::Schedule {
                delay: 10,
                name: "hello.ping".into(),
            },
            Command::Notify {
                channel: "hello.greet".into(),
                payload: vec![1, 2],
            },
        ];
        let changes = cmds.into_iter().map(WorldChange::Command).collect();
        let n = apply_changes(&mut world, "m", 1, &caps, changes).unwrap();
        assert_eq!(n, 5);
        assert_eq!(world.logs(), &[(2, "hi".to_string())]);
        assert_eq!(world.console(), &["line".to_string()]);
        assert_eq!(world.var("affection"), Some(7));
        assert_eq!(world.scheduled(), &[(10, "hello.ping".to_string())]);
        assert_eq!(
            world.notifications(),
            &[("hello.greet".to_string(), vec![1, 2])]
        );
        assert_eq!(world.applied_commands(), 5);
        assert!(world.denied().is_empty());
    }

    #[test]
    fn guest_error_code_never_overflows_on_i32_min() {
        assert_eq!(guest_error_code(i32::MIN), i32::MAX);
        assert_eq!(packed_guest_error_code(i64::MIN), i32::MAX);
        assert_eq!(guest_error_code(-6), 6);
    }
}
