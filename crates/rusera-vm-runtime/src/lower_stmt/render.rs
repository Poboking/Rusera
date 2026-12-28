//! `文本、颜色、字体、按钮与图形输出族`。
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
use crate::VarRef;
use crate::NO_EXPR;
use crate::OP_CLEARLINE;
use crate::OP_CUSTOM_DRAWLINE;
use crate::OP_END_NOSKIP;
use crate::OP_FONT_STYLE;
use crate::OP_HTML_PRINT;
use crate::OP_NOP;
use crate::OP_NOSKIP;
use crate::OP_PRINT;
use crate::OP_PRINT_BUTTON;
use crate::OP_PRINT_PLAIN;
use crate::OP_RESET_COLOR;
use crate::OP_REUSE_LAST_LINE;
use crate::OP_SET_COLOR;
use crate::OP_SET_COLOR_BY_NAME;
use crate::OP_SET_FONT;
use crate::OP_SET_TEXT_BG;
use crate::OP_SKIP_DISP;
use crate::OP_STRLEN_FORM;
use crate::OP_W19_LONG;
use rusera_vm_ir::program::Stmt;

impl<'a, 'b, B: LowerSink> Lower<'a, 'b, B> {
    #[inline]
    pub(super) fn handles_render(name: &str) -> bool {
        matches!(
            name,
            "CLEARLINE"
                | "SETCOLOR"
                | "SETBGCOLOR"
                | "RESETCOLOR"
                | "RESETBGCOLOR"
                | "TOOLTIP_SETCOLOR"
                | "TOOLTIP_SETDELAY"
                | "TOOLTIP_SETDURATION"
                | "TOOLTIP_SETFONT"
                | "TOOLTIP_SETFONTSIZE"
                | "TOOLTIP_CUSTOM"
                | "TOOLTIP_FORMAT"
                | "TOOLTIP_IMG"
                | "PRINTBUTTON"
                | "PRINTBUTTONC"
                | "PRINTBUTTONLC"
                | "DRAWLINE"
                | "CUSTOMDRAWLINE"
                | "DRAWLINEFORM"
                | "HTML_PRINT"
                | "FONTBOLD"
                | "FONTITALIC"
                | "FONTREGULAR"
                | "FONTSTYLE"
                | "SETFONT"
                | "STRLENFORM"
                | "STRLENFORMU"
                | "STRLEN"
                | "STRLENU"
                | "TEXT_BGC_ON"
                | "TEXT_BGC_OFF"
                | "DEBUGPRINT"
                | "DEBUGPRINTL"
                | "DEBUGPRINTFORM"
                | "DEBUGPRINTFORML"
                | "DEBUGCLEAR"
                | "SKIPDISP"
                | "NOSKIP"
                | "ENDNOSKIP"
                | "PRINTPLAIN"
                | "PRINTPLAINFORM"
                | "REUSELASTLINE"
                | "SETCOLORBYNAME"
                | "SETIMAGELAYERL"
                | "CLEARTEXTBOX"
                | "HTML_PRINTC"
                | "HTML_PRINTLC"
                | "PRINT_RECT"
                | "PRINT_SPACE"
                | "BAR"
                | "BARL"
                | "SETBGCOLORBYNAME"
                | "HTML_PRINT_ISLAND"
                | "HTML_PRINT_ISLAND_CLEAR"
                | "PRINT_ABL"
                | "PRINT_TALENT"
                | "PRINT_MARK"
                | "PRINT_EXP"
                | "PRINT_PALAM"
                | "PRINT_ITEM"
                | "PRINT_SHOPITEM"
                | "SETBGIMAGE"
                | "REMOVEBGIMAGE"
                | "CLEARBGIMAGE"
                | "PRINT_IMG"
                | "SKIPLOG"
        )
    }

    /// `文本、颜色、字体、按钮与图形输出族` 的唯一入口；调用方已用 `handles_render` 判定归属。
    #[inline]
    pub(super) fn lower_render(
        &mut self,
        name: &str,
        st: &Stmt,
        pc: u32,
        sstr: StrLookup<'_>,
        mut out: Vec<PendingStmt>,
    ) -> Result<Vec<PendingStmt>, AdapterError> {
        match name {
            // A3：CLEARLINE（Kotlin StatementExecutor.kt:463-465；C# EmueraConsole.cs:2999-3051）。
            "CLEARLINE" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "CLEARLINE statement without argument record");
                };
                let n = self.single_node(&arg.body, pc)?;
                if n == u32::MAX {
                    return unsupported(pc, "CLEARLINE argument is NONE_REF".to_string());
                }
                let lines = self.lower_expr(Arena::Stmt, n, pc)?;
                out.push(PendingStmt {
                    op: OP_CLEARLINE,
                    site: PendingSite::ClearLine { lines },
                });
            }
            // A3：SETCOLOR/SETBGCOLOR（Kotlin StatementExecutor.kt:477-484,1627-1645）。
            "SETCOLOR" | "SETBGCOLOR" => {
                let back = name == "SETBGCOLOR";
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, format!("{name} statement without argument record"));
                };
                let ArgBody::U32x4(idx) = &arg.body else {
                    return unsupported(
                        pc,
                        format!("{name} argument shape not supported: {:?}", arg.tag),
                    );
                };
                let (r, g, b, rgb) = (idx[0], idx[1], idx[2], idx[3]);
                let site = if rgb != u32::MAX {
                    if r != u32::MAX || g != u32::MAX || b != u32::MAX {
                        return invalid(
                            pc,
                            format!("{name} has both rgb and r/g/b component arguments"),
                        );
                    }
                    let re = self.lower_expr(Arena::Stmt, rgb, pc)?;
                    PendingSite::SetColor {
                        back,
                        single: true,
                        r: re,
                        g: NO_EXPR,
                        b: NO_EXPR,
                    }
                } else if r != u32::MAX && g != u32::MAX && b != u32::MAX {
                    let re = self.lower_expr(Arena::Stmt, r, pc)?;
                    let ge = self.lower_expr(Arena::Stmt, g, pc)?;
                    let be = self.lower_expr(Arena::Stmt, b, pc)?;
                    PendingSite::SetColor {
                        back,
                        single: false,
                        r: re,
                        g: ge,
                        b: be,
                    }
                } else {
                    return unsupported(pc, format!("{name} is missing its color argument"));
                };
                out.push(PendingStmt {
                    op: OP_SET_COLOR,
                    site,
                });
            }
            // A3：RESETCOLOR/RESETBGCOLOR（Kotlin StatementExecutor.kt:493-497）。
            "RESETCOLOR" | "RESETBGCOLOR" => {
                let back = name == "RESETBGCOLOR";
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, format!("{name} statement without argument record"));
                };
                if !matches!(arg.body, ArgBody::Void) {
                    return unsupported(
                        pc,
                        format!("{name} argument shape not supported: {:?}", arg.tag),
                    );
                }
                out.push(PendingStmt {
                    op: OP_RESET_COLOR,
                    site: PendingSite::ResetColor { back },
                });
            }
            // TOOLTIP_*（Kotlin StatementExecutor.kt:4148-4152：低频 Windows 工具提示参数，
            // M4 接管；当前内核侧纯 no-op，不产生控制台输出）。
            "TOOLTIP_SETCOLOR"
            | "TOOLTIP_SETDELAY"
            | "TOOLTIP_SETDURATION"
            | "TOOLTIP_SETFONT"
            | "TOOLTIP_SETFONTSIZE"
            | "TOOLTIP_CUSTOM"
            | "TOOLTIP_FORMAT"
            | "TOOLTIP_IMG" => {
                out.push(PendingStmt {
                    op: OP_NOP,
                    site: PendingSite::None,
                });
            }
            // PRINTBUTTON / PRINTBUTTONC / PRINTBUTTONLC（Kotlin StatementExecutor.kt:1997-2025；
            // ArgTag::SP_BUTTON(17) = [text 项, word 项]）。
            "PRINTBUTTON" | "PRINTBUTTONC" | "PRINTBUTTONLC" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, format!("{name} statement without argument record"));
                };
                if arg.tag != 17 {
                    return invalid(pc, format!("{name} argument tag {} (expected 17)", arg.tag));
                }
                let ArgBody::U32x2([text, word]) = &arg.body else {
                    return invalid(pc, format!("{name} argument shape is not U32x2"));
                };
                let text_x = if *text == u32::MAX {
                    NO_EXPR
                } else {
                    self.lower_expr(Arena::Stmt, *text, pc)?
                };
                let word_x = if *word == u32::MAX {
                    NO_EXPR
                } else {
                    self.lower_expr(Arena::Stmt, *word, pc)?
                };
                let align = match name {
                    "PRINTBUTTONC" => 1,
                    "PRINTBUTTONLC" => 2,
                    _ => 0,
                };
                out.push(PendingStmt {
                    op: OP_PRINT_BUTTON,
                    site: PendingSite::PrintButton {
                        text: text_x,
                        word: word_x,
                        align,
                    },
                });
            }
            // DRAWLINE（Kotlin StatementExecutor.kt:408-413）：打印装配期 stBar（DRAWLINE文字，
            // 缺省 "-"，由配置 DRAWLINESTR 决定，按可绘宽填满）并换行。运行期读
            // 系统伪变量，不在降级期把缺省值烤死。
            "DRAWLINE" => {
                let rec = self.emit.b.add_sys_ref("DRAWLINESTR", &[]);
                let expr = self.emit.b.var_expr(VarRef::SysStr(rec));
                out.push(PendingStmt {
                    op: OP_CUSTOM_DRAWLINE,
                    site: PendingSite::CustomDrawLine { expr },
                });
            }
            // CUSTOMDRAWLINE / DRAWLINEFORM（Kotlin StatementExecutor.kt:414-420）。
            "CUSTOMDRAWLINE" | "DRAWLINEFORM" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, format!("{name} statement without argument record"));
                };
                let ev = self.single_node(&arg.body, pc)?;
                let expr = if ev == u32::MAX {
                    NO_EXPR
                } else {
                    self.lower_expr(Arena::Stmt, ev, pc)?
                };
                out.push(PendingStmt {
                    op: OP_CUSTOM_DRAWLINE,
                    site: PendingSite::CustomDrawLine { expr },
                });
            }
            // HTML_PRINT（Kotlin StatementExecutor.kt:569-577；ArgTag::SP_HTML_PRINT(27) = [term, opt]）。
            "HTML_PRINT" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "HTML_PRINT statement without argument record");
                };
                if arg.tag != 27 {
                    return invalid(
                        pc,
                        format!("HTML_PRINT argument tag {} (expected 27)", arg.tag),
                    );
                }
                let ArgBody::U32x2([term, opt_term]) = &arg.body else {
                    return invalid(pc, "HTML_PRINT argument shape is not U32x2");
                };
                if *term == u32::MAX {
                    return invalid(pc, "HTML_PRINT string term is NONE_REF");
                }
                let expr = self.lower_expr(Arena::Stmt, *term, pc)?;
                let option = if *opt_term == u32::MAX {
                    0u8
                } else {
                    match self.code.sarena.get(*opt_term as usize) {
                                Some(ExprNode::IntLiteral { value, .. }) => {
                                    if *value != 0 { 1 } else { 0 }
                                }
                                _ => {
                                    return unsupported(
                                        pc,
                                        "HTML_PRINT dynamic option expression is not represented by Site::HtmlPrint",
                                    )
                                }
                            }
                };
                out.push(PendingStmt {
                    op: OP_HTML_PRINT,
                    site: PendingSite::HtmlPrint { expr, option },
                });
            }
            // FONTBOLD/FONTITALIC/FONTREGULAR/FONTSTYLE（`Process.cs:1508-1530`；
            // Kotlin `StatementExecutor.kt:499-514`）。
            "FONTBOLD" | "FONTITALIC" | "FONTREGULAR" => {
                let mode = match name {
                    "FONTBOLD" => 1,
                    "FONTITALIC" => 2,
                    _ => 3,
                };
                out.push(PendingStmt {
                    op: OP_FONT_STYLE,
                    site: PendingSite::FontStyle {
                        mode,
                        expr: NO_EXPR,
                    },
                });
            }
            "FONTSTYLE" => {
                let expr = match st.arg.as_ref() {
                    None => NO_EXPR,
                    Some(arg) => {
                        if matches!(arg.body, ArgBody::Void) {
                            NO_EXPR
                        } else if arg.is_const {
                            let Some((_, ki)) = arg.konst else {
                                return invalid(pc, "FONTSTYLE const argument lacks konst payload");
                            };
                            self.emit.b.int_const(ki)
                        } else {
                            let n = self.single_node(&arg.body, pc)?;
                            if n == u32::MAX {
                                NO_EXPR
                            } else {
                                self.lower_expr(Arena::Stmt, n, pc)?
                            }
                        }
                    }
                };
                out.push(PendingStmt {
                    op: OP_FONT_STYLE,
                    site: PendingSite::FontStyle { mode: 0, expr },
                });
            }
            // W15-A SETFONT（C# `Process.cs:1531-1534`；Kotlin `StatementExecutor.kt:515-518`）。
            // erbc 中 SETFONT 是 tag=1 INSTRUCTION（`StmtBody::NoFields`），字体名参数在
            // `st.arg`；形状与 FONTSTYLE/ALIGNMENT 同构（const 串 preamble 或单表达式节点）。
            // 空串/NO_EXPR 由 exec 落为「恢复默认字体」（`EmueraConsole.cs:2826-2836`）。
            "SETFONT" => {
                let expr = match st.arg.as_ref() {
                    None => {
                        return invalid(pc, "SETFONT statement without argument record");
                    }
                    Some(arg) => {
                        if arg.is_const {
                            let Some((ks, _)) = arg.konst else {
                                return invalid(pc, "SETFONT const argument lacks konst payload");
                            };
                            let s = sstr.get(ks as usize).ok_or_else(|| AdapterError::Invalid {
                                pc,
                                what: format!("konst string index {ks} out of range"),
                            })?;
                            self.emit.b.str_const(s)
                        } else if matches!(arg.body, ArgBody::Void) {
                            NO_EXPR
                        } else {
                            let n = self.single_node(&arg.body, pc)?;
                            if n == u32::MAX {
                                NO_EXPR
                            } else {
                                self.lower_expr(Arena::Stmt, n, pc)?
                            }
                        }
                    }
                };
                out.push(PendingStmt {
                    op: OP_SET_FONT,
                    site: PendingSite::SetFont { expr },
                });
            }
            // W15-K STRLENFORM/STRLENFORMU（C# FunctionIdentifier.cs:699-729；
            // Kotlin StatementExecutor.kt:859-868 写 RESULT[0]）。FORM_STR_NULLABLE
            // 与 SETFONT 同构：const 串 preamble / 单表达式节点（FormString 走 EXPR_FORM）。
            // W27-L3：裸 STRLEN/STRLENU（STR_NULLABLE 串表达式）同走 OP_STRLEN_FORM，
            // exec h_strlen_form 经 eval_text 同时接受 Form 与普通串值（C# STRLEN 写 RESULT）。
            "STRLENFORM" | "STRLENFORMU" | "STRLEN" | "STRLENU" => {
                let unicode = name == "STRLENFORMU" || name == "STRLENU";
                let expr = match st.arg.as_ref() {
                    None => {
                        return invalid(pc, "STRLENFORM statement without argument record");
                    }
                    Some(arg) => {
                        if arg.is_const {
                            let Some((ks, _)) = arg.konst else {
                                return invalid(
                                    pc,
                                    "STRLENFORM const argument lacks konst payload",
                                );
                            };
                            let s = sstr.get(ks as usize).ok_or_else(|| AdapterError::Invalid {
                                pc,
                                what: format!("konst string index {ks} out of range"),
                            })?;
                            self.emit.b.str_const(s)
                        } else if matches!(arg.body, ArgBody::Void) {
                            NO_EXPR
                        } else {
                            let n = self.single_node(&arg.body, pc)?;
                            if n == u32::MAX {
                                NO_EXPR
                            } else {
                                self.lower_expr(Arena::Stmt, n, pc)?
                            }
                        }
                    }
                };
                out.push(PendingStmt {
                    op: OP_STRLEN_FORM,
                    site: PendingSite::StrlenForm { expr, unicode },
                });
            }
            // 4.981 上游：TEXT_BGC_ON / TEXT_BGC_OFF（Kotlin StatementExecutor.kt:611-626，
            // `GraphicsSink.kt:215-232`）。ON 两参（`rgb`, 不透明度百分比 INT 表达式，
            // SP_SWAP_CHARA ⇒ `ArgBody::U32x2`）；OFF 为 VOID，关闭哨兵 `(-1, 0)`。
            // 两语句无 1.824 对应物（fork 独有），语义以 Kotlin 分支为准。
            "TEXT_BGC_ON" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, format!("{name} statement without argument record"));
                };
                let ArgBody::U32x2(idx) = &arg.body else {
                    return unsupported(
                        pc,
                        format!("{name} argument shape not supported: {:?}", arg.tag),
                    );
                };
                if idx[0] == u32::MAX || idx[1] == u32::MAX {
                    return invalid(pc, format!("{name} is missing rgb/opacity expression"));
                }
                let rgb = self.lower_expr(Arena::Stmt, idx[0], pc)?;
                let opacity = self.lower_expr(Arena::Stmt, idx[1], pc)?;
                out.push(PendingStmt {
                    op: OP_SET_TEXT_BG,
                    site: PendingSite::SetTextBg { rgb, opacity },
                });
            }
            "TEXT_BGC_OFF" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, format!("{name} statement without argument record"));
                };
                if !matches!(arg.body, ArgBody::Void) {
                    return unsupported(
                        pc,
                        format!("{name} argument shape not supported: {:?}", arg.tag),
                    );
                }
                let rgb = self.emit.b.int_const(-1);
                let opacity = self.emit.b.int_const(0);
                out.push(PendingStmt {
                    op: OP_SET_TEXT_BG,
                    site: PendingSite::SetTextBg { rgb, opacity },
                });
            }
            // 4.981 调试输出（C# FunctionIdentifier.cs:540-582；Kotlin
            // StatementExecutor.kt:1200-1209，参数类型 FunctionCode.kt:212-216）：
            // DEBUGPRINT/DEBUGPRINTL 为 STR_NULLABLE；DEBUGPRINTFORM/DEBUGPRINTFORML 为
            // FORM_STR_NULLABLE。实参照常求值（含占位表达式/函数调用副作用），结果丢弃：
            // 生产 Kotlin 的 ctx.debug 是 NoopDebugSink（ExecContext.kt:225），C# 只在
            // DebugMode（本移植恒 false：ErbPreprocessor.kt:61）记录（EmueraConsole.cs:2122-2126）。
            "DEBUGPRINT" | "DEBUGPRINTL" | "DEBUGPRINTFORM" | "DEBUGPRINTFORML" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, format!("{name} statement without argument record"));
                };
                let newline = matches!(name, "DEBUGPRINTL" | "DEBUGPRINTFORML");
                let pending = if arg.is_const {
                    let Some((ks, _)) = arg.konst else {
                        return invalid(pc, format!("{name} const argument lacks konst payload"));
                    };
                    let s = sstr.get(ks as usize).ok_or_else(|| AdapterError::Invalid {
                        pc,
                        what: format!("konst string index {ks} out of range"),
                    })?;
                    PendingStmt {
                        op: OP_PRINT,
                        site: PendingSite::DebugPrint {
                            form: self.emit.b.literal_form(s),
                            newline,
                        },
                    }
                } else if matches!(name, "DEBUGPRINTFORM" | "DEBUGPRINTFORML") {
                    let n = self.single_node(&arg.body, pc)?;
                    self.lower_stmt_form(Arena::Stmt, n, pc)?
                        .into_debug_print(newline)
                } else {
                    let n = self.single_node(&arg.body, pc)?;
                    let e = self.lower_expr(Arena::Stmt, n, pc)?;
                    let form = self.emit.b.template_form("{}", &[e]);
                    PendingStmt {
                        op: OP_PRINT,
                        site: PendingSite::DebugPrint { form, newline },
                    }
                };
                out.push(pending);
            }
            // 4.981 DEBUGCLEAR（C# FunctionIdentifier.cs:571-582 调 exm.Console.DebugClear；
            // Kotlin StatementExecutor.kt:1208 调 ctx.debug.clear；NoopDebugSink 无操作）。
            "DEBUGCLEAR" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "DEBUGCLEAR statement without argument record");
                };
                if !matches!(arg.body, ArgBody::Void) {
                    return unsupported(
                        pc,
                        format!("DEBUGCLEAR argument shape not supported: {:?}", arg.tag),
                    );
                }
                out.push(PendingStmt {
                    op: OP_NOP,
                    site: PendingSite::None,
                });
            }
            // SKIPDISP x（Kotlin StatementExecutor.kt:1043-1048；C# Process.cs:1587-1594）：
            // 开关表达式降为 ExprIdx，exec 侧置 skipPrint 并写 RESULT:0。
            "SKIPDISP" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "SKIPDISP statement without argument record");
                };
                let n = self.single_node(&arg.body, pc)?;
                if n == u32::MAX {
                    return unsupported(pc, "SKIPDISP argument is NONE_REF".to_string());
                }
                let expr = self.lower_expr(Arena::Stmt, n, pc)?;
                out.push(PendingStmt {
                    op: OP_SKIP_DISP,
                    site: PendingSite::SkipDisp { expr },
                });
            }
            // NOSKIP（Kotlin :1049-1053；C# Process.cs:1595-1602）：无载荷。
            "NOSKIP" => {
                out.push(PendingStmt {
                    op: OP_NOSKIP,
                    site: PendingSite::NoSkip,
                });
            }
            // ENDNOSKIP（Kotlin :1054-1057；C# Process.cs:1603-1613）：无载荷。
            "ENDNOSKIP" => {
                out.push(PendingStmt {
                    op: OP_END_NOSKIP,
                    site: PendingSite::EndNoSkip,
                });
            }
            // PRINTPLAIN / PRINTPLAINFORM（Kotlin StatementExecutor.kt:398-407）：
            // 求值字符串后纯文本输出（不换行）；两语句在 erbc 均为 tag1 NoFields + arg。
            "PRINTPLAIN" | "PRINTPLAINFORM" => {
                out.push(self.lower_w19_plain_expr(st, pc, OP_PRINT_PLAIN, |expr| {
                    PendingSite::PrintPlain { expr }
                })?);
            }
            // REUSELASTLINE（Kotlin StatementExecutor.kt:459-462；C# FunctionIdentifier.cs:668-681）。
            "REUSELASTLINE" => {
                out.push(
                    self.lower_w19_plain_expr(st, pc, OP_REUSE_LAST_LINE, |expr| {
                        PendingSite::ReuseLastLine { expr }
                    })?,
                );
            }
            // SETCOLORBYNAME（Kotlin StatementExecutor.kt:485-488；C# Process.cs:1440-1454）。
            "SETCOLORBYNAME" => {
                out.push(
                    self.lower_w19_plain_expr(st, pc, OP_SET_COLOR_BY_NAME, |expr| {
                        PendingSite::SetColorByName { expr }
                    })?,
                );
            }
            "SETIMAGELAYERL" => {
                // tag4 Types([...])：图形图层属宿主显示端口，exec 显式 Unsupported；不深降参数。
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::SetImageLayerL as u8,
                        a: NO_EXPR,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            // CLEARTEXTBOX（C# Process.cs:1798-1800 `Console.ClearText()`）：无参，
            // 经 W19Long kind15 由 exec 调 HostBundle::set_text_box("") 清空文本框。
            "CLEARTEXTBOX" => {
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::ClearTextBox as u8,
                        a: NO_EXPR,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            // HTML_PRINTC / HTML_PRINTLC（Kotlin StatementExecutor.kt:579-610）：
            // 与 HTML_PRINT 同形 tag27 U32x2[term,opt]；本内核把对齐形态编码进
            // `option`（0/1 = HTML_PRINT 的 toPrintBuffer，2 = C 右对齐，3 = LC 左对齐），
            // 执行侧按 `padHtmlColumn` 格数补齐后追加进 pending 行（不切行）。
            "HTML_PRINTC" | "HTML_PRINTLC" => {
                let Some(arg) = st.arg.as_ref() else {
                    return invalid(pc, "HTML_PRINTC/LC statement without argument record");
                };
                if arg.tag != 27 {
                    return invalid(
                        pc,
                        format!("HTML_PRINTC/LC argument tag {} (expected 27)", arg.tag),
                    );
                }
                let ArgBody::U32x2([term, _opt_term]) = &arg.body else {
                    return invalid(pc, "HTML_PRINTC/LC argument shape is not U32x2");
                };
                if *term == u32::MAX {
                    return invalid(pc, "HTML_PRINTC/LC string term is NONE_REF");
                }
                let expr = self.lower_expr(Arena::Stmt, *term, pc)?;
                let option = if name == "HTML_PRINTC" { 2u8 } else { 3u8 };
                out.push(PendingStmt {
                    op: OP_HTML_PRINT,
                    site: PendingSite::HtmlPrint { expr, option },
                });
            }
            // PRINT_RECT / PRINT_SPACE（Kotlin StatementExecutor.kt:648-663、:3392-3406；
            // ArgBuilders.kt:1583-1608 SP_PRINT_SHAPE）：tag32 Shape(Vec<(node,isPx)>)。
            // 载体 = 既有 `PendingSite::PrintImg` 的 packed `(ExprIdx | isPx<<31)` 侧表，
            // 但三名字槽全 NO_EXPR 作专用区分；parts[0] 是 kind tag（px 位 0=RECT、1=SPACE），
            // 其后逐项保序保 isPx。旧 W19Long kind16/17 仍留 exec 兼容手织站点，但生产
            // 降级不再走三槽截断。语义锚：`ctx.graphics.printRect/printSpace(params)` 原样
            // 接收 `(it.num?.getIntValue ?: 0L) to it.isPx`（每项都保留，空表达式取 0）。
            "PRINT_RECT" => {
                let site = self.lower_print_shape(st, pc, true)?;
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site,
                });
            }
            "PRINT_SPACE" => {
                let site = self.lower_print_shape(st, pc, false)?;
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site,
                });
            }
            // ===== W28-L1：W27-L2 显示族 + W27-L5 系统族生产降级臂补齐 =====
            // BAR/BARL（Kotlin StatementExecutor.kt:467-476；ArgBuilders.kt:682-688 SP_BAR；
            // C# ExpressionMediator.cs:130-159 CreateBar）：tag16 U32x3[value,max,length]，
            // exec display_commands.rs:83-84 kind40/41（BARL 末尾换行）。
            "BAR" => {
                let [a, b, c] = self.lower_w19_terms(st, pc, 3)?;
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::Bar as u8,
                        a,
                        b,
                        c,
                    },
                });
            }
            "BARL" => {
                let [a, b, c] = self.lower_w19_terms(st, pc, 3)?;
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::Barl as u8,
                        a,
                        b,
                        c,
                    },
                });
            }
            // SETBGCOLORBYNAME（Kotlin StatementExecutor.kt:489-492；exec kind42
            // display_commands.rs:85）：单字符串表达式，复用 plain-expr 常量/节点降级。
            "SETBGCOLORBYNAME" => {
                let stmt =
                    self.lower_w19_plain_expr(st, pc, OP_W19_LONG, |expr| PendingSite::W19Long {
                        kind: W19Kind::SetBgColorByName as u8,
                        a: expr,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    })?;
                out.push(stmt);
            }
            // HTML_PRINT_ISLAND（Kotlin :634-643；ArgBuilders.kt:1610-1628 SP_HTML_PRINT；
            // tag27 U32x2[str,opt]，exec kind43 只取 str 项）。
            "HTML_PRINT_ISLAND" => {
                let a = self.lower_w19_one(st, pc)?;
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::HtmlIsland as u8,
                        a,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            // HTML_PRINT_ISLAND_CLEAR（Kotlin :634-643；exec kind44 无参）。
            "HTML_PRINT_ISLAND_CLEAR" => {
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::HtmlIslandClear as u8,
                        a: NO_EXPR,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            // PRINT_ABL 族（Kotlin :422-458；INT_EXPRESSION 单目标；PRINT_TALENT/MARK/EXP
            // 是 variant1/2/3 别名，exec kind45 统一走 ABL 字符串化）。
            "PRINT_ABL" | "PRINT_TALENT" | "PRINT_MARK" | "PRINT_EXP" => {
                let a = self.lower_w19_one(st, pc)?;
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::PrintAbl as u8,
                        a,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            "PRINT_PALAM" => {
                let a = self.lower_w19_one(st, pc)?;
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::PrintPalam as u8,
                        a,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            // PRINT_ITEM / PRINT_SHOPITEM（Kotlin :1362-1403；exec kind47/48 无参）。
            "PRINT_ITEM" => {
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::PrintItem as u8,
                        a: NO_EXPR,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            "PRINT_SHOPITEM" => {
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::PrintShopItem as u8,
                        a: NO_EXPR,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            // SETBGIMAGE（Kotlin :664-678；ArgBuilders.kt:446-464 FORM_STR_ANY → tag3 ExprList
            // [name,depth,opacity]；exec kind49）。
            "SETBGIMAGE" => {
                let [a, b, c] = self.lower_w19_terms(st, pc, 3)?;
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::SetBgImage as u8,
                        a,
                        b,
                        c,
                    },
                });
            }
            // REMOVEBGIMAGE（Kotlin :664-678；FORM_STR_ANY 首项 name；exec kind50）。
            "REMOVEBGIMAGE" => {
                let a = self.lower_w19_one(st, pc)?;
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::RemoveBgImage as u8,
                        a,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            // CLEARBGIMAGE（Kotlin :664-678；exec kind51 无参）。
            "CLEARBGIMAGE" => {
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::ClearBgImage as u8,
                        a: NO_EXPR,
                        b: NO_EXPR,
                        c: NO_EXPR,
                    },
                });
            }
            // PRINT_IMG（Kotlin :647 + execPrintImgFlat :2762-2789；ArgBuilders.kt:1546-1581）：
            // 专用 PendingSite::PrintImg 保留三名与全部 (表达式,isPx) parts，不挤入 W19Long 三槽。
            "PRINT_IMG" => {
                let (a, b, c, parts) = match st.arg.as_ref().map(|a| &a.body) {
                    Some(ArgBody::PrintImg {
                        name,
                        nameb,
                        namem,
                        parts,
                    }) => {
                        let mut lo = |n: u32| -> Result<ExprIdx, AdapterError> {
                            if n == u32::MAX {
                                Ok(NO_EXPR)
                            } else {
                                self.lower_expr(Arena::Stmt, n, pc)
                            }
                        };
                        let a = lo(*name)?;
                        let b = lo(*nameb)?;
                        let c = lo(*namem)?;
                        let mut lowered = Vec::with_capacity(parts.as_ref().map_or(0, |p| p.len()));
                        if let Some(ps) = parts {
                            for &(node, is_px) in ps {
                                lowered.push((self.lower_expr(Arena::Stmt, node, pc)?, is_px != 0));
                            }
                        }
                        (a, b, c, lowered)
                    }
                    _ => (NO_EXPR, NO_EXPR, NO_EXPR, Vec::new()),
                };
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::PrintImg {
                        name: a,
                        name_b: b,
                        name_m: c,
                        parts,
                    },
                });
            }
            "SKIPLOG" => {
                let a = self.lower_w19_one(st, pc)?;
                out.push(PendingStmt {
                    op: OP_W19_LONG,
                    site: PendingSite::W19Long {
                        kind: W19Kind::SkipLog as u8,
                        a,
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
