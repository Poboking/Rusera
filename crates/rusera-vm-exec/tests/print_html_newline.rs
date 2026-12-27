//! W22-L1 打印换行模型 + HTML_PRINT option 语义 exec 侧定向单测。
//!
//! 根因（CONTRACT-RUST-KERNEL-W22 §2 L1）：
//! ① PRINT 族曾把 `StmtBody::Print.bits bit0`（isLineEnd 标记）误当立即换行；真实显式换行
//!    只来自 `flag 0x100`(L) / `flag 0x200`(W/N→wait)。exec 层 `Site::Print.newline` 仍表示
//!    “发 Newline 块”，由 runtime 降级按 flag 决定（见 stmt_print.rs）。
//! ② `HTML_PRINT` 曾忽略 `option` 且每行无条件 newline；option!=0 应整段挂 pending 不切行，
//!    option==0 应先 flush 再按 `<br>` 切显示行。
//! ③ `<br><br>` 产生的空显示行是纯 Newline 事件，不能发空 Text（display 会补 `' '`）。
//!
//! 锚：C# ExpressionMediator.cs:58-66、EmueraConsole.cs:3167-3192/3333、PrintStringBuffer.cs:66-68,183；
//! Kotlin StatementExecutor.kt:3117-3132、LineBufferConsoleSink.kt:2846-2887。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, PrintKind, ProgramBuilder, Site, StepOutcome,
    OP_CLEARLINE, OP_HTML_PRINT, OP_PRINT, OP_RETURN, NO_EXPR,
};

fn meta(name: &str, entry: u32, end: u32) -> FuncMeta {
    FuncMeta {
        name: name.to_string(),
        entry,
        end,
        local_int: 0,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    }
}

fn build_main<F: FnOnce(&mut ProgramBuilder)>(fill: F) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    fill(&mut b);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
}

fn run(img: FlatImage) -> (KernelExec<FlatImage>, Result<StepOutcome, CallError>) {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0);
    (exec, out)
}

fn kinds(exec: &mut KernelExec<FlatImage>) -> Vec<PrintKind> {
    exec.console_delta(0).chunks.into_iter().map(|c| c.kind).collect()
}

fn texts(exec: &mut KernelExec<FlatImage>) -> Vec<String> {
    exec.console_delta(0)
        .chunks
        .into_iter()
        .filter(|c| c.kind == PrintKind::Text)
        .map(|c| c.text.to_string())
        .collect()
}

fn print_stmt(b: &mut ProgramBuilder, text: &str, newline: bool) {
    let form = b.literal_form(text);
    b.add_stmt(OP_PRINT, Site::Print { form, newline, wait: false });
}

#[test]
fn print_newline_flag_drives_chunk_boundary() {
    // exec 层契约：newline=false 只发 Text；newline=true 追加 Newline 块。
    let img = build_main(|b| print_stmt(b, "no-l", false));
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert_eq!(kinds(&mut exec), vec![PrintKind::Text]);

    let img = build_main(|b| print_stmt(b, "with-l", true));
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert_eq!(kinds(&mut exec), vec![PrintKind::Text, PrintKind::Newline]);
}

#[test]
fn html_print_option1_keeps_visible_text_pending_without_split_or_newline() {
    // option!=0：整段 HTML 的可见文本作为单个 Text 挂入当前 pending，不切 `<br>`、不发 Newline；
    // 标签本身不上屏（渲染层解析归 HtmlRunFlatten 等价接线）。
    let html = "<b>体力</b><br>[－][＋]";
    let img = build_main(|b| {
        let s = b.str_const(html);
        b.add_stmt(OP_HTML_PRINT, Site::HtmlPrint { expr: s, option: 1 });
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert_eq!(
        kinds(&mut exec),
        vec![PrintKind::Text],
        "option=1 不应切行或换行：{:?}",
        kinds(&mut exec)
    );
    assert_eq!(texts(&mut exec), vec!["体力[－][＋]".to_string()]);
}

#[test]
fn html_print_option0_empty_br_line_is_bare_newline() {
    // option==0：`<br><br>` 的空显示行只发裸 Newline；不得发空 Text（display 会补 ' '）。
    let img = build_main(|b| {
        let s = b.str_const("A<br><br>");
        b.add_stmt(OP_HTML_PRINT, Site::HtmlPrint { expr: s, option: 0 });
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    let chunks = exec.console_delta(0).chunks;
    assert!(
        chunks.iter().all(|c| c.kind != PrintKind::Text || !c.text.is_empty()),
        "option=0 不得产生空 Text 块：{chunks:?}"
    );
    // 至少存在一个“前面没有 Text”的裸 Newline（`<br><br>` 空行）。
    let mut since_text = false;
    let mut bare_newline = false;
    for c in &chunks {
        match c.kind {
            PrintKind::Text => since_text = true,
            PrintKind::Newline => {
                if !since_text {
                    bare_newline = true;
                }
                since_text = false;
            }
        }
    }
    assert!(bare_newline, "应有裸 Newline 表示空 HTML 显示行：{chunks:?}");
    assert!(chunks.last().is_some_and(|c| c.kind == PrintKind::Newline), "末行应收尾");
}

#[test]
fn html_print_option0_flushes_dirty_pending_first() {
    // option==0 先 flush 未闭合 pending：前一条无 L 的 PRINT "pre" 后补一个 Newline，
    // 再发 HTML 切出的 "B" 行。
    let img = build_main(|b| {
        print_stmt(b, "pre", false);
        let s = b.str_const("B<br>");
        b.add_stmt(OP_HTML_PRINT, Site::HtmlPrint { expr: s, option: 0 });
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    let k = kinds(&mut exec);
    assert_eq!(
        k,
        vec![
            PrintKind::Text,
            PrintKind::Newline, // flush pending "pre"
            PrintKind::Text,
            PrintKind::Newline, // HTML "B" 行收尾
        ],
        "option=0 应先 flush 再逐行：{k:?}"
    );
    assert_eq!(texts(&mut exec), vec!["pre".to_string(), "B".to_string()]);
}

#[test]
fn clearline_removes_last_merged_line_keeps_previous() {
    // 合流模型下：line1="a"（PRINTL 收尾），line2="bc"（两条无 L PRINT 合流后 PRINTL）。
    // CLEARLINE 1 只删 line2，保留 line1。
    let img = build_main(|b| {
        print_stmt(b, "a", true);
        print_stmt(b, "b", false);
        print_stmt(b, "c", true);
        let one = b.int_const(1);
        b.add_stmt(OP_CLEARLINE, Site::ClearLine { lines: one });
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert_eq!(texts(&mut exec), vec!["a".to_string()]);
    assert_eq!(kinds(&mut exec), vec![PrintKind::Text, PrintKind::Newline]);
}
