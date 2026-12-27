//! `proc/BeginFlow.kt` 的 BEGIN 系统状态机（W25-L1，切片 1）。
//!
//! 本切片落地**核心骨架 + 标题→开屏→新局真实调用链**：
//! - [`StepOutcome`]/[`BlockerKind`]/[`FlowBlocker`]/[`StateStep`]（`BeginFlow.kt:536-605`）；
//! - [`BeginCallPort`]：脚本调用/变量端口（`BeginFlow.kt:27-133`）；
//! - [`BeginHost`]：宿主能力兼容聚合 trait（`BeginFlow.kt:136-533`）；按职责拆为 [`BeginHostConsole`]/
//!   [`BeginHostLifecycle`]/[`BeginHostInput`]/[`BeginHostSave`]/[`BeginHostTrain`]/[`BeginHostShop`]
//!   六个小 trait，全部方法为必需实现，能力缺口由各适配器显式声明；
//! - [`BeginFlow`]：`select`/`do_train`/`enter_state`/`reset_to_boot_state`/`step` 分派/
//!   终局粘滞/挂起 BEGIN 消费（`:614-1026`），以及 `step_title`/`step_openning`/`step_first`
//!   （`:1032-1216`）。其余训练/ABLUP/商店/读档步在后续切片补入分派。
//!
//! 调用链：初始态由 `SystemStateGraph::entry_state_of` 解析（`select`），此后由 `step()` 分派到的
//! handler 写回 `state`；`SystemStateGraph` 的迁移表是伴生声明（权威边界见该模块头），非运行期 oracle。
//! 宿主端口六个子 trait 定义于本文件；Console 适配器实现面在 `console_begin_host.rs`，
//! session 适配器在 `rusera-vm-session/src/session/begin_flow.rs`。`BeginHost` 仅为兼容聚合
//! （supertrait + blanket），不含自己的方法。
//! 文件内按职责分区：核心状态机在本文件；训练/ABLUP/回合区在 `begin_flow/train_ablup.rs`；
//! 商店/自动存档/读档区在 `begin_flow/shop_load.rs`（子模块 impl，共用本模块私有字段）。
//!
//! 泛型 `C: BeginCallPort, H: BeginHost`：生产装配传 `&mut dyn BeginCallPort` /
//! `&mut dyn BeginHost`（trait object），定向测试传具体 mock 并经 [`BeginFlow::calls`]/
//! [`BeginFlow::host`] 读回状态。
// 锚：proc/BeginFlow.kt:614

use std::collections::HashMap;

use crate::console_begin_host::ShopHostModelPort;
use crate::{BeginType, SystemStateCode, SystemStateGraph};

mod shop_load;
mod train_ablup;

/// 一步 handler 的结果（`BeginFlow.kt:536-562`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepOutcome {
    /// 调用了脚本函数且目标存在。
    Called,
    /// 调用了脚本函数但目标不存在且 force=false。
    NotCalled,
    /// 只做状态迁移，没有调用脚本。
    Continue,
    /// 已消费脚本层 BEGIN，切到新入口状态（新状态 handler 未执行）。
    Reentered,
    /// 等待宿主输入；下一步由宿主喂入结果。
    AwaitInput,
    /// 宿主能力缺失或 BOOT-2 未接管；见 [`StateStep::blocker`]。
    Blocked,
    /// 原版在该状态必然失败（终局）：宿主读到即收口，不得挂起再泵。
    Failed,
}

/// 阻塞点类别（`BeginFlow.kt:564-576`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockerKind {
    /// 宿主面缺失（输入/文件/存档/训练名表）。
    HostMissing,
    /// 宿主有输入面但本步需要等输入。
    HostInput,
    /// BOOT-2 未接管的状态。
    NotImplemented,
    /// 原版失败语义。
    OfficialFailure,
}

/// 阻塞点五元组 + 证据（`BeginFlow.kt:584-595`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlowBlocker {
    pub kind: BlockerKind,
    pub function: Option<String>,
    pub file: Option<String>,
    pub line: i32,
    pub pc: i32,
    pub message: String,
    pub evidence: String,
}

impl FlowBlocker {
    pub fn tuple(&self) -> String {
        format!(
            "function={} file={} line={} pc={} error={}",
            self.function.as_deref().unwrap_or("?"),
            self.file.as_deref().unwrap_or("?"),
            self.line,
            self.pc,
            self.message
        )
    }
}

/// 一次状态 handler 执行的读数（`BeginFlow.kt:597-605`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateStep {
    pub from: SystemStateCode,
    pub handler: String,
    pub to: SystemStateCode,
    pub outcome: StepOutcome,
    pub called_function: Option<String>,
    pub blocker: Option<FlowBlocker>,
    pub evidence: String,
}

/// 脚本调用/变量端口（`BeginFlow.kt:27-133`；生产侧由 KernelBeginCalls 等实现）。
///
/// 所有方法均为必需实现：无内核测试桩也必须显式声明自己的影子读写、命令队列耗尽、
/// DOTRAIN 转运、BEGIN 挂起与 await 语义，不能依赖“成功样”默认值假通过。
pub trait BeginCallPort {
    /// 调脚本函数（`callFunction(name, force, isEvent)`）；目标存在且执行返回 true。
    fn call_function(&mut self, name: &str, force: bool, is_event: bool) -> bool;
    fn result(&self) -> i64;
    fn set_result(&mut self, value: i64);
    fn system_result(&self) -> i64;
    fn set_system_result(&mut self, value: i64);
    fn next_com(&self) -> i64;
    fn set_next_com(&mut self, value: i64);
    /// 把宿主菜单选择号持久化到内核 `RESULT:0`（USERSHOP/USERCOM 分派靠它读回）。
    /// 端口影子 `result`/`system_result` 只在 BeginFlow 层持有，ERB 脚本读的是内核 RESULT；
    /// 生产适配器写双落点（系统 RESULT + 全局槽镜像），无内核测试桩显式记录自己的写回。
    fn write_kernel_menu_result(&mut self, value: i64);
    fn select_com(&self) -> i64;
    fn set_select_com(&mut self, value: i64);
    fn is_ctrain(&self) -> bool;
    fn clear_commands(&mut self) -> bool;
    fn begin_train_reset(&mut self);
    fn after_show_user_com_reset(&mut self);
    fn after_input_com_reset(&mut self);
    fn after_source_check_reset(&mut self);
    fn train_name(&self, code: i32) -> Option<String>;
    fn train_name_count(&self) -> i32;
    /// 读 `SAVEDATA_TEXT` 端口影子；缺省自动存档由 beginAutoSave 先写入再由落盘读回。
    fn savedata_text(&self) -> String;
    fn set_savedata_text(&mut self, value: String);
    /// 训练按钮命令队列是否已耗尽；非空队列必须返回 false，只有空队列才进入 CALLTRAINEND 收尾。
    fn commands_consumed(&self) -> bool;
    fn pending_begin(&self) -> Option<BeginType>;
    fn take_pending_begin(&mut self) -> Option<BeginType>;
    fn clear_pending_begin(&mut self);
    /// 取出本次脚本调用期间内核记录的 `DOTRAIN <n>` 参数（Kotlin 在 exec 内直接调
    /// `beginFlow.doTrain(n)`；Rust exec/BeginFlow 分离，由端口在调用边界转运）。
    fn take_pending_do_train(&mut self) -> Option<i64>;
    /// 是否存在可解析的挂起 BEGIN（`ProcessState.isBegun`）。
    fn is_begun(&self) -> bool;

    /// 内核脚本调用是否仍挂起（WAIT_INPUT/WAIT_TIME 未 Return）。
    /// 泵循环据此在脚本挂起当拍停步，避免在 kernel InCall 时硬推后续状态 handler；
    /// 无内核测试桩应显式返回 false。
    fn is_awaiting(&self) -> bool;
}

/// BEGIN 宿主控制台/文本显示端口：标题与系统行输出、临时行/删除、生成号与等待页身份、
/// 临时加载图像名卸载（`ConsoleBeginHost.kt:214-231,305-306,343-349` 等）。
///
/// 全部方法为必需实现；无显示/无头适配器逐项显式声明空行为或缓冲行为。
pub trait BeginHostConsole {
    fn print_default_title(&mut self);
    fn reset_style(&mut self);
    fn last_line_is_temporary(&self) -> bool;
    fn last_line_is_empty(&self) -> bool;
    fn delete_line(&mut self, count: usize);
    fn print_temporary_line(&mut self, text: &str);
    fn mark_generation_updated(&mut self);
    fn write_line(&mut self, text: &str);
    fn print_error(&mut self, text: &str);
    fn print_single_line(&mut self, text: &str);
    fn note_wait_page_producer(&mut self, function_key: &str);
    fn wait_page_producer_key(&self) -> Option<&str>;
    fn unload_temp_loaded_const_image_names(&mut self);
    fn unload_temp_loaded_graphics_image_names(&mut self);
}

/// BEGIN 宿主生命周期通知端口：新游戏选中/已开始、读档完成、场景切换的一次性通知。
///
/// 通知只记录/转发状态，不参与 BeginFlow 返回值；Console 失败由各适配器隔离。
pub trait BeginHostLifecycle {
    fn on_new_game_selected(&mut self);
    fn on_new_game_started(&mut self);
    fn on_save_loaded(&mut self);
    fn on_scene_changed(&mut self);
}

/// BEGIN 宿主输入等待端口：标题菜单/指令/ABLUP 等待与任意键确认。
///
/// 无法内联阻塞的宿主 `await_*` 返回 `None`、`read_any_key` 返回 `true`，由状态机落
/// `AwaitInput` 交会话层等待；实现不得编造提交值。
pub trait BeginHostInput {
    /// 标题菜单输入；`None` = 宿主当前无已提交输入（落 AwaitInput/Blocked，不编造值）。
    fn await_opening_input(&mut self) -> Option<i64>;
    /// 等一次任意键。内联消费输入的宿主返回 `false`；无法阻塞、需要状态机挂起的宿主返回
    /// `true`（调用点返回 AwaitInput，由会话层按 AnyKey 等待并在提交后续跑）。
    fn read_any_key(&mut self) -> bool;
    fn await_user_com_input(&mut self) -> Option<i64>;
    fn await_ablup_input(&mut self) -> Option<i64>;
}

/// BEGIN 宿主存档/读档端口：自动存档门控与落盘、开屏读档接管与槽位交回、存档槽展示。
pub trait BeginHostSave {
    /// 开屏菜单 Choice(1) 且 `TITLE_LOADGAME` 缺失时的宿主接管钩子
    /// （`Process.cs:2187-2190`、`BeginFlow.kt:1111-1112`）。返回 `true` 表示宿主接管读档
    /// 入口，exec 迁 `LoadGameOpenning_Begin`（随后在 `step()` 落 blocked，等待宿主读档界面）；
    /// `false` 保持 Blocked，不伪造读档。
    ///
    /// exec 纯状态机不持 `SavePort`/`KernelExec`：泵内 host 回调无法访问被 `KernelBeginCalls`
    /// 独占的 `&mut KernelExec`，故真正的 `LoadFrom` apply（`Process.cs:2950-2956`）由会话层在
    /// 泵结束、释放 kernel 借用后完成；宿主可在接管时记录槽位，泵外经
    /// [`BeginHostSave::take_begin_load_slot`] 取出。
    fn begin_load_game_opening(&mut self) -> bool;
    /// 泵外取出本次开屏读档请求的槽位（`None` = 无请求）。
    ///
    /// 仅在 `begin_load_game_opening` 返回 `true` 后由驱动方在泵结束时调用；不产生请求的宿主
    /// 显式返回 `None`。exec 状态机自身不做读档 apply。
    fn take_begin_load_slot(&mut self) -> Option<i32>;
    fn print_save_data_slots(&mut self, is_save: bool);
    /// 是否启用经典 AUTO_SAVE 流程（`beginAutoSave` 前的宿主能力门控）。
    fn auto_save(&self) -> bool;
    /// AUTO_SAVE 实档通道；`None` = 宿主无该能力（不伪造成功）。
    fn save_to(&mut self, slot: i32, text: &str) -> Option<bool>;
}

/// BEGIN 宿主训练/命令收尾端口：命令后等待总闸、comAble 按钮表重置/登记/缺省与下标口径。
pub trait BeginHostTrain {
    fn should_wait_after_command(&self, com_code: i32, result: i64) -> bool;
    fn auto_save_at_com_end(&self) -> bool;
    fn reset_com_able(&mut self);
    fn on_com_able(&mut self, code: i32, index: i32);
    fn com_able_default(&self) -> i32;
    /// 按钮值是否为 comAble 下标；ConsoleBeginHost=false（训练码口径），
    /// 生产 SessionBeginHost=true（共享输入槽提交渲染下标）；各实现显式声明。
    fn system_result_is_com_able_index(&self) -> bool;
}

/// BEGIN 宿主商店端口：商店输入等待与商品购买模型句柄。
pub trait BeginHostShop {
    fn await_shop_input(&mut self) -> Option<i64>;
    fn shop_host_model(&self) -> Option<&dyn ShopHostModelPort>;
}

/// BEGIN 状态机宿主能力兼容聚合（`BeginFlow.kt:136-533`）。
///
/// 历史上是 35 方法宽 trait；L34-P4-1 按职责拆为六个小 trait：
/// [`BeginHostConsole`]、[`BeginHostLifecycle`]、[`BeginHostInput`]、[`BeginHostSave`]、
/// [`BeginHostTrain`]、[`BeginHostShop`]。本 trait 自身不声明方法，只保留既有约束
/// `H: BeginHost`、`&mut dyn BeginHost` 与超 trait 关系；任何实现六个子 trait 的类型经
/// blanket 自动满足 `BeginHost`。全部方法仍为必需实现；无输入面、无存档通道、无 comAble 表、
/// 无临时行缓存等能力缺口由各适配器（Console/Session/Mock）在所属子 trait 显式声明，漏实现
/// 会在编译期暴露。
pub trait BeginHost:
    BeginHostConsole
    + BeginHostLifecycle
    + BeginHostInput
    + BeginHostSave
    + BeginHostTrain
    + BeginHostShop
{
}

impl<T> BeginHost for T where
    T: ?Sized
        + BeginHostConsole
        + BeginHostLifecycle
        + BeginHostInput
        + BeginHostSave
        + BeginHostTrain
        + BeginHostShop
{
}
/// 无效值提示文案（`BeginFlow.kt:2325`，zhs 资源原文）。
pub const INVALID_VALUE_TEXT: &str = "无效的值";
/// 自动存档固定槽（`BeginFlow.kt:2359`，`Process.cs:136`）。
pub const AUTO_SAVE_SLOT: i32 = 99;
/// 自动存档失败双行报错之一（`BeginFlow.kt:2369`，双「的」为官方 zhs 原文，ADR-005 照抄）。
pub const AUTO_SAVE_ERROR_TEXT1: &str = "自动存档期间发生预期以外的的错误";
/// 自动存档失败双行报错之二（`BeginFlow.kt:2376`）。
pub const AUTO_SAVE_ERROR_TEXT2: &str = "自动存档将被跳过";
/// ABLUP 无效值硬编码日文（`BeginFlow.kt:2519`，全仓唯一点位，照抄不本地化，ADR-005）。
pub const ABLUP_INVALID_VALUE_RAW: &str = "無効な値です";
/// `Lang.Error.NotEnoughMoney.Text`（Process.cs:2625），zhs「MONEY不足」。
// 锚：proc/BeginFlow.kt:2332
pub const NOT_ENOUGH_MONEY_TEXT: &str = "MONEY不足";
/// `Lang.Error.OutOfStock.Text`（Process.cs:2630），zhs「售罄」。
// 锚：proc/BeginFlow.kt:2339
pub const OUT_OF_STOCK_TEXT: &str = "售罄";
/// `Lang.SystemLine.SaveQuestion.Text`（Process.cs:2687），zhs「保存至几号存档？」。
// 锚：proc/BeginFlow.kt:2346
pub const SAVE_QUESTION_TEXT: &str = "保存至几号存档？";
/// `Lang.SystemLine.LoadQuestion.Text`（Process.cs:2694），zhs「读取几号存档？」。
// 锚：proc/BeginFlow.kt:2353
pub const LOAD_QUESTION_TEXT: &str = "读取几号存档？";
/// 「本页来源函数」身份位的 pc 固定值（`BeginFlow.kt:2302`）：BEGIN 等待点无帧，
/// 身份位取函数级粒度，pc 恒 0。
// 锚：proc/BeginFlow.kt:2302
pub const PAGE_IDENTITY_PC: i64 = 0;

/// BeginFlow 状态机自身的跨 tick 记忆（内核挂起后重建实例时恢复，避免等待策略/按钮表等
/// 瞬态字段被重置为默认值）。不含 state（由 `BeginFlowResume.state` 单独保存）。
#[derive(Clone, Debug, Default)]
pub struct BeginFlowMemory {
    pub called_when_normal: bool,
    pub selected_type: Option<BeginType>,
    pub last_called_comable: i32,
    pub last_add_com: i32,
    pub com_able: HashMap<i32, i32>,
    pub user_com_delivered: bool,
    pub do_train_select_com: i64,
    pub need_wait_to_event_com_end: bool,
    pub pending_com_end_wait: bool,
    pub end_normal_terminal: bool,
    pub save_target: i32,
    pub need_check: bool,
}

/// BEGIN 系统状态机（`BeginFlow.kt:614`）。
#[allow(dead_code)] // 训练/ABLUP/商店切片将消费其余字段
pub struct BeginFlow<C, H> {
    calls: C,
    host: H,

    pub state: SystemStateCode,
    called_when_normal: bool,
    selected_type: Option<BeginType>,

    last_called_comable: i32,
    last_add_com: i32,
    /// 按钮号 → 训练码稀疏表（`BeginFlow.kt:639`）；未登记 = 原版 -1。
    com_able: HashMap<i32, i32>,
    /// 一次回车只交付一个 systemResult 的闩锁（`BeginFlow.kt:653`）。
    user_com_delivered: bool,
    do_train_select_com: i64,
    need_wait_to_event_com_end: bool,
    pending_com_end_wait: bool,
    /// Normal 终局粘滞位（`BeginFlow.kt:696`）。
    end_normal_terminal: bool,
    pub save_target: i32,
    need_check: bool,
    /// `beginAutoSave` 写 `SAVEDATA_TEXT` 的缺省文案提供者（`BeginFlow.kt:617`）。
    auto_save_text: Box<dyn Fn() -> String>,
    /// 最近一步是否因宿主 `read_any_key` 无法内联阻塞而挂起（等待规格应报 AnyKey）。
    host_any_key_wait: bool,
}

impl<C: BeginCallPort, H: BeginHost> BeginFlow<C, H> {
    pub fn new(calls: C, host: H) -> Self {
        Self {
            calls,
            host,
            state: SystemStateCode::Normal,
            called_when_normal: true,
            selected_type: None,
            last_called_comable: -1,
            last_add_com: -1,
            com_able: HashMap::new(),
            user_com_delivered: false,
            do_train_select_com: -1,
            need_wait_to_event_com_end: false,
            pending_com_end_wait: false,
            end_normal_terminal: false,
            save_target: -1,
            need_check: true,
            auto_save_text: Box::new(default_auto_save_savedata_text),
            host_any_key_wait: false,
        }
    }

    /// 注入自动存档档名文案提供者（测试固定串 / 生产由 GameSession 喂本地时钟）。
    pub fn with_auto_save_text(mut self, f: Box<dyn Fn() -> String>) -> Self {
        self.auto_save_text = f;
        self
    }

    pub fn calls(&self) -> &C {
        &self.calls
    }
    pub fn host(&self) -> &H {
        &self.host
    }
    pub fn calls_mut(&mut self) -> &mut C {
        &mut self.calls
    }
    pub fn host_mut(&mut self) -> &mut H {
        &mut self.host
    }

    pub fn state(&self) -> SystemStateCode {
        self.state
    }
    /// 最近一步是否因宿主 `read_any_key` 挂起等待任意键（泵停止时据此把等待规格定为 AnyKey）。
    pub fn host_any_key_wait(&self) -> bool {
        self.host_any_key_wait
    }
    /// 取状态机自身记忆（跨 tick 重建时经 [`Self::restore_memory`] 原样恢复）。
    pub fn memory_snapshot(&self) -> BeginFlowMemory {
        BeginFlowMemory {
            called_when_normal: self.called_when_normal,
            selected_type: self.selected_type,
            last_called_comable: self.last_called_comable,
            last_add_com: self.last_add_com,
            com_able: self.com_able.clone(),
            user_com_delivered: self.user_com_delivered,
            do_train_select_com: self.do_train_select_com,
            need_wait_to_event_com_end: self.need_wait_to_event_com_end,
            pending_com_end_wait: self.pending_com_end_wait,
            end_normal_terminal: self.end_normal_terminal,
            save_target: self.save_target,
            need_check: self.need_check,
        }
    }
    /// 恢复状态机自身记忆（不触碰 state / host / calls）。
    pub fn restore_memory(&mut self, mem: BeginFlowMemory) {
        self.called_when_normal = mem.called_when_normal;
        self.selected_type = mem.selected_type;
        self.last_called_comable = mem.last_called_comable;
        self.last_add_com = mem.last_add_com;
        self.com_able = mem.com_able;
        self.user_com_delivered = mem.user_com_delivered;
        self.do_train_select_com = mem.do_train_select_com;
        self.need_wait_to_event_com_end = mem.need_wait_to_event_com_end;
        self.pending_com_end_wait = mem.pending_com_end_wait;
        self.end_normal_terminal = mem.end_normal_terminal;
        self.save_target = mem.save_target;
        self.need_check = mem.need_check;
    }
    pub fn called_when_normal(&self) -> bool {
        self.called_when_normal
    }
    pub fn selected_type(&self) -> Option<BeginType> {
        self.selected_type
    }

    /// `ProcessState.Begin(BeginType)`（`BeginFlow.kt:741-751`）。
    pub fn select(&mut self, type_: BeginType, via_begin_type: bool) {
        // :276 先把状态改成 Title_Begin，:228 的判定因此看不到真实来源状态。
        let was_normal = !via_begin_type && self.state == SystemStateCode::Normal;
        self.selected_type = Some(type_);
        self.calls.clear_pending_begin();
        self.user_com_delivered = false;
        if type_ == BeginType::Shop {
            self.called_when_normal = was_normal;
        }
        self.state = SystemStateGraph::entry_state_of(type_);
    }

    /// `DOTRAIN <n>`（`BeginFlow.kt:769-783`）；非法位置/越界返回 CodeEE 文案。
    pub fn do_train(&mut self, no: i64) -> Result<(), String> {
        let st = self.state;
        let allowed = matches!(
            st,
            SystemStateCode::TrainCallEventTrain
                | SystemStateCode::TrainCallShowStatus
                | SystemStateCode::TrainCallShowUserCom
                | SystemStateCode::TrainCallEventComEnd
        );
        if !allowed {
            return Err("DOTRAIN命令不能在此位置执行".to_string());
        }
        self.calls.clear_commands();
        if no < 0 {
            return Err("对DOTRAIN命令传入了小于0的值".to_string());
        }
        if no >= self.calls.train_name_count() as i64 {
            return Err("对DOTRAIN命令传入了大于TRAINNAME数组元素数的值".to_string());
        }
        self.do_train_select_com = no;
        self.state = SystemStateCode::TrainDoTrain;
        Ok(())
    }

    /// 直接置状态且不跑 handler，返回置之前的状态（`BeginFlow.kt:794-798`）。
    pub fn enter_state(&mut self, code: SystemStateCode) -> SystemStateCode {
        let from = self.state;
        self.state = code;
        from
    }

    /// 回标题状态机复位（`BeginFlow.kt:832-840`）。
    pub fn reset_to_boot_state(&mut self) {
        self.end_normal_terminal = false;
        self.user_com_delivered = false;
        self.save_target = -1;
        self.state = SystemStateCode::Normal;
    }

    /// W28-L4 r16：gotoTitle 回标题的状态机半边（Kotlin `ProcessRuntime.kt:6751-6752`：
    /// `beginFlow.resetToBootState()` 后立即 `select(BeginType.TITLE)` 重泵）。
    ///
    /// 先 [`Self::reset_to_boot_state`] 清终局粘滞/输入闩锁/saveTarget 回 `Normal`，
    /// 再 [`Self::select`] 选 `TITLE` 进 `Title_Begin` 入口态；随后 `step()` 即跑标题 handler。
    /// session 事件驱动模型不持久持有 `BeginFlow`（r8 owned 描述符），session 侧等价复位是
    /// 丢弃 `begin_resume`；本方法供 exec 内同步宿主与定向测试锁定重泵契约。
    pub fn reset_and_select_title(&mut self) {
        self.reset_to_boot_state();
        self.select(BeginType::Title, false);
    }

    /// 执行一个系统状态 handler（`BeginFlow.kt:848-932`）。
    pub fn step(&mut self) -> StateStep {
        self.host_any_key_wait = false;
        if self.end_normal_terminal {
            return self.terminal_end_normal_step();
        }
        // Shop_CallEventShop 期间无参 Begin() 立即 return（官方行为，照抄）。
        if self.state != SystemStateCode::ShopCallEventShop {
            if let Some(step) = self.begin_at_script_return(
                self.state,
                "(script BEGIN)",
                None,
                "ProcessState.cs:352-362 / ProcessState.cs:219-278",
            ) {
                return step;
            }
        }
        match self.state {
            SystemStateCode::TitleBegin => self.step_title(),
            SystemStateCode::Openning => self.step_openning(),
            SystemStateCode::FirstBegin => self.step_first(),
            SystemStateCode::OpenningTitleLoadgame => {
                self.state = SystemStateCode::TitleBegin;
                self.done(
                    SystemStateCode::OpenningTitleLoadgame,
                    "endTitleLoadgame",
                    StepOutcome::Continue,
                    None,
                    "Process.cs:2211-2214",
                )
            }
            SystemStateCode::TrainBegin => self.step_train_begin(),
            SystemStateCode::TrainCallEventTrain => self.step_train_call_event_train(),
            SystemStateCode::TrainCallShowStatus => self.step_train_show_status(),
            SystemStateCode::TrainCallComAbleXX => self.step_train_com_able(),
            SystemStateCode::TrainCallShowUserCom => self.step_train_show_user_com(),
            SystemStateCode::TrainWaitInput => self.step_train_wait_input(),
            SystemStateCode::TrainCallEventCom => self.step_end_event_com(),
            SystemStateCode::TrainCallComXX => self.step_train_call_com_xx(),
            SystemStateCode::TrainCallSourceCheck => self.step_train_call_source_check(),
            SystemStateCode::TrainCallEventComEnd => self.step_call_event_com_end(),
            SystemStateCode::TrainDoTrain => self.step_train_do_train(),
            SystemStateCode::AfterTrainBegin => self.step_after_train(),
            SystemStateCode::TurnendBegin => self.step_turnend(),
            SystemStateCode::AblupBegin => self.step_ablup_begin(),
            SystemStateCode::AblupCallShowJuel => self.step_ablup_show_juel(),
            SystemStateCode::AblupCallShowAblupSelect => self.step_ablup_show_select(),
            SystemStateCode::AblupWaitInput => self.step_ablup_wait(),
            SystemStateCode::AblupCallAblupXX => self.step_ablup_call(),
            SystemStateCode::Normal => {
                self.end_normal_terminal = true;
                self.terminal_end_normal_step()
            }
            // ---- 商店链（BeginFlow.kt:1814-2105）----
            SystemStateCode::ShopBegin => self.step_shop_begin(),
            SystemStateCode::ShopCallEventShop => self.step_shop_event_shop(),
            SystemStateCode::ShopCallShowShop => self.step_shop_show(),
            SystemStateCode::ShopWaitInput => self.step_shop_wait(),
            SystemStateCode::ShopCallEventBuy => self.step_shop_event_buy(),
            // ---- 自动存档（BeginFlow.kt:1876-1946 / 2111-2126）----
            SystemStateCode::AutoSaveCallSaveInfo => self.end_auto_save_call_save_info_step(
                SystemStateCode::AutoSaveCallSaveInfo,
                "endAutoSaveCallSaveInfo",
                "Process.cs:2581-2601",
            ),
            SystemStateCode::AutoSaveCallUniqueAutosave => self.end_auto_save(
                SystemStateCode::AutoSaveCallUniqueAutosave,
                "endAutoSave",
                "Process.cs:2592-2601",
            ),
            SystemStateCode::AutoSaveSkipped => self.end_auto_save_call_save_info_step(
                SystemStateCode::AutoSaveSkipped,
                "endAutoSaveCallSaveInfo",
                "Process.cs:2581-2601",
            ),
            // ---- 读档三态（BeginFlow.kt:2140-2184）----
            SystemStateCode::LoadDataDataLoaded => self.step_data_loaded(),
            SystemStateCode::LoadDataCallSystemLoad => self.step_system_load(),
            SystemStateCode::LoadDataCallEventLoad => self.step_event_load(),
            // ---- 存档/读档界面入口（BeginFlow.kt:2234-2263）----
            SystemStateCode::SaveGameBegin => self.step_save_or_load_game_begin(true),
            SystemStateCode::LoadGameBegin => self.step_save_or_load_game_begin(false),
            // 存档槽/读档槽 UI 四段 handler、开屏读档等待与 SystemReloader 需宿主
            // dataIsAvailable/page/saveTarget，Kotlin 原版同样落 else BLOCKED
            // （BeginFlow.kt:2221-2225）；这里显式列臂，不做 catch-all 占位。
            SystemStateCode::SaveGameWaitInput
            | SystemStateCode::SaveGameWaitInputOverwrite
            | SystemStateCode::SaveGameCallSaveInfo
            | SystemStateCode::LoadGameWaitInput
            | SystemStateCode::LoadGameOpenningBegin
            | SystemStateCode::LoadGameOpenningWaitInput
            | SystemStateCode::SystemReloaderb => self.blocked_not_implemented(self.state),
        }
    }

    /// Normal 终局失败步（`BeginFlow.kt:970-982`）；幂等。
    fn terminal_end_normal_step(&self) -> StateStep {
        StateStep {
            from: SystemStateCode::Normal,
            handler: "endNormal".to_string(),
            to: SystemStateCode::Normal,
            outcome: StepOutcome::Failed,
            called_function: None,
            blocker: Some(FlowBlocker {
                kind: BlockerKind::OfficialFailure,
                function: None,
                file: None,
                line: -1,
                pc: -1,
                message: "予期しないスクリプトの終了（脚本函数栈已空且没有挂起的 BEGIN）".to_string(),
                evidence: "Process.cs:2959-2962".to_string(),
            }),
            evidence: "Process.cs:2039 / Process.cs:2959-2962".to_string(),
        }
    }

    /// 脚本栈清空当刻消费挂起 BEGIN（`BeginFlow.kt:1009-1026`）。
    fn begin_at_script_return(
        &mut self,
        from: SystemStateCode,
        handler: &str,
        called: Option<&str>,
        evidence: &str,
    ) -> Option<StateStep> {
        let pending = self.calls.take_pending_begin()?;
        self.select(pending, false);
        Some(StateStep {
            from,
            handler: handler.to_string(),
            to: self.state,
            outcome: StepOutcome::Reentered,
            called_function: called.map(str::to_string),
            blocker: None,
            evidence: evidence.to_string(),
        })
    }

    /// 构造一个 `to = 当前 state` 的完成步（`BeginFlow.kt:2284-2290`）。
    fn done(
        &self,
        from: SystemStateCode,
        handler: &str,
        outcome: StepOutcome,
        called: Option<&str>,
        evidence: &str,
    ) -> StateStep {
        StateStep {
            from,
            handler: handler.to_string(),
            to: self.state,
            outcome,
            called_function: called.map(str::to_string),
            blocker: None,
            evidence: evidence.to_string(),
        }
    }

    /// 调脚本并在成功时登记本页来源函数（`BeginFlow.kt:2276-2282`）。
    fn call_script(&mut self, name: &str, force: bool, is_event: bool) -> bool {
        let called = self.calls.call_function(name, force, is_event);
        if called {
            self.host.note_wait_page_producer(name);
        }
        // 脚本执行期间出现的 DOTRAIN（Kotlin execContext.doTrainHook 在进程内即时改状态机）：
        // 在调用边界一次性消费，按当前 BeginFlow 状态门与 TRAINNAME 尺寸校验后迁 TrainDoTrain。
        if let Some(no) = self.calls.take_pending_do_train() {
            if let Err(msg) = self.do_train(no) {
                self.host.print_error(&msg);
            }
        }
        called
    }

    /// 未接管状态的 BLOCKED 步（`BeginFlow.kt:918-930`）。
    fn blocked_not_implemented(&self, state: SystemStateCode) -> StateStep {
        StateStep {
            from: state,
            handler: "(未接管)".to_string(),
            to: state,
            outcome: StepOutcome::Blocked,
            called_function: None,
            blocker: Some(FlowBlocker {
                kind: BlockerKind::NotImplemented,
                function: None,
                file: None,
                line: -1,
                pc: -1,
                message: format!("系统状态 {state:?} 不在 BOOT-2 的接管范围（BEGIN TITLE→SHOP 链）"),
                evidence: "SystemStateCode.cs:3-50 / Process.cs:1998-2039".to_string(),
            }),
            evidence: "Process.cs:1998-2039".to_string(),
        }
    }

    // ---- 标题链 ---------------------------------------------------------

    /// `beginTitle`（`BeginFlow.kt:1032-1097`）。
    fn step_title(&mut self) -> StateStep {
        let from = SystemStateCode::TitleBegin;
        if self.calls.is_ctrain() && self.calls.clear_commands() {
            return self.done(from, "beginTitle", StepOutcome::Continue, None, "Process.cs:2107-2110");
        }
        self.host.reset_style();
        // 状态赋值提前到同步调用之前（`:1049`），保证脚本内 BEGIN SHOP 看到 Normal。
        self.state = SystemStateCode::Normal;
        if self.call_script("SYSTEM_TITLE", false, false) {
            if let Some(step) = self.begin_at_script_return(
                from,
                "beginTitle",
                Some("SYSTEM_TITLE"),
                "Process.cs:2136-2140 / ProcessState.cs:352-362",
            ) {
                return step;
            }
            return self.done(
                from,
                "beginTitle",
                StepOutcome::Called,
                Some("SYSTEM_TITLE"),
                "Process.cs:2136-2140",
            );
        }
        // SYSTEM_TITLE 缺失：状态留在 Title_Begin，画默认标题并等菜单输入。
        self.state = from;
        self.host.print_default_title();
        let input = self.host.await_opening_input();
        self.state = SystemStateCode::Openning;
        let Some(input) = input else {
            return StateStep {
                from,
                handler: "beginTitle".to_string(),
                to: self.state,
                outcome: StepOutcome::Blocked,
                called_function: None,
                blocker: Some(FlowBlocker {
                    kind: BlockerKind::HostMissing,
                    function: Some("SYSTEM_TITLE".to_string()),
                    file: None,
                    line: -1,
                    pc: -1,
                    message: "SYSTEM_TITLE 缺失且宿主无标题菜单输入（BeginHost.awaitOpeningInput == null）".to_string(),
                    evidence: "Process.cs:2141-2165".to_string(),
                }),
                evidence: "Process.cs:2141-2165".to_string(),
            };
        };
        self.calls.set_system_result(input);
        StateStep {
            from,
            handler: "beginTitle".to_string(),
            to: self.state,
            outcome: StepOutcome::AwaitInput,
            called_function: None,
            blocker: Some(FlowBlocker {
                kind: BlockerKind::HostInput,
                function: Some("SYSTEM_TITLE".to_string()),
                file: None,
                line: -1,
                pc: -1,
                message: format!("标题菜单已就绪，下一步 endOpenning 消费 systemResult={input}"),
                evidence: "Process.cs:2156-2165".to_string(),
            }),
            evidence: "Process.cs:2156-2165".to_string(),
        }
    }

    /// `endOpenning`（`BeginFlow.kt:1099-1182`）。
    fn step_openning(&mut self) -> StateStep {
        let from = SystemStateCode::Openning;
        let result = self.calls.system_result();
        match result {
            0 => {
                self.host.on_new_game_selected();
                self.state = SystemStateCode::FirstBegin;
                self.done(from, "endOpenning", StepOutcome::Continue, None, "Process.cs:2169-2180")
            }
            1 => {
                if self.call_script("TITLE_LOADGAME", false, false) {
                    self.state = SystemStateCode::OpenningTitleLoadgame;
                    self.done(
                        from,
                        "endOpenning",
                        StepOutcome::Called,
                        Some("TITLE_LOADGAME"),
                        "Process.cs:2181-2186",
                    )
                } else if self.host.begin_load_game_opening() {
                    self.state = SystemStateCode::LoadGameOpenningBegin;
                    self.done(from, "endOpenning", StepOutcome::Continue, None, "Process.cs:2187-2190")
                } else {
                    StateStep {
                        from,
                        handler: "endOpenning".to_string(),
                        to: self.state,
                        outcome: StepOutcome::Blocked,
                        called_function: None,
                        blocker: Some(FlowBlocker {
                            kind: BlockerKind::HostMissing,
                            function: Some("TITLE_LOADGAME".to_string()),
                            file: None,
                            line: -1,
                            pc: -1,
                            message: "TITLE_LOADGAME 缺失且宿主无读档界面（BeginHost.beginLoadGameOpening == false）".to_string(),
                            evidence: "Process.cs:2187-2190".to_string(),
                        }),
                        evidence: "Process.cs:2187-2190".to_string(),
                    }
                }
            }
            _ => {
                self.host.delete_line(1);
                self.host.print_temporary_line(INVALID_VALUE_TEXT);
                self.host.mark_generation_updated();
                let again = self.host.await_opening_input();
                let Some(again) = again else {
                    return StateStep {
                        from,
                        handler: "endOpenning".to_string(),
                        to: self.state,
                        outcome: StepOutcome::Blocked,
                        called_function: None,
                        blocker: Some(FlowBlocker {
                            kind: BlockerKind::HostMissing,
                            function: None,
                            file: None,
                            line: -1,
                            pc: -1,
                            message: format!("systemResult={result} 不是 0/1，且宿主无标题菜单输入可重等"),
                            evidence: "Process.cs:2192-2198 / :2161-2165".to_string(),
                        }),
                        evidence: "Process.cs:2192-2198 / :2161-2165".to_string(),
                    };
                };
                self.calls.set_system_result(again);
                StateStep {
                    from,
                    handler: "endOpenning".to_string(),
                    to: self.state,
                    outcome: StepOutcome::AwaitInput,
                    called_function: None,
                    blocker: Some(FlowBlocker {
                        kind: BlockerKind::HostInput,
                        function: None,
                        file: None,
                        line: -1,
                        pc: -1,
                        message: format!("systemResult={result} 不是 0/1；已重显提示并重新取到菜单输入 {again}"),
                        evidence: "Process.cs:2192-2198 / :2161-2165".to_string(),
                    }),
                    evidence: "Process.cs:2192-2198 / :2161-2165".to_string(),
                }
            }
        }
    }

    /// `beginFirst`（`BeginFlow.kt:1184-1216`）。
    fn step_first(&mut self) -> StateStep {
        self.state = SystemStateCode::Normal;
        if self.calls.is_ctrain() && self.calls.clear_commands() {
            return self.done(
                SystemStateCode::FirstBegin,
                "beginFirst",
                StepOutcome::Continue,
                None,
                "Process.cs:2203-2208",
            );
        }
        let called = self.call_script("EVENTFIRST", true, true);
        let next = if called {
            self.begin_at_script_return(
                SystemStateCode::FirstBegin,
                "beginFirst",
                Some("EVENTFIRST"),
                "Process.cs:2201-2209 / ProcessState.cs:352-362",
            )
        } else {
            None
        };
        // 新局通知在 pending BEGIN 消费之后、首帧进 SHOP 之前发。
        self.host.on_new_game_started();
        if let Some(step) = next {
            return step;
        }
        self.done(
            SystemStateCode::FirstBegin,
            "beginFirst",
            if called { StepOutcome::Called } else { StepOutcome::NotCalled },
            Some("EVENTFIRST"),
            "Process.cs:2201-2209",
        )
    }

    // 训练链/训练后/ABLUP/回合与商店链/自动存档/读档三态 handler 已拆到子模块：
    // begin_flow/train_ablup.rs 与 begin_flow/shop_load.rs（同一 impl 继续块，共用私有字段）。

}

/// 把宿主时钟快照格式化为自动存档档名（`Process.cs:2573`：`yyyy/MM/dd HH:mm:ss` + 一个尾随空格）。
///
/// 时区与公历换算唯一来源 = `rusera_vm_host::HostClock`（默认 UTC+8，可被装配方改偏移/注入）；
/// 本模块不再自带第二套公历算法。
fn auto_save_savedata_text_at(clock: &rusera_vm_host::HostClock) -> String {
    format!("{} ", clock.snapshot().formatted())
}

/// 缺省自动存档档名（`BeginFlow.kt:2383-2384`）：当前墙钟经 `HostClock` 本地时区格式化。
/// 生产装配可经 [`BeginFlow::with_auto_save_text`] 注入会话层本地时钟；缺省走统一 helper。
fn default_auto_save_savedata_text() -> String {
    use rusera_vm_host::HostClock;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    let mut clock = HostClock::default();
    clock.set_now(now_ms);
    auto_save_savedata_text_at(&clock)
}

// ConsoleBeginHost → BeginHost 适配器实现已归位 `console_begin_host.rs`（唯一实现面）。
#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// 可配置的 BeginCallPort 假体。
    struct MockCalls {
        system_result: i64,
        result_value: i64,
        next_com: i64,
        select_com: i64,
        pending: Option<BeginType>,
        call_results: HashMap<String, bool>,
        call_log: Rc<RefCell<Vec<String>>>,
        is_ctrain: bool,
        clear_commands: bool,
        train_name_count: i32,
        savedata_text: String,
        menu_result_writes: Vec<i64>,
    }
    impl MockCalls {
        fn new() -> Self {
            Self {
                system_result: 0,
                result_value: 0,
                next_com: -1,
                select_com: -1,
                pending: None,
                call_results: HashMap::new(),
                call_log: Rc::new(RefCell::new(Vec::new())),
                is_ctrain: false,
                clear_commands: true,
                train_name_count: 0,
                savedata_text: String::new(),
                menu_result_writes: Vec::new(),
            }
        }
    }
    impl BeginCallPort for MockCalls {
        fn call_function(&mut self, name: &str, _force: bool, _is_event: bool) -> bool {
            self.call_log.borrow_mut().push(name.to_string());
            self.call_results.get(name).copied().unwrap_or(false)
        }
        fn result(&self) -> i64 {
            self.result_value
        }
        fn set_result(&mut self, value: i64) {
            self.result_value = value;
        }
        fn system_result(&self) -> i64 {
            self.system_result
        }
        fn set_system_result(&mut self, value: i64) {
            self.system_result = value;
        }
        fn next_com(&self) -> i64 {
            self.next_com
        }
        fn set_next_com(&mut self, value: i64) {
            self.next_com = value;
        }
        fn select_com(&self) -> i64 {
            self.select_com
        }
        fn set_select_com(&mut self, value: i64) {
            self.select_com = value;
        }
        fn is_ctrain(&self) -> bool {
            self.is_ctrain
        }
        fn clear_commands(&mut self) -> bool {
            self.clear_commands
        }
        fn begin_train_reset(&mut self) {}
        fn after_show_user_com_reset(&mut self) {}
        fn after_input_com_reset(&mut self) {}
        fn after_source_check_reset(&mut self) {}
        fn train_name(&self, _code: i32) -> Option<String> {
            None
        }
        fn train_name_count(&self) -> i32 {
            self.train_name_count
        }
        fn pending_begin(&self) -> Option<BeginType> {
            self.pending
        }
        fn take_pending_begin(&mut self) -> Option<BeginType> {
            self.pending.take()
        }
        fn clear_pending_begin(&mut self) {
            self.pending = None;
        }
        /// 测试桩影子：记录菜单选择号写回；真实内核双写由 KernelBeginCalls 覆盖。
        fn write_kernel_menu_result(&mut self, value: i64) {
            self.menu_result_writes.push(value);
        }
        fn savedata_text(&self) -> String {
            self.savedata_text.clone()
        }
        fn set_savedata_text(&mut self, value: String) {
            self.savedata_text = value;
        }
        /// 测试桩不建模按钮队列，空队列视为已消费；可由需要未消费场景的专用桩显式覆盖。
        fn commands_consumed(&self) -> bool {
            true
        }
        fn take_pending_do_train(&mut self) -> Option<i64> {
            None
        }
        fn is_begun(&self) -> bool {
            self.pending.is_some()
        }
        fn is_awaiting(&self) -> bool {
            false
        }
    }

    /// 商店商品模型假体（实现 [`ShopHostModelPort`]，记录扣款/RESULT 写入）。
    struct MockShopModel {
        max: i64,
        sales: Vec<i64>,
        buy_ok: bool,
        bought: RefCell<Vec<i64>>,
        written: RefCell<Vec<i64>>,
    }
    impl MockShopModel {
        fn new(max: i64, sales: Vec<i64>, buy_ok: bool) -> Self {
            Self { max, sales, buy_ok, bought: RefCell::new(Vec::new()), written: RefCell::new(Vec::new()) }
        }
    }
    impl ShopHostModelPort for MockShopModel {
        fn max_shop_item(&self) -> i64 {
            self.max
        }
        fn item_sales(&self, no: i64) -> bool {
            self.sales.contains(&no)
        }
        fn buy_item(&self, no: i64) -> bool {
            if self.buy_ok {
                self.bought.borrow_mut().push(no);
                true
            } else {
                false
            }
        }
        fn write_result(&self, value: i64) {
            self.written.borrow_mut().push(value);
        }
    }

    /// 记录调用、可脚本化标题输入的 BEGIN 宿主假体（按六个职责子 trait 实现）。
    struct MockHost {
        opening_inputs: Vec<i64>,
        opening_calls: usize,
        log: Vec<String>,
        new_game_started: usize,
        new_game_selected: usize,
        deletes: Vec<usize>,
        temp_lines: Vec<String>,
        generations: usize,
        com_able_index: bool,
        ablup_inputs: Vec<i64>,
        ablup_calls: usize,
        shop_inputs: Vec<i64>,
        shop_calls: usize,
        shop_model: Option<MockShopModel>,
        auto_save_enabled: bool,
        save_to_result: Option<bool>,
        save_to_calls: Vec<(i32, String)>,
        single_lines: Vec<String>,
        save_slot_calls: Vec<bool>,
        read_any_keys: usize,
        read_any_key_result: bool,
        errors: Vec<String>,
        unload_const: usize,
        unload_graphics: usize,
        save_loaded: usize,
        temp_last: bool,
        temp_empty: bool,
        scene_changes: usize,
    }
    impl MockHost {
        fn new(opening_inputs: Vec<i64>) -> Self {
            Self {
                opening_inputs,
                opening_calls: 0,
                log: Vec::new(),
                new_game_started: 0,
                new_game_selected: 0,
                deletes: Vec::new(),
                temp_lines: Vec::new(),
                generations: 0,
                com_able_index: true,
                ablup_inputs: Vec::new(),
                ablup_calls: 0,
                shop_inputs: Vec::new(),
                shop_calls: 0,
                shop_model: None,
                auto_save_enabled: false,
                save_to_result: None,
                save_to_calls: Vec::new(),
                single_lines: Vec::new(),
                save_slot_calls: Vec::new(),
                read_any_keys: 0,
                read_any_key_result: false,
                errors: Vec::new(),
                unload_const: 0,
                unload_graphics: 0,
                save_loaded: 0,
                temp_last: false,
                temp_empty: false,
                scene_changes: 0,
            }
        }
    }
    impl BeginHostConsole for MockHost {
        fn print_default_title(&mut self) {
            self.log.push("print_default_title".into());
        }

        fn reset_style(&mut self) {
            self.log.push("reset_style".into());
        }

        fn last_line_is_temporary(&self) -> bool {
            self.temp_last
        }

        fn last_line_is_empty(&self) -> bool {
            self.temp_empty
        }

        fn delete_line(&mut self, count: usize) {
            self.deletes.push(count);
        }

        fn print_temporary_line(&mut self, text: &str) {
            self.temp_lines.push(text.to_string());
        }

        fn mark_generation_updated(&mut self) {
            self.generations += 1;
        }

        fn write_line(&mut self, _text: &str) {}

        fn print_error(&mut self, text: &str) {
            self.errors.push(text.to_string());
        }

        fn print_single_line(&mut self, text: &str) {
            self.single_lines.push(text.to_string());
        }

        fn note_wait_page_producer(&mut self, _function_key: &str) {}

        fn wait_page_producer_key(&self) -> Option<&str> {
            None
        }

        fn unload_temp_loaded_const_image_names(&mut self) {
            self.unload_const += 1;
        }

        fn unload_temp_loaded_graphics_image_names(&mut self) {
            self.unload_graphics += 1;
        }
    }

    impl BeginHostLifecycle for MockHost {
        fn on_new_game_selected(&mut self) {
            self.new_game_selected += 1;
        }

        fn on_new_game_started(&mut self) {
            self.new_game_started += 1;
        }

        fn on_save_loaded(&mut self) {
            self.save_loaded += 1;
        }

        fn on_scene_changed(&mut self) {
            self.scene_changes += 1;
        }
    }

    impl BeginHostInput for MockHost {
        fn await_opening_input(&mut self) -> Option<i64> {
            let v = self.opening_inputs.get(self.opening_calls).copied();
            self.opening_calls += 1;
            v
        }

        fn read_any_key(&mut self) -> bool {
            self.read_any_keys += 1;
            self.read_any_key_result
        }

        fn await_user_com_input(&mut self) -> Option<i64> {
            None
        }

        fn await_ablup_input(&mut self) -> Option<i64> {
            let v = self.ablup_inputs.get(self.ablup_calls).copied();
            self.ablup_calls += 1;
            v
        }
    }

    impl BeginHostSave for MockHost {
        /// 测试桩不提供读档界面接管；仅生产 SessionBeginHost 需返回 true 并登记槽位。
        fn begin_load_game_opening(&mut self) -> bool {
            false
        }

        fn take_begin_load_slot(&mut self) -> Option<i32> {
            None
        }

        fn print_save_data_slots(&mut self, is_save: bool) {
            self.save_slot_calls.push(is_save);
        }

        fn auto_save(&self) -> bool {
            self.auto_save_enabled
        }

        fn save_to(&mut self, slot: i32, text: &str) -> Option<bool> {
            self.save_to_calls.push((slot, text.to_string()));
            self.save_to_result
        }
    }

    impl BeginHostTrain for MockHost {
        fn should_wait_after_command(&self, _com_code: i32, _result: i64) -> bool {
            true
        }

        fn auto_save_at_com_end(&self) -> bool {
            false
        }

        fn reset_com_able(&mut self) {}

        fn on_com_able(&mut self, _code: i32, _index: i32) {}

        fn com_able_default(&self) -> i32 {
            1
        }

        fn system_result_is_com_able_index(&self) -> bool {
            self.com_able_index
        }
    }

    impl BeginHostShop for MockHost {
        fn await_shop_input(&mut self) -> Option<i64> {
            let v = self.shop_inputs.get(self.shop_calls).copied();
            self.shop_calls += 1;
            v
        }

        fn shop_host_model(&self) -> Option<&dyn ShopHostModelPort> {
            self.shop_model.as_ref().map(|m| m as &dyn ShopHostModelPort)
        }
    }


    #[test]
    fn title_to_opening_to_first_chain() {
        let calls = MockCalls::new();
        let host = MockHost::new(vec![0]);
        let mut flow = BeginFlow::new(calls, host);

        flow.select(BeginType::Title, true);
        assert_eq!(flow.state(), SystemStateCode::TitleBegin);

        // step 1: 缺 SYSTEM_TITLE → 画默认标题、等菜单输入 0 → Openning/AWAIT_INPUT。
        let s1 = flow.step();
        assert_eq!(s1.outcome, StepOutcome::AwaitInput);
        assert_eq!(s1.to, SystemStateCode::Openning);
        assert_eq!(flow.calls().system_result, 0);
        assert!(flow.host().log.contains(&"print_default_title".to_string()));

        // step 2: Openning 消费 systemResult=0 → FirstBegin/CONTINUE。
        let s2 = flow.step();
        assert_eq!(s2.outcome, StepOutcome::Continue);
        assert_eq!(s2.to, SystemStateCode::FirstBegin);
        assert_eq!(flow.host().new_game_selected, 1);

        // step 3: FirstBegin 调 EVENTFIRST（未配置 ⇒ NOT_CALLED），发新局通知。
        let s3 = flow.step();
        assert_eq!(s3.outcome, StepOutcome::NotCalled);
        assert_eq!(s3.to, SystemStateCode::Normal);
        assert_eq!(flow.host().new_game_started, 1);
        assert!(flow.calls().call_log.borrow().contains(&"EVENTFIRST".to_string()));
    }

    #[test]
    fn title_calls_system_title_when_present() {
        let mut calls = MockCalls::new();
        calls.call_results.insert("SYSTEM_TITLE".into(), true);
        let host = MockHost::new(vec![]);
        let mut flow = BeginFlow::new(calls, host);
        flow.select(BeginType::Title, true);
        let s = flow.step();
        assert_eq!(s.outcome, StepOutcome::Called);
        assert_eq!(s.called_function.as_deref(), Some("SYSTEM_TITLE"));
        // 脚本存在时不画默认标题、不等输入。
        assert!(!flow.host().log.contains(&"print_default_title".to_string()));
    }

    #[test]
    fn select_shop_uses_graph_entry_and_called_when_normal() {
        let calls = MockCalls::new();
        let host = MockHost::new(vec![]);
        let mut flow = BeginFlow::new(calls, host);
        flow.enter_state(SystemStateCode::Normal);
        // viaBeginType=true：官方怪行为下 calledWhenNormal 恒 false。
        flow.select(BeginType::Shop, true);
        assert_eq!(flow.state(), SystemStateCode::ShopBegin);
        assert!(!flow.called_when_normal());
        // 无参 Begin()（viaBeginType=false）从 Normal 进 Shop 才记 true。
        flow.enter_state(SystemStateCode::Normal);
        flow.select(BeginType::Shop, false);
        assert_eq!(flow.state(), SystemStateCode::ShopBegin);
        assert!(flow.called_when_normal());
    }

    #[test]
    fn normal_terminal_is_sticky_failed() {
        let calls = MockCalls::new();
        let host = MockHost::new(vec![]);
        let mut flow = BeginFlow::new(calls, host);
        flow.enter_state(SystemStateCode::Normal);
        let s1 = flow.step();
        assert_eq!(s1.outcome, StepOutcome::Failed);
        let s2 = flow.step();
        assert_eq!(s2.outcome, StepOutcome::Failed);
        assert_eq!(s2.handler, "endNormal");
        // reset 解除粘滞。
        flow.reset_to_boot_state();
        assert_eq!(flow.state(), SystemStateCode::Normal);
        assert!(!flow.end_normal_terminal);
    }

    #[test]
    fn reset_and_select_title_reenters_title_begin() {
        let calls = MockCalls::new();
        let host = MockHost::new(vec![]);
        let mut flow = BeginFlow::new(calls, host);
        // 先把状态机打进 Normal 终局粘滞（endNormal Failed）。
        flow.enter_state(SystemStateCode::Normal);
        let sticky = flow.step();
        assert_eq!(sticky.outcome, StepOutcome::Failed);
        assert_eq!(sticky.handler, "endNormal");

        // gotoTitle 复位 + 选 TITLE：入口态回到 Title_Begin，选中类型为 Title。
        flow.reset_and_select_title();
        assert_eq!(flow.state(), SystemStateCode::TitleBegin);
        assert_eq!(flow.selected_type(), Some(BeginType::Title));

        // 重泵首个 step 跑标题 handler（缺 SYSTEM_TITLE/宿主输入 → Blocked），不再粘滞 endNormal。
        let step = flow.step();
        assert_ne!(step.handler, "endNormal");
        assert_ne!(step.outcome, StepOutcome::Failed);
    }

    #[test]
    fn opening_invalid_value_reasks_and_sets_result() {
        let mut calls = MockCalls::new();
        calls.system_result = 9; // 非 0/1
        let host = MockHost::new(vec![1]); // 重等得到 1
        let mut flow = BeginFlow::new(calls, host);
        flow.enter_state(SystemStateCode::Openning);
        let s = flow.step();
        assert_eq!(s.outcome, StepOutcome::AwaitInput);
        assert_eq!(flow.calls().system_result, 1);
        // 非法值支：先删 1 行、画临时行、置脏世代，再重等。
        assert_eq!(flow.host().deletes, vec![1]);
        assert_eq!(flow.host().temp_lines, vec![INVALID_VALUE_TEXT.to_string()]);
        assert_eq!(flow.host().generations, 1);
        assert_eq!(flow.host().opening_calls, 1);
    }

    #[test]
    fn train_begin_chain_reaches_show_user_com() {
        let calls = MockCalls::new(); // next_com=-1、train_name_count=0
        let host = MockHost::new(vec![]);
        let mut flow = BeginFlow::new(calls, host);
        flow.select(BeginType::Train, true);
        assert_eq!(flow.state(), SystemStateCode::TrainBegin);

        let s1 = flow.step(); // beginTrain → EVENTTRAIN 缺失 → TrainCallEventTrain
        assert_eq!(s1.to, SystemStateCode::TrainCallEventTrain);
        assert_eq!(s1.outcome, StepOutcome::NotCalled);

        let s2 = flow.step(); // nextCom<0 → SHOW_STATUS → TrainCallShowStatus
        assert_eq!(s2.to, SystemStateCode::TrainCallShowStatus);

        let s3 = flow.step(); // 清 comAble → TrainCallComAbleXX
        assert_eq!(s3.to, SystemStateCode::TrainCallComAbleXX);

        let s4 = flow.step(); // count=0 → SHOW_USERCOM → TrainCallShowUserCom
        assert_eq!(s4.to, SystemStateCode::TrainCallShowUserCom);
        assert_eq!(s4.outcome, StepOutcome::NotCalled);

        let s5 = flow.step(); // 等指令输入 → TrainWaitInput/AWAIT_INPUT
        assert_eq!(s5.to, SystemStateCode::TrainWaitInput);
        assert_eq!(s5.outcome, StepOutcome::AwaitInput);
    }

    #[test]
    fn train_wait_input_code_branch_writes_result_and_usercom() {
        let calls = MockCalls::new();
        let host = MockHost::new(vec![]); // 下标口径开但 comAble 空 ⇒ 训练码支
        let mut flow = BeginFlow::new(calls, host);
        flow.enter_state(SystemStateCode::TrainWaitInput);
        flow.user_com_delivered = true;
        flow.calls_mut().set_system_result(180);

        let s = flow.step();
        assert_eq!(s.to, SystemStateCode::TrainCallEventComEnd);
        assert_eq!(s.outcome, StepOutcome::NotCalled); // USERCOM 未配置
        assert_eq!(flow.calls().result(), 180); // RESULT 脚本变量已写
        assert_eq!(flow.calls().system_result(), 180);
    }

    #[test]
    fn train_wait_input_index_branch_dispatches_eventcom() {
        let calls = MockCalls::new();
        let mut host = MockHost::new(vec![]);
        host.com_able_index = true;
        let mut flow = BeginFlow::new(calls, host);
        flow.com_able.insert(51, 180); // 显示位 51 → 训练码 180
        flow.enter_state(SystemStateCode::TrainWaitInput);
        flow.user_com_delivered = true;
        flow.calls_mut().set_system_result(51);

        let s = flow.step();
        assert_eq!(s.to, SystemStateCode::TrainCallEventCom);
        assert_eq!(flow.calls().select_com(), 180);
        assert!(flow.calls().call_log.borrow().contains(&"EVENTCOM".to_string()));
    }

    #[test]
    fn ablup_chain_invalid_value_reasks() {
        let mut host = MockHost::new(vec![]);
        host.ablup_inputs = vec![5]; // ABLUP5 未配置 ⇒ 无效值重等
        let calls = MockCalls::new();
        let mut flow = BeginFlow::new(calls, host);
        flow.select(BeginType::Ablup, true);
        assert_eq!(flow.state(), SystemStateCode::AblupBegin);

        let s1 = flow.step(); // SHOW_JUEL → AblupCallShowJuel
        assert_eq!(s1.to, SystemStateCode::AblupCallShowJuel);
        let s2 = flow.step(); // SHOW_ABLUP_SELECT → AblupCallShowAblupSelect
        assert_eq!(s2.to, SystemStateCode::AblupCallShowAblupSelect);
        let s3 = flow.step(); // 选择页等输入 → AblupWaitInput/AwaitInput
        assert_eq!(s3.to, SystemStateCode::AblupWaitInput);
        assert_eq!(s3.outcome, StepOutcome::AwaitInput);

        let s4 = flow.step(); // ablupWaitInput 取 5，ABLUP5 缺失 → 删行+提示+重等
        assert_eq!(s4.to, SystemStateCode::AblupWaitInput);
        assert_eq!(s4.outcome, StepOutcome::AwaitInput);
        assert_eq!(flow.host().deletes, vec![1]);
        assert_eq!(flow.host().temp_lines, vec![INVALID_VALUE_TEXT.to_string()]);
    }

    #[test]
    fn after_train_eventend_missing_goes_normal() {
        let calls = MockCalls::new();
        let host = MockHost::new(vec![]);
        let mut flow = BeginFlow::new(calls, host);
        flow.select(BeginType::AfterTrain, true);
        assert_eq!(flow.state(), SystemStateCode::AfterTrainBegin);
        let s = flow.step(); // EVENTEND 缺失 → NotCalled，状态同步置 Normal
        assert_eq!(s.outcome, StepOutcome::NotCalled);
        assert_eq!(s.to, SystemStateCode::Normal);
    }

    #[test]
    fn shop_wait_buy_success_dispatches_eventbuy() {
        let calls = MockCalls::new();
        let mut host = MockHost::new(vec![]);
        host.shop_inputs = vec![1];
        host.shop_model = Some(MockShopModel::new(3, vec![1], true));
        let mut flow = BeginFlow::new(calls, host);
        flow.enter_state(SystemStateCode::ShopWaitInput);

        let s = flow.step();
        // EVENTBUY 未在 mock 注册表 ⇒ NotCalled，但状态已迁、扣款已发生。
        assert_eq!(s.outcome, StepOutcome::NotCalled);
        assert_eq!(s.to, SystemStateCode::ShopCallEventBuy);
        assert_eq!(s.called_function.as_deref(), Some("EVENTBUY"));
        assert_eq!(flow.host().shop_model.as_ref().unwrap().bought.borrow().clone(), vec![1]);
    }

    #[test]
    fn shop_wait_out_of_range_writes_result_and_usershop() {
        let calls = MockCalls::new();
        let mut host = MockHost::new(vec![]);
        host.shop_inputs = vec![99];
        host.shop_model = Some(MockShopModel::new(3, vec![], true));
        let mut flow = BeginFlow::new(calls, host);
        flow.enter_state(SystemStateCode::ShopWaitInput);

        let s = flow.step();
        assert_eq!(s.outcome, StepOutcome::NotCalled);
        assert_eq!(s.to, SystemStateCode::ShopCallEventBuy);
        assert_eq!(s.called_function.as_deref(), Some("USERSHOP"));
        assert_eq!(flow.host().shop_model.as_ref().unwrap().written.borrow().clone(), vec![99]);
    }

    #[test]
    fn shop_wait_out_of_range_reports_called_when_usershop_exists() {
        let mut calls = MockCalls::new();
        calls.call_results.insert("USERSHOP".to_string(), true);
        let mut host = MockHost::new(vec![]);
        host.shop_inputs = vec![99];
        host.shop_model = Some(MockShopModel::new(3, vec![], true));
        let mut flow = BeginFlow::new(calls, host);
        flow.enter_state(SystemStateCode::ShopWaitInput);
        let s = flow.step();
        assert_eq!(s.outcome, StepOutcome::Called);
        assert_eq!(s.called_function.as_deref(), Some("USERSHOP"));
    }

    #[test]
    fn autosave_chain_missing_scripts_persists_slot99_then_show_shop() {
        let calls = MockCalls::new(); // SYSTEM_AUTOSAVE/SAVEINFO/SHOW_SHOP 均缺
        let mut host = MockHost::new(vec![]);
        host.auto_save_enabled = true;
        host.save_to_result = Some(true);
        // 本用例只验证缺脚本链落盘槽位/顺序；显式注入确定的档名，避免墙钟文案干扰。
        // MockCalls 现在真实保存 set_savedata_text，不再靠旧默认实现假装空串。
        let mut flow = BeginFlow::new(calls, host)
            .with_auto_save_text(Box::new(String::new));
        flow.enter_state(SystemStateCode::ShopCallEventShop);

        let s = flow.step(); // beginAutoSave：两脚本缺 → saveTo(99) → endAutoSave → SHOW_SHOP 缺
        assert_eq!(s.to, SystemStateCode::ShopCallShowShop);
        assert_eq!(s.outcome, StepOutcome::NotCalled);
        assert_eq!(flow.host().save_to_calls, vec![(AUTO_SAVE_SLOT, String::new())]);
        let log = flow.calls().call_log.borrow().clone();
        assert!(log.contains(&"SYSTEM_AUTOSAVE".to_string()));
        assert!(log.contains(&"SAVEINFO".to_string()));
        assert!(log.contains(&"SHOW_SHOP".to_string()));
    }

    #[test]
    fn autosave_passes_injected_savedata_text_to_explicit_mock_port() {
        let calls = MockCalls::new();
        let mut host = MockHost::new(vec![]);
        host.auto_save_enabled = true;
        host.save_to_result = Some(true);
        let mut flow = BeginFlow::new(calls, host)
            .with_auto_save_text(Box::new(|| "2026/12/26 06:00:00 ".to_string()));
        flow.enter_state(SystemStateCode::ShopCallEventShop);

        let s = flow.step();
        assert_eq!(s.to, SystemStateCode::ShopCallShowShop);
        assert_eq!(
            flow.host().save_to_calls,
            vec![(AUTO_SAVE_SLOT, "2026/12/26 06:00:00 ".to_string())]
        );
        assert_eq!(flow.calls().savedata_text(), "2026/12/26 06:00:00 ");
    }

    #[test]
    fn autosave_failure_any_key_wait_survives_resume_without_retrying_save() {
        let calls = MockCalls::new();
        let mut host = MockHost::new(vec![]);
        host.auto_save_enabled = true;
        host.save_to_result = Some(false);
        host.read_any_key_result = true;
        let mut flow = BeginFlow::new(calls, host);
        flow.enter_state(SystemStateCode::ShopCallEventShop);

        let waiting = flow.step();
        assert_eq!(waiting.outcome, StepOutcome::AwaitInput);
        assert_eq!(waiting.to, SystemStateCode::AutoSaveCallSaveInfo);
        assert!(flow.host_any_key_wait());
        assert_eq!(flow.host().read_any_keys, 1);
        assert_eq!(flow.host().save_to_calls.len(), 1);
        assert_eq!(flow.host().errors.len(), 2);

        // 任意键输入后再次泵：不得重复 saveTo，也不得再次弹错误/等键。
        let resumed = flow.step();
        assert_eq!(resumed.to, SystemStateCode::ShopCallShowShop);
        assert_eq!(resumed.outcome, StepOutcome::NotCalled);
        assert_eq!(flow.host().read_any_keys, 1);
        assert_eq!(flow.host().save_to_calls.len(), 1);
    }

    #[test]
    fn save_game_begin_prints_question_and_awaits_slot() {
        let calls = MockCalls::new();
        let host = MockHost::new(vec![]);
        let mut flow = BeginFlow::new(calls, host);
        flow.enter_state(SystemStateCode::SaveGameBegin);

        let s = flow.step();
        assert_eq!(s.outcome, StepOutcome::AwaitInput);
        assert_eq!(s.to, SystemStateCode::SaveGameWaitInput);
        assert_eq!(flow.host().single_lines, vec![SAVE_QUESTION_TEXT.to_string()]);
        assert_eq!(flow.host().save_slot_calls, vec![true]);
    }

    #[test]
    fn loaddata_three_steps_unload_eventload_then_show_shop() {
        let calls = MockCalls::new();
        let host = MockHost::new(vec![]);
        let mut flow = BeginFlow::new(calls, host);
        flow.enter_state(SystemStateCode::LoadDataDataLoaded);

        let s1 = flow.step(); // SYSTEM_LOADEND
        assert_eq!(s1.to, SystemStateCode::LoadDataCallSystemLoad);
        let s2 = flow.step(); // 卸图 + EVENTLOAD
        assert_eq!(s2.to, SystemStateCode::LoadDataCallEventLoad);
        assert_eq!(flow.host().unload_const, 1);
        assert_eq!(flow.host().unload_graphics, 1);
        let s3 = flow.step(); // onSaveLoaded + endAutoSave → SHOW_SHOP
        assert_eq!(s3.to, SystemStateCode::ShopCallShowShop);
        assert_eq!(flow.host().save_loaded, 1);
    }

    #[test]
    fn exec_begin_mocks_explicitly_implement_former_default_methods() {
        let mut calls = MockCalls::new();
        calls.set_savedata_text("草稿".to_string());
        assert_eq!(calls.savedata_text(), "草稿");
        calls.write_kernel_menu_result(7);
        assert_eq!(calls.menu_result_writes, vec![7]);
        assert!(calls.commands_consumed());
        assert_eq!(calls.take_pending_do_train(), None);
        assert!(!calls.is_begun());
        calls.pending = Some(BeginType::Shop);
        assert!(calls.is_begun());
        assert!(!calls.is_awaiting());

        let mut host = MockHost::new(vec![]);
        host.on_scene_changed();
        assert_eq!(host.scene_changes, 1);
        assert!(!host.begin_load_game_opening());
        assert_eq!(host.take_begin_load_slot(), None);
        assert!(host.should_wait_after_command(1, 2));
        assert!(!host.auto_save_at_com_end());
        host.reset_com_able();
        host.on_com_able(1, 2);
        assert_eq!(host.com_able_default(), 1);
        assert_eq!(host.await_user_com_input(), None);
        host.write_line("ignored");
        host.note_wait_page_producer("KEY");
        assert_eq!(host.wait_page_producer_key(), None);
    }

    #[test]
    fn auto_save_text_uses_host_clock_offset_and_format() {
        use rusera_vm_host::HostClock;
        // 2024-02-29T23:30:05Z 跨日：UTC+8 → 2024/03/01 07:30:05；UTC-5 → 2024/02/29 18:30:05。
        let instant = 1_709_249_405_000i64;
        let mut east = HostClock::default();
        east.set_utc_offset_minutes(480);
        east.set_now(instant);
        assert_eq!(auto_save_savedata_text_at(&east), "2024/03/01 07:30:05 ");
        let mut west = HostClock::default();
        west.set_utc_offset_minutes(-300);
        west.set_now(instant);
        assert_eq!(auto_save_savedata_text_at(&west), "2024/02/29 18:30:05 ");
        // 默认入口：当前时刻经同一 HostClock 格式化（与调用窗口前后的注入时钟读数一致）。
        let before = std::time::SystemTime::now();
        let text = default_auto_save_savedata_text();
        let after = std::time::SystemTime::now();
        let to_ms = |t: std::time::SystemTime| -> i64 {
            t.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64 * 1000
        };
        let fmt = |ms: i64| {
            let mut c = HostClock::default();
            c.set_now(ms);
            auto_save_savedata_text_at(&c)
        };
        let (lo, hi) = (fmt(to_ms(before)), fmt(to_ms(after)));
        assert_eq!(text.len(), 20, "yyyy/MM/dd HH:mm:ss + trailing space: {text:?}");
        assert!(text.ends_with(' '));
        assert!(text == lo || text == hi, "default {text:?} not in [{lo:?}, {hi:?}]");
    }

    #[test]
    fn begin_host_compat_shell_blanket_and_dyn_supertraits() {
        fn requires_begin_host<T: BeginHost + ?Sized>() {}
        // 具体 MockHost 仅实现六个子 trait，经 blanket 自动满足旧 `H: BeginHost`；
        // `dyn BeginHost` 仍 object-safe 且自动具备六个超 trait（旧 `&mut dyn BeginHost` 兼容）。
        requires_begin_host::<MockHost>();
        requires_begin_host::<dyn BeginHost>();

        let mut host = MockHost::new(vec![42]);
        {
            let dyn_host: &mut dyn BeginHost = &mut host;
            assert_eq!(dyn_host.await_opening_input(), Some(42));
            assert_eq!(dyn_host.await_opening_input(), None);
            assert!(!dyn_host.read_any_key());
            assert!(!dyn_host.auto_save());
            dyn_host.print_single_line("via dyn");
            BeginHostLifecycle::on_scene_changed(dyn_host);
            assert!(BeginHostShop::shop_host_model(dyn_host).is_none());
        }
        assert_eq!(host.opening_calls, 2);
        assert_eq!(host.read_any_keys, 1);
        assert_eq!(host.single_lines, vec!["via dyn".to_string()]);
        assert_eq!(host.scene_changes, 1);
    }
}
