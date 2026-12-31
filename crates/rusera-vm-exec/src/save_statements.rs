//! W20-L1 存档/读档语句族 exec 处理器（`SAVEDATA`/`LOADDATA`/`SAVELOADGAME`/
//! `RESETGLOBAL`/`SAVEVAR`/`LOADVAR`/`DELDATA`，以及复用 W19Long 站点的
//! `SAVECHARA`/`LOADCHARA`）。
//!
//! 本模块只做「站点解包 → 表达式求值 → `KernelExec` 委托方法 → RESULT 写回」；
//! 参数校验、错误通道收敛与真实文件 IO 分别在 [`crate::game_save`] 与
//! `rusera-vm-save::game_save::FsGameSave`。
#![forbid(unsafe_code)]

use rusera_vm_types::{ErbError, ExecErrorKind};

use crate::dispatch::Action;
use crate::source::{FlatStmtSource, Site, StmtIdx, VarRef, NO_EXPR};
use crate::vm::KernelExec;
use crate::long_statements::long_kind::{LOAD_CHARA, SAVE_CHARA};

fn utf16_exact<S: FlatStmtSource>(
    e: &KernelExec<S>,
    units: &[u16],
    field: &str,
) -> Result<String, ErbError> {
    String::from_utf16(units).map_err(|_| {
        e.exec_error(
            ExecErrorKind::InvalidOperand,
            &format!("{field}: unpaired UTF-16 surrogate cannot be stored as Rust text"),
        )
    })
}

/// SAVEDATA(slot, saveText)。C# `Process.cs:1327-1349`（校验）+ `VariableEvaluator.cs:2644-2686`。
pub(crate) fn h_save_data<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let Site::SaveData { slot, text } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "savedata site mismatch"));
    };
    let slot = e.eval_int(slot)?;
    let raw = e.eval_text(text)?;
    let text = utf16_exact(e, raw.units(), "savedata text")?;
    e.save_data(slot, &text)?;
    Ok(Action::Next)
}

/// LOADDATA(slot)。C# `Process.cs:1841-1860` + `VariableEvaluator.cs:2687-2730`。
pub(crate) fn h_load_data<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let Site::LoadData { slot } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "loaddata site mismatch"));
    };
    let slot = e.eval_int(slot)?;
    e.load_data(slot)?;
    // Process.cs:1860-1861：装载成功后 ClearFunctionList() + SystemState=LoadData_DataLoaded，
    // 当前脚本必须终止并由宿主泵读档三态，不能继续执行读档菜单后续语句。
    Ok(Action::LoadData)
}

/// SAVEGAME / LOADGAME / SAVELOADGAME（无参菜单态；`save` 选存/读）。
pub(crate) fn h_save_load_game<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let Site::SaveLoadGame { save } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "saveloadgame site mismatch"));
    };
    if save {
        e.save_game()?;
    } else {
        e.load_game()?;
    }
    Ok(Action::Next)
}

/// RESETGLOBAL（无载荷）。C# `VariableEvaluator.cs:1348`。
pub(crate) fn h_reset_global<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    if !matches!(e.image().site(pc), Site::ResetGlobal) {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "resetglobal site mismatch"));
    }
    e.reset_global_data();
    Ok(Action::Next)
}

/// SAVEVAR(name, mes)。C# `VariableEvaluator.cs:2332-2408`（宿主经 Var 域抓取）。
pub(crate) fn h_save_var<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let (name, mes, var_names) = match e.image().site(pc) {
        Site::SaveVar { name, mes, .. } => (name, mes, Vec::new()),
        Site::SaveVarList { name, mes, names_start, names_len } => {
            let end = names_start.checked_add(names_len).ok_or_else(|| {
                e.exec_error(ExecErrorKind::InvalidOperand, "savevar names range overflow")
            })?;
            let mut names = Vec::with_capacity(names_len as usize);
            for idx in names_start..end {
                let value = e.image().savevar_name(idx).ok_or_else(|| {
                    e.exec_error(ExecErrorKind::InvalidOperand, "savevar name side table out of range")
                })?;
                names.push(value.to_string());
            }
            (name, mes, names)
        }
        _ => return Err(e.exec_error(ExecErrorKind::SiteMismatch, "savevar site mismatch")),
    };
    let raw_name = e.eval_text(name)?;
    let name = utf16_exact(e, raw_name.units(), "savevar name")?;
    let raw_mes = e.eval_text(mes)?;
    let mes = utf16_exact(e, raw_mes.units(), "savevar message")?;
    // 无后缀子集（Site::SaveVar）仍是全量；带名字子集由 runtime 填 savevar_names 侧表并由
    // Site::SaveVarList 传入，不再丢弃 erbcc ArgBody::SaveVar.strings。
    e.save_var(&name, &mes, &var_names)?;
    Ok(Action::Next)
}

/// LOADVAR(name)；成功写 `RESULT[0]=1`，失败 0。
pub(crate) fn h_load_var<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let Site::LoadVar { name } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "loadvar site mismatch"));
    };
    let raw_name = e.eval_text(name)?;
    let name = utf16_exact(e, raw_name.units(), "loadvar name")?;
    let ok = e.load_var(&name);
    e.write_int_var(VarRef::GlobalInt(0), i64::from(ok))?;
    Ok(Action::Next)
}

/// DELDATA(slot)。C# `VariableEvaluator.cs:2687-2730`（只读 → CodeEE）。
pub(crate) fn h_del_data<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    let Site::DelData { slot } = e.image().site(pc) else {
        return Err(e.exec_error(ExecErrorKind::SiteMismatch, "deldata site mismatch"));
    };
    let slot = e.eval_int(slot)?;
    e.delete_data(slot)?;
    Ok(Action::Next)
}

/// SAVECHARA(name, mes, firstChara)。C# `VariableEvaluator.cs:2248-2283` 的 `SaveChara`
/// 是 void（**不写 RESULT**）；成功/失败由宿主钩子返回值表达（`KernelExec::save_chara`），
/// 语句处理器只负责解包与调用。复用 W19Long [`SAVE_CHARA`] 站点（lower_stmt 既有 W19 占位臂）。
fn h_save_chara<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    name_expr: crate::source::ExprIdx,
    mes_expr: crate::source::ExprIdx,
    chara_expr: crate::source::ExprIdx,
) -> Result<Action, ErbError> {
    let raw_name = e.eval_text(name_expr)?;
    let name = utf16_exact(e, raw_name.units(), "savechara name")?;
    let raw_mes = e.eval_text(mes_expr)?;
    let mes = utf16_exact(e, raw_mes.units(), "savechara message")?;
    let chara = if chara_expr == NO_EXPR {
        Vec::new()
    } else {
        vec![e.eval_int(chara_expr)?]
    };
    let _ok = e.save_chara(&name, &mes, &chara);
    Ok(Action::Next)
}

/// LOADCHARA(name)；成功写 `RESULT[0]=1`，失败 0。复用 W19Long [`LOAD_CHARA`] 站点。
fn h_load_chara<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    name_expr: crate::source::ExprIdx,
) -> Result<Action, ErbError> {
    let raw_name = e.eval_text(name_expr)?;
    let name = utf16_exact(e, raw_name.units(), "loadchara name")?;
    let ok = e.load_chara(&name);
    e.write_int_var(VarRef::GlobalInt(0), i64::from(ok))?;
    Ok(Action::Next)
}

/// W20-L1 接管 `OP_W19_LONG`：[`LOAD_CHARA`]/[`SAVE_CHARA`] 走本 lane 存档钩子；
/// 其余 kind 原样委托 W19-L4 处理器（DELCHARA/RESET_STAIN/RANDOMIZE/... 不受影响）。
///
/// 之所以在 `[W20-L1]` 派发标记块里重注册该槽：`lower_stmt.rs` 的 LOADCHARA/SAVECHARA
/// 占位臂位于 W19 非标记区（L3 所有权），Rust match 首臂优先，无法在 W20 标记段追加同名臂；
/// 故在 exec 派发层用包装器分流，运行期 lowering 保持既有 W19Long 站点不变。
pub(crate) fn h_w19_long<S: FlatStmtSource>(
    e: &mut KernelExec<S>,
    pc: StmtIdx,
) -> Result<Action, ErbError> {
    if let Site::W19Long { kind, a, b, c } = e.image().site(pc) {
        match kind {
            LOAD_CHARA => return h_load_chara(e, a),
            SAVE_CHARA => return h_save_chara(e, a, b, c),
            _ => {}
        }
    }
    crate::long_statements::h_w19_long(e, pc)
}

/// OP_LOADCHARA 独立槽：新 lowering 直接分派至此，不经过 W19Long 包装链。
pub(crate) fn h_load_chara_op<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::W19Long { kind: LOAD_CHARA, a, .. } => h_load_chara(e, a),
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "loadchara opcode site mismatch")),
    }
}

/// OP_SAVECHARA 独立槽：新 lowering 直接分派至此，不经过 W19Long 包装链。
pub(crate) fn h_save_chara_op<S: FlatStmtSource>(e: &mut KernelExec<S>, pc: StmtIdx) -> Result<Action, ErbError> {
    match e.image().site(pc) {
        Site::W19Long { kind: SAVE_CHARA, a, b, c, .. } => h_save_chara(e, a, b, c),
        _ => Err(e.exec_error(ExecErrorKind::SiteMismatch, "savechara opcode site mismatch")),
    }
}
