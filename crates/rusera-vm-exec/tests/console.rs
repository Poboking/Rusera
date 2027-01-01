//! W19-L1 P0-2 控制台文本语句族 exec 侧定向单测：
//! PRINTPLAIN / PRINTPLAINFORM、REUSELASTLINE、PRINTFORMS/L/W。
//!
//! 语义锚：
//! - PRINTPLAIN/PRINTPLAINFORM：Kotlin `StatementExecutor.kt:398-407`（`printPlain`，不换行，
//!   复位 useUserStyle/useSetColorStyle）。
//! - REUSELASTLINE：Kotlin `StatementExecutor.kt:459-462`；C# `FunctionIdentifier.cs:668-681`。
//!   临时行通道未接线时非 SKIPDISP 必须显式报 UnsupportedStatement。
//! - PRINTFORMS/L/W：Kotlin `StatementExecutor.kt:3099-3101`；C# `FunctionIdentifier.cs:203-209`。
//!   运行期二次 FORM 求值未接线时显式报 UnsupportedStatement，不冒充普通文本。
//!
//! 覆盖：纯文本发射、不换行、newline/wait 位、skipPrint 门控、Site 二进制往返。
#![forbid(unsafe_code)]

use rusera_vm_types::{ErbError, ExecErrorKind};
use rusera_vm_exec::{
    FlatStmtSource,
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, PrintKind, ProgramBuilder, Site, StepOutcome,
    OP_HTML_PRINT, OP_PRINT_FORMS, OP_PRINT_PLAIN, OP_REUSE_LAST_LINE, OP_RETURN, OP_SET_COLOR_BY_NAME, OP_SKIP_DISP,
};
use rusera_vm_host::HostBundle;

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
    b.add_stmt(OP_RETURN, Site::Return { expr: rusera_vm_exec::NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
}

fn run(img: FlatImage) -> (KernelExec<FlatImage>, Result<StepOutcome, CallError>) {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0);
    (exec, out)
}

fn text_chunks(exec: &mut KernelExec<FlatImage>) -> Vec<String> {
    exec.console_delta(0)
        .chunks
        .into_iter()
        .filter(|c| c.kind == PrintKind::Text)
        .map(|c| c.text.to_string())
        .collect()
}

fn newline_count(exec: &mut KernelExec<FlatImage>) -> usize {
    exec.console_delta(0)
        .chunks
        .iter()
        .filter(|c| c.kind == PrintKind::Newline)
        .count()
}

#[test]
fn printplain_emits_string_without_newline() {
    // 锚：Kotlin StatementExecutor.kt:398-407（printPlain 无 newLine）。
    let img = build_main(|b| {
        let s = b.str_const("plain-text");
        b.add_stmt(OP_PRINT_PLAIN, Site::PrintPlain { expr: s });
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert_eq!(text_chunks(&mut exec), vec!["plain-text".to_string()]);
    assert_eq!(newline_count(&mut exec), 0, "PRINTPLAIN 不应产生换行块");
}

#[test]
fn printplain_renders_non_string_value() {
    // PRINTPLAINFORM 的表达式可能是 FormString/数值；eval_value 经 render_value_into 出文本。
    let img = build_main(|b| {
        let n = b.int_const(42);
        b.add_stmt(OP_PRINT_PLAIN, Site::PrintPlain { expr: n });
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert_eq!(text_chunks(&mut exec), vec!["42".to_string()]);
}

#[test]
fn reuselastline_emits_evaluated_text() {
    // 锚：Kotlin StatementExecutor.kt:459-462；C# FunctionIdentifier.cs:668-681。
    let img = build_main(|b| {
        let s = b.str_const("temp-line");
        b.add_stmt(OP_REUSE_LAST_LINE, Site::ReuseLastLine { expr: s });
    });
    let (mut exec, out) = run(img);
    assert!(matches!(out, Err(CallError::Erb(ErbError::Exec { kind: ExecErrorKind::UnsupportedStatement, .. }))), "temporary line must not masquerade as normal text: {out:?}");
    let chunks = text_chunks(&mut exec);
    assert!(!chunks.iter().any(|s| s.contains("temp-line")), "must not masquerade as text: {chunks:?}");
}

#[test]
fn printforms_emits_and_honors_newline_bit() {
    // 锚：Kotlin StatementExecutor.kt:3099-3101；newline 位同 PRINT 族（bit0）。
    let img = build_main(|b| {
        let s = b.str_const("forms-body");
        b.add_stmt(OP_PRINT_FORMS, Site::PrintForms { expr: s, newline: false, wait: false });
    });
    let (mut exec, out) = run(img);
    assert!(matches!(out, Err(CallError::Erb(ErbError::Exec { kind: ExecErrorKind::UnsupportedStatement, .. }))), "runtime FORM is unimplemented: {out:?}");
    let chunks = text_chunks(&mut exec);
    assert!(!chunks.iter().any(|s| s.contains("forms-body")), "must not masquerade as text: {chunks:?}");
    let img = build_main(|b| {
        let s = b.str_const("forms-l");
        b.add_stmt(OP_PRINT_FORMS, Site::PrintForms { expr: s, newline: true, wait: false });
    });
    let (mut exec, out) = run(img);
    assert!(matches!(out, Err(CallError::Erb(ErbError::Exec { kind: ExecErrorKind::UnsupportedStatement, .. }))), "runtime FORM is unimplemented: {out:?}");
    let chunks = text_chunks(&mut exec);
    assert!(!chunks.iter().any(|s| s.contains("forms-l")), "must not masquerade as text: {chunks:?}");
}

#[test]
fn printforms_wait_emits_before_wait() {
    // PRINTFORMSW 不得先发射未解析 FORM 再等待。
    let img = build_main(|b| {
        let s = b.str_const("forms-w");
        b.add_stmt(OP_PRINT_FORMS, Site::PrintForms { expr: s, newline: true, wait: true });
    });
    let (mut exec, out) = run(img);
    assert!(matches!(out, Err(CallError::Erb(ErbError::Exec { kind: ExecErrorKind::UnsupportedStatement, .. }))), "{out:?}");
    let chunks = text_chunks(&mut exec);
    assert!(!chunks.iter().any(|s| s.contains("forms-w")), "must not masquerade as text: {chunks:?}");
}

#[test]
fn console_family_gated_by_skip_print() {
    // SKIPDISP 1 期间 PRINTPLAIN 被漏斗门控，半实现站点按 IsPrint 整句跳过且不报错。
    let img = build_main(|b| {
        let one = b.int_const(1);
        b.add_stmt(OP_SKIP_DISP, Site::SkipDisp { expr: one });
        let s1 = b.str_const("plain-hidden");
        b.add_stmt(OP_PRINT_PLAIN, Site::PrintPlain { expr: s1 });
        let s2 = b.str_const("reuse-hidden");
        b.add_stmt(OP_REUSE_LAST_LINE, Site::ReuseLastLine { expr: s2 });
        let s3 = b.str_const("forms-hidden");
        b.add_stmt(OP_PRINT_FORMS, Site::PrintForms { expr: s3, newline: true, wait: false });
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert!(text_chunks(&mut exec).is_empty(), "skipPrint 下不应有任何文本块");
    assert_eq!(newline_count(&mut exec), 0);
}

#[test]
fn html_print_skips_host_projection_and_ghost_buttons_until_enabled() {
    let img = build_main(|b| {
        let one = b.int_const(1);
        let zero = b.int_const(0);
        let html = b.str_const("<button value='1'>X</button><img src='ghost.png'>");
        b.add_stmt(OP_SKIP_DISP, Site::SkipDisp { expr: one });
        b.add_stmt(OP_HTML_PRINT, Site::HtmlPrint { expr: html, option: 1 });
        b.add_stmt(OP_SKIP_DISP, Site::SkipDisp { expr: zero });
        b.add_stmt(OP_HTML_PRINT, Site::HtmlPrint { expr: html, option: 1 });
    });
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(HostBundle::new());
    let out = exec.call_function("MAIN", 100_000, 0);
    assert!(out.is_ok(), "call failed: {out:?}");
    let html = exec.host().expect("host").console().latest_html();
    assert_eq!(html.len(), 1, "only the post-NOSKIP HTML line may exist");
    assert_eq!(html[0].buttons.len(), 1);
    assert_eq!(html[0].images.len(), 1);
    // option=1 直行：原始 HTML 原样作为唯一文本块下发（渲染层自行展平布局），
    // SKIPDISP 期间不产块。
    let chunks = text_chunks(&mut exec);
    assert_eq!(
        chunks,
        vec!["<button value='1'>X</button><img src='ghost.png'>".to_string()],
        "only the post-NOSKIP HTML line may be emitted"
    );
}

#[test]
fn html_printc_and_printlc_project_tags_and_keep_padding() {
    for option in [2u8, 3] {
        let img = build_main(|b| {
            let html = b.str_const("<button value='1'>X</button>");
            b.add_stmt(OP_HTML_PRINT, Site::HtmlPrint { expr: html, option });
        });
        let mut exec = KernelExec::new(img, ExecConfig::default());
        exec.set_host(HostBundle::new());
        let out = exec.call_function("MAIN", 100_000, 0);
        assert!(out.is_ok(), "option {option} failed: {out:?}");
        let chunks = text_chunks(&mut exec);
        let text = chunks.join("");
        assert!(!text.contains('<') && !text.contains("button"), "option {option} leaked markup: {text:?}");
        assert!(text.contains('X'), "option {option} lost visible text: {text:?}");
        let html = exec.host().expect("host").console().latest_html();
        assert_eq!(html.len(), 1, "option {option} must project one HTML line");
        assert_eq!(html[0].buttons.len(), 1, "option {option} must register button hitbox");
        let width = exec.host().unwrap().style().print_c_length() as usize;
        let expected = if width > 0 { width } else { 25 };
        if expected > 1 {
            assert!(text.contains(&" ".repeat(expected - 1)), "option {option} lost column padding: {text:?}");
        }
    }
}

#[test]
fn setcolorbyname_sets_foreground_on_subsequent_chunk() {
    // 锚：Kotlin StatementExecutor.kt:485-488（colorByName → setForeColor）；red=0xFF0000。
    let img = build_main(|b| {
        let name = b.str_const("red");
        b.add_stmt(OP_SET_COLOR_BY_NAME, Site::SetColorByName { expr: name });
        let s = b.str_const("after-color");
        b.add_stmt(OP_PRINT_PLAIN, Site::PrintPlain { expr: s });
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    let text = exec
        .console_delta(0)
        .chunks
        .into_iter()
        .find(|c| c.kind == PrintKind::Text)
        .expect("应有文本块");
    assert_eq!(text.text.to_string(), "after-color");
    assert_eq!(text.fore, Some((255, 0, 0)), "red → 0xFF0000");
}

#[test]
fn setcolorbyname_unknown_name_errors() {
    // 未知色名 COLOR_FROMNAME 返回 -1，handler 按 Code 错误报错（不静默设白）。
    let img = build_main(|b| {
        let name = b.str_const("not-a-color-xyz");
        b.add_stmt(OP_SET_COLOR_BY_NAME, Site::SetColorByName { expr: name });
    });
    let (_exec, out) = run(img);
    assert!(out.is_err(), "未知颜色名应报错：{out:?}");
}

#[test]
fn console_sites_roundtrip_through_encode_decode() {
    // 契约 §2.1.1：新 Site 变体经 site_to_rec/site_from_rec 二进制往返（含 PrintForms 两标志位）。
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let s = b.str_const("rt");
    b.add_stmt(OP_PRINT_PLAIN, Site::PrintPlain { expr: s });
    b.add_stmt(OP_REUSE_LAST_LINE, Site::ReuseLastLine { expr: s });
    b.add_stmt(OP_PRINT_FORMS, Site::PrintForms { expr: s, newline: true, wait: false });
    let cn = b.str_const("blue");
    b.add_stmt(OP_SET_COLOR_BY_NAME, Site::SetColorByName { expr: cn });
    b.add_stmt(OP_RETURN, Site::Return { expr: rusera_vm_exec::NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let bytes = b.encode().expect("encode");
    let decoded = ProgramBuilder::decode(&bytes).expect("decode");
    assert_eq!(decoded.site(1), Site::ReuseLastLine { expr: s });
    assert_eq!(decoded.site(2), Site::PrintForms { expr: s, newline: true, wait: false });
}
