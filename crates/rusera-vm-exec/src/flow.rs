//! 控制台输出与打印模板展开（PRINT / PRINTV / PRINTFORM / CALLFORM 名称模板）。
#![forbid(unsafe_code)]

use rusera_vm_types::{ErbError, ErbStr, ExecErrorKind, Value};
use rusera_vm_text::{format_dotnet, DotNetFormatError};

use crate::real_format::format_real_units;
use crate::source::*;
use crate::vm::{ConsoleChunk, KernelExec, PrintKind};

/// 把 PRINT / PRINTV / PRINTFORM（`{}` 与 CALLFORM 模板）里的一项值渲染为 UTF-16：
/// 整数按 `.NET` 空格式 `Int64.ToString()`（`rusera-vm-text::format_dotnet`），
/// 浮点按 C# `double.ToString()`（`real_format::format_real_units`），字符串原样追加。
fn render_value_into(v: &Value, out: &mut Vec<u16>) -> Result<(), DotNetFormatError> {
    match v {
        Value::Int(i) => out.extend(format_dotnet(*i, &[], &[])?),
        Value::Real(r) => format_real_units(r.0, out)?,
        Value::Str(s) => out.extend_from_slice(s.units()),
    }
    Ok(())
}

impl<S: FlatStmtSource> KernelExec<S> {
    /// 求值字符串表达式为 `ErbStr`（Kotlin `evalStr` 口径：整数按 .NET 空格式十进制渲染，
    /// 字符串原样，浮点按 `format_real_units`）。
    pub(crate) fn eval_text(&mut self, e: ExprIdx) -> Result<ErbStr, ErbError> {
        let v = self.eval_value(e)?;
        let mut out: Vec<u16> = Vec::new();
        render_value_into(&v, &mut out).map_err(|_| {
            self.exec_error(
                ExecErrorKind::Internal,
                "text eval number format rejected empty format",
            )
        })?;
        Ok(ErbStr::from_units(&out))
    }

    /// 展开模板 form 为 UTF-16 单元（`emit_form` 与 `expand_form` 共用唯一实现）。
    /// 不整段复制模板串或 expression pool：字面片段按需借用镜像切片，占位只复制 ExprIdx。
    fn expand_form_units(&mut self, form: FormIdx) -> Result<Vec<u16>, ErbError> {
        if form >= self.image().form_count() {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "form index out of range"));
        }
        let f = self.image().form(form);
        if f.template_str as usize >= self.image().string_count() as usize {
            return Err(self.exec_error(ExecErrorKind::InvalidOperand, "form template out of range"));
        }
        let mut units: Vec<u16> = Vec::new();
        let mut pool_idx = 0usize;
        for k in 0..f.piece_len {
            let Some(piece_idx) = f.piece_start.checked_add(k) else {
                return Err(self.exec_error(ExecErrorKind::InvalidOperand, "form piece out of range"));
            };
            let p = self.image().form_piece(piece_idx);
            match p {
                crate::source::FormPiece::Placeholder => {
                    let Some(e) = self.image().expr_pool(form).get(pool_idx).copied() else {
                        return Err(self.exec_error(ExecErrorKind::Internal, "form pool short"));
                    };
                    pool_idx += 1;
                    let v = self.eval_value(e)?;
                    render_value_into(&v, &mut units).map_err(|_| {
                        self.exec_error(ExecErrorKind::Internal, "dotnet number format rejected empty format")
                    })?;
                }
                crate::source::FormPiece::Text { unit_start, unit_len } => {
                    if unit_len == 0 {
                        return Err(self.exec_error(
                            ExecErrorKind::InvalidOperand,
                            "form piece text has zero length",
                        ));
                    }
                    let s = unit_start as usize;
                    let Some(e) = s.checked_add(unit_len as usize) else {
                        return Err(self.exec_error(ExecErrorKind::InvalidOperand, "form piece out of range"));
                    };
                    let tmpl = self.image().string(f.template_str);
                    if e > tmpl.len() {
                        return Err(self.exec_error(ExecErrorKind::InvalidOperand, "form piece out of range"));
                    }
                    units.extend_from_slice(&tmpl[s..e]);
                }
            }
        }
        Ok(units)
    }

    /// PRINT*D（C# `PRINT_Instruction.DoInstruction` `UseSetColorStyle=false`）：在本次
    /// 求值/输出期间临时移除持久前景色，使其按默认前景冻结；字体/背景/文本底保持，
    /// 无论成功或错误都恢复原前景。仅此作用域生效，不调用 RESETCOLOR 改持久样式。
    pub(crate) fn with_default_fore<T>(
        &mut self,
        run: impl FnOnce(&mut Self) -> Result<T, ErbError>,
    ) -> Result<T, ErbError> {
        let saved = self.console_fore.take();
        let result = run(self);
        self.console_fore = saved;
        result
    }

    /// 展开模板 form（字面片段 + `{...}` 占位求值）为文本并输出。
    pub(crate) fn emit_form(&mut self, form: FormIdx, newline: bool) -> Result<(), ErbError> {
        let units = self.expand_form_units(form)?;
        self.emit_units(units, newline)
    }

    /// 展开模板 form 为 ErbStr（CALLFORM 名称）。
    pub(crate) fn expand_form(&mut self, form: FormIdx) -> Result<ErbStr, ErbError> {
        let units = self.expand_form_units(form)?;
        Ok(ErbStr::from_units(&units))
    }

    pub(crate) fn emit_value_text(&mut self, v: &Value, newline: bool) -> Result<(), ErbError> {
        let mut units: Vec<u16> = Vec::new();
        render_value_into(v, &mut units).map_err(|_| {
            self.exec_error(ExecErrorKind::Internal, "dotnet number format rejected empty format")
        })?;
        self.emit_units(units, newline)
    }

    pub(crate) fn emit_units(&mut self, units: Vec<u16>, newline: bool) -> Result<(), ErbError> {
        let s = ErbStr::from_units(&units);
        self.emit_text(s, newline)
    }

    /// 文本片段一条（空文本也成片段），`newline` 另起一条 Newline 片段。
    pub(crate) fn emit_text(&mut self, s: ErbStr, newline: bool) -> Result<(), ErbError> {
        // W19-L1 skipPrint 门控（Kotlin `StatementExecutor.kt:1043-1060` 各 PRINT 分支
        // `if (!ctx.skipPrint)`；C# `Process.cs:1035-1044` 执行循环对 IsPrint 语句整体跳过）：
        // SKIPDISP 期间所有文本/换行显示副作用在此漏斗丢弃，不发 ConsoleChunk、不耗字符串预算。
        // 错误行走 `vm.rs::push_error_line` 独立通道，不受门控（CodeEE 仍需上屏）。
        if self.skip_print {
            return Ok(());
        }
        self.charge_string(&s)?;
        self.push_chunk(PrintKind::Text, s)?;
        if newline {
            self.push_chunk(PrintKind::Newline, ErbStr::empty())?;
        }
        Ok(())
    }

    /// 裸换行块（前面没有 Text 块）：对应 HTML_PRINT opt=0 切出的空显示行 / 纯换行事件。
    /// 不发空 Text 块——display 折叠对「Text 后 Newline」会补一个空格（PRINTL 空串口径），
    /// 而 HTML `<br>` 空行在 golden 里是纯 newline（W22-L1 根因③）。
    pub(crate) fn emit_bare_newline(&mut self) -> Result<(), ErbError> {
        self.push_chunk(PrintKind::Newline, ErbStr::empty())
    }

    /// 若当前显示行尚未闭合（console 尾块是 Text），补一个 Newline 块。
    /// 对应 Kotlin `LineBufferConsoleSink.flushPending(force=false)`：pending 非空才 flush
    /// （`LineBufferConsoleSink.kt:2863-2866`），空 pending 不产生多余换行。
    pub(crate) fn flush_pending_console_line(&mut self) -> Result<(), ErbError> {
        let dirty = self
            .console
            .last()
            .is_some_and(|c| c.kind == PrintKind::Text);
        if dirty {
            self.push_chunk(PrintKind::Newline, ErbStr::empty())?;
        }
        Ok(())
    }

    /// 当前 pending 显示行已占的半角格数（Kotlin `LineBufferConsoleSink.pendingLineCells`）。
    /// `HTML_PRINTC/PRINTLC` 按 `当前格数 + PrintCLength > clientWidth` 预 flush。
    pub(crate) fn pending_console_line_cells(&self) -> usize {
        let mut cells = 0usize;
        for chunk in self.console.iter_rev() {
            if chunk.kind == PrintKind::Newline {
                break;
            }
            if chunk.kind == PrintKind::Text {
                cells = cells.saturating_add(crate::dispatch::visible_html_cells(chunk.text.units()));
            }
        }
        cells
    }

    /// 按钮片段：显示文本进块流（与 Kotlin `bufferButton` 的文本段一致），同时把
    /// 按钮整数值转交宿主控制台，供 `HTML_POPPRINTINGSTR` 重建 `<button value='...'>`。
    pub(crate) fn emit_button_units(
        &mut self,
        units: Vec<u16>,
        button_int: Option<i64>,
        button_str: &str,
    ) -> Result<(), ErbError> {
        if self.skip_print {
            return Ok(());
        }
        let s = ErbStr::from_units(&units);
        self.charge_string(&s)?;
        self.push_chunk_ex(PrintKind::Text, s, button_int, button_str)
    }

    /// `HTML_POPPRINTINGSTR`：弹出的待决打印缓冲不进 displayLineList
    /// （EmueraConsole.cs:3578-3588 → PrintStringBuffer.Flush 后 clearBuffer），
    /// 因此内核块流里最后一个 Newline 之后的未提交换行块必须一并回收。
    pub(crate) fn discard_pending_console_chunks(&mut self) {
        let removed = self.console.discard_pending_chunks(self.next_seq);
        // 弹出的 pending 文本块同样只归还其中记过 Console 预算的块。
        self.release_console_removal(removed);
    }

    fn push_chunk(&mut self, kind: PrintKind, text: ErbStr) -> Result<(), ErbError> {
        self.push_chunk_ex(kind, text, None, "")
    }

    fn push_chunk_ex(
        &mut self,
        kind: PrintKind,
        text: ErbStr,
        button_int: Option<i64>,
        button_str: &str,
    ) -> Result<(), ErbError> {
        // 防御性第二道闸：任何绕过 emit_text 的直接块写入同样被 skipPrint 拦截。
        if self.skip_print {
            return Ok(());
        }
        self.charge_console(core::mem::size_of::<ConsoleChunk>() as u64)?;
        let seq = self.next_seq;
        self.next_seq += 1;
        // W15-A：块产出时冻结当前控制台样式（fore/back/text_bg/font_style/font_face）。
        let chunk = self.snapshot_chunk(seq, kind, text);
        // W25-L4 C2：把每个打印片段转发给注入的 HostConsole（经 ConsolePort），
        // 让 LineBufferConsole 状态机走真实 PRINT/PRINTLINE 执行路径；无 host 时静默跳过。
        // skipPrint 已在函数入口拦截，故此处不会在 SKIPDISP 期间误写 sink。
        if let Some(host) = self.host.as_mut() {
            use rusera_vm_ports::host_state::{ConsolePort, ConsolePrintKind};
            let port_kind = ConsolePrintKind::for_chunk(
                chunk.kind,
                button_int.is_some() || !button_str.is_empty(),
            );
            host.console_mut().console_emit_chunk(
                port_kind,
                &chunk.text.to_string(),
                chunk.fore.map(|(r, g, b)| [r, g, b]),
                chunk.back.map(|(r, g, b)| [r, g, b]),
                chunk.font_style,
                &chunk.font_face.to_string(),
                button_int,
                button_str,
            );
        }
        self.retain_console_chunk(chunk, true);
        Ok(())
    }
}

#[cfg(test)]
mod pod_linecount_tests {
    use super::*;
    use crate::source::{FuncMeta, ProgramBuilder, Site, OP_RETURN};

    fn kernel() -> KernelExec {
        let mut b = ProgramBuilder::new();
        let zero = b.int_const(0);
        b.add_stmt(OP_RETURN, Site::Return { expr: zero });
        b.add_func(FuncMeta {
            name: "MAIN".into(),
            entry: 0,
            end: 1,
            local_int: 0,
            local_str: 0,
            arg_int: 0,
            arg_str: 0,
            int_required: 0,
            str_required: 0,
            int_defaults: vec![],
            str_defaults: vec![],
        });
        let k = KernelExec::new(b.finish().unwrap(), crate::ExecConfig::default());
        let id = k.sys.resolve_pseudo("LINECOUNT").unwrap();
        // 通过公开伪变量求值路径验证，避免测试只测副本计数。
        let _ = id;
        k
    }

    fn linecount(k: &mut KernelExec) -> i64 {
        let p = k.sys.resolve_pseudo("LINECOUNT").unwrap();
        k.sys_pseudo_int(&p, &[]).unwrap()
    }

    #[test]
    fn linecount_counts_trailing_logical_line_and_tracks_clearline_and_skipdisp() {
        let mut k = kernel();
        assert_eq!(linecount(&mut k), 0);
        k.emit_text(ErbStr::from_str("pending"), false).unwrap();
        assert_eq!(linecount(&mut k), 1, "unterminated pending text is one logical line");
        k.flush_pending_console_line().unwrap();
        assert_eq!(linecount(&mut k), 1, "flushing pending text must not double count");
        k.emit_text(ErbStr::from_str("second"), true).unwrap();
        assert_eq!(linecount(&mut k), 2);
        k.clear_console_lines(1);
        assert_eq!(linecount(&mut k), 1, "CLEARLINE removes one logical line");
        k.skip_print = true;
        k.emit_text(ErbStr::from_str("suppressed"), true).unwrap();
        assert_eq!(linecount(&mut k), 1, "SKIPDISP output does not affect LINECOUNT");
        k.skip_print = false;
        k.emit_text(ErbStr::from_str("third"), true).unwrap();
        assert_eq!(linecount(&mut k), 2);
    }

    #[test]
    fn discard_pending_console_chunks_releases_console_budget() {
        use rusera_vm_ports::BudgetClass;

        let mut k = kernel();
        let console = BudgetClass::Console.index();
        let chunk = core::mem::size_of::<crate::vm::ConsoleChunk>() as u64;
        let baseline = k.stats().class_committed[console];
        k.emit_text(ErbStr::from_str("kept"), true).unwrap();
        k.emit_text(ErbStr::from_str("pending"), false).unwrap();
        assert_eq!(k.console_delta(0).chunks.len(), 3);
        assert_eq!(k.stats().class_committed[console], baseline + 3 * chunk);

        k.discard_pending_console_chunks();
        assert_eq!(k.console_delta(0).chunks.len(), 2, "only pending Text chunk is popped");
        assert_eq!(
            k.stats().class_committed[console],
            baseline + 2 * chunk,
            "discarded pending Text chunk returns its Console budget"
        );

        k.discard_pending_console_chunks();
        assert_eq!(
            k.stats().class_committed[console],
            baseline + 2 * chunk,
            "trailing Newline stops discard; second call is a no-op"
        );
    }

    #[test]
    fn debug_print_freezes_default_fore_then_restores_persistent_style() {
        use crate::source::OP_PRINT;

        let mut b = ProgramBuilder::new();
        let dbg = b.literal_form("debug");
        b.add_stmt(
            OP_PRINT,
            Site::PrintDefaultFore {
                form: dbg,
                newline: false,
                wait: false,
            },
        );
        let normal = b.literal_form("normal");
        b.add_stmt(
            OP_PRINT,
            Site::Print {
                form: normal,
                newline: true,
                wait: false,
            },
        );
        let zero = b.int_const(0);
        b.add_stmt(OP_RETURN, Site::Return { expr: zero });
        b.add_func(FuncMeta {
            name: "MAIN".into(),
            entry: 0,
            end: 3,
            local_int: 0,
            local_str: 0,
            arg_int: 0,
            arg_str: 0,
            int_required: 0,
            str_required: 0,
            int_defaults: vec![],
            str_defaults: vec![],
        });
        let mut k = KernelExec::new(b.finish().unwrap(), crate::ExecConfig::default());
        k.set_console_color(false, (12, 34, 56));
        k.set_console_color(true, (7, 8, 9));
        let _ = k.call_function("MAIN", 1_000, 0).unwrap();
        let delta = k.console_delta(0);
        let text: Vec<_> = delta.chunks.iter().filter(|c| c.kind == PrintKind::Text).collect();
        assert_eq!(text.len(), 2);
        assert_eq!(text[0].text.to_string(), "debug");
        assert_eq!(text[0].fore, None, "PRINTD foreground must freeze as default, not user RGB");
        assert_eq!(text[0].back, Some((7, 8, 9)), "background is preserved while D style is active");
        assert_eq!(text[1].text.to_string(), "normal");
        assert_eq!(text[1].fore, Some((12, 34, 56)), "following normal PRINT keeps user foreground");
        assert_eq!(k.console_fore_color(), Some((12, 34, 56)), "D must not persist RESETCOLOR");
        assert_eq!(k.console_back_color(), Some((7, 8, 9)));
    }
}
