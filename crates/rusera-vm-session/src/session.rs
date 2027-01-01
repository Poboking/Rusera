//! 会话状态机本体（A5 会话侧）。
//!
//! ## 对位关系（Kotlin / C# 锚）
//! - 启动 = `begin(TITLE)` → `callFunction("SYSTEM_TITLE", force=false)`，不是 `entry_function`
//!   （`core-vm/.../proc/BeginFlow.kt:1050-1091`、`BeginType.kt:31`、`ProcessRuntime.kt:6581,6661`、
//!   `SystemStateGraph.kt:89-93`；真实 erbc 的 entry=0 常是 `ANOTHERTARGET_TALK`）。
//! - `SYSTEM_TITLE` 缺失 = 画默认标题 + 等开屏菜单输入（`Process.cs:2141-2165`），**不是错误**。
//! - 开屏菜单 `systemResult`：0 → 新游戏（`First_Begin`，`Process.cs:2169-2180`）；1 → 有注入
//!   [`SessionSaveBinding`] 时经 `load_from_slot_with_kernel` 走真实读档（SaveBridge 门控/apply），
//!   成功回 `Title` 空闲供宿主驱动 SYSTEM_LOADEND/EVENTLOAD；无绑定则发
//!   [`SessionEvent::LoadGameRequested`] 保持事件 seam（`Process.cs:2181-2190`）；其他 → 删行重等
//!   （`Process.cs:2192-2198`）。`First_Begin` 派发 `EVENTFIRST` 时 `force=true`，缺失为
//!   `CodeEE`（`Process.cs:2201-2209`）。
//! - `WAIT_INPUT` 等待在 `KernelExec` 侧是 `Awaiting::Input`；`TWAIT` 是 `Awaiting::Time{until_ms}`。
//!
//! ## 状态迁移
//! ```text
//! open ──SYSTEM_TITLE 存在──▶ Running ── Returned ──▶ Finished
//!                               │├─ BudgetExhausted ─▶ Running（tick 续跑）
//!                               │└─ Awaiting ────────▶ WaitInput
//! open ──SYSTEM_TITLE 缺失──▶ WaitInput(OpeningMenu) ──Choice(0)──▶ Initialize
//! Initialize ──EVENTFIRST 存在──▶ Running；缺失──▶ Fault
//! 任意错误 ──▶ Fault（锁存 SessionError，后续 tick 继续返回该错）
//! ```
//! 状态机无静态可变全局；内核执行、等待态与错误锁存全部挂在 `Session` 实例上。
#![forbid(unsafe_code)]

use std::path::Path;
use std::sync::atomic::Ordering;

use rusera_vm_exec::{
    split_sequence_segments, Awaiting, BeginStepOutcome, ConsoleDelta, ExecConfig, ExtendedYield,
    FlatStmtSource, GameSave, GlobalSave, KernelExec, KeywordTables, PrintKind, StepOutcome,
    WaitSpec, YieldKind,
};
use rusera_vm_host::HostBundle;
use rusera_vm_input::event::{ElementState, InputEvent as VmInputEvent, KeyEvent};
use rusera_vm_input::keymap::{Modifiers, VirtualKey};
use rusera_vm_input::wait::{WaitMachine, WaitOutcome};
use rusera_vm_runtime::{AdaptedImage, AdapterError};
use rusera_vm_types::{ErbError, ErbStr, ExecErrorKind};

use crate::input::{InputEvent, InputQueue as SessionInputQueue};
use crate::scene_change::SceneChangeBoundary;
use crate::session_ports::{ComposedStoreReset, GameDataResetPort, SessionHostPorts};
use crate::SessionConsoleDelegate;
use rusera_vm_ports::save::SavePort;
use rusera_vm_save::text::TextReadOptions;
use rusera_vm_save::{GameBaseData, SlotLoadOutcome};
use save_api::SessionSaveError;

/// BeginFlow 宿主输入等待（链 B：SHOP/TRAIN/SAVE/LOAD 菜单）的等待规格。
/// 这些 handler 都按整数选择/数值消费输入；内核自身不在 `Awaiting::Input`，故由会话层补报。
const BEGIN_HOST_WAIT_SPEC: WaitSpec = WaitSpec::Number {
    min: i64::MIN,
    max: i64::MAX,
    timeout_ms: 0,
};
/// BeginFlow 宿主 `read_any_key` 等待（指令收尾/自动存档失败提示）的等待规格。
const BEGIN_HOST_ANY_KEY_SPEC: WaitSpec = WaitSpec::AnyKey;
mod begin_flow;
/// W16-L5：存档/读档命令流（可复用 [`command::SessionCommand`] +
/// [`Session::handle_command`]，宿主无需手拆 kernel/host）。
pub mod command;
/// 会话状态（六态：Title / Initialize / Running / WaitInput / Finished / Fault）。
/// W15-SaveCfg P3-①②：Session 对外存档/读档 API（槽位 + 快照 + RNG 缝）。
pub mod save_api;
/// W26-L1：脚本 `BEGIN <tag>` 的会话生产驱动（复用 exec BeginType/SystemStateGraph 单一源）。
mod begin_dispatch;
/// W27-L4：SAVEGAME/LOADGAME/SAVELOADGAME 的 headless 自动槽菜单宿主。
pub mod game_menu;
/// 兼容旧公开模块路径（保留一版）；新代码走 [`game_menu`]。
#[doc(hidden)]
pub mod w27_l4_game_menu {
    pub use super::game_menu::*;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    /// 标题相位（`Title_Begin`：`SYSTEM_TITLE` 派发或默认标题路径）。
    Title,
    /// 新游戏初始化（`First_Begin`：`ENDOPENNING` 选中 0 后，待派发 `EVENTFIRST`）。
    Initialize,
    /// 脚本正在执行（或预算耗尽，可 `tick` 续跑）。
    Running,
    /// 等待外部输入（`WAIT_INPUT` / `TWAIT` / 开屏菜单）。
    WaitInput,
    /// 脚本正常返回（`Returned`）或宿主中止（`Aborted`）。
    Finished,
    /// 锁存错误（`SessionError`）；后续 `tick` 继续返回同一错误。
    Fault,
}

/// 等待态种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitKind {
    /// `WAIT_INPUT`：等一个 `InputEvent`（`InputEvent::Cancel` 不解除等待）。
    Input,
    /// `TWAIT`：到 `until_ms` 后自动续跑（`now_ms >= until_ms`）。
    Time { until_ms: u64 },
    /// `SYSTEM_TITLE` 缺失时宿主画默认标题后的开屏菜单输入（`Process.cs:2141-2165`）。
    OpeningMenu,
}

/// 会话事件（供宿主/调试读出；`take_events` 取走并清空）。
#[derive(Clone, Debug, PartialEq)]
pub enum SessionEvent {
    /// 启动入口已发起调用。
    EntryStarted { entry: String },
    /// 状态迁移。
    StateChanged {
        from: SessionState,
        to: SessionState,
    },
    /// `SYSTEM_TITLE` 缺失 → 宿主画默认标题（`Process.cs:2141-2158`）。
    DefaultTitle,
    /// 开屏菜单选中 0 → 新游戏（`Process.cs:2169-2180`）。
    NewGameSelected,
    /// 开屏菜单选中 1 → 读档（`Process.cs:2181-2190`；读档界面/`TITLE_LOADGAME` 接线属 M4）。
    LoadGameRequested,
    /// 一个输入事件被消费（`WAIT_INPUT` / 开屏菜单）。
    InputConsumed(InputEvent),
    /// 本次步进预算耗尽（`executed` 条已执行），内核可续跑。
    BudgetExhausted { executed: u64 },
    /// 脚本正常返回。
    Finished { value: Option<i64> },
    /// 宿主中止（`abort_flag`）。
    Aborted,
    /// 进入 `Fault`（`message` = 错误显示文本）。
    Fault { message: String },
    /// W2-wire：进入输入等待及其等待规格（`Input` 等待时由内核 `wait_spec()` 提供）。
    ///
    /// W22-L4：`macro_enabled` 透传 `Process.inputMacroEnabled`（DISABLE/ENABLE_INPUT_MACRO
    /// 写入 HostInput；Kotlin `StatementExecutor.kt:4284-4298` `base.copy(macroEnabled=...)`）；
    /// `prefill` 为 SEQUENCEINPUT 待消费序列（C# `Creator.Method.cs:9699-9704`、
    /// `EmueraConsole.cs:699-790`；Kotlin `StatementExecutor.kt:1589` 预填），进入等待时
    /// 一次性从 HostInput 取走（`None`=无序列）。
    InputWait {
        spec: WaitSpec,
        macro_enabled: bool,
        prefill: Option<ErbStr>,
    },
    /// W16-L5：槽位写档完成（命令流；`bytes` 为编码后落盘字节数）。
    SlotSaved {
        slot: i32,
        bytes: usize,
        backup_path: Option<String>,
    },
    /// W16-L5：槽位读档完成（仅系统变量面 apply；会话标量/等待态由快照恢复负责）。
    SlotLoaded {
        slot: i32,
        unique_code: i64,
        script_version: i64,
        applied: usize,
    },
    /// W16-L5：会话快照写盘完成。
    SnapshotSaved { slot: i32, path: String, bytes: u64 },
    /// W16-L5：会话快照恢复完成（状态/等待/双 RNG/配置已对齐）。
    SnapshotRestored {
        slot: i32,
        state: SessionState,
        wait: Option<WaitKind>,
        kernel_rng_restored: bool,
        host_rng_restored: bool,
        config_restored: bool,
    },
}

/// W2-wire：把旧的 `InputEvent::{Line,Choice}` 翻译成 `rusera-vm-input` 归一事件：
/// 文本/数字行 = IME 提交草稿 + Return 按下（`WaitMachine` 在 Return 时成立）。
fn legacy_to_vm_events(event: &InputEvent) -> Vec<VmInputEvent> {
    // W2-wire：富事件（Key/Mouse/Pointer/Touch/Ime）原样进 WaitMachine，
    // 供 WaitKey/Click/AnyKey 直喂；不再折叠成 ImeCommit+Return。
    if let InputEvent::Vm(vm) = event {
        return vec![vm.clone()];
    }
    let line = match event {
        InputEvent::Line(s) => s.clone(),
        InputEvent::Choice(n) => n.to_string(),
        InputEvent::Cancel => return Vec::new(),
        InputEvent::Vm(_) => unreachable!("handled above"),
    };
    vec![
        VmInputEvent::ImeCommit {
            text: line.encode_utf16().collect(),
        },
        VmInputEvent::Key(KeyEvent {
            key: VirtualKey::RETURN,
            modifiers: Modifiers::NONE,
            state: ElementState::Pressed,
            text: Vec::new(),
            repeat: false,
        }),
    ]
}

/// 会话选项。
#[derive(Clone, Debug)]
pub struct SessionOptions {
    /// 内核配置（传 `KernelExec::new`）。
    pub exec: ExecConfig,
    /// W17-L4：continue-on-gap 便利开关（与 `exec.continue_on_gap` 取或；默认 `false` fail-closed）。
    pub continue_on_gap: bool,
    /// 单次 `tick`（及启动调用、`EVENTFIRST`）的指令预算；耗尽后状态停在 `Running`，
    /// 下次 `tick` 续跑。
    pub max_instructions: u64,
    /// 标题入口函数名；默认 `"SYSTEM_TITLE"`（真实 erbc 的 `entry_function` 不是它）。
    pub entry: String,
    /// 启动调用的 `now_ms`。
    pub start_ms: u64,
    /// 自动存档 `SAVEDATA_TEXT` 本地时间换算的时区偏移秒数（东区为正）。
    /// `None` = 按 `now_ms` 查询系统本地时区（含夏令时规则）；测试可固定此偏移验证非 UTC 档名。
    pub local_utc_offset_seconds: Option<i32>,
    /// W7-KEYWORD：运行期关键字表（CSV 系统表 + ERD 用户字典）；`None` 表示空表。
    /// `rusera-realturn` 提供 `--game-root` 时经 `rusera_vm_runtime::load_keyword_tables_from_image`
    /// 装载后放入；其他宿主可不填。
    pub keyword_tables: Option<KeywordTables>,
    /// W10-ITEM：经 `VariableSize.csv` 调和的变量尺寸（`None` = 出厂默认）。
    /// 宿主在标题入口前经 `rusera_vm_runtime::load_variable_sizes` 装载后放入；
    /// 会话用 `VariableStore::new_system_with_sizes(256, sizes)` 构造系统 store 并注入内核。
    pub variable_sizes: Option<rusera_vm_store::VariableSizes>,
    /// GAMEBASE.CSV 常量（`GAMEBASE_*` 伪变量）；`None` 保持默认空值。
    pub game_base: Option<rusera_vm_exec::GameBaseConsts>,
    /// emuera.config 键值表（大写键 → 原值）；`None` 保持空表。
    ///
    /// 兼容/测试裸装配路径；生产路径优先用 [`SessionOptions::effective_config`]
    /// （W15-SaveCfg P3-③：EffectiveConfig 是唯一类型化配置源，其 `config_map()`
    /// 会在注入时覆盖本字段）。
    pub config_map: Option<std::collections::HashMap<String, String>>,
    /// W15-SaveCfg P3-③：生效配置（`EffectiveConfig::load_emuera_config_bytes` 产出）。
    /// 存在时 Session 用其 GETCONFIG 原始表注入 `KernelExec`，并作为存档开关
    /// （SAV FOLDER/BINARY/COMPRESS）与兼容位（CompatiSPChara）的唯一来源。
    pub effective_config: Option<rusera_vm_config::EffectiveConfig>,
    /// W28-L4 r8：随机种子（`SessionRuntimeConfig.rand_seed` 映射）；构造期注入宿主 RNG。
    /// `None` = 宿主默认种子（0）。
    pub rand_seed: Option<i64>,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            exec: ExecConfig::default(),
            continue_on_gap: false,
            max_instructions: 100_000,
            entry: "SYSTEM_TITLE".to_string(),
            start_ms: 0,
            local_utc_offset_seconds: None,
            keyword_tables: None,
            variable_sizes: None,
            game_base: None,
            config_map: None,
            effective_config: None,
            rand_seed: None,
        }
    }
}

/// 一次 `tick` 的结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TickReport {
    /// tick 结束后的会话状态。
    pub state: SessionState,
    /// 本次 tick 内内核执行的指令数。
    pub executed: u64,
    /// 本次是否因 `max_instructions` 耗尽而停下（下次 `tick` 续跑）。
    pub budget_exhausted: bool,
    /// 当前等待态（若有）。
    pub waiting: Option<WaitKind>,
    /// 若本次 tick 发生了 `Returned`，给出返回值（无返回值 / 非返回 tick 为 `None`）。
    pub returned: Option<i64>,
    /// 本次 tick 是否由宿主中止（内核 `YieldKind::Aborted`）终结。
    ///
    /// 为 `true` 时 `state == Finished`、`returned == None`、`budget_exhausted == false`；
    /// 与脚本正常 `RETURN`（`Finished`/`returned`）及预算让步（`Running`）明确区分。
    pub aborted: bool,
}

/// 会话错误（全部走 `Result`，不 panic）。
#[derive(Clone, Debug, PartialEq)]
pub enum SessionError {
    /// erbc 适配失败（坏 artifact）。
    Adapter(AdapterError),
    /// 内核调用边界错误（含 `Erb(ErbError)`）。
    Call(rusera_vm_exec::CallError),
    /// 会话层按 C# `force=true` 语义合成的 `ErbError`（如 `EVENTFIRST` 缺失，`Process.cs:2207`）。
    Erb(ErbError),
    /// 宿主在错误状态发起调用（不锁存 `Fault`）。
    Busy(SessionState),
}

impl SessionError {
    /// 从错误中取 `ErbError`（若有）。
    pub fn erb(&self) -> Option<&ErbError> {
        match self {
            SessionError::Call(e) => e.erb(),
            SessionError::Erb(e) => Some(e),
            _ => None,
        }
    }
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionError::Adapter(e) => write!(f, "adapter error: {e}"),
            SessionError::Call(e) => write!(f, "call error: {e}"),
            SessionError::Erb(e) => write!(f, "erb error: {}", e.display_text()),
            SessionError::Busy(s) => write!(f, "session busy in state {s:?}"),
        }
    }
}

impl std::error::Error for SessionError {}

thread_local! {
    static TICK_RESUME_NS: std::cell::Cell<(u128, u64)> = const { std::cell::Cell::new((0, 0)) };
}

/// 游戏会话：适配映像 + 内核执行器 + 状态机 + 输入队列 + 控制台/事件读出。
///
/// 默认 `S = AdaptedImage`（`Session::open` 读 erbc 目录）；测试或上层可换任意
/// `FlatStmtSource`（`Session::from_image`，例如 `ProgramBuilder` 构造的小程序）。
pub struct Session<S: FlatStmtSource = AdaptedImage> {
    kernel: KernelExec<S>,
    options: SessionOptions,
    state: SessionState,
    wait: Option<WaitKind>,
    wait_gen: u64,
    console_cursor: u64,
    events: Vec<SessionEvent>,
    inputs: SessionInputQueue,
    fault: Option<SessionError>,
    total_executed: u64,
    finished_value: Option<i64>,
    /// W2-wire：输入等待状态机（等待规格在 exec `wait_spec()` 上；此机持有草稿/指针/计时）。
    wait_machine: WaitMachine,
    /// W2-wire：进入当前输入等待的时钟（`Text` 超时判据的起点）。
    wait_entered_ms: u64,
    /// W2-wire：最近一次 `tick`/调用边界传入的时钟（进入等待时写进 `WaitMachine`）。
    clock_ms: u64,
    /// W28-L4：场景切换消费旁路回调（宿主装配；回调 panic 由边界吞掉）。
    /// 闸门状态机由 kernel 的 `w28_scene_gate` 持有（r14 起单一拥有者，session 只装配转发）。
    scene_change_hook: Option<Box<dyn FnMut()>>,
    /// W28-L4 第四批：session 持有的 l1 host 组件（CharaDisplay/AsyncWait）。
    host_ports: SessionHostPorts,
    /// HostQueryPort 默认实现：活屏幕 ConsoleScreenQuery + 可注入字体/运行期上下文。
    /// HostBundle 持有同源 clone；显式 set_host_query_state/port 可整体覆盖。
    host_query: crate::SessionHostQuery,
    /// W28-L4 r7：会话身份装配（BootMeta/ConfigStore/GameBaseConsts）。
    identity: crate::game_session::SessionIdentity,
    /// W28-L4 r8：BeginFlow 跨 tick 宿主输入等待的 owned 恢复描述（显式重建，无自引用）。
    /// `None` = 当前无挂起的 BeginFlow 宿主等待；内核 OP_WAIT_INPUT 链由 `wait_machine` 独立承载。
    begin_resume: Option<crate::session::begin_flow::BeginFlowResume>,
    /// 链 B 宿主对话框等待（SHOP/TRAIN 菜单等 BeginFlow host await）：true 时控制台
    /// `WaitMachine` 与 `inputs` 队列都不服务本等待，菜单选择只走 `begin_input` 槽。
    /// 与链 A 控制台 `WAIT_INPUT` 互斥：进入任一链 A 挂起即置 false。
    host_input_await: bool,
    /// 最近一次等待匹配并被接受的指针现场；单线程 owned 字段，热路径不加锁。
    last_pointer_state: Option<crate::input::PointerInputState>,
    /// W28-L4 r11：session 侧 headless 商店商品模型（链 B 购买闭环；生产真模型待 store/vars 面）。
    shop_model: crate::session::begin_flow::SessionShopModel,
    /// W28-L4 r17：gotoTitle 复位后待下一 tick 经现有标题泵（[`Session::start_title`]）重入。
    /// `goto_title` 置位、`tick` 的 `Title` 臂消费一次；避免在 goto_title 当拍同步重泵与
    /// 事件驱动状态机交叠（r16 交付第 1 条组长裁决：session 复位 + 下一 tick 重入最小路径）。
    title_reentry_pending: bool,
}

impl Session<AdaptedImage> {
    /// 从 erbc 输出目录（`program.erbc` / `program.meta` / `program.stmt.idx`）打开会话并
    /// 发起标题入口调用（默认 `SYSTEM_TITLE`）。坏 artifact 返回 `SessionError::Adapter`。
    pub fn open(dir: &Path, options: SessionOptions) -> Result<Self, SessionError> {
        let image = AdaptedImage::open(dir).map_err(SessionError::Adapter)?;
        Self::from_image(image, options)
    }

    /// 同 [`Session::open`]，但在标题入口开跑之前装上 `LOADGLOBAL`/`SAVEGLOBAL` 的宿主钩子
    /// （A3；`rusera-vm-exec::GlobalSave`）。Hook 的所有权交给内核，`Session` 生命周期内可用
    /// `KernelExec::set_global_save` 替换。
    pub fn open_with_global_save(
        dir: &Path,
        options: SessionOptions,
        hook: Option<Box<dyn GlobalSave>>,
    ) -> Result<Self, SessionError> {
        let image = AdaptedImage::open(dir).map_err(SessionError::Adapter)?;
        Self::from_image_with_global_save(image, options, hook)
    }

    /// 从内存 owned [`Program`](rusera_vm_ir::program::Program) 直连建会话（W28-L4 r14）。
    ///
    /// 内部走 [`AdaptedImage::from_program`] 懒降级，跳过 `Program::encode` →
    /// [`AdaptedImage::from_bytes`] 的容器字节往返；语义与 [`Session::from_image`] 一致
    /// （同一 `start_title` 入口与状态机）。需要 `GlobalSave`/`GameSave`/host 注入时，
    /// 先 `AdaptedImage::from_program` 再走
    /// [`Session::from_image_with_global_game_save_and_host`]。
    pub fn from_program(
        program: rusera_vm_ir::program::Program<'static>,
        options: SessionOptions,
    ) -> Result<Self, SessionError> {
        let image = AdaptedImage::from_program(program).map_err(SessionError::Adapter)?;
        Self::from_image(image, options)
    }
}

impl<S: FlatStmtSource> Session<S> {
    /// 从已构造的映像建立会话并立即发起标题入口调用。
    pub fn from_image(image: S, options: SessionOptions) -> Result<Self, SessionError> {
        Self::from_image_with_global_save(image, options, None)
    }

    /// 同 [`Session::from_image`]，并在 `start_title` 之前安装 `GlobalSave` 钩子。
    /// 钩子必须在标题入口执行之前就位（真实 erbc 的 `SYSTEM_TITLE` 会直接发 `LOADGLOBAL`）。
    pub fn from_image_with_global_save(
        image: S,
        options: SessionOptions,
        hook: Option<Box<dyn GlobalSave>>,
    ) -> Result<Self, SessionError> {
        Self::from_image_with_global_save_and_host(image, options, hook, |_| {})
    }

    /// 同 [`Session::from_image_with_global_save_and_host`]，但不安装 W20-L1 存档/读档钩子
    /// （`SAVEDATA`/`LOADDATA`/`SAVECHARA` 等）；需要时用
    /// [`Session::from_image_with_global_game_save_and_host`]。
    pub fn from_image_with_global_save_and_host<F>(
        image: S,
        options: SessionOptions,
        hook: Option<Box<dyn GlobalSave>>,
        install_host: F,
    ) -> Result<Self, SessionError>
    where
        F: FnOnce(&mut HostBundle),
    {
        Self::from_image_with_global_game_save_and_host(image, options, hook, None, install_host)
    }

    /// 同 [`Session::from_image_with_global_save`]，并在 `set_host` 之后、`start_title` 之前
    /// 回调 `install_host` —— 让宿主端口（如 SQLite `SqlPort`）在标题入口执行前就位。
    /// `SYSTEM_TITLE` 的插件（qol）会直接调 `SQL_CONNECT`，所以这类端口不能等会话建好再注入。
    ///
    /// W20-L1：额外安装 `game_save`（`rusera-vm-exec::GameSave`），覆盖 SAVEDATA/LOADDATA/
    /// DELDATA/SAVECHARA/LOADCHARA/SAVEVAR/LOADVAR/RESETGLOBAL/SAVEGAME/LOADGAME。
    pub fn from_image_with_global_game_save_and_host<F>(
        image: S,
        options: SessionOptions,
        hook: Option<Box<dyn GlobalSave>>,
        game_save: Option<Box<dyn GameSave>>,
        install_host: F,
    ) -> Result<Self, SessionError>
    where
        F: FnOnce(&mut HostBundle),
    {
        let mut exec_config = options.exec.clone();
        exec_config.continue_on_gap |= options.continue_on_gap;
        let mut kernel = KernelExec::new(image, exec_config);
        // W2-wire：会话持有宿主（默认端口组；宿主可经 `Session::host_mut` 注入时钟/RNG/输入状态）。
        let mut host = HostBundle::new();
        // L31-P3-7：先装 session 默认查询适配器，再让调用方 install_host 覆盖。
        // 屏幕折算配置沿用 ConsoleBuiltinHostConfig 出厂值，字号取生效配置；活屏幕
        // 由 Session::set_screen_state / attach_console_screen_query 注入后原子读取。
        let mut screen_config = crate::ConsoleBuiltinHostConfig::default();
        if let Some(effective) = options.effective_config.as_ref() {
            screen_config.font_size = i64::from(effective.font_size);
        }
        let host_query = crate::SessionHostQuery::new(crate::ConsoleScreenQuery::new(screen_config));
        // 字体默认表来自 HostQueryState::new()（内置黑体/Saitamaar），再登记生效配置
        // 指定字体；平台真实装载探测由壳层经 host_query_handle().set_fonts / 显式覆盖。
        if let Some(effective) = options.effective_config.as_ref() {
            let name = effective.font_name();
            if !name.is_empty() {
                host_query.register_font(name);
            }
        }
        host.set_host_query_port(Some(Box::new(host_query.clone())));
        install_host(&mut host);
        // L26-P1-4：session 端口与 HostConsole 共用同一个角色显示 store，
        // exec 的 PRINT_ABL/PALAM 发布与 desktop/present 读取不再是两份副本。
        let host_ports = SessionHostPorts::from_arc(host.console().chara_display_arc());
        // W28-L4 r8：SessionRuntimeConfig.rand_seed 构造期注入宿主 RNG（None 保持宿主默认 0）。
        if let Some(seed) = options.rand_seed {
            host.seed_rng(seed as u64);
            // Kotlin `ProcessRuntime.kt:840` 只有单一 `store.randProvider`：表达式/PRINTDATA/STRDATA
            // 用 kernel RNG，状态化 RAND 用 host RNG；构造期须同种以保持可复现性。
            kernel.reseed_rng(seed as u64);
        }
        // W17-L2：把 EffectiveConfig 的字体名（本游戏 `FONT NAME:黑体`）播种进宿主样式快照，
        // 使 GETFONT 返回真实字体、CHKFONT("黑体")=true、@HTMLFONT 输出 face='黑体'。
        // L1 的 sync_host_style 在空 SETFONT 分支选择“不覆盖宿主快照”，不会 clobber 此播种。
        if let Some(effective) = options.effective_config.as_ref() {
            let name = effective.font_name();
            if !name.is_empty() {
                host.style_mut().snapshot_mut().font_name = ErbStr::from_str(&name);
                // 回读 HTML 的 face= 省略基准（Kotlin Config.FontName）。
                host.console_mut().set_default_font_name(&name);
            }
        }
        kernel.set_host(host);
        kernel.set_global_save(hook);
        kernel.set_game_save(game_save);
        // W28-L4 r5：CharaDisplay/AsyncCall 两端口注入 kernel（PRINT_ABL/PALAM、CALLSHARP 观察）；
        // 无对应组件时为 no-op 侧车，不改变既有执行结果。PNG payload 死链已按 L35-P3-1 删除。
        crate::kernel_adapters::wire_kernel_ports(&mut kernel, &host_ports);
        // W28-L4 r14：场景切换闸门由 kernel 持有（CALLSHARP SCENECHANGED 经 exec 端口置位），
        // session tick 经 kernel 消费并回调 hook；具体状态机复用 SceneChangeBoundary。
        kernel.set_scene_change_gate(Some(Box::new(SceneChangeBoundary::new())));
        // W7-KEYWORD：关键字表必须在标题入口执行（首个 GETNUM/ERDNAME/GETNUMB）之前就位。
        if let Some(tables) = options.keyword_tables.clone() {
            kernel.set_keyword_tables(tables);
        }
        // W10-ITEM：`VariableSize.csv` 尺寸必须在标题入口执行前注入（`VariableSizes.kt:72`：
        // 存储池按尺寸一次性分配；真实 `SYSTEM_TITLE` 首条即 LOADGLOBAL/访问 ITEMNAME 等）。
        if let Some(sizes) = options.variable_sizes.as_ref() {
            kernel.set_system_store(rusera_vm_store::VariableStore::new_system_with_sizes(
                256, sizes,
            ));
        }
        // CSV 名字表注入（ITEMNAME 等 `Storage::Csv` 常量）：KeywordTables 已在上方装入 kernel。
        if let Some(game_base) = options.game_base.clone() {
            kernel.set_game_base(game_base);
        }
        // W15-SaveCfg P3-③：EffectiveConfig 为唯一 emuera.config 源。存在时注入其
        // GETCONFIG 原始大写键值表（exec `expr.rs:1367` 大写查表）；否则回退旧 config_map。
        if let Some(effective) = options.effective_config.as_ref() {
            kernel.set_config_map(effective.config_map().clone());
        } else if let Some(config_map) = options.config_map.clone() {
            kernel.set_config_map(config_map);
        }
        kernel.apply_csv_names().map_err(SessionError::Erb)?;
        let mut session = Self {
            kernel,
            options,
            state: SessionState::Title,
            wait: None,
            wait_gen: 0,
            console_cursor: 0,
            events: Vec::new(),
            inputs: SessionInputQueue::new(),
            fault: None,
            total_executed: 0,
            finished_value: None,
            wait_machine: WaitMachine::new(),
            wait_entered_ms: 0,
            clock_ms: 0,
            scene_change_hook: None,
            host_ports,
            host_query,
            identity: crate::game_session::SessionIdentity::default(),
            begin_resume: None,
            host_input_await: false,
            last_pointer_state: None,
            shop_model: Default::default(),
            title_reentry_pending: false,
        };
        session.start_title()?;
        Ok(session)
    }

    // ------------------------------------------------------------------
    // W2-wire：宿主 / 等待规格 / 等待状态机访问
    // ------------------------------------------------------------------

    /// 会话持有的宿主（默认端口组；`Session::from_image` 已安装）。
    pub fn host(&self) -> &HostBundle {
        self.kernel
            .host()
            .expect("Session always installs a HostBundle in from_image")
    }

    /// 可变宿主（注入时钟 `set_now`、RNG `seed_rng`、输入状态等）。
    pub fn host_mut(&mut self) -> &mut HostBundle {
        self.kernel
            .host_mut()
            .expect("Session always installs a HostBundle in from_image")
    }

    /// 替换整个宿主。
    pub fn set_host(&mut self, host: HostBundle) {
        self.kernel.set_host(host);
    }

    /// Session 默认 HostQueryPort 的共享句柄：更新活屏幕、字体可用表或运行期上下文。
    /// 若当前 HostBundle 已被显式 `set_host_query_state/port` 覆盖，查询以覆盖值为准；
    /// 可把本句柄 clone 重新装回 HostBundle 恢复 session 默认适配器。
    pub fn host_query_handle(&self) -> crate::SessionHostQuery {
        self.host_query.clone()
    }

    /// 当前 session 适配器快照（不等同于已被显式覆盖的 HostBundle 查询）。
    pub fn host_query_snapshot(&self) -> rusera_vm_host::HostQueryState {
        self.host_query.snapshot()
    }

    /// 绑定/替换 UI 活屏幕；此后真实 exec CLIENTWIDTH/CLIENTHEIGHT 读取原子量现値。
    pub fn set_screen_state(
        &mut self,
        screen: Option<std::sync::Arc<rusera_vm_exec::ScriptScreenState>>,
    ) {
        self.host_query.set_screen_state(screen);
    }

    /// 直接共享一个 ConsoleBuiltinHost 的屏幕句柄（同一配置与活屏幕槽，后续 set_screen_state 同步）。
    pub fn attach_console_screen_query(&mut self, screen: crate::ConsoleScreenQuery) {
        self.host_query.set_screen_query(screen);
    }

    /// W28-L4：session 持有的 l1 host 端口集合（CharaDisplay/AsyncWait）。
    pub fn session_ports(&self) -> &SessionHostPorts {
        &self.host_ports
    }

    pub fn session_ports_mut(&mut self) -> &mut SessionHostPorts {
        &mut self.host_ports
    }

    /// W28-L4 r15：注入/替换标题读档与 BeginFlow 自动存档共用的 SavePort 绑定。
    pub fn set_save_binding(&mut self, binding: Option<crate::session_ports::SessionSaveBinding>) {
        self.host_ports.set_save_binding(binding);
    }

    /// W28-L4 r15：注入 gotoTitle 系统变量面 reset 接缝（l2 `store.resetData` 适配）。
    pub fn set_game_data_reset(
        &mut self,
        port: Option<Box<dyn crate::session_ports::GameDataResetPort>>,
    ) {
        self.host_ports.set_game_data_reset(port);
    }

    /// W28-L4 r16：注入/替换 gotoTitle 宿主清场钩子（`None` = 全 no-op）。
    pub fn set_goto_title_hooks(
        &mut self,
        hooks: Option<Box<dyn crate::session_ports::GotoTitleHostHooks>>,
    ) {
        self.host_ports.set_goto_title_hooks(hooks);
    }

    /// W28-L4 r5：运行期变更 [`Session::session_ports_mut`] 后把端口重新装配进 kernel；
    /// Chara/Async 适配器共享同一 Arc（PNG payload 端口已按 L35-P3-1 删除）。
    pub fn rewire_kernel_ports(&mut self) {
        crate::kernel_adapters::wire_kernel_ports(&mut self.kernel, &self.host_ports);
    }

    /// W28-L4 r7：会话身份装配只读访问（BootMeta/ConfigStore/GameBaseConsts）。
    pub fn identity(&self) -> &crate::game_session::SessionIdentity {
        &self.identity
    }

    /// W28-L4 r7：会话身份装配可变访问。
    pub fn identity_mut(&mut self) -> &mut crate::game_session::SessionIdentity {
        &mut self.identity
    }

    /// W28-L4 r7：替换会话身份（`SessionAssembly::install_into_session` 经此注入）。
    pub fn set_identity(&mut self, identity: crate::game_session::SessionIdentity) {
        self.identity = identity;
    }

    /// W28-L4 r8：挂起的 BeginFlow 宿主输入恢复描述（只读；`None` = 无挂起）。
    pub fn begin_resume(&self) -> Option<&crate::session::begin_flow::BeginFlowResume> {
        self.begin_resume.as_ref()
    }

    /// W28-L4 r8：写入/清除 BeginFlow 跨 tick 恢复描述。
    pub fn set_begin_resume(
        &mut self,
        resume: Option<crate::session::begin_flow::BeginFlowResume>,
    ) {
        self.begin_resume = resume;
    }

    /// W28-L4 r11：商店商品模型（测试/装配注入目录与金钱；内部可变性，`&self` 即可写）。
    pub fn shop_model(&self) -> &crate::session::begin_flow::SessionShopModel {
        &self.shop_model
    }

    /// W28-L4：安装装置专用空全局存档（`NoSaveSystemOps`：save no-op、load 恒 false，
    /// 锚 GameSession.kt:2228-2232）。真实存档路径应注入 `FileSystemOps` 实现。
    pub fn install_no_save_global_save(&mut self) {
        self.kernel
            .set_global_save(Some(Box::new(crate::NoSaveSystemOps)));
    }

    /// W28-L4：装载期 GETNUM 关系折叠表（GameSession.kt:2262-2278）。
    ///
    /// 关系关键词表直读内核符号权威 `KernelExec::symbol_service().relation_keywords()`
    /// （与 `VariableStore` 兼容代理共享同一 `SymbolService` 句柄），无需调用方传表。
    /// routed/gated 名单取 exec 活注册表常量。
    /// `include_gated` = `WITH_NICKNAME_MASTERNAME`：true 时门控关键词也映射整份表，
    /// false 时映射空表（原版字典为 null 的方向：折叠 -1，不折正数、也不拒绝折叠）。
    pub fn build_relation_fold_tables(
        &self,
        include_gated: bool,
    ) -> std::collections::BTreeMap<String, std::collections::BTreeMap<String, i64>> {
        let symbols = self.kernel.symbol_service();
        let relation_table = (*symbols.relation_keywords()).clone();
        crate::relation_fold_tables(
            &relation_table,
            rusera_vm_exec::RELATION_ROUTED_KEYWORDS,
            rusera_vm_exec::RELATION_GATED_KEYWORDS,
            include_gated,
        )
    }

    /// W28-L4：`consoleLines` 委托（ConsoleBuiltinHost.kt:266-271）。
    pub fn console_display_lines(&self) -> Vec<String> {
        self.host().console_display_lines()
    }

    /// W28-L4：`popPrintingLines` 读取即消费（ConsoleBuiltinHost.kt:289-294）。
    pub fn console_pop_printing_html(&mut self) -> String {
        self.host_mut().console_pop_printing_html()
    }

    /// W28-L4：`consoleStyle` 快照（ConsoleBuiltinHost.kt:249）。
    pub fn console_style_snapshot(&self) -> rusera_vm_ports::host_state::ConsoleStyleSnapshot {
        self.host().console_style_snapshot()
    }

    /// W28-L4：`configOverrides` 只读投影（ConsoleBuiltinHost.kt:377）。
    pub fn console_config_overrides(&self) -> std::collections::BTreeMap<String, String> {
        self.config_map()
    }

    /// 注入/卸下 SQLite 驱动端口（会话已过标题入口后换绑；首个入口前请用
    /// [`Session::from_image_with_global_save_and_host`]）。
    pub fn set_sql_port(&mut self, port: Option<Box<dyn rusera_vm_ports::host_state::SqlPort>>) {
        self.host_mut().set_sql_port(port);
    }

    /// W7-KEYWORD：注入运行期关键字表（CSV 系统表 + ERD 用户字典），透传给 `KernelExec`。
    pub fn set_keyword_tables(&mut self, tables: KeywordTables) {
        self.kernel.set_keyword_tables(tables);
    }

    /// 当前输入等待规格（等待态外为 `None`）。
    pub fn wait_spec(&self) -> Option<&WaitSpec> {
        self.kernel.wait_spec().or_else(|| {
            self.begin_resume.as_ref().map(|r| {
                if r.host_any_key {
                    &BEGIN_HOST_ANY_KEY_SPEC
                } else {
                    &BEGIN_HOST_WAIT_SPEC
                }
            })
        })
    }

    /// W22-L4：当前输入宏解析开关（DISABLE/ENABLE_INPUT_MACRO 写入 HostInput；默认 true）。
    pub fn input_macro_enabled(&self) -> bool {
        self.host().input_macro_enabled()
    }

    /// W22-L4：取走 SEQUENCEINPUT 待消费序列（一次性；下一次文本输入等待首部预填）。
    pub fn take_sequence_input(&mut self) -> Option<ErbStr> {
        self.host_mut().take_sequence_input()
    }

    /// 当前等待的整数默认值（INPUT/TINPUT 的 `def`；缺省 0）。
    pub fn wait_default_int(&self) -> i64 {
        self.kernel.wait_default_int()
    }

    /// 当前等待的字符串默认值（INPUTS/TINPUTS 的 `def`；缺省空串）。
    pub fn wait_default_str(&self) -> String {
        self.kernel.wait_default_str()
    }

    /// 只读等待状态机（草稿/指针/当前 `WaitState`）。
    pub fn wait_machine(&self) -> &WaitMachine {
        &self.wait_machine
    }

    /// 可变等待状态机（壳层可同步指针 `set_pointer`）。
    pub fn wait_machine_mut(&mut self) -> &mut WaitMachine {
        &mut self.wait_machine
    }

    // ------------------------------------------------------------------
    // 只读访问
    // ------------------------------------------------------------------

    pub fn state(&self) -> SessionState {
        self.state
    }

    pub fn waiting(&self) -> Option<WaitKind> {
        self.wait
    }

    fn set_wait(&mut self, next: Option<WaitKind>) {
        self.wait_gen = self.wait_gen.wrapping_add(1);
        self.wait = next;
        if next.is_some() {
            // 进入输入/限时/开屏等待 = C# Await 的 RefreshStrings(force_Paint: true)
            // 让出点（EmueraConsole.cs:847）：解冻并抓整帧快照，宿主桥接只读已发布帧。
            self.host_mut().console_mut().publish_frame_now();
        }
    }

    /// 单调等待世代（进入或离开等待递增；快照恢复同样推进，供宿主区分背靠背同形态等待）。
    pub fn wait_gen(&self) -> u64 {
        self.wait_gen
    }

    /// 最近一次会话边界时钟（毫秒；用于计算限时输入的截止时刻）。
    pub fn now_clock_ms(&self) -> u64 {
        self.clock_ms
    }

    /// 链 B 宿主对话框等待标记（SHOP/TRAIN 菜单 host await）：true 时控制台
    /// `WaitMachine` 与 `inputs` 队列都不服务本等待（见字段注与 `submit_input` 隔离）。
    /// 快照 save/restore 保真；测试/诊断只读。
    pub fn host_input_await(&self) -> bool {
        self.host_input_await
    }

    pub fn options(&self) -> &SessionOptions {
        &self.options
    }

    /// W17-L4：continue-on-gap 已跳过的缺口记录（只增；`clear_gap_hits` 清空）。
    pub fn gap_hits(&self) -> &[rusera_vm_exec::GapHit] {
        self.kernel.gap_hits()
    }

    /// W17-L4：清空缺口记录（不会关闭 continue-on-gap 开关）。
    pub fn clear_gap_hits(&mut self) {
        self.kernel.clear_gap_hits()
    }

    /// W16-L5：当前生效配置（`SessionOptions.effective_config`；未装配为 `None`）。
    pub fn effective_config(&self) -> Option<&rusera_vm_config::EffectiveConfig> {
        self.options.effective_config.as_ref()
    }

    /// W16-L5：替换生效配置并立即重注入内核 GETCONFIG 原始表。
    ///
    /// 配置是宿主侧 `emuera.config` 面（不进 `.sav` 变量容器）；跨进程读档由宿主重新
    /// 装载配置后经本方法/`SessionOptions` 重注入，会话内快照恢复也会回注快照携带的表。
    pub fn set_effective_config(&mut self, effective: rusera_vm_config::EffectiveConfig) {
        self.kernel.set_config_map(effective.config_map().clone());
        self.options.effective_config = Some(effective);
    }

    /// W16-L5：当前注入内核的配置原始表（`EffectiveConfig.config_map` 优先，
    /// 否则回退旧 `config_map`；均无则空表）。快照信封据此携带配置一致性副本。
    /// 生效配置的确定性有序快照（键按字典序）；不再转无序 HashMap。
    pub fn config_map(&self) -> std::collections::BTreeMap<String, String> {
        self.active_config_map()
    }

    /// 单键热更新配置：同步会话持有的配置真值（快照/控制台投影）与内核 GETCONFIG 原始表。
    ///
    /// 避免宿主经 `config_map()` 取回整表、插入一项再 `set_config_map` 全量回写。
    pub fn set_config_value(&mut self, key: String, value: String) {
        if let Some(effective) = self.options.effective_config.as_mut() {
            effective.config_map.insert(key.clone(), value.clone());
        } else {
            self.options
                .config_map
                .get_or_insert_with(std::collections::HashMap::new)
                .insert(key.clone(), value.clone());
        }
        self.kernel.set_config_value(key, value);
    }

    /// W16-L5：有序配置表（快照编码用；确定性 BTreeMap）。
    pub(crate) fn active_config_map(&self) -> std::collections::BTreeMap<String, String> {
        let map = if let Some(effective) = self.options.effective_config.as_ref() {
            effective.config_map()
        } else if let Some(map) = self.options.config_map.as_ref() {
            map
        } else {
            return std::collections::BTreeMap::new();
        };
        map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    /// W16-L5：控制台读取游标（`take_console_delta` 推进；快照保存/恢复一致性标量）。
    pub fn console_cursor(&self) -> u64 {
        self.console_cursor
    }

    pub fn kernel(&self) -> &KernelExec<S> {
        &self.kernel
    }

    pub fn kernel_mut(&mut self) -> &mut KernelExec<S> {
        &mut self.kernel
    }

    /// 已锁存的错误（`Fault` 后为 `Some`）。
    pub fn fault(&self) -> Option<&SessionError> {
        self.fault.as_ref()
    }

    /// 累计执行指令数（跨 tick、跨续跑）。
    pub fn total_executed(&self) -> u64 {
        self.total_executed
    }

    /// 最近一次 `Returned` 的返回值（`Finished` 后可用）。
    pub fn finished_value(&self) -> Option<i64> {
        self.finished_value
    }

    /// 未取走的事件（`take_events` 取走后清空）。
    pub fn events(&self) -> &[SessionEvent] {
        &self.events
    }

    // ------------------------------------------------------------------
    // 输入 seam（等待 w2-input / w2-core 接线）
    // ------------------------------------------------------------------

    /// 提交一个输入事件（进本地队列，等待态的下一次 `tick` 消费）。
    ///
    /// 链 B host await（SHOP/TRAIN 菜单 BeginFlow 跨 tick 挂起）时，注入的选择/数值直接
    /// 进 BeginFlow 宿主输入槽（[`submit_begin_input`]），不走链 A WaitMachine：此刻内核帧已
    /// Returned，若喂 WaitMachine 再 `resume_with`，会在非 InCall 帧上报 "not in call"。
    /// 链 A 的 `WAIT_INPUT` 等待由 `wait_machine` 承载，照常入队。
    pub fn submit_input(&mut self, event: InputEvent) {
        // 链 B 宿主菜单等待：选择走 begin_input 槽；无法解析成菜单编号的事件不进控制台队列
        // （空提交 / 取消 / 原始按键对宿主对话框无效，丢弃保持等待，不污染链 A 机器）。
        if self.host_input_await {
            if self.host_any_key_pending() {
                // 宿主 read_any_key 等待与 WaitMachine::AnyKey 同确认面；只认真正确认事件
                //（按下/点按），指针移动/按键抬起/取消保持等待。
                let value = match &event {
                    InputEvent::Vm(ev) if Self::vm_confirms_any_key(ev) => Some(0),
                    InputEvent::Choice(n) => Some(*n),
                    InputEvent::Line(s) => {
                        let t = s.trim();
                        if t.is_empty() {
                            Some(0)
                        } else {
                            t.parse::<i64>().ok()
                        }
                    }
                    _ => None,
                };
                if let Some(value) = value {
                    self.submit_begin_any_key(&value.to_string());
                }
                return;
            }
            let value = match &event {
                InputEvent::Choice(n) => Some(*n),
                InputEvent::Line(s) => s.trim().parse::<i64>().ok(),
                _ => None,
            };
            if let Some(value) = value {
                self.submit_begin_input(value);
            }
            return;
        }
        self.inputs.push(event);
    }

    /// 当前链 B 挂起是否由宿主 `read_any_key` 触发。
    fn host_any_key_pending(&self) -> bool {
        self.begin_resume.as_ref().is_some_and(|r| r.host_any_key)
    }

    /// 归一输入事件是否满足 AnyKey 确认面（直接复用 input crate 无状态真值表）。
    fn vm_confirms_any_key(event: &VmInputEvent) -> bool {
        rusera_vm_input::any_key_confirms(event)
    }

    /// W28-L4：请求场景切换（经 kernel 闸门置位；下一次 `tick` 推进边界一次性消费）。
    pub fn request_scene_change(&mut self) {
        self.kernel.request_scene_change();
    }

    /// W28-L4：安装场景切换旁路回调（消费时调用；回调 panic 由边界吞掉，不影响 tick）。
    pub fn set_scene_change_hook(&mut self, hook: Option<Box<dyn FnMut()>>) {
        self.scene_change_hook = hook;
    }

    /// W28-L4：在会话推进边界消费场景切换请求（经 kernel 闸门先清标志，再旁路调宿主 hook）。
    pub fn consume_scene_change_boundary(&mut self) {
        if !self.kernel.scene_gate_pending() {
            return;
        }
        // 先经 exec 端口一次性清标志（kernel 拥有闸门状态机）。
        self.kernel.consume_scene_change_gate();
        // 宿主 hook 在 session 层旁路回调；panic 吞掉（Kotlin runCatching 同口径），不影响 tick。
        if let Some(hook) = self.scene_change_hook.as_deref_mut() {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| hook()));
        }
    }

    /// W2-wire：直接把一个 `rusera-vm-input` 归一事件（指针/按键/IME/滚轮）喂给等待状态机。
    /// 仅等待 `Input` 态生效；非等待态忽略并返回空转报告。
    pub fn feed_vm_event(
        &mut self,
        event: &VmInputEvent,
        now_ms: u64,
    ) -> Result<TickReport, SessionError> {
        if self.state == SessionState::Fault {
            return Err(self.fault.clone().unwrap_or_else(|| {
                SessionError::Erb(ErbError::Internal {
                    at: "Session::feed_vm_event",
                    detail: "fault state without latched error".to_string(),
                })
            }));
        }
        if self.state != SessionState::WaitInput || !matches!(self.wait, Some(WaitKind::Input)) {
            return Ok(self.idle_report());
        }
        if self.host_input_await {
            // 链 B：仅宿主 read_any_key 等待可被归一按键/点按确认；菜单数值等待只认
            // begin_input 槽（submit_input/会话命令），不把原始按键送进已 Returned 的内核帧。
            if self.host_any_key_pending() && Self::vm_confirms_any_key(event) {
                self.clock_ms = now_ms;
                self.submit_begin_any_key("0");
            }
            return Ok(self.idle_report());
        }
        self.clock_ms = now_ms;
        // 与 tick_wait_input 同一口径：Text 超时先于同拍事件处理。
        if let Some(WaitSpec::Text { timeout_ms, .. }) = self.kernel.wait_spec() {
            if *timeout_ms > 0 && now_ms.saturating_sub(self.wait_entered_ms) >= *timeout_ms {
                return self.on_wait_timeout(now_ms);
            }
        }
        let outcome = self.wait_machine.feed(event, now_ms);
        match outcome {
            WaitOutcome::Pending => Ok(self.idle_report()),
            other => self.on_wait_outcome(other, now_ms),
        }
    }

    pub fn input_len(&self) -> usize {
        self.inputs.len()
    }

    pub fn input_is_empty(&self) -> bool {
        self.inputs.is_empty()
    }

    pub fn inputs(&self) -> &SessionInputQueue {
        &self.inputs
    }

    /// 请求中止：置位内核的原子 abort 标志，下一次 `tick` 返回 `Aborted` → `Finished`。
    pub fn request_abort(&self) {
        self.kernel.abort_flag().store(true, Ordering::Relaxed);
    }

    // ------------------------------------------------------------------
    // 控制台 / 事件读出
    // ------------------------------------------------------------------

    /// 取出自上次读后新增的控制台片段（原始 `ConsoleDelta`，`seq` 单调）。
    ///
    /// 正常路径 `delta.seq_base == 旧 console_cursor`，为连续增量；若本会话长时间未读、
    /// 旧游标已被 exec 保留窗口淘汰，内核降级返回新的全屏窗口，此时
    /// `delta.seq_base > 旧 console_cursor`。调用方据此重置旧显示态并用返回块重建，
    /// 随后游标推进到末块 `seq+1`，下一次读取自动恢复连续增量。
    pub fn take_console_delta(&mut self) -> ConsoleDelta {
        let delta = self.kernel.console_delta(self.console_cursor);
        if let Some(last) = delta.chunks.last() {
            self.console_cursor = last.seq + 1;
        } else if delta.seq_base > self.console_cursor {
            // 空窗口（如 CLEARLINE 清空后尚无新块）也完成重同步：旧游标跳到新基线，
            // 后续新输出按普通增量交付。
            self.console_cursor = delta.seq_base;
        }
        delta
    }

    /// W21-L1：当前存活控制台片段的全量快照（不动 `console_cursor`）。
    ///
    /// `CLEARLINE`/`CLEAR` 会在内核里截断控制台，重读才能看到删除后的真实屏幕面；
    /// 保留窗口有界后，本方法返回当前保留的存活块（`seq_base` 为窗口起点；若旧历史
    /// 已淘汰则 `seq_base > 0`），调用方用全新显示模型折叠这些块，不把它当连续增量。
    /// desktop golden 每个等待点记的就是这份全屏口径。
    pub fn console_snapshot_delta(&mut self) -> ConsoleDelta {
        self.kernel.console_delta(0)
    }

    /// 取出自上次读后新增的控制台文本（`Text` 片段按 UTF-16 还原，`Newline` 记 `'\n'`）。
    /// 诊断文本用途：UTF-16 中孤立代理项经 `from_utf16_lossy` 变为 U+FFFD，属有损投影；
    /// 精确代码单元检查请读 `console_delta` 的 `PrintChunk`。
    pub fn take_console_text(&mut self) -> String {
        let delta = self.take_console_delta();
        let mut out = String::new();
        for chunk in &delta.chunks {
            match chunk.kind {
                PrintKind::Text => {
                    out.push_str(&String::from_utf16_lossy(chunk.text.units()));
                }
                PrintKind::Newline => out.push('\n'),
            }
        }
        out
    }

    /// 取走并清空会话事件。
    pub fn take_events(&mut self) -> Vec<SessionEvent> {
        std::mem::take(&mut self.events)
    }

    // ------------------------------------------------------------------
    // 宿主驱动入口（BEGIN 派发 / 重入调用；不处于执行中或等待态时可用）
    // ------------------------------------------------------------------

    /// 宿主发起一次顶层调用（如 `BEGIN TITLE` 后重新调 `SYSTEM_TITLE`、`BEGIN FIRST` 调
    /// `EVENTFIRST`）。仅允许在 `Title` / `Finished` 状态（内核无活动调用、无等待）发起；
    /// 其余状态返回 `SessionError::Busy` 且不锁存 `Fault`。
    pub fn call_function(&mut self, name: &str, now_ms: u64) -> Result<TickReport, SessionError> {
        match self.state {
            SessionState::Title | SessionState::Finished => {}
            other => return Err(SessionError::Busy(other)),
        }
        self.clock_ms = now_ms;
        self.set_state(SessionState::Running);
        let max = self.options.max_instructions;
        match self.kernel.call_function(name, max, now_ms) {
            Ok(outcome) => {
                let ext = self.extended_of_step(outcome);
                self.finish_extended(ext)
            }
            Err(e) => {
                let se = SessionError::Call(e);
                self.latch_fault(se.clone());
                Err(se)
            }
        }
    }

    // ------------------------------------------------------------------
    // tick 驱动
    // ------------------------------------------------------------------

    /// 推进会话一个时间片。
    ///
    /// - `Running`：调 `KernelExec::resume(max_instructions, now_ms)` 续跑；预算耗尽停在
    ///   `Running`（`budget_exhausted=true`），下一次 `tick` 接着跑。
    /// - `WaitInput(Input)`：队首非 `Cancel` 事件到达才恢复执行（本地 seam；值传递待 wiring）。
    /// - `WaitInput(Time{until_ms})`：`now_ms >= until_ms` 才恢复。
    /// - `WaitInput(OpeningMenu)`：消费 `InputEvent::Choice(0)` → `Initialize`。
    /// - `Initialize`：派发 `EVENTFIRST`（`force=true`；缺失 → `Fault`）。
    /// - `Finished`：空转；`Fault`：返回锁存错误。
    pub fn tick(&mut self, now_ms: u64) -> Result<TickReport, SessionError> {
        self.clock_ms = now_ms;
        let __tick_t0 = std::time::Instant::now();
        TICK_RESUME_NS.with(|c| c.set((0, 0)));
        let result = match self.state {
            SessionState::Fault => Err(self.fault.clone().unwrap_or_else(|| {
                SessionError::Erb(ErbError::Internal {
                    at: "Session::tick",
                    detail: "fault state without latched error".to_string(),
                })
            })),
            SessionState::Finished => Ok(self.idle_report()),
            SessionState::Title => {
                // W28-L4 r17：gotoTitle 复位后下一 tick 经现有标题泵重入（缺 SYSTEM_TITLE
                // 时落 OpeningMenu 开屏菜单；有则调 SYSTEM_TITLE）。仅消费一次。
                if self.title_reentry_pending {
                    self.title_reentry_pending = false;
                    self.start_title()?;
                }
                Ok(self.idle_report())
            }
            SessionState::Initialize => self.dispatch_event_first(now_ms),
            SessionState::Running => self.resume_slice(now_ms),
            SessionState::WaitInput => match self.wait {
                Some(WaitKind::Input) => self.tick_wait_input(now_ms),
                Some(WaitKind::Time { until_ms }) => self.tick_wait_time(until_ms, now_ms),
                Some(WaitKind::OpeningMenu) => self.tick_opening_menu(),
                None => Ok(self.idle_report()),
            },
        };
        // W28-L4：会话推进边界消费场景切换请求（一次性、旁路回调，不影响 tick 结果）。
        let __before_scene = std::time::Instant::now();
        self.consume_scene_change_boundary();
        if cfg!(target_os = "android") {
            let total = __tick_t0.elapsed();
            if total.as_millis() >= 60 {
                let scene = __before_scene.elapsed();
                let (rn, _re) = TICK_RESUME_NS.with(|c| c.get());
                let other = total.as_nanos().saturating_sub(rn);
                let msg = format!(
                    "total={:.1}ms resume={:.1}ms other={:.1}ms scene={:.1}ms exec={}\n",
                    total.as_secs_f64() * 1e3,
                    rn as f64 / 1e6,
                    other as f64 / 1e6,
                    scene.as_secs_f64() * 1e3,
                    result.as_ref().map(|r| r.executed).unwrap_or(0),
                );
                let _ = std::fs::write(
                    "/data/user/0/com.eratw.port.rusera.debug/files/eratw/update/rust-tick-perf.txt",
                    msg,
                );
            }
        }
        result
    }

    // ------------------------------------------------------------------
    // 内部：标题启动
    // ------------------------------------------------------------------

    fn start_title(&mut self) -> Result<(), SessionError> {
        let entry = self.options.entry.clone();
        let max = self.options.max_instructions;
        let now = self.options.start_ms;
        self.clock_ms = now;
        self.events.push(SessionEvent::EntryStarted {
            entry: entry.clone(),
        });

        // BeginFlow.kt:1059-1063：SYSTEM_TITLE 缺失不是错误 → 画默认标题、等开屏菜单输入。
        if entry == "SYSTEM_TITLE" && self.kernel.image().resolve_function(&entry).is_none() {
            self.events.push(SessionEvent::DefaultTitle);
            self.set_wait(Some(WaitKind::OpeningMenu));
            self.set_state(SessionState::WaitInput);
            return Ok(());
        }

        self.set_state(SessionState::Running);
        match self.kernel.call_function(&entry, max, now) {
            Ok(outcome) => {
                let ext = self.extended_of_step(outcome);
                self.finish_extended(ext).map(|_| ())
            }
            Err(e) => {
                let se = SessionError::Call(e);
                self.latch_fault(se.clone());
                Err(se)
            }
        }
    }

    // ------------------------------------------------------------------
    // 内部：执行步 / 等待恢复
    // ------------------------------------------------------------------

    fn resume_slice(&mut self, now_ms: u64) -> Result<TickReport, SessionError> {
        let max = self.options.max_instructions;
        let __t = std::time::Instant::now();
        let __r = self.kernel.resume(max, now_ms);
        TICK_RESUME_NS.with(|c| c.set((__t.elapsed().as_nanos(), 0)));
        match __r {
            Ok(ext) => self.finish_extended(ext),
            Err(e) => {
                let se = SessionError::Call(e);
                self.latch_fault(se.clone());
                Err(se)
            }
        }
    }

    fn tick_wait_input(&mut self, now_ms: u64) -> Result<TickReport, SessionError> {
        // 链 B 宿主菜单等待：控制台机器与积压队列都不服务本等待（选择只走 begin_input 槽）。
        // 这里直接空转，避免拿陈旧事件喂上一个 console prompt、在已 Returned 的内核帧上续跑。
        if self.host_input_await {
            return Ok(self.idle_report());
        }
        // W2-wire：Text 超时判据（WaitMachine 的 deadline 只管 Number；Text 的 timeout 在原版
        // EmueraConsole.cs:1035-1044 的同一计时器里到点提交 DefStrValue/空串）。
        if let Some(WaitSpec::Text { timeout_ms, .. }) = self.kernel.wait_spec() {
            let timeout = *timeout_ms;
            if timeout > 0 && now_ms.saturating_sub(self.wait_entered_ms) >= timeout {
                return self.on_wait_timeout(now_ms);
            }
        }
        // W2-wire：输入经 WaitMachine 归一；旧 `InputEvent::{Line,Choice}` 翻译为 IME 提交 + Return。
        let spec = self.kernel.wait_spec().cloned().unwrap_or(WaitSpec::AnyKey);
        while let Some(event) = self.inputs.pop() {
            if matches!(event, InputEvent::Cancel) {
                // 取消不供给输入：等待点保持等待。
                continue;
            }
            // 空提交采用语句默认值（INPUT/TINPUT 缺省 0，INPUTS/TINPUTS 缺省字符串）。
            let effective: InputEvent;
            let used = match (&spec, &event) {
                (WaitSpec::Number { .. }, InputEvent::Line(s)) if s.trim().is_empty() => {
                    effective = InputEvent::Line(self.kernel.wait_default_int().to_string());
                    &effective
                }
                (WaitSpec::Text { .. }, InputEvent::Line(s)) if s.is_empty() => {
                    let d = self.kernel.wait_default_str();
                    if d.is_empty() {
                        &event
                    } else {
                        effective = InputEvent::Line(d);
                        &effective
                    }
                }
                _ => &event,
            };
            let mut outcome = WaitOutcome::Pending;
            for vm_event in legacy_to_vm_events(used) {
                let o = self.wait_machine.feed(&vm_event, now_ms);
                if matches!(o, WaitOutcome::Satisfied(_) | WaitOutcome::TimedOut) {
                    outcome = o;
                    break;
                }
            }
            let is_line_submission = matches!(event, InputEvent::Line(_) | InputEvent::Choice(_));
            self.events.push(SessionEvent::InputConsumed(event));
            if !matches!(outcome, WaitOutcome::Pending) {
                return self.on_wait_outcome(outcome, now_ms);
            }
            // 旧 Line 是整条提交：解析失败/越界后原版清行重等（草稿不拼接到下一次提交），
            // 重新 enter 保留原计时起点（Text 超时判据不变）。Vm 逐键事件必须保住在途
            // 草稿，不能因一次 Pending 按键清空 WaitMachine。
            if is_line_submission {
                let entered = self.wait_entered_ms;
                self.wait_machine.enter(spec.to_wait_state(), entered);
            }
        }
        if matches!(self.wait_machine.poll(now_ms), WaitOutcome::TimedOut) {
            return self.on_wait_outcome(WaitOutcome::TimedOut, now_ms);
        }
        Ok(self.idle_report())
    }

    /// W2-wire：WaitMachine 给出 Satisfied/TimedOut → 调内核 `resume_with`/`resume_timeout`。
    fn on_wait_outcome(
        &mut self,
        outcome: WaitOutcome,
        now_ms: u64,
    ) -> Result<TickReport, SessionError> {
        let max = self.options.max_instructions;
        let __t = std::time::Instant::now();
        let result = match outcome {
            WaitOutcome::Satisfied(value) => self.kernel.resume_with(value, max, now_ms),
            WaitOutcome::TimedOut => self.kernel.resume_timeout(max, now_ms),
            WaitOutcome::Pending => return Ok(self.idle_report()),
        };
        TICK_RESUME_NS.with(|c| c.set((__t.elapsed().as_nanos(), 0)));
        self.finish_resume_result(result)
    }

    fn finish_resume_result(
        &mut self,
        result: Result<ExtendedYield, rusera_vm_exec::CallError>,
    ) -> Result<TickReport, SessionError> {
        match result {
            Ok(ext) => {
                self.wait_machine.cancel();
                self.set_wait(None);
                self.set_state(SessionState::Running);
                self.finish_extended(ext)
            }
            Err(e) => {
                let se = SessionError::Call(e);
                self.latch_fault(se.clone());
                Err(se)
            }
        }
    }

    /// 控制台文本框当前文本（与脚本 `GETTEXTBOX` 同源 `ConsolePort::text_box`）。
    pub fn text_box_text(&mut self) -> String {
        rusera_vm_ports::host_state::ConsolePort::text_box(self.host_mut().console_mut()).to_string()
    }

    /// 写控制台文本框文本（宿主预填镜像；脚本 `GETTEXTBOX` 立即读到）。
    pub fn set_text_box_text(&mut self, text: &str) {
        self.host_mut().console_mut().set_text_box_str(text);
    }

    /// 原语数值提交（CBG 按钮值 / 原语鼠标输入）：仅 `WaitSpec::WaitKey` / `TimedWaitKey`
    /// 等待（对应 `INPUTMOUSEKEY` 的 `IsWaitingPrimitive` 闸）消费，其余等待不推进并返回 `false`。
    pub fn submit_primitive_value(&mut self, value: i64) -> Result<bool, SessionError> {
        let now_ms = self.clock_ms;
        self.submit_primitive_value_at(value, now_ms)
    }

    /// 带显式会话时钟的原语数值提交：先刷新 `clock_ms`，恢复后新建等待以该时刻为起点，
    /// 避免无时间戳旧入口在恢复后留下旧时钟。
    pub fn submit_primitive_value_at(
        &mut self,
        value: i64,
        now_ms: u64,
    ) -> Result<bool, SessionError> {
        let eligible = self.state() == SessionState::WaitInput
            && self.waiting() == Some(WaitKind::Input)
            && !self.host_input_await
            && matches!(
                self.kernel.wait_spec(),
                Some(WaitSpec::WaitKey | WaitSpec::TimedWaitKey { .. })
            );
        if !eligible {
            return Ok(false);
        }
        self.clock_ms = now_ms;
        let max = self.options.max_instructions;
        let res = self.kernel.resume_primitive_int(value, max);
        self.finish_resume_result(res).map(|_| true)
    }

    /// 最近一次被接受的 pointer 现场（坐标/按钮位/颜色值）；旧无坐标提交不改写它。
    ///
    /// 写路径为 `&mut self` 单线程会话字段，读取零锁；状态机拒绝的提交不覆盖历史现场。
    pub fn last_pointer_state(&self) -> Option<crate::input::PointerInputState> {
        self.last_pointer_state
    }

    /// CBG 指针按钮提交：仅在 `INPUTMOUSEKEY`（`WaitSpec::WaitKey | TimedWaitKey`）输入等待
    /// 被消费；保存最后现场并把同一组坐标/按钮位/颜色值传进 exec 写 `RESULT:0..5`。
    ///
    /// 语义锚：Kotlin `QueueInputSink.kt:1216-1221,1754-1768`；C# `Process.cs:306-315`、
    /// `EmueraConsole.cs:1341-1342,1368-1378`。缺省左键位由调用方/wire 补齐为 `0x100000`。
    /// 非等待或其它等待规格返回 `false`，不写状态、不推进、不写任何 RESULT 槽。
    pub fn submit_cbg_button(
        &mut self,
        value: i64,
        client_x: i32,
        client_y_from_top: i32,
        client_height_px: u32,
        mouse_button_bits: i64,
    ) -> Result<bool, SessionError> {
        let now_ms = self.clock_ms;
        self.submit_cbg_button_at(
            value,
            client_x,
            client_y_from_top,
            client_height_px,
            mouse_button_bits,
            now_ms,
        )
    }

    /// 带显式时钟的 CBG 指针提交；坐标/颜色现场保存在 session，续跑/新等待时间同
    /// [`Self::submit_primitive_value_at`]。
    pub fn submit_cbg_button_at(
        &mut self,
        value: i64,
        client_x: i32,
        client_y_from_top: i32,
        client_height_px: u32,
        mouse_button_bits: i64,
        now_ms: u64,
    ) -> Result<bool, SessionError> {
        let eligible = self.state() == SessionState::WaitInput
            && self.waiting() == Some(WaitKind::Input)
            && !self.host_input_await
            && matches!(
                self.kernel.wait_spec(),
                Some(WaitSpec::WaitKey | WaitSpec::TimedWaitKey { .. })
            );
        if !eligible {
            return Ok(false);
        }
        let pointer = crate::input::PointerInputState {
            client_x,
            client_y_from_top,
            client_height_px,
            mouse_button_bits,
            color_value: value,
        };
        self.clock_ms = now_ms;
        let max = self.options.max_instructions;
        let res = self.kernel.resume_cbg_button(
            pointer.color_value,
            pointer.client_x,
            pointer.client_y_from_top,
            pointer.client_height_px,
            pointer.mouse_button_bits,
            max,
        );
        self.finish_resume_result(res)?;
        self.last_pointer_state = Some(pointer);
        Ok(true)
    }

    /// 带指针现场的映射色提交：沿用既有映射色交付语义（不冒充 CBG 整组），并保存最近
    /// pointer 现场供宿主/测试核对；只有实际被等待接受的提交才更新状态。
    pub fn submit_mapped_color_with_pointer(
        &mut self,
        color: i64,
        client_x: i32,
        client_y_from_top: i32,
        client_height_px: u32,
        mouse_button_bits: i64,
    ) -> Result<bool, SessionError> {
        let eligible = self.state() == SessionState::WaitInput
            && self.waiting() == Some(WaitKind::Input)
            && !self.host_input_await;
        if !eligible {
            return Ok(false);
        }
        let accepted = self.submit_mapped_color(color)?;
        if accepted {
            self.last_pointer_state = Some(crate::input::PointerInputState {
                client_x,
                client_y_from_top,
                client_height_px,
                mouse_button_bits,
                color_value: color,
            });
        }
        Ok(accepted)
    }

    /// 映射色点击提交：取色/鼠标键等待交整数值，数值 `INPUT` 交十进制行，确认键等待空行推进。
    pub fn submit_mapped_color(&mut self, color: i64) -> Result<bool, SessionError> {
        if self.state() != SessionState::WaitInput
            || self.waiting() != Some(WaitKind::Input)
            || self.host_input_await
        {
            return Ok(false);
        }
        match self.kernel.wait_spec() {
            Some(WaitSpec::WaitKey | WaitSpec::TimedWaitKey { .. }) => {
                self.submit_primitive_value(color)
            }
            Some(WaitSpec::Number { .. }) => {
                self.submit_input(InputEvent::Line(color.to_string()));
                Ok(true)
            }
            Some(WaitSpec::AnyKey | WaitSpec::TimedAnyKey { .. }) => {
                self.submit_input(InputEvent::Line(String::new()));
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// W2-wire：Text 等待到点（写空串并续跑 / 其它规格无默认值保持等待）。
    fn on_wait_timeout(&mut self, now_ms: u64) -> Result<TickReport, SessionError> {
        let max = self.options.max_instructions;
        match self.kernel.resume_timeout(max, now_ms) {
            Ok(ext) => {
                // 无论超时后续跑落回等待还是结束，旧等待机都已完成；清掉旧状态后统一走
                // finish_extended，新等待（若有）以 clock_ms=now_ms 重新 enter 并刷新起点。
                self.wait_machine.cancel();
                self.set_wait(None);
                self.set_state(SessionState::Running);
                self.finish_extended(ext)
            }
            Err(e) => {
                let se = SessionError::Call(e);
                self.latch_fault(se.clone());
                Err(se)
            }
        }
    }

    fn tick_wait_time(&mut self, until_ms: u64, now_ms: u64) -> Result<TickReport, SessionError> {
        if now_ms < until_ms {
            return Ok(self.idle_report());
        }
        self.set_wait(None);
        self.set_state(SessionState::Running);
        self.resume_slice(now_ms)
    }

    fn tick_opening_menu(&mut self) -> Result<TickReport, SessionError> {
        let Some(event) = self.inputs.pop() else {
            return Ok(self.idle_report());
        };
        let choice = match event {
            InputEvent::Choice(c) => c,
            // 开屏菜单只认选择事件；其他事件无效 → 重等（Process.cs:2192-2198）。
            _ => return Ok(self.idle_report()),
        };
        self.events
            .push(SessionEvent::InputConsumed(InputEvent::Choice(choice)));
        match choice {
            0 => {
                // Process.cs:2169-2180：新游戏 → First_Begin。
                self.events.push(SessionEvent::NewGameSelected);
                self.set_wait(None);
                self.set_state(SessionState::Initialize);
                Ok(self.idle_report())
            }
            1 => {
                // Process.cs:2181-2190：有注入 SavePort 时走完整读档（复用
                // load_from_save_binding 的 SaveBridge 门控/apply）；无端口保持事件 seam。
                let Some(binding) = self.host_ports.save_binding() else {
                    self.events.push(SessionEvent::LoadGameRequested);
                    self.set_wait(Some(WaitKind::OpeningMenu));
                    return Ok(self.idle_report());
                };
                let slot = binding.title_load_slot;
                match self.load_from_save_binding(slot) {
                    Ok(_outcome) => {
                        // 读档后清开屏瞬态，回 Title 空闲；宿主可经 call_function 驱动
                        // SYSTEM_LOADEND/EVENTLOAD（对齐 C# beginDataLoaded→SYSTEM_LOADEND）。
                        self.inputs.clear();
                        self.wait_machine.cancel();
                        self.set_wait(None);
                        self.fault = None;
                        self.begin_resume = None;
                        self.set_state(SessionState::Title);
                    }
                    Err(_) => {
                        // 菜单读档失败不锁死：错误已由共享编排落控制台，保持开屏菜单可重试。
                        self.set_wait(Some(WaitKind::OpeningMenu));
                    }
                }
                Ok(self.idle_report())
            }
            _ => {
                // 无效值：原版删行+重新等输入（Process.cs:2192-2198）。
                self.set_wait(Some(WaitKind::OpeningMenu));
                Ok(self.idle_report())
            }
        }
    }

    /// W28-L4 r20：经当前 [`SessionSaveBinding`] 读指定槽并 apply 进内核。
    ///
    /// 标题菜单直驱链 [`Session::tick_opening_menu`] 与 BeginFlow 泵外一拍
    /// [`Session::apply_begin_flow_load`] 共用本编排（铁律 11：SaveBridge 门控/apply 与
    /// 端口保留只落一处）。take 出 owned binding 以避开 `&mut self.kernel` 与
    /// `binding.port` 的重叠借用，成败都把 binding 放回（供重试与 BeginFlow AUTO_SAVE 复用）；
    /// 成功发 [`SessionEvent::SlotLoaded`]，失败把错误落宿主控制台。本方法**不**改会话状态/等待态，
    /// 由调用方按各自驱动链决定落点（标题菜单失败回 OpeningMenu 可重试；BeginFlow 泵链回 Title）。
    ///
    /// 读档语义锚：`vEvaluator.LoadFrom(slot)`（`Process.cs:2950-2951`）→ `beginDataLoaded`
    /// （`Process.cs:2956`）；SaveBridge 门控与变量 apply 由 `load_from_slot_with_kernel` 承担。
    /// W28-L4 r21：读档 apply + 发 [`SessionEvent::SlotLoaded`] 的单一语义拥有者（铁律 11）。
    ///
    /// 命令流 [`SessionCommand::LoadFromSlot`]/[`SessionCommand::LoadFromSlotWithTextOptions`]
    /// 与标题 binding 链 [`Session::load_from_save_binding`] 共用本方法：SaveBridge 门控/apply
    /// 由 [`Session::load_from_slot_with_kernel`] 承担，SlotLoaded 事件只在此构造一次。
    /// 错误原样返回：命令流经 `?` 上抛给调用方，binding 链自行落宿主控制台。
    fn apply_slot_load(
        &mut self,
        slot: i32,
        port: &mut dyn SavePort,
        game_base: &GameBaseData,
        text_read_options: Option<TextReadOptions>,
    ) -> Result<SlotLoadOutcome, SessionSaveError> {
        let outcome = self.load_from_slot_with_kernel(slot, port, game_base, text_read_options)?;
        self.events.push(SessionEvent::SlotLoaded {
            slot,
            unique_code: outcome.unique_code,
            script_version: outcome.script_version,
            applied: outcome.report.applied,
        });
        Ok(outcome)
    }

    fn load_from_save_binding(&mut self, slot: i32) -> Result<SlotLoadOutcome, SessionSaveError> {
        let Some(mut binding) = self.host_ports.take_save_binding() else {
            // 调用方（标题菜单/BeginFlow 泵外）均先确认绑定存在；此处为防御性契约错误。
            return Err(SessionSaveError::Snapshot(format!(
                "读档请求存在但无 SavePort 绑定（槽位 {slot}）"
            )));
        };
        let game_base = binding.game_base.clone();
        // r18：binding 携带的文本读侧段集（PC 4.981 Float9）随读档请求透传；Copy 字段先复制，
        // 避免与 binding.port 的可变借用冲突。
        let text_read_options = binding.text_read_options;
        let load = self.apply_slot_load(slot, binding.port.as_mut(), &game_base, text_read_options);
        // 端口保留：成功/失败都放回，供重试与 BeginFlow AUTO_SAVE 复用。
        self.host_ports.set_save_binding(Some(binding));
        if let Err(e) = &load {
            self.host_mut()
                .console_mut()
                .push_line_str(&format!("读档失败（槽位 {slot}）：{e}"));
        }
        load
    }

    /// W28-L4 r15/r16：回标题（`gotoTitle`）独占面部分（对齐 Kotlin `ProcessRuntime.kt:6725-6757`）。
    ///
    /// 一次调用完成 session 拥有的全部回标题清场：
    /// 1. 清会话瞬态：输入队列 / 等待机 / 等待规格 / 故障锁存 / BeginFlow 恢复描述与宿主整数输入槽 /
    ///    待消费场景闸；
    /// 2. 清宿主控制台行缓冲，并按序调注入的 [`crate::session_ports::GotoTitleHostHooks`]
    ///    （clearDisplay → UnloadGraphicList → setRedraw → resetStyle，缺省全 no-op）；
    /// 3. 变量面 reset：优先宿主注入的 [`crate::session_ports::GameDataResetPort`]，
    ///    缺省用 [`ComposedStoreReset`] 委托 l2 r13 的 `VariableStore::reset_data`；
    /// 4. 状态回 [`SessionState::Title`]，并置 `title_reentry_pending` 供下一 tick 重入标题泵。
    ///
    /// BeginFlow 状态机的 exec 半边（`reset_to_boot_state` + `select(TITLE)` 重泵）在
    /// `rusera_vm_exec::BeginFlow::reset_and_select_title`；session 事件驱动模型不持久持有
    /// `BeginFlow`（r8 owned 描述符），故 session 侧等价复位 = 丢弃 `begin_resume` 并清空宿主
    /// 输入槽；r17 起置 `title_reentry_pending`，下一 tick 的 Title 臂经现有 `start_title`
    /// 泵重入（缺 `SYSTEM_TITLE` 落 OpeningMenu），不在 goto_title 当拍伪造同步重泵。
    pub fn goto_title(&mut self) -> Result<(), SessionError> {
        self.inputs.clear();
        self.wait_machine.cancel();
        self.set_wait(None);
        self.fault = None;
        // session 侧 BeginFlow 状态机复位：丢跨 tick 恢复描述 + 排空宿主整数输入槽，
        // 避免陈旧标题菜单输入喂给下一次 Title 泵。
        self.begin_resume = None;
        self.host_input_await = false;
        self.host_ports.take_begin_input();
        self.kernel.consume_scene_change_gate();
        // W28-L4r23：复位 exec 调用栈/Phase（WAIT_INPUT 挂起时 kernel.phase 仍为
        // Running、frames/awaiting 未清），否则下一 tick Title 臂 start_title 重入
        // call_function 撞 CallError::InCall（call.rs 入口 phase 闸）。对应 Kotlin
        // ProcessRuntime.kt:6751 beginFlow.resetToBootState() 的脚本调用栈复位半边；
        // 控制台/全局变量/统计保留（console 由下方 clear_lines、变量由 GameDataResetPort 复位）。
        self.kernel.reset_call_state();
        self.host_mut().console_mut().clear_lines();

        // 宿主清场钩子（顺序对齐 Kotlin：clearDisplay → 卸图 → 重绘 → 样式）。
        if let Some(hooks) = self.host_ports.goto_title_hooks_mut() {
            hooks.clear_display();
            hooks.unload_graphic_list();
            hooks.set_redraw_normal();
            hooks.reset_style();
        }

        // 变量面 reset：注入端口优先；缺省 ComposedStoreReset 委托 VariableStore::reset_data（l2 r13）。
        let reset_result = {
            let store = self.kernel.system_store_mut();
            match self.host_ports.game_data_reset_mut() {
                Some(reset) => reset.reset_game_data(store),
                None => ComposedStoreReset.reset_game_data(store),
            }
        };
        reset_result.map_err(|detail| {
            SessionError::Erb(ErbError::Internal {
                at: "Session::goto_title",
                detail,
            })
        })?;

        // r17：不在当拍同步重泵（避免与事件驱动状态机交叠）；置位后下一 tick 的 Title 臂
        // 经现有 `start_title` 泵重入（缺 SYSTEM_TITLE → OpeningMenu 开屏菜单）。
        self.title_reentry_pending = true;
        self.set_state(SessionState::Title);
        Ok(())
    }

    fn dispatch_event_first(&mut self, now_ms: u64) -> Result<TickReport, SessionError> {
        let name = "EVENTFIRST";
        if self.kernel.image().resolve_function(name).is_none() {
            // Process.cs:2207 / SystemStateGraph First_Begin：force=true，缺失 → CodeEE。
            let e = ErbError::Exec {
                kind: ExecErrorKind::UnknownFunction,
                message: ErbStr::from_str("未定义的函数 EVENTFIRST"),
                line: -1,
            };
            let se = SessionError::Erb(e);
            self.latch_fault(se.clone());
            return Err(se);
        }
        self.clock_ms = now_ms;
        self.set_state(SessionState::Running);
        let max = self.options.max_instructions;
        match self.kernel.call_function(name, max, now_ms) {
            Ok(outcome) => {
                let ext = self.extended_of_step(outcome);
                self.finish_extended(ext)
            }
            Err(e) => {
                let se = SessionError::Call(e);
                self.latch_fault(se.clone());
                Err(se)
            }
        }
    }

    // ------------------------------------------------------------------
    // 内部：结果归类
    // ------------------------------------------------------------------

    /// 初始 `call_function` 走折叠版 `step`：等待态会被折叠成 `BudgetExhausted`，
    /// 因此这里用 `kernel.awaiting()` 还原成 `ExtendedYield`。
    fn extended_of_step(&self, outcome: StepOutcome) -> ExtendedYield {
        match self.kernel.awaiting() {
            Some(Awaiting::Input) => ExtendedYield::AwaitingInput {
                executed: outcome.executed,
            },
            Some(Awaiting::Time { until_ms }) => ExtendedYield::AwaitingTime {
                executed: outcome.executed,
                until_ms,
            },
            None => ExtendedYield::Yield(outcome),
        }
    }

    fn finish_extended(&mut self, ext: ExtendedYield) -> Result<TickReport, SessionError> {
        // BEGIN / FORCE_BEGIN：脚本切换入口（`BEGIN FIRST`/`BEGIN SHOP` 等），执行流在此让回会话层。
        // 生产驱动收敛在 session/begin_dispatch.rs（复用 exec BeginType/SystemStateGraph 单一源）。
        if let Some(begin) = self.kernel.take_begin_request() {
            return self.handle_begin_request(begin, self.clock_ms);
        }
        // LOADDATA 成功（Process.cs:1860-1861）：脚本已清帧终止，改由读档三态泵继续。
        if self.kernel.take_load_data_request() {
            return self.handle_load_data_handoff(self.clock_ms);
        }
        match ext {
            ExtendedYield::AwaitingInput { executed } => {
                self.total_executed += executed;
                self.host_input_await = false;
                let spec = self.kernel.wait_spec().cloned().unwrap_or(WaitSpec::AnyKey);
                let int_branch = matches!(spec, WaitSpec::Number { .. });
                let wait_line = self.wait_gen as i64;
                self.host_mut()
                    .console_mut()
                    .advance_button_generation(int_branch, wait_line);
                if !self.wait_machine.is_waiting() {
                    self.wait_machine.enter(spec.to_wait_state(), self.clock_ms);
                    self.wait_entered_ms = self.clock_ms;
                }
                // W22-L4：输入请求携带宏开关与 SEQUENCEINPUT 预填（一次性取走）。
                // W23-L4：session 是 prefill 的唯一自动消费点（exec 内核/dispatch 不调
                // take_sequence_input；全 crate 自动取走仅本处，其余为测试与透传包装）。
                // 等待进入时按 macro 开关拆段入输入队列队首，tick_wait_input 经既有
                // Line→WaitMachine 路径逐段消费（C# EmueraConsole.cs:699-790,1452,1474；
                // Kotlin StatementExecutor.kt:1589-1625,4284-4298）。
                let macro_enabled = self.host().input_macro_enabled();
                let prefill = self.host_mut().take_sequence_input();
                if let Some(raw) = prefill.as_ref() {
                    let segments = split_sequence_segments(&raw.to_string(), macro_enabled);
                    self.inputs.push_front_lines(segments);
                }
                self.events.push(SessionEvent::InputWait {
                    spec: spec.clone(),
                    macro_enabled,
                    prefill,
                });
                self.set_wait(Some(WaitKind::Input));
                self.set_state(SessionState::WaitInput);
                Ok(TickReport {
                    state: self.state,
                    executed,
                    budget_exhausted: false,
                    waiting: self.wait,
                    returned: None,
                    aborted: false,
                })
            }
            ExtendedYield::AwaitingTime { executed, until_ms } => {
                self.total_executed += executed;
                self.host_input_await = false;
                self.set_wait(Some(WaitKind::Time { until_ms }));
                self.set_state(SessionState::WaitInput);
                Ok(TickReport {
                    state: self.state,
                    executed,
                    budget_exhausted: false,
                    waiting: self.wait,
                    returned: None,
                    aborted: false,
                })
            }
            ExtendedYield::Yield(outcome) => {
                self.total_executed += outcome.executed;
                let mut budget_exhausted = false;
                let mut returned = None;
                let mut aborted = false;
                match outcome.kind {
                    YieldKind::BudgetExhausted { .. } => {
                        budget_exhausted = true;
                        self.events.push(SessionEvent::BudgetExhausted {
                            executed: outcome.executed,
                        });
                        self.set_state(SessionState::Running);
                    }
                    YieldKind::Returned { has_value, int } => {
                        // W28-L4 r10：内核目标 Returned 后，若存在挂起的 BeginFlow 运行（目标曾在
                        // 链 A 挂起），显式重建并重入 BeginFlow 续跑 post-target handler。续跑落点统一
                        // 交 apply_begin_drive（铁律 11：等待/返回语义只落一处）：
                        // - 新内核挂起（链 A：下一目标又 WAIT_INPUT）→ finish_extended 进 WaitMachine；
                        // - 宿主 await_* 等待（链 B：SHOP/TRAIN 菜单）→ 进 WaitInput 并持久化恢复描述，
                        //   链 B 菜单等待在 Returned 后真正可达（r9 保守落 Finished 的遗留闭合）；
                        // - 泵跑完/Blocked 且无等待 → 清描述，继续下方 Finished 发射，不伪造菜单等待。
                        if self.begin_resume.is_some() {
                            match self.resume_begin_flow(self.clock_ms) {
                                Some(drive) => {
                                    let new_kernel_wait = drive.last_outcome.is_some()
                                        && self.kernel.awaiting().is_some();
                                    let host_wait = matches!(
                                        drive.terminal.outcome,
                                        BeginStepOutcome::AwaitInput
                                    );
                                    if new_kernel_wait || host_wait {
                                        return self.apply_begin_drive(drive);
                                    }
                                    self.begin_resume = None;
                                }
                                None => {
                                    self.begin_resume = None;
                                }
                            }
                        }
                        let value = if has_value { Some(int) } else { None };
                        returned = value;
                        self.finished_value = value;
                        self.set_wait(None);
                        self.host_input_await = false;
                        self.events.push(SessionEvent::Finished { value });
                        self.wait_machine.cancel();
                        self.set_state(SessionState::Finished);
                    }
                    YieldKind::Aborted => {
                        aborted = true;
                        self.set_wait(None);
                        self.host_input_await = false;
                        self.wait_machine.cancel();
                        self.events.push(SessionEvent::Aborted);
                        self.set_state(SessionState::Finished);
                    }
                }
                Ok(TickReport {
                    state: self.state,
                    executed: outcome.executed,
                    budget_exhausted,
                    waiting: None,
                    returned,
                    aborted,
                })
            }
        }
    }

    fn latch_fault(&mut self, error: SessionError) {
        self.events.push(SessionEvent::Fault {
            message: error.to_string(),
        });
        self.fault = Some(error);
        self.set_wait(None);
        self.wait_machine.cancel();
        self.set_state(SessionState::Fault);
    }

    fn set_state(&mut self, to: SessionState) {
        if self.state != to {
            let from = self.state;
            self.events.push(SessionEvent::StateChanged { from, to });
            self.state = to;
        }
    }

    fn idle_report(&self) -> TickReport {
        TickReport {
            state: self.state,
            executed: 0,
            budget_exhausted: false,
            waiting: self.wait,
            returned: None,
            aborted: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vm_event_passes_through_without_line_folding() {
        // Click/鼠标事件必须原样进 WaitMachine，不能被折叠成 ImeCommit+Return。
        let click = InputEvent::Vm(VmInputEvent::MouseInput {
            state: ElementState::Pressed,
            button: rusera_vm_input::event::MouseButton::Left,
        });
        let out = legacy_to_vm_events(&click);
        assert_eq!(out.len(), 1);
        assert!(matches!(out[0], VmInputEvent::MouseInput { .. }));

        let key = InputEvent::Vm(VmInputEvent::Key(KeyEvent {
            key: VirtualKey::RETURN,
            modifiers: Modifiers::NONE,
            state: ElementState::Pressed,
            text: Vec::new(),
            repeat: false,
        }));
        let out = legacy_to_vm_events(&key);
        assert_eq!(out.len(), 1);
        assert!(matches!(out[0], VmInputEvent::Key(_)));

        // 旧 Line 路径仍折叠为 ImeCommit + Return。
        let out = legacy_to_vm_events(&InputEvent::Line("7".into()));
        assert_eq!(out.len(), 2);
        assert!(matches!(out[0], VmInputEvent::ImeCommit { .. }));
        assert!(matches!(out[1], VmInputEvent::Key(_)));

        // Cancel 不产生事件。
        assert!(legacy_to_vm_events(&InputEvent::Cancel).is_empty());
    }
}
