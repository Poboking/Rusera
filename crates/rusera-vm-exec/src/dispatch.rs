//! 250 槽固定派发表与语句处理器（M0 基础槽、W19–W28 扩展包装槽统一在此注册）。
#![forbid(unsafe_code)]

use rusera_vm_types::{ErbError, ErbStr, ExecErrorKind, Value};
use rusera_vm_ports::host_state::{
    AudioChannel, AudioCommand, AudioPort,
};

use crate::source::*;
use crate::wait::WaitSpec;
use crate::vm::{Alignment, DataItem, KernelExec, LoopState};
pub(crate) use crate::html_line::visible_html_cells;
use crate::html_line::{html_text_from_units, split_html_display_lines};

/// 处理器执行一条语句后给 run 循环的动作。
pub(crate) enum Action {
    Next,
    Jump(StmtIdx),
    Call {
        callee: FnId,
        args: Vec<Value>,
        dst: u32,
    },
    /// A1：带形参表的调用；`bindings` 与 callee 的 `func_params` 逐位对齐（缺位 = 省略）。
    CallTyped {
        callee: FnId,
        bindings: Vec<crate::call::ArgBinding>,
        dst: u32,
        ret_str: bool,
        tail: bool,
    },
    Return {
        value: Option<Value>,
    },
    AwaitInput,
    AwaitTime {
        until_ms: u64,
    },
    Begin {
        name: ErbStr,
    },
    /// W27-L5：QUIT 家族退出（restart=重启、force=强制）；run_ext 写 quit_request 并结束帧。
    Quit {
        restart: bool,
        force: bool,
    },
    /// LOADDATA 成功后按原版 Process.cs:1860-1861 清函数栈并交还宿主进入
    /// LoadData_DataLoaded 三态（SYSTEM_LOADEND/EVENTLOAD/SHOW_SHOP）。
    LoadData,
}

pub(crate) type Handler<S> = fn(&mut KernelExec<S>, StmtIdx) -> Result<Action, ErbError>;

/// 250 槽固定派发表：未接线的槽保留 `h_unsupported` 哨兵；已接线集合见 `wired_slot_ops`。
pub(crate) struct DispatchTable<S: FlatStmtSource> {
    slots: Box<[Handler<S>; OP_COUNT]>,
}

impl<S: FlatStmtSource> DispatchTable<S> {
    pub(crate) fn new() -> Self {
        let mut slots: Box<[Handler<S>; OP_COUNT]> = Box::new([h_unsupported::<S> as Handler<S>; OP_COUNT]);
        slots[OP_NOP as usize] = h_nop::<S>;
        slots[OP_ASSIGN as usize] = h_assign::<S>;
        slots[OP_VARSET as usize] = h_varset::<S>;
        slots[OP_ADD_ASSIGN as usize] = h_compound::<S>;
        slots[OP_SUB_ASSIGN as usize] = h_compound::<S>;
        slots[OP_MUL_ASSIGN as usize] = h_compound::<S>;
        slots[OP_DIV_ASSIGN as usize] = h_compound::<S>;
        slots[OP_JUMP as usize] = h_jump::<S>;
        slots[OP_JUMP_IF_FALSE as usize] = h_jump_if_false::<S>;
        slots[OP_CALL as usize] = h_call::<S>;
        slots[OP_CALL_TYPED as usize] = h_call_typed::<S>;
        slots[OP_CALLFORM as usize] = h_callform::<S>;
        slots[OP_CALL_BY_NAME as usize] = h_call_by_name::<S>;
        slots[OP_BIT as usize] = h_bit::<S>;
        slots[OP_SPLIT as usize] = h_split::<S>;
        slots[OP_FONT_STYLE as usize] = h_fontstyle::<S>;
        slots[OP_HTML_PRINT as usize] = h_html_print::<S>;
        slots[OP_CUSTOM_DRAWLINE as usize] = h_custom_drawline::<S>;
        slots[OP_PRINT_BUTTON as usize] = h_print_button::<S>;
        slots[OP_SET_FONT as usize] = h_set_font::<S>;
        slots[OP_STRLEN_FORM as usize] = h_strlen_form::<S>;
        slots[OP_PRINT_DATA as usize] = h_print_data::<S>;
        slots[OP_ADDCHARA as usize] = crate::chara_template::h_addchara::<S>;
        slots[OP_BEGIN as usize] = h_begin::<S>;
        slots[OP_CVARSET as usize] = h_cvarset::<S>;
        slots[OP_RETURN as usize] = h_return::<S>;
        slots[OP_PRINT as usize] = h_print::<S>;
        slots[OP_PRINTV as usize] = h_printv::<S>;
        slots[OP_PRINTFORM as usize] = h_printform::<S>;
        slots[OP_BRANCH as usize] = h_branch::<S>;
        slots[OP_WHILE as usize] = h_while::<S>;
        slots[OP_WEND as usize] = h_wend::<S>;
        slots[OP_FOR as usize] = h_for::<S>;
        slots[OP_NEXT as usize] = h_next::<S>;
        slots[OP_SWITCH as usize] = h_switch::<S>;
        slots[OP_WAIT_INPUT as usize] = h_wait_input::<S>;
        slots[OP_WAIT_TIME as usize] = h_wait_time::<S>;
        slots[OP_BREAK as usize] = h_break::<S>;
        slots[OP_CONTINUE as usize] = h_continue::<S>;
        slots[OP_DO as usize] = h_do::<S>;
        slots[OP_LOOP as usize] = h_loop::<S>;
        slots[OP_RESTART as usize] = h_restart::<S>;
        slots[OP_GOTO as usize] = h_goto::<S>;
        slots[OP_DATA as usize] = h_data::<S>;
        slots[OP_DATALIST as usize] = h_datalist::<S>;
        slots[OP_STRDATA as usize] = h_strdata::<S>;
        slots[OP_RESETDATA as usize] = h_resetdata::<S>;
        slots[OP_SET_COLOR as usize] = h_setcolor::<S>;
        slots[OP_RESET_COLOR as usize] = h_resetcolor::<S>;
        slots[OP_THROW as usize] = h_throw::<S>;
        slots[OP_ASSERT as usize] = h_assert::<S>;
        slots[OP_ALIGNMENT as usize] = h_alignment::<S>;
        slots[OP_REDRAW as usize] = h_redraw::<S>;
        slots[OP_LOAD_GLOBAL as usize] = h_load_global::<S>;
        slots[OP_SAVE_GLOBAL as usize] = h_save_global::<S>;
        slots[OP_STOP_BGM as usize] = h_stop_bgm::<S>;
        slots[OP_STOP_SOUND as usize] = h_stop_sound::<S>;
        slots[OP_SET_TEXT_BG as usize] = h_set_text_bg::<S>;
        // ===== W19 派发槽注册预留段（只在本 lane 标记行下方追加本 lane 的 `slots[OP_..] = h_..::<S>;`）=====
        slots[OP_SKIP_DISP as usize] = crate::console_statements::h_skip_disp::<S>;
        slots[OP_NOSKIP as usize] = crate::console_statements::h_no_skip::<S>;
        slots[OP_END_NOSKIP as usize] = crate::console_statements::h_end_no_skip::<S>;
        slots[OP_PRINT_PLAIN as usize] = crate::console_statements::h_print_plain::<S>;
        slots[OP_REUSE_LAST_LINE as usize] = crate::console_statements::h_reuse_last_line::<S>;
        slots[OP_PRINT_FORMS as usize] = crate::console_statements::h_print_forms::<S>;
        slots[OP_SET_COLOR_BY_NAME as usize] = crate::console_statements::h_set_color_by_name::<S>;
        //
        slots[OP_TWAIT as usize] = crate::wait_statements::h_twait::<S>;
        slots[OP_AWAIT as usize] = crate::wait_statements::h_await::<S>;
        //
        slots[OP_CALL_TYPED_TRY as usize] = crate::try_call::h_call_typed_try::<S>;
        //
        //
        slots[OP_ARRAY_COPY as usize] = crate::long_statements::h_array_copy::<S>;
        slots[OP_ARRAY_SHIFT as usize] = crate::long_statements::h_array_shift::<S>;
        slots[OP_ARRAY_REMOVE as usize] = crate::long_statements::h_array_remove::<S>;
        slots[OP_SWAP as usize] = crate::long_statements::h_swap::<S>;
        slots[OP_ARRAY_SORT as usize] = crate::long_statements::h_array_sort::<S>;
        //
        //
        //
        // ===== W19 派发槽注册预留段 end =====
        // ===== W20 派发槽注册预留段（只在本 lane 标记行下方追加本 lane 的 `slots[OP_..] = ...;`） =====
        // [W20-L1]
        slots[OP_SAVE_DATA as usize] = crate::save_statements::h_save_data::<S>;
        slots[OP_LOAD_DATA as usize] = crate::save_statements::h_load_data::<S>;
        slots[OP_SAVE_LOAD_GAME as usize] = crate::save_statements::h_save_load_game::<S>;
        slots[OP_RESET_GLOBAL as usize] = crate::save_statements::h_reset_global::<S>;
        slots[OP_SAVE_VAR as usize] = crate::save_statements::h_save_var::<S>;
        slots[OP_LOAD_VAR as usize] = crate::save_statements::h_load_var::<S>;
        slots[OP_DEL_DATA as usize] = crate::save_statements::h_del_data::<S>;
        // SAVECHARA/LOADCHARA 复用 W19Long kind=3/2；覆盖 W19 注册，kind 2/3 走 save_statements，
        // 其余 kind 委托 long_statements（见 save_statements::h_w19_long 注释）。
        // W27-L5：再包一层 system_statements 包装器，截获 5/9/10/15..23 系统/调试族 kind，
        // 其余原样委托 save_statements（不改变音频 11/12/13、角色 2/3 等既有路径）。
        // W28-L4 r5：最外层再包 w28 包装器，PRINT_ABL/PALAM(kind45/46) 成功后投影到
        // 注入的 CharaDisplayPort；内层 system_statements 行为不变。
        slots[OP_W19_LONG as usize] = crate::kernel_ports::h_w19_long_w28::<S>;
        slots[OP_LOADCHARA as usize] = crate::save_statements::h_load_chara_op::<S>;
        slots[OP_SAVECHARA as usize] = crate::save_statements::h_save_chara_op::<S>;
        //
        //
        // [W20-L2]
        //
        //
        // [W20-L3]
        // CLEARLINE 补 skipPrint 门控（覆盖非标记区原 h_clearline；skip 期间不删行）。
        slots[OP_CLEARLINE as usize] = crate::clearline_skip::h_clearline_skip_gated::<S>;
        //
        //
        // [W20-L5]
        //
        //
        // ===== W20 派发槽注册预留段（只在本 lane 标记行下方追加本 lane 的 `slots[OP_..] = ...;`） end =====
        // ===== 派发槽注册预留段（只在本 lane 标记行下方追加本 lane 的 `slots[OP_..] = ...;`） =====
        // [W21-L4]
        slots[OP_W21_L4 as usize] = crate::extended_statements::h_w21_l4::<S>;
        //
        // [W21-L5]
        //
        //
        // ===== W21 派发槽注册预留段（只在本 lane 标记行下方追加本 lane 的 `slots[OP_..] = ...;`） end =====

        // [W27-L1] Flow/异常/调用族新增显式槽；BEGIN/AWAIT/GOTO/CALL/IF/RETURN/SELECTCASE/
        // CALLEVENT/CALLF/TRYCALLF 复用既有 handler（见 D:/work/w27-ledger-l1.tsv）。
        slots[OP_RETURNF as usize] = crate::flow_statements::h_returnf::<S>;
        slots[OP_RETURNFORM as usize] = crate::flow_statements::h_returnform::<S>;
        // W28-L4 r5：包一层 w28 观察包装器，内层 flow_statements 同步 SharpCall 派发不变，
        // 成功后经 AsyncCallPort 记录调用名（异步等待协议落地前的最小缝）。
        slots[OP_CALLSHARP as usize] = crate::kernel_ports::h_callsharp_w28::<S>;

        DispatchTable { slots }
    }

    #[inline]
    pub(crate) fn get(&self, op: u8) -> Handler<S> {
        let i = op as usize;
        if i < OP_COUNT {
            self.slots[i]
        } else {
            h_unsupported::<S>
        }
    }

}

/// W27-L5 收口审计探针：M0 派发槽 `op` 是否已挂真实 handler
/// （槽位函数指针不等于 [`h_unsupported`] 哨兵）。
///
/// 台账 `Implemented` 行必须能在 `DispatchTable` 找到非哨兵槽；`op` 为 exec 内部
/// M0 操作码（`source::OP_*`），不是 `rusera-vm-tables` 的 canonical 语句 id。
pub fn statement_slot_wired<S: FlatStmtSource>(op: u8) -> bool {
    // 单槽审计不分配整个 Vec：只需构造一次派发表并比较该槽的处理器指针。
    if op as usize >= OP_COUNT {
        return false;
    }
    let table = DispatchTable::<S>::new();
    !std::ptr::fn_addr_eq(table.get(op), h_unsupported::<S> as Handler<S>)
}

/// W27-L5 收口审计：当前已挂真实 handler 的全部 M0 槽位号（升序）。
pub fn wired_slot_ops<S: FlatStmtSource>() -> Vec<u8> {
    let table = DispatchTable::<S>::new();
    (0..OP_COUNT)
        .map(|i| i as u8)
        .filter(|&op| !std::ptr::fn_addr_eq(table.get(op), h_unsupported::<S> as Handler<S>))
        .collect()
}

fn h_unsupported<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let op = e.image().op(pc);
    Err(e.exec_error(
        ExecErrorKind::UnsupportedStatement,
        &format!("unsupported opcode {op} at {pc}"),
    ))
}

fn h_nop<S: FlatStmtSource>(_: &mut KernelExec<S>, _pc: StmtIdx) -> Result<Action, ErbError> {
    Ok(Action::Next)
}

fn h_assign<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    if let Some((dst, expr)) = e.image().assign_site(pc) {
        e.assign(dst, expr)?;
        return Ok(Action::Next);
    }
    match e.image().site(pc) {
        Site::SetArray { rec } => {
            e.set_array(rec)?;
            Ok(Action::Next)
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "assign site mismatch")),
    }
}

fn h_varset<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::VarSet { rec } => {
            e.exec_varset(rec)?;
            Ok(Action::Next)
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "varset site mismatch")),
    }
}

/// SETBIT/CLEARBIT/INVERTBIT 单个位项（Kotlin `StatementExecutor.kt:4516-4541`：
/// 位号必须 0..=63，否则 `第N参数(bit)超出范围(0-63)`；按 `op` 置位/清位/取反）。
fn h_bit<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::Bit { dst, op, arg_no, expr } => {
            // C# `SETBIT_Instruction`（`FunctionIdentifier.cs:749`）用 `term[i].GetIntValue(exm)`；
            // `SingleFloatTerm.GetIntValue`（`Term.cs:121-124`）为 `(long)fValue`，Real 实参须截断而非拒绝。
            let bit = e.eval_int_trunc(expr)?;
            if !(0..=63).contains(&bit) {
                return Err(e.code_error(&format!("第{arg_no}参数({bit})超出范围(0-63)")));
            }
            let v = e.read_int_var(dst)?;
            let mask = 1i64 << (bit as u32);
            let nv = match op {
                1 => v | mask,
                0 => v & !mask,
                _ => v ^ mask,
            };
            e.write_int_var(dst, nv)?;
            Ok(Action::Next)
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "bit site mismatch")),
    }
}

/// SPLIT（Kotlin `StatementExecutor.kt:2471-2491` `execSplitFlat` / `:4764-4780` `execSplit`）：
/// 按分隔串切分（空分隔符 → 整个串为唯一段；保留空段与尾段）；可选把段数写入 num 目标；
/// 按最后一维下标 `0..min(parts, cap)` 写入目标字符串数组。
fn h_split<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let Site::Split { rec } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "split site mismatch"));
    };
    let Some(r) = e.image().split_rec(rec) else {
        return Err(e.exec_error(ExecErrorKind::Internal, "split record missing"));
    };
    let target = match e.eval_value(r.target)? {
        Value::Str(s) => s,
        _ => return Err(e.exec_error(ExecErrorKind::InvalidOperand, "SPLIT target must be a string")),
    };
    let sep = match e.eval_value(r.split)? {
        Value::Str(s) => s,
        _ => return Err(e.exec_error(ExecErrorKind::InvalidOperand, "SPLIT separator must be a string")),
    };
    let tu = target.units();
    let su = sep.units();
    let parts: Vec<ErbStr> = if su.is_empty() {
        vec![target.clone()]
    } else {
        let mut out: Vec<ErbStr> = Vec::new();
        let mut start = 0usize;
        let mut i = 0usize;
        while i + su.len() <= tu.len() {
            if &tu[i..i + su.len()] == su {
                out.push(ErbStr::from_units(&tu[start..i]));
                i += su.len();
                start = i;
            } else {
                i += 1;
            }
        }
        out.push(ErbStr::from_units(&tu[start..]));
        out
    };
    if r.num_kind != 0xFF {
        let Some(v) = VarRef::from_parts(r.num_kind, r.num_index) else {
            return Err(e.exec_error(ExecErrorKind::Internal, "split num varref invalid"));
        };
        e.write_int_var(v, parts.len() as i64)?;
    }
    let Some(dst) = VarRef::from_parts(r.dst_kind, r.dst_index) else {
        return Err(e.exec_error(ExecErrorKind::Internal, "split dest varref invalid"));
    };
    // B7：系统字符串数组（如内置 RESULTS）走 SysStr 记录，容量取 store 定义末维；
    // 其余帧/全局字符串槽沿用 str_slot_cap。
    // W24-L1 后续：SPLIT 目标是 REF 形参锚点槽（如 SPLIT_F 的 `_LIST`）时，后续元素
    // 不能按 callee 的 `LocalStr(base+i)` 逐槽写——形参帧内 span 只有 1 格，index>=1
    // 会越出 callee 帧（str variable index out of range）。元素必须经该形参自己的
    // RefAlias 目标按 offset 写穿到调用方数组，容量同样受 target_len 截断。
    let dst_alias = match dst {
        VarRef::LocalStr(b) => e
            .frames
            .last()
            .copied()
            .and_then(|f| e.ref_alias_exact(&f, b, true)),
        _ => None,
    };
    let alias_base_off = match (dst, dst_alias) {
        (VarRef::LocalStr(b), Some(a)) => b.saturating_sub(a.slot) as usize,
        _ => 0,
    };
    let mut cap = if r.cap == u32::MAX {
        match dst {
            VarRef::SysStr(rec) => e.try_sys_str_slot_cap(rec)? as usize,
            _ => e.str_slot_cap(dst) as usize,
        }
    } else {
        r.cap as usize
    };
    if let Some(a) = dst_alias {
        cap = cap.min((a.target_len as usize).saturating_sub(alias_base_off));
    }
    let n = parts.len().min(cap);
    for i in 0..n {
        if let Some(a) = dst_alias {
            let off = (alias_base_off + i) as u32;
            e.ref_write_str(a.target, off, parts[i].clone())?;
            continue;
        }
        match dst {
            VarRef::LocalStr(b) => {
                let slot = VarRef::LocalStr(b.wrapping_add(i as u32));
                e.write_str_var(slot, parts[i].clone())?;
            }
            VarRef::ArgStr(b) => {
                let slot = VarRef::ArgStr(b.wrapping_add(i as u32));
                e.write_str_var(slot, parts[i].clone())?;
            }
            VarRef::GlobalStr(b) => {
                let slot = VarRef::GlobalStr(b.wrapping_add(i as u32));
                e.write_str_var(slot, parts[i].clone())?;
            }
            // B7：SPLIT 写入系统字符串数组（RESULTS 等），逐元素递增记录末维下标。
            VarRef::SysStr(rec) => {
                e.write_sys_str_element(rec, i as u32, parts[i].clone())?;
            }
            _ => return Err(e.exec_error(ExecErrorKind::Internal, "split dest is not a string array")),
        }
    }
    Ok(Action::Next)
}

fn h_compound<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let site = e.image().site(pc);
    let op_code = e.image().op(pc);
    let expected = match op_code {
        OP_ADD_ASSIGN => COP_ADD,
        OP_SUB_ASSIGN => COP_SUB,
        OP_MUL_ASSIGN => COP_MUL,
        OP_DIV_ASSIGN => COP_DIV,
        _ => 0,
    };
    match site {
        Site::Compound { op, dst, expr } => {
            if op != expected {
                return Err(e.exec_error(ExecErrorKind::SiteMismatch, "compound op mismatch"));
            }
            e.compound_assign(op, dst, expr)?;
            Ok(Action::Next)
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "compound site mismatch")),
    }
}

fn h_jump<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::Jump { target } => Ok(Action::Jump(target)),
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "jump site mismatch")),
    }
}

fn h_jump_if_false<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let site = e.image().site(pc);
    match site {
        Site::JumpIfFalse { expr, target } => {
            let b = e.eval_bool(expr)?;
            if b {
                Ok(Action::Next)
            } else {
                Ok(Action::Jump(target))
            }
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "jump-if-false site mismatch")),
    }
}

fn h_call<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let site = e.image().site(pc);
    match site {
        Site::Call {
            callee,
            arg_start,
            arg_len,
            dst,
        } => {
            let args = e.eval_args(arg_start, arg_len)?;
            Ok(Action::Call { callee, args, dst })
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "call site mismatch")),
    }
}

/// 调用点实参规格的唯一求值器（Typed / Try / ByName 共用）。
///
/// `callee=Some(id)` 时按被调形参表解析 `EXPR_REF_ARG_VALUE`（REF/值按形参类型分派）；
/// 静态 `CallTypedTry` 在绑定前尚不查形参，传 `None` 保持历史语义。
pub(crate) fn eval_call_arg_bindings_into<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    spec_start: u32,
    spec_len: u16,
    callee: Option<FnId>,
    bindings: &mut Vec<crate::call::ArgBinding>,
) -> Result<(), ErbError> {
    let total = e.image().call_arg_spec_count();
    let end = spec_start.checked_add(spec_len as u32).unwrap_or(u32::MAX);
    if end > total {
        return Err(e.exec_error(ExecErrorKind::InvalidOperand, "call arg spec range out of range"));
    }
    bindings.clear();
    for i in 0..spec_len as u32 {
        let spec = e.image().call_arg_spec(spec_start + i);
        if spec.present {
            let expr_idx = spec.expr;
            if expr_idx >= e.image().expr_count() {
                return Err(e.exec_error(ExecErrorKind::InvalidOperand, "expr index out of range"));
            }
            let rec = e.image().expr(expr_idx);
            if rec.kind == EXPR_REF_ARG {
                bindings.push(crate::call::ArgBinding::RefArg(rec.a));
            } else if rec.kind == EXPR_REF_ARG_VALUE {
                let formal_is_ref = callee.is_some_and(|id| {
                    e.image().func_params(id).get(i as usize).is_some_and(|p| p.is_ref)
                });
                if formal_is_ref {
                    bindings.push(crate::call::ArgBinding::RefArg(rec.a));
                } else {
                    bindings.push(crate::call::ArgBinding::Value(e.eval_value(rec.b)?));
                }
            } else if rec.kind == EXPR_ARG_ERROR {
                let sid = rec.a;
                if sid >= e.image().string_count() {
                    return Err(e.exec_error(ExecErrorKind::InvalidOperand, "arg error string id out of range"));
                }
                let msg = String::from_utf16_lossy(e.image().string(sid));
                return Err(e.exec_error(ExecErrorKind::InvalidOperand, &msg));
            } else {
                // 实参热路径：函数调用直进 / 整数快路 / 字符串叶子直读，失败再回落通用
                // `eval`。所有快路都保持无副作用契约（失败不写状态），语义与慢路一致。
                let mut arg_depth = 0u32;
                let value = e.eval_arg_value(expr_idx, &mut arg_depth)?;
                bindings.push(crate::call::ArgBinding::Value(value));
            }
        } else {
            bindings.push(crate::call::ArgBinding::Omitted);
        }
    }
    Ok(())
}

pub(crate) fn eval_call_arg_bindings<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    spec_start: u32,
    spec_len: u16,
    callee: Option<FnId>,
) -> Result<Vec<crate::call::ArgBinding>, ErbError> {
    let mut bindings = Vec::with_capacity(spec_len as usize);
    eval_call_arg_bindings_into(e, spec_start, spec_len, callee, &mut bindings)?;
    Ok(bindings)
}

/// A1：`OP_CALL_TYPED` 的处理器：实参按调用点规格表逐位求值（`present=false` 保持
/// 省略，由 `push_callee_typed` 按被调形参缺省表补齐）。
fn h_call_typed<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    if let Some((callee, spec_start, spec_len, dst, ret_str)) = e.image().call_typed_site(pc) {
        let tail = dst == TAIL_CALL_DST;
        let dst = if tail { NO_DST } else { dst };
        let mut bindings = std::mem::take(&mut e.call_bindings_scratch);
        if let Err(err) = eval_call_arg_bindings_into(
            e,
            spec_start,
            spec_len,
            Some(callee),
            &mut bindings,
        ) {
            e.call_bindings_scratch = bindings;
            return Err(err);
        }
        Ok(Action::CallTyped {
            callee,
            bindings,
            dst,
            ret_str,
            tail,
        })
    } else {
        Err(e.exec_error(ExecErrorKind::SiteMismatch, "typed call site mismatch"))
    }
}

/// W12：`_CALL_BY_NAME` 的处理器。名称在当前帧求值 → 运行期解析 → 命中后与
/// `OP_CALL_TYPED` 共用实参规格/绑定路径；未命中时 TRY 写 0 并跳过，否则报
/// 「没有找到指定的函数」/（CALLF 位）「没有找到行内函数」。
fn h_call_by_name<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let site = e.image().site(pc);
    match site {
        Site::CallByName {
            name,
            spec_start,
            spec_len,
            dst,
            ret_str,
            is_try,
            is_callf,
            is_jump,
        } => {
            // JUMP 位：尾调（原地替换当前帧），不写 TRY 命中位。
            let tail = is_jump;
            let name_value = e.eval_value(name)?;
            // 热路径：ASCII 函数名进栈缓冲零堆分配解析；非 ASCII/超长才回落 lossy String。
            let mut name_buf = [0u8; 128];
            let name_s: std::borrow::Cow<'_, str> = match &name_value {
                Value::Str(s) => {
                    let units = s.units();
                    if units.len() <= name_buf.len() && units.iter().all(|&u| u < 128) {
                        for (i, &u) in units.iter().enumerate() {
                            name_buf[i] = u as u8;
                        }
                        std::borrow::Cow::Borrowed(
                            std::str::from_utf8(&name_buf[..units.len()]).expect("ASCII units"),
                        )
                    } else {
                        std::borrow::Cow::Owned(String::from_utf16_lossy(units))
                    }
                }
                Value::Int(v) => std::borrow::Cow::Owned(v.to_string()),
                Value::Real(_) => {
                    return Err(e.exec_error(ExecErrorKind::InvalidOperand, "real function name unsupported"))
                }
            };
            let found = e.image().resolve_function(name_s.as_ref());
            let Some(callee) = found else {
                if is_try {
                    if dst != NO_DST {
                        if ret_str {
                            crate::try_call::write_caller_local_str_empty(e, dst)?;
                        } else {
                            crate::call::write_caller_local_int(
                                e, dst, 0, "call-by-name hit flag without caller frame",
                            )?;
                        }
                    }
                    return Ok(Action::Next);
                }
                let msg = if is_callf {
                    format!("没有找到行内函数\"{name_s}\"")
                } else {
                    format!("没有找到指定的函数\"@{name_s}\"")
                };
                return Err(e.exec_error(ExecErrorKind::UnknownFunction, &msg));
            };
            let bindings = eval_call_arg_bindings(e, spec_start, spec_len, Some(callee))?;
            if is_try && dst != NO_DST && !ret_str {
                crate::call::write_caller_local_int(
                    e, dst, 1, "call-by-name hit flag without caller frame",
                )?;
                return Ok(Action::CallTyped {
                    callee,
                    bindings,
                    dst: NO_DST,
                    ret_str: false,
                    tail,
                });
            }
            Ok(Action::CallTyped {
                callee,
                bindings,
                dst,
                ret_str,
                tail,
            })
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "call-by-name site mismatch")),
    }
}

fn h_callform<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let site = e.image().site(pc);
    match site {
        Site::CallForm {
            form,
            arg_start,
            arg_len,
            dst,
        } => {
            let name = e.expand_form(form)?;
            // 与 h_call_by_name 同口径：ASCII 名栈缓冲零堆分配解析。
            let mut name_buf = [0u8; 128];
            let units = name.units();
            let name_s: std::borrow::Cow<'_, str> =
                if units.len() <= name_buf.len() && units.iter().all(|&u| u < 128) {
                    for (i, &u) in units.iter().enumerate() {
                        name_buf[i] = u as u8;
                    }
                    std::borrow::Cow::Borrowed(
                        std::str::from_utf8(&name_buf[..units.len()]).expect("ASCII units"),
                    )
                } else {
                    std::borrow::Cow::Owned(String::from_utf16_lossy(units))
                };
            let found = e.image().resolve_function(name_s.as_ref());
            let callee = match found {
                Some(c) => c,
                None => {
                    return Err(e.exec_error(ExecErrorKind::UnknownFunction, "callform target not found"))
                }
            };
            let args = e.eval_args(arg_start, arg_len)?;
            e.counters.callforms += 1;
            Ok(Action::Call { callee, args, dst })
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "callform site mismatch")),
    }
}

fn h_return<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let site = e.image().site(pc);
    match site {
        Site::Return { expr } => {
            if expr == NO_EXPR {
                Ok(Action::Return { value: None })
            } else {
                let v = e.eval_value(expr)?;
                Ok(Action::Return { value: Some(v) })
            }
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "return site mismatch")),
    }
}

fn h_print<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let site = e.image().site(pc);
    match site {
        Site::Print { form, newline, wait } => {
            e.emit_form(form, newline || wait)?;
            e.counters.prints += 1;
            // SKIPDISP 期间 PRINTW 等待随 IS_PRINT 整体跳过（C# FunctionIdentifier.cs:35；
            // Instraction.Child.cs:185-186 入口 if(SkipPrint) return）；文本已由 emit_text 漏斗吞掉。
            if wait && !e.skip_print {
                return Ok(Action::AwaitInput);
            }
            Ok(Action::Next)
        }
        Site::PrintDefaultFore { form, newline, wait } => {
            // D 系不切换持久颜色：仅本次求值/输出的前景回落默认，样式在块产出时冻结。
            e.with_default_fore(|e| e.emit_form(form, newline || wait))?;
            e.counters.prints += 1;
            if wait && !e.skip_print {
                return Ok(Action::AwaitInput);
            }
            Ok(Action::Next)
        }
        Site::DebugPrint { form, .. } => {
            // 4.981 调试输出：求值（占位表达式/函数调用副作用）后丢弃，不写控制台、不计 prints。
            // 生产 Kotlin 的 debug 通道是 NoopDebugSink（ExecContext.kt:225）；
            // C# 只在 DebugMode 记录（EmueraConsole.cs:2122-2126，本移植 debugMode 恒 false）。
            let _ = e.expand_form(form)?;
            Ok(Action::Next)
        }
        Site::DebugPrintValue { expr, .. } => {
            // 调试输出的 EXPR_FORM 形态（宽度/对齐、动态 YenAt、字面花括号）：求值后丢弃。
            let _ = e.eval_value(expr)?;
            Ok(Action::Next)
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "print site mismatch")),
    }
}

fn h_printv<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let site = e.image().site(pc);
    match site {
        Site::PrintValue { expr, newline, wait } => {
            let v = e.eval_value(expr)?;
            e.emit_value_text(&v, newline || wait)?;
            e.counters.prints += 1;
            // SKIPDISP 期间 PRINTVW 等待随 IS_PRINT 跳过（C# FunctionIdentifier.cs:35）。
            if wait && !e.skip_print {
                return Ok(Action::AwaitInput);
            }
            Ok(Action::Next)
        }
        Site::PrintValueDefaultFore { expr, newline, wait } => {
            // 与 C# 相同，在参数求值之前进入 D 样式，期间嵌套输出亦冻结默认前景。
            e.with_default_fore(|e| {
                let v = e.eval_value(expr)?;
                e.emit_value_text(&v, newline || wait)
            })?;
            e.counters.prints += 1;
            if wait && !e.skip_print {
                return Ok(Action::AwaitInput);
            }
            Ok(Action::Next)
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "printv site mismatch")),
    }
}

fn h_printform<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let site = e.image().site(pc);
    match site {
        Site::PrintForm { form, newline, wait } => {
            e.emit_form(form, newline || wait)?;
            e.counters.prints += 1;
            // SKIPDISP 期间 PRINTFORMW 等待随 IS_PRINT 跳过（C# FunctionIdentifier.cs:35；
            // Instraction.Child.cs:185-186）；ABL.ERB:141/164 的 PRINTFORMW 即在 SKIPDISP 1 段。
            if wait && !e.skip_print {
                return Ok(Action::AwaitInput);
            }
            Ok(Action::Next)
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "printform site mismatch")),
    }
}

fn h_branch<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::Branch { expr, target } => {
            if e.eval_bool(expr)? {
                Ok(Action::Next)
            } else {
                Ok(Action::Jump(target))
            }
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "branch site mismatch")),
    }
}

fn h_while<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::WhileCheck { expr, target } => {
            if e.eval_bool(expr)? {
                Ok(Action::Next)
            } else {
                Ok(Action::Jump(target))
            }
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "while site mismatch")),
    }
}

fn h_wend<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::WhileEnd { expr, body } => {
            if e.eval_bool(expr)? {
                Ok(Action::Jump(body))
            } else {
                Ok(Action::Next)
            }
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "wend site mismatch")),
    }
}

fn h_for<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let site = e.image().site(pc);
    let Site::ForInit { rec } = site else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "for site mismatch"));
    };
    if rec >= e.image().for_rec_count() {
        return Err(e.exec_error(ExecErrorKind::InvalidOperand, "for rec out of range"));
    }
    let r = e.image().for_rec(rec);
    let start = e.eval_int(r.start)?;
    let end = e.eval_int(r.end)?;
    let step = if r.step == NO_EXPR { 1 } else { e.eval_int(r.step)? };
    if let Some(v) = r.var {
        e.write_int_var(v, start)?;
    } else {
        e.set_repeat_count(start)?;
    }
    // C# For/REND 条件：step<=0 或 end<=counter 一侧成立 且 step>=0 或 end>=counter 一侧成立则跳过。
    let skip = (step <= 0 || end <= start) && (step >= 0 || end >= start);
    if skip {
        return Ok(Action::Jump(r.next_pc + 1));
    }
    e.loops.push(LoopState {
        rec,
        counter: start,
        end,
        step,
        repeat: r.var.is_none(),
    });
    Ok(Action::Jump(r.body))
}

/// 推进循环一步：C# LoopCounter 就是循环变量本身；FOR 以当前变量值加步长（循环体内写入参与推进），
/// 仅 REPEAT 使用内核私有计数。NEXT 与 BREAK 共用本函数，防止两条出口语义漂移。
fn advance_loop<S: FlatStmtSource>(e: &mut KernelExec<S>, st: LoopState) -> Result<i64, ErbError> {
    let counter = if st.repeat {
        st.counter
    } else {
        let rec = st.rec;
        if rec >= e.image().for_rec_count() {
            return Err(e.exec_error(ExecErrorKind::InvalidOperand, "for rec out of range"));
        }
        let r = e.image().for_rec(rec);
        match r.var {
            Some(v) => e.read_int_var(v)?,
            None => st.counter,
        }
    }
    .wrapping_add(st.step);
    if st.repeat {
        e.set_repeat_count(counter)?;
    } else {
        let r = e.image().for_rec(st.rec);
        if let Some(v) = r.var {
            e.write_int_var(v, counter)?;
        }
    }
    if let Some(slot) = e.loops.last_mut() {
        slot.counter = counter;
    }
    Ok(counter)
}

/// NEXT/BREAK 共用的活动循环帧定位：栈空与 `rec` 不匹配均为 `SiteMismatch`，两条语句
/// 只保留各自的现场文案。返回 `Copy` 快照，调用方推进/判断/弹栈时不再借用 `loops`。
fn active_loop_for_rec<S: FlatStmtSource>(
    e: &KernelExec<S>,
    rec: u32,
    missing_msg: &'static str,
    mismatch_msg: &'static str,
) -> Result<LoopState, ErbError> {
    let Some(st) = e.loops.last().copied() else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, missing_msg));
    };
    if st.rec != rec {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, mismatch_msg));
    }
    Ok(st)
}

fn h_next<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let site = e.image().site(pc);
    let Site::Next { rec } = site else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "next site mismatch"));
    };
    let st = active_loop_for_rec(e, rec, "next without loop", "next loop rec mismatch")?;
    let counter = advance_loop(e, st)?;
    let cont = (st.step <= 0 || st.end > counter) && (st.step >= 0 || st.end < counter);
    if cont {
        let r = if rec < e.image().for_rec_count() {
            e.image().for_rec(rec)
        } else {
            return Err(e.exec_error(ExecErrorKind::InvalidOperand, "for rec out of range"));
        };
        Ok(Action::Jump(r.body))
    } else {
        e.loops.pop();
        Ok(Action::Next)
    }
}

fn h_switch<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let site = e.image().site(pc);
    let Site::Switch { expr, case_start, case_len, target } = site else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "switch site mismatch"));
    };
    let sel = e.eval_value(expr)?;
    let mut chosen: Option<StmtIdx> = None;
    for i in 0..case_len {
        let idx = case_start + i;
        if idx >= e.image().switch_case_count() {
            return Err(e.exec_error(ExecErrorKind::InvalidOperand, "switch case out of range"));
        }
        let c = e.image().switch_case(idx);
        let hit = match (c.kind, &sel) {
            (SWITCH_EQ_INT, Value::Int(v)) => *v == c.a,
            (SWITCH_EQ_STR, Value::Str(s)) => {
                if c.a < 0 || c.a as u32 >= e.image().string_count() {
                    return Err(e.exec_error(ExecErrorKind::InvalidOperand, "switch str case out of range"));
                }
                s.units() == e.image().string(c.a as u32)
            }
            (SWITCH_RANGE_INT, Value::Int(v)) => *v >= c.a && *v <= c.b,
            (SWITCH_ELSE, _) => true,
            _ => false,
        };
        if hit {
            chosen = Some(c.target);
            break;
        }
    }
    Ok(Action::Jump(chosen.unwrap_or(target)))
}


fn h_begin<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::Begin { expr } => {
            let name = e.eval_text(expr)?;
            Ok(Action::Begin { name })
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "begin site mismatch")),
    }
}

fn h_cvarset<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::CVarSet { rec } => e.cvar_set(rec)?,
        _ => return Err(e.exec_error(ExecErrorKind::SiteMismatch, "cvar set site mismatch")),
    }
    Ok(Action::Next)
}

fn h_wait_input<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::WaitInput => {
            // WAIT/WAITANYKEY/FORCEWAIT 带 IS_PRINT(0x2000)：SKIPDISP 期间随 PRINT 系整体跳过
            // 等待（C# FunctionIdentifier.cs:35；funcodes flag 8192；Instraction.Child.cs 各 WAIT 入口 if(SkipPrint) return）。
            if e.skip_print {
                Ok(Action::Next)
            } else {
                Ok(Action::AwaitInput)
            }
        }
        Site::Input { kind, time, def } => {
            // W27-L4：进入新输入语句前清掉上一条 ANYVALUE 互斥写回标志与整数缺省标记。
            e.input_any_value = false;
            e.wait_default_int_present = false;
            let timeout_ms = if matches!(
                kind,
                INPUT_KIND_TNUMBER | INPUT_KIND_TTEXT | INPUT_KIND_MOUSEKEY
            ) && time != NO_EXPR
            {
                e.eval_int(time)?.max(0) as u64
            } else {
                0
            };
            let spec = match kind {
                INPUT_KIND_NUMBER | INPUT_KIND_TNUMBER => {
                    let d = if def != NO_EXPR { e.eval_int(def)? } else { 0 };
                    e.wait_default_int = d;
                    // W19-L2：记录显式缺省是否存在（C# InputRequest.HasDefValue），供超时回写判定。
                    e.wait_default_int_present = def != NO_EXPR;
                    WaitSpec::Number {
                        min: i64::MIN,
                        max: i64::MAX,
                        timeout_ms,
                    }
                }
                INPUT_KIND_TEXT | INPUT_KIND_TTEXT => {
                    let d = if def != NO_EXPR {
                        e.eval_text(def)?
                    } else {
                        ErbStr::empty()
                    };
                    e.wait_default_str = d;
                    WaitSpec::Text {
                        max_len: 0,
                        timeout_ms,
                    }
                }
                // W27-L4：INPUTANY 复用 Text 草稿状态机（IME/逐字输入），提交时由
                // resume_with 按「整数→RESULT / 否则→RESULTS」互斥写回（Kotlin :781-792）。
                INPUT_KIND_ANYVALUE => {
                    e.input_any_value = true;
                    e.wait_default_str = ErbStr::empty();
                    WaitSpec::Text {
                        max_len: 0,
                        timeout_ms: 0,
                    }
                }
                // W27-L4：INPUTMOUSEKEY 无参=WaitKey；带 time>0=TimedWaitKey，
                // 超时整组写 RESULT:0..5=4,0,0,0,0,0（C# EmueraConsole.cs:1044-1048）。
                INPUT_KIND_MOUSEKEY => {
                    if timeout_ms > 0 {
                        WaitSpec::TimedWaitKey { timeout_ms }
                    } else {
                        WaitSpec::WaitKey
                    }
                }
                _ => {
                    return Err(e.exec_error(
                        ExecErrorKind::InvalidOperand,
                        "unknown input kind",
                    ))
                }
            };
            e.wait_spec = Some(spec);
            Ok(Action::AwaitInput)
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "wait site mismatch")),
    }
}

fn h_wait_time<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::WaitTime { expr } => {
            let ms = e.eval_int(expr)?;
            let until_ms = e.now_ms.saturating_add(ms.max(0) as u64);
            Ok(Action::AwaitTime { until_ms })
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "twait site mismatch")),
    }
}

/// BREAK（skia `Instraction.Child.cs:3548-3571`）：对 FOR/REPEAT 头先 `LoopCounter.ChangeValue(loopStep)` 一次再跳出；
/// WHILE/DO 无 LoopCounter 直接 `JumpTo(尾行之后)`。adapter 约定 `Site::Break{target}` = 退出点（循环尾行之后）。
fn h_break<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let Site::Break { target } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "break site mismatch"));
    };
    // 退出点前一条是 Site::Next ⇒ 被跳出的循环是 FOR/REPEAT（需要补一次计数器推进）；WhileEnd ⇒ WHILE 直接跳出。
    if target > 0 {
        if let Site::Next { rec } = e.image().site(target - 1) {
            let st = active_loop_for_rec(e, rec, "break outside loop", "break loop rec mismatch")?;
            advance_loop(e, st)?;
            e.loops.pop();
        }
    }
    Ok(Action::Jump(target))
}

/// CONTINUE（skia `Instraction.Child.cs:3573-3626`）：FOR/REPEAT → 尾行 `Site::Next`（Advance+判续）；
/// WHILE → 头行 `Site::WhileCheck`（重估条件）。adapter 约定 `target` 即上述行 pc。
fn h_continue<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let Site::Continue { target } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "continue site mismatch"));
    };
    if target >= e.image().stmt_count() {
        return Err(e.exec_error(ExecErrorKind::InvalidOperand, "continue target out of range"));
    }
    match e.image().site(target) {
        // FOR/REPEAT：尾行 Next（Advance + 判续）；WHILE/DO：头行 WhileCheck、尾行 WhileEnd 或
        // DO/LOOP 的尾行 Loop 均可（都重估条件并决定回体首/落出；C# CONTINUE 的 DO 分支在 CONTINUE 行
        // 当场重估 LOOP 条件，Instraction.Child.cs:3612-3624；跳 LOOP 行重估净效果一致）。
        Site::Next { .. } | Site::WhileCheck { .. } | Site::WhileEnd { .. } | Site::Loop { .. } => {
            Ok(Action::Jump(target))
        }
        _ => Err(e.exec_error(
            ExecErrorKind::SiteMismatch,
            "continue target is neither Next nor WhileCheck/WhileEnd/Loop",
        )),
    }
}

/// M3b DO（ENDIF 行 36 的别名 variant 2）：循环头标记，无运行时行为；LOOP 站点的 `body` 指向其后第一条语句。
fn h_do<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::Do => Ok(Action::Next),
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "do site mismatch")),
    }
}

/// M3b LOOP（40）：条件真跳回 `body`，假前进落出循环（skia `Instraction.Child.cs:3679-3684`：
/// `expArg.Term.GetIntValue(exm) != 0 → state.JumpTo(func.JumpTo)`）。无参 LOOP（`expr == NO_EXPR`）
/// 恒真回跳（Kotlin `LoopStmt.condition == null → backJump(headPc)`，ErbProgramCompiler.kt:1900-1902）。
fn h_loop<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let Site::Loop { expr, body } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "loop site mismatch"));
    };
    if body >= e.image().stmt_count() {
        return Err(e.exec_error(ExecErrorKind::InvalidOperand, "loop body out of range"));
    }
    let cond = if expr == NO_EXPR { true } else { e.eval_bool(expr)? };
    if cond {
        Ok(Action::Jump(body))
    } else {
        Ok(Action::Next)
    }
}

/// M3b RESTART（43）：跳回当前帧所属函数的入口（skia `Instraction.Child.cs:3542-3545`
/// `state.JumpTo(func.ParentLabelLine)`；同帧，局部变量与实参保留，Kotlin ErbProgramCompiler.kt:1306-1308）。
/// 本 exec 额外把本帧已入栈的 FOR/REPEAT 循环态截回 `frame.loop_base`（函数重入时循环重新初始化）。
fn h_restart<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::Restart => {
            let Some(frame) = e.frames.last().copied() else {
                return Err(e.exec_error(ExecErrorKind::Internal, "restart without frame"));
            };
            if frame.fn_id >= e.image().function_count() {
                return Err(e.exec_error(ExecErrorKind::InvalidOperand, "restart frame function out of range"));
            }
            let entry = e.image().func(frame.fn_id).entry;
            if entry >= e.image().stmt_count() {
                return Err(e.exec_error(ExecErrorKind::InvalidOperand, "restart entry out of range"));
            }
            let keep = frame.loop_base as usize;
            if e.loops.len() > keep {
                e.loops.truncate(keep);
            }
            Ok(Action::Jump(entry))
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "restart site mismatch")),
    }
}

/// M3b GOTO（38）静态 `$标签`：跳到同一函数内的语句目标（skia `Instraction.Child.cs:3894-3945`：
/// 装载期常量标签在 `func.ParentLabelLine` 的函数标签表里解析、运行期 `state.JumpTo(jumpto)`）。
/// 与 `h_jump`（emitter 内部自由跳转）的区别：运行期要求 `target ∈ [entry, end)`（当前帧函数范围）；
/// 前向/后向均可（Kotlin `emitGoto` 同为函数内绝对跳转，无回跳限制，ErbProgramCompiler.kt:1054-1058）。
fn h_goto<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let Site::Goto { target } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "goto site mismatch"));
    };
    if target >= e.image().stmt_count() {
        return Err(e.exec_error(ExecErrorKind::InvalidOperand, "goto target out of range"));
    }
    let Some(frame) = e.frames.last().copied() else {
        return Err(e.exec_error(ExecErrorKind::Internal, "goto without frame"));
    };
    if frame.fn_id >= e.image().function_count() {
        return Err(e.exec_error(ExecErrorKind::InvalidOperand, "goto frame function out of range"));
    }
    let f = e.image().func(frame.fn_id);
    if target < f.entry || target >= f.end {
        return Err(e.exec_error(ExecErrorKind::InvalidOperand, "goto target outside current function"));
    }
    Ok(Action::Jump(target))
}

/// M3b DATA / DATAFORM（166 行，variant 0/1）：向数据表登记一条未求值句柄（见 data.rs）。
fn h_data<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::Data { expr } => {
            e.insert_data_item(DataItem::Expr(expr))?;
            Ok(Action::Next)
        }
        Site::DataForm { form } => {
            e.insert_data_item(DataItem::Form(form))?;
            Ok(Action::Next)
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "data site mismatch")),
    }
}

/// M3b DATALIST / ENDLIST（167 行，variant 0/1）：开/闭多行数据组。
fn h_datalist<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::DataList => {
            e.open_data_list()?;
            Ok(Action::Next)
        }
        Site::EndList => {
            e.close_data_list()?;
            Ok(Action::Next)
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "datalist site mismatch")),
    }
}

/// M3b STRDATA（169）：数据表随机取组 → 延迟求值 → `'\n'` 连接 → 写字符串变量。
fn h_strdata<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let Site::StrData { dst } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "strdata site mismatch"));
    };
    e.strdata_select(pc, dst)?;
    Ok(Action::Next)
}

/// M3b RESETDATA（159）：复位数据表与变量（见 data.rs `exec_reset_data`）。
fn h_resetdata<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::ResetData => {
            e.exec_reset_data();
            Ok(Action::Next)
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "resetdata site mismatch")),
    }
}

/// A3 SETCOLOR/SETBGCOLOR（Kotlin `StatementExecutor.kt:477-484,1627-1645`）：
/// 单参 `rgb` = `((v & 0xFF0000)>>16, (v & 0xFF00)>>8, v & 0xFF)`；三参 r/g/b 须在 0..=255。
fn h_setcolor<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let Site::SetColor {
        back,
        single,
        r,
        g,
        b,
    } = e.image().site(pc)
    else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "setcolor site mismatch"));
    };
    let rgb = if single {
        let v = e.eval_int(r)?;
        (
            ((v & 0xFF_0000) >> 16) as u8,
            ((v & 0xFF00) >> 8) as u8,
            (v & 0xFF) as u8,
        )
    } else {
        let rr = e.eval_int(r)?;
        let gg = e.eval_int(g)?;
        let bb = e.eval_int(b)?;
        if rr < 0 || gg < 0 || bb < 0 {
            return Err(e.code_error("SETCOLOR的参数指定了小于0的值"));
        }
        if rr > 255 || gg > 255 || bb > 255 {
            return Err(e.code_error("SETCOLOR的参数指定了超过255的值"));
        }
        (rr as u8, gg as u8, bb as u8)
    };
    e.set_console_color(back, rgb);
    sync_host_style(e);
    Ok(Action::Next)
}

/// 无宿主宽度时的默认可绘宽（半角格）：199 来自桌面 golden 的 `DRAWLINESTR "-"×199` 约定。
const DRAWLINE_CELLS: usize = 199;


/// CUSTOMDRAWLINE / DRAWLINEFORM（Kotlin `StatementExecutor.kt:414-420` +
/// `LineBufferConsoleSink.printCustomBar`）：把画线串重复到可绘宽（`DRAWLINE_CELLS`
/// 半角格）并换行。
fn h_custom_drawline<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let Site::CustomDrawLine { expr } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "drawline site mismatch"));
    };
    let v = e.eval_value(expr)?;
    let Value::Str(s) = v else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "CUSTOMDRAWLINE expects string"));
    };
    let unit_text = s.to_string();
    if unit_text.is_empty() {
        return Err(e.code_error("DRAWLINE 的参数字符串不能为空"));
    }
    // 对齐 Kotlin `LineBufferConsoleSink.printCustomBar` → `barString`：
    // 把**整串**重复到控制台列宽再裁尾，而不是按末字符格宽重复整串。
    // 尤其 `DRAWLINE` 经系统伪变量 `DRAWLINESTR`（已是整行横线）降到本槽，
    // 若再按宽度重复会把整行横线复制 `clientWidth` 份，炸成成百上千行。
    let width_cells = e
        .host()
        .map(|host| host.console().client_width_cells())
        .filter(|&w| w > 0)
        .unwrap_or(DRAWLINE_CELLS as i32);
    let bar = rusera_vm_host::host_logic::console_layout::bar_string(&unit_text, width_cells);
    let out: Vec<u16> = bar.encode_utf16().collect();
    e.emit_units(out, true)?;
    e.counters.prints += 1;
    Ok(Action::Next)
}

/// PRINTBUTTON / PRINTBUTTONC / PRINTBUTTONLC（Kotlin `StatementExecutor.kt:2007-2018` +
/// `LineBufferConsoleSink.bufferButton`/`padC`）：按钮文本去掉换行后接到当前行（不换行），
/// 按钮值表达式照常求值（副作用）。文本为空时不产生可见输出。
///
/// C/LC 的定宽补齐在发射前完成：`align=1`（PRINTBUTTONC）右对齐前补空格，`align=2`
/// （PRINTBUTTONLC）左对齐后补空格；宽度取宿主样式 `print_c_length`（= `Config.PrintCLength`，
/// 默认 25，`ConfigData.cs:64`），无宿主时回退 25。按钮值到显示层的可点段传输属 host/present 面。
fn h_print_button<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let Site::PrintButton { text, word, align } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "printbutton site mismatch"));
    };
    let v = if text == NO_EXPR {
        Value::Str(ErbStr::empty())
    } else {
        e.eval_value(text)?
    };
    let Value::Str(s) = v else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "PRINTBUTTON expects string"));
    };
    let clean: Vec<u16> = s.units().iter().copied().filter(|&u| u != 0x000A).collect();
    let button_val = if word != NO_EXPR {
        Some(e.eval_value(word)?)
    } else {
        None
    };
    if clean.is_empty() {
        return Ok(Action::Next);
    }
    let width = e
        .host()
        .map(|h| h.style().print_c_length())
        .filter(|&w| w > 0)
        .unwrap_or(DEFAULT_PRINT_C_WIDTH as i64) as usize;
    let out = match align {
        1 => pad_print_button_c(&clean, true, width),
        2 => pad_print_button_c(&clean, false, width),
        _ => clean,
    };
    let (button_int, button_str) = match button_val {
        Some(Value::Int(i)) => (Some(i), String::new()),
        Some(Value::Str(s)) => (None, s.to_string()),
        Some(Value::Real(v)) => (None, v.0.to_string()),
        None => (None, String::new()),
    };
    e.emit_button_units(out, button_int, &button_str)?;
    e.counters.prints += 1;
    Ok(Action::Next)
}

/// PRINTBUTTONC/LC 定宽补齐（Kotlin `LineBufferConsoleSink.padC` :5314-5339；
/// C# `EmueraConsole.CreateTypeCString` :3246-3291）。
///
/// 格宽用半角 1 / 全角 2 近似 Shift-JIS 字节数（与 [`h_custom_drawline`] 同一口径，
/// Kotlin 注释 `LineBufferConsoleSink.kt:2084-2089`）。`align_right=true` 前补空格到 width，
/// 补后超宽则从行首裁空格；`false` 后补到 width+1 再从行尾裁到 width。**超宽正文不截断**
/// （原版只在补齐分支内裁空格，`EmueraConsole.cs:3267-3289`）。
fn pad_print_button_c(units: &[u16], align_right: bool, width_cells: usize) -> Vec<u16> {
    if width_cells == 0 || units.is_empty() {
        return units.to_vec();
    }
    let cell = |u: &u16| if *u < 0x80 { 1usize } else { 2usize };
    let display_cells = |us: &[u16]| us.iter().map(cell).sum::<usize>();
    let mut out = units.to_vec();
    let mut w = display_cells(&out);
    if align_right {
        if w < width_cells {
            let mut padded = vec![0x20u16; width_cells - w];
            padded.extend_from_slice(&out);
            out = padded;
            w = display_cells(&out);
            while w > width_cells && out.first() == Some(&0x20) {
                out.remove(0);
                w -= 1;
            }
        }
    } else if w < width_cells + 1 {
        out.extend(std::iter::repeat(0x20u16).take(width_cells + 1 - w));
        w = display_cells(&out);
        while w > width_cells && out.last() == Some(&0x20) {
            out.pop();
            w -= 1;
        }
    }
    out
}

/// `Config.PrintCLength` 缺省值（`ConfigData.cs:64`；Kotlin `DEFAULT_PRINT_C_WIDTH`）。
const DEFAULT_PRINT_C_WIDTH: usize = 25;


/// `HTML_PRINT`（Kotlin `StatementExecutor.kt:569-577` / `LineBufferConsoleSink.printHtml`）：
/// 标签解析归渲染层（Kotlin `HtmlRunFlatten`），Rust 桌面链先把 HTML 投影成可见文本 +
/// 按钮命中表：上屏正文剥掉 `<p>/<font>/<b>/<button>/<div>/<img>` 等标记、还原实体，
/// 按钮值/标签/列区间落 host sink 命中表；`<br>`/裸 LF 仍按显示行切分。
///
/// 严格语义（逐段样式/字体栈/几何）由 `rusera-vm-fn::HtmlStrictParser` 承担；本层走宽容口径
/// （认不出的标签丢标记、留文本，不抛）。
fn h_html_print<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let Site::HtmlPrint { expr, option } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "htmlprint site mismatch"));
    };
    // SKIPDISP 是整条 HTML 打印语句的门控：不投影也不登记按钮/图片、不计 prints。
    if e.skip_print {
        return Ok(Action::Next);
    }
    let v = e.eval_value(expr)?;
    let Value::Str(s) = v else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "HTML_PRINT expects string"));
    };
    let units = s.units();
    if units.is_empty() {
        return Ok(Action::Next);
    }

    if option >= 2 {
        // HTML_PRINTC / HTML_PRINTLC（Kotlin `StatementExecutor.kt:579-610` +
        // `padHtmlColumn:5470-5494`）：先把 HTML 可见宽按半角格补到 `Config.PrintCLength`
        // 一列（C 右对齐前补、LC 左对齐后补），再作为 `toPrintBuffer=true` 追加进
        // pending 行——不 flush、不按 `<br>` 切行，后续 PRINTL 才落行。
        let width = e
            .host()
            .map(|h| h.style().print_c_length())
            .filter(|&w| w > 0)
            .unwrap_or(DEFAULT_PRINT_C_WIDTH as i64) as usize;
        let cells = visible_html_cells(units);
        let pad_len = if units.is_empty() || width == 0 || cells >= width {
            0
        } else {
            width - cells
        };
        // Kotlin `LineBufferConsoleSink.printHtmlC:2735-2751`：当前 pending 行已占格数
        // 加上本列宽会超过 clientWidth 时，先把已有网格行落表，再追加本项。
        let client_width = e
            .host()
            .map(|h| h.console().line_sink().width())
            .unwrap_or(0);
        if client_width > 0 && width > 0 && e.pending_console_line_cells() > 0
            && e.pending_console_line_cells() + width > client_width as usize
        {
            e.flush_pending_console_line()?;
        }
        if e.cfg().raw_html_delta {
            // 回放模式保留原始标签单元，只在单元流中补齐列宽。
            let mut padded = Vec::with_capacity(units.len() + pad_len);
            if option == 2 {
                padded.extend(std::iter::repeat_n(0x20u16, pad_len));
                padded.extend_from_slice(units);
            } else {
                padded.extend_from_slice(units);
                padded.extend(std::iter::repeat_n(0x20u16, pad_len));
            }
            e.emit_units(padded, false)?;
        } else {
            let html = html_text_from_units(units);
            // C/LC 与普通 HTML_PRINT 共用投影：标签不进正文，按钮/图片登记到宿主。
            // option==2 右对齐先发前导空格，让潜伏的宿主 pending 列号成为按钮列偏移。
            let spaces = ErbStr::from_str(&" ".repeat(pad_len));
            if option == 2 && pad_len > 0 {
                e.emit_text(spaces.clone(), false)?;
            }
            if let Some(host) = e.host_mut() {
                host.console_mut().begin_html_print();
            }
            let visible = match e.host_mut() {
                Some(host) => host.console_mut().project_html_line(&html).visible,
                None => rusera_vm_host::host_logic::console_text::html_visible_text(&html),
            };
            if !visible.is_empty() {
                e.emit_text(ErbStr::from_str(&visible), false)?;
            }
            if option != 2 && pad_len > 0 {
                e.emit_text(spaces, false)?;
            }
        }
    } else if option != 0 {
        if e.cfg().raw_html_delta {
            // 真实回放 golden（Kotlin ConsoleSink TextSpan）保留 HTML 原文，渲染层自行展平。
            e.emit_units(units.to_vec(), false)?;
            e.counters.prints += 1;
            return Ok(Action::Next);
        }
        // option!=0（Kotlin `printHtml(text, toPrintBuffer=true)`，
        // `LineBufferConsoleSink.kt:2855-2862`）：整段原始 HTML 挂入当前 pending 显示行，不 flush、
        // 不按 `<br>` 切行，与前后 PRINT/PRINTBUTTON 合流；保留 `<div xpos>` 等布局给渲染层。
        let raw_exec = ErbStr::from_units(units);
        if let Some(host) = e.host_mut() {
            let html = html_text_from_units(units);
            host.console_mut().begin_html_print();
            host.console_mut().project_html_line_raw_owned(html);
        }
        e.emit_text(raw_exec, false)?;
    } else {
        // option==0（`LineBufferConsoleSink.kt:2863-2887`）：先 flush 尚未闭合的 pending
        // 文本（flushPending(force=false)），再把 HTML 按 `<br>`/裸 LF 切成逐条显示行，
        // 每行 isLineEnd=true。空切行只发裸 Newline（golden `<br><br>` 空行是纯 newline，
        // 无 print 载荷），非空行发 Text(可见文本)+Newline。
        e.flush_pending_console_line()?;
        if e.cfg().raw_html_delta {
            for line in split_html_display_lines(units) {
                if line.is_empty() {
                    e.emit_bare_newline()?;
                } else {
                    e.emit_units(line, true)?;
                }
            }
        } else {
            if let Some(host) = e.host_mut() {
                host.console_mut().begin_html_print();
            }
            for raw in split_html_display_lines(units) {
                if raw.is_empty() {
                    e.emit_bare_newline()?;
                    continue;
                }
                if let Some(host) = e.host_mut() {
                    let raw_str = html_text_from_units(&raw);
                    host.console_mut().project_html_line_raw_owned(raw_str);
                    e.emit_text(ErbStr::from_vec(raw), true)?;
                } else {
                    let raw_str = html_text_from_units(&raw);
                    let visible =
                        rusera_vm_host::host_logic::console_text::html_visible_text(&raw_str);
                    if visible.is_empty() {
                        e.emit_bare_newline()?;
                    } else {
                        e.emit_text(ErbStr::from_str(&visible), true)?;
                    }
                }
            }
        }
    }
    e.counters.prints += 1;
    Ok(Action::Next)
}


/// FONTSTYLE/FONTBOLD/FONTITALIC/FONTREGULAR（`Process.cs:1508-1530`；Kotlin
/// `StatementExecutor.kt:499-514`）：mode 0 替换、1/2 OR 对应位、3 复位 0。
fn h_fontstyle<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let Site::FontStyle { mode, expr } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "fontstyle site mismatch"));
    };
    match mode {
        0 => {
            let v = if expr == NO_EXPR {
                0
            } else {
                e.eval_int(expr)?
            };
            e.console_font_style = i32::try_from(v).map_err(|_| {
                e.exec_error(ExecErrorKind::InvalidOperand, "FONTSTYLE value out of i32 range")
            })?;
        }
        1 => e.console_font_style |= 1,
        2 => e.console_font_style |= 2,
        3 => e.console_font_style = 0,
        _ => return Err(e.exec_error(ExecErrorKind::SiteMismatch, "fontstyle mode invalid")),
    }
    sync_host_style(e);
    Ok(Action::Next)
}

/// W15-A SETFONT（C# `Process.cs:1531-1534`：`text = const or GetStrValue; exm.Console.SetFont(text)`；
/// Kotlin `StatementExecutor.kt:515-518`：`ctx.console.setFont(evalStr(term, ctx))`）。
///
/// 语义：求值字体名表达式（`eval_text` 按 Kotlin `evalStr` 口径把数值渲染成文本），写入
/// `console_font` 活状态；`NO_EXPR`/空串表示恢复默认字体（C# `EmueraConsole.cs:2826-2836`
/// 空串回落 `Config.FontName`，内核不持 Config，默认名解析归宿主显示层）。随后产出的
/// ConsoleChunk 经 `snapshot_chunk` 冻结该字体名。
fn h_set_font<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let Site::SetFont { expr } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "setfont site mismatch"));
    };
    let text = if expr == NO_EXPR {
        ErbStr::empty()
    } else {
        e.eval_text(expr)?
    };
    e.console_font = text;
    sync_host_style(e);
    Ok(Action::Next)
}

/// W15-K STRLEN/STRLENFORM/STRLENU/STRLENFORMU（C# `FunctionIdentifier.cs:699-729`；
/// Kotlin flat/AST 两路径 `StatementExecutor.kt:859-868` / `:3585-3594` 均写 `RESULT[0]`）。
///
/// `unicode=true`（U 后缀）取 UTF-16 码元数（Kotlin `text.length`）；否则取界面语言码页
/// 字节数（Kotlin `strLenLang`，本内核当前仅 CP932 表，见 `form_render::strlen_cp932`；
/// 936/949/950 码页缺表，TODO(verify) 由宿主语言配置注入）。
fn h_strlen_form<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let Site::StrlenForm { expr, unicode } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "strlenform site mismatch"));
    };
    let text = if expr == NO_EXPR {
        ErbStr::empty()
    } else {
        e.eval_text(expr)?
    };
    let len = if unicode {
        text.units().len() as i64
    } else {
        let strlen = e
            .cfg()
            .form_codec
            .map(|cp| cp.strlen_fn())
            .unwrap_or(crate::form_render::strlen_cp932);
        strlen(text.units()) as i64
    };
    e.write_int_result(len).map_err(|err| match err {
        crate::error::CallError::Erb(inner) => inner,
        other => e.exec_error(ExecErrorKind::Internal, &other.to_string()),
    })?;
    Ok(Action::Next)
}

/// W15-B PRINTDATA*（C# `FunctionIdentifier.cs:270-319`；Kotlin `StatementExecutor.kt:1833-1892`）：
/// 选组、逐行发射、L/W 换行与等待，逻辑收敛在 `data_print.rs`。
fn h_print_data<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let Site::PrintData { dest, newline, wait, is_d, is_k } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "printdata site mismatch"));
    };
    e.exec_print_data(pc, dest, newline, wait, is_d, is_k)
}

/// A3 RESETCOLOR/RESETBGCOLOR（Kotlin `StatementExecutor.kt:493-497`）。
fn h_resetcolor<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::ResetColor { back } => {
            e.reset_console_color(back);
            sync_host_style(e);
            Ok(Action::Next)
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "resetcolor site mismatch")),
    }
}

/// A3 THROW（Kotlin `StatementExecutor.kt:1193-1197`）：展开模板 form 后作为 CodeEE 消息抛出。
fn h_throw<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::Throw { form } => {
            let message = e.expand_form(form)?;
            Err(e.code_error_text(message))
        }
        Site::ThrowValue { expr } => {
            // THROW 的 EXPR_FORM 形态（宽度/对齐、动态 YenAt、字面花括号）：先求值再抛。
            let message = match e.eval_value(expr)? {
                Value::Str(s) => s,
                _ => return Err(e.exec_error(ExecErrorKind::SiteMismatch, "throwv expr must be string")),
            };
            Err(e.code_error_text(message))
        }
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "throw site mismatch")),
    }
}

/// A3 ASSERT（Kotlin `StatementExecutor.kt:1190-1192`）：条件为 0 时抛 CodeEE。
fn h_assert<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let Site::Assert { cond } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "assert site mismatch"));
    };
    if e.eval_int(cond)? == 0 {
        return Err(e.code_error("ASSERT的参数为0"));
    }
    Ok(Action::Next)
}

/// W17-L1：把 exec 活样式状态镜像到宿主 `StyleStatePort` 快照。
///
/// 真实断链：语料 `@HTMLP` 默认分支（`HTML_PRINT_Components.ERB`）直接把
/// `CURRENTALIGN()` 的大写返回值拼进 `<p align='...'>`；`CURRENTALIGN` 走
/// `rusera-vm-builtins::stateful::style` 读宿主 `HostStyleState.snapshot`
/// （`ConsoleStyleSnapshot.alignment` 默认 0=LEFT），而 ALIGNMENT/SETCOLOR/...
/// 语句原先只写 exec 自有 `console_*` 字段，宿主快照停在默认值，导致
/// idx76 G `<p align='CENTER'>` vs A `align='LEFT'`。
///
/// 只经既有 `e.host_mut().style_mut().snapshot_mut()` 写同一快照，不新增重复状态；
/// 宿主未注入时 no-op（有状态内建维持 Unsupported 口径）。字段映射：
/// - `fore`/`back`：`Option<(u8,u8,u8)>` → `Option<[u8;3]>`（RESETCOLOR 清 None）；
/// - `font_style_mask`：FONTSTYLE 位掩码（1 粗/2 斜/4 删除/8 下划线）；
/// - `font_name`：仅显式 SETFONT 非空时镜像；空串=回落宿主默认字体，exec 不复制 L5
///   出厂默认名（`ConsoleStyleSnapshot::default` 的 ＭＳ ゴシック），也不用空串覆盖宿主
///   已由 L2/L5 按 emuera.config `FONT NAME` 播种的值（C# `EmueraConsole.cs:2826-2836`）；
///   显式 SETFONT 后再 SETFONT "" 的「重置回 config 默认」需 L5 宿主提供 reset 入口（见交付）；
/// - `alignment`：Left=0 / Center=1 / Right=其余（`CurrentAlignMethod` 3770-3791）；
/// - `redraw`：REDRAW 整型（CURRENTREDRAW 非 0→1）。
/// `def_fore`/`def_back`/`focus` 由宿主持有、exec 不跟踪，绝不覆盖。
/// TEXT_BGC（正文衬底）不在 `ConsoleStyleSnapshot` 内，经 `ConsoleChunk.text_bg`
/// 走显示层；宿主快照侧扩展点见交付「跨所有权待接线」（L5 `rusera-vm-host`）。
pub(crate) fn sync_host_style<S: FlatStmtSource>(e: &mut KernelExec<S>) {
    // 先把 exec 侧值读出（不可变借用），再借 host 可变写快照，避免借用冲突。
    let fore = e.console_fore.map(|(r, g, b)| [r, g, b]);
    let back = e.console_back.map(|(r, g, b)| [r, g, b]);
    let font_style_mask = i64::from(e.console_font_style);
    // 空字体 = 未显式指定：保留宿主快照当前值（L2/L5 已按 config 播种，或宿主出厂默认），
    // exec 不把 L5 出厂默认名复制进来，避免覆盖 config 字体。
    let font_name = if e.console_font.is_empty() {
        None
    } else {
        Some(e.console_font.clone())
    };
    let alignment = match e.console_alignment {
        Alignment::Left => 0,
        Alignment::Center => 1,
        Alignment::Right => 2,
    };
    let redraw = e.console_redraw;
    let Some(host) = e.host_mut() else { return };
    {
        let snap = host.style_mut().snapshot_mut();
        snap.fore = fore;
        snap.back = back;
        snap.font_style_mask = font_style_mask;
        if let Some(name) = font_name {
            snap.font_name = name;
        }
        snap.alignment = alignment;
        snap.redraw = redraw;
    }
    // W25-L4 C3：同一快照即时扇出到 ConsolePort/sink 打印状态机，使 SETCOLOR/SETFONT/
    // ALIGNMENT/RESET*/REDRAW 后、下一条 PRINT 前 sink 活样式也已更新（与逐块冻结样式互补）。
    let applied = host.style().snapshot().clone();
    use rusera_vm_ports::host_state::ConsolePort;
    host.console_mut().console_apply_style(&applied);
}

/// A3 ALIGNMENT（Kotlin `StatementExecutor.kt:519-527`）：LEFT/CENTER/RIGHT（大写比较）。
fn h_alignment<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let Site::Alignment { expr } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "alignment site mismatch"));
    };
    let text = e.eval_text(expr)?;
    let upper = String::from_utf16_lossy(text.units()).to_uppercase();
    let align = match upper.as_str() {
        "LEFT" => Alignment::Left,
        "CENTER" => Alignment::Center,
        "RIGHT" => Alignment::Right,
        _ => {
            let mut msg: Vec<u16> = "没有定义ALIGNMENT的关键字\"".encode_utf16().collect();
            msg.extend_from_slice(text.units());
            msg.extend("\"".encode_utf16());
            return Err(e.code_error_text(rusera_vm_types::ErbStr::from_units(&msg)));
        }
    };
    e.console_alignment = align;
    sync_host_style(e);
    Ok(Action::Next)
}

/// A3 REDRAW（Kotlin `StatementExecutor.kt:529-531`）：整型模式写入控制台重绘状态。
fn h_redraw<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let Site::Redraw { expr } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "redraw site mismatch"));
    };
    let v = e.eval_int(expr)?;
    e.console_redraw = v;
    sync_host_style(e);
    // 帧门开/关与定格快照只在 REDRAW 语句入口驱动（sync_host_style 在 SETCOLOR/ALIGNMENT
    // 后也调用，不可挂副作用）；C# EmueraConsole.cs:1693-1707,1805-1806。
    let mode = e.console_redraw;
    if let Some(host) = e.host_mut() {
        host.console_mut().apply_redraw_gate(mode);
    }
    Ok(Action::Next)
}

/// A3 LOADGLOBAL（C# `FunctionIdentifier.cs:1815-1834`；`VariableEvaluator.cs:2513-2589`）：
/// `load_global` 成功（true）写 1、否则写 0 到 `dst`（运行期恒为 `RESULT[0]`）。
/// 无档/类别不符/唯一码不符/版本不符/读异常都只是落 0，不抛错。
fn h_load_global<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let Site::LoadGlobal { dst } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "loadglobal site mismatch"));
    };
    let ok = e.load_global();
    e.write_int_var(dst, i64::from(ok))?;
    Ok(Action::Next)
}

/// A3 SAVEGLOBAL（C# `FunctionIdentifier.cs:1801-1813`；`VariableEvaluator.cs:2474-2511`）：
/// 无钩子或钩子报错 → `CodeEE(ErrorSavingGlobalData)`（`Lang.cs:1502`）。
fn h_save_global<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    if !matches!(e.image().site(pc), Site::SaveGlobal) {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "saveglobal site mismatch"));
    }
    e.save_global()?;
    Ok(Action::Next)
}

/// A3 STOPBGM（Kotlin `StatementExecutor.kt:1227-1229` / `:3943-3945` → `ctx.sound.stopBgm()`；
/// C# `FunctionIdentifier.cs:2706-2718`：`GlobalStatic.Bgm.stop()`，`GlobalStatic.cs:44`
/// 的 `Bgm` 在 C# 恒非空）。宿主注入时经 `AudioPort::apply(Bgm, Stop)` 停播；
/// 未注入宿主时等价 Kotlin 缺省 NoopSoundSink（空实现）。
fn h_stop_bgm<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    if !matches!(e.image().site(pc), Site::StopBgm) {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "stopbgm site mismatch"));
    }
    if let Some(host) = e.host_mut() {
        host.audio_mut().apply(AudioChannel::Bgm, AudioCommand::Stop);
    }
    Ok(Action::Next)
}

/// A3 STOPSOUND（Kotlin `StatementExecutor.kt:1221-1223` / `:3937-3939` → `ctx.sound.stopSound()`；
/// C# `FunctionIdentifier.cs:2654-2676`）：先把 `GlobalStatic.Sound` 的 10 个空槽都
/// materialize（`info` 的空槽 Factory 语义，`audio.rs` 同 `Creator.Method.cs:9913-9980`），
/// 再只停正在播的声道（Kotlin `SoundChannelTable.kt:143-153`）。
fn h_stop_sound<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    if !matches!(e.image().site(pc), Site::StopSound) {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "stopsound site mismatch"));
    }
    if let Some(host) = e.host_mut() {
        let audio = host.audio_mut();
        let count = audio.sound_channel_count();
        for i in 0..count {
            let channel = AudioChannel::Sound(i);
            crate::long_statements::materialize_audio_slot(audio, channel);
            if audio.is_playing(channel) {
                audio.apply(channel, AudioCommand::Stop);
            }
        }
    }
    Ok(Action::Next)
}

/// TEXT_BGC_ON/OFF（Kotlin `StatementExecutor.kt:611-626`）：求值 `rgb` 与不透明度百分比
/// 两整数；`rgb < 0`（OFF 的关闭哨兵 `(-1, 0)`）清除正文区背景色，否则记录原样两值
/// （Kotlin `GraphicsSink.kt:215-232` 本层只转发两整数，alpha 折算归渲染侧）。
fn h_set_text_bg<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    let Site::SetTextBg { rgb, opacity } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "settextbg site mismatch"));
    };
    let rgb = e.eval_int(rgb)?;
    let opacity = e.eval_int(opacity)?;
    e.set_console_text_bg(rgb, opacity);
    Ok(Action::Next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::FlatImage;
    use crate::ExecConfig;

    #[test]
    fn table_has_250_slots_with_exact_wired_handler_set() {
        let t: DispatchTable<FlatImage> = DispatchTable::new();
        assert_eq!(OP_COUNT, 250);
        // 已挂接槽的完整预期清单：任何槽被意外覆盖回 h_unsupported、或多挂一个槽都会红。
        // 244/245 是 lowering 扩展槽（LOADCHARA/SAVECHARA），不在 canonical 250 个语句名里。
        let expected_wired: [u8; 88] = [
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22,
            23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43,
            44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64,
            65, 79, 80, 87, 95, 96, 97, 98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 220,
            241, 242, 243, 244, 245,
        ];
        let unsupported = h_unsupported::<FlatImage> as Handler<FlatImage>;
        let actual_wired: Vec<u8> = (0..OP_COUNT as u8)
            .filter(|&op| !std::ptr::fn_addr_eq(t.get(op), unsupported))
            .collect();
        assert_eq!(actual_wired, expected_wired);
        // 250..=255 越界槽返回 h_unsupported（run 在此之前已报 InvalidOpcode）。
        assert_eq!(t.get(250) as usize, unsupported as usize);
        assert_eq!(t.get(255) as usize, unsupported as usize);
    }


    // ---- W17-L1：ALIGNMENT 同步宿主 StyleState 快照（CURRENTALIGN 断链）----

    fn alignment_program(value: &str) -> FlatImage {
        let mut b = ProgramBuilder::new();
        b.globals(0, 0);
        let expr = b.str_const(value);
        b.add_stmt(OP_ALIGNMENT, Site::Alignment { expr });
        b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
        let end = b.stmt_count();
        b.add_func(FuncMeta {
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
        b.finish().expect("valid image")
    }

    #[test]
    fn alignment_center_syncs_host_snapshot_to_one() {
        let img = alignment_program("CENTER");
        let mut exec = KernelExec::new(img, ExecConfig::default());
        exec.set_host(rusera_vm_host::HostBundle::new());
        let out = exec.call_function("MAIN", 100_000, 0);
        assert!(out.is_ok(), "ALIGNMENT CENTER 不应报错: {out:?}");
        assert_eq!(exec.console_alignment(), Alignment::Center);
        assert_eq!(exec.host().expect("host injected").style().snapshot().alignment, 1);
    }

    #[test]
    fn alignment_right_syncs_host_snapshot_to_other() {
        let img = alignment_program("RIGHT");
        let mut exec = KernelExec::new(img, ExecConfig::default());
        exec.set_host(rusera_vm_host::HostBundle::new());
        let out = exec.call_function("MAIN", 100_000, 0);
        assert!(out.is_ok(), "ALIGNMENT RIGHT 不应报错: {out:?}");
        assert_eq!(exec.console_alignment(), Alignment::Right);
        // CURRENTALIGN 口径：0=LEFT、1=CENTER、其余=RIGHT。
        assert_eq!(exec.host().expect("host injected").style().snapshot().alignment, 2);
    }

    #[test]
    fn alignment_without_host_does_not_panic() {
        let img = alignment_program("LEFT");
        let mut exec = KernelExec::new(img, ExecConfig::default());
        let out = exec.call_function("MAIN", 100_000, 0);
        assert!(out.is_ok(), "无宿主时 ALIGNMENT 仍应写 exec 状态: {out:?}");
        assert_eq!(exec.console_alignment(), Alignment::Left);
        assert!(exec.host().is_none());
    }

    #[test]
    fn alignment_invalid_keyword_reports_code_error_and_keeps_state() {
        let img = alignment_program("DIAGONAL");
        let mut exec = KernelExec::new(img, ExecConfig::default());
        exec.set_host(rusera_vm_host::HostBundle::new());
        let err = exec.call_function("MAIN", 100_000, 0).expect_err("非法关键字必须 CodeEE");
        let msg = err.to_string();
        assert!(msg.contains("没有定义ALIGNMENT的关键字") && msg.contains("DIAGONAL"), "got: {msg}");
        assert_eq!(exec.console_alignment(), Alignment::Left, "失败不得改状态");
    }

    // ---- W28-L4 r12：PRINTBUTTONC/LC 定宽 padding（EmueraConsole.cs:3246-3291）----

    fn u16s_vec(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn cell_count(us: &[u16]) -> usize {
        us.iter().map(|u| if *u < 0x80 { 1 } else { 2 }).sum()
    }

    #[test]
    fn print_button_c_right_pads_leading_spaces() {
        let out = pad_print_button_c(&u16s_vec("ab"), true, 5);
        assert_eq!(out, u16s_vec("   ab"));
        assert_eq!(cell_count(&out), 5);
    }

    #[test]
    fn print_button_lc_left_pads_trailing_spaces_to_width() {
        let out = pad_print_button_c(&u16s_vec("ab"), false, 5);
        assert_eq!(out, u16s_vec("ab   ")); // 2 格正文 + 3 空格 = 5
        assert_eq!(cell_count(&out), 5);
    }

    #[test]
    fn print_button_c_fullwidth_counts_two_cells() {
        // 全角「あ」= 2 格，width=5 右补 3 个半角空格。
        let out = pad_print_button_c(&u16s_vec("あ"), true, 5);
        assert_eq!(out, u16s_vec("   あ"));
        assert_eq!(cell_count(&out), 5);
    }

    #[test]
    fn print_button_c_does_not_truncate_overwide_text() {
        let src = u16s_vec("abcdef"); // 6 格 > width 3
        assert_eq!(pad_print_button_c(&src, true, 3), src);
        assert_eq!(pad_print_button_c(&src, false, 3), src);
    }

    #[test]
    fn print_button_c_zero_width_and_empty_are_noop() {
        let src = u16s_vec("ab");
        assert_eq!(pad_print_button_c(&src, true, 0), src);
        assert_eq!(pad_print_button_c(&[], true, 5), Vec::<u16>::new());
    }
}
