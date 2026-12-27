//! Session 对外存档/读档 API（W15-SaveCfg P3-①②）。
//!
//! 本模块把 `rusera-vm-save` 的槽位编排（[`rusera_vm_save::save_slot`] /
//! [`rusera_vm_save::load_slot`]：SaveBridge 抓取/恢复、备份轮转、UniqueCode/版本门控）
//! 接到 [`Session`] 上，并提供：
//!
//! 1. **槽位 API**：[`Session::save_to_slot`] / [`Session::load_from_slot`]，走
//!    [`SavePort`] 字节端口 + 可选 [`SlotBackup`]，宿主（realturn/Android 壳）只负责提供
//!    端口与内核状态适配器。
//! 2. **会话快照 API**：[`Session::save_snapshot`] / [`Session::restore_snapshot`]，
//!    信封 = 槽位存档字节 + 625 槽 SFMT 活 RNG + `total_executed`/`console_cursor`/
//!    `state`/`wait` 一致性标量。恢复后调用栈/输入草稿不还原（对齐 C# `LOADDATA`
//!    只还原变量面、不还原调用栈的语义，见 `VariableEvaluator.cs:2609-2670`）。
//! 3. **双 RNG 边界（W16-L5 已覆盖，W17-L5 明确不合并）**：
//!    - `KernelExec.rng`（`RAND` 伪变量 + STRDATA 选组用 SFMT，C# `VariableEvaluator.cs:28`
//!      `private MTRandom rand`、`:217-238` Randomize/InitRanddata/DumpRanddata）；
//!    - `HostBundle.rng`（状态化 `RAND` 内建经 `RngPort`，`rusera-vm-host/src/rng.rs`）。
//!    两者是**各自独立的 625 槽 SFMT 引擎**（exec/host 所有权，本 lane 不越权合并）：
//!    快照信封 v3 同时承载两份状态字，恢复时分别回装；W17 测试锁定「两份状态字独立、
//!    互不影响」，**不声称已合并**。生产游戏存档的 RNG 状态原版经 `DUMPRAND → RANDDATA`
//!    全局变量入档（Kotlin `StatementExecutor.kt:551-565`、`SaveFormat.kt:67`），由
//!    SaveBridge 变量面承载，`.sav` 容器不重复编码活引擎状态。
//! 4. **EffectiveConfig 边界（W16-L5）**：配置是宿主侧 `emuera.config` 面，**不进 `.sav`
//!    变量容器**（`SaveBridge` 只抓 `VariableStore`）；跨进程读档由宿主重新装载配置后经
//!    [`Session::set_effective_config`] / `SessionOptions` 重注入。快照信封 v3 额外携带
//!    配置原始大写表，供同进程恢复时回注内核 GETCONFIG 表并同步 `SessionOptions`。
//! 5. **命令流（W16-L5）**：[`crate::session::command::SessionCommand`] +
//!    [`Session::handle_command`] 把上述四类操作收敛为单入口，成功后追加
//!    [`SessionEvent`]（SlotSaved/SlotLoaded/SnapshotSaved/SnapshotRestored）；
//!    宿主无需手拆 kernel/host。
//! 6. **用户全局帧（W17-L5）**：`KernelExec.globals_int/str`
//!    （`VAR_GLOBAL_INT/STR`，区别于 SaveBridge 抓取的系统 `VariableStore`）在 v3 信封中
//!    按 `(槽位, 值)` 捕获（长度取 `FlatStmtSource::global_counts`，值取
//!    `KernelExec::global_int/global_str`）；读档经 `KernelExec::load_user_globals`
//!    批量回装活帧（越界槽跳过），并被 `w17_save_globals.rs` e2e 锁定。
//! 7. **控制台环（W17-L5 口径：只回滚读取游标，不回滚块内容）**：Session 只持有
//!    `console_cursor`（读 `KernelExec` 有界控制台保留窗口的单调游标，
//!    `KernelExec::console_delta(since)` 不消费/不清空）。快照恢复把游标复位到存档值；
//!    内核控制台保留窗口（exec 所有权，L33-P2-7 起有界，窗口前方块可被淘汰）与宿主
//!    `HostConsole` 缓冲**不随快照回滚**。若恢复后的游标已滚出窗口，下一次读取得到
//!    `seq_base > 游标` 的新全屏窗口，调用方重置显示态后重建。
//!    这与 C# `LOADDATA` 只还原变量面、不回滚控制台历史一致；若需整屏回滚，需 exec 提供
//!    控制台块截断/快照 API 或 desktop/realturn 显示层环存储配合（见文末接线点）。
//!
//! ## Kernel 访问器
//! `KernelExec::system_store/system_store_mut/rng_state_words/load_rng_state_words`
//! 已由 W15-Kernel 合流；[`SessionSaveState`] trait 缝保留给 mock/外部适配器，
//! `KernelExec<S>` 直接实现该 trait。`w15-kernel-accessors` feature 保留为兼容开关，
//! 会话命令流默认走内核直连路径。
//!
//! 锚点：C# `VariableEvaluator.cs:2609-2642`（读档头序：文件类型/UniqueCode/版本门控后
//! 先复位变量再 apply）、`:2513-2589`（LOADGLOBAL 门控序）、`:28/:217-230`（RNG）；
//! `GameBase.cs:60-80`（UniqueCode/CheckVersion 三分支）；
//! Kotlin `FileSystemOps.kt:488-499`（`.bak` 事务备份）、`SaveService.kt`（编排）。
//!
//! ## 控制台内容边界（W17-L5）
//! - 快照**只回滚读取游标**，不回滚控制台块内容；当前恢复调用方仍只复位
//!   `console_cursor`，不重写 exec 保留窗口或宿主 `HostConsole`。
//! - 窗口淘汰属 exec 保留策略（`ConsoleRetention`）：旧块被淘汰后无法按 seq 回滚重放，
//!   慢游标读取会降级为窗口全屏快照（`seq_base > 请求起点`）；需要整屏回滚时由显示层
//!   使用 `console_snapshot_delta` 新建模型重建。

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use rusera_vm_config::EffectiveConfig;
use rusera_vm_ports::save::{SavePort, SavePortError, SaveSlot};
use rusera_vm_rng::RANDDATA_LEN;
use rusera_vm_save::bridge::{ApplyReport, BridgeOptions, SaveMeta};
use rusera_vm_save::text::{TextExtensionSegments, TextReadOptions};
use rusera_vm_save::{
    load_slot, save_slot, BackupPolicy, GameBaseData, SlotBackup, SlotLoadOutcome, SlotLoadRequest,
    SlotSaveError, SlotSaveOutcome, SlotSaveRequest,
};
use rusera_vm_store::VariableStore;

use super::{Session, SessionEvent, SessionState, WaitKind};
use rusera_vm_exec::FlatStmtSource;

/// 会话存档所需的内核状态面（W15-Kernel 访问器合流前的可编译缝）。
///
/// 合流后由 `KernelExec<S>` 直接实现（见本模块 feature 适配）；合流前宿主/测试可提供
/// 自己的适配器（例如持有 `VariableStore` + RNG 数组的 mock）。
pub trait SessionSaveState {
    /// 内核系统变量仓储（SaveBridge 抓取源）。
    fn system_store(&self) -> &VariableStore;
    /// 内核系统变量仓储（读档 apply 目标）。
    fn system_store_mut(&mut self) -> &mut VariableStore;
    /// 625 槽 SFMT 活 RNG 状态（STRDATA 选择随机源）。
    fn rng_state_words(&self) -> [u64; RANDDATA_LEN];
    /// 恢复 625 槽 SFMT 活 RNG 状态。
    fn load_rng_state_words(&mut self, words: &[u64; RANDDATA_LEN]);
}

/// Session 存档/读档错误。
#[derive(Debug)]
pub enum SessionSaveError {
    /// 槽位编排错误（门控/编解码/桥接/备份）。
    Slot(SlotSaveError),
    /// 槽位端口 IO 错误。
    Port(SavePortError),
    /// 快照文件 IO 错误。
    Io(std::io::Error),
    /// 原子写快照失败（含快路与退路诊断）。
    Write(String),
    /// 快照信封损坏/版本不符/槽位不符。
    Snapshot(String),
    /// RNG 词数不符（应为 625）。
    RngLength { expected: usize, found: usize },
}

impl std::fmt::Display for SessionSaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionSaveError::Slot(e) => write!(f, "session save: {e}"),
            SessionSaveError::Port(e) => write!(f, "session save port: {e}"),
            SessionSaveError::Io(e) => write!(f, "session snapshot io: {e}"),
            SessionSaveError::Write(m) => write!(f, "session snapshot write: {m}"),
            SessionSaveError::Snapshot(m) => write!(f, "session snapshot: {m}"),
            SessionSaveError::RngLength { expected, found } => {
                write!(
                    f,
                    "rng state length mismatch: expected {expected}, found {found}"
                )
            }
        }
    }
}

impl std::error::Error for SessionSaveError {}

impl From<SlotSaveError> for SessionSaveError {
    fn from(e: SlotSaveError) -> Self {
        SessionSaveError::Slot(e)
    }
}
impl From<SavePortError> for SessionSaveError {
    fn from(e: SavePortError) -> Self {
        SessionSaveError::Port(e)
    }
}
impl From<std::io::Error> for SessionSaveError {
    fn from(e: std::io::Error) -> Self {
        SessionSaveError::Io(e)
    }
}

/// 槽位写档结果（在 save crate 结果上附带活 RNG 快照，供宿主写 sidecar/日志）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSlotSaveOutcome {
    pub slot: i32,
    pub bytes: usize,
    pub backup_path: Option<String>,
    /// 写档瞬间的 625 槽 SFMT 状态（原版生产路径另由 RANDDATA 全局变量入档）。
    pub rng_words: [u64; RANDDATA_LEN],
}

/// 快照恢复结果。
#[derive(Clone, Debug)]
pub struct SessionSnapshotRestore {
    pub report: ApplyReport,
    /// KernelExec 活 RNG（RAND 伪变量 / STRDATA 选组）已恢复。
    pub rng_restored: bool,
    /// HostBundle 活 RNG（状态化 `RAND` 内建经 RngPort）已恢复。
    pub host_rng_restored: bool,
    /// 快照携带的 EffectiveConfig 原始表已回注内核。
    pub config_restored: bool,
    /// 快照携带的用户全局帧槽位数（INT+STR；W17 已随信封捕获）。
    pub user_globals_captured: usize,
    /// 用户全局帧是否已回装活 `KernelExec.globals_*`（经 `load_user_globals`）。
    pub user_globals_restored: bool,
    pub state: SessionState,
    pub wait: Option<WaitKind>,
}

// ---------------------------------------------------------------------------
// 快照信封（确定性小端二进制，无 serde 依赖）
// ---------------------------------------------------------------------------

const SNAP_MAGIC: &[u8; 8] = b"RUSERASN";
/// W16-L5：v2 追加 host RNG 625 槽、EffectiveConfig 原始表、finished_value/时钟标量。
/// W17-L5：v3 追加用户全局帧 `globals_int/str`（`(槽位, 值)` 列表）。
/// W28-L4：v4 追加链 B 宿主对话框等待标记 `host_input_await`（host await 中途存/恢复保真）。
/// v5 追加写侧文本段集（Classic6/Float9），恢复时按同一段集读文本档；v4 兼容读为 Classic6。
const SNAP_VERSION: u32 = 5;
const SNAP_MIN_VERSION: u32 = 4;

/// 会话快照：槽位存档字节 + 双活 RNG + 配置副本 + 会话一致性标量。
#[derive(Clone, Debug)]
pub struct SessionSnapshot {
    pub slot: i32,
    /// KernelExec SFMT 625 槽（RAND 伪变量 / STRDATA）。
    pub rng_words: [u64; RANDDATA_LEN],
    /// HostBundle SFMT 625 槽（状态化 RAND 内建）。
    pub host_rng_words: [u64; RANDDATA_LEN],
    pub total_executed: u64,
    pub console_cursor: u64,
    pub state: SessionState,
    pub wait: Option<WaitKind>,
    /// W28-L4：链 B 宿主对话框等待标记（SHOP/TRAIN 菜单 host await）。true 时控制台
    /// `WaitMachine` 与 `inputs` 队列都不服务本等待；恢复后必须保真，避免 host 菜单
    /// 等待被误当链 A 控制台等待而喂陈旧事件（对齐链 B 隔离语义，见 `Session` 字段注）。
    pub host_input_await: bool,
    /// 最近一次 Returned 返回值（Finished 态一致性）。
    pub finished_value: Option<i64>,
    /// 最近 tick/调用边界时钟（恢复后等待超时判据起点）。
    pub clock_ms: u64,
    /// 进入当前输入等待的时钟（Text 超时判据起点）。
    pub wait_entered_ms: u64,
    /// 写档时使用的文本扩展段集；v4 旧信封缺省为 Classic6。
    pub text_segments: TextExtensionSegments,
    /// 生效配置原始大写键值表（EffectiveConfig.config_map 副本；确定性有序编码）。
    pub config_map: BTreeMap<String, String>,
    /// W17-L5：用户全局 INT 帧（`KernelExec.globals_int`，VAR_GLOBAL_INT），`(槽位, 值)`。
    pub user_globals_int: Vec<(u32, i64)>,
    /// 用户全局 STR 帧（`KernelExec.globals_str`，VAR_GLOBAL_STR），`(槽位, UTF-16 units)`；
    /// 原样承载孤立代理项，不做有损 UTF-8 转换。
    pub user_globals_str: Vec<(u32, Vec<u16>)>,
    pub save_bytes: Vec<u8>,
}

fn state_code(state: SessionState) -> u8 {
    match state {
        SessionState::Title => 0,
        SessionState::Initialize => 1,
        SessionState::Running => 2,
        SessionState::WaitInput => 3,
        SessionState::Finished => 4,
        SessionState::Fault => 5,
    }
}

fn state_from_code(code: u8) -> Option<SessionState> {
    Some(match code {
        0 => SessionState::Title,
        1 => SessionState::Initialize,
        2 => SessionState::Running,
        3 => SessionState::WaitInput,
        4 => SessionState::Finished,
        5 => SessionState::Fault,
        _ => return None,
    })
}

fn wait_code(wait: Option<WaitKind>) -> (u8, u64) {
    match wait {
        None => (0, 0),
        Some(WaitKind::Input) => (1, 0),
        Some(WaitKind::Time { until_ms }) => (2, until_ms),
        Some(WaitKind::OpeningMenu) => (3, 0),
    }
}

/// 编码快照为字节流（v2 确定性小端布局）。
pub fn encode_snapshot(snap: &SessionSnapshot) -> Vec<u8> {
    let config_bytes: usize = snap
        .config_map
        .iter()
        .map(|(k, v)| 4 + k.len() + 4 + v.len())
        .sum();
    let globals_bytes: usize = 8
        + snap.user_globals_int.len() * (4 + 8)
        + 8
        + snap
            .user_globals_str
            .iter()
            .map(|(_, units)| 4 + 4 + units.len() * 2)
            .sum::<usize>();
    let mut out = Vec::with_capacity(
        8 + 4
            + 4
            + RANDDATA_LEN * 8
            + 8
            + 8
            + 1
            + 1
            + 1
            + 8
            + 1
            + 8
            + 8
            + RANDDATA_LEN * 8
            + 8
            + config_bytes
            + globals_bytes
            + 8
            + snap.save_bytes.len(),
    );
    out.extend_from_slice(SNAP_MAGIC);
    out.extend_from_slice(&SNAP_VERSION.to_le_bytes());
    out.extend_from_slice(&snap.slot.to_le_bytes());
    for word in &snap.rng_words {
        out.extend_from_slice(&word.to_le_bytes());
    }
    out.extend_from_slice(&snap.total_executed.to_le_bytes());
    out.extend_from_slice(&snap.console_cursor.to_le_bytes());
    out.push(state_code(snap.state));
    let (wait_tag, wait_until) = wait_code(snap.wait);
    out.push(wait_tag);
    out.extend_from_slice(&wait_until.to_le_bytes());
    out.push(u8::from(snap.host_input_await));
    match snap.finished_value {
        Some(v) => {
            out.push(1);
            out.extend_from_slice(&v.to_le_bytes());
        }
        None => out.push(0),
    }
    out.extend_from_slice(&snap.clock_ms.to_le_bytes());
    out.extend_from_slice(&snap.wait_entered_ms.to_le_bytes());
    out.push(match snap.text_segments {
        TextExtensionSegments::Classic6 => 0,
        TextExtensionSegments::Float9 => 1,
    });
    for word in &snap.host_rng_words {
        out.extend_from_slice(&word.to_le_bytes());
    }
    out.extend_from_slice(&(snap.config_map.len() as u64).to_le_bytes());
    for (k, v) in &snap.config_map {
        out.extend_from_slice(&(k.len() as u32).to_le_bytes());
        out.extend_from_slice(k.as_bytes());
        out.extend_from_slice(&(v.len() as u32).to_le_bytes());
        out.extend_from_slice(v.as_bytes());
    }
    // W17-L5：用户全局帧（INT 先、STR 后；各自长度前缀 + 槽位/值）。
    out.extend_from_slice(&(snap.user_globals_int.len() as u64).to_le_bytes());
    for (idx, value) in &snap.user_globals_int {
        out.extend_from_slice(&idx.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.extend_from_slice(&(snap.user_globals_str.len() as u64).to_le_bytes());
    for (idx, value) in &snap.user_globals_str {
        out.extend_from_slice(&idx.to_le_bytes());
        let len = u32::try_from(value.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&len.to_le_bytes());
        for unit in value {
            out.extend_from_slice(&unit.to_le_bytes());
        }
    }
    out.extend_from_slice(&(snap.save_bytes.len() as u64).to_le_bytes());
    out.extend_from_slice(&snap.save_bytes);
    out
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], SessionSaveError> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|&end| end <= self.bytes.len())
            .ok_or_else(|| {
                SessionSaveError::Snapshot(format!(
                    "truncated snapshot at offset {} (need {n})",
                    self.pos
                ))
            })?;
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }
    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }
    /// 读取数量前缀并先按剩余字节校验每项最小尺寸，防止畸形计数驱动巨大预分配。
    fn bounded_count(
        &mut self,
        min_item_bytes: usize,
        what: &str,
    ) -> Result<usize, SessionSaveError> {
        let raw = self.u64()?;
        let count = usize::try_from(raw).map_err(|_| {
            SessionSaveError::Snapshot(format!("{what} count does not fit usize: {raw}"))
        })?;
        let max = self.remaining() / min_item_bytes.max(1);
        if count > max {
            return Err(SessionSaveError::Snapshot(format!(
                "{what} count {count} exceeds remaining payload capacity {max}"
            )));
        }
        Ok(count)
    }
    fn u8(&mut self) -> Result<u8, SessionSaveError> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, SessionSaveError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, SessionSaveError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn i32(&mut self) -> Result<i32, SessionSaveError> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn i64(&mut self) -> Result<i64, SessionSaveError> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
}

/// 解码快照字节流（校验 magic/版本/长度/枚举码；v3 布局）。
pub fn decode_snapshot(bytes: &[u8]) -> Result<SessionSnapshot, SessionSaveError> {
    let mut r = Reader::new(bytes);
    let magic = r.take(8)?;
    if magic != SNAP_MAGIC {
        return Err(SessionSaveError::Snapshot("bad snapshot magic".to_string()));
    }
    let version = r.u32()?;
    if !(SNAP_MIN_VERSION..=SNAP_VERSION).contains(&version) {
        return Err(SessionSaveError::Snapshot(format!(
            "unsupported snapshot version {version} (supported {SNAP_MIN_VERSION}..={SNAP_VERSION})"
        )));
    }
    let slot = r.i32()?;
    let mut rng_words = [0u64; RANDDATA_LEN];
    for word in &mut rng_words {
        *word = r.u64()?;
    }
    let total_executed = r.u64()?;
    let console_cursor = r.u64()?;
    let state = state_from_code(r.u8()?)
        .ok_or_else(|| SessionSaveError::Snapshot("bad session state code".to_string()))?;
    let wait_tag = r.u8()?;
    let wait_until = r.u64()?;
    let wait = match wait_tag {
        0 => None,
        1 => Some(WaitKind::Input),
        2 => Some(WaitKind::Time {
            until_ms: wait_until,
        }),
        3 => Some(WaitKind::OpeningMenu),
        _ => return Err(SessionSaveError::Snapshot("bad wait kind code".to_string())),
    };
    let host_input_await = match r.u8()? {
        0 => false,
        1 => true,
        other => {
            return Err(SessionSaveError::Snapshot(format!(
                "bad host_input_await flag {other}"
            )))
        }
    };
    let finished_value = match r.u8()? {
        0 => None,
        1 => Some(r.i64()?),
        other => {
            return Err(SessionSaveError::Snapshot(format!(
                "bad finished_value tag {other}"
            )))
        }
    };
    let clock_ms = r.u64()?;
    let wait_entered_ms = r.u64()?;
    let text_segments = if version >= 5 {
        match r.u8()? {
            0 => TextExtensionSegments::Classic6,
            1 => TextExtensionSegments::Float9,
            other => {
                return Err(SessionSaveError::Snapshot(format!(
                    "bad text extension segment tag {other}"
                )))
            }
        }
    } else {
        TextExtensionSegments::Classic6
    };
    let mut host_rng_words = [0u64; RANDDATA_LEN];
    for word in &mut host_rng_words {
        *word = r.u64()?;
    }
    let config_count = r.bounded_count(8, "config")?;
    let mut config_map = BTreeMap::new();
    for _ in 0..config_count {
        let key_len = r.u32()? as usize;
        let key = String::from_utf8(r.take(key_len)?.to_vec())
            .map_err(|e| SessionSaveError::Snapshot(format!("bad config key utf8: {e}")))?;
        let val_len = r.u32()? as usize;
        let val = String::from_utf8(r.take(val_len)?.to_vec())
            .map_err(|e| SessionSaveError::Snapshot(format!("bad config value utf8: {e}")))?;
        config_map.insert(key, val);
    }
    // W17-L5：用户全局帧（INT 先、STR 后）。
    let globals_int_count = r.bounded_count(12, "user globals int")?;
    let mut user_globals_int = Vec::with_capacity(globals_int_count);
    for _ in 0..globals_int_count {
        let idx = r.u32()?;
        let value = r.i64()?;
        user_globals_int.push((idx, value));
    }
    let globals_str_count = r.bounded_count(8, "user globals str")?;
    let mut user_globals_str = Vec::with_capacity(globals_str_count);
    for _ in 0..globals_str_count {
        let idx = r.u32()?;
        let len = r.u32()? as usize;
        let bytes = len.checked_mul(2).ok_or_else(|| {
            SessionSaveError::Snapshot("user global string length overflow".into())
        })?;
        if bytes > r.remaining() {
            return Err(SessionSaveError::Snapshot(format!(
                "user global string at slot {idx} needs {bytes} bytes, only {} remain",
                r.remaining()
            )));
        }
        let raw = r.take(bytes)?;
        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        user_globals_str.push((idx, units));
    }
    let save_len = usize::try_from(r.u64()?)
        .map_err(|_| SessionSaveError::Snapshot("save byte length does not fit usize".into()))?;
    if save_len != r.remaining() {
        return Err(SessionSaveError::Snapshot(format!(
            "save byte length {save_len} does not match remaining payload {}",
            r.remaining()
        )));
    }
    let save_bytes = r.take(save_len)?.to_vec();
    Ok(SessionSnapshot {
        slot,
        rng_words,
        host_rng_words,
        total_executed,
        console_cursor,
        state,
        wait,
        host_input_await,
        finished_value,
        clock_ms,
        wait_entered_ms,
        text_segments,
        config_map,
        user_globals_int,
        user_globals_str,
        save_bytes,
    })
}

fn write_snapshot_atomic(path: &Path, bytes: &[u8]) -> Result<(), SessionSaveError> {
    rusera_vm_save::fs_atomic::atomic_write(path, bytes)
        .map(|_| ())
        .map_err(|e| SessionSaveError::Write(e.to_string()))
}

fn snapshot_text_read_options(snapshot: &SessionSnapshot) -> Option<TextReadOptions> {
    Some(TextReadOptions {
        segments: snapshot.text_segments,
        ..TextReadOptions::default()
    })
}

/// trait 状态适配器与内核直连版本共用的槽位保存主体（唯一实现）。
fn save_slot_state(
    port: &mut dyn SavePort,
    backup: Option<&mut dyn SlotBackup>,
    state: &dyn SessionSaveState,
    slot: i32,
    game_base: &GameBaseData,
    meta: SaveMeta,
    options: &BridgeOptions,
    compress: bool,
) -> Result<SessionSlotSaveOutcome, SessionSaveError> {
    let outcome: SlotSaveOutcome = save_slot(
        port,
        backup,
        SlotSaveRequest {
            slot,
            store: state.system_store(),
            game_base,
            meta,
            options,
            compress,
            backup: BackupPolicy::default(),
        },
    )?;
    let rng_words = state.rng_state_words();
    Ok(SessionSlotSaveOutcome {
        slot: outcome.slot,
        bytes: outcome.bytes,
        backup_path: outcome.backup_path,
        rng_words,
    })
}

/// 槽位读取并经门控 apply 的共用主体；`text_read_options` 为 Some 仅 kernel 便捷入口。
fn load_slot_state(
    port: &mut dyn SavePort,
    state: &mut dyn SessionSaveState,
    slot: i32,
    game_base: &GameBaseData,
    text_read_options: Option<TextReadOptions>,
) -> Result<SlotLoadOutcome, SessionSaveError> {
    load_slot(
        port,
        SlotLoadRequest {
            slot,
            store: state.system_store_mut(),
            game_base,
            text_read_options,
        },
    )
    .map_err(Into::into)
}

/// 快照写盘共用主体：槽位抓取 → 组信封 → 编码 → 原子写。
fn save_snapshot_state<S: FlatStmtSource>(
    session: &Session<S>,
    state: &dyn SessionSaveState,
    path: &Path,
    port: &mut dyn SavePort,
    backup: Option<&mut dyn SlotBackup>,
    slot: i32,
    game_base: &GameBaseData,
    meta: SaveMeta,
    options: &BridgeOptions,
    compress: bool,
) -> Result<u64, SessionSaveError> {
    let outcome: SlotSaveOutcome = save_slot(
        port,
        backup,
        SlotSaveRequest {
            slot,
            store: state.system_store(),
            game_base,
            meta,
            options,
            compress,
            backup: BackupPolicy::default(),
        },
    )?;
    let snapshot = session.build_snapshot(
        slot,
        outcome.payload,
        state.rng_state_words(),
        options.text_segments,
    );
    let bytes = encode_snapshot(&snapshot);
    write_snapshot_atomic(path, &bytes)?;
    Ok(bytes.len() as u64)
}

/// 快照文件恢复的前半（解码/槽校验/内存 preflight apply/落槽/RNG），返回待会话层收尾的快照。
fn prepare_restore_snapshot_file(
    path: &Path,
    slot: i32,
    port: &mut dyn SavePort,
    state: &mut dyn SessionSaveState,
    game_base: &GameBaseData,
) -> Result<(SessionSnapshot, ApplyReport), SessionSaveError> {
    let bytes = fs::read(path)?;
    let snapshot = decode_snapshot(&bytes)?;
    if snapshot.slot != slot {
        return Err(SessionSaveError::Snapshot(format!(
            "snapshot slot {} does not match requested slot {slot}",
            snapshot.slot
        )));
    }
    // 先在内存端口完成解码/门控/apply；门控失败不触达真实槽位与磁盘。
    let mut staged = MemorySavePort::new();
    staged.save_slot(slot, &snapshot.save_bytes)?;
    let outcome = load_slot(
        &mut staged,
        SlotLoadRequest {
            slot,
            store: state.system_store_mut(),
            game_base,
            text_read_options: snapshot_text_read_options(&snapshot),
        },
    )?;
    port.save_slot(slot, &snapshot.save_bytes)?;
    state.load_rng_state_words(&snapshot.rng_words);
    Ok((snapshot, outcome.report))
}

// ---------------------------------------------------------------------------
// Session 对外方法
// ---------------------------------------------------------------------------

impl<S: FlatStmtSource> Session<S> {
    /// 写一个 Normal 存档槽位（SaveBridge 抓取 → 编码 → 备份轮转 → 端口落盘），
    /// 并附带写档瞬间的 625 槽 SFMT 活 RNG 状态。
    ///
    /// - `state`：内核状态适配器（合流后传 `&mut session.kernel_mut()`）；
    /// - `port`：槽位字节端口（`FsSavePort` / 测试内存端口）；
    /// - `backup`：可选备份能力（`FsSavePort` 实现 [`SlotBackup`]）；
    /// - `game_base`/`meta`：UniqueCode/版本门控与档头元数据；
    /// - `compress`：配置 `ZipSaveData`（C# `Config.ZipSaveData`）。
    pub fn save_to_slot(
        &mut self,
        slot: i32,
        port: &mut dyn SavePort,
        backup: Option<&mut dyn SlotBackup>,
        state: &mut dyn SessionSaveState,
        game_base: &GameBaseData,
        meta: SaveMeta,
        options: &BridgeOptions,
        compress: bool,
    ) -> Result<SessionSlotSaveOutcome, SessionSaveError> {
        save_slot_state(
            port, backup, state, slot, game_base, meta, options, compress,
        )
    }

    /// 读一个 Normal 存档槽位并恢复进 `state` 的系统变量仓储（门控在 apply 之前，
    /// 失败不写 store）。活 RNG 不在 `.sav` 容器内，需用 [`Session::restore_snapshot`]
    /// 或宿主侧 RANDDATA 变量恢复。
    pub fn load_from_slot(
        &mut self,
        slot: i32,
        port: &mut dyn SavePort,
        state: &mut dyn SessionSaveState,
        game_base: &GameBaseData,
    ) -> Result<SlotLoadOutcome, SessionSaveError> {
        load_slot_state(port, state, slot, game_base, None)
    }

    /// 保存会话快照到 `path`：先经槽位服务把存档字节落 `port`（含备份/门控/压缩），
    /// 再把存档字节 + 活 RNG + 会话一致性标量封进确定性信封写文件。
    ///
    /// 恢复侧见 [`Session::restore_snapshot`]。
    pub fn save_snapshot(
        &mut self,
        path: &Path,
        slot: i32,
        port: &mut dyn SavePort,
        backup: Option<&mut dyn SlotBackup>,
        state: &dyn SessionSaveState,
        game_base: &GameBaseData,
        meta: SaveMeta,
        options: &BridgeOptions,
        compress: bool,
    ) -> Result<u64, SessionSaveError> {
        save_snapshot_state(
            self, state, path, port, backup, slot, game_base, meta, options, compress,
        )
    }

    /// 从 `path` 恢复会话快照：信封解码 → 存档字节写回槽位并过门控 apply 进 store →
    /// 恢复 KernelExec 625 槽 SFMT RNG → 经 [`Session::finish_snapshot_restore`]
    /// 还原会话标量/HostRng/配置/等待状态机。
    ///
    /// 调用栈与输入草稿不还原（对齐 C# `LOADDATA`：变量面还原、调用栈不还原；
    /// 等待态由下一 tick 按内核 `wait_spec` 重新派生）。
    pub fn restore_snapshot(
        &mut self,
        path: &Path,
        slot: i32,
        port: &mut dyn SavePort,
        state: &mut dyn SessionSaveState,
        game_base: &GameBaseData,
    ) -> Result<SessionSnapshotRestore, SessionSaveError> {
        let (snapshot, outcome_report) =
            prepare_restore_snapshot_file(path, slot, port, state, game_base)?;
        Ok(self.finish_snapshot_restore(&snapshot, outcome_report))
    }

    // ------------------------------------------------------------------
    // W16-L5：快照组装 / 恢复收尾（trait 版与 kernel 版共用，高内聚）
    // ------------------------------------------------------------------

    /// 组装快照信封：槽位载荷 + KernelExec RNG + HostBundle RNG + 配置副本 +
    /// 会话一致性标量。调用方负责先完成槽位抓取/编码。
    fn build_snapshot(
        &self,
        slot: i32,
        save_bytes: Vec<u8>,
        kernel_rng_words: [u64; RANDDATA_LEN],
        text_segments: TextExtensionSegments,
    ) -> SessionSnapshot {
        // W17-L5：捕获用户全局帧（VAR_GLOBAL_INT/STR）。长度取镜像声明的帧计数，
        // 活帧逐槽只读访问；读不到（未初始化/越界）的槽跳过。回装缺口见模块文档。
        let (global_int_count, global_str_count) = self.kernel.image().global_counts();
        let mut user_globals_int = Vec::new();
        for idx in 0..global_int_count {
            if let Some(value) = self.kernel.global_int(idx) {
                user_globals_int.push((idx, value));
            }
        }
        let mut user_globals_str = Vec::new();
        for idx in 0..global_str_count {
            if let Some(value) = self.kernel.global_str(idx) {
                user_globals_str.push((idx, value.units().to_vec()));
            }
        }
        SessionSnapshot {
            slot,
            rng_words: kernel_rng_words,
            host_rng_words: self.host().rng_state_words(),
            total_executed: self.total_executed,
            console_cursor: self.console_cursor,
            state: self.state,
            wait: self.wait,
            host_input_await: self.host_input_await,
            finished_value: self.finished_value,
            clock_ms: self.clock_ms,
            wait_entered_ms: self.wait_entered_ms,
            text_segments,
            config_map: self.active_config_map(),
            user_globals_int,
            user_globals_str,
            save_bytes,
        }
    }

    /// 恢复配置副本进内核 GETCONFIG 表，并同步 `SessionOptions` 类型化源。
    ///
    /// 语义边界：`EffectiveConfig` 是宿主侧 `emuera.config` 面，**不进 `.sav` 变量容器**
    /// （`SaveBridge` 只抓 `VariableStore`）；跨进程读档由宿主重新装载配置后经
    /// [`Session::set_effective_config`] / `SessionOptions` 重注入。快照信封携带配置表仅用于
    /// 同进程恢复一致性校验与回注，不是跨进程配置权威源。
    fn restore_config_from_snapshot(&mut self, config_map: &BTreeMap<String, String>) {
        if config_map.is_empty() {
            return;
        }
        let map: std::collections::HashMap<String, String> = config_map
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        self.kernel.set_config_map(map.clone());
        if self.options.effective_config.is_some() {
            // 原配置来自 EffectiveConfig：用原始大写表反构类型化视图（夹取链重跑，
            // 原始表原样保留在 `config_map`）。
            self.options.effective_config = Some(EffectiveConfig::from_config_map(&map));
        } else {
            self.options.config_map = Some(map);
        }
    }

    /// 快照恢复收尾：HostRng + 配置 + 会话标量 + 等待状态机 + 事件。
    ///
    /// 门控/apply 已在调用方成功（失败不进本函数，会话状态保持不变）。恢复是恢复动作：
    /// 清掉锁存错误与未消费输入草稿（调用栈/输入草稿不还原，对齐 `LOADDATA` 语义）；
    /// `WaitInput(Input)` 按内核当前 `wait_spec` 重进 `WaitMachine`，其余等待态由下一 tick 派生。
    fn finish_snapshot_restore(
        &mut self,
        snapshot: &SessionSnapshot,
        report: ApplyReport,
    ) -> SessionSnapshotRestore {
        self.total_executed = snapshot.total_executed;
        // W17-L5 控制台环口径：只回滚 Session 读取游标（console_cursor）。内核有界控制台
        // 保留窗口（KernelExec::console_delta）与宿主 HostConsole 缓冲不回滚；读档后
        // 从复位游标再读：仍在窗口内则读到旧块，已淘汰则 seq_base>游标的新全屏窗口。
        self.console_cursor = snapshot.console_cursor;
        self.finished_value = snapshot.finished_value;
        self.clock_ms = snapshot.clock_ms;
        self.wait_entered_ms = snapshot.wait_entered_ms;
        self.fault = None;
        self.inputs.clear();
        self.wait_machine.cancel();
        // 快照只保存变量面，不保存内核调用栈与 BeginFlowResume。目标会话若保留陈旧
        // begin_resume 会驱动错误菜单，先清掉；host await 无法还原时明确降级到 Title，
        // 不留下永远无人服务的 `host_input_await=true` 假等待。
        self.begin_resume = None;
        let kernel_has_live_wait = self.kernel.awaiting().is_some();
        let mut restore_state = snapshot.state;
        let mut restore_wait = snapshot.wait;
        let mut restore_host_await = snapshot.host_input_await;
        if restore_host_await {
            restore_host_await = false;
            restore_wait = None;
            restore_state = SessionState::Title;
        }
        // 快照不保存调用栈：Initialize/Running 不能凭空恢复为可继续执行态。
        if matches!(
            restore_state,
            SessionState::Initialize | SessionState::Running
        ) {
            restore_state = SessionState::Title;
            restore_wait = None;
        }
        if restore_state != SessionState::WaitInput {
            restore_wait = None;
        }
        if restore_wait.is_some() && !kernel_has_live_wait {
            restore_state = SessionState::Title;
            restore_wait = None;
        }
        // 链 A 控制台等待仅在内核确有当前等待规格时重建，否则同样降级为 Title。
        if matches!(restore_wait, Some(WaitKind::Input)) && !restore_host_await {
            if let Some(spec) = self.kernel.wait_spec().cloned() {
                self.wait_machine
                    .enter(spec.to_wait_state(), snapshot.wait_entered_ms);
            }
        }
        self.restore_config_from_snapshot(&snapshot.config_map);
        self.host_mut()
            .load_rng_state_words(&snapshot.host_rng_words);

        self.set_wait(restore_wait);
        self.host_input_await = restore_host_await;
        self.set_state(restore_state);
        self.events.push(SessionEvent::SnapshotRestored {
            slot: snapshot.slot,
            state: restore_state,
            wait: restore_wait,
            kernel_rng_restored: true,
            host_rng_restored: true,
            config_restored: !snapshot.config_map.is_empty(),
        });

        // W17-L5：用户全局帧经 exec 批量访问器回装（越界槽跳过）。
        self.kernel
            .load_user_globals_units(&snapshot.user_globals_int, &snapshot.user_globals_str);
        let user_globals_captured =
            snapshot.user_globals_int.len() + snapshot.user_globals_str.len();

        SessionSnapshotRestore {
            report,
            rng_restored: true,
            host_rng_restored: true,
            config_restored: !snapshot.config_map.is_empty(),
            user_globals_captured,
            user_globals_restored: user_globals_captured > 0,
            state: restore_state,
            wait: restore_wait,
        }
    }
}

impl<S: FlatStmtSource> Session<S> {
    /// 写 Normal 槽位，直接使用会话内 `KernelExec` 的 `system_store`/`rng_state_words`
    /// （无需宿主另建 [`SessionSaveState`] 适配器，也避免 `&mut self` 与 `&mut session.kernel_mut()`
    /// 同时借用的冲突）。
    pub fn save_to_slot_with_kernel(
        &mut self,
        slot: i32,
        port: &mut dyn SavePort,
        backup: Option<&mut dyn SlotBackup>,
        game_base: &GameBaseData,
        meta: SaveMeta,
        options: &BridgeOptions,
        compress: bool,
    ) -> Result<SessionSlotSaveOutcome, SessionSaveError> {
        save_slot_state(
            port,
            backup,
            &self.kernel,
            slot,
            game_base,
            meta,
            options,
            compress,
        )
    }

    /// 读 Normal 槽位并直接 apply 进会话内 `KernelExec` 的系统变量仓储。
    pub fn load_from_slot_with_kernel(
        &mut self,
        slot: i32,
        port: &mut dyn SavePort,
        game_base: &GameBaseData,
        text_read_options: Option<TextReadOptions>,
    ) -> Result<SlotLoadOutcome, SessionSaveError> {
        load_slot_state(port, &mut self.kernel, slot, game_base, text_read_options)
    }

    /// 快照写盘（槽位字节 + 活 625 槽 RNG + 会话标量），直接取会话内 `KernelExec` 状态。
    pub fn save_snapshot_with_kernel(
        &mut self,
        path: &Path,
        slot: i32,
        port: &mut dyn SavePort,
        backup: Option<&mut dyn SlotBackup>,
        game_base: &GameBaseData,
        meta: SaveMeta,
        options: &BridgeOptions,
        compress: bool,
    ) -> Result<u64, SessionSaveError> {
        save_snapshot_state(
            self,
            &self.kernel,
            path,
            port,
            backup,
            slot,
            game_base,
            meta,
            options,
            compress,
        )
    }

    /// 从快照文件恢复会话标量与 `KernelExec` 系统变量 + 625 槽 RNG，
    /// 并经 [`Session::finish_snapshot_restore`] 恢复 HostRng/配置/等待状态机。
    pub fn restore_snapshot_with_kernel(
        &mut self,
        path: &Path,
        slot: i32,
        port: &mut dyn SavePort,
        game_base: &GameBaseData,
    ) -> Result<SessionSnapshotRestore, SessionSaveError> {
        let (snapshot, report) =
            prepare_restore_snapshot_file(path, slot, port, &mut self.kernel, game_base)?;
        Ok(self.finish_snapshot_restore(&snapshot, report))
    }

    /// 纯内存快照导出（W28-L4 r14）：无文件、无外部 [`SavePort`]。
    ///
    /// 内部用会话内 [`MemorySavePort`] 走与文件快照完全相同的
    /// [`save_slot`]（SaveBridge 抓取/编码）→ [`Session::build_snapshot`] →
    /// [`encode_snapshot`] 链路，返回确定性信封字节，供 kernel-ffi/wire 做纯内存 blob 往返。
    /// 生产宿主若需真实 UniqueCode/版本/压缩/备份，仍走
    /// [`Session::save_snapshot_with_kernel`] 或命令流 [`SessionCommand::SaveSnapshot`]。
    pub fn export_snapshot(&self) -> Result<Vec<u8>, SessionSaveError> {
        let mut port = MemorySavePort::new();
        let game_base = MemorySavePort::default_game_base();
        let meta = MemorySavePort::default_meta();
        let outcome = save_slot(
            &mut port,
            None,
            SlotSaveRequest {
                slot: MEMORY_SNAPSHOT_SLOT,
                store: self.kernel.system_store(),
                game_base: &game_base,
                meta,
                options: &BridgeOptions::default(),
                compress: false,
                backup: BackupPolicy::default(),
            },
        )?;
        let snapshot = self.build_snapshot(
            MEMORY_SNAPSHOT_SLOT,
            outcome.payload,
            self.kernel.rng_state_words(),
            TextExtensionSegments::Classic6,
        );
        Ok(encode_snapshot(&snapshot))
    }

    /// 纯内存快照导入（W28-L4 r14）：[`decode_snapshot`] → 内存 [`SavePort`] 回装
    /// `save_bytes` → [`load_slot`] 门控/apply → KernelExec RNG →
    /// [`Session::finish_snapshot_restore`]。不碰文件系统；门控失败在 apply 之前返回错误，
    /// 会话状态保持不变（与文件恢复同语义）。
    pub fn import_snapshot(&mut self, bytes: &[u8]) -> Result<(), SessionSaveError> {
        let snapshot = decode_snapshot(bytes)?;
        let game_base = MemorySavePort::default_game_base();
        let mut port = MemorySavePort::new();
        port.save_slot(snapshot.slot, &snapshot.save_bytes)?;
        let outcome = load_slot(
            &mut port,
            SlotLoadRequest {
                slot: snapshot.slot,
                store: self.kernel.system_store_mut(),
                game_base: &game_base,
                text_read_options: snapshot_text_read_options(&snapshot),
            },
        )?;
        self.kernel.load_rng_state_words(&snapshot.rng_words);
        self.finish_snapshot_restore(&snapshot, outcome.report);
        Ok(())
    }
}

/// 纯内存快照往返专用槽位号（信封内 `slot` 字段；不与宿主文件槽冲突）。
const MEMORY_SNAPSHOT_SLOT: i32 = -1;

/// 会话内最小 [`SavePort`]：只在内存保存槽字节与文本档，供
/// [`Session::export_snapshot`]/[`Session::import_snapshot`] 无文件往返。
/// 生产宿主的文件/Android URI 端口由 shell 提供，不使用本类型。
struct MemorySavePort {
    slots: BTreeMap<i32, Vec<u8>>,
    text: Option<String>,
}

impl MemorySavePort {
    fn new() -> Self {
        Self {
            slots: BTreeMap::new(),
            text: None,
        }
    }

    /// 自洽默认 GameBase：`game_code=0` 使 [`unique_code_equal_to`] 恒放行（目标码 0），
    /// `version_defined` 缺省 false 使版本门控对旧档宽容；导出/导入同一默认值保证往返一致。
    fn default_game_base() -> GameBaseData {
        GameBaseData::new(0, 0)
    }

    fn default_meta() -> SaveMeta {
        SaveMeta {
            unique_code: 0,
            script_version: 0,
            description: "session-memory-snapshot".to_string(),
        }
    }
}

impl SavePort for MemorySavePort {
    fn save_slot(&mut self, slot: i32, payload: &[u8]) -> Result<(), SavePortError> {
        self.slots.insert(slot, payload.to_vec());
        Ok(())
    }

    fn load_slot(&mut self, slot: i32) -> Result<Option<Vec<u8>>, SavePortError> {
        Ok(self.slots.get(&slot).cloned())
    }

    fn list_slots(&mut self) -> Result<Vec<SaveSlot>, SavePortError> {
        Ok(self
            .slots
            .iter()
            .map(|(&id, bytes)| SaveSlot {
                id,
                name: format!("memory-{id}"),
                bytes: bytes.len() as u64,
            })
            .collect())
    }

    fn exists(&mut self, slot: i32) -> Result<bool, SavePortError> {
        Ok(self.slots.contains_key(&slot))
    }

    fn delete(&mut self, slot: i32) -> Result<bool, SavePortError> {
        Ok(self.slots.remove(&slot).is_some())
    }

    fn text_save(&mut self, text: &str) -> Result<(), SavePortError> {
        self.text = Some(text.to_string());
        Ok(())
    }

    fn text_load(&mut self) -> Result<Option<String>, SavePortError> {
        Ok(self.text.clone())
    }
}

// ---------------------------------------------------------------------------
// W15-Kernel 访问器适配（合流后启用）
// ---------------------------------------------------------------------------

impl<S: FlatStmtSource> SessionSaveState for rusera_vm_exec::KernelExec<S> {
    fn system_store(&self) -> &VariableStore {
        rusera_vm_exec::KernelExec::system_store(self)
    }
    fn system_store_mut(&mut self) -> &mut VariableStore {
        rusera_vm_exec::KernelExec::system_store_mut(self)
    }
    fn rng_state_words(&self) -> [u64; RANDDATA_LEN] {
        rusera_vm_exec::KernelExec::rng_state_words(self)
    }
    fn load_rng_state_words(&mut self, words: &[u64; RANDDATA_LEN]) {
        rusera_vm_exec::KernelExec::load_rng_state_words(self, words)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusera_vm_exec::{
        ExecConfig, FuncMeta, KernelExec, ProgramBuilder, Site, WaitSpec, OP_PRINT, OP_RETURN,
        OP_WAIT_INPUT,
    };
    use rusera_vm_save::fs_port::FsSavePort;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "rusera-session-save-{tag}-{}-{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct MockSaveState {
        store: VariableStore,
        rng: [u64; RANDDATA_LEN],
    }
    impl MockSaveState {
        fn new() -> Self {
            Self {
                store: VariableStore::new_system(1),
                rng: [0u64; RANDDATA_LEN],
            }
        }
    }
    impl SessionSaveState for MockSaveState {
        fn system_store(&self) -> &VariableStore {
            &self.store
        }
        fn system_store_mut(&mut self) -> &mut VariableStore {
            &mut self.store
        }
        fn rng_state_words(&self) -> [u64; RANDDATA_LEN] {
            self.rng
        }
        fn load_rng_state_words(&mut self, words: &[u64; RANDDATA_LEN]) {
            self.rng.copy_from_slice(words);
        }
    }

    fn game_base() -> GameBaseData {
        GameBaseData::new(12345, 261116).with_version_defined(Some(true))
    }
    fn meta() -> SaveMeta {
        SaveMeta {
            unique_code: 12345,
            script_version: 261116,
            description: String::new(),
        }
    }

    fn title_wait_image() -> rusera_vm_exec::FlatImage {
        let mut b = ProgramBuilder::new();
        let form = b.template_form("hello-title", &[]);
        let seven = b.int_const(7);
        b.add_func(FuncMeta {
            name: "SYSTEM_TITLE".to_string(),
            entry: 0,
            end: 3,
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
            OP_PRINT,
            Site::Print {
                form,
                newline: true,
                wait: false,
            },
        );
        b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
        b.add_stmt(OP_RETURN, Site::Return { expr: seven });
        b.finish().expect("valid image")
    }

    fn timed_number_wait_image() -> rusera_vm_exec::FlatImage {
        let mut b = ProgramBuilder::new();
        let seven = b.int_const(7);
        b.add_func(FuncMeta {
            name: "SYSTEM_TITLE".to_string(),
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
        b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
        b.add_stmt(OP_RETURN, Site::Return { expr: seven });
        b.set_wait_spec(
            0,
            WaitSpec::Number {
                min: 0,
                max: 9,
                timeout_ms: 600,
            },
        );
        b.finish().expect("valid timed image")
    }

    #[test]
    fn snapshot_envelope_roundtrips_all_fields() {
        let mut config_map = BTreeMap::new();
        config_map.insert("USE SAV FOLDER".to_string(), "YES".to_string());
        let snap = SessionSnapshot {
            slot: 7,
            rng_words: [0xDEAD_BEEF_CAFE_BABE_u64; RANDDATA_LEN],
            host_rng_words: [0x1234_5678_9ABC_DEF0_u64; RANDDATA_LEN],
            total_executed: 42,
            console_cursor: 9,
            state: SessionState::WaitInput,
            wait: Some(WaitKind::Time { until_ms: 1234 }),
            host_input_await: true,
            finished_value: Some(7),
            clock_ms: 1234,
            wait_entered_ms: 100,
            text_segments: TextExtensionSegments::Float9,
            config_map,
            user_globals_int: vec![(0, 10), (1, -3)],
            user_globals_str: vec![
                (0, "abc".encode_utf16().collect()),
                (2, "あ".encode_utf16().collect()),
                (3, vec![0xD800, 0x0041]),
            ],
            save_bytes: vec![1, 2, 3, 4],
        };
        let encoded = encode_snapshot(&snap);
        let decoded = decode_snapshot(&encoded).expect("decode");
        assert_eq!(decoded.slot, 7);
        assert_eq!(decoded.rng_words, snap.rng_words);
        assert_eq!(decoded.host_rng_words, snap.host_rng_words);
        assert_eq!(decoded.total_executed, 42);
        assert_eq!(decoded.console_cursor, 9);
        assert_eq!(decoded.state, SessionState::WaitInput);
        assert_eq!(decoded.wait, Some(WaitKind::Time { until_ms: 1234 }));
        assert!(decoded.host_input_await, "host await 标记必须随快照保真");
        assert_eq!(decoded.finished_value, Some(7));
        assert_eq!(decoded.clock_ms, 1234);
        assert_eq!(decoded.wait_entered_ms, 100);
        assert_eq!(decoded.text_segments, TextExtensionSegments::Float9);
        assert_eq!(
            decoded.config_map.get("USE SAV FOLDER").map(String::as_str),
            Some("YES")
        );
        assert_eq!(decoded.user_globals_int, vec![(0, 10), (1, -3)]);
        assert_eq!(
            decoded.user_globals_str,
            vec![
                (0, "abc".encode_utf16().collect::<Vec<_>>()),
                (2, "あ".encode_utf16().collect::<Vec<_>>()),
                (3, vec![0xD800, 0x0041]),
            ]
        );
        assert_eq!(decoded.save_bytes, vec![1, 2, 3, 4]);
    }

    #[test]
    fn snapshot_rejects_bad_magic_and_version() {
        assert!(decode_snapshot(b"not-a-snapshot").is_err());
        let mut bad = encode_snapshot(&SessionSnapshot {
            slot: 0,
            rng_words: [0; RANDDATA_LEN],
            host_rng_words: [0; RANDDATA_LEN],
            total_executed: 0,
            console_cursor: 0,
            state: SessionState::Title,
            wait: None,
            host_input_await: false,
            finished_value: None,
            clock_ms: 0,
            wait_entered_ms: 0,
            text_segments: TextExtensionSegments::Classic6,
            config_map: BTreeMap::new(),
            user_globals_int: vec![],
            user_globals_str: vec![],
            save_bytes: vec![],
        });
        bad[8..12].copy_from_slice(&99u32.to_le_bytes());
        assert!(decode_snapshot(&bad).is_err());
    }

    #[test]
    fn snapshot_rejects_forged_counts_before_preallocation() {
        let mut bad = encode_snapshot(&SessionSnapshot {
            slot: 0,
            rng_words: [0; RANDDATA_LEN],
            host_rng_words: [0; RANDDATA_LEN],
            total_executed: 0,
            console_cursor: 0,
            state: SessionState::Title,
            wait: None,
            host_input_await: false,
            finished_value: None,
            clock_ms: 0,
            wait_entered_ms: 0,
            text_segments: TextExtensionSegments::Classic6,
            config_map: BTreeMap::new(),
            user_globals_int: vec![],
            user_globals_str: vec![],
            save_bytes: vec![],
        });
        // 空快照尾部四个 u64 依次为 config/int/str/save 计数。
        for offset in [32usize, 24, 16] {
            let pos = bad.len() - offset;
            bad[pos..pos + 8].copy_from_slice(&u64::MAX.to_le_bytes());
            let err = decode_snapshot(&bad).expect_err("forged count must be rejected");
            assert!(
                err.to_string()
                    .contains("exceeds remaining payload capacity"),
                "{err}"
            );
            bad[pos..pos + 8].copy_from_slice(&0u64.to_le_bytes());
        }
        let mut reader = Reader::new(&[1, 2, 3]);
        assert!(
            reader.take(usize::MAX).is_err(),
            "length addition must be checked"
        );
    }

    #[test]
    fn session_save_and_load_slot_via_mock_state() {
        let dir = TempDir::new("slot");
        let mut port = FsSavePort::new(dir.path());
        let mut backup = FsSavePort::new(dir.path());
        let mut session =
            Session::from_image(title_wait_image(), Default::default()).expect("session");
        let mut state = MockSaveState::new();
        state.rng = [0x11u64; RANDDATA_LEN];
        let gb = game_base();

        let outcome = session
            .save_to_slot(
                2,
                &mut port,
                Some(&mut backup),
                &mut state,
                &gb,
                meta(),
                &BridgeOptions::default(),
                false,
            )
            .expect("save_to_slot");
        assert_eq!(outcome.slot, 2);
        assert_eq!(outcome.rng_words[0], 0x11);
        assert!(outcome.bytes > 0);

        let mut loaded_state = MockSaveState::new();
        let loaded = session
            .load_from_slot(2, &mut port, &mut loaded_state, &gb)
            .expect("load_from_slot");
        assert_eq!(loaded.unique_code, 12345);
        assert!(loaded.report.mismatched.is_empty());
    }

    #[test]
    fn session_snapshot_save_restore_restores_scalars_and_rng() {
        let dir = TempDir::new("snap");
        let mut port = FsSavePort::new(dir.path());
        let mut backup = FsSavePort::new(dir.path());
        let mut session =
            Session::from_image(title_wait_image(), Default::default()).expect("session");
        // 人为推进会话一致性标量（同模块测试可写私有字段）。
        session.total_executed = 12345;
        session.console_cursor = 77;
        session.state = SessionState::Running;
        session.wait = Some(WaitKind::Input);

        let mut state = MockSaveState::new();
        state.rng = [0xABu64; RANDDATA_LEN];
        let gb = game_base();
        let snap_path = dir.path().join("session.snap");

        let written = session
            .save_snapshot(
                &snap_path,
                5,
                &mut port,
                Some(&mut backup),
                &state,
                &gb,
                meta(),
                &BridgeOptions::default(),
                false,
            )
            .expect("save_snapshot");
        assert!(written > 0);

        // 清掉会话标量与 RNG，模拟新进程恢复。
        session.total_executed = 0;
        session.console_cursor = 0;
        session.state = SessionState::Title;
        session.wait = None;
        state.rng = [0u64; RANDDATA_LEN];

        let restored = session
            .restore_snapshot(&snap_path, 5, &mut port, &mut state, &gb)
            .expect("restore_snapshot");
        assert!(restored.rng_restored);
        assert_eq!(state.rng[0], 0xAB);
        assert_eq!(session.total_executed(), 12345);
        assert_eq!(session.console_cursor, 77);
        assert_eq!(session.state(), SessionState::Title);
        assert_eq!(session.waiting(), None);
        assert!(restored.report.mismatched.is_empty());
    }

    /// 链 B 宿主等待描述不在快照信封内：恢复时明确降级到 Title，不留下无人服务的
    /// `host_input_await` 或接管旧控制台等待。
    #[test]
    fn host_input_await_flag_survives_snapshot_roundtrip() {
        let mut s = Session::from_image(title_wait_image(), Default::default()).expect("session");
        // 模拟链 B host await 中途：置标记 + 落输入等待（apply_begin_drive 同口径）。
        s.host_input_await = true;
        s.state = SessionState::WaitInput;
        s.wait = Some(WaitKind::Input);

        let bytes = s.export_snapshot().expect("export snapshot");

        // 新进程视角：清掉标记与等待态，从信封恢复。
        let mut r = Session::from_image(title_wait_image(), Default::default()).expect("session");
        r.host_input_await = false;
        r.wait = None;
        r.import_snapshot(&bytes).expect("import snapshot");

        assert!(!r.host_input_await());
        assert_eq!(r.waiting(), None);
        assert_eq!(r.state(), SessionState::Title);
        assert!(r.inputs.is_empty(), "恢复后控制台积压队列应已清空");
        assert!(!r.wait_machine.is_waiting());
        assert!(r.fault().is_none());
    }

    #[cfg(feature = "w15-kernel-accessors")]
    #[test]
    fn session_kernel_wrappers_roundtrip_without_external_state() {
        let dir = TempDir::new("kernelwrap");
        let mut port = FsSavePort::new(dir.path());
        let mut backup = FsSavePort::new(dir.path());
        let mut session =
            Session::from_image(title_wait_image(), Default::default()).expect("session");
        session.total_executed = 4321;
        session.console_cursor = 55;
        session.state = SessionState::Running;
        session.wait = Some(WaitKind::Input);
        let gb = game_base();
        let snap_path = dir.path().join("kernel.snap");

        let written = session
            .save_snapshot_with_kernel(
                &snap_path,
                3,
                &mut port,
                Some(&mut backup),
                &gb,
                meta(),
                &BridgeOptions::default(),
                false,
            )
            .expect("save_snapshot_with_kernel");
        assert!(written > 0);

        session.total_executed = 0;
        session.console_cursor = 0;
        session.state = SessionState::Title;
        session.wait = None;

        let restored = session
            .restore_snapshot_with_kernel(&snap_path, 3, &mut port, &gb)
            .expect("restore_snapshot_with_kernel");
        assert!(restored.rng_restored);
        assert_eq!(session.total_executed(), 4321);
        assert_eq!(session.console_cursor, 55);
        assert_eq!(session.state(), SessionState::Title);
        assert_eq!(session.waiting(), None);
        assert!(restored.report.mismatched.is_empty());
    }

    #[test]
    fn restore_snapshot_rejects_slot_mismatch() {
        let dir = TempDir::new("mismatch");
        let mut port = FsSavePort::new(dir.path());
        let mut backup = FsSavePort::new(dir.path());
        let mut session =
            Session::from_image(title_wait_image(), Default::default()).expect("session");
        let state = MockSaveState::new();
        let gb = game_base();
        let snap_path = dir.path().join("s.snap");
        session
            .save_snapshot(
                &snap_path,
                1,
                &mut port,
                Some(&mut backup),
                &state,
                &gb,
                meta(),
                &BridgeOptions::default(),
                false,
            )
            .unwrap();
        let mut restore_state = MockSaveState::new();
        let err = session
            .restore_snapshot(&snap_path, 9, &mut port, &mut restore_state, &gb)
            .unwrap_err();
        assert!(matches!(err, SessionSaveError::Snapshot(_)), "{err}");
    }

    #[test]
    fn snapshot_restore_preserves_wait_entered_deadline() {
        let mut source =
            Session::from_image(timed_number_wait_image(), Default::default()).expect("session");
        assert_eq!(source.state(), SessionState::WaitInput);
        assert!(source.kernel().awaiting().is_some());
        source.clock_ms = 500;
        source.wait_entered_ms = 100;
        let bytes = source.export_snapshot().expect("export timed wait");

        let mut restored =
            Session::from_image(timed_number_wait_image(), Default::default()).expect("session");
        assert_eq!(restored.state(), SessionState::WaitInput);
        assert!(restored.kernel().awaiting().is_some());
        restored.import_snapshot(&bytes).expect("import timed wait");
        assert!(restored.wait_machine.is_waiting());
        assert_eq!(
            restored.wait_machine.poll(699),
            rusera_vm_input::wait::WaitOutcome::Pending,
            "deadline must remain at entered(100)+timeout(600)"
        );
        assert_eq!(
            restored.wait_machine.poll(700),
            rusera_vm_input::wait::WaitOutcome::TimedOut
        );
    }

    #[test]
    fn snapshot_v4_decodes_as_classic6_and_v5_preserves_float9() {
        let snap = SessionSnapshot {
            slot: 0,
            rng_words: [0; RANDDATA_LEN],
            host_rng_words: [0; RANDDATA_LEN],
            total_executed: 0,
            console_cursor: 0,
            state: SessionState::Title,
            wait: None,
            host_input_await: false,
            finished_value: None,
            clock_ms: 0,
            wait_entered_ms: 0,
            text_segments: TextExtensionSegments::Float9,
            config_map: BTreeMap::new(),
            user_globals_int: Vec::new(),
            user_globals_str: Vec::new(),
            save_bytes: Vec::new(),
        };
        let v5 = encode_snapshot(&snap);
        let decoded = decode_snapshot(&v5).expect("v5 decodes");
        assert_eq!(decoded.text_segments, TextExtensionSegments::Float9);
        assert_eq!(
            snapshot_text_read_options(&decoded).unwrap().segments,
            TextExtensionSegments::Float9
        );

        // v4 没有段集字节：把版本降回4并移除该字节后仍可解码，缺省 Classic6。
        let mut v4 = v5.clone();
        v4[8..12].copy_from_slice(&4u32.to_le_bytes());
        let seg_offset = 8 + 4 + 4 + RANDDATA_LEN * 8 + 8 + 8 + 1 + 1 + 8 + 1 + 1 + 8 + 8;
        assert_eq!(v4[seg_offset], 1);
        v4.remove(seg_offset);
        let decoded_v4 = decode_snapshot(&v4).expect("v4 stays readable");
        assert_eq!(decoded_v4.text_segments, TextExtensionSegments::Classic6);
    }

    #[test]
    fn user_global_utf16_restore_preserves_lone_surrogate() {
        let mut b = ProgramBuilder::new();
        b.globals(0, 1);
        let flat = b.finish().expect("empty globals image");
        let mut kernel = KernelExec::new(flat, ExecConfig::default());
        kernel.load_user_globals_units(&[], &[(0, vec![0xD800, 0x0041])]);
        assert_eq!(kernel.global_str(0).unwrap().units(), &[0xD800, 0x0041]);
    }
}
