//! `运行期状态、随机数、训练与数据列表族`。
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
use crate::Lower;
use crate::LowerSink;
use crate::PendingSite;
use crate::PendingStmt;
use crate::StrLookup;
use crate::NO_EXPR;
use crate::OP_DATALIST;
use crate::OP_NOP;
use crate::OP_PRINT_DATA;
use crate::OP_STRDATA;
use crate::OP_W19_LONG;
use rusera_vm_ir::program::Stmt;

impl<'a, 'b, B: LowerSink> Lower<'a, 'b, B> {
    #[inline]
    pub(super) fn handles_runtime_state(name: &str) -> bool {
        matches!(name, "DATALIST" | "ENDLIST" | "ENDDATA" | "STRDATA" | "RANDOMIZE" | "INITRAND" | "DUMPRAND" | "FORCEKANA" | "UPDATECHECK" | "CALLTRAIN" | "STOPCALLTRAIN")
            // W15-B：PRINTDATA/PRINTDATAL/PRINTDATAFORM… 均以基名对齐后缀。
            || name.starts_with("PRINTDATA")
    }

    /// `运行期状态、随机数、训练与数据列表族` 的唯一入口；调用方已用 `handles_runtime_state` 判定归属。
    #[inline]
    pub(super) fn lower_runtime_state(
        &mut self,
        name: &str,
        st: &Stmt,
        pc: u32,
        _sstr: StrLookup<'_>,
        mut out: Vec<PendingStmt>,
    ) -> Result<Vec<PendingStmt>, AdapterError> {
        match name {
            // W15-B DATALIST / ENDLIST（C# ErbLoader.cs:1466-1499 成组；Kotlin
            // StatementExecutor.kt:1443-1444 Normal 标记）：开/闭运行期数据组。
            "DATALIST" => {
                out.push(PendingStmt {
                    op: OP_DATALIST,
                    site: PendingSite::DataList,
                });
            }
            "ENDLIST" => {
                out.push(PendingStmt {
                    op: OP_DATALIST,
                    site: PendingSite::EndList,
                });
            }
            // W15-B ENDDATA：PRINTDATA*/STRDATA 的配对块结束标记，C# 注册为
            // `DO_NOTHING_Instruction`（FunctionIdentifier.cs:4019），funcMatch 把
            // PRINTDATA*/STRDATA 配对到 ENDDATA（FunctionIdentifier.cs:4156-4166）；
            // Kotlin Statement.kt:113 亦列为无参结束语句。运行期无动作 → OP_NOP。
            "ENDDATA" => {
                out.push(PendingStmt {
                    op: OP_NOP,
                    site: PendingSite::None,
                });
            }
            // W15-B STRDATA（C# Process.ScriptProc.cs:837-863；Kotlin
            // StatementExecutor.kt:1880-1892 execStrDataFlat）：arg tag12 为目标字符串变量项。
            "STRDATA" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "STRDATA statement without argument record");
                };
                let n = match &arg.body {
                    ArgBody::One(n) => *n,
                    other => {
                        return unsupported(
                            pc,
                            format!("STRDATA argument shape not One: {other:?}"),
                        );
                    }
                };
                if n == u32::MAX {
                    return invalid(pc, "STRDATA missing destination variable");
                }
                let dst = self.var_ref(Arena::Stmt, n, pc)?;
                out.push(PendingStmt {
                    op: OP_STRDATA,
                    site: PendingSite::StrData { dst },
                });
            }
            // W15-B PRINTDATA*（C# FunctionIdentifier.cs:270-319；Kotlin
            // StatementExecutor.kt:1833-1879 execPrintDataFlat）：arg tag10 为可选选中下标回写变量。
            // 后缀只在 "PRINTDATA" 之后的 suffix 段识别，避免命中基名里的 D（DATA）。
            name if name.starts_with("PRINTDATA") => {
                let suffix = &name["PRINTDATA".len()..];
                let newline = suffix.contains('L');
                let wait = suffix.contains('W');
                let is_d = suffix.contains('D');
                let is_k = suffix.contains('K');
                let dest = match st.arg.as_ref() {
                    Some(arg) => match &arg.body {
                        ArgBody::One(n) if *n != u32::MAX => {
                            Some(self.var_ref(Arena::Stmt, *n, pc)?)
                        }
                        ArgBody::One(_) | ArgBody::Void => None,
                        other => {
                            return unsupported(
                                pc,
                                format!("PRINTDATA argument shape not supported: {other:?}"),
                            );
                        }
                    },
                    None => None,
                };
                out.push(PendingStmt {
                    op: OP_PRINT_DATA,
                    site: PendingSite::PrintData {
                        dest,
                        newline,
                        wait,
                        is_d,
                        is_k,
                    },
                });
            }
            "RANDOMIZE" => {
                // tag2 One(seed)；exec reseed_rng 真实落地。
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
                        kind: W19Kind::Randomize as u8,
                        a,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            "INITRAND" => {
                // tag1 Void；exec 以默认种子重置 SFMT。
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::InitRand as u8,
                        a: NO_EXPR,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            "DUMPRAND" => {
                // tag1 Void；RNG 状态转储未接，exec 显式 Unsupported。
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::DumpRand as u8,
                        a: NO_EXPR,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            "FORCEKANA" => {
                let a = self.lower_w19_one(st, pc)?;
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::ForceKana as u8,
                        a,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            "UPDATECHECK" => {
                // 无参（Kotlin :1338-1340）；exec kind56 仅校验站点并写 RESULT=0。
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::UpdateCheck as u8,
                        a: NO_EXPR,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            "CALLTRAIN" => {
                let a = self.lower_w19_one(st, pc)?;
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::CallTrain as u8,
                        a,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            "STOPCALLTRAIN" => {
                // 无参（Kotlin :1344-1346）；exec kind58 仅校验站点。
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::StopCallTrain as u8,
                        a: NO_EXPR,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            _ => {}
        }
        Ok(out)
    }
}
