//! `全局/角色/游戏存档与存档变量族`。
//!
//! 从 `Lower::lower_stmt` 的 `StmtBody::NoFields` 分派按职责机械迁出；
//! 每个臂的校验、错误文案、输出顺序与原实现逐字一致。helper 按值接管
//! `Vec<PendingStmt>`，仅移动三字头，不克隆、不装箱、不引入新分配。

use crate::invalid;
use crate::unsupported;
use crate::AdapterError;
use crate::Arena;
use crate::ArgBody;
use crate::Lower;
use crate::LowerSink;
use crate::PendingSite;
use crate::PendingStmt;
use crate::StrLookup;
use crate::VarRef;
use crate::NO_EXPR;
use crate::OP_DEL_DATA;
use crate::OP_LOAD_DATA;
use crate::OP_LOAD_GLOBAL;
use crate::OP_LOAD_VAR;
use crate::OP_RESET_GLOBAL;
use crate::OP_SAVE_DATA;
use crate::OP_SAVE_GLOBAL;
use crate::OP_SAVE_LOAD_GAME;
use crate::OP_SAVE_VAR;
use rusera_vm_ir::program::Stmt;

impl<'a, 'b, B: LowerSink> Lower<'a, 'b, B> {
    #[inline]
    pub(super) fn handles_persistence(name: &str) -> bool {
        matches!(
            name,
            "LOADGLOBAL"
                | "SAVEGLOBAL"
                | "SAVEDATA"
                | "LOADDATA"
                | "DELDATA"
                | "LOADVAR"
                | "SAVEVAR"
                | "RESETGLOBAL"
                | "SAVEGAME"
                | "SAVELOADGAME"
                | "LOADGAME"
        )
    }

    /// `全局/角色/游戏存档与存档变量族` 的唯一入口；调用方已用 `handles_persistence` 判定归属。
    #[inline]
    pub(super) fn lower_persistence(
        &mut self,
        name: &str,
        st: &Stmt,
        pc: u32,
        _sstr: StrLookup<'_>,
        mut out: Vec<PendingStmt>,
    ) -> Result<Vec<PendingStmt>, AdapterError> {
        match name {
            // A3：LOADGLOBAL / SAVEGLOBAL（VOID 参数；C# FunctionIdentifier.cs:1801-1834；
            // Kotlin StatementExecutor.kt:1315-1321 / :4029-4035）。
            // LOADGLOBAL 成功后把 RESULT[0] 写 1、否则写 0；本适配层里 RESULT[0] 恒为
            // 全局槽 0（result_slots 保底 1，见 lower_program_inner）。
            "LOADGLOBAL" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "LOADGLOBAL statement without argument record");
                };
                if !matches!(arg.body, ArgBody::Void) {
                    return unsupported(
                        pc,
                        format!("LOADGLOBAL argument shape not supported: {:?}", arg.tag),
                    );
                }
                out.push(PendingStmt {
                    op: OP_LOAD_GLOBAL,
                    site: PendingSite::LoadGlobal {
                        dst: VarRef::GlobalInt(0),
                    },
                });
            }
            "SAVEGLOBAL" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "SAVEGLOBAL statement without argument record");
                };
                if !matches!(arg.body, ArgBody::Void) {
                    return unsupported(
                        pc,
                        format!("SAVEGLOBAL argument shape not supported: {:?}", arg.tag),
                    );
                }
                out.push(PendingStmt {
                    op: OP_SAVE_GLOBAL,
                    site: PendingSite::SaveGlobal,
                });
            }
            // SAVEDATA(slot, saveText)：erbc tag34 SP_SAVE_DATA = U32x2([slot, text])；
            // 兼容 ExprList 两参形态。C# Process.cs:1327-1349。
            "SAVEDATA" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "SAVEDATA statement without argument record");
                };
                let (slot_node, text_node) = match &arg.body {
                    ArgBody::U32x2(v) => (v[0], v[1]),
                    ArgBody::ExprList(v) => (
                        v.first().copied().unwrap_or(u32::MAX),
                        v.get(1).copied().unwrap_or(u32::MAX),
                    ),
                    other => {
                        return unsupported(
                            pc,
                            format!("SAVEDATA argument shape not supported: {other:?}"),
                        );
                    }
                };
                let slot = if slot_node == u32::MAX {
                    NO_EXPR
                } else {
                    self.lower_expr(Arena::Stmt, slot_node, pc)?
                };
                let text = if text_node == u32::MAX {
                    NO_EXPR
                } else {
                    self.lower_expr(Arena::Stmt, text_node, pc)?
                };
                out.push(PendingStmt {
                    op: OP_SAVE_DATA,
                    site: PendingSite::SaveData { slot, text },
                });
            }
            // LOADDATA(slot)：tag2 EXPRESSION One，兼容 U32x2/ExprList 首项。
            "LOADDATA" => {
                let slot_node = match st.arg.as_ref().map(|a| &a.body) {
                    Some(ArgBody::One(n)) => *n,
                    Some(ArgBody::U32x2(v)) => v[0],
                    Some(ArgBody::ExprList(v)) => v.first().copied().unwrap_or(u32::MAX),
                    _ => u32::MAX,
                };
                if slot_node == u32::MAX {
                    return invalid(pc, "LOADDATA missing slot expression");
                }
                let slot = self.lower_expr(Arena::Stmt, slot_node, pc)?;
                out.push(PendingStmt {
                    op: OP_LOAD_DATA,
                    site: PendingSite::LoadData { slot },
                });
            }
            // DELDATA(slot)：同 LOADDATA 单参形态。C# VariableEvaluator.cs:2687-2730。
            "DELDATA" => {
                let slot_node = match st.arg.as_ref().map(|a| &a.body) {
                    Some(ArgBody::One(n)) => *n,
                    Some(ArgBody::U32x2(v)) => v[0],
                    Some(ArgBody::ExprList(v)) => v.first().copied().unwrap_or(u32::MAX),
                    _ => u32::MAX,
                };
                if slot_node == u32::MAX {
                    return invalid(pc, "DELDATA missing slot expression");
                }
                let slot = self.lower_expr(Arena::Stmt, slot_node, pc)?;
                out.push(PendingStmt {
                    op: OP_DEL_DATA,
                    site: PendingSite::DelData { slot },
                });
            }
            // LOADVAR(name)：单字符串表达式。C# VariableEvaluator.cs:2332-2408。
            "LOADVAR" => {
                let name_node = match st.arg.as_ref().map(|a| &a.body) {
                    Some(ArgBody::One(n)) => *n,
                    Some(ArgBody::ExprList(v)) => v.first().copied().unwrap_or(u32::MAX),
                    _ => u32::MAX,
                };
                if name_node == u32::MAX {
                    return invalid(pc, "LOADVAR missing name expression");
                }
                let name = self.lower_expr(Arena::Stmt, name_node, pc)?;
                out.push(PendingStmt {
                    op: OP_LOAD_VAR,
                    site: PendingSite::LoadVar { name },
                });
            }
            // SAVEVAR(name, mes, vars...)：erbc tag35 SP_SAVE_VAR 专用记录，
            // 兼容 ExprList 前三参。C# VariableEvaluator.cs:2332-2408。
            "SAVEVAR" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "SAVEVAR statement without argument record");
                };
                let (name_node, mes_node, vars_node, names) = match &arg.body {
                    ArgBody::SaveVar {
                        term,
                        sav_mes,
                        strings,
                    } => {
                        if strings.is_empty() {
                            (*term, *sav_mes, u32::MAX, None)
                        } else {
                            (*term, *sav_mes, u32::MAX, Some(strings.as_slice()))
                        }
                    }
                    ArgBody::ExprList(v) => (
                        {
                            if v.len() > 2 {
                                return unsupported(
                                            pc,
                                            "SAVEVAR variable-name subset is not represented by Site::SaveVar",
                                        );
                            }
                            v.first().copied().unwrap_or(u32::MAX)
                        },
                        v.get(1).copied().unwrap_or(u32::MAX),
                        u32::MAX,
                        None,
                    ),
                    other => {
                        return unsupported(
                            pc,
                            format!("SAVEVAR argument shape not supported: {other:?}"),
                        );
                    }
                };
                let name = if name_node == u32::MAX {
                    NO_EXPR
                } else {
                    self.lower_expr(Arena::Stmt, name_node, pc)?
                };
                let mes = if mes_node == u32::MAX {
                    NO_EXPR
                } else {
                    self.lower_expr(Arena::Stmt, mes_node, pc)?
                };
                if let Some(ids) = names {
                    let names_len =
                        u32::try_from(ids.len()).map_err(|_| AdapterError::Invalid {
                            pc,
                            what: "SAVEVAR variable-name count exceeds u32".into(),
                        })?;
                    let mut names_start = 0u32;
                    for (i, &sid) in ids.iter().enumerate() {
                        let Some(var_name) = self.code.sstr.get(sid as usize) else {
                            return invalid(
                                pc,
                                format!("SAVEVAR variable-name string id {sid} out of range"),
                            );
                        };
                        let start = self.emit.b.push_savevar_name(var_name.to_string());
                        if i == 0 {
                            names_start = start;
                        }
                    }
                    out.push(PendingStmt {
                        op: OP_SAVE_VAR,
                        site: PendingSite::SaveVarList {
                            name,
                            mes,
                            names_start,
                            names_len,
                        },
                    });
                    return Ok(out);
                }
                let vars = if vars_node == u32::MAX {
                    NO_EXPR
                } else {
                    self.lower_expr(Arena::Stmt, vars_node, pc)?
                };
                out.push(PendingStmt {
                    op: OP_SAVE_VAR,
                    site: PendingSite::SaveVar { name, mes, vars },
                });
            }
            // RESETGLOBAL（VOID；C# VariableEvaluator.cs:1348）。
            "RESETGLOBAL" => {
                out.push(PendingStmt {
                    op: OP_RESET_GLOBAL,
                    site: PendingSite::ResetGlobal,
                });
            }
            // SAVEGAME / SAVELOADGAME（存）与 LOADGAME（读）；C# FunctionIdentifier.cs:2956-2980。
            "SAVEGAME" | "SAVELOADGAME" => {
                out.push(PendingStmt {
                    op: OP_SAVE_LOAD_GAME,
                    site: PendingSite::SaveLoadGame { save: true },
                });
            }
            "LOADGAME" => {
                out.push(PendingStmt {
                    op: OP_SAVE_LOAD_GAME,
                    site: PendingSite::SaveLoadGame { save: false },
                });
            }
            _ => {}
        }
        Ok(out)
    }
}
