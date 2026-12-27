//! W27-L5：Other / 系统 / 调试族语句槽 dispatch 落地（19 槽）。
//!
//! 复用既有 `OP_W19_LONG` 通用四参站点（`Site::W19Long { kind, a, b, c }`）扩展 kind：
//! 1..14 见 [`crate::w19_l4::long_kind`]（W25-L4 音频 11/12/13、W20-L1 角色 2/3），
//! 本 lane 追加 53..61。`h_w19_long_w27` 只截获本族 kind，其余原样委托
//! [`crate::w20_l1::h_w19_long`]（其再分流 2/3 并回落 `w19_l4`），不改动既有槽语义。
//!
//! 语义锚（Kotlin `core-vm/.../sem/StatementExecutor.kt`，C# 反编译只读参考）：
//! - QUIT 家族：`StatementExecutor.kt:4179-4181` `ExecResult.Quit(restart/force)`；
//!   C# `Process.cs:1307-1320`（QUIT/QUIT_AND_RESTART/FORCE_QUIT/FORCE_QUIT_AND_RESTART）。
//! - SKIPLOG：`StatementExecutor.kt:1059-1060`（`ctx.mesSkip = arg != 0`）；C# `Process.cs:1830-1833`。
//! - FORCEKANA：`StatementExecutor.kt:1062-1066`（参数 0..=3 越界 CodeEE；宿主层暂无假名转换效果）；
//!   C# `Process.cs:1583-1586` + `ExpressionMediator.cs:34-43`。
//! - UPDATECHECK：`StatementExecutor.kt:1338-1340`（`RESULT = ops.updateCheck()`）。
//! - CALLTRAIN/STOPCALLTRAIN/DOTRAIN：`StatementExecutor.kt:1341-1354`（`ops.callTrain/stopCallTrain/doTrain`，
//!   DOTRAIN 另有 proc 层 `doTrainHook`）；训练状态机属游戏领域语义，headless 先落请求记录口。
//! - DUMPRAND：`StatementExecutor.kt:547-557`（RNG 状态写 RANDDATA 数组）；C# `FunctionIdentifier.cs:1734-1799`。
//! - SETBGMVOLUME：`StatementExecutor.kt:1233-1235`（`ctx.sound.setBgmVolume`）；C# `Sound.NAudio.cs` Bgm 音量。
//! - NOSKIP/ENDNOSKIP：已由 W19-L1 `w19_l1::h_no_skip/h_end_no_skip` 挂 `OP_NOSKIP/OP_END_NOSKIP`；
//!   PLAYBGM/PLAYSOUND/SETSOUNDVOLUME 已由 W25-L4 kind13/11/12 落地（本文件不重复注册）；
//!   DEBUGPRINT 经 `OP_PRINT` 的 `Site::DebugPrint` 分支求值后丢弃（`dispatch.rs` h_print）。
//! - DEBUGCLEAR：Kotlin `StatementExecutor.kt:1207-1209` 调 `ctx.debug.clear()`，生产 `ctx.debug` 为
//!   `NoopDebugSink`（`ExecContext.kt:225`），适配器降 `OP_NOP`，台账改判 compile_only（见 w27-ledger-l5.tsv）。
#![forbid(unsafe_code)]

use rusera_vm_ports::host_state::{AudioChannel, AudioPort};
use rusera_vm_types::{ErbError, ExecErrorKind};

use crate::dispatch::Action;
use crate::error::CallError;
use crate::source::{FlatStmtSource, Site, NO_EXPR};
use crate::vm::KernelExec;

/// W27-L5 使用的 kind 统一来自 [`crate::w19_l4::long_kind`]（保留旧别名供模块内分派）。
use crate::w19_l4::long_kind as kind;

/// QUIT 家族退出请求（run_ext 消费 [`Action::Quit`] 后写入 `KernelExec.quit_request`，
/// 由 session/FFI 经 [`KernelExec::take_quit_request`] 取走；镜像既有 `begin_request` 通道）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuitRequest {
    /// QUIT_AND_RESTART / FORCE_QUIT_AND_RESTART：重启游戏进程。
    pub restart: bool,
    /// FORCE_QUIT / FORCE_QUIT_AND_RESTART：强制退出（跳过确认/存档提示）。
    pub force: bool,
}

/// 训练族请求类型（CALLTRAIN / STOPCALLTRAIN / DOTRAIN）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrainKind {
    /// CALLTRAIN：发起训练事件调用队列（Kotlin :1341）。
    Call,
    /// STOPCALLTRAIN：停止训练事件调用（Kotlin :1344）。
    Stop,
    /// DOTRAIN：执行一次训练选择/训练（Kotlin :1347）。
    Do,
}

/// 训练族请求记录（headless 观测口；会话/proc 层经 `KernelExec::drain_train_events` 消费清空）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrainEvent {
    pub kind: TrainKind,
    /// CALLTRAIN/DOTRAIN 的整数参数（缺省 0）；STOPCALLTRAIN 恒 0。
    pub arg: i64,
}

/// W19Long 槽包装器：截获 W27-L5 系统/调试族 kind，其余委托 W20-L1（→ W19-L4）。
pub(crate) fn h_w19_long_w27<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: crate::source::StmtIdx,
) -> Result<Action, ErbError> {
    if matches!(e.image().site(pc), Site::PrintImg { .. }) {
        return crate::display::h_print_img_site(e, pc);
    }
    let kind = match e.image().site(pc) {
        Site::W19Long { kind, .. } => kind,
        _ => {
            return Err(e.exec_error(
                ExecErrorKind::SiteMismatch,
                "w27-l5 w19long site mismatch",
            ))
        }
    };
    match kind {
        // 复用 w19_l4::long_kind 既有号（5/9/10），原 w19_l4 显式 Unsupported，本 lane 接管。
        crate::w19_l4::long_kind::DOTRAIN => h_dotrain(e, pc),
        crate::w19_l4::long_kind::DUMP_RAND => h_dumprand(e, pc),
        crate::w19_l4::long_kind::QUIT => h_quit(e, pc, false, false),
        kind::SET_BGM_VOLUME => h_set_bgm_volume(e, pc),
        kind::SKIP_LOG => h_skip_log(e, pc),
        kind::FORCE_KANA => h_force_kana(e, pc),
        kind::UPDATE_CHECK => h_update_check(e, pc),
        kind::CALL_TRAIN => h_call_train(e, pc),
        kind::STOP_CALL_TRAIN => h_stop_call_train(e, pc),
        kind::FORCE_QUIT => h_quit(e, pc, false, true),
        kind::QUIT_AND_RESTART => h_quit(e, pc, true, false),
        kind::FORCE_QUIT_AND_RESTART => h_quit(e, pc, true, true),
        _ => crate::w20_l1::h_w19_long(e, pc),
    }
}

/// 取 W19Long 站点的 `a` 操作数（站点不符报 SiteMismatch）。
fn w19_a<S: FlatStmtSource>(e: &KernelExec<S>, pc: crate::source::StmtIdx) -> Result<u32, ErbError> {
    match e.image().site(pc) {
        Site::W19Long { a, .. } => Ok(a),
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "w27-l5 w19long site mismatch")),
    }
}

/// 求值 W19Long 的 `a` 整数操作数；`NO_EXPR` 缺省 0。
fn w19_eval_int<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: crate::source::StmtIdx,
) -> Result<i64, ErbError> {
    let a = w19_a(e, pc)?;
    if a == NO_EXPR {
        Ok(0)
    } else {
        e.eval_int_trunc(a)
    }
}

/// QUIT 家族：返回 [`Action::Quit`]，由 run_ext 写 `quit_request` 并结束当前帧执行。
/// 语义锚：Kotlin `StatementExecutor.kt:4179-4181`；C# `Process.cs:1307-1320`。
fn h_quit<S: FlatStmtSource>(
    _e: &mut KernelExec<S>,
    _pc: crate::source::StmtIdx,
    restart: bool,
    force: bool,
) -> Result<Action, ErbError> {
    Ok(Action::Quit { restart, force })
}

/// SETBGMVOLUME：Bgm 声道音量（Kotlin :1233-1235；C# `Sound.NAudio.cs` 夹取 0..=100）。
fn h_set_bgm_volume<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: crate::source::StmtIdx,
) -> Result<Action, ErbError> {
    let volume = w19_eval_int(e, pc)?;
    if let Some(host) = e.host_mut() {
        host.audio_mut().set_volume(AudioChannel::Bgm, volume);
    }
    Ok(Action::Next)
}

/// SKIPLOG：写 `mesSkip`（Kotlin :1059-1060；C# `Process.cs:1830-1833`），并同步宿主输入端口。
fn h_skip_log<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: crate::source::StmtIdx,
) -> Result<Action, ErbError> {
    let on = w19_eval_int(e, pc)? != 0;
    e.mes_skip = on;
    if let Some(host) = e.host_mut() {
        host.input_mut().set_mes_skip(on);
    }
    Ok(Action::Next)
}

/// FORCEKANA：参数范围 0..=3 校验（Kotlin :1062-1066 越界抛 CodeEE）；
/// 假名转换依赖 VB StrConv，宿主层暂无效果（Kotlin 注释 TODO(verify) M5），校验通过即 Next。
/// FORCEKANA：取整数参数（缺省 0），只允许 `0..=3`，越界抛 CodeEE 官方 zhs 文案
/// `命令FORCEKANA的参数超过可指定范围(0～3)`（Kotlin `StatementExecutor.kt:1076-1081`：
/// `argTerm(a, code)?.getIntValue(ctx.eval) ?: 0L`；C# `Process.cs:1583-1586`）。
///
/// 合法值后的「无视觉副作用」是权威现行行为而非占位：Kotlin 同行注记假名转换依赖
/// VB `StrConv`、宿主层暂无效果（`StatementExecutor.kt:1080` TODO(verify) M5），
/// 因此校验通过即返回 Normal 与 Kotlin 一致。
// 锚：StatementExecutor.kt:1076-1081
fn h_force_kana<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: crate::source::StmtIdx,
) -> Result<Action, ErbError> {
    let v = w19_eval_int(e, pc)?;
    if !(0..=3).contains(&v) {
        return Err(e.code_error("命令FORCEKANA的参数超过可指定范围(0～3)"));
    }
    Ok(Action::Next)
}

/// UPDATECHECK：`RESULT = ops(ctx).updateCheck()`，经宿主更新端口执行并双写结果。
/// 未注入端口时与 Kotlin `ExecContext.kt:130-131` 一致抛明确 CodeEE，不伪造“已是最新”。
fn h_update_check<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: crate::source::StmtIdx,
) -> Result<Action, ErbError> {
    let _ = w19_a(e, pc)?; // 无参语句；保留站点校验
    // 宿主端口调用在独立块内完成（host 借用返回后释放，再写变量/报错）。
    let port_result: Option<Result<i64, String>> = {
        e.host_mut()
            .and_then(|h| h.update_check_port_mut())
            .map(|p| p.update_check())
    };
    match port_result {
        Some(Ok(code)) => {
            e.write_int_result(code).map_err(|err| match err {
                CallError::Erb(err) => err,
                other => ErbError::Internal {
                    at: "system_statements::h_update_check",
                    detail: other.to_string(),
                },
            })?;
        }
        Some(Err(msg)) => {
            return Err(e.code_error(&format!("UPDATECHECK: {msg}")));
        }
        None => return Err(e.code_error("UPDATECHECK 需要宿主提供网络能力（SystemOps）")),
    }
    Ok(Action::Next)
}

/// CALLTRAIN：记录训练事件并经宿主训练端口派发（Kotlin `StatementExecutor.kt:1341-1343`
/// `ops.callTrain(arg)`；C# `Process.cs:1918-1954`）。事件台账是 headless 观测口，
/// 端口是真实宿主接缝；无端口时仅记录有界观测事件，不伪装宿主成功。
fn h_call_train<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: crate::source::StmtIdx,
) -> Result<Action, ErbError> {
    let arg = w19_eval_int(e, pc)?;
    e.w27_train.push(TrainEvent {
        kind: TrainKind::Call,
        arg,
    });
    let port_result: Option<Result<(), String>> = {
        e.host_mut()
            .and_then(|h| h.train_port_mut())
            .map(|p| p.call_train(arg))
    };
    if let Some(Err(msg)) = port_result {
        return Err(e.code_error(&format!("CALLTRAIN: {msg}")));
    }
    Ok(Action::Next)
}

/// STOPCALLTRAIN：记录停止训练事件并经宿主训练端口派发（Kotlin :1344-1346）。
fn h_stop_call_train<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: crate::source::StmtIdx,
) -> Result<Action, ErbError> {
    let _ = w19_a(e, pc)?;
    e.w27_train.push(TrainEvent {
        kind: TrainKind::Stop,
        arg: 0,
    });
    let port_result: Option<Result<(), String>> = {
        e.host_mut()
            .and_then(|h| h.train_port_mut())
            .map(|p| p.stop_call_train())
    };
    if let Some(Err(msg)) = port_result {
        return Err(e.code_error(&format!("STOPCALLTRAIN: {msg}")));
    }
    Ok(Action::Next)
}

/// DOTRAIN：记录一次训练执行请求并经宿主训练端口派发（Kotlin :1347-1354；proc 层
/// `doTrainHook` 优先于 `ops.doTrain`——proc/session 层接缝由 lead 接线，本 exec 侧
/// 提供 `TrainPort::do_train`）。训练状态门/选择交互属会话-proc 层，headless 落请求口。
fn h_dotrain<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: crate::source::StmtIdx,
) -> Result<Action, ErbError> {
    let arg = w19_eval_int(e, pc)?;
    e.w27_train.push(TrainEvent {
        kind: TrainKind::Do,
        arg,
    });
    let port_result: Option<Result<(), String>> = {
        e.host_mut()
            .and_then(|h| h.train_port_mut())
            .map(|p| p.do_train(arg))
    };
    if let Some(Err(msg)) = port_result {
        return Err(e.code_error(&format!("DOTRAIN: {msg}")));
    }
    Ok(Action::Next)
}

/// DUMPRAND：快照当前 SFMT 状态到 exec 观测字段，并写回 RANDDATA 系统数组
/// （Kotlin `StatementExecutor.kt:547-557`；C# `FunctionIdentifier.cs:1734-1799`）。
/// 写入长度取 `min(625, RANDDATA 声明容量)`，与 Kotlin `getLength(RANDDATA,-1)` 口径一致；
/// RANDDATA 未注册/零容量时仅保留快照（Kotlin 循环上界为 0，不报错）。
fn h_dumprand<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: crate::source::StmtIdx,
) -> Result<Action, ErbError> {
    let _ = w19_a(e, pc)?;
    let words = e.rng_state_words();
    e.w27_rand_dump = Some(words);
    if let Some(id) = e.sys.resolve("RANDDATA") {
        let cap = e
            .sys
            .def(id)
            .and_then(|d| d.dims.first().copied())
            .unwrap_or(words.len() as u32) as usize;
        let n = words.len().min(cap);
        for i in 0..n {
            e.sys.write_int(id, &[i as i64], words[i] as i64)?;
        }
    }
    Ok(Action::Next)
}
