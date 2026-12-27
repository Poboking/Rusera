//! W19-L3 P0-5：TRYCALL 族 `_CALL` bit31（flags `0x80000000`）静态调用处理器。
//!
//! 语义权威（以 C#/Kotlin 为准）：
//! - Kotlin `core-vm/.../code/Vm.kt:2179-2201`：静态 `_CALL`（op 22）处理器**不读 bit31**，
//!   已解析静态目标的 TRY 位运行期惰性；`ErbProgramCompiler.kt:2158-2164` 同口径
//!   （bit31 唯一读者是链接期未解析导入的降级判）。
//! - C# `reference/emuera-cs/.../FunctionIdentifier.cs:3577-3598`：`isTry` 且被调为 null
//!   时跳过（`return`）；命中则 `IntoFunction` 正常进帧。
//! - Kotlin `ProcessRuntime.kt:1831`「VM 不 catch（控制转移/错误一律穿到调用方）」：
//!   被调函数体内部 THROW 等 CodeEE 由主循环上抛，本处理器不吞内部 Fault。
//! - 未定义目标的吞掉 + 写结果照 `_CALL_BY_NAME` 的 is_try 模式
//!   （`dispatch.rs` `h_call_by_name`：miss 写 0 并 `Action::Next`）。
#![forbid(unsafe_code)]

use rusera_vm_types::{ErbError, ErbStr, ExecErrorKind};

use crate::call::ArgBinding;
use crate::dispatch::Action;
use crate::source::{FlatStmtSource, Site, StmtIdx, NO_DST, TAIL_CALL_DST};
use crate::vm::KernelExec;

/// 求值 `CallTypedTry` 站点的实参规格（与 `h_call_typed` 同一套 REF/ARG_ERROR/值分支）。
fn eval_typed_bindings<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    spec_start: u32,
    spec_len: u16,
) -> Result<Vec<ArgBinding>, ErbError> {
    crate::dispatch::eval_call_arg_bindings(e, spec_start, spec_len, None)
}

/// TRY 静态调用的未定义降级：把 0 写回调用方 int 局部槽（照 `h_call_by_name` miss 约定）。
fn write_caller_local_int<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    dst: u32,
    value: i64,
) -> Result<(), ErbError> {
    let Some(f) = e.frames.last().copied() else {
        return Err(e.exec_error(ExecErrorKind::Internal, "try call miss without caller frame"));
    };
    if dst >= f.int_len {
        return Err(e.exec_error(ExecErrorKind::InvalidOperand, "return dst out of range"));
    }
    e.locals_int[(f.int_base + dst) as usize] = value;
    Ok(())
}

/// TRY 未命中且调用位为 STR_RET：结果是空串（不是 INT 槽的 0），槽位域必须按字符串长度校验。
pub(crate) fn write_caller_local_str_empty<S: FlatStmtSource>(e: &mut KernelExec<S>, dst: u32) -> Result<(), ErbError> {
    let Some(f) = e.frames.last().copied() else {
        return Err(e.exec_error(ExecErrorKind::Internal, "try call miss without caller frame"));
    };
    if dst >= f.str_len {
        return Err(e.exec_error(ExecErrorKind::InvalidOperand, "return dst out of range"));
    }
    let idx = (f.str_base + dst) as usize;
    let Some(slot) = e.locals_str.get_mut(idx) else {
        return Err(e.exec_error(ExecErrorKind::InvalidOperand, "return dst out of range"));
    };
    *slot = ErbStr::empty();
    Ok(())
}

/// W19-L3 P0-5：`OP_CALL_TYPED_TRY` 处理器。
///
/// 有效静态被调：与 `OP_CALL_TYPED` 同路径进帧（bit31 运行期惰性，见模块头锚点）。
/// 越界被调（未定义）且 `is_try`：吞掉、写 0、继续调用方下一条；非 try 仍报 UnknownFunction。
pub(crate) fn h_call_typed_try<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let site = e.image().site(pc);
    let Site::CallTypedTry {
        callee,
        spec_start,
        spec_len,
        dst,
        ret_str,
        is_try,
    } = site
    else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "typed try call site mismatch"));
    };

    // 未定义被调（静态下标越界）：TRY 吞掉并写结果 0（C# FunctionIdentifier.cs:3577-3584
    // isTry + null callee → 跳过；Rust 侧照 _CALL_BY_NAME miss 写 0 约定）。
    if callee >= e.image().function_count() {
        if is_try {
            if dst != NO_DST && dst != TAIL_CALL_DST {
                if ret_str {
                    write_caller_local_str_empty(e, dst)?;
                } else {
                    write_caller_local_int(e, dst, 0)?;
                }
            }
            return Ok(Action::Next);
        }
        return Err(e.exec_error(ExecErrorKind::UnknownFunction, "callee function id out of range"));
    }

    let tail = dst == TAIL_CALL_DST;
    let dst = if tail { NO_DST } else { dst };
    let bindings = eval_typed_bindings(e, spec_start, spec_len)?;
    // 有效静态目标：bit31 不改变进帧/返回语义；被调内 THROW 不在这里吞（VM 不 catch）。
    let _ = is_try;
    Ok(Action::CallTyped {
        callee,
        bindings,
        dst,
        ret_str,
        tail,
    })
}
