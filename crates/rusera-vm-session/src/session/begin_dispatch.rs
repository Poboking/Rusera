//! W26-L1：脚本 `BEGIN <tag>` 的会话生产驱动（`proc/ProcessRuntime.kt:6587-6610` 的会话侧对位）。
//!
//! 内核 `OP_BEGIN`（`dispatch.rs:973` `h_begin`）在脚本执行到 `BEGIN`/`FORCE_BEGIN` 时清栈并
//! 经 `KernelExec::take_begin_request` 把入口标签交回会话层；本模块是 `finish_extended` 消费该
//! 请求的唯一落点。
//!
//! ## 同源约束（不做第二套状态机）
//! - 标签 → 入口类型/目标函数/force/isEvent 全部复用 `rusera_vm_exec::BeginType`
//!   （`proc/BeginType.kt:26-77`，W25-L1 已移植），本模块不重抄映射表。
//! - 入口初始系统状态复用 `rusera_vm_exec::SystemStateGraph::entry_state_of`
//!   （`proc/SystemStateGraph.kt:48-56`），不另建状态图。
//! - 各入口 handler 的完整状态泵（训练/ABLUP/商店输入链、自动存档、读档三态）在 W25-L1 的
//!   泛型 [`rusera_vm_exec::BeginFlow`]（`proc/BeginFlow.kt`）内。r6 起 `KernelBeginCalls`
//!   （`rusera-vm-exec`）把 `BeginCallPort` 接到真实 `KernelExec`，session 侧
//!   `begin_flow::SessionBeginHost` + `Session::drive_begin_flow` 驱动 `step()`；
//!   目标存在的快乐路径仍由本模块直接 `call_function` + `finish_extended` 接真实等待/返回，
//!   force=false 缺失分支改由 BeginFlow 泵到下一 handler（不再伪造 Finished）。生产输入/控制台
//!   经 `ConsoleBeginHost` + `BeginInputPort`/`BeginConsoleSink` 接 `WaitMachine`/`HostConsole`
//!   是下一棒（headless 宿主当前对输入等待诚实返回 `None`）。
//!
//! 历史：`finish_extended` 曾对非 `FIRST` 标签直接返回 `BEGIN 入口 {tag} 尚未接线`，本模块
//! 移除该占位错误，改为按 `BeginType` 真实派发。

use rusera_vm_exec::{BeginType, FlatStmtSource, SystemStateGraph};
use rusera_vm_types::{ErbError, ErbStr, ExecErrorKind};

use super::{Session, SessionError, SessionEvent, SessionState, TickReport};

impl<S: FlatStmtSource> Session<S> {
    /// 消费内核交出的 `BEGIN` 入口标签（`ProcessRuntime.kt:6587` `begin` / `:6593` `beginStep`）。
    ///
    /// 调用前提：`KernelExec::take_begin_request` 已取走标签，内核相位为 `Returned`、脚本栈已清。
    pub(crate) fn handle_begin_request(
        &mut self,
        begin: ErbStr,
        now_ms: u64,
    ) -> Result<TickReport, SessionError> {
        let raw = String::from_utf16_lossy(begin.units());
        let tag = raw.trim();

        // 单一映射源：BeginType::from_keyword（proc/BeginType.kt:67-76）。原版裸 switch 大小写敏感；
        // 会话驱动保留既有 to_ascii_uppercase 容错作为移植侧超集（BeginType.kt:42-46 已记该超集）。
        let bt = match BeginType::from_keyword(tag) {
            Ok(bt) => bt,
            Err(_) => match BeginType::from_keyword(&tag.to_ascii_uppercase()) {
                Ok(bt) => bt,
                Err(e) => {
                    // 未识别关键字 = 原版 CodeEE（BeginType.kt:75；Lang.cs:3118），不是「尚未接线」。
                    let se = SessionError::Erb(ErbError::Exec {
                        kind: ExecErrorKind::UnsupportedStatement,
                        message: ErbStr::from_str(&e.to_string()),
                        line: -1,
                    });
                    self.latch_fault(se.clone());
                    return Err(se);
                }
            },
        };

        // 状态权威：SystemStateGraph（proc/SystemStateGraph.kt:48）。此处仅取规范初始态做同源校验，
        // 完整迁移由 W25 BeginFlow 状态机负责；不在这里另写 match 状态迁移。
        let _entry_state = SystemStateGraph::entry_state_of(bt);

        // FIRST 保持既有开屏菜单 → Initialize → EVENTFIRST(force=true) 路径（session.rs tick）。
        if bt == BeginType::First {
            self.set_wait(None);
            self.wait_machine.cancel();
            self.events.push(SessionEvent::NewGameSelected);
            self.set_state(SessionState::Initialize);
            return Ok(self.idle_report());
        }

        // 其余入口（TITLE/TRAIN/AFTERTRAIN/ABLUP/TURNEND/SHOP）：统一经 BeginFlow 泵驱动。
        // select 入口后首个 step 即由 KernelBeginCalls 调 target（step_title/step_train_begin/
        // step_shop_begin/...，BeginFlow.kt:1032-2105），不再在会话层另写直接 call_function。
        let target = bt.target_function();
        self.set_wait(None);
        self.wait_machine.cancel();

        // force=true 且目标缺失 = CodeEE（BeginType.kt:31-37 force 列；Process.cs:2207 同形），泵前报错。
        if self.kernel.image().resolve_function(target).is_none() && bt.force() {
            let e = ErbError::Exec {
                kind: ExecErrorKind::UnknownFunction,
                message: ErbStr::from_str(&format!("未定义的函数 {target}")),
                line: -1,
            };
            let se = SessionError::Erb(e);
            self.latch_fault(se.clone());
            return Err(se);
        }

        self.clock_ms = now_ms;
        self.set_state(SessionState::Running);
        let drive = self.drive_begin_flow(bt, now_ms);
        // 统一落点：内核 yield → finish_extended（链 A，保持 begin_wiring 三测试语义）；
        // 宿主输入等待 → WaitInput + 跨 tick 恢复描述（链 B）；其余回 Title，不伪造 Finished。
        self.apply_begin_drive(drive)
    }
}
