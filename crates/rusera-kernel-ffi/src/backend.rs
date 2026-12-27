//! FFI 边界上的统一内核后端与共同运行上下文。
//!
//! `rusera-vm-exec` / `rusera-vm-session` 的 `KernelExec<S>`、`Session<S>` 以镜像类型
//! `S: FlatStmtSource` 为泛型参数。ERIM 的 [`FlatImage`] 与真实 erbc 的 [`AdaptedImage`]
//! 类型不同，但同一泛型族的内核语义完全相同。本模块用 blanket impl 把该泛型族擦成两个
//! 能力接口：
//! - [`ExecBackend`]：M0 原语 exec 轨（`OP_LOAD_ARTIFACT` / `CALL_FUNCTION` / `STEP`）；
//! - [`SessionBackend`]：完整会话状态机轨（`OP_SESSION_*`）。
//!
//! 所有 `match { Erim => ..., Erbc => ... }` 只存在于这里的两条 blanket 转发定义中，
//! `handle.rs` 的 FFI 分发只消费统一接口。两种能力在 C ABI 上按既有协议可同时存在，
//! 因此由共同上下文 [`KernelSession`] 统一持有；装载、堆上限、abort、stats、OOM 与
//! 错误合并仍在 `handle.rs` 的共享生命周期中处理，不复制任何 exec/session 内核逻辑。
//!
//! [`FlatImage`]: rusera_vm_exec::FlatImage
//! [`AdaptedImage`]: rusera_vm_runtime::AdaptedImage

use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool as CoreAtomicBool;
use std::sync::Arc;

use rusera_vm_exec::{
    CallError, ConsoleDelta, ExecStats, FlatStmtSource, KernelExec, OomReport, StepOutcome,
    WaitSpec,
};
use rusera_vm_host::HostBundle;
use rusera_vm_input::event::InputEvent as VmInputEvent;
use rusera_vm_session::{
    PointerInputState, Session, SessionCommand, SessionCommandOutcome, SessionError, SessionEvent,
    SessionSaveError, SessionState, TickReport, WaitKind,
};
use rusera_vm_types::ErbError;

/// M0 原语执行器的类型擦除接口；由任意 `KernelExec<S>` blanket 实现。
pub trait ExecBackend {
    fn abort_flag(&self) -> &CoreAtomicBool;
    fn abort_arc(&self) -> Arc<CoreAtomicBool>;
    fn is_poisoned(&self) -> bool;
    fn stats(&self) -> ExecStats;
    fn set_heap_limit(&mut self, bytes: u64);
    fn is_running(&self) -> bool;
    fn oom_report(&self) -> Option<OomReport>;
    fn console_delta(&mut self, since_seq: u64) -> ConsoleDelta;
    fn call_function(
        &mut self,
        name: &str,
        max_instructions: u64,
        now_ms: u64,
    ) -> Result<StepOutcome, CallError>;
    fn step(&mut self, max_instructions: u64, now_ms: u64) -> Result<StepOutcome, CallError>;
}

impl<S: FlatStmtSource> ExecBackend for KernelExec<S> {
    fn abort_flag(&self) -> &CoreAtomicBool {
        KernelExec::abort_flag(self)
    }
    fn abort_arc(&self) -> Arc<CoreAtomicBool> {
        KernelExec::abort_arc(self)
    }
    fn is_poisoned(&self) -> bool {
        KernelExec::is_poisoned(self)
    }
    fn stats(&self) -> ExecStats {
        KernelExec::stats(self)
    }
    fn set_heap_limit(&mut self, bytes: u64) {
        KernelExec::set_heap_limit(self, bytes)
    }
    fn is_running(&self) -> bool {
        KernelExec::is_running(self)
    }
    fn oom_report(&self) -> Option<OomReport> {
        KernelExec::oom_report(self)
    }
    fn console_delta(&mut self, since_seq: u64) -> ConsoleDelta {
        KernelExec::console_delta(self, since_seq)
    }
    fn call_function(
        &mut self,
        name: &str,
        max_instructions: u64,
        now_ms: u64,
    ) -> Result<StepOutcome, CallError> {
        KernelExec::call_function(self, name, max_instructions, now_ms)
    }
    fn step(&mut self, max_instructions: u64, now_ms: u64) -> Result<StepOutcome, CallError> {
        KernelExec::step(self, max_instructions, now_ms)
    }
}

/// 完整会话状态机的类型擦除接口；由任意 `Session<S>` blanket 实现。
pub trait SessionBackend {
    fn state(&self) -> SessionState;
    fn waiting(&self) -> Option<WaitKind>;
    fn wait_gen(&self) -> u64;
    fn now_clock_ms(&self) -> u64;
    fn input_macro_enabled(&self) -> bool;
    fn wait_spec(&self) -> Option<&WaitSpec>;
    fn wait_default_int(&self) -> i64;
    fn total_executed(&self) -> u64;
    fn finished_value(&self) -> Option<i64>;
    fn console_cursor(&self) -> u64;
    fn host(&self) -> &HostBundle;
    fn tick(&mut self, now_ms: u64) -> Result<TickReport, SessionError>;
    fn submit_input(&mut self, event: rusera_vm_session::InputEvent);
    fn set_text_box_text(&mut self, text: &str);
    fn text_box_text(&mut self) -> String;
    fn submit_primitive_value(&mut self, value: i64) -> Result<bool, SessionError>;
    fn submit_mapped_color(&mut self, color: i64) -> Result<bool, SessionError>;
    fn submit_cbg_button(
        &mut self,
        value: i64,
        client_x: i32,
        client_y_from_top: i32,
        client_height_px: u32,
        mouse_button_bits: i64,
    ) -> Result<bool, SessionError>;
    fn submit_mapped_color_with_pointer(
        &mut self,
        color: i64,
        client_x: i32,
        client_y_from_top: i32,
        client_height_px: u32,
        mouse_button_bits: i64,
    ) -> Result<bool, SessionError>;
    fn console_delta(&mut self, since_seq: u64) -> ConsoleDelta;
    fn take_console_delta(&mut self) -> ConsoleDelta;
    fn take_events(&mut self) -> Vec<SessionEvent>;
    fn fault(&self) -> Option<&SessionError>;
    fn request_abort(&self);
    fn abort_arc(&self) -> Arc<CoreAtomicBool>;
    fn set_heap_limit(&mut self, bytes: u64);
    fn is_poisoned(&self) -> bool;
    fn oom_report(&self) -> Option<OomReport>;
    fn stats(&self) -> ExecStats;
    fn set_config_value(&mut self, key: String, value: String);
    fn call_function(&mut self, name: &str, now_ms: u64) -> Result<TickReport, SessionError>;
    fn feed_vm_event(
        &mut self,
        event: &VmInputEvent,
        now_ms: u64,
    ) -> Result<TickReport, SessionError>;
    fn handle_command(
        &mut self,
        command: SessionCommand<'_>,
    ) -> Result<SessionCommandOutcome, SessionSaveError>;
    fn export_snapshot(&self) -> Result<Vec<u8>, SessionSaveError>;
    fn import_snapshot(&mut self, bytes: &[u8]) -> Result<(), SessionSaveError>;
    /// 当前会话 GETCONFIG 真值表（只读观测；FFI 热更后核对用）。
    fn config_map(&self) -> BTreeMap<String, String>;
    /// 最近一次被接受的 pointer 现场（与 `Session::last_pointer_state` 同源）。
    fn last_pointer_state(&self) -> Option<PointerInputState>;
    /// legacy RESULT 镜像只读访问（FFI 回归核对 `RESULT:0..5` 整组）。
    fn global_int(&self, idx: u32) -> Option<i64>;
    /// 写入 legacy GlobalInt 镜像（测试夹具在提交前设置其它槽哨兵）。
    fn write_global_int(&mut self, idx: u32, value: i64) -> Result<(), ErbError>;
}

impl<S: FlatStmtSource> SessionBackend for Session<S> {
    fn state(&self) -> SessionState {
        Session::state(self)
    }
    fn waiting(&self) -> Option<WaitKind> {
        Session::waiting(self)
    }
    fn wait_gen(&self) -> u64 {
        Session::wait_gen(self)
    }
    fn now_clock_ms(&self) -> u64 {
        Session::now_clock_ms(self)
    }
    fn input_macro_enabled(&self) -> bool {
        Session::input_macro_enabled(self)
    }
    fn wait_spec(&self) -> Option<&WaitSpec> {
        Session::wait_spec(self)
    }
    fn wait_default_int(&self) -> i64 {
        Session::wait_default_int(self)
    }
    fn total_executed(&self) -> u64 {
        Session::total_executed(self)
    }
    fn finished_value(&self) -> Option<i64> {
        Session::finished_value(self)
    }
    fn console_cursor(&self) -> u64 {
        Session::console_cursor(self)
    }
    fn host(&self) -> &HostBundle {
        Session::host(self)
    }
    fn tick(&mut self, now_ms: u64) -> Result<TickReport, SessionError> {
        Session::tick(self, now_ms)
    }
    fn submit_input(&mut self, event: rusera_vm_session::InputEvent) {
        Session::submit_input(self, event)
    }
    fn set_text_box_text(&mut self, text: &str) {
        Session::set_text_box_text(self, text)
    }
    fn text_box_text(&mut self) -> String {
        Session::text_box_text(self)
    }
    fn submit_primitive_value(&mut self, value: i64) -> Result<bool, SessionError> {
        Session::submit_primitive_value(self, value)
    }
    fn submit_mapped_color(&mut self, color: i64) -> Result<bool, SessionError> {
        Session::submit_mapped_color(self, color)
    }
    fn submit_cbg_button(
        &mut self,
        value: i64,
        client_x: i32,
        client_y_from_top: i32,
        client_height_px: u32,
        mouse_button_bits: i64,
    ) -> Result<bool, SessionError> {
        Session::submit_cbg_button(
            self,
            value,
            client_x,
            client_y_from_top,
            client_height_px,
            mouse_button_bits,
        )
    }
    fn submit_mapped_color_with_pointer(
        &mut self,
        color: i64,
        client_x: i32,
        client_y_from_top: i32,
        client_height_px: u32,
        mouse_button_bits: i64,
    ) -> Result<bool, SessionError> {
        Session::submit_mapped_color_with_pointer(
            self,
            color,
            client_x,
            client_y_from_top,
            client_height_px,
            mouse_button_bits,
        )
    }
    fn console_delta(&mut self, since_seq: u64) -> ConsoleDelta {
        Session::kernel_mut(self).console_delta(since_seq)
    }
    fn take_console_delta(&mut self) -> ConsoleDelta {
        Session::take_console_delta(self)
    }
    fn take_events(&mut self) -> Vec<SessionEvent> {
        Session::take_events(self)
    }
    fn fault(&self) -> Option<&SessionError> {
        Session::fault(self)
    }
    fn request_abort(&self) {
        Session::request_abort(self)
    }
    fn abort_arc(&self) -> Arc<CoreAtomicBool> {
        Session::kernel(self).abort_arc()
    }
    fn set_heap_limit(&mut self, bytes: u64) {
        Session::kernel_mut(self).set_heap_limit(bytes)
    }
    fn is_poisoned(&self) -> bool {
        Session::kernel(self).is_poisoned()
    }
    fn oom_report(&self) -> Option<OomReport> {
        Session::kernel(self).oom_report()
    }
    fn stats(&self) -> ExecStats {
        Session::kernel(self).stats()
    }
    fn set_config_value(&mut self, key: String, value: String) {
        Session::set_config_value(self, key, value)
    }
    fn call_function(&mut self, name: &str, now_ms: u64) -> Result<TickReport, SessionError> {
        Session::call_function(self, name, now_ms)
    }
    fn feed_vm_event(
        &mut self,
        event: &VmInputEvent,
        now_ms: u64,
    ) -> Result<TickReport, SessionError> {
        Session::feed_vm_event(self, event, now_ms)
    }
    fn handle_command(
        &mut self,
        command: SessionCommand<'_>,
    ) -> Result<SessionCommandOutcome, SessionSaveError> {
        Session::handle_command(self, command)
    }
    fn export_snapshot(&self) -> Result<Vec<u8>, SessionSaveError> {
        Session::export_snapshot(self)
    }
    fn import_snapshot(&mut self, bytes: &[u8]) -> Result<(), SessionSaveError> {
        Session::import_snapshot(self, bytes)
    }
    fn config_map(&self) -> BTreeMap<String, String> {
        Session::config_map(self)
    }
    fn last_pointer_state(&self) -> Option<PointerInputState> {
        Session::last_pointer_state(self)
    }
    fn global_int(&self, idx: u32) -> Option<i64> {
        Session::kernel(self).global_int(idx)
    }
    fn write_global_int(&mut self, idx: u32, value: i64) -> Result<(), ErbError> {
        Session::kernel_mut(self).write_global_int(idx, value)
    }
}

/// 类型擦除后的原语 exec；构造由 [`boxed_exec`] 完成。
pub type ExecHandle = Box<dyn ExecBackend>;

/// 类型擦除后的完整 session；构造由 [`boxed_session`] 完成。
pub type SessionHandle = Box<dyn SessionBackend>;

/// 将任意镜像源的 `KernelExec<S>` 提升为统一 exec 后端。
pub fn boxed_exec<S: FlatStmtSource + 'static>(exec: KernelExec<S>) -> ExecHandle {
    Box::new(exec)
}

/// 将任意镜像源的 `Session<S>` 提升为统一 session 后端。
pub fn boxed_session<S: FlatStmtSource + 'static>(session: Session<S>) -> SessionHandle {
    Box::new(session)
}

/// 已装载原语执行器：类型擦除后端 + program_id + 当前 call 的累计语句数。
pub struct Loaded {
    pub exec: ExecHandle,
    pub program_id: u64,
    /// 当前 call 累计 `StepOutcome.executed`（新 `OP_CALL_FUNCTION` 清零；`OP_STEP` 累加）。
    pub call_executed: u64,
}

/// 一个 `RuseraKernel` 的共同运行上下文：统一承载 C ABI 允许并存的两种后端能力。
///
/// - `loaded`：M0 原语 exec 轨；
/// - `session`：完整会话状态机轨。
///
/// 两条能力的装载顺序、同时存在与“中止目标归最后装载者”的既有协议不变；FFI 不再感知
/// `FlatImage` / `AdaptedImage` 分支。
#[derive(Default)]
pub struct KernelSession {
    pub loaded: Option<Loaded>,
    pub session: Option<SessionHandle>,
}
