//! Event-rich W21 no-field statements lowering.

use crate::stmt_kind::W21Op;
use crate::unsupported;
use crate::AdapterError;
use crate::Arena;
use crate::Lower;
use crate::LowerSink;
use crate::PendingStmt;
use crate::VarRef;
use crate::NO_EXPR;
use rusera_vm_ir::program::{ArgBody, Stmt};

impl<'a, 'b, B: LowerSink> Lower<'a, 'b, B> {
    /// Lower the W21 no-field statement family. Returns `false` when `name`
    /// belongs to another lowering family.
    pub(super) fn lower_w21_no_fields(
        &mut self,
        name: &str,
        st: &Stmt,
        pc: u32,
        out: &mut Vec<PendingStmt>,
    ) -> Result<bool, AdapterError> {
        match name {
            // ADDCOPYCHARA：源角色号单参（Kotlin StatementExecutor.kt:924-938 走 argTerms；
            // C# VariableEvaluator.cs:1368-1376 AddCopyChara：先判界再追加尾槽并 CopyTo）。
            "ADDCOPYCHARA" => {
                let a = match st.arg.as_ref().and_then(|ar| match &ar.body {
                    ArgBody::ExprList(v) => v.first().copied(),
                    ArgBody::One(n) => Some(*n),
                    _ => None,
                }) {
                    Some(n) if n != u32::MAX => self.lower_expr(Arena::Stmt, n, pc)?,
                    _ => NO_EXPR,
                };
                out.push(W21Op::AddCopyChara { source: a }.into());
            }
            // COPYCHARA：tag40 U32x2([from,to])（Kotlin StatementExecutor.kt:979-986，
            // 与 SWAPCHARA 同开 SP_SWAP_CHARA；C# VariableEvaluator.cs:1378-1395）。
            "COPYCHARA" => {
                let (a, b) = match st.arg.as_ref().and_then(|ar| match &ar.body {
                    ArgBody::U32x2([x, y]) => Some((*x, *y)),
                    ArgBody::ExprList(v) => Some((
                        v.first().copied().unwrap_or(u32::MAX),
                        v.get(1).copied().unwrap_or(u32::MAX),
                    )),
                    _ => None,
                }) {
                    Some((x, y)) => (
                        if x != u32::MAX {
                            self.lower_expr(Arena::Stmt, x, pc)?
                        } else {
                            NO_EXPR
                        },
                        if y != u32::MAX {
                            self.lower_expr(Arena::Stmt, y, pc)?
                        } else {
                            NO_EXPR
                        },
                    ),
                    None => (NO_EXPR, NO_EXPR),
                };
                out.push(
                    W21Op::CopyChara {
                        source: a,
                        target: b,
                    }
                    .into(),
                );
            }
            // DISABLE_INPUT_MACRO：无参（Kotlin StatementExecutor.kt:627-633 写
            // ctx.inputMacroEnabled=false）。Rust exec 输入宏状态端口未接，exec 显式 Unsupported。
            "DISABLE_INPUT_MACRO" => {
                out.push(W21Op::DisableInputMacro.into());
            }
            // DT_COLUMN_OPTIONS：tag24 DtColumn{dt,column,cols,exprs}（Kotlin
            // StatementExecutor.kt:2796-2822；C# FunctionIdentifier.cs:2531-2578）。
            // dt/column 是表名/列名表达式，exprs 与 cols 按位对齐（DTOptions 目前仅
            // Default=0，SpDtColumnOptions.cs:7-10）；编译期把表名/列名/各 Default 值
            // 全部降级进 W21L4 站点（a=dt、b=column、args=值表达式），exec 经宿主
            // stateful 通道派发（builtins 实现交 lead hunk），不再丢弃载荷。
            "DT_COLUMN_OPTIONS" => {
                let (a, b, args, arg_count) = if let Some(ar) = st.arg.as_ref() {
                    if let ArgBody::DtColumn {
                        dt,
                        column,
                        cols: _,
                        exprs,
                    } = &ar.body
                    {
                        let dt_e = if *dt != u32::MAX {
                            self.lower_expr(Arena::Stmt, *dt, pc)?
                        } else {
                            NO_EXPR
                        };
                        let col_e = if *column != u32::MAX {
                            self.lower_expr(Arena::Stmt, *column, pc)?
                        } else {
                            NO_EXPR
                        };
                        let supplied = exprs.iter().filter(|&&n| n != u32::MAX).count();
                        if supplied > 16 {
                            return unsupported(
                                        pc,
                                        format!(
                                            "DT_COLUMN_OPTIONS has {supplied} expressions; fixed W21L4 budget is 16"
                                        ),
                                    );
                        }
                        let mut args = Vec::with_capacity(supplied);
                        for &node in exprs {
                            if node != u32::MAX {
                                args.push(self.lower_expr(Arena::Stmt, node, pc)?);
                            }
                        }
                        let n = args.len() as u8;
                        (dt_e, col_e, args.into_boxed_slice(), n)
                    } else {
                        (NO_EXPR, NO_EXPR, Vec::new().into_boxed_slice(), 0)
                    }
                } else {
                    (NO_EXPR, NO_EXPR, Vec::new().into_boxed_slice(), 0)
                };
                out.push(
                    W21Op::DtColumnOptions {
                        table: a,
                        column: b,
                        args,
                        count: arg_count,
                    }
                    .into(),
                );
            }
            // ENABLE_INPUT_MACRO：无参（Kotlin StatementExecutor.kt:627-633 置 true）；端口缺口同 DISABLE。
            "ENABLE_INPUT_MACRO" => {
                out.push(W21Op::EnableInputMacro.into());
            }
            // HTML_TAGSPLIT：tag28 U32x3([target, destVarName, numOpt])（Kotlin
            // StatementExecutor.kt:2730-2752 + 5591-5607；C# FunctionIdentifier.cs:347-369 + HtmlManager.cs:486-515）。
            "HTML_TAGSPLIT" => {
                let (a, b, dst2, d) = match st.arg.as_ref().and_then(|ar| match &ar.body {
                    ArgBody::U32x3(t) => Some(*t),
                    _ => None,
                }) {
                    Some([t0, t1, t2]) => {
                        let a = if t0 != u32::MAX {
                            self.lower_expr(Arena::Stmt, t0, pc)?
                        } else {
                            NO_EXPR
                        };
                        let b = if t1 != u32::MAX {
                            self.lower_expr(Arena::Stmt, t1, pc)?
                        } else {
                            NO_EXPR
                        };
                        let (dst2, d) = if t2 != u32::MAX {
                            (self.var_ref(Arena::Stmt, t2, pc)?, 1u32)
                        } else {
                            (VarRef::GlobalInt(0), 0u32)
                        };
                        (a, b, dst2, d)
                    }
                    None => (NO_EXPR, NO_EXPR, VarRef::GlobalInt(0), 0),
                };
                out.push(
                    W21Op::HtmlTagSplit {
                        target: a,
                        array_name: b,
                        count_dst: (d != 0).then_some(dst2),
                    }
                    .into(),
                );
            }
            // PICKUPCHARA：ExprList 待选角色号（Kotlin StatementExecutor.kt:1006-1022；
            // C# Process.cs:1267-1283 + VariableEvaluator.cs:1288-1353）。
            "PICKUPCHARA" => {
                let mut args = Vec::new();
                let mut arg_count = 0u8;
                if let Some(ar) = st.arg.as_ref() {
                    if let ArgBody::ExprList(v) = &ar.body {
                        let supplied = v.iter().filter(|&&n| n != u32::MAX).count();
                        if supplied > 16 {
                            return unsupported(
                                        pc,
                                        format!(
                                            "PICKUPCHARA has {supplied} character expressions; fixed W21L4 budget is 16"
                                        ),
                                    );
                        }
                        args.reserve_exact(supplied);
                        for &node in v {
                            if node != u32::MAX {
                                args.push(self.lower_expr(Arena::Stmt, node, pc)?);
                                arg_count += 1;
                            }
                        }
                    }
                }
                out.push(
                    W21Op::PickupChara {
                        args: args.into_boxed_slice(),
                        count: arg_count,
                    }
                    .into(),
                );
            }
            // POWER：tag30 U32x3([dest, x, y])（Kotlin StatementExecutor.kt:2350-2364；
            // C# Process.cs:1350-1370）。
            "POWER" => {
                let (dst, a, b) = match st.arg.as_ref().and_then(|ar| match &ar.body {
                    ArgBody::U32x3(t) => Some(*t),
                    _ => None,
                }) {
                    Some([d, x, y]) => (
                        self.var_ref(Arena::Stmt, d, pc)?,
                        if x != u32::MAX {
                            self.lower_expr(Arena::Stmt, x, pc)?
                        } else {
                            NO_EXPR
                        },
                        if y != u32::MAX {
                            self.lower_expr(Arena::Stmt, y, pc)?
                        } else {
                            NO_EXPR
                        },
                    ),
                    None => (VarRef::GlobalInt(0), NO_EXPR, NO_EXPR),
                };
                out.push(W21Op::Power { dst, x: a, y: b }.into());
            }
            // PUTFORM：单串表达式追加系统串 SAVEDATA_TEXT（Kotlin StatementExecutor.kt:1181-1188；
            // C# Process.cs:1295-1306 + VariableEvaluator.cs:119-129）。
            "PUTFORM" => {
                let a = match st.arg.as_ref().and_then(|ar| match &ar.body {
                    ArgBody::One(n) => Some(*n),
                    ArgBody::ExprList(v) => v.first().copied(),
                    _ => None,
                }) {
                    Some(n) if n != u32::MAX => self.lower_expr(Arena::Stmt, n, pc)?,
                    _ => NO_EXPR,
                };
                out.push(W21Op::PutForm { text: a }.into());
            }
            // SEQUENCEINPUT：单串输入序列（Kotlin StatementExecutor.kt:692-696
            // sequenceInput(ctx).submit(...)；C# Creator.Method.cs:9690-9705）。
            // 运行期输入序列投递端口未接，exec 显式 Unsupported。
            "SEQUENCEINPUT" => {
                let a = match st.arg.as_ref().and_then(|ar| match &ar.body {
                    ArgBody::One(n) => Some(*n),
                    ArgBody::ExprList(v) => v.first().copied(),
                    _ => None,
                }) {
                    Some(n) if n != u32::MAX => self.lower_expr(Arena::Stmt, n, pc)?,
                    _ => NO_EXPR,
                };
                out.push(W21Op::SequenceInput { sequence: a }.into());
            }
            // SWAPCHARA：tag40 U32x2([a,b])（Kotlin StatementExecutor.kt:971-978；
            // C# VariableEvaluator.cs:1378-1395 邻接）。
            "SWAPCHARA" => {
                let (a, b) = match st.arg.as_ref().and_then(|ar| match &ar.body {
                    ArgBody::U32x2([x, y]) => Some((*x, *y)),
                    ArgBody::ExprList(v) => Some((
                        v.first().copied().unwrap_or(u32::MAX),
                        v.get(1).copied().unwrap_or(u32::MAX),
                    )),
                    _ => None,
                }) {
                    Some((x, y)) => (
                        if x != u32::MAX {
                            self.lower_expr(Arena::Stmt, x, pc)?
                        } else {
                            NO_EXPR
                        },
                        if y != u32::MAX {
                            self.lower_expr(Arena::Stmt, y, pc)?
                        } else {
                            NO_EXPR
                        },
                    ),
                    None => (NO_EXPR, NO_EXPR),
                };
                out.push(
                    W21Op::SwapChara {
                        first: a,
                        second: b,
                    }
                    .into(),
                );
            }
            // VARSIZE：tag45 One(name 串项)（Kotlin StatementExecutor.kt:2335-2347；
            // C# Process.cs:1321-1326 + VariableEvaluator.cs:1932-1950）。
            "VARSIZE" => {
                let a = match st.arg.as_ref().and_then(|ar| match &ar.body {
                    ArgBody::One(n) => Some(*n),
                    _ => None,
                }) {
                    Some(n) if n != u32::MAX => self.lower_expr(Arena::Stmt, n, pc)?,
                    _ => NO_EXPR,
                };
                out.push(W21Op::VarSize { name: a }.into());
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
