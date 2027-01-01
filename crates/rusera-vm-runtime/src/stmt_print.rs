//! A3 PRINT 族语句降级（`StmtBody::Print`）。
//!
//! # 语句形态（`core-vm/.../stmt/PrintSpec.kt:31-110`）
//!
//! `arg_type` 四型（`PrintSpec.kt` 的 `ArgType`，写侧 `ErbcWriter.writeStmt:1289-1301`）：
//!
//! | `arg_type` 名 | ERB 形态 | 映射 |
//! |---|---|---|
//! | `STR_NULLABLE` | `PRINT*` | `is_const` → `OP_PRINT` + `literal_form`（原文输出）；否则 `OP_PRINTV` + `PendingSite::PrintValue`（exec 按值种类渲染） |
//! | `SP_PRINTV` | `PRINTV*` | 逐项表达式拼 `"{}"` 模板 → `OP_PRINT`（`StatementExecutor.execPrint` 的 V 支） |
//! | `FORM_STR_NULLABLE` | `PRINTFORM*` | `is_const` → `literal_form`；否则 FormString → [`Lower::lower_stmt_form`] → `into_print` |
//! | `STR_EXPRESSION` | `PRINTS*` / `PRINTFORMS*` | `PRINTS` 走 FormString/`"{}"`；`PRINTFORMS` 仅可静态证明无 `{`/`%` 占位时直出，其余二次 FORM 解析显式 `Unsupported`（`StatementExecutor.kt:3096-3101`） |
//!
//! `bits: u16` 逐位（解侧 `core/code/ErbcReader.kt:1521-1530`，写侧 `ErbcWriter.kt:1289-1296`）：
//!
//! | 位 | `PrintSpec` 字段 | 适配面 |
//! |---|---|---|
//! | `0x001` | `isLineEnd` | **行结束标记**：`Console.Print(str,lineEnd)` 的形参，只写 `PrintStringBuffer.isLastLineEnd`（`PrintStringBuffer.cs:66-68,183`，Flush 时落到末条 display line 的 `IsLineEnd`）；**不产生 newline 事件**，不映射到 `Site::Print.newline` |
//! | `0x002` | `isSingleLine` | 未接线：带该位显式 `Unsupported` |
//! | `0x004` | `isPrintV` | 与 `arg_type == SP_PRINTV` 同源；按 `arg_type` 分派，不重复读位 |
//! | `0x008` | `isS` | 与 `arg_type == STR_EXPRESSION` 同源；按 `arg_type` 分派 |
//! | `0x010` | `isForms` | 与语句名 `FORMS` 后缀同源；`STR_EXPRESSION` 分支以「名后缀 ∥ 位」判 `PRINTFORMS` |
//! | `0x020` / `0x040` | `isC` / `isLC`（右/左对齐定宽） | 未接线：显式 `Unsupported` |
//! | `0x080` / `0x100` / `0x200` | `isK` / `isD` / `isN` | isK/isN 未接线显式 `Unsupported`；**isD 已接线**：本次输出前景回落默认色，见 [`PRINT_BIT_DEFAULT_FORE`] |
//!
//! # FORM 片段的两条落点（语义唯一来源 = exec `eval_form` / `render_conv_i64`）
//!
//! 语义锚：Kotlin `core-vm/.../expr/FormStringTerm.kt:58-142`（Curly `:107-119`、Percent
//! `:126-134`、YenAt `:136-138`），C# `reference/emuera-cs/.../StrForm.cs:45-96`。
//!
//! [`Lower::lower_stmt_form`] 把语句级 `FormString` 分成两条落点：
//!
//! - **模板 `FormIdx`**（[`LoweredStmtForm::Template`]）：`Curly`/`Percent` 无宽度、无 `YenAt`、
//!   文本无字面 `{`/`}`。`width: None` 时对齐位不参与语义（`FormStringTerm.kt:112` 的
//!   `c.width ?: return text` 与 `:128` 的 `c.width ?: return strValue` 都先判宽度；
//!   `StrForm.cs:50-53` / `:67-70` 同形），故 `align_left: true` 配无宽度与 `false` 同义。
//!   渲染走 exec `emit_form`（`{}` 占位按值种类渲染，与无宽度 `%`/`{}` 同口径）。
//! - **`EXPR_FORM` 表达式 `ExprIdx`**（[`LoweredStmtForm::Expr`]，经 `Lower::lower_form_expr`）：
//!   任一 `width: Some(_)`（Curly/Percent）、任一 `YenAt`（常量条件与动态条件统一走
//!   `eval_form`，不再在降级期折叠）、或文本含字面 `{`/`}`（`EXPR_FORM` 的 `FORM_PIECE_TEXT`
//!   直接拼接，`template_form` 占位扫描承载不了）。`into_print` 落 `OP_PRINTV` +
//!   `Site::PrintValue`；THROW 落 `Site::ThrowValue`；`DEBUGPRINTFORM*` 落
//!   `Site::DebugPrintValue`（`lower_expr.rs` 的 `Lower::lower_stmt_form` 三个调用臂）。
//!
//! 宽度表达式、负宽、非数值宽度、Curly 对非数值、Percent 对非字符串、YenAt 条件/分支类型等
//! 错误路径全部由 exec `eval_form` → `render_conv_i64` 统一给出（与表达式级 `PRINTFORM{}`
//! 同一条规则源，不在此重复实现）。
//!
//! 四条既有 `Unsupported` 文案逐字保留（`tests/k1_ops.rs` 断言 `runtime FORM re-parse`）。

use crate::invalid;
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
use crate::StmtBody;
use crate::OP_PRINT;
use crate::OP_PRINTV;
use rusera_vm_ir::program::Stmt;

/// `bits` bit0：`isLineEnd`（`ErbcReader.kt:1521` / `PrintSpec.kt:130-151` 的 `isLineEnd`）。
/// 仅测试构造 `StmtBody::Print.bits` 时引用；生产降级不据此判换行（见 [`lower_print_stmt`]）。
#[cfg(test)]
const PRINT_BIT_LINE_END: u16 = 0x001;

/// `bits` bit4：`isForms`（`ErbcReader.kt:1525` / `PrintSpec.kt:42-44`）。
const PRINT_BIT_IS_FORMS: u16 = 0x010;

/// `flag` bit8：PRINT_NEWLINE（L 后缀；C# `FunctionIdentifier.cs:4250-4253` `IsNewLine`，
/// 即 `flag & 0x100`；Kotlin `PrintSpec.kt:101-104` L → `flag |= 256`）。
const PRINT_FLAG_NEWLINE: i32 = 0x100;

/// `flag` bit9：PRINT_WAITINPUT（PrintSpec.kt:106/114 的 W=768、N=512；C# FunctionIdentifier.cs:146-151）。
const PRINT_FLAG_WAIT_INPUT: i32 = 0x200;

/// isD（C# `ISPRINTDFUNC` / `UseSetColorStyle=false`）：本次输出前景用默认色，持久样式不变。
const PRINT_BIT_DEFAULT_FORE: u16 = 0x100;

/// 已接线：标记位 isLineEnd、参数形态同源位及其余位中的 isD。
/// 其它位（对齐定宽 isC/isLC、类型转换 isK、不换行跳过 isN、isSingleLine）
/// 需要各自打印状态扩展，未接线前仍必须显式 Unsupported。
const PRINT_BITS_MAPPED: u16 = 0x001 | 0x004 | 0x008 | 0x010 | PRINT_BIT_DEFAULT_FORE;

impl<'a, 'b, B: LowerSink> Lower<'a, 'b, B> {
    /// `StmtBody::Print { arg_type, bits, .. }` 整臂降级（A3 语句面，接口面见模块文档）。
    ///
    /// `pc` 是该语句在 erbc 指令序列里的位置（仅用于 `Invalid`/`Unsupported` 报告）。
    pub(crate) fn lower_print_stmt(
        &mut self,
        st: &Stmt,
        pc: u32,
    ) -> Result<Vec<PendingStmt>, AdapterError> {
        let StmtBody::Print {
            arg_type,
            bits,
            flag,
        } = &st.body
        else {
            return invalid(pc, "lower_print_stmt requires a StmtBody::Print statement");
        };
        if *bits & !PRINT_BITS_MAPPED != 0 {
            return unsupported(
                pc,
                format!(
                    "PRINT bits 0x{bits:04x} include layout/transform flags not represented by Site::Print"
                ),
            );
        }
        // 显式换行触发只认 `flag`：L 后缀置 0x100（IsNewLine）；W/N 置 0x200（IsWaitInput，
        // exec 侧 `newline || wait` 同样发 Newline 并在等待前换行）。C#
        // ExpressionMediator.cs:58-66：`Console.Print(str,lineEnd)` 仅标记 isLastLineEnd，
        // 随后 `IsNewLine() || IsWaitInput()` 才 `Console.NewLine()`；Kotlin
        // StatementExecutor.kt:3117-3132 同口径。`bits` bit0 的 isLineEnd 是标记而非换行事件，
        // 故不参与 `newline`（否则普通 PRINT 会被误判成每条都换行，W22-L1 根因①）。
        let newline = (*flag & PRINT_FLAG_NEWLINE) != 0;
        let wait = (*flag & PRINT_FLAG_WAIT_INPUT) != 0;
        let default_fore = (*bits & PRINT_BIT_DEFAULT_FORE) != 0;
        let type_name =
            self.code
                .sstr
                .get(*arg_type as usize)
                .ok_or_else(|| AdapterError::Invalid {
                    pc,
                    what: format!("print arg_type index {arg_type} out of range"),
                })?;
        let Some(arg) = st.arg.as_ref() else {
            return invalid(pc, "PRINT statement without argument record");
        };
        let mut out: Vec<PendingStmt> = Vec::new();

        match type_name {
            "STR_NULLABLE" => {
                if arg.is_const {
                    let s = self.print_const_string(
                        arg,
                        pc,
                        "PRINT const argument lacks konst payload",
                    )?;
                    let form = self.emit.b.literal_form(s);
                    out.push(PendingStmt {
                        op: OP_PRINT,
                        site: if default_fore {
                            PendingSite::PrintDefaultFore { form, newline, wait }
                        } else {
                            PendingSite::Print { form, newline, wait }
                        },
                    });
                } else {
                    let n = self.single_node(&arg.body, pc)?;
                    let e = self.lower_expr(Arena::Stmt, n, pc)?;
                    out.push(PendingStmt {
                        op: OP_PRINTV,
                        site: if default_fore {
                            PendingSite::PrintValueDefaultFore { expr: e, newline, wait }
                        } else {
                            PendingSite::PrintValue { expr: e, newline, wait }
                        },
                    });
                }
            }
            "SP_PRINTV" => {
                let nodes: Vec<u32> = match &arg.body {
                    ArgBody::ExprList(v) => v.clone(),
                    ArgBody::One(n) => vec![*n],
                    _ => return unsupported(pc, "SP_PRINTV argument shape not supported"),
                };
                let mut template = String::new();
                for _ in 0..nodes.len() {
                    template.push_str("{}");
                }
                let mut pool = Vec::with_capacity(nodes.len());
                for n in nodes {
                    pool.push(self.lower_expr(Arena::Stmt, n, pc)?);
                }
                let form = self.emit.b.template_form(&template, &pool);
                out.push(PendingStmt {
                    op: OP_PRINT,
                    site: if default_fore {
                        PendingSite::PrintDefaultFore { form, newline, wait }
                    } else {
                        PendingSite::Print { form, newline, wait }
                    },
                });
            }
            "FORM_STR_NULLABLE" => {
                let pending = if arg.is_const {
                    let s = self.print_const_string(
                        arg,
                        pc,
                        "PRINT form const argument lacks konst payload",
                    )?;
                    let form = self.emit.b.literal_form(s);
                    PendingStmt {
                        op: OP_PRINT,
                        site: if default_fore {
                            PendingSite::PrintDefaultFore { form, newline, wait }
                        } else {
                            PendingSite::Print { form, newline, wait }
                        },
                    }
                } else {
                    let n = self.single_node(&arg.body, pc)?;
                    self.lower_stmt_form(Arena::Stmt, n, pc)?
                        .into_print(newline, wait, default_fore)
                };
                out.push(pending);
            }
            // PRINTS / PRINTFORMS 的参数形态（PrintSpec.kt:64-71：S/FORMS 都写
            // ArgType.STR_EXPRESSION；语义区分在语句名后缀与 bits bit4，
            // StatementExecutor.kt:3096-3101）。
            "STR_EXPRESSION" => {
                let code_name = self.code.sstr.get(st.code as usize).unwrap_or("");
                let is_forms_by_name = code_name
                    .strip_prefix("PRINT")
                    .map(|r| r.strip_prefix("SINGLE").unwrap_or(r).starts_with("FORMS"))
                    .unwrap_or(false);
                let is_forms = is_forms_by_name || (*bits & PRINT_BIT_IS_FORMS) != 0;
                if is_forms {
                    // PRINTFORMS 的语义是求值后再当 FORM 源码解析。
                    // - 编译器已将「字面量实参」二段解析前移成 FormStringTerm（Kotlin
                    //   ArgBuilders.strExpression），这里遇到 FormString 节点直接按普通
                    //   FORM 模板降级，`%expr%` / `{expr}` 均按原语义展开。
                    // - 非常量实参（如 NAME_FROM_PLACE(...)、STR:变量）在原版运行期做
                    //   二段解析；其求值结果若不含 `{`/`%` 占位，二段解析即恒等变换，
                    //   直接按普通字符串输出（OP_PRINTV）。语料中这类实参只产生地名/
                    //   数字/提示文本，不含 FORM 占位；含占位的动态串仍显式 Unsupported，
                    //   绝不把占位符当普通文本静默输出。
                    if !arg.is_const {
                        let n = self.single_node(&arg.body, pc)?;
                        if n == u32::MAX {
                            let form = self.emit.b.literal_form("");
                            out.push(PendingStmt {
                                op: OP_PRINT,
                                site: if default_fore {
                                    PendingSite::PrintDefaultFore { form, newline, wait }
                                } else {
                                    PendingSite::Print { form, newline, wait }
                                },
                            });
                            return Ok(out);
                        }
                        if let Some(ExprNode::FormString { .. }) = self.code.sarena.get(n as usize) {
                            let pending = self
                                .lower_stmt_form(Arena::Stmt, n, pc)?
                                .into_print(newline, wait, default_fore);
                            out.push(pending);
                            return Ok(out);
                        }
                        if let Some(ExprNode::StrLiteral { value, .. }) = self.code.sarena.get(n as usize) {
                            if value.contains('{') || value.contains('%') {
                                return unsupported(
                                    pc,
                                    "PRINTFORMS string contains runtime FORM placeholders; second parse is not wired in exec",
                                );
                            }
                            let form = self.emit.b.literal_form(value.as_str());
                            out.push(PendingStmt {
                                op: OP_PRINT,
                                site: if default_fore {
                                    PendingSite::PrintDefaultFore { form, newline, wait }
                                } else {
                                    PendingSite::Print { form, newline, wait }
                                },
                            });
                            return Ok(out);
                        }
                        let e = self.lower_expr(Arena::Stmt, n, pc)?;
                        out.push(PendingStmt {
                            op: OP_PRINTV,
                            site: if default_fore {
                                PendingSite::PrintValueDefaultFore { expr: e, newline, wait }
                            } else {
                                PendingSite::PrintValue { expr: e, newline, wait }
                            },
                        });
                        return Ok(out);
                    }
                    let text = self.print_const_string(
                        arg,
                        pc,
                        "PRINTFORMS const argument lacks konst payload",
                    )?;
                    if text.contains('{') || text.contains('%') {
                        return unsupported(
                            pc,
                            "PRINTFORMS string contains runtime FORM placeholders; second parse is not wired in exec",
                        );
                    }
                    // 已静态证明无任何 FORM 占位，二次解析是恒等变换：直接按字面文本发射
                    // 普通 OP_PRINT。
                    let form = self.emit.b.literal_form(text);
                    out.push(PendingStmt {
                        op: OP_PRINT,
                        site: if default_fore {
                            PendingSite::PrintDefaultFore { form, newline, wait }
                        } else {
                            PendingSite::Print { form, newline, wait }
                        },
                    });
                    return Ok(out);
                }
                let pending = if arg.is_const {
                    let s =
                        self.print_const_string(arg, pc, "PRINT S argument lacks konst payload")?;
                    // PRINTS 不做 FORM 解析：字面串原样输出（`{}` 也按字面）。
                    let form = self.emit.b.literal_form(s);
                    PendingStmt {
                        op: OP_PRINT,
                        site: if default_fore {
                            PendingSite::PrintDefaultFore { form, newline, wait }
                        } else {
                            PendingSite::Print { form, newline, wait }
                        },
                    }
                } else {
                    let n = self.single_node(&arg.body, pc)?;
                    let is_form_node = matches!(
                        self.code.sarena.get(n as usize),
                        Some(ExprNode::FormString { .. })
                    );
                    if is_form_node {
                        self.lower_stmt_form(Arena::Stmt, n, pc)?
                            .into_print(newline, wait, default_fore)
                    } else {
                        let e = self.lower_expr(Arena::Stmt, n, pc)?;
                        let form = self.emit.b.template_form("{}", &[e]);
                        PendingStmt {
                            op: OP_PRINT,
                            site: if default_fore {
                                PendingSite::PrintDefaultFore { form, newline, wait }
                            } else {
                                PendingSite::Print { form, newline, wait }
                            },
                        }
                    }
                };
                out.push(pending);
            }
            other => {
                return unsupported(
                    pc,
                    format!("print argument type `{other}` not mapped in M0 runtime"),
                );
            }
        }
        Ok(out)
    }

    /// W19-L1：PRINTPLAIN / PRINTPLAINFORM / REUSELASTLINE 共用的「单字符串表达式 → 专用打印站点」
    /// 降级。const 串走 `str_const` 原样；非 const 取唯一表达式节点 `lower_expr`（FormString
    /// 节点由 `lower_expr` 降为 EXPR_FORM，exec 求值即渲染结果）；空节点（NONE_REF）回落空串常量。
    ///
    /// 语义锚：Kotlin `StatementExecutor.kt:398-407`（PRINTPLAIN 族）、`:459-462`（REUSELASTLINE）。
    pub(crate) fn lower_w19_plain_expr(
        &mut self,
        st: &Stmt,
        pc: u32,
        op: u8,
        mk_site: impl FnOnce(ExprIdx) -> PendingSite,
    ) -> Result<PendingStmt, AdapterError> {
        let Some(arg) = st.arg.as_ref() else {
            return invalid(pc, "W19-L1 plain print statement without argument record");
        };
        let expr = if arg.is_const {
            let s =
                self.print_const_string(arg, pc, "plain print const argument lacks konst payload")?;
            self.emit.b.str_const(s)
        } else {
            let n = self.single_node(&arg.body, pc)?;
            if n == u32::MAX {
                self.emit.b.str_const("")
            } else {
                self.lower_expr(Arena::Stmt, n, pc)?
            }
        };
        Ok(PendingStmt {
            op,
            site: mk_site(expr),
        })
    }

    /// `arg.konst` 的串池读出（`is_const` 位的 konst 载荷；`missing` 是该臂的既有缺失文案）。
    fn print_const_string(
        &self,
        arg: &rusera_vm_ir::program::Arg,
        pc: u32,
        missing: &str,
    ) -> Result<&'a str, AdapterError> {
        let Some((ks, _)) = arg.konst else {
            return invalid(pc, missing);
        };
        self.code
            .sstr
            .get(ks as usize)
            .ok_or_else(|| AdapterError::Invalid {
                pc,
                what: format!("konst string index {ks} out of range"),
            })
    }
}
/// 模块内语义测试：把单个 `StmtBody::Print` 经 `lower_print_stmt` 降级，装进最小
/// `FlatImage`（`MAIN`：打印语句 + `Return`），在真实 `KernelExec` 上执行并收回控制台事件。
/// 这样不依赖 `lib.rs` 的调用点接线（w2-core 负责），新形态的**语义**在本 crate 内即可断言。
#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::collections::HashMap;

    use crate::program;
    use crate::{
        console_event_lines, function_index_by_upper, summarize_func_params, GlobalPlan, LowerCode,
        LowerEmit, LowerPlanView, LowerState, PrivatePlan, ProgramBuilder, StmtLookup, StrLookup,
        VarType, OP_RETURN,
    };
    use rusera_vm_exec::{ExecConfig, FuncMeta, KernelExec, Site, YieldKind};
    use rusera_vm_ir::program::{
        Arg, ArgBody, FormConv, FormPart, FuncInfo, Inst, Program, Stmt, StmtPool,
    };

    use super::*;

    fn int_node(value: i64) -> ExprNode {
        ExprNode::IntLiteral {
            value,
            line: 1,
            col: 1,
        }
    }

    fn str_node(value: &str) -> ExprNode {
        ExprNode::StrLiteral {
            value: value.to_string(),
            line: 1,
            col: 1,
        }
    }

    fn form_node(parts: Vec<FormPart>) -> ExprNode {
        ExprNode::FormString {
            parts,
            line: 1,
            col: 1,
        }
    }

    fn text(t: &str) -> FormPart {
        FormPart::Text(t.to_string())
    }

    fn embedded(ast: u32, conv: FormConv) -> FormPart {
        FormPart::Embedded { ast, conv }
    }

    fn binary_node(op: &str, left: u32, right: u32) -> ExprNode {
        ExprNode::Binary {
            op: op.to_string(),
            left,
            right,
            operand_type: 0,
            line: 1,
            col: 1,
        }
    }

    fn arg_one(node: u32) -> Arg {
        Arg {
            tag: 2,
            is_const: false,
            konst: None,
            body: ArgBody::One(node),
        }
    }

    fn arg_const(konst_idx: u32, node: u32) -> Arg {
        Arg {
            tag: 2,
            is_const: true,
            konst: Some((konst_idx, 0)),
            body: ArgBody::One(node),
        }
    }

    fn arg_list(nodes: Vec<u32>) -> Arg {
        // ArgTag.SP_PRINT_V = 33（ErbcFormat.kt：码 33 与码 3 都解作 ExprList）。
        Arg {
            tag: 33,
            is_const: false,
            konst: None,
            body: ArgBody::ExprList(nodes),
        }
    }

    fn build_program(
        nodes: Vec<ExprNode>,
        strings: Vec<String>,
        code: u32,
        arg_type: u32,
        bits: u16,
        flag: i32,
        arg: Option<Arg>,
    ) -> Program<'static> {
        let stmt = Stmt {
            tag: 2,
            line: 1,
            raw: 0,
            code,
            body: StmtBody::Print {
                arg_type,
                bits,
                flag,
            },
            arg,
        };
        Program {
            version: 1,
            strings: Vec::new(),
            constants: Vec::new(),
            exprs: None,
            stmts: Some(StmtPool {
                strings,
                nodes,
                stmts: vec![stmt],
            }),
            functions: vec![FuncInfo {
                name: Cow::Borrowed("MAIN"),
                entry_pc: 0,
                arity: 0,
                slot_count: 0,
                labels: Vec::new(),
                param_names: Vec::new(),
            }],
            entry_function: 0,
            global_slots: 0,
            code: vec![Inst::new(29, 0, 0, -1)].into(),
            lines: None,
            call_args: Vec::new(),
        }
    }

    /// 把控制台事件行里的文本块解成字符串（code point 逆序，照收尾链口径）。
    fn texts(events: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        for line in events {
            let Some(at) = line.find("\"utf16le_hex\":\"").map(|i| i + 15) else {
                continue;
            };
            let rest = &line[at..];
            let end = rest.find('"').unwrap_or(rest.len());
            let hex = &rest[..end];
            let mut units = Vec::with_capacity(hex.len() / 4);
            let bytes = hex.as_bytes();
            let mut i = 0;
            while i + 4 <= bytes.len() {
                let pair = std::str::from_utf8(&bytes[i..i + 4]).unwrap_or("0000");
                // 载荷是按字节写的 UTF-16LE：4 个十六进制字符 = 2 字节，低字节在前。
                let v = u16::from_str_radix(pair, 16).unwrap_or(0).swap_bytes();
                units.push(v);
                i += 4;
            }
            out.push(String::from_utf16_lossy(&units));
        }
        out
    }

    /// 走完整链：合成 `Program` → `lower_print_stmt` → 装 `FlatImage` → `KernelExec` 跑 `MAIN`。
    /// `flag` 透传 `StmtBody::Print.flag`（0x100=L 换行 / 0x200=W/N 等待）；`bits` 仅 isLineEnd 标记。
    fn run_print_flag(
        nodes: Vec<ExprNode>,
        strings: Vec<String>,
        code: u32,
        arg_type: u32,
        bits: u16,
        flag: i32,
        arg: Option<Arg>,
    ) -> Result<Vec<String>, String> {
        let prog = build_program(nodes, strings, code, arg_type, bits, flag, arg);
        let call_args: Vec<program::CallSite<'_>> = Vec::new();
        let empty_nodes: Vec<ExprNode> = Vec::new();
        let empty_plan = PrivatePlan {
            by_func: vec![HashMap::new(); prog.functions.len()],
            dyn_int: vec![0; prog.functions.len()],
            dyn_str: vec![0; prog.functions.len()],
            static_int: 0,
            static_str: 0,
            static_real_base: 0,
            static_real_count: 0,
        };
        let pc_owner = vec![0u32];
        let mut builder = ProgramBuilder::new();
        let fn_params =
            summarize_func_params(&prog, None, None, None, &empty_plan, None, &mut builder)
                .expect("synthetic metadata");
        let sp = prog
            .stmts
            .as_ref()
            .expect("synthetic program has a stmt pool");
        // A2 合并接线：`Lower` 的命名系统变量表（与 `lower_program_inner` 同源，不手抄）。
        let mut sys_names: HashMap<String, VarType> = HashMap::new();
        for d in rusera_vm_store::named_system_defs() {
            sys_names
                .entry(d.name.to_ascii_uppercase())
                .or_insert(d.typ);
        }
        let func_by_upper = function_index_by_upper(&prog);
        let mut lower = Lower {
            code: LowerCode {
                prog: &prog,
                call_args: &call_args,
                epool: crate::ExprLookup::Slice(&empty_nodes),
                sarena: crate::ExprLookup::Slice(sp.nodes.as_slice()),
                sstr: StrLookup::Slice(sp.strings.as_slice()),
                stmts: StmtLookup::Pool(sp.stmts.as_slice()),
                code_len: 1,
                pc_owner: &pc_owner,
            },
            plan: LowerPlanView {
                tbase: 0,
                result_slots: 1,
                count_base: 1,
                count_slots: 1,
                private: &empty_plan,
                fn_params: &fn_params,
                func_by_upper: &func_by_upper,
                sys_names: &sys_names,
                globals: &GlobalPlan::default(),
                global_int_base: 0,
                global_str_base: 0,
                private_static_real_base: 0,
            },
            emit: LowerEmit { b: &mut builder },
            state: LowerState { expr_depth: 0 },
        };
        let st = &sp.stmts[0];
        let lowered = lower
            .lower_print_stmt(st, 0)
            .map_err(|e| format!("lower: {e}"))?;
        drop(lower);
        let mut b = builder;
        for ps in &lowered {
            let site = match &ps.site {
                PendingSite::Print {
                    form,
                    newline,
                    wait,
                } => Site::Print {
                    form: *form,
                    newline: *newline,
                    wait: *wait,
                },
                PendingSite::PrintValue {
                    expr,
                    newline,
                    wait,
                } => Site::PrintValue {
                    expr: *expr,
                    newline: *newline,
                    wait: *wait,
                },
                PendingSite::PrintDefaultFore {
                    form,
                    newline,
                    wait,
                } => Site::PrintDefaultFore {
                    form: *form,
                    newline: *newline,
                    wait: *wait,
                },
                PendingSite::PrintValueDefaultFore {
                    expr,
                    newline,
                    wait,
                } => Site::PrintValueDefaultFore {
                    expr: *expr,
                    newline: *newline,
                    wait: *wait,
                },
                PendingSite::DebugPrint { form, newline } => Site::DebugPrint {
                    form: *form,
                    newline: *newline,
                },
                PendingSite::DebugPrintValue { expr, newline } => Site::DebugPrintValue {
                    expr: *expr,
                    newline: *newline,
                },
                PendingSite::Throw { form } => Site::Throw { form: *form },
                PendingSite::ThrowValue { expr } => Site::ThrowValue { expr: *expr },
                PendingSite::PrintPlain { expr } => Site::PrintPlain { expr: *expr },
                PendingSite::ReuseLastLine { expr } => Site::ReuseLastLine { expr: *expr },
                other => return Err(format!("unexpected pending site {other:?}")),
            };
            b.add_stmt(ps.op, site);
        }
        let zero = b.int_const(0);
        b.add_stmt(OP_RETURN, Site::Return { expr: zero });
        let end = b.stmt_count();
        b.add_func(FuncMeta {
            name: "MAIN".into(),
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
        let image = b.finish().map_err(|e| format!("finish: {e}"))?;
        let mut kernel = KernelExec::new(image, ExecConfig::default());
        let mut out = kernel
            .call_function("MAIN", 1_000, 0)
            .map_err(|e| format!("call: {e}"))?;
        let mut rounds = 0;
        while let YieldKind::BudgetExhausted { executed } = out.kind {
            // 等待态（W/N → AwaitInput）下 `step` 以 executed=0 的 BudgetExhausted 让步
            // （vm.rs:1181-1196）；合成单语句程序不喂键，PRINT 的 Text/Newline 块已在
            // 等待前落盘，到此停止即可。
            if executed == 0 {
                break;
            }
            rounds += 1;
            if rounds > 16 {
                return Err("step budget exhausted".into());
            }
            out = kernel.step(1_000, 0).map_err(|e| format!("step: {e}"))?;
        }
        if matches!(out.kind, YieldKind::Aborted) {
            return Err("aborted".into());
        }
        Ok(console_event_lines(&kernel.console_delta(0)))
    }

    /// 旧调用面：`flag=0`（无 L/W/N 后缀，普通 PRINT 不产生显式换行）。
    fn run_print(
        nodes: Vec<ExprNode>,
        strings: Vec<String>,
        code: u32,
        arg_type: u32,
        bits: u16,
        arg: Option<Arg>,
    ) -> Result<Vec<String>, String> {
        run_print_flag(nodes, strings, code, arg_type, bits, 0, arg)
    }

    /// 简写：`strings = [arg_type, code_name]`（下标 0 / 1）。
    fn run_simple(
        nodes: Vec<ExprNode>,
        arg_type: &str,
        code_name: &str,
        bits: u16,
        arg: Option<Arg>,
    ) -> Result<Vec<String>, String> {
        let strings = vec![arg_type.to_string(), code_name.to_string()];
        run_print(nodes, strings, 1, 0, bits, arg)
    }

    #[test]
    fn str_nullable_const_prints_literal_and_lineend_marker_does_not_newline() {
        let strings = vec![
            "STR_NULLABLE".to_string(),
            "PRINT".to_string(),
            "hello{}".to_string(),
        ];
        // is_const → literal_form：`{}` 原样输出（不做 FORM 解析）。
        // W22-L1 根因①：bits bit0 是 isLineEnd 标记（Console.Print 的 lineEnd 形参），
        // 不是换行事件；普通 PRINT（flag=0）只出文本块。
        let marked = run_print_flag(
            vec![int_node(0)],
            strings.clone(),
            1,
            0,
            PRINT_BIT_LINE_END,
            0,
            Some(arg_const(2, 0)),
        )
        .unwrap();
        assert_eq!(texts(&marked), vec!["hello{}".to_string()]);
        assert_eq!(
            marked.len(),
            1,
            "仅 isLineEnd 标记、无 L/W flag → 只有文本块：{marked:?}"
        );

        // L 后缀 flag 0x100（IsNewLine）→ 文本块 + 换行块。
        let l_suffix = run_print_flag(
            vec![int_node(0)],
            strings.clone(),
            1,
            0,
            PRINT_BIT_LINE_END,
            PRINT_FLAG_NEWLINE,
            Some(arg_const(2, 0)),
        )
        .unwrap();
        assert_eq!(texts(&l_suffix), vec!["hello{}".to_string()]);
        assert_eq!(
            l_suffix.len(),
            2,
            "flag 0x100(L) → 文本块 + 换行块：{l_suffix:?}"
        );

        // W/N 后缀 flag 0x200（IsWaitInput）→ exec 经 `newline || wait` 同样发换行块。
        let wait_suffix = run_print_flag(
            vec![int_node(0)],
            strings,
            1,
            0,
            PRINT_BIT_LINE_END,
            PRINT_FLAG_WAIT_INPUT,
            Some(arg_const(2, 0)),
        )
        .unwrap();
        assert_eq!(texts(&wait_suffix), vec!["hello{}".to_string()]);
        assert_eq!(
            wait_suffix.len(),
            2,
            "flag 0x200(W/N) → 文本块 + 换行块：{wait_suffix:?}"
        );
    }

    #[test]
    fn str_nullable_expr_renders_as_value() {
        let ev = run_simple(
            vec![int_node(42)],
            "STR_NULLABLE",
            "PRINT",
            0,
            Some(arg_one(0)),
        )
        .unwrap();
        assert_eq!(texts(&ev), vec!["42".to_string()]);
    }

    #[test]
    fn sp_printv_concatenates_terms_in_order() {
        // PRINTV 逐项按值种类拼字符串（StatementExecutor.kt:1773-1780）。
        let ev = run_simple(
            vec![int_node(7), str_node("ab")],
            "SP_PRINTV",
            "PRINTV",
            0,
            Some(arg_list(vec![0, 1])),
        )
        .unwrap();
        assert_eq!(texts(&ev), vec!["7ab".to_string()]);
    }

    #[test]
    fn form_str_renders_text_and_embedded_value() {
        let nodes = vec![
            int_node(7),
            form_node(vec![
                text("v="),
                embedded(
                    0,
                    FormConv::Percent {
                        width: None,
                        align_left: false,
                    },
                ),
            ]),
        ];
        let ev = run_simple(nodes, "FORM_STR_NULLABLE", "PRINTFORM", 0, Some(arg_one(1))).unwrap();
        assert_eq!(texts(&ev), vec!["v=7".to_string()]);
    }

    #[test]
    fn align_left_without_width_is_plain_placeholder_for_both_braces() {
        // width=None 时对齐位不参与语义（FormStringTerm.kt:112 / :128 先判宽度早退；
        // StrForm.cs:50-53 / :67-70 同形）。
        for conv in [
            FormConv::Curly {
                width: None,
                align_left: true,
            },
            FormConv::Percent {
                width: None,
                align_left: true,
            },
        ] {
            let nodes = vec![int_node(7), form_node(vec![text("v="), embedded(0, conv)])];
            let ev =
                run_simple(nodes, "FORM_STR_NULLABLE", "PRINTFORM", 0, Some(arg_one(1))).unwrap();
            assert_eq!(texts(&ev), vec!["v=7".to_string()]);
        }
    }

    #[test]
    fn form_width_padding_matches_kotlin_and_csharp_anchors() {
        // Curly `{expr,w,c}`（FormStringTerm.kt:107-119；StrForm.cs:50-58）：默认补前，align_left 补后。
        // FormConv::Curly 的 width 是 arena 节点下标（lower_form_expr），不是字面值。
        for (w, align_left, expected) in [
            (4, true, "7   "),
            (4, false, "   7"),
            // width=0 不补（KT:112-118；StrForm.cs:55-58）。
            (0, true, "7"),
            (0, false, "7"),
        ] {
            let nodes = vec![
                int_node(7),
                int_node(w),
                form_node(vec![
                    text("v="),
                    embedded(
                        0,
                        FormConv::Curly {
                            width: Some(1),
                            align_left,
                        },
                    ),
                ]),
            ];
            let ev =
                run_simple(nodes, "FORM_STR_NULLABLE", "PRINTFORM", 0, Some(arg_one(2))).unwrap();
            assert_eq!(texts(&ev), vec![format!("v={expected}")]);
        }
        // Percent `%expr,w,c%`（KT:126-134；StrForm.cs:62-84）：CP932 字节宽度补偿，「あ」2 字节多得 1 格。
        for (w, align_left, expected) in [
            (5, false, "   あ"),
            (5, true, "あ   "),
            (3, false, " あ"),
            (0, false, "あ"),
        ] {
            let nodes = vec![
                str_node("あ"),
                int_node(w),
                form_node(vec![
                    text("c="),
                    embedded(
                        0,
                        FormConv::Percent {
                            width: Some(1),
                            align_left,
                        },
                    ),
                ]),
            ];
            let ev =
                run_simple(nodes, "FORM_STR_NULLABLE", "PRINTFORM", 0, Some(arg_one(2))).unwrap();
            assert_eq!(texts(&ev), vec![format!("c={expected}")]);
        }
    }

    #[test]
    fn form_width_expression_evaluates_at_runtime() {
        // 宽度位是任意表达式（FormStringTerm.kt:74-79 widthAst 运行期求值取整）：
        // nodes[2] = PLUS(1, 1) = 4。
        let nodes = vec![
            int_node(7),
            int_node(2),
            binary_node("PLUS", 1, 1),
            form_node(vec![
                text("v="),
                embedded(
                    0,
                    FormConv::Curly {
                        width: Some(2),
                        align_left: false,
                    },
                ),
            ]),
        ];
        let ev = run_simple(nodes, "FORM_STR_NULLABLE", "PRINTFORM", 0, Some(arg_one(3))).unwrap();
        assert_eq!(texts(&ev), vec!["v=   7".to_string()]);
    }

    #[test]
    fn form_width_errors_follow_eval_form() {
        // 负宽：Curly eval_form → render_conv_i64 → KT:113-117「宽度(-1)不能为负数」。
        let nodes = vec![
            int_node(7),
            int_node(-1),
            form_node(vec![embedded(
                0,
                FormConv::Curly {
                    width: Some(1),
                    align_left: false,
                },
            )]),
        ];
        let err =
            run_simple(nodes, "FORM_STR_NULLABLE", "PRINTFORM", 0, Some(arg_one(2))).unwrap_err();
        assert!(err.contains("宽度(-1)不能为负数"), "got: {err}");

        // 宽度表达式非数值：eval_form「format width must be numeric」。
        let nodes = vec![
            int_node(7),
            str_node("w"),
            form_node(vec![embedded(
                0,
                FormConv::Curly {
                    width: Some(1),
                    align_left: false,
                },
            )]),
        ];
        let err =
            run_simple(nodes, "FORM_STR_NULLABLE", "PRINTFORM", 0, Some(arg_one(2))).unwrap_err();
        assert!(err.contains("format width must be numeric"), "got: {err}");

        // Curly 对非数值（必须带宽度才走 EXPR_FORM；裸 `{}` 走模板占位按 getStrValue 渲染）：
        let nodes = vec![
            str_node("x"),
            int_node(0),
            form_node(vec![embedded(
                0,
                FormConv::Curly {
                    width: Some(1),
                    align_left: false,
                },
            )]),
        ];
        let err =
            run_simple(nodes, "FORM_STR_NULLABLE", "PRINTFORM", 0, Some(arg_one(2))).unwrap_err();
        assert!(
            err.contains("curly conversion expects numeric operand"),
            "got: {err}"
        );

        // Percent 对非字符串：
        let nodes = vec![
            int_node(1),
            int_node(0),
            form_node(vec![embedded(
                0,
                FormConv::Percent {
                    width: Some(1),
                    align_left: false,
                },
            )]),
        ];
        let err =
            run_simple(nodes, "FORM_STR_NULLABLE", "PRINTFORM", 0, Some(arg_one(2))).unwrap_err();
        assert!(
            err.contains("percent conversion expects string operand"),
            "got: {err}"
        );
    }
    #[test]
    fn yenat_with_constant_condition_folds_to_the_selected_branch() {
        // cond = 1 → if_true；cond = 0 → if_false（FormStringTerm.kt:137-138）。
        let yenat = FormConv::YenAt {
            if_true: 2,
            if_false: 3,
        };
        let nodes = vec![
            int_node(1),
            form_node(vec![text("v="), embedded(0, yenat.clone())]),
            form_node(vec![text("T")]),
            form_node(vec![text("F")]),
        ];
        let ev = run_print(
            nodes.clone(),
            vec![
                "FORM_STR_NULLABLE".to_string(),
                "PRINTFORM".to_string(),
                "x".to_string(),
            ],
            1,
            0,
            0,
            Some(arg_one(1)),
        )
        .unwrap();
        assert_eq!(texts(&ev), vec!["v=T".to_string()]);

        let nodes_false = vec![
            int_node(0),
            form_node(vec![text("v="), embedded(0, yenat.clone())]),
            form_node(vec![text("T")]),
            form_node(vec![text("F")]),
        ];
        let ev = run_print(
            nodes_false,
            vec![
                "FORM_STR_NULLABLE".to_string(),
                "PRINTFORM".to_string(),
                "x".to_string(),
            ],
            1,
            0,
            0,
            Some(arg_one(1)),
        )
        .unwrap();
        assert_eq!(texts(&ev), vec!["v=F".to_string()]);
    }

    #[test]
    fn yenat_folded_branch_uses_get_str_value_shape() {
        // 分支是 StrLiteral → 直接拼文本（Expr.kt:87）；是 IntLiteral → getStrValue 恒 ""（:76）。
        let nodes = vec![
            int_node(1),
            form_node(vec![embedded(
                0,
                FormConv::YenAt {
                    if_true: 2,
                    if_false: 3,
                },
            )]),
            str_node("S"),
            int_node(9),
        ];
        let ev = run_print(
            nodes,
            vec![
                "FORM_STR_NULLABLE".to_string(),
                "PRINTFORM".to_string(),
                "x".to_string(),
            ],
            1,
            0,
            0,
            Some(arg_one(1)),
        )
        .unwrap();
        assert_eq!(texts(&ev), vec!["S".to_string()]);

        let nodes_empty = vec![
            int_node(1),
            form_node(vec![embedded(
                0,
                FormConv::YenAt {
                    if_true: 2,
                    if_false: 3,
                },
            )]),
            int_node(9),
            str_node("S"),
        ];
        let ev = run_print(
            nodes_empty,
            vec![
                "FORM_STR_NULLABLE".to_string(),
                "PRINTFORM".to_string(),
                "x".to_string(),
            ],
            1,
            0,
            0,
            Some(arg_one(1)),
        )
        .unwrap();
        assert!(
            texts(&ev).is_empty(),
            "IntLiteral.getStrValue 为空串：{ev:?}"
        );
    }

    #[test]
    fn yenat_runtime_condition_selects_branch_at_runtime() {
        // FORM YenAt 条件为运行期表达式（FormStringTerm.kt:136-138）：非 0 走 ifTrue。
        let nodes = vec![
            int_node(1),
            binary_node("PLUS", 0, 0),
            form_node(vec![text("T")]),
            form_node(vec![text("F")]),
            form_node(vec![
                text("v="),
                embedded(
                    1,
                    FormConv::YenAt {
                        if_true: 2,
                        if_false: 3,
                    },
                ),
            ]),
        ];
        let ev = run_simple(nodes, "FORM_STR_NULLABLE", "PRINTFORM", 0, Some(arg_one(4))).unwrap();
        assert_eq!(texts(&ev), vec!["v=T".to_string()]);
    }
    #[test]
    fn literal_braces_in_form_text_render_verbatim() {
        // EXPR_FORM 的文本片段直接拼接，字面 { } 不受 template_form 占位扫描限制。
        let nodes = vec![form_node(vec![text("a{b}c}")])];
        let ev = run_simple(nodes, "FORM_STR_NULLABLE", "PRINTFORM", 0, Some(arg_one(0))).unwrap();
        assert_eq!(texts(&ev), vec!["a{b}c}".to_string()]);

        // YenAt 选中 StrLiteral 分支同走 EXPR_FORM（分支值是 Str → 原样文本）。
        let nodes = vec![
            int_node(1),
            form_node(vec![embedded(
                0,
                FormConv::YenAt {
                    if_true: 2,
                    if_false: 3,
                },
            )]),
            str_node("a}"),
            str_node("x"),
        ];
        let ev = run_simple(nodes, "FORM_STR_NULLABLE", "PRINTFORM", 0, Some(arg_one(1))).unwrap();
        assert_eq!(texts(&ev), vec!["a}".to_string()]);
    }
    #[test]
    fn str_expression_form_node_renders_template_and_non_form_uses_placeholder() {
        let nodes = vec![
            int_node(5),
            form_node(vec![
                text("x="),
                embedded(
                    0,
                    FormConv::Curly {
                        width: None,
                        align_left: false,
                    },
                ),
            ]),
        ];
        let ev = run_simple(nodes, "STR_EXPRESSION", "PRINTS", 0, Some(arg_one(1))).unwrap();
        assert_eq!(texts(&ev), vec!["x=5".to_string()]);

        // 非 FormString 节点 → 单占位 "{}" 按 getStrValue 形状输出。
        let ev = run_simple(
            vec![int_node(9)],
            "STR_EXPRESSION",
            "PRINTS",
            0,
            Some(arg_one(0)),
        )
        .unwrap();
        assert_eq!(texts(&ev), vec!["9".to_string()]);
    }

    #[test]
    fn str_expression_const_prints_literals_without_form_parsing() {
        let strings = vec![
            "STR_EXPRESSION".to_string(),
            "PRINTS".to_string(),
            "a{{b}}".to_string(),
        ];
        let ev = run_print(vec![int_node(0)], strings, 1, 0, 0, Some(arg_const(2, 0))).unwrap();
        assert_eq!(texts(&ev), vec!["a{{b}}".to_string()]);
    }

    #[test]
    fn w19_l1_printforms_lowers_and_emits_evaluated_string() {
        // 名后缀 PRINTFORMS 与 bit4 isForms 进入 FORMS 分支；仅无可解析占位的静态字面串直出，
        // 运行动态或含 `{`/`%` 占位仍显式 Unsupported。
        let ev = run_simple(
            vec![str_node("abc")],
            "STR_EXPRESSION",
            "PRINTFORMS",
            0,
            Some(arg_one(0)),
        )
        .unwrap();
        assert_eq!(texts(&ev), vec!["abc".to_string()]);
        let ev = run_simple(
            vec![str_node("xy")],
            "STR_EXPRESSION",
            "PRINTS",
            PRINT_BIT_IS_FORMS,
            Some(arg_one(0)),
        )
        .unwrap();
        assert_eq!(texts(&ev), vec!["xy".to_string()]);
        // 仅 isLineEnd 标记（bits bit0）、无 L/W flag 的 PRINTFORMS 不产生换行块。
        let ev = run_print_flag(
            vec![str_node("z")],
            vec!["STR_EXPRESSION".to_string(), "PRINTFORMS".to_string()],
            1,
            0,
            PRINT_BIT_LINE_END,
            0,
            Some(arg_one(0)),
        )
        .unwrap();
        assert_eq!(texts(&ev), vec!["z".to_string()]);
        assert_eq!(ev.len(), 1, "仅 isLineEnd 标记的 PRINTFORMS 不换行：{ev:?}");
        // PRINTFORMSL：L 后缀置 flag 0x100（IsNewLine）→ 文本块 + 换行块。
        let ev = run_print_flag(
            vec![str_node("z")],
            vec!["STR_EXPRESSION".to_string(), "PRINTFORMSL".to_string()],
            1,
            0,
            PRINT_BIT_LINE_END,
            PRINT_FLAG_NEWLINE,
            Some(arg_one(0)),
        )
        .unwrap();
        assert_eq!(texts(&ev), vec!["z".to_string()]);
        assert_eq!(ev.len(), 2, "flag 0x100(L) → 文本块 + 换行块：{ev:?}");
        let err = run_simple(
            vec![str_node("x={1+1}")],
            "STR_EXPRESSION",
            "PRINTFORMS",
            0,
            Some(arg_one(0)),
        )
        .unwrap_err();
        assert!(err.contains("second parse"), "{err}");
        let err = run_print(
            vec![str_node("x")],
            vec![
                "STR_EXPRESSION".to_string(),
                "PRINTS".to_string(),
                "x".to_string(),
            ],
            1,
            0,
            0,
            Some(arg_one(0)),
        )
        .unwrap();
        assert_eq!(texts(&err), vec!["x".to_string()]);
    }

    #[test]
    fn debug_foreground_bit_is_mapped_for_plain_and_expression_prints() {
        let d_bits = PRINT_BIT_LINE_END | PRINT_BIT_DEFAULT_FORE;
        let ev = run_simple(
            vec![str_node("dbg")],
            "STR_NULLABLE",
            "PRINTD",
            d_bits,
            Some(arg_one(0)),
        )
        .unwrap();
        assert_eq!(texts(&ev), vec!["dbg".to_string()]);
        let ev = run_simple(
            vec![form_node(vec![text("formd")])],
            "FORM_STR_NULLABLE",
            "PRINTFORMD",
            d_bits,
            Some(arg_one(0)),
        )
        .unwrap();
        assert_eq!(texts(&ev), vec!["formd".to_string()]);
    }

    #[test]
    fn unmapped_print_bits_fail_closed_instead_of_printing_differently() {
        for bit in [0x002u16, 0x020, 0x040, 0x080, 0x200] {
            let err = run_print(
                vec![str_node("x")],
                vec![
                    "STR_NULLABLE".to_string(),
                    "PRINT".to_string(),
                    "x".to_string(),
                ],
                1,
                0,
                bit,
                Some(arg_one(0)),
            )
            .unwrap_err();
            assert!(err.contains("PRINT bits"), "bit 0x{bit:x}: {err}");
        }
    }

    #[test]
    fn form_const_keeps_literal_text_without_form_parsing() {
        let strings = vec![
            "FORM_STR_NULLABLE".to_string(),
            "PRINTFORM".to_string(),
            "raw {}".to_string(),
        ];
        let ev = run_print(vec![int_node(0)], strings, 1, 0, 0, Some(arg_const(2, 0))).unwrap();
        assert_eq!(texts(&ev), vec!["raw {}".to_string()]);
    }

    #[test]
    fn unknown_arg_type_and_missing_argument_are_invalid() {
        let err = run_print(
            vec![int_node(0)],
            vec!["BOGUS".to_string(), "PRINT".to_string()],
            1,
            0,
            0,
            Some(arg_one(0)),
        )
        .unwrap_err();
        assert!(
            err.contains("print argument type `BOGUS` not mapped"),
            "got: {err}"
        );
        let err = run_print(
            vec![int_node(0)],
            vec!["BOGUS".to_string(), "PRINT".to_string()],
            1,
            9,
            0,
            Some(arg_one(0)),
        )
        .unwrap_err();
        assert!(
            err.contains("print arg_type index 9 out of range"),
            "got: {err}"
        );
        let err = run_simple(vec![int_node(0)], "STR_NULLABLE", "PRINT", 0, None).unwrap_err();
        assert!(
            err.contains("PRINT statement without argument record"),
            "got: {err}"
        );
    }
}
