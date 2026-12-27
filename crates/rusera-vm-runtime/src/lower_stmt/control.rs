//! `控制流、等待、输入、退出与返回族`。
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
use crate::INPUT_KIND_ANYVALUE;
use crate::INPUT_KIND_MOUSEKEY;
use crate::INPUT_KIND_NUMBER;
use crate::INPUT_KIND_TEXT;
use crate::INPUT_KIND_TNUMBER;
use crate::INPUT_KIND_TTEXT;
use crate::NO_EXPR;
use crate::OP_ALIGNMENT;
use crate::OP_ASSERT;
use crate::OP_AWAIT;
use crate::OP_BEGIN;
use crate::OP_REDRAW;
use crate::OP_RESETDATA;
use crate::OP_THROW;
use crate::OP_TWAIT;
use crate::OP_W19_LONG;
use crate::OP_WAIT_INPUT;
use rusera_vm_ir::program::Stmt;

impl<'a, 'b, B: LowerSink> Lower<'a, 'b, B> {
    #[inline]
    pub(super) fn handles_control(name: &str) -> bool {
        matches!(
            name,
            "THROW"
                | "ASSERT"
                | "ALIGNMENT"
                | "REDRAW"
                | "WAIT"
                | "FORCEWAIT"
                | "WAITANYKEY"
                | "INPUTANY"
                | "INPUTMOUSEKEY"
                | "RESETDATA"
                | "BEGIN"
                | "FORCE_BEGIN"
                | "INPUT"
                | "INPUTS"
                | "ONEINPUT"
                | "ONEINPUTS"
                | "BINPUT"
                | "BINPUTS"
                | "ONEBINPUT"
                | "ONEBINPUTS"
                | "TINPUT"
                | "TINPUTS"
                | "TONEINPUT"
                | "TONEINPUTS"
                | "TINPUTNF"
                | "TINPUTSNF"
                | "TONEINPUTNF"
                | "TONEINPUTSNF"
                | "TWAIT"
                | "AWAIT"
                | "QUIT"
                | "FORCE_QUIT"
                | "QUIT_AND_RESTART"
                | "FORCE_QUIT_AND_RESTART"
                | "RETURNF"
                | "RETURNFORM"
                | "REF"
                | "REFBYNAME"
        )
    }

    /// `控制流、等待、输入、退出与返回族` 的唯一入口；调用方已用 `handles_control` 判定归属。
    #[inline]
    pub(super) fn lower_control(
        &mut self,
        name: &str,
        st: &Stmt,
        pc: u32,
        sstr: StrLookup<'_>,
        mut out: Vec<PendingStmt>,
    ) -> Result<Vec<PendingStmt>, AdapterError> {
        match name {
            // A3：THROW（Kotlin StatementExecutor.kt:1193-1197）：FORM_STR_NULLABLE。
            "THROW" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "THROW statement without argument record");
                };
                let pending = if arg.is_const {
                    let Some((ks, _)) = arg.konst else {
                        return invalid(pc, "THROW const argument lacks konst payload");
                    };
                    let s = sstr.get(ks as usize).ok_or_else(|| AdapterError::Invalid {
                        pc,
                        what: format!("konst string index {ks} out of range"),
                    })?;
                    PendingStmt {
                        op: OP_THROW,
                        site: PendingSite::Throw {
                            form: self.emit.b.literal_form(s),
                        },
                    }
                } else {
                    let n = self.single_node(&arg.body, pc)?;
                    self.lower_stmt_form(Arena::Stmt, n, pc)?.into_throw()
                };
                out.push(pending);
            }
            // A3：ASSERT（Kotlin StatementExecutor.kt:1190-1192）：INT_EXPRESSION。
            "ASSERT" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "ASSERT statement without argument record");
                };
                let n = self.single_node(&arg.body, pc)?;
                if n == u32::MAX {
                    return unsupported(pc, "ASSERT argument is NONE_REF".to_string());
                }
                let cond = self.lower_expr(Arena::Stmt, n, pc)?;
                out.push(PendingStmt {
                    op: OP_ASSERT,
                    site: PendingSite::Assert { cond },
                });
            }
            // A3：ALIGNMENT（Kotlin StatementExecutor.kt:519-527）：STR 类型恒为字面常量，
            // 写侧 is_const + konst 串（erbcc-rs args.rs:177-191）。
            "ALIGNMENT" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "ALIGNMENT statement without argument record");
                };
                let expr = if arg.is_const {
                    let Some((ks, _)) = arg.konst else {
                        return invalid(pc, "ALIGNMENT const argument lacks konst payload");
                    };
                    let s = sstr.get(ks as usize).ok_or_else(|| AdapterError::Invalid {
                        pc,
                        what: format!("konst string index {ks} out of range"),
                    })?;
                    self.emit.b.str_const(s)
                } else {
                    let n = self.single_node(&arg.body, pc)?;
                    if n == u32::MAX {
                        return unsupported(pc, "ALIGNMENT argument is NONE_REF".to_string());
                    }
                    self.lower_expr(Arena::Stmt, n, pc)?
                };
                out.push(PendingStmt {
                    op: OP_ALIGNMENT,
                    site: PendingSite::Alignment { expr },
                });
            }
            // A3：REDRAW（Kotlin StatementExecutor.kt:529-531）：INT_EXPRESSION。
            "REDRAW" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "REDRAW statement without argument record");
                };
                let n = self.single_node(&arg.body, pc)?;
                if n == u32::MAX {
                    return unsupported(pc, "REDRAW argument is NONE_REF".to_string());
                }
                let expr = self.lower_expr(Arena::Stmt, n, pc)?;
                out.push(PendingStmt {
                    op: OP_REDRAW,
                    site: PendingSite::Redraw { expr },
                });
            }
            // A3：WAIT / FORCEWAIT（VOID 参数；Kotlin StatementExecutor.kt:700-716）。
            // WAIT = EnterKey 确认形态（C# ReadAnyKey(anykey:false)，
            // FunctionIdentifier.cs:773-783）；headless 确认面复用 WaitSpec::AnyKey
            // 状态机（文本键/ESC 门控为宿主 UI 面，见 rusera-vm-input wait.rs 模块注释）。
            "WAIT" => {
                out.push(PendingStmt {
                    op: OP_WAIT_INPUT,
                    site: PendingSite::WaitInput {
                        spec: Some(rusera_vm_exec::WaitSpec::EnterKey {
                            stop_mes_skip: false,
                        }),
                    },
                });
            }
            "FORCEWAIT" => {
                out.push(PendingStmt {
                    op: OP_WAIT_INPUT,
                    site: PendingSite::WaitInput {
                        spec: Some(rusera_vm_exec::WaitSpec::EnterKey {
                            stop_mes_skip: true,
                        }),
                    },
                });
            }
            // WAITANYKEY = 任意键形态（C# FunctionIdentifier.cs:794-797；
            // Kotlin StatementExecutor.kt:719-724）：显式 WaitSpec::AnyKey。
            "WAITANYKEY" => {
                out.push(PendingStmt {
                    op: OP_WAIT_INPUT,
                    site: PendingSite::WaitInput {
                        spec: Some(rusera_vm_exec::WaitSpec::AnyKey),
                    },
                });
            }
            // W27-L4：INPUTANY（C# FunctionIdentifier.cs:2095-2112；
            // Kotlin StatementExecutor.kt:781-792 ANY_VALUE 形态）。
            // 走 Site::Input ANYVALUE：exec 复用 Text 草稿状态机，提交时按
            // 整数→RESULT:0 / 否则→RESULTS:0 互斥写回。
            "INPUTANY" => {
                out.push(PendingStmt {
                    op: OP_WAIT_INPUT,
                    site: PendingSite::Input {
                        kind: INPUT_KIND_ANYVALUE,
                        time: NO_EXPR,
                        def: NO_EXPR,
                    },
                });
            }
            // W27-L4：INPUTMOUSEKEY（C# FunctionIdentifier.cs:2067-2093 `PrimitiveMouseKey`；
            // Kotlin StatementExecutor.kt:794-808）。无参 → WaitKey；可选 `time`（ms）
            // → TimedWaitKey，超时由 exec 整组写 RESULT:0..5=4,0,0,0,0,0
            // （C# EmueraConsole.cs:1044-1048）。time 为运行期表达式，走 Site::Input
            // 由 h_wait_input 求值后构造 WaitSpec（与 TINPUT 同路径）。
            "INPUTMOUSEKEY" => {
                let time_expr = match &st.arg {
                    None => NO_EXPR,
                    Some(arg) if matches!(arg.body, ArgBody::Void) => NO_EXPR,
                    Some(arg) => {
                        let node = self.single_node(&arg.body, pc)?;
                        if node == u32::MAX {
                            NO_EXPR
                        } else {
                            self.lower_expr(Arena::Stmt, node, pc)?
                        }
                    }
                };
                out.push(PendingStmt {
                    op: OP_WAIT_INPUT,
                    site: PendingSite::Input {
                        kind: INPUT_KIND_MOUSEKEY,
                        time: time_expr,
                        def: NO_EXPR,
                    },
                });
            }
            "RESETDATA" => {
                out.push(PendingStmt {
                    op: OP_RESETDATA,
                    site: PendingSite::ResetData,
                });
            }
            "BEGIN" | "FORCE_BEGIN" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, format!("{name} statement without argument record"));
                };
                let n = self.single_node(&arg.body, pc)?;
                let expr = self.lower_expr(Arena::Stmt, n, pc)?;
                out.push(PendingStmt {
                    op: OP_BEGIN,
                    site: PendingSite::Begin { expr },
                });
            }
            // INPUT/INPUTS（SP_INPUTS, tag 29, U32x3=[def,mouse,skip]）
            // 与 ONE*/B* 变体：只取 def，鼠标/跳过位不影响当前等待语义。
            "INPUT" | "INPUTS" | "ONEINPUT" | "ONEINPUTS" | "BINPUT" | "BINPUTS" | "ONEBINPUT"
            | "ONEBINPUTS" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, format!("{name} statement without argument record"));
                };
                let ArgBody::U32x3([def, _mouse, _skip]) = &arg.body else {
                    return invalid(pc, format!("{name} argument shape is not U32x3"));
                };
                let def_expr = if *def == u32::MAX {
                    NO_EXPR
                } else {
                    self.lower_expr(Arena::Stmt, *def, pc)?
                };
                let kind = if matches!(name, "INPUTS" | "ONEINPUTS" | "BINPUTS" | "ONEBINPUTS") {
                    INPUT_KIND_TEXT
                } else {
                    INPUT_KIND_NUMBER
                };
                out.push(PendingStmt {
                    op: OP_WAIT_INPUT,
                    site: PendingSite::Input {
                        kind,
                        time: NO_EXPR,
                        def: def_expr,
                    },
                });
            }
            // TINPUT/TINPUTS（SP_TINPUTS, tag 42, U32x6=[time,def,disp,msg,mouse,skip]）。
            // NF 后缀（蛇版 4.981 NoFocus 变体：CHANGELOG.md:510-514、
            // InputRequest.cs:51）参数/返回值与 T 前缀基指令相同，仅 UI 不强制
            // 滚动、不调 ApplyTextBoxChanges（L4 显示域）；headless 复用同一
            // Site::Input（kind/time/def 一致），故并入本臂。
            "TINPUT" | "TINPUTS" | "TONEINPUT" | "TONEINPUTS" | "TINPUTNF" | "TINPUTSNF"
            | "TONEINPUTNF" | "TONEINPUTSNF" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, format!("{name} statement without argument record"));
                };
                let ArgBody::U32x6([time, def, _disp, _msg, _mouse, _skip]) = &arg.body else {
                    return invalid(pc, format!("{name} argument shape is not U32x6"));
                };
                let time_expr = if *time == u32::MAX {
                    NO_EXPR
                } else {
                    self.lower_expr(Arena::Stmt, *time, pc)?
                };
                let def_expr = if *def == u32::MAX {
                    NO_EXPR
                } else {
                    self.lower_expr(Arena::Stmt, *def, pc)?
                };
                let kind = if matches!(
                    name,
                    "TINPUTS" | "TONEINPUTS" | "TINPUTSNF" | "TONEINPUTSNF"
                ) {
                    INPUT_KIND_TTEXT
                } else {
                    INPUT_KIND_TNUMBER
                };
                out.push(PendingStmt {
                    op: OP_WAIT_INPUT,
                    site: PendingSite::Input {
                        kind,
                        time: time_expr,
                        def: def_expr,
                    },
                });
            }
            // TWAIT(198)：C# FunctionIdentifier.cs:808-824；Kotlin StatementExecutor.kt:727-764。
            // erbc tag 40（SP_SWAP_CHARA），ArgBody::U32x2([time, form])；两参在 exec 侧
            // 等待前按 time→form 顺序求值，形态由第2参决定（0=EnterKey，非0=Void）。
            "TWAIT" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "TWAIT statement without argument record");
                };
                let ArgBody::U32x2([time_node, form_node]) = &arg.body else {
                    return invalid(
                        pc,
                        format!("{name} argument shape is not U32x2: {:?}", arg.tag),
                    );
                };
                // NONE_REF(u32::MAX) 短路为 NO_EXPR（合成夹具/缺参容错；真实语料两参均为有效节点）。
                let time = if *time_node == u32::MAX {
                    NO_EXPR
                } else {
                    self.lower_expr(Arena::Stmt, *time_node, pc)?
                };
                let form = if *form_node == u32::MAX {
                    NO_EXPR
                } else {
                    self.lower_expr(Arena::Stmt, *form_node, pc)?
                };
                out.push(PendingStmt {
                    op: OP_TWAIT,
                    site: PendingSite::TWait { time, form },
                });
            }
            // AWAIT(11)：C# FunctionIdentifier.cs:2581-2606；Kotlin StatementExecutor.kt:1236-1259。
            // 可选 EXPRESSION_NULLABLE（tag 2）；缺省编码为 One(u32::MAX)=NONE_REF，
            // exec 侧按缺省（不睡只让出）处理，合法值 0..=10000ms。
            "AWAIT" => {
                let expr = match st.arg.as_ref() {
                    None => u32::MAX,
                    Some(arg) => match &arg.body {
                        ArgBody::One(n) if *n == u32::MAX => u32::MAX,
                        ArgBody::One(n) => self.lower_expr(Arena::Stmt, *n, pc)?,
                        other => {
                            return invalid(
                                pc,
                                format!("{name} argument shape is not One: {other:?}"),
                            );
                        }
                    },
                };
                out.push(PendingStmt {
                    op: OP_AWAIT,
                    site: PendingSite::Await { expr },
                });
            }
            "QUIT" => {
                // 外层 tag31 + arg Void；会话退出通道未接，exec 显式 Unsupported。
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::Quit as u8,
                        a: NO_EXPR,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            "FORCE_QUIT" => {
                // Kotlin :4180 force=true；C# Process.cs:1307-1320；exec kind59。
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::ForceQuit as u8,
                        a: NO_EXPR,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            "QUIT_AND_RESTART" => {
                // Kotlin :4179 restart=true；exec kind60。
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::QuitAndRestart as u8,
                        a: NO_EXPR,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            "FORCE_QUIT_AND_RESTART" => {
                // Kotlin :4181 restart+force；exec kind61。
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::ForceQuitAndRestart as u8,
                        a: NO_EXPR,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            // RETURNF（canonical 45；Kotlin Vm.kt:2427-2463 浮点返回；exec
            // OP_RETURNF/h_returnf w27_l1_flow.rs:28-54 走 Site::Return）。
            "RETURNF" => {
                let expr = if st
                    .arg
                    .as_ref()
                    .is_none_or(|arg| matches!(arg.body, ArgBody::Void))
                {
                    NO_EXPR
                } else {
                    self.lower_w19_one(st, pc)?
                };
                out.push(PendingStmt {
                    op: rusera_vm_exec::OP_RETURNF,
                    site: PendingSite::Return { expr },
                });
            }
            // RETURNFORM（canonical 46；C# FunctionIdentifier.cs:3223-3236；exec
            // OP_RETURNFORM/h_returnform w27_l1_flow.rs:62-86）。
            "RETURNFORM" => {
                let expr = if st
                    .arg
                    .as_ref()
                    .is_none_or(|arg| matches!(arg.body, ArgBody::Void))
                {
                    NO_EXPR
                } else {
                    self.lower_w19_one(st, pc)?
                };
                out.push(PendingStmt {
                    op: rusera_vm_exec::OP_RETURNFORM,
                    site: PendingSite::Return { expr },
                });
            }
            "REF" | "REFBYNAME" => {
                // tag11 SP_REF / SP_REFBYNAME（ArgBuilders.kt:104-105 ref(byName)）；
                // exec kind27 ref_fault 忠实复现上游 NotImplCodeEE（w27_l3_slots.rs:114-120；
                // Kotlin StatementExecutor.kt:1407-1408；C# FunctionIdentifier.cs:1972-1994）。
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::Ref as u8,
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
