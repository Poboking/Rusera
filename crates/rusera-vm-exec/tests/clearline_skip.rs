//! W20-L3 任务4：CLEARLINE 的 skipPrint 门控定向 exec 测试。
//!
//! 背景：原 `h_clearline`（dispatch.rs 非标记区，L2 所有）直接调 `KernelExec::clear_console_lines`，
//! 未查 `skip_print`；C# 执行循环对 `IsPrint` 语句在 SkipPrint 期间整体跳过
//! （`Process.cs:1035-1044`）。L3 在 dispatch `[W20-L3]` 标记块用 `clearline_skip::h_clearline_skip_gated`
//! 覆盖 `OP_CLEARLINE` 槽。本测试断言：
//! 1. SKIPDISP 期间 CLEARLINE 不删行（skip 门控生效，`before` 保留）；
//! 2. 非 skip 时 CLEARLINE 仍正常删尾行（未过度门控，`before` 被删）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, PrintKind, ProgramBuilder, Site, StepOutcome,
    OP_CLEARLINE, OP_PRINT, OP_RETURN, OP_SKIP_DISP, NO_EXPR,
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

fn text_chunks(exec: &mut KernelExec<FlatImage>) -> Vec<String> {
    exec.console_delta(0)
        .chunks
        .into_iter()
        .filter(|c| c.kind == PrintKind::Text)
        .map(|c| c.text.to_string())
        .collect()
}

fn print_stmt(b: &mut ProgramBuilder, text: &str) {
    let form = b.literal_form(text);
    b.add_stmt(OP_PRINT, Site::Print { form, newline: true, wait: false });
}

fn clearline_one(b: &mut ProgramBuilder) {
    let one = b.int_const(1);
    b.add_stmt(OP_CLEARLINE, Site::ClearLine { lines: one });
}

#[test]
fn clearline_skipped_during_skipdisp_keeps_prior_line() {
    let img = build_main(|b| {
        print_stmt(b, "before");
        let one = b.int_const(1);
        b.add_stmt(OP_SKIP_DISP, Site::SkipDisp { expr: one });
        clearline_one(b); // skip 期间：应被门控，不删 "before"
        let zero = b.int_const(0);
        b.add_stmt(OP_SKIP_DISP, Site::SkipDisp { expr: zero });
        print_stmt(b, "after");
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert_eq!(
        text_chunks(&mut exec),
        vec!["before".to_string(), "after".to_string()],
        "SKIPDISP 期间 CLEARLINE 必须被跳过，before 行保留"
    );
}

#[test]
fn clearline_runs_when_not_skipping() {
    let img = build_main(|b| {
        print_stmt(b, "before");
        clearline_one(b); // 非 skip：删尾行 "before"
        print_stmt(b, "after");
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert_eq!(
        text_chunks(&mut exec),
        vec!["after".to_string()],
        "非 skip 时 CLEARLINE 应正常删除 before 行"
    );
}
