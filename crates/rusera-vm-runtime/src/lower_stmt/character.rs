//! `角色增删、存档与状态变换族`。
//!
//! 从 `Lower::lower_stmt` 的 `StmtBody::NoFields` 分派按职责机械迁出；
//! 每个臂的校验、错误文案、输出顺序与原实现逐字一致。helper 按值接管
//! `Vec<PendingStmt>`，仅移动三字头，不克隆、不装箱、不引入新分配。

use crate::invalid;
use crate::stmt_kind::W19Kind;
use crate::unsupported;
use crate::AdapterError;
use crate::Arena;
use crate::ArgBody;
use crate::ExprIdx;
use crate::ExprNode;
use crate::Lower;
use crate::LowerSink;
use crate::PendingSite;
use crate::PendingStmt;
use crate::StrLookup;
use crate::NO_EXPR;
use crate::OP_ADDCHARA;
use crate::OP_LOADCHARA;
use crate::OP_SAVECHARA;
use crate::OP_W19_LONG;
use rusera_vm_ir::program::Stmt;

impl<'a, 'b, B: LowerSink> Lower<'a, 'b, B> {
    #[inline]
    pub(super) fn handles_character(name: &str) -> bool {
        matches!(
            name,
            "ADDCHARA"
                | "ADDSPCHARA"
                | "ADDVOIDCHARA"
                | "DELCHARA"
                | "LOADCHARA"
                | "SAVECHARA"
                | "RESET_STAIN"
                | "DOTRAIN"
                | "DELALLCHARA"
                | "ADDDEFCHARA"
                | "UPCHECK"
                | "CUPCHECK"
                | "SORTCHARA"
        )
    }

    /// `角色增删、存档与状态变换族` 的唯一入口；调用方已用 `handles_character` 判定归属。
    #[inline]
    pub(super) fn lower_character(
        &mut self,
        name: &str,
        st: &Stmt,
        pc: u32,
        _sstr: StrLookup<'_>,
        mut out: Vec<PendingStmt>,
    ) -> Result<Vec<PendingStmt>, AdapterError> {
        match name {
            // ADDCHARA / ADDSPCHARA（INT_ANY 表达式列）；逐个模板编号追加角色槽。
            "ADDCHARA" | "ADDSPCHARA" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, format!("{name} statement without argument record"));
                };
                let nodes: Vec<u32> = match &arg.body {
                    ArgBody::ExprList(v) => v.clone(),
                    ArgBody::One(n) => vec![*n],
                    _ => {
                        return unsupported(
                            pc,
                            format!("{name} argument shape not supported: {:?}", arg.tag),
                        )
                    }
                };
                for n in nodes {
                    if n == u32::MAX {
                        continue;
                    }
                    let expr = self.lower_expr(Arena::Stmt, n, pc)?;
                    out.push(PendingStmt {
                        op: OP_ADDCHARA,
                        site: PendingSite::AddChara { expr },
                    });
                }
            }
            "ADDVOIDCHARA" => {
                return unsupported(
                    pc,
                    "ADDVOIDCHARA allocates a blank character; OP_ADDCHARA would apply template 0",
                );
            }
            // ===== P0-7 长尾小语句族：统一降为 OP_W19_LONG + W19Long 站点；
            // 纯 RNG（RANDOMIZE/INITRAND）exec 真实落地，宿主能力缺口 exec 显式 Unsupported。=====
            "DELCHARA" => {
                // arg tag3 ExprList([chara])；单槽删除 store 暂缺，exec 显式 Unsupported。
                let nodes = match st.arg.as_ref().and_then(|a| match &a.body {
                    ArgBody::ExprList(v) => Some(v.as_slice()),
                    _ => None,
                }) {
                    Some(v) if v.len() > 1 => {
                        return unsupported(
                            pc,
                            "DELCHARA with multiple characters needs variadic Site payload",
                        );
                    }
                    Some(v) => v.first().copied(),
                    None => None,
                };
                let a = match nodes {
                    Some(n) if n != u32::MAX => self.lower_expr(Arena::Stmt, n, pc)?,
                    _ => NO_EXPR,
                };
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::DelChara as u8,
                        a,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            "LOADCHARA" => {
                // tag2 One(file)。
                let a = match st.arg.as_ref().and_then(|a| match &a.body {
                    ArgBody::One(n) => Some(*n),
                    _ => None,
                }) {
                    Some(n) if n != u32::MAX => self.lower_expr(Arena::Stmt, n, pc)?,
                    _ => NO_EXPR,
                };
                out.push(PendingStmt {
                    op: OP_LOADCHARA,
                    site: PendingSite::W19Long {
                        kind: W19Kind::LoadChara as u8,
                        a,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            "SAVECHARA" => {
                // tag3 ExprList([chara, formFile, flag])。
                let (a, b, c) = match st.arg.as_ref().and_then(|a| match &a.body {
                    ArgBody::ExprList(v) => Some(v),
                    _ => None,
                }) {
                    Some(v) => {
                        if v.len() > 3 {
                            return unsupported(
                                pc,
                                "SAVECHARA with multiple characters needs variadic Site payload",
                            );
                        }
                        let mut lo = |n: Option<&u32>| -> Result<ExprIdx, AdapterError> {
                            match n.copied() {
                                Some(n) if n != u32::MAX => self.lower_expr(Arena::Stmt, n, pc),
                                _ => Ok(NO_EXPR),
                            }
                        };
                        (lo(v.first())?, lo(v.get(1))?, lo(v.get(2))?)
                    }
                    None => (NO_EXPR, NO_EXPR, NO_EXPR),
                };
                out.push(PendingStmt {
                    op: OP_SAVECHARA,
                    site: PendingSite::W19Long {
                        kind: W19Kind::SaveChara as u8,
                        a,
                        b,
                        c,
                    },
                });
            }
            "RESET_STAIN" => {
                // tag2 One(chara)。
                let a = match st.arg.as_ref().and_then(|a| match &a.body {
                    ArgBody::One(n) => Some(*n),
                    _ => None,
                }) {
                    Some(n) if n != u32::MAX => self.lower_expr(Arena::Stmt, n, pc)?,
                    _ => NO_EXPR,
                };
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::ResetStain as u8,
                        a,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            "DOTRAIN" => {
                // tag2 One(arg)；训练状态机属领域语义，exec 显式 Unsupported。
                let a = match st.arg.as_ref().and_then(|a| match &a.body {
                    ArgBody::One(n) => Some(*n),
                    _ => None,
                }) {
                    Some(n) if n != u32::MAX => self.lower_expr(Arena::Stmt, n, pc)?,
                    _ => NO_EXPR,
                };
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::Dotrain as u8,
                        a,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            // ===== W27-L3：Variable / 数组 / 角色表族（复用 OP_W19_LONG 合并站点，
            // exec 侧 w27_l3_slots 真实 handler；VARI/VARS 走 OP_ASSIGN）。=====
            "DELALLCHARA" => {
                // Kotlin StatementExecutor.kt:968-970 → store.clear_characters。
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::DelAllChara as u8,
                        a: NO_EXPR,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            "ADDDEFCHARA" => {
                // Kotlin StatementExecutor.kt:943-949：CSV0 + gameBase.defaultChara。
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::AddDefChara as u8,
                        a: NO_EXPR,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            "UPCHECK" => {
                return unsupported(
                    pc,
                    "UPCHECK requires host SystemOps gate not available in kernel",
                );
            }
            "CUPCHECK" => {
                return unsupported(
                    pc,
                    "CUPCHECK requires host SystemOps gate not available in kernel",
                );
            }
            "SORTCHARA" => {
                // tag38 SP_SORTCHARA { key: 表达式节点(ref(sortKey)), order: 0/1/2 }。
                // 键名从 VarRef 节点取（exec 侧 sys.resolve）；固定分量取 indices[1]
                // （首下标为角色位）降级为表达式；order 走常量。
                let (a, b, c) = match st.arg.as_ref().and_then(|a| match &a.body {
                    ArgBody::SortChara { key, order } => Some((*key, *order)),
                    _ => None,
                }) {
                    Some((key, order)) => {
                        let key_name = match self.code.sarena.get(key as usize) {
                            Some(ExprNode::VarRef { name, .. }) => Some(name.clone()),
                            _ => None,
                        };
                        let Some(key_name) = key_name else {
                            return unsupported(
                                pc,
                                "SORTCHARA key must be a direct variable reference",
                            );
                        };
                        // 系统/私有/全局键保留降级期存在性校验；用户 CHARADATA 不在通用
                        // var_ref 表里，直接传原名交 exec 的 SysVars→活 store 命名解析。
                        // 非法名字不在这里被吞掉：exec 对未知/非 CHARADATA 键仍报 CodeEE。
                        if !key_name.starts_with('#') {
                            let _ = self.var_ref(Arena::Stmt, key, pc);
                        }
                        let a = self.emit.b.str_const(&key_name);
                        let b = match self.code.sarena.get(key as usize) {
                            Some(ExprNode::VarRef { indices, .. }) if indices.len() > 1 => {
                                self.lower_expr(Arena::Stmt, indices[1], pc)?
                            }
                            _ => NO_EXPR,
                        };
                        (a, b, self.emit.b.int_const(order as i64))
                    }
                    None => (NO_EXPR, NO_EXPR, NO_EXPR),
                };
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::SortChara as u8,
                        a,
                        b,
                        c,
                    },
                });
            }
            _ => {}
        }
        Ok(out)
    }
}
