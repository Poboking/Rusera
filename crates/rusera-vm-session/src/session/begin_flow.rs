//! W28-L4 r6：session 侧 BeginFlow 装配（`BeginHost` + 有界 `step()` 泵）。
//!
//! exec 的 [`rusera_vm_exec::BeginFlow`] 是纯状态机，[`rusera_vm_exec::KernelBeginCalls`]
//! 已把 `BeginCallPort` 接到真实 `KernelExec`（调用/BEGIN 通道/协议标量）。本模块补 session
//! 侧宿主：
//! - [`SessionBeginHost`] 按职责实现 [`rusera_vm_exec::BeginHostConsole`]/[`rusera_vm_exec::BeginHostLifecycle`]/[`rusera_vm_exec::BeginHostInput`]/[`rusera_vm_exec::BeginHostSave`]/[`rusera_vm_exec::BeginHostTrain`]/[`rusera_vm_exec::BeginHostShop`]（自动满足兼容聚合 [`rusera_vm_exec::BeginHost`]）：把新局/读档/切场景通知转成
//!   [`SessionEvent`]，系统行记录到本地缓冲（供驱动报告/测试断言）；四个整数输入等待在
//!   headless 装配下返回 `None`（状态机落 `Blocked`，不伪造输入）。
//! - [`Session::drive_begin_flow`] 构造 `BeginFlow<KernelBeginCalls, SessionBeginHost>`，
//!   `select` 入口后有界泵 `step()`，返回终态 [`StateStep`] 与宿主记录。
//!
//! 生产输入/控制台的完整接线（`ConsoleBeginHost` + `BeginInputPort`/`BeginConsoleSink` 接
//! `WaitMachine`/`HostConsole`）是下一棒；本模块先把「状态机在 session 内被真实驱动、
//! 缺失入口不再伪造 Finished」做实。
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::sync::{Arc, Mutex};

use rusera_vm_exec::{
    BeginCallPort, BeginFlow, BeginFlowMemory, BeginHost, BeginHostConsole, BeginHostInput,
    BeginHostLifecycle, BeginHostSave, BeginHostShop, BeginHostTrain, BeginStepOutcome, BeginType,
    ExtendedYield, FlatStmtSource, KernelBeginCalls, KernelBeginCallsSnapshot, ShopHostModelPort,
    StateStep, StepOutcome, SystemStateCode,
};
use rusera_vm_ports::save::SavePort;

use super::{Session, SessionEvent, SessionState, TickReport, WaitKind};
use crate::SessionError;

/// W28-L4 r8：BeginFlow 跨 tick 显式重建描述（owned，无 kernel/事件引用，避免自引用）。
///
/// 宿主 `await_*` 挂起时由 [`Session::drive_begin_flow`] 落盘；下次输入经
/// [`Session::resume_begin_flow`] 重建 `KernelBeginCalls`（restore 影子标量）+
/// `SessionBeginHost`（恢复一次性通知位）+ `BeginFlow`（select 后 `enter_state` 跳回挂起 handler）。
#[derive(Clone, Debug)]
pub struct BeginFlowResume {
    pub bt: BeginType,
    pub state: SystemStateCode,
    pub calls: KernelBeginCallsSnapshot,
    pub host_new_game_selected: bool,
    pub host_new_game_started: bool,
    pub host_save_loaded: bool,
    pub host_scene_changed: bool,
    /// 本次宿主等待是否来自 `read_any_key`（等待规格报 AnyKey 而非数值）。
    pub host_any_key: bool,
    /// BeginFlow 状态机自身瞬态记忆（等待策略/按钮表/闩锁等），重建后原样恢复。
    pub memory: BeginFlowMemory,
}

/// 单次 `drive_begin_flow` 的泵出读数。
#[derive(Debug)]
pub struct BeginFlowDrive {
    /// 泵停止时的终态步（AwaitInput/Blocked/Failed，或达到泵上限的最后一步）。
    pub terminal: StateStep,
    /// 泵过的全部状态步（按执行顺序）。
    pub steps: Vec<StateStep>,
    /// 宿主记录的系统行（标题/提示/错误）。
    pub lines: Vec<String>,
    /// 最近一次脚本调用的内核 yield（`None` = 本轮未成功调用函数）。
    pub last_outcome: Option<StepOutcome>,
    /// 状态机是否发出过 `on_new_game_started`。
    pub new_game_started: bool,
    /// 状态机是否发出过 `on_new_game_selected`。
    pub new_game_selected: bool,
    /// 宿主输入等待挂起时的跨 tick 恢复描述（`None` = 本轮终态无需恢复）。
    pub resume: Option<BeginFlowResume>,
}

/// session 侧 headless 商店商品模型（[`ShopHostModelPort`]）。
///
/// exec 纯状态机 `step_shop_wait`（`w25_l1_begin_flow.rs:1493-1518`）经
/// `BeginHostShop::shop_host_model` 取模型做在售/扣款/越界 RESULT 判定。生产真模型
/// （`StoreShopHostModel`：商品目录/价格/在库 + `MONEY` 变量）跨 store/vars 面，本 lane 禁改
/// store/host，故先在 session 落内存目录模型：内部 `RefCell` 满足 trait 的 `&self` 扣款口径，
/// 供 w26 购买闭环与装配期注入；金钱/库存变化可由测试与上层装配直接观测。
#[derive(Clone, Debug, Default)]
pub struct SessionShopItem {
    pub name: String,
    pub price: i64,
    pub stock: i64,
}

#[derive(Debug, Default)]
pub struct SessionShopModel {
    inner: RefCell<ShopState>,
}

#[derive(Debug, Default)]
struct ShopState {
    items: Vec<SessionShopItem>,
    money: i64,
    last_result: i64,
    purchases: Vec<i64>,
}

impl SessionShopModel {
    pub fn new(money: i64, items: Vec<SessionShopItem>) -> Self {
        Self {
            inner: RefCell::new(ShopState {
                items,
                money,
                ..ShopState::default()
            }),
        }
    }

    /// 注入/覆盖第 `no` 号商品（下标越界时扩容补空位）。
    pub fn seed_item(&self, no: usize, name: impl Into<String>, price: i64, stock: i64) {
        let mut state = self.inner.borrow_mut();
        if no >= state.items.len() {
            state.items.resize_with(no + 1, SessionShopItem::default);
        }
        state.items[no] = SessionShopItem {
            name: name.into(),
            price,
            stock,
        };
    }

    pub fn set_money(&self, money: i64) {
        self.inner.borrow_mut().money = money;
    }

    pub fn money(&self) -> i64 {
        self.inner.borrow().money
    }

    pub fn stock(&self, no: i64) -> Option<i64> {
        self.inner
            .borrow()
            .items
            .get(no as usize)
            .map(|item| item.stock)
    }

    pub fn purchases(&self) -> Vec<i64> {
        self.inner.borrow().purchases.clone()
    }

    pub fn last_result(&self) -> i64 {
        self.inner.borrow().last_result
    }
}

impl ShopHostModelPort for SessionShopModel {
    fn max_shop_item(&self) -> i64 {
        self.inner.borrow().items.len() as i64
    }

    fn item_sales(&self, no: i64) -> bool {
        self.inner
            .borrow()
            .items
            .get(no as usize)
            .map_or(false, |item| item.stock > 0)
    }

    fn buy_item(&self, no: i64) -> bool {
        let mut state = self.inner.borrow_mut();
        let idx = no as usize;
        let Some(item) = state.items.get(idx) else {
            return false;
        };
        if item.stock <= 0 || state.money < item.price {
            return false;
        }
        let price = item.price;
        // `item` 不可变借用在条件后已释放，再统一可变改 money/stock/购买记录。
        state.money -= price;
        state.items[idx].stock -= 1;
        state.purchases.push(no);
        true
    }

    fn write_result(&self, value: i64) {
        self.inner.borrow_mut().last_result = value;
    }
}

/// session 侧 [`BeginHost`]：事件转会话、系统行落缓冲（泵后 flush 到 HostConsole）、
/// 四个整数输入等待从共享输入槽取已提交值，槽空诚实返回 `None`（不编造提交）。
pub struct SessionBeginHost<'a> {
    events: &'a mut Vec<SessionEvent>,
    lines: Vec<String>,
    begin_input: Option<Arc<Mutex<Option<i64>>>>,
    shop_model: Option<&'a SessionShopModel>,
    /// W28-L4 r15：BeginFlow AUTO_SAVE（槽位 99）直写端口；`None` 时 save_to 诚实返回 `None`
    /// （exec 状态机落 blocked_host_missing，不伪造自动存档成功）。
    save_port: Option<&'a mut Box<dyn SavePort>>,
    /// W28-L4 r20：候选开屏读档槽（会话层从 `SessionSaveBinding.title_load_slot` 注入）；
    /// 泵内 `begin_load_game_opening` 接管时移入 [`Self::requested_load_slot`]。
    begin_load_slot: Option<i32>,
    /// W28-L4 r20：泵内 `begin_load_game_opening` 实际接管的读档请求；泵外由
    /// `take_begin_load_slot` 取走，会话层在 `drop(flow)` 后真实 apply（泵内无法访问 kernel）。
    requested_load_slot: Option<i32>,
    pub new_game_selected: bool,
    pub new_game_started: bool,
    pub save_loaded: bool,
    pub scene_changed: bool,
}

impl<'a> SessionBeginHost<'a> {
    pub fn new(
        events: &'a mut Vec<SessionEvent>,
        begin_input: Option<Arc<Mutex<Option<i64>>>>,
        shop_model: Option<&'a SessionShopModel>,
        save_port: Option<&'a mut Box<dyn SavePort>>,
    ) -> Self {
        Self {
            events,
            lines: Vec::new(),
            begin_input,
            shop_model,
            save_port,
            begin_load_slot: None,
            requested_load_slot: None,
            new_game_selected: false,
            new_game_started: false,
            save_loaded: false,
            scene_changed: false,
        }
    }

    pub fn drain_lines(&mut self) -> Vec<String> {
        std::mem::take(&mut self.lines)
    }

    /// 注入候选开屏读档槽（来自当前 SavePort 绑定的 `title_load_slot`）。泵内
    /// `begin_load_game_opening` 据此决定是否接管；实际请求在接管时移入 `requested_load_slot`。
    pub fn set_begin_load_slot(&mut self, slot: i32) {
        self.begin_load_slot = Some(slot);
    }

    /// 从真实输入槽取一次提交值（标题/指令/ABLUP/商店共用）；槽空返回 `None`。
    fn take_begin_input(&self) -> Option<i64> {
        self.begin_input
            .as_ref()
            .and_then(|slot| slot.lock().unwrap_or_else(|e| e.into_inner()).take())
    }
}

impl<'a> BeginHostConsole for SessionBeginHost<'a> {
    fn print_default_title(&mut self) {
        // 真实版面由 ConsoleBeginHost 经 BeginConsoleSink 绘制（GameBase/菜单串）；
        // headless 泵只记录一次标题请求，不伪造版面文本。
        self.lines.push("(default title)".to_string());
    }

    fn reset_style(&mut self) {}

    fn last_line_is_temporary(&self) -> bool {
        false
    }

    fn last_line_is_empty(&self) -> bool {
        false
    }

    fn delete_line(&mut self, count: usize) {
        self.lines.truncate(self.lines.len().saturating_sub(count));
    }

    fn print_temporary_line(&mut self, _text: &str) {
        // 临时行展示由壳层负责；headless 缓冲保持非临时行语义。
    }

    fn mark_generation_updated(&mut self) {}

    fn write_line(&mut self, text: &str) {
        self.lines.push(text.to_string());
    }

    fn print_error(&mut self, text: &str) {
        self.lines.push(text.to_string());
    }

    fn print_single_line(&mut self, text: &str) {
        self.lines.push(text.to_string());
    }

    fn note_wait_page_producer(&mut self, _function_key: &str) {}

    fn wait_page_producer_key(&self) -> Option<&str> {
        None
    }

    fn unload_temp_loaded_const_image_names(&mut self) {}

    fn unload_temp_loaded_graphics_image_names(&mut self) {}
}

impl<'a> BeginHostLifecycle for SessionBeginHost<'a> {
    fn on_new_game_selected(&mut self) {
        self.new_game_selected = true;
        self.events.push(SessionEvent::NewGameSelected);
    }

    fn on_new_game_started(&mut self) {
        self.new_game_started = true;
    }

    fn on_save_loaded(&mut self) {
        self.save_loaded = true;
    }

    fn on_scene_changed(&mut self) {
        self.scene_changed = true;
    }
}

impl<'a> BeginHostInput for SessionBeginHost<'a> {
    // 输入等待：从 SessionHostPorts 的共享槽取真实提交值；槽空返回 None 让状态机落
    // AwaitInput/Blocked(HostInput)，session 据此进入 WaitInput，不编造提交值。
    fn await_opening_input(&mut self) -> Option<i64> {
        self.take_begin_input()
    }

    // 无头宿主不能内联阻塞：返回 true 让状态机挂起 AwaitInput，由会话层按 AnyKey 等输入。
    fn read_any_key(&mut self) -> bool {
        true
    }

    fn await_user_com_input(&mut self) -> Option<i64> {
        self.take_begin_input()
    }

    fn await_ablup_input(&mut self) -> Option<i64> {
        self.take_begin_input()
    }
}

impl<'a> BeginHostSave for SessionBeginHost<'a> {
    // 开屏菜单 Choice(1) 且 TITLE_LOADGAME 缺失（Process.cs:2187-2190）：有 SavePort 与候选槽
    // 才接管（返回 true，exec 迁 LoadGameOpenning_Begin）；接管即把候选移为待泵外取出的请求。
    // 泵内不访问 kernel（被 KernelBeginCalls 独占），真实 LoadFrom apply 推迟到泵外一拍。
    fn begin_load_game_opening(&mut self) -> bool {
        if self.save_port.is_some() {
            if let Some(slot) = self.begin_load_slot.take() {
                self.requested_load_slot = Some(slot);
                return true;
            }
        }
        false
    }

    // 泵外一拍取走泵内实际接管的读档槽位（exec 纯状态机不 apply；会话层 drop(flow) 后读档）。
    fn take_begin_load_slot(&mut self) -> Option<i32> {
        self.requested_load_slot.take()
    }

    // 以下 16 项显式实现原来由 exec `BeginHost` 默认方法提供的无头/空壳行为，
    // 避免 trait 删除默认后静默改变会话语义；每项保持接入前等价。
    fn print_save_data_slots(&mut self, _is_save: bool) {
        // 存档槽展示属于图形壳层（ConsoleBeginHost）；headless 泵不伪造版面文本。
    }

    // 有真实 SavePort 才启用 AUTO_SAVE 腿（exec `beginAutoSave` 门控 `host.auto_save()`）；
    // 无端口时保持 false，泵不会进入 saveTo，避免空转。
    fn auto_save(&self) -> bool {
        self.save_port.is_some()
    }

    // AUTO_SAVE（槽位 99）：exec 已把存档文本预序列化进 `text`，此处直写字节端口；
    // 成功 Some(true) 放行，写失败 Some(false) 让 exec 打双行错误并等键，无端口 None 落阻断。
    fn save_to(&mut self, slot: i32, text: &str) -> Option<bool> {
        let port = self.save_port.as_mut()?;
        match port.save_slot(slot, text.as_bytes()) {
            Ok(()) => Some(true),
            Err(_) => Some(false),
        }
    }
}

impl<'a> BeginHostTrain for SessionBeginHost<'a> {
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
        true
    }
}

impl<'a> BeginHostShop for SessionBeginHost<'a> {
    fn await_shop_input(&mut self) -> Option<i64> {
        self.take_begin_input()
    }

    fn shop_host_model(&self) -> Option<&dyn ShopHostModelPort> {
        self.shop_model.map(|model| model as &dyn ShopHostModelPort)
    }
}


impl<S: FlatStmtSource> Session<S> {
    /// 构造 BeginFlow 并从 `bt` 入口有界泵 `step()`。
    ///
    /// 泵上限 32 步：正常入口链（title→openning→first、train 各 handler）在无输入面时会在
    /// 首个等待/阻塞步停下；上限仅为防御合成镜像里的异常自循环。调用方据
    /// [`BeginFlowDrive::terminal`] 的 [`BeginStepOutcome`] 决定会话状态落点。
    pub(crate) fn drive_begin_flow(&mut self, bt: BeginType, now_ms: u64) -> BeginFlowDrive {
        let mut calls = KernelBeginCalls::new(&mut self.kernel, now_ms);
        calls.set_budget(self.options.max_instructions);
        let auto_save_offset = self.options.local_utc_offset_seconds;
        let begin_input = self.host_ports.begin_input_arc();
        // 候选开屏读档槽先于 save_port_mut 可变借用复制（不可变借用在可变借用前结束）。
        let title_load_slot = self.host_ports.save_binding().map(|b| b.title_load_slot);
        let save_port = self.host_ports.save_port_mut();
        let mut host = SessionBeginHost::new(
            &mut self.events,
            Some(begin_input),
            Some(&self.shop_model),
            save_port,
        );
        if let Some(slot) = title_load_slot {
            host.set_begin_load_slot(slot);
        }
        let mut flow = BeginFlow::new(calls, host).with_auto_save_text(Box::new(move || {
            format_auto_save_text(now_ms, auto_save_offset)
        }));
        flow.select(bt, false);
        let (terminal, steps, state) = run_begin_pump(&mut flow, 2048);
        let last_outcome = flow.calls().last_outcome();
        let host_any_key = flow.host_any_key_wait();
        let memory = flow.memory_snapshot();
        let new_game_started = flow.host().new_game_started;
        let new_game_selected = flow.host().new_game_selected;
        let host_save_loaded = flow.host().save_loaded;
        let host_scene_changed = flow.host().scene_changed;
        let lines = flow.host_mut().drain_lines();
        // 泵内若经 begin_load_game_opening 接管开屏读档，此处取走槽位（泵外 apply）。
        let begin_load_slot = flow.host_mut().take_begin_load_slot();
        // 跨 tick 恢复描述：宿主输入等待（AwaitInput）或本轮成功调用过内核目标（last_outcome，
        // 其是否挂起由 apply_begin_drive 按 ExtendedYield 决定保留/清除）。缺失目标的
        // Blocked/Failed 且无内核调用不持久化，避免下次 tick 对同一缺失分支无限重建。
        let resume =
            if last_outcome.is_some() || matches!(terminal.outcome, BeginStepOutcome::AwaitInput) {
                Some(BeginFlowResume {
                    bt,
                    state,
                    calls: flow.calls().snapshot(),
                    host_new_game_selected: new_game_selected,
                    host_new_game_started: new_game_started,
                    host_save_loaded,
                    host_scene_changed,
                    host_any_key,
                    memory,
                })
            } else {
                None
            };
        // 释放对 self.kernel/self.events 的借用后再写 HostConsole。
        drop(flow);
        // 宿主系统行落到真实 HostConsole（事件驱动泵的输出出口；生产 ConsoleBeginHost
        // 经 BeginConsoleSink 写同一控制台）。
        for line in &lines {
            self.host_mut().console_mut().push_line_str(line);
        }
        // 泵外一拍：exec 状态机不持 SavePort/kernel，泵内 host 仅记录开屏读档请求；
        // drop(flow) 释放 &mut KernelExec 后在此经共享 binding 编排完成 LoadFrom apply，
        // 成功再经 exec LoadData 三态补跑 SYSTEM_LOADEND/EVENTLOAD 回调（r21）。
        let load_drive = self.apply_begin_flow_load(begin_load_slot, now_ms);
        let mut drive = BeginFlowDrive {
            terminal,
            steps,
            lines,
            last_outcome,
            new_game_started,
            new_game_selected,
            resume,
        };
        if let Some(load_drive) = load_drive {
            merge_load_data_drive(&mut drive, load_drive);
        }
        drive
    }

    /// W28-L4 r8：从 [`BeginFlowResume`] 显式重建 BeginFlow 并续泵（跨 tick 宿主输入恢复）。
    ///
    /// 重建顺序：新 `KernelBeginCalls` → restore 影子标量；新 `SessionBeginHost` → 恢复一次性
    /// 通知位；`BeginFlow::select` 重建入口后 `enter_state` 跳回挂起 handler。返回 `None` 表示
    /// 当前无挂起描述。泵后仍 AwaitInput 则写回新描述，否则清空（`take` 已取走旧描述）。
    pub(crate) fn resume_begin_flow(&mut self, now_ms: u64) -> Option<BeginFlowDrive> {
        let resume = self.begin_resume.take()?;
        let mut calls = KernelBeginCalls::new(&mut self.kernel, now_ms);
        calls.set_budget(self.options.max_instructions);
        let auto_save_offset = self.options.local_utc_offset_seconds;
        calls.restore(resume.calls);
        // 快照里的 last_outcome 是上一泵的内核 yield（已消费）；新泵从空读数开始，避免
        // apply_begin_drive 把陈旧 BudgetExhausted 误当本泵 yield 而落 Running。
        calls.reset_last_outcome();
        let begin_input = self.host_ports.begin_input_arc();
        // 候选开屏读档槽先于 save_port_mut 可变借用复制（与 drive_begin_flow 同构）。
        let title_load_slot = self.host_ports.save_binding().map(|b| b.title_load_slot);
        let save_port = self.host_ports.save_port_mut();
        let mut host = SessionBeginHost::new(
            &mut self.events,
            Some(begin_input),
            Some(&self.shop_model),
            save_port,
        );
        if let Some(slot) = title_load_slot {
            host.set_begin_load_slot(slot);
        }
        host.new_game_selected = resume.host_new_game_selected;
        host.new_game_started = resume.host_new_game_started;
        host.save_loaded = resume.host_save_loaded;
        host.scene_changed = resume.host_scene_changed;
        let mut flow = BeginFlow::new(calls, host).with_auto_save_text(Box::new(move || {
            format_auto_save_text(now_ms, auto_save_offset)
        }));
        flow.select(resume.bt, false);
        flow.restore_memory(resume.memory);
        flow.enter_state(resume.state);
        let (terminal, steps, state) = run_begin_pump(&mut flow, 2048);
        let last_outcome = flow.calls().last_outcome();
        // 链 A：内核仍挂起在脚本 WAIT_INPUT（子菜单 INPUT 等），或链 B：停在宿主 await。
        // 两种都要保留跨 tick 恢复描述；内核同步 Returned（无等待）才清除，避免下次 Returned
        // 重复重入。与 `drive_begin_flow` 的 resume 口径对齐（r22）。
        let kernel_wait = flow.calls().is_awaiting();
        let host_wait = matches!(terminal.outcome, BeginStepOutcome::AwaitInput);
        let host_any_key = flow.host_any_key_wait();
        let memory = flow.memory_snapshot();
        let new_game_started = flow.host().new_game_started;
        let new_game_selected = flow.host().new_game_selected;
        let host_save_loaded = flow.host().save_loaded;
        let host_scene_changed = flow.host().scene_changed;
        let lines = flow.host_mut().drain_lines();
        // 续泵可能在 step_openning 经 begin_load_game_opening 接管开屏读档，取走槽位泵外 apply。
        let begin_load_slot = flow.host_mut().take_begin_load_slot();
        let next_resume = if host_wait || kernel_wait {
            Some(BeginFlowResume {
                bt: resume.bt,
                state,
                calls: flow.calls().snapshot(),
                host_new_game_selected: new_game_selected,
                host_new_game_started: new_game_started,
                host_save_loaded,
                host_scene_changed,
                host_any_key,
                memory,
            })
        } else {
            None
        };
        drop(flow);
        for line in &lines {
            self.host_mut().console_mut().push_line_str(line);
        }
        self.begin_resume = next_resume.clone();
        // 泵外一拍真实 apply（与 drive_begin_flow 同构）；Blocked 终态 next_resume=None，
        // apply 成功再清一次 begin_resume 幂等；成功后接 LoadData 三态回调泵（r21）。
        let load_drive = self.apply_begin_flow_load(begin_load_slot, now_ms);
        let mut drive = BeginFlowDrive {
            terminal,
            steps,
            lines,
            last_outcome,
            new_game_started,
            new_game_selected,
            resume: next_resume,
        };
        if let Some(load_drive) = load_drive {
            merge_load_data_drive(&mut drive, load_drive);
        }
        Some(drive)
    }

    /// W28-L4 r8：把一次 BeginFlow 泵读数统一落到会话状态机（w26 首泵与跨 tick 恢复共用，
    /// 铁律 11：同一等待/返回语义只落一处）。
    ///
    /// - 泵内有内核 yield：交既有 `finish_extended`（OP_WAIT_INPUT/WaitMachine 链 A）；
    /// - 宿主输入等待（无内核 yield）：进 `WaitInput(Input)` 并保存恢复描述（链 B）；
    /// - 其余终态：回 Title 空闲并清恢复描述，不伪造 Finished。
    pub(crate) fn apply_begin_drive(
        &mut self,
        drive: BeginFlowDrive,
    ) -> Result<TickReport, super::SessionError> {
        // 链 B 优先：BeginFlow 停在宿主输入等待（SHOP/TRAIN 菜单 host await，
        // blocker=HostInput）时，即使本轮内核帧已经 Returned（`last_outcome` 是 Some），
        // 也必须进 `WaitInput` 并持久化恢复描述。C# `endCallShowShop` 在 SHOW_SHOP 返回后
        // 只 `setWaitInput()` 落到 `Shop_WaitInput`（Process.cs:2603-2607），顶层返回 ≠ 会话终止；
        // 若让内核 Returned 抢先落成 Finished，主菜单看得见、喂不进（Kotlin BeginFlow.kt:1948-1963）。
        if matches!(drive.terminal.outcome, BeginStepOutcome::AwaitInput) {
            // 链 B host await 上若带着本泵内核调用的 yield（USERSHOP/EVENTBUY 等），其
            // 已执行指令数同样要累加到会话总账；否则 host await 分支把 last_outcome 整个
            // 丢掉，`total_executed` 在菜单回合原地不动（与链 A finish_extended 同口径）。
            if let Some(outcome) = &drive.last_outcome {
                self.total_executed += outcome.executed;
            }
            // 链 B 宿主菜单等待是宿主对话框状态，不是控制台 `WAIT_INPUT`：进入菜单前遗留的
            // 控制台等待（链 A 挂起时喂入 WaitMachine 的 prompt）与积压在 `inputs` 的陈旧事件
            // 在此必须一并释放。否则下一拍 `tick_wait_input` 会拿陈旧事件喂上一个 console prompt，
            // 在已 Returned/Idle 的内核帧上调 `resume_with`/`resume_timeout`，命中 `NotInCall`。
            // C# `Process.cs:2609-2640` 的 `Shop_WaitInput` 是宿主侧菜单状态，不挂控制台等待；
            // 进入对话框即丢弃尚未消费的控制台缓冲按键。
            self.wait_machine.cancel();
            self.inputs.clear();
            self.host_input_await = true;
            let wait_line = self.wait_gen as i64;
            self.host_mut()
                .console_mut()
                .advance_button_generation(true, wait_line);
            self.set_wait(Some(WaitKind::Input));
            self.set_state(SessionState::WaitInput);
            self.begin_resume = drive.resume;
            return Ok(self.idle_report());
        }
        if let Some(outcome) = drive.last_outcome {
            let ext = self.extended_of_step(outcome);
            // 内核挂起是链 A 控制台等待：解除链 B 宿主等待标记，控制台机器重新接管。
            self.host_input_await = false;
            // 仅内核挂起等待（链 A）时保留 BeginFlow 恢复描述，待 kernel Returned 后重入；
            // 同步 Returned 且泵已完全结束（无宿主等待）时清除描述避免下次重复重入。
            self.begin_resume = match ext {
                ExtendedYield::AwaitingInput { .. } | ExtendedYield::AwaitingTime { .. } => {
                    drive.resume
                }
                _ => None,
            };
            return self.finish_extended(ext);
        }
        self.set_wait(None);
        self.wait_machine.cancel();
        self.host_input_await = false;
        self.set_state(SessionState::Title);
        self.begin_resume = None;
        Ok(self.idle_report())
    }

    /// W28-L4 r20：BeginFlow 泵外一拍执行开屏读档 apply（解决 `KernelBeginCalls` 独占
    /// `&mut KernelExec`、泵内 `SessionBeginHost` 回调无法访问 kernel 的借用冲突）。
    ///
    /// 泵内 host 仅经 [`BeginHostSave::begin_load_game_opening`] 记录槽位并让 exec 迁
    /// `LoadGameOpenning_Begin`；泵结束 `drop(flow)` 释放 kernel/events 借用后，本方法经共享
    /// [`Session::load_from_save_binding`] 走 SaveBridge 门控/变量 apply（对位 C#
    /// `Process.cs:2950-2956` 的 `vEvaluator.LoadFrom`）。r21 起 apply 成功后不直接落 Title，
    /// 而是经 [`Session::drive_load_data_callbacks`] 补跑 exec LoadData 三态（SYSTEM_LOADEND/
    /// EVENTLOAD 脚本回调，C# `Process.cs:2660-2683`），返回三态泵读数交外层
    /// [`Session::apply_begin_drive`] 统一落点（铁律 11）；apply 失败返回 `None`，错误已落
    /// 控制台，外层用首泵 Blocked 读数落 Title，不锁死、不伪造成功。
    fn apply_begin_flow_load(&mut self, slot: Option<i32>, now_ms: u64) -> Option<BeginFlowDrive> {
        let Some(slot) = slot else {
            return None;
        };
        match self.load_from_save_binding(slot) {
            Ok(_) => {
                self.set_wait(None);
                self.wait_machine.cancel();
                self.fault = None;
                self.begin_resume = None;
                Some(self.drive_load_data_callbacks(now_ms))
            }
            Err(_) => {
                // 读档失败不锁死：错误已由共享编排落控制台；apply_begin_drive 随后落 Title。
                None
            }
        }
    }

    /// W28-L4 r21：泵外 apply 成功后，经 exec LoadData 三态补跑 SYSTEM_LOADEND/EVENTLOAD
    /// 脚本回调（对位 C# `Process.cs:2660-2667` beginDataLoaded→SYSTEM_LOADEND、
    /// `Process.cs:2669-2678` endSystemLoad→EVENTLOAD、`Process.cs:2680-2683` endEventLoad→
    /// endAutoSave；Kotlin `BeginFlow.kt:2133-2184`）。
    ///
    /// 第二泵从 `LoadDataDataLoaded` 进入，有界 3 步（data_loaded→system_load→event_load）：
    /// 缺脚本时 exec 三态以 NotCalled 连续推进（缺 SYSTEM_LOADEND/EVENTLOAD 不阻断，
    /// `BeginFlow.kt:2133-2184`），第三步 `end_auto_save` 在 `is_begun()==false` 时迁
    /// `ShopCallShowShop`（`w25_l1_begin_flow.rs:1620-1633`），本泵在 3 步处停止、不进入商店链。
    /// 脚本挂起（AwaitInput/Blocked/Failed）由泵提前停，交外层 `apply_begin_drive` 链 A/B 落点。
    /// 三态泵不构造跨 tick resume：同步快乐路径/缺脚本由外层落 Title；SYSTEM_LOADEND/EVENTLOAD
    /// 脚本内 WAIT_INPUT 的跨 tick 恢复描述待链 A 完整接线（见交付 TODO）。
    fn drive_load_data_callbacks(&mut self, now_ms: u64) -> BeginFlowDrive {
        self.drive_load_data_callbacks_steps(now_ms, 3)
    }

    /// 游戏内脚本 `LOADDATA` 成功后的读档交接（Process.cs:1860-1861）：
    /// 清函数栈由 exec 的 `Action::LoadData` 完成，本方法驱动
    /// `LoadDataDataLoaded → SYSTEM_LOADEND → EVENTLOAD → SHOW_SHOP → Shop_WaitInput`。
    /// 真实游戏 SHOW_SHOP 正常 RETURN 后还需再走一拍 `step_shop_show` 落宿主等待，
    /// 故上界放宽到 32 步；任何 AwaitInput/Blocked/Failed/内核挂起会提前停泵。
    pub(crate) fn handle_load_data_handoff(&mut self, now_ms: u64) -> Result<TickReport, SessionError> {
        self.clock_ms = now_ms;
        self.inputs.clear();
        self.wait_machine.cancel();
        self.set_wait(None);
        self.fault = None;
        self.begin_resume = None;
        self.host_input_await = false;
        self.host_ports.take_begin_input();
        let drive = self.drive_load_data_callbacks_steps(now_ms, 32);
        self.apply_begin_drive(drive)
    }

    fn drive_load_data_callbacks_steps(&mut self, now_ms: u64, max_steps: usize) -> BeginFlowDrive {
        let mut calls = KernelBeginCalls::new(&mut self.kernel, now_ms);
        calls.set_budget(self.options.max_instructions);
        let auto_save_offset = self.options.local_utc_offset_seconds;
        let begin_input = self.host_ports.begin_input_arc();
        let save_port = self.host_ports.save_port_mut();
        let host = SessionBeginHost::new(
            &mut self.events,
            Some(begin_input),
            Some(&self.shop_model),
            save_port,
        );
        let mut flow = BeginFlow::new(calls, host).with_auto_save_text(Box::new(move || {
            format_auto_save_text(now_ms, auto_save_offset)
        }));
        // 不调 select：三态 handler 不依赖 BeginType；enter_state 直接置 LoadDataDataLoaded，
        // 与 exec 三态测试（w25_l1_begin_flow.rs:2423-2439）同构，is_begun=false 使 end_auto_save
        // 走终态分支而非 Continue 空转。
        flow.enter_state(SystemStateCode::LoadDataDataLoaded);
        let (terminal, steps, state) = run_begin_pump(&mut flow, max_steps);
        let last_outcome = flow.calls().last_outcome();
        let calls_snapshot = flow.calls().snapshot();
        let kernel_wait = flow.calls().is_awaiting();
        let new_game_started = flow.host().new_game_started;
        let new_game_selected = flow.host().new_game_selected;
        let host_save_loaded = flow.host().save_loaded;
        let host_scene_changed = flow.host().scene_changed;
        let host_any_key = flow.host_any_key_wait();
        let memory = flow.memory_snapshot();
        let lines = flow.host_mut().drain_lines();
        let host_wait = matches!(terminal.outcome, BeginStepOutcome::AwaitInput);
        drop(flow);
        for line in &lines {
            self.host_mut().console_mut().push_line_str(line);
        }
        // r22：SYSTEM_LOADEND/EVENTLOAD 脚本内 WAIT_INPUT（链 A）或宿主 await_*（链 B）挂起时，
        // 落 owned 恢复描述交外层 apply_begin_drive 保留 begin_resume；跨 tick 经 resume_begin_flow
        // 从 LoadData* 态续泵（链 A 由 submit_input/tick 驱动 kernel Returned，链 B 由 submit_begin_input）。
        // 同步快乐路径/缺脚本 resume=None，外层落 Title。
        let resume = if kernel_wait || host_wait {
            Some(BeginFlowResume {
                bt: BeginType::Title,
                state,
                calls: calls_snapshot,
                host_new_game_selected: new_game_selected,
                host_new_game_started: new_game_started,
                host_save_loaded,
                host_scene_changed,
                host_any_key,
                memory,
            })
        } else {
            None
        };
        BeginFlowDrive {
            terminal,
            steps,
            lines,
            last_outcome,
            new_game_started,
            new_game_selected,
            resume,
        }
    }

    /// 向 BeginFlow 宿主输入槽投喂一次整数提交（标题菜单/指令/ABLUP/商店）。
    ///
    /// 泵运行期间 `SessionBeginHost::await_*` 取走该值；槽空时状态机诚实落等待/阻塞。
    /// 若 BeginFlow 正挂在宿主输入等待（链 B 跨 tick 描述），投喂后立即重建泵续跑；
    /// 内核 OP_WAIT_INPUT 链（链 A）走 `submit_input`/`tick_wait_input`，不经此口。
    pub fn submit_begin_input(&mut self, value: i64) {
        self.host_ports.set_begin_input(value);
        if self.begin_resume.is_some() && self.state() == SessionState::WaitInput {
            // 原版系统输入交付同样回显一行（EmueraConsole.cs:1281-1283 / echoTextFor）。
            self.kernel.echo_host_input_line(&value.to_string());
            let now = self.clock_ms;
            if let Some(drive) = self.resume_begin_flow(now) {
                let _ = self.apply_begin_drive(drive);
            }
        }
    }

    /// 链 B 宿主 `read_any_key` 等待确认：不占用 begin_input 槽（避免污染后续 await_*），
    /// 只回显并重建泵续跑。
    pub(super) fn submit_begin_any_key(&mut self, echo: &str) {
        if self.begin_resume.is_none() || self.state() != SessionState::WaitInput {
            return;
        }
        self.kernel.echo_host_input_line(echo);
        let now = self.clock_ms;
        if let Some(drive) = self.resume_begin_flow(now) {
            let _ = self.apply_begin_drive(drive);
        }
    }
}

/// 有界泵 `BeginFlow::step()` 到首个停步（AwaitInput/Blocked/Failed）或 `max_steps` 上限。
/// 自动存档 `SAVEDATA_TEXT`：用本次泵的 session 时钟 `now_ms` 按本地时区格式化。
///
/// `utc_offset_seconds` 显式给出时用固定偏移（含非整小时区）；否则由 jiff 系统时区对
/// 该时间戳求当地偏移（自动处理夏令时）。极端越界时间戳回退 Unix epoch，生产时钟不受影响。
pub(crate) fn format_auto_save_text(now_ms: u64, utc_offset_seconds: Option<i32>) -> String {
    let ts = i64::try_from(now_ms)
        .ok()
        .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    let tz = match utc_offset_seconds {
        Some(seconds) => jiff::tz::Offset::from_seconds(seconds)
            .map(jiff::tz::TimeZone::fixed)
            .unwrap_or(jiff::tz::TimeZone::UTC),
        None => jiff::tz::TimeZone::system(),
    };
    let z = ts.to_zoned_datetime(tz);
    format!(
        "{:04}/{:02}/{:02} {:02}:{:02}:{:02} ",
        z.year(),
        z.month(),
        z.day(),
        z.hour(),
        z.minute(),
        z.second()
    )
}

fn run_begin_pump<C: BeginCallPort, H: BeginHost>(
    flow: &mut BeginFlow<C, H>,
    max_steps: usize,
) -> (StateStep, Vec<StateStep>, SystemStateCode) {
    let mut steps = Vec::new();
    let mut terminal: Option<StateStep> = None;
    for _ in 0..max_steps {
        let step = flow.step();
        let stops = matches!(
            step.outcome,
            BeginStepOutcome::AwaitInput | BeginStepOutcome::Blocked | BeginStepOutcome::Failed
        );
        steps.push(step.clone());
        // 内核脚本挂起（WAIT_INPUT/WAIT_TIME）当拍停泵：后续 handler 在 kernel InCall 时
        // 只会得到相位忙 false，硬推会越过挂起态；恢复由 apply_begin_drive 链 A 经
        // begin_resume 跨 tick 重建（r22）。
        let kernel_wait = flow.calls().is_awaiting();
        if stops || kernel_wait {
            terminal = Some(step);
            break;
        }
    }
    let state = flow.state();
    let terminal = terminal.unwrap_or_else(|| {
        steps.last().cloned().unwrap_or_else(|| StateStep {
            from: state,
            handler: "(empty)".to_string(),
            to: state,
            outcome: BeginStepOutcome::Blocked,
            called_function: None,
            blocker: None,
            evidence: "drive_begin_flow: no step produced".to_string(),
        })
    });
    (terminal, steps, state)
}

/// W28-L4 r21：把泵外 apply 成功后的 LoadData 三态泵读数合并进首泵 drive（drive/resume 共用，
/// 铁律 11：合并语义只落一处）。步骤/系统行拼接保留完整事件流；终态步、最近内核 yield 与
/// 跨 tick 恢复以三态泵为准（读档回调是开屏读档后的最终相位）；宿主一次性通知位取或。
fn merge_load_data_drive(base: &mut BeginFlowDrive, load: BeginFlowDrive) {
    base.steps.extend(load.steps);
    base.lines.extend(load.lines);
    base.terminal = load.terminal;
    base.last_outcome = load.last_outcome;
    base.resume = load.resume;
    base.new_game_started |= load.new_game_started;
    base.new_game_selected |= load.new_game_selected;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SessionOptions, SessionState};
    use rusera_vm_exec::{
        BeginStepOutcome, BeginType, BlockerKind, FlatImage, FlowBlocker, FuncMeta,
        KernelBeginCallsSnapshot, ProgramBuilder, Site, StateStep, StepOutcome, SystemStateCode,
        YieldKind, NO_EXPR, OP_BEGIN, OP_PRINT, OP_RETURN, OP_WAIT_INPUT,
    };

    fn meta(name: &str, entry: u32, end: u32) -> FuncMeta {
        FuncMeta {
            name: name.to_string(),
            entry,
            end,
            local_int: 0,
            local_str: 0,
            arg_int: 0,
            arg_str: 0,
            int_required: 0,
            str_required: 0,
            int_defaults: Vec::new(),
            str_defaults: Vec::new(),
        }
    }

    #[test]
    fn auto_save_text_uses_session_now_and_local_offset_not_utc() {
        // 固定 UTC 2026-01-01 00:30:00：东八区已跨到 08:30，西五区仍在 2025-12-31。
        let fixed_ms = 1_767_227_400_000u64;
        assert_eq!(
            format_auto_save_text(fixed_ms, Some(8 * 3600)),
            "2026/01/01 08:30:00 ",
            "UTC+8 必须用 session now 加本地偏移"
        );
        assert_eq!(
            format_auto_save_text(fixed_ms, Some(-5 * 3600)),
            "2025/12/31 19:30:00 ",
            "西五区跨日回退"
        );
        assert_eq!(
            format_auto_save_text(fixed_ms, Some(5 * 3600 + 45 * 60)),
            "2026/01/01 06:15:00 ",
            "非整小时时区偏移"
        );
        assert_ne!(
            format_auto_save_text(fixed_ms, Some(8 * 3600)),
            "2026/01/01 00:30:00 ",
            "不得回落 UTC 墙钟"
        );
    }

    #[test]
    fn auto_save_text_changes_with_injected_session_clock() {
        // 同一本地时区不同 session now：横跨 UTC 日界时档名日期/时间必须随 now 改变。
        let before = format_auto_save_text(1_782_948_600_000, Some(8 * 3600));
        let after = format_auto_save_text(1_782_949_200_000, Some(8 * 3600));
        assert_eq!(before, "2026/07/02 07:30:00 ");
        assert_eq!(after, "2026/07/02 07:40:00 ");
        assert_ne!(before, after);
    }

    #[test]
    fn session_begin_host_exposes_injected_shop_model_to_begin_host_port() {
        // 生产三处 BeginFlow 均构造 SessionBeginHost 并传 Some(&self.shop_model)，
        // 不经无模型的 ConsoleBeginHost；这里断言其 BeginHost 端口与 exec 转发一致。
        let model = SessionShopModel::default();
        model.seed_item(0, "item", 10, 2);
        model.set_money(25);
        let mut events = Vec::new();
        {
            let host = SessionBeginHost::new(&mut events, None, Some(&model), None);
            let port =
                BeginHostShop::shop_host_model(&host).expect("session host must expose shop model");
            assert_eq!(port.max_shop_item(), 1);
            assert!(port.item_sales(0));
            assert!(port.buy_item(0));
            port.write_result(42);
        }
        assert_eq!(model.money(), 15);
        assert_eq!(model.stock(0), Some(1));
        assert_eq!(model.last_result(), 42);

        let mut events_without_model = Vec::new();
        let host_without = SessionBeginHost::new(&mut events_without_model, None, None, None);
        assert!(BeginHostShop::shop_host_model(&host_without).is_none());
    }

    /// MAIN 发 `BEGIN TRAIN`，但镜像里没有 EVENTTRAIN（force=false 缺失分支）。
    fn build_begin_train_missing() -> FlatImage {
        let mut b = ProgramBuilder::new();
        let tag = b.str_const("TRAIN");
        b.add_stmt(OP_BEGIN, Site::Begin { expr: tag });
        b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
        b.add_func(meta("MAIN", 0, 2));
        b.finish().expect("valid image")
    }

    #[test]
    fn missing_force_false_entry_pumps_beginflow_instead_of_fake_finished() {
        let mut s = Session::from_image(
            build_begin_train_missing(),
            SessionOptions {
                entry: "MAIN".to_string(),
                max_instructions: 100_000,
                ..SessionOptions::default()
            },
        )
        .expect("BEGIN TRAIN 缺失目标不再报错");

        // r6 前：缺失分支伪造 Finished；现在经 BeginFlow 泵推进到训练指令等待
        // （EVENTTRAIN 缺失不阻断，仍按 endCallShowStatus→COM_ABLE→SHOW_USERCOM 落等待）。
        assert_eq!(s.state(), SessionState::WaitInput);
        assert!(
            s.begin_resume.is_some(),
            "宿主指令等待应保留 BeginFlow 恢复描述"
        );
        assert!(
            s.fault().is_none(),
            "headless 泵不应锁存错误: {:?}",
            s.fault()
        );
        let events = s.take_events();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, SessionEvent::Finished { .. })),
            "缺失入口不得伪造 Finished: {events:?}"
        );
    }

    #[test]
    fn session_begin_host_awaits_consume_shared_input_slot() {
        let slot = Arc::new(Mutex::new(Some(7_i64)));
        let mut events = Vec::new();
        let mut host = SessionBeginHost::new(&mut events, Some(slot.clone()), None, None);
        // 四个等待口共用同一真实输入槽：取走即空，不编造第二次提交。
        assert_eq!(host.await_shop_input(), Some(7));
        assert!(host.await_shop_input().is_none());
        *slot.lock().expect("lock") = Some(3);
        assert_eq!(host.await_user_com_input(), Some(3));
        assert!(host.await_opening_input().is_none());
        assert!(host.await_ablup_input().is_none());
    }

    /// 测试用内存 SavePort：`written` 记录 AUTO_SAVE 直写字节；`slots` 支持 SaveBridge
    /// save_slot/load_slot 往返（供 r20 泵外读档定向测试）。
    struct MemSavePort {
        written: Arc<Mutex<Vec<(i32, Vec<u8>)>>>,
        slots: Arc<Mutex<std::collections::BTreeMap<i32, Vec<u8>>>>,
    }
    impl SavePort for MemSavePort {
        fn save_slot(
            &mut self,
            slot: i32,
            payload: &[u8],
        ) -> Result<(), rusera_vm_ports::save::SavePortError> {
            self.written
                .lock()
                .expect("written lock")
                .push((slot, payload.to_vec()));
            self.slots
                .lock()
                .expect("slots lock")
                .insert(slot, payload.to_vec());
            Ok(())
        }
        fn load_slot(
            &mut self,
            slot: i32,
        ) -> Result<Option<Vec<u8>>, rusera_vm_ports::save::SavePortError> {
            Ok(self.slots.lock().expect("slots lock").get(&slot).cloned())
        }
        fn list_slots(
            &mut self,
        ) -> Result<Vec<rusera_vm_ports::save::SaveSlot>, rusera_vm_ports::save::SavePortError>
        {
            Ok(Vec::new())
        }
        fn exists(&mut self, slot: i32) -> Result<bool, rusera_vm_ports::save::SavePortError> {
            Ok(self.slots.lock().expect("slots lock").contains_key(&slot))
        }
        fn delete(&mut self, _slot: i32) -> Result<bool, rusera_vm_ports::save::SavePortError> {
            Ok(false)
        }
        fn text_save(&mut self, _text: &str) -> Result<(), rusera_vm_ports::save::SavePortError> {
            Ok(())
        }
        fn text_load(&mut self) -> Result<Option<String>, rusera_vm_ports::save::SavePortError> {
            Ok(None)
        }
    }

    #[test]
    fn session_begin_host_save_to_writes_port_and_auto_save_gates_on_port() {
        let mut events = Vec::new();
        // 无端口：save_to 诚实 None，auto_save 关闭（不伪造自动存档）。
        let mut host = SessionBeginHost::new(&mut events, None, None, None);
        assert!(!host.auto_save());
        assert_eq!(host.save_to(99, "auto"), None);

        // 有端口：save_to 直写字节并返回 Some(true)，auto_save 启用。
        let written = Arc::new(Mutex::new(Vec::new()));
        let port = MemSavePort {
            written: written.clone(),
            slots: Arc::new(Mutex::new(std::collections::BTreeMap::new())),
        };
        let mut boxed: Box<dyn SavePort> = Box::new(port);
        let mut host = SessionBeginHost::new(&mut events, None, None, Some(&mut boxed));
        assert!(host.auto_save());
        assert_eq!(host.save_to(99, "savedata-text"), Some(true));
        assert_eq!(
            *written.lock().expect("written lock"),
            vec![(99, b"savedata-text".to_vec())]
        );
    }

    #[test]
    fn session_submit_begin_input_feeds_host_ports_slot() {
        let mut s = Session::from_image(
            build_begin_train_missing(),
            SessionOptions {
                entry: "MAIN".to_string(),
                max_instructions: 100_000,
                ..SessionOptions::default()
            },
        )
        .expect("session");
        assert_eq!(s.state(), SessionState::WaitInput);
        // 提交值先落共享槽；因 BeginFlow 正挂宿主输入等待，submit 立即续泵并消费该槽。
        s.submit_begin_input(11);
        assert!(s.session_ports_mut().take_begin_input().is_none());
    }

    /// 链 B 回归：BeginFlow 停在宿主输入等待（SHOP 菜单 host await）时，即使本轮内核帧已经
    /// Returned（`last_outcome` 是 Some），也必须落 `WaitInput` 并保留恢复描述；不能被内核
    /// Returned 抢先落成 Finished（主菜单看得见、喂不进，C# `Process.cs:2603-2607`）。
    #[test]
    fn chain_b_host_await_keeps_wait_when_kernel_frame_returned() {
        let mut s = Session::from_image(
            build_begin_train_missing(),
            SessionOptions {
                entry: "MAIN".to_string(),
                max_instructions: 100_000,
                ..SessionOptions::default()
            },
        )
        .expect("session");

        let resume = Some(BeginFlowResume {
            bt: BeginType::Shop,
            state: SystemStateCode::ShopWaitInput,
            calls: KernelBeginCallsSnapshot::default(),
            host_new_game_selected: false,
            host_new_game_started: false,
            host_save_loaded: false,
            host_scene_changed: false,
            host_any_key: false,
            memory: BeginFlowMemory::default(),
        });
        let terminal = StateStep {
            from: SystemStateCode::ShopBegin,
            handler: "endCallShowShop".to_string(),
            to: SystemStateCode::ShopWaitInput,
            outcome: BeginStepOutcome::AwaitInput,
            called_function: Some("SHOW_SHOP".to_string()),
            blocker: Some(FlowBlocker {
                kind: BlockerKind::HostInput,
                function: None,
                file: None,
                line: -1,
                pc: -1,
                message: "商店菜单已显示，等待选择".to_string(),
                evidence: "Process.cs:2603-2607".to_string(),
            }),
            evidence: "Process.cs:2603-2607".to_string(),
        };
        // 本轮内核 SHOW_SHOP 帧已 Returned（last_outcome=Some），但 BeginFlow 终态是 host AwaitInput。
        let kernel_returned = StepOutcome {
            kind: YieldKind::Returned {
                has_value: false,
                int: 0,
            },
            executed: 1,
            console_seq: 0,
        };
        let drive = BeginFlowDrive {
            terminal,
            steps: Vec::new(),
            lines: Vec::new(),
            last_outcome: Some(kernel_returned),
            new_game_started: false,
            new_game_selected: false,
            resume: resume.clone(),
        };

        // 进入菜单前遗留一个链 A 控制台等待与一条积压事件，apply 时必须一并释放。
        s.wait_machine
            .enter(rusera_vm_input::wait::WaitState::AnyKey, 0);
        s.inputs
            .push(crate::input::InputEvent::Line("9".to_string()));

        let _ = s.apply_begin_drive(drive).expect("apply_begin_drive");
        assert_eq!(
            s.state(),
            SessionState::WaitInput,
            "链 B host await 不得被内核 Returned 落成 Finished"
        );
        assert_eq!(s.waiting(), Some(WaitKind::Input));
        assert!(
            s.begin_resume().is_some(),
            "host await 必须保留跨 tick 恢复描述，投喂后重入 BeginFlow"
        );
        assert!(
            s.host_input_await,
            "链 B host await 必须标记为宿主对话框等待，控制台机器/队列不接管"
        );
        assert!(
            !s.wait_machine.is_waiting(),
            "进入 host 菜单必须取消上一个链 A 控制台等待"
        );
        assert!(
            s.inputs.is_empty(),
            "进入 host 菜单必须丢弃进入前积压的控制台事件"
        );
        // 空提交 / 无法解析成菜单编号的事件不进控制台队列，保持 host 等待。
        s.submit_input(crate::input::InputEvent::Line(String::new()));
        assert!(s.inputs.is_empty());
    }

    #[test]
    fn resume_begin_flow_reconstructs_from_owned_descriptor() {
        let mut s = Session::from_image(
            build_begin_train_missing(),
            SessionOptions {
                entry: "MAIN".to_string(),
                max_instructions: 100_000,
                ..SessionOptions::default()
            },
        )
        .expect("session");
        let resume = BeginFlowResume {
            bt: BeginType::Train,
            state: SystemStateCode::TrainBegin,
            calls: KernelBeginCallsSnapshot::default(),
            host_new_game_selected: false,
            host_new_game_started: false,
            host_save_loaded: false,
            host_scene_changed: false,
            host_any_key: false,
            memory: BeginFlowMemory::default(),
        };
        s.set_begin_resume(Some(resume));
        let drive = s
            .resume_begin_flow(0)
            .expect("resume pump produces a drive");
        assert!(!drive.steps.is_empty(), "重建后应真实泵出状态步");
        assert_eq!(
            drive.steps[0].from,
            SystemStateCode::TrainBegin,
            "enter_state 应跳回挂起 handler 态"
        );
    }

    #[test]
    fn begin_flow_opening_load_applies_save_outside_pump() {
        // r20：脚本 BEGIN TITLE 泵链在开屏 Choice(1) 且 TITLE_LOADGAME 缺失时，
        // 经 SessionBeginHost.begin_load_game_opening 记录槽位；泵外一拍由会话层
        // load_from_save_binding 真实 apply（解决 KernelBeginCalls 独占 &mut kernel 的借用冲突）。
        let mut s = Session::from_image(
            build_begin_train_missing(),
            SessionOptions {
                entry: "MAIN".to_string(),
                max_instructions: 100_000,
                ..SessionOptions::default()
            },
        )
        .expect("session");

        // 内存端口：先存 RESULT=4242，再漂移到 9999。
        let mut mem = MemSavePort {
            written: Arc::new(Mutex::new(Vec::new())),
            slots: Arc::new(Mutex::new(std::collections::BTreeMap::new())),
        };
        let game_base =
            rusera_vm_save::GameBaseData::new(12345, 261116).with_version_defined(Some(true));
        let meta = rusera_vm_save::bridge::SaveMeta {
            unique_code: 12345,
            script_version: 261116,
            description: "w28-l4-r20-begin-flow".to_string(),
        };
        s.kernel_mut()
            .system_store_mut()
            .write_int("RESULT", &[0], 4242)
            .expect("write RESULT");
        s.save_to_slot_with_kernel(
            7,
            &mut mem,
            None,
            &game_base,
            meta,
            &rusera_vm_save::bridge::BridgeOptions::default(),
            false,
        )
        .expect("save to memory slot");
        s.kernel_mut()
            .system_store_mut()
            .write_int("RESULT", &[0], 9999)
            .expect("drift RESULT");

        // 绑定内存端口到标题读档槽 7（text_read_options=None 走 save crate 默认读侧）。
        s.set_save_binding(Some(crate::session_ports::SessionSaveBinding {
            port: Box::new(mem),
            title_load_slot: 7,
            game_base: game_base.clone(),
            text_read_options: None,
        }));

        // 首泵：TITLE 入口 step_title 消费 Choice(1) 后停 AwaitInput，留跨 tick resume。
        s.session_ports_mut().set_begin_input(1);
        let first = s.drive_begin_flow(BeginType::Title, 0);
        assert!(
            first.resume.is_some(),
            "title 消费菜单输入后应留 resume: {:?}",
            first.terminal
        );
        s.set_begin_resume(first.resume);

        // 续泵：enter_state(Openning) → Choice(1) → begin_load_game_opening 接管 →
        // 泵外 drop(flow) 后经 SaveBridge 真实读档 apply。
        let second = s.resume_begin_flow(0).expect("resume pump");
        assert!(!second.steps.is_empty(), "续泵应泵出 openning 读档步");
        // r21：泵外 apply 成功后经 LoadData 三态泵，终态由外层 apply_begin_drive 统一落 Title。
        let _ = s.apply_begin_drive(second);

        assert_eq!(
            s.kernel()
                .system_store()
                .read_int("RESULT", &[0])
                .expect("read restored RESULT"),
            4242,
            "泵外一拍必须经 SaveBridge 真实恢复变量，而非假泵"
        );
        assert!(
            s.take_events()
                .iter()
                .any(|e| matches!(e, SessionEvent::SlotLoaded { slot: 7, .. })),
            "泵外读档应发 SlotLoaded 事件"
        );
        assert_eq!(s.state(), SessionState::Title);
    }

    #[test]
    fn begin_flow_opening_load_drives_loaddata_three_state_callbacks() {
        // r21：泵外 apply 成功后必须经 exec LoadData 三态（SYSTEM_LOADEND/EVENTLOAD 回调链）；
        // 缺脚本时三态以 NotCalled 连续推进到 endAutoSave，外层 apply_begin_drive 安全落 Title。
        let mut s = Session::from_image(
            build_begin_train_missing(),
            SessionOptions {
                entry: "MAIN".to_string(),
                max_instructions: 100_000,
                ..SessionOptions::default()
            },
        )
        .expect("session");

        let mut mem = MemSavePort {
            written: Arc::new(Mutex::new(Vec::new())),
            slots: Arc::new(Mutex::new(std::collections::BTreeMap::new())),
        };
        let game_base =
            rusera_vm_save::GameBaseData::new(12345, 261116).with_version_defined(Some(true));
        let meta = rusera_vm_save::bridge::SaveMeta {
            unique_code: 12345,
            script_version: 261116,
            description: "w28-l4-r21-loaddata".to_string(),
        };
        s.kernel_mut()
            .system_store_mut()
            .write_int("RESULT", &[0], 4242)
            .expect("write RESULT");
        s.save_to_slot_with_kernel(
            7,
            &mut mem,
            None,
            &game_base,
            meta,
            &rusera_vm_save::bridge::BridgeOptions::default(),
            false,
        )
        .expect("save to memory slot");
        s.kernel_mut()
            .system_store_mut()
            .write_int("RESULT", &[0], 9999)
            .expect("drift RESULT");
        s.set_save_binding(Some(crate::session_ports::SessionSaveBinding {
            port: Box::new(mem),
            title_load_slot: 7,
            game_base: game_base.clone(),
            text_read_options: None,
        }));

        s.session_ports_mut().set_begin_input(1);
        let first = s.drive_begin_flow(BeginType::Title, 0);
        s.set_begin_resume(first.resume);
        let second = s.resume_begin_flow(0).expect("resume pump");

        // 合并后的步骤流须按序经过 LoadData 三态（data_loaded→system_load→event_load）。
        let tos: Vec<_> = second.steps.iter().map(|step| step.to).collect();
        let sys_idx = tos
            .iter()
            .position(|code| *code == SystemStateCode::LoadDataCallSystemLoad)
            .expect("应泵出 SYSTEM_LOADEND 态");
        assert_eq!(
            tos[sys_idx + 1],
            SystemStateCode::LoadDataCallEventLoad,
            "SYSTEM_LOADEND 后应进 EVENTLOAD 态"
        );
        assert_eq!(
            tos[sys_idx + 2],
            SystemStateCode::ShopCallShowShop,
            "缺脚本时 endAutoSave 经 is_begun=false 迁 SHOW_SHOP 终态步"
        );

        let _ = s.apply_begin_drive(second);
        assert_eq!(
            s.state(),
            SessionState::Title,
            "缺脚本三态跑完应安全落 Title"
        );
        assert_eq!(
            s.kernel()
                .system_store()
                .read_int("RESULT", &[0])
                .expect("read restored RESULT"),
            4242,
            "LoadData 回调泵不得破坏已 apply 的变量恢复"
        );
        assert!(
            s.take_events()
                .iter()
                .any(|e| matches!(e, SessionEvent::SlotLoaded { slot: 7, .. })),
            "泵外读档应发 SlotLoaded 事件"
        );
    }

    /// r22：开屏读档链镜像；`SYSTEM_LOADEND` 脚本内 `WAIT_INPUT`（链 A 挂起桩），
    /// 验证第二泵挂起时落 resume 快照并可跨 tick 续泵。
    fn build_opening_load_waiting_loadend() -> FlatImage {
        let mut b = ProgramBuilder::new();
        let tag = b.str_const("TRAIN");
        b.add_stmt(OP_BEGIN, Site::Begin { expr: tag });
        b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });

        let open_form = b.template_form("loadend-open", &[]);
        b.add_stmt(
            OP_PRINT,
            Site::Print {
                form: open_form,
                newline: true,
                wait: false,
            },
        );
        b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
        let after_form = b.template_form("loadend-after", &[]);
        b.add_stmt(
            OP_PRINT,
            Site::Print {
                form: after_form,
                newline: true,
                wait: false,
            },
        );
        b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });

        b.add_func(meta("MAIN", 0, 2));
        b.add_func(meta("SYSTEM_LOADEND", 2, 6));
        b.finish().expect("valid image")
    }

    #[test]
    fn opening_load_loaddata_wait_input_keeps_resume_and_resumes_across_tick() {
        // r22：第二泵 SYSTEM_LOADEND 内 WAIT_INPUT（链 A）挂起时必须保留 begin_resume（r21 缺口：
        // resume=None 会在跨 tick 时丢恢复描述）；投喂输入后 kernel Returned 经既有链 A 续泵。
        let mut s = Session::from_image(
            build_opening_load_waiting_loadend(),
            SessionOptions {
                entry: "MAIN".to_string(),
                max_instructions: 100_000,
                ..SessionOptions::default()
            },
        )
        .expect("session");

        let mut mem = MemSavePort {
            written: Arc::new(Mutex::new(Vec::new())),
            slots: Arc::new(Mutex::new(std::collections::BTreeMap::new())),
        };
        let game_base =
            rusera_vm_save::GameBaseData::new(12345, 261116).with_version_defined(Some(true));
        let meta = rusera_vm_save::bridge::SaveMeta {
            unique_code: 12345,
            script_version: 261116,
            description: "w28-l4-r22-loaddata-wait".to_string(),
        };
        s.kernel_mut()
            .system_store_mut()
            .write_int("RESULT", &[0], 4242)
            .expect("write RESULT");
        s.save_to_slot_with_kernel(
            7,
            &mut mem,
            None,
            &game_base,
            meta,
            &rusera_vm_save::bridge::BridgeOptions::default(),
            false,
        )
        .expect("save to memory slot");
        s.kernel_mut()
            .system_store_mut()
            .write_int("RESULT", &[0], 9999)
            .expect("drift RESULT");
        s.set_save_binding(Some(crate::session_ports::SessionSaveBinding {
            port: Box::new(mem),
            title_load_slot: 7,
            game_base: game_base.clone(),
            text_read_options: None,
        }));

        s.session_ports_mut().set_begin_input(1);
        let first = s.drive_begin_flow(BeginType::Title, 0);
        s.set_begin_resume(first.resume);
        let second = s.resume_begin_flow(0).expect("resume pump");
        let _ = s.apply_begin_drive(second);

        assert!(
            s.begin_resume().is_some(),
            "挂起的 LoadData 回调必须保留跨 tick 恢复描述"
        );
        assert_eq!(s.state(), SessionState::WaitInput);
        assert_eq!(s.waiting(), Some(WaitKind::Input));
        assert!(
            s.take_console_text().contains("loadend-open"),
            "SYSTEM_LOADEND 应执行到 WAIT_INPUT 之前"
        );

        // 链 A 供输入续跑：WAIT_INPUT 后打印 loadend-after 并 RETURN；Returned 重入 BeginFlow
        // 续完三态，endAutoSave 迁 SHOW_SHOP 商店等待（链 B），恢复描述被重建为新快照。
        s.submit_input(crate::InputEvent::Line("ok".to_string()));
        let done = s.tick(10).expect("resume loadend");
        assert!(
            s.take_console_text().contains("loadend-after"),
            "WAIT_INPUT 续跑应执行等待后的 PRINT"
        );
        assert_eq!(
            s.state(),
            SessionState::WaitInput,
            "Returned 后应重入 BeginFlow 续泵（r21 缺口：不重入会误落 Finished）"
        );
        assert!(
            s.begin_resume().is_some(),
            "续泵进入下一等待时应重建跨 tick 恢复描述"
        );
        let _ = done;
    }

    #[test]
    fn session_begin_host_explicit_defaults_preserve_headless_behavior_and_delete_lines() {
        let mut events = Vec::new();
        let mut host = SessionBeginHost::new(&mut events, None, None, None);
        // 这 16 项必须由会话显式实现，后续 exec 删除 BeginHost 默认方法不再改变行为。
        host.print_save_data_slots(true);
        assert!(host.should_wait_after_command(1, 2));
        assert!(!host.auto_save_at_com_end());
        host.reset_com_able();
        host.on_com_able(1, 2);
        assert_eq!(host.com_able_default(), 1);
        assert!(host.system_result_is_com_able_index());
        assert!(!host.last_line_is_temporary());
        assert!(!host.last_line_is_empty());
        host.write_line("keep");
        host.write_line("drop-1");
        host.write_line("drop-2");
        host.print_temporary_line("not-buffered");
        host.mark_generation_updated();
        host.note_wait_page_producer("fn");
        assert_eq!(host.wait_page_producer_key(), None);
        host.unload_temp_loaded_const_image_names();
        host.unload_temp_loaded_graphics_image_names();
        host.delete_line(2);
        assert_eq!(host.drain_lines(), vec!["keep".to_string()]);
        // saturating_sub：删除数大于当前行数只清空，不下溢/不 panic。
        host.write_line("only");
        host.delete_line(usize::MAX);
        assert!(host.drain_lines().is_empty());
    }
}
