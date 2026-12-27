//! W28-L4 r6：[`BeginCallPort`] over [`KernelExec`] 适配器。
//!
//! W25-L1 的 [`BeginFlow`] 是纯状态机（`begin_flow.rs`），其脚本调用/协议标量经
//! [`BeginCallPort`] 反转。本模块把该端口接到真实内核：
//! - `call_function` 直接走 [`KernelExec::call_function`]（目标缺失/相位忙返回 `false`，
//!   与 Kotlin `ProcessRuntime.callFunction` 的布尔口径一致；`force`/`is_event` 的强制与
//!   事件上下文语义由 BeginFlow 据返回值与 `BeginType.force` 处理，内核按名解析不重复实现）；
//! - `pending_begin`/`take_pending_begin`/`clear_pending_begin` 委托内核 `begin_request`
//!   通道（`h_begin` 写位、session `finish_extended` 消费），标签经 [`BeginType::from_keyword`]
//!   解析为入口类型；
//! - `result`/`system_result`/`next_com`/`select_com` 与训练名表/命令队列是 BeginFlow 协议
//!   标量：内核系统变量直读（SYSTEM_RESULT/NEXT_COM/SELECT_COM/TRAINNAME）依赖 vars 面
//!   （本 lane 禁改），先在端口层持有并随 `set_*` 回写，不丢状态；vars 面开放后改为直读。
//!
//! 分层约束：本模块只做适配转发，不重写 BeginFlow 分支；`BeginHost` 生产实现见
//! [`crate::ConsoleBeginHost`]（`console_begin_host.rs`），session 侧 headless 宿主见
//! `rusera-vm-session::w28_l4_begin_flow`。
#![forbid(unsafe_code)]

use std::cell::RefCell;

use rusera_vm_types::ErbStr;

use crate::source::FlatStmtSource;
use crate::vm::{KernelExec, StepOutcome};
use crate::{BeginCallPort, BeginType};

/// 内核调用预算缺省值（与 session `SessionOptions.max_instructions` 测试口径一致；
/// 生产由 session 经 [`KernelBeginCalls::set_budget`] 注入）。
const DEFAULT_CALL_BUDGET: u64 = 100_000;

/// 把 [`KernelExec`] 适配为 BeginFlow 的脚本调用端口。
pub struct KernelBeginCalls<'a, S: FlatStmtSource> {
    kernel: &'a mut KernelExec<S>,
    now_ms: u64,
    budget: u64,
    /// 最近一次函数返回值（`RESULT` 协议寄存器；内核 RETURN 值通道待 vars 面直读）。
    result: i64,
    /// `SYSTEM_RESULT`（标题菜单/指令/ABLUP/商店输入回写）。
    system_result: i64,
    /// `NEXT_COM`（训练链下一按钮号）。
    next_com: i64,
    /// `SELECT_COM`（当前选中训练码）。
    select_com: i64,
    /// 是否处于 CTrain 训练上下文（session 据训练态置位；缺省 false）。
    ctrain: bool,
    /// 训练名表（`TRAINNAME`；vars 面开放前由 session/测试注入）。
    train_names: Vec<String>,
    /// 待消费命令队列（`clear_commands` 清空；训练链按钮队列的端口侧影子）。
    commands: Vec<i64>,
    /// `SAVEDATA_TEXT`（自动存档文案；BeginFlow `savedata_text`/`set_savedata_text`）。
    savedata_text: String,
    /// 最近一次 `call_function` 的内核 yield 读数（session 据此走既有 finish_extended 等待/返回链）。
    last_outcome: Option<StepOutcome>,
    /// 最近一次 `call_function` 执行期间内核记录到的 `DOTRAIN <n>`（`h_dotrain` 台账）；
    /// BeginFlow 在脚本返回后立即消费并接入 `Train_DoTrain`（Kotlin `execContext.doTrainHook`
    /// 在进程内直接改状态机，Rust 侧 exec 与 BeginFlow 分离，故由端口在调用边界转运）。
    pending_do_train: Option<i64>,
    /// 最近一次系统变量读/写或 RESULT 回写失败；成功 RESULT 回写清除。
    /// `RefCell` 让 `BeginCallPort` 的 `&self` 读口也把 checked 错误落到诊断。
    result_write_error: RefCell<Option<String>>,
}

/// W28-L4 r8：BeginFlow 跨 tick 显式重建所需的端口侧 owned 快照（不含 kernel 引用）。
///
/// session 不能把 `BeginFlow<KernelBeginCalls, SessionBeginHost>` 直接存进 `Session`
/// （`KernelBeginCalls` 借 `&mut KernelExec`、`SessionBeginHost` 借 `&mut Vec<SessionEvent>`，
/// 与 `Session` 自有字段构成自引用，且 crate `#![forbid(unsafe_code)]`）。跨 tick 恢复时
/// 由 [`KernelBeginCalls::snapshot`] 取此 owned 描述，下次 tick 重建端口后 [`KernelBeginCalls::restore`]。
#[derive(Clone, Debug, Default)]
pub struct KernelBeginCallsSnapshot {
    pub now_ms: u64,
    pub budget: u64,
    pub result: i64,
    pub system_result: i64,
    pub next_com: i64,
    pub select_com: i64,
    pub ctrain: bool,
    pub train_names: Vec<String>,
    pub commands: Vec<i64>,
    pub savedata_text: String,
    pub last_outcome: Option<StepOutcome>,
    pub pending_do_train: Option<i64>,
    pub result_write_error: Option<String>,
}

impl<'a, S: FlatStmtSource> KernelBeginCalls<'a, S> {
    pub fn new(kernel: &'a mut KernelExec<S>, now_ms: u64) -> Self {
        let mut initial_errors = Vec::new();
        let next_com = match kernel.system_int_named_checked("NEXTCOM") {
            Ok(Some(value)) => value,
            Ok(None) => -1,
            Err(error) => {
                initial_errors.push(format!("read NEXTCOM: {}", error.display_text()));
                -1
            }
        };
        let select_com = match kernel.system_int_named_checked("SELECTCOM") {
            Ok(Some(value)) => value,
            Ok(None) => -1,
            Err(error) => {
                initial_errors.push(format!("read SELECTCOM: {}", error.display_text()));
                -1
            }
        };
        Self {
            kernel,
            now_ms,
            budget: DEFAULT_CALL_BUDGET,
            result: 0,
            system_result: 0,
            next_com,
            select_com,
            ctrain: false,
            train_names: Vec::new(),
            commands: Vec::new(),
            savedata_text: String::new(),
            last_outcome: None,
            pending_do_train: None,
            result_write_error: RefCell::new(if initial_errors.is_empty() {
                None
            } else {
                Some(initial_errors.join("; "))
            }),
        }
    }

    /// 最近一次脚本调用的内核 yield（`None` = 本轮未成功调用任何函数）。
    pub fn last_outcome(&self) -> Option<StepOutcome> {
        self.last_outcome.clone()
    }

    /// 清空最近一次调用读数。跨 tick 重建端口后、开新泵前调用：快照恢复的 `last_outcome`
    /// 属于上一泵（已被 `apply_begin_drive` 消费），新泵的 `drive.last_outcome` 只应反映本泵调用。
    pub fn reset_last_outcome(&mut self) {
        self.last_outcome = None;
    }

    /// 取端口侧 owned 快照（跨 tick 显式重建用；不含 kernel 引用）。
    pub fn snapshot(&self) -> KernelBeginCallsSnapshot {
        KernelBeginCallsSnapshot {
            now_ms: self.now_ms,
            budget: self.budget,
            result: self.result,
            system_result: self.system_result,
            next_com: self.next_com,
            select_com: self.select_com,
            ctrain: self.ctrain,
            train_names: self.train_names.clone(),
            commands: self.commands.clone(),
            savedata_text: self.savedata_text.clone(),
            last_outcome: self.last_outcome.clone(),
            pending_do_train: self.pending_do_train,
            result_write_error: self.result_write_error.borrow().clone(),
        }
    }

    /// 从快照恢复端口侧标量/队列（kernel 引用与调用相位由新端口重新持有，不恢复）。
    pub fn restore(&mut self, snap: KernelBeginCallsSnapshot) {
        self.now_ms = snap.now_ms;
        self.budget = snap.budget;
        self.result = snap.result;
        self.system_result = snap.system_result;
        self.next_com = snap.next_com;
        self.select_com = snap.select_com;
        self.ctrain = snap.ctrain;
        self.train_names = snap.train_names;
        self.commands = snap.commands;
        self.savedata_text = snap.savedata_text;
        self.last_outcome = snap.last_outcome;
        self.pending_do_train = snap.pending_do_train;
        *self.result_write_error.borrow_mut() = snap.result_write_error;
    }

    pub fn set_now_ms(&mut self, now_ms: u64) {
        self.now_ms = now_ms;
    }

    pub fn set_budget(&mut self, budget: u64) {
        self.budget = budget;
    }

    /// 置位 CTrain 上下文（训练链 `is_ctrain` 判定；session 训练态接线前的装配口）。
    pub fn set_ctrain(&mut self, ctrain: bool) {
        self.ctrain = ctrain;
    }

    /// 注入训练名表（`TRAINNAME`；索引即训练码）。
    pub fn set_train_names(&mut self, names: Vec<String>) {
        self.train_names = names;
    }

    /// 直接置位内核 BEGIN 标签（测试/装配注入；生产由 `h_begin` 写位）。
    pub fn set_pending_begin(&mut self, request: Option<ErbStr>) {
        self.kernel.set_begin_request(request);
    }

    /// 端口侧命令队列长度（测试/装配观测）。
    pub fn command_count(&self) -> usize {
        self.commands.len()
    }

    /// 最近一次系统变量 checked 读/写或 RESULT 回写失败的原因；成功 RESULT 回写清除。
    pub fn result_write_error(&self) -> Option<String> {
        self.result_write_error.borrow().clone()
    }

    fn note_error(&self, message: String) {
        *self.result_write_error.borrow_mut() = Some(message);
    }

    fn read_system_int_or(&self, name: &str, fallback: i64) -> i64 {
        match self.kernel.system_int_named_checked(name) {
            Ok(Some(value)) => value,
            Ok(None) => fallback,
            Err(error) => {
                self.note_error(format!("read {name}: {}", error.display_text()));
                fallback
            }
        }
    }

    fn write_system_int_checked(&mut self, name: &str, value: i64) {
        if let Err(error) = self.kernel.set_system_int_named_checked(name, value) {
            self.note_error(format!("write {name}: {}", error.display_text()));
        }
    }

    fn write_result_pair(&mut self, value: i64) {
        match self.kernel.write_int_result(value) {
            Ok(()) => *self.result_write_error.borrow_mut() = None,
            Err(error) => self.note_error(format!("write RESULT: {error}")),
        }
    }

    fn parse_begin_tag(raw: &ErbStr) -> Option<BeginType> {
        let text = String::from_utf16_lossy(raw.units());
        let tag = text.trim();
        BeginType::from_keyword(tag)
            .or_else(|_| BeginType::from_keyword(&tag.to_ascii_uppercase()))
            .ok()
    }
}

impl<'a, S: FlatStmtSource> BeginCallPort for KernelBeginCalls<'a, S> {
    fn call_function(&mut self, name: &str, _force: bool, _is_event: bool) -> bool {
        // 内核按名解析并执行到 Returned/Await；NoSuchFunction/InCall/Poisoned 均为 false，
        // 与 BeginFlow 各 step_* 的 `if call_script(...)` 布尔分支对齐。
        let before_events = self.kernel.train_events().len();
        let result = self.kernel.call_function(name, self.budget, self.now_ms);
        // DOTRAIN 台账增量：本次脚本执行中新落的 Do 事件即 BeginFlow 需要接管的训练指令。
        let last_do = self
            .kernel
            .train_events()
            .get(before_events..)
            .and_then(|evs| evs.iter().rev().find(|ev| ev.kind == crate::TrainKind::Do))
            .map(|ev| ev.arg);
        if let Ok(outcome) = &result {
            self.last_outcome = Some(outcome.clone());
        }
        if let Some(arg) = last_do {
            self.pending_do_train = Some(arg);
        }
        result.is_ok()
    }

    fn is_awaiting(&self) -> bool {
        self.kernel.awaiting().is_some()
    }

    fn result(&self) -> i64 {
        self.result
    }

    fn set_result(&mut self, value: i64) {
        self.result = value;
        // Process.cs:2372 / :2506 / :2636 —— 系统状态写 `vEvaluator.RESULT`；真实 erbc
        // lowering 读保留全局槽 `GlobalInt(0)`。write_int_result 是两处落点的唯一双写入口。
        self.write_result_pair(value);
    }

    fn system_result(&self) -> i64 {
        self.system_result
    }

    fn set_system_result(&mut self, value: i64) {
        self.system_result = value;
    }

    fn write_kernel_menu_result(&mut self, value: i64) {
        // USERSHOP/USERCOM 分派前把选择号写回内核 RESULT:0（系统仓储 + 全局槽镜像双写）。
        self.write_result_pair(value);
    }

    fn next_com(&self) -> i64 {
        self.read_system_int_or("NEXTCOM", self.next_com)
    }

    fn set_next_com(&mut self, value: i64) {
        self.next_com = value;
        self.write_system_int_checked("NEXTCOM", value);
    }

    fn select_com(&self) -> i64 {
        self.read_system_int_or("SELECTCOM", self.select_com)
    }

    fn set_select_com(&mut self, value: i64) {
        self.select_com = value;
        self.write_system_int_checked("SELECTCOM", value);
    }

    fn is_ctrain(&self) -> bool {
        self.ctrain
    }

    fn clear_commands(&mut self) -> bool {
        self.commands.clear();
        true
    }

    fn begin_train_reset(&mut self) {
        // ProcessRuntime.kt:6371-6403（`VariableEvaluator.UpdateInBeginTrain`）：
        // ASSIPLAY[0]=0、PREVCOM[0]=-1、NEXTCOM[0]=-1（三者齐写，漏 PREVCOM 会让
        // 首次指令行把 PREVCOM=0 当成上次指令“爱抚”显示）；SELECTCOM 不改，保留
        // store 与端口影子均保留原值（SELECTCOM 不改）。
        self.write_system_int_checked("ASSIPLAY", 0);
        self.write_system_int_checked("PREVCOM", -1);
        self.set_next_com(-1);
        self.commands.clear();
    }

    fn after_show_user_com_reset(&mut self) {
        self.commands.clear();
    }

    fn after_input_com_reset(&mut self) {
        self.commands.clear();
    }

    fn after_source_check_reset(&mut self) {
        self.commands.clear();
    }

    fn train_name(&self, code: i32) -> Option<String> {
        // 测试/装配注入表优先；生产路径 `train_names` 为空，读内核活 TRAINNAME。
        if !self.train_names.is_empty() {
            return self.train_names.get(code as usize).cloned();
        }
        let live_len = self.kernel.system_str_array_len("TRAINNAME");
        if live_len <= 0 || code < 0 || code >= live_len {
            return None;
        }
        match self.kernel.system_str_named_checked("TRAINNAME", code as i64) {
            Ok(Some(s)) => {
                let text = String::from_utf16_lossy(s.units());
                (!text.is_empty()).then_some(text)
            }
            Ok(None) => None,
            Err(error) => {
                self.note_error(format!("read TRAINNAME[{code}]: {}", error.display_text()));
                None
            }
        }
    }

    fn train_name_count(&self) -> i32 {
        if !self.train_names.is_empty() {
            return self.train_names.len() as i32;
        }
        self.kernel.system_str_array_len("TRAINNAME")
    }

    fn savedata_text(&self) -> String {
        self.savedata_text.clone()
    }

    fn set_savedata_text(&mut self, value: String) {
        self.savedata_text = value;
    }

    fn pending_begin(&self) -> Option<BeginType> {
        self.kernel.peek_begin_request().and_then(Self::parse_begin_tag)
    }

    fn take_pending_begin(&mut self) -> Option<BeginType> {
        self.kernel
            .take_begin_request()
            .and_then(|raw| Self::parse_begin_tag(&raw))
    }

    fn clear_pending_begin(&mut self) {
        let _ = self.kernel.take_begin_request();
    }

    fn take_pending_do_train(&mut self) -> Option<i64> {
        self.pending_do_train.take()
    }

    /// 训练按钮命令队列是否已耗尽（Kotlin `commands.isEmpty`）。
    /// 当前队列只由 clear_* 清空、尚无生产者；空队列即已消费，不能把非空队列也当已消费。
    fn commands_consumed(&self) -> bool {
        self.commands.is_empty()
    }

    /// `ProcessState.isBegun`：内核是否存在可解析的挂起 BEGIN 标签。
    fn is_begun(&self) -> bool {
        self.pending_begin().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::{FlatImage, ProgramBuilder, Site, NO_EXPR};
    use crate::vm::ExecConfig;

    fn kernel_with_return() -> KernelExec<FlatImage> {
        let mut b = ProgramBuilder::new();
        b.globals(1, 0);
        b.add_stmt(crate::source::OP_RETURN, Site::Return { expr: NO_EXPR });
        let end = b.stmt_count();
        b.add_func(crate::source::FuncMeta {
            name: "MAIN".to_string(),
            entry: 0,
            end,
            local_int: 0,
            local_str: 0,
            arg_int: 0,
            arg_str: 0,
            int_required: 0,
            str_required: 0,
            int_defaults: Vec::new(),
            str_defaults: Vec::new(),
        });
        let img = b.finish().expect("valid image");
        KernelExec::new(img, ExecConfig::default())
    }

    #[test]
    fn call_function_hits_kernel_and_scalar_registers_round_trip() {
        let mut kernel = kernel_with_return();
        let mut calls = KernelBeginCalls::new(&mut kernel, 0);

        // 目标存在：真实进入内核并执行 RETURN。
        assert!(calls.call_function("MAIN", false, false));
        // 目标缺失：false（BeginFlow 据此走 NotCalled/缺省标题分支）。
        assert!(!calls.call_function("NO_SUCH_FN", false, false));

        calls.set_system_result(7);
        calls.set_result(3);
        calls.set_next_com(11);
        calls.set_select_com(42);
        assert_eq!(calls.system_result(), 7);
        assert_eq!(calls.result(), 3);
        assert_eq!(calls.result_write_error(), None);
        assert_eq!(calls.kernel.system_int_named("RESULT"), Some(3));
        assert_eq!(calls.kernel.global_int(0), Some(3));
        assert_eq!(calls.next_com(), 11);
        assert_eq!(calls.select_com(), 42);

        calls.set_train_names(vec!["训练A".to_string(), "训练B".to_string()]);
        assert_eq!(calls.train_name_count(), 2);
        assert_eq!(calls.train_name(0), Some("训练A".to_string()));
        assert_eq!(calls.train_name(9), None);

        calls.set_savedata_text("auto".to_string());
        assert_eq!(calls.savedata_text(), "auto");

        calls.set_ctrain(true);
        assert!(calls.is_ctrain());
        assert!(calls.clear_commands());
        assert_eq!(calls.command_count(), 0);
    }

    #[test]
    fn pending_begin_delegates_to_kernel_begin_channel() {
        let mut kernel = kernel_with_return();
        let mut calls = KernelBeginCalls::new(&mut kernel, 0);
        assert_eq!(calls.pending_begin(), None);

        calls.set_pending_begin(Some(ErbStr::from_str("TITLE")));
        assert_eq!(calls.pending_begin(), Some(BeginType::Title));
        // peek 不消费。
        assert_eq!(calls.pending_begin(), Some(BeginType::Title));
        // take 消费并解析。
        assert_eq!(calls.take_pending_begin(), Some(BeginType::Title));
        assert_eq!(calls.pending_begin(), None);

        calls.set_pending_begin(Some(ErbStr::from_str("TRAIN")));
        calls.clear_pending_begin();
        assert_eq!(calls.pending_begin(), None);
    }

    #[test]
    fn snapshot_restore_preserves_shadow_scalars_and_queues() {
        let mut kernel = kernel_with_return();
        let mut calls = KernelBeginCalls::new(&mut kernel, 123);
        calls.set_budget(777);
        calls.set_result(5);
        calls.set_system_result(9);
        calls.set_next_com(2);
        calls.set_select_com(3);
        calls.set_ctrain(true);
        calls.set_train_names(vec!["A".to_string(), "B".to_string()]);
        calls.set_savedata_text("auto".to_string());
        calls.pending_do_train = Some(23);
        // 跑一次真实调用留下 last_outcome。
        assert!(calls.call_function("MAIN", false, false));
        let snap = calls.snapshot();
        assert_eq!(snap.pending_do_train, Some(23));

        // 新端口（模拟跨 tick 重建）：默认空态，restore 后逐字段回到快照。
        let mut rebuilt = KernelBeginCalls::new(&mut kernel, 0);
        rebuilt.restore(snap);
        assert_eq!(rebuilt.now_ms, 123);
        assert_eq!(rebuilt.budget, 777);
        assert_eq!(rebuilt.result(), 5);
        assert_eq!(rebuilt.system_result(), 9);
        assert_eq!(rebuilt.next_com(), 2);
        assert_eq!(rebuilt.select_com(), 3);
        assert!(rebuilt.is_ctrain());
        assert_eq!(rebuilt.train_name_count(), 2);
        assert_eq!(rebuilt.train_name(1), Some("B".to_string()));
        assert_eq!(rebuilt.savedata_text(), "auto");
        assert!(rebuilt.last_outcome().is_some(), "last_outcome 随快照恢复");
        assert_eq!(rebuilt.take_pending_do_train(), Some(23), "反射 DOTRAIN 随快照恢复");
    }

    #[test]
    fn kernel_begin_calls_explicitly_reports_command_queue_and_begin_state() {
        let mut kernel = kernel_with_return();
        let mut calls = KernelBeginCalls::new(&mut kernel, 0);
        assert!(BeginCallPort::commands_consumed(&calls));
        calls.commands.push(7);
        assert!(
            !BeginCallPort::commands_consumed(&calls),
            "non-empty command queue must not look exhausted"
        );
        assert!(calls.clear_commands());
        assert!(BeginCallPort::commands_consumed(&calls));

        assert!(!BeginCallPort::is_begun(&calls));
        calls.set_pending_begin(Some(ErbStr::from_str("SHOP")));
        assert!(BeginCallPort::is_begun(&calls));
        assert!(calls.take_pending_begin().is_some());
        assert!(!BeginCallPort::is_begun(&calls));
    }

    #[test]
    fn checked_system_variable_failures_are_recorded_instead_of_silently_lost() {
        let mut kernel = kernel_with_return();
        let mut store = rusera_vm_store::VariableStore::empty(0);
        // Wrong-type NEXTCOM: checked read reports NotStr instead of collapsing to 0/None.
        store.define(rusera_vm_store::make_def(
            "NEXTCOM",
            rusera_vm_store::Storage::GStr0,
            0,
            &[],
            true,
        ));
        kernel.set_system_store(store);
        let mut calls = KernelBeginCalls::new(&mut kernel, 0);
        let initial = calls.result_write_error().expect("wrong-type NEXTCOM must be reported");
        assert!(initial.contains("NEXTCOM"), "{initial}");
        assert_eq!(calls.next_com(), -1);
        assert_eq!(calls.select_com(), -1);
        calls.set_next_com(13);
        let err = calls.result_write_error().expect("failed checked write must remain observable");
        assert!(err.contains("write NEXTCOM"), "{err}");
        calls.set_select_com(17);
        let err = calls.result_write_error().unwrap();
        assert!(err.contains("write SELECTCOM"), "{err}");
    }

    #[test]
    fn result_write_failure_is_retained_and_begin_train_preserves_select_com() {
        let mut b = ProgramBuilder::new();
        b.globals(1, 0);
        b.set_named_vars(crate::source::NamedVarTable::new(1, 1, 0));
        let zero = b.int_const(0);
        b.add_stmt(crate::source::OP_RETURN, Site::Return { expr: zero });
        let end = b.stmt_count();
        b.add_func(crate::source::FuncMeta {
            name: "MAIN".to_string(),
            entry: 0,
            end,
            local_int: 0,
            local_str: 0,
            arg_int: 0,
            arg_str: 0,
            int_required: 0,
            str_required: 0,
            int_defaults: Vec::new(),
            str_defaults: Vec::new(),
        });
        let mut kernel = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
        kernel.set_system_store(rusera_vm_store::VariableStore::empty(0));
        let mut calls = KernelBeginCalls::new(&mut kernel, 0);
        calls.set_result(9);
        let err = calls.result_write_error().expect("missing RESULT system var must fail write");
        assert!(err.contains("write RESULT"), "{err}");

        let mut normal = kernel_with_return();
        let mut calls = KernelBeginCalls::new(&mut normal, 0);
        calls.set_select_com(42);
        calls.set_next_com(8);
        calls.begin_train_reset();
        assert_eq!(calls.select_com(), 42);
        assert_eq!(normal.system_int_named("SELECTCOM"), Some(42));
        assert_eq!(normal.system_int_named("NEXTCOM"), Some(-1));
        assert_eq!(normal.system_int_named("ASSIPLAY"), Some(0));
        assert_eq!(normal.system_int_named("PREVCOM"), Some(-1));
    }
}
