//! W2-CORE2 A3 batch1 定向单测（exec 侧）：CLEARLINE / SETCOLOR / RESETCOLOR / THROW /
//! ASSERT / ALIGNMENT / REDRAW / WAIT（Site::WaitInput）。
//!
//! 语义锚：
//! - CLEARLINE：Kotlin `StatementExecutor.kt:463-465` → `console.deleteLine(n)`；
//!   C# `EmueraConsole.cs:2999-3051`。
//! - SETCOLOR/SETBGCOLOR：Kotlin `StatementExecutor.kt:477-484` 与 `evalColorFlat`
//!   （`:1627-1645`）：单参 `0xRRGGBB` 打包，三参通道 0..=255；越界 CodeEE。
//! - RESETCOLOR/RESETBGCOLOR：Kotlin `StatementExecutor.kt:493-497`。
//! - THROW：Kotlin `StatementExecutor.kt:1193-1197`（模板展开后的 CodeEE）。
//! - ASSERT：Kotlin `StatementExecutor.kt:1190-1192`。
//! - ALIGNMENT：Kotlin `StatementExecutor.kt:519-527`（LEFT/CENTER/RIGHT，大小写不敏感，
//!   否则 CodeEE「没有定义ALIGNMENT的关键字」）。
//! - REDRAW：Kotlin `StatementExecutor.kt:529-531`。
//! - WAIT/WAITANYKEY/FORCEWAIT：Kotlin `StatementExecutor.kt:700-725`（进入 Input 等待态）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    Alignment, Awaiting, CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, PrintKind,
    ProgramBuilder, Site, StepOutcome, YieldKind, NO_EXPR, OP_ALIGNMENT, OP_ASSERT, OP_CLEARLINE,
    OP_PRINT, OP_REDRAW, OP_RESET_COLOR, OP_RETURN, OP_SET_COLOR, OP_THROW, OP_WAIT_INPUT,
};
use rusera_vm_types::{CodeErrorKind, ErbError};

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

/// 构造单函数 MAIN 的镜像：闭包往 builder 里塞语句，随后自动补 `RETURN` 并声明 MAIN。
fn build_main<F: FnOnce(&mut ProgramBuilder)>(fill: F) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    fill(&mut b);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
}

fn run(img: FlatImage) -> (KernelExec, Result<StepOutcome, CallError>) {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0);
    (exec, out)
}

fn code_error_text(out: Result<StepOutcome, CallError>) -> String {
    match out {
        Err(CallError::Erb(ErbError::Code {
            kind: CodeErrorKind::Other,
            message,
            ..
        })) => message.to_string(),
        other => panic!("expected ErbError::Code(Other), got {other:?}"),
    }
}

fn console_rows(exec: &mut KernelExec) -> Vec<(PrintKind, String)> {
    exec.console_delta(0)
        .chunks
        .into_iter()
        .map(|c| (c.kind, c.text.to_string()))
        .collect()
}

fn row(kind: PrintKind, text: &str) -> (PrintKind, String) {
    (kind, text.to_string())
}

// ---------- CLEARLINE ----------

#[test]
fn a3_clearline_drops_trailing_partial_line() {
    // 锚：Kotlin `StatementExecutor.kt:463-465`（CLEARLINE n → console.deleteLine(n)）。
    let img = build_main(|b| {
        let a = b.literal_form("a");
        let bc = b.literal_form("b");
        b.add_stmt(OP_PRINT, Site::Print { form: a, newline: true, wait: false });
        b.add_stmt(OP_PRINT, Site::Print { form: bc, newline: false, wait: false });
        let one = b.int_const(1);
        b.add_stmt(OP_CLEARLINE, Site::ClearLine { lines: one });
    });
    let (mut exec, out) = run(img);
    assert!(matches!(
        out,
        Ok(StepOutcome {
            kind: YieldKind::Returned { .. },
            ..
        })
    ));
    assert_eq!(
        console_rows(&mut exec),
        vec![row(PrintKind::Text, "a"), row(PrintKind::Newline, "")]
    );
}

#[test]
fn a3_clearline_removes_whole_newline_terminated_line_and_count_zero_is_noop() {
    // 先确认 count=0 不删任何内容（Kotlin deleteLine 在 n<=0 时直接返回）。
    let img0 = build_main(|b| {
        let a = b.literal_form("a");
        b.add_stmt(OP_PRINT, Site::Print { form: a, newline: true, wait: false });
        let zero = b.int_const(0);
        b.add_stmt(OP_CLEARLINE, Site::ClearLine { lines: zero });
    });
    let (mut exec0, out0) = run(img0);
    assert!(out0.is_ok());
    assert_eq!(
        console_rows(&mut exec0),
        vec![row(PrintKind::Text, "a"), row(PrintKind::Newline, "")]
    );

    // 删一整个已换行的逻辑行。
    let img1 = build_main(|b| {
        let a = b.literal_form("a");
        let bc = b.literal_form("b");
        b.add_stmt(OP_PRINT, Site::Print { form: a, newline: true, wait: false });
        b.add_stmt(OP_PRINT, Site::Print { form: bc, newline: true, wait: false });
        let one = b.int_const(1);
        b.add_stmt(OP_CLEARLINE, Site::ClearLine { lines: one });
    });
    let (mut exec1, out1) = run(img1);
    assert!(out1.is_ok());
    assert_eq!(
        console_rows(&mut exec1),
        vec![row(PrintKind::Text, "a"), row(PrintKind::Newline, "")]
    );

    // 删除行数超过已有行数时清空整个内核控制台（无 panic）。
    let img_all = build_main(|b| {
        let a = b.literal_form("a");
        b.add_stmt(OP_PRINT, Site::Print { form: a, newline: true, wait: false });
        let nine = b.int_const(9);
        b.add_stmt(OP_CLEARLINE, Site::ClearLine { lines: nine });
    });
    let (mut exec_all, out_all) = run(img_all);
    assert!(out_all.is_ok());
    assert!(console_rows(&mut exec_all).is_empty());
}

// ---------- SETCOLOR / RESETCOLOR ----------

fn build_color(single_fore: bool, back: bool, r: i64, g: i64, bl: i64) -> FlatImage {
    build_main(move |b| {
        let (re, ge, be) = if single_fore {
            (b.int_const(r), NO_EXPR, NO_EXPR)
        } else {
            (b.int_const(r), b.int_const(g), b.int_const(bl))
        };
        b.add_stmt(
            OP_SET_COLOR,
            Site::SetColor {
                back,
                single: single_fore,
                r: re,
                g: ge,
                b: be,
            },
        );
    })
}

#[test]
fn a3_setcolor_single_packed_rgb_and_three_channel_paths() {
    // 锚：Kotlin `StatementExecutor.kt:477-484`、`evalColorFlat`（:1627-1645）。
    let (exec, out) = run(build_color(true, false, 0x11_22_33, 0, 0));
    assert!(out.is_ok());
    assert_eq!(exec.console_fore_color(), Some((0x11, 0x22, 0x33)));
    assert_eq!(exec.console_back_color(), None);

    let (exec, out) = run(build_color(false, true, 1, 2, 3));
    assert!(out.is_ok());
    assert_eq!(exec.console_back_color(), Some((1, 2, 3)));
    assert_eq!(exec.console_fore_color(), None);
}

#[test]
fn a3_chunk_carries_fore_back_color_delta_and_reset() {
    // 颜色快照随块携带：SETCOLOR 后的块带前景 ARGB；RESETCOLOR 后回落 UNSET(0)；换行块同快照。
    let img = build_main(|b| {
        let packed = b.int_const(0x11_22_33);
        b.add_stmt(
            OP_SET_COLOR,
            Site::SetColor { back: false, single: true, r: packed, g: NO_EXPR, b: NO_EXPR },
        );
        let a = b.literal_form("a");
        b.add_stmt(OP_PRINT, Site::Print { form: a, newline: true, wait: false });
        b.add_stmt(OP_RESET_COLOR, Site::ResetColor { back: false });
        let bc = b.literal_form("b");
        b.add_stmt(OP_PRINT, Site::Print { form: bc, newline: true, wait: false });
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok());
    let chunks = exec.console_delta(0).chunks;
    assert_eq!(chunks.len(), 4, "Text(a)/Newline/Text(b)/Newline: {chunks:?}");
    let colored = Some((0x11, 0x22, 0x33));
    assert_eq!(chunks[0].fore, colored, "a 块带前景色");
    assert_eq!(chunks[0].back, None, "未设背景 = None");
    assert_eq!(chunks[1].fore, colored, "换行块同前景快照");
    assert_eq!(chunks[2].fore, None, "重置后 b 块前景回落 None");
    assert_eq!(chunks[3].fore, None);
    assert_eq!(chunks[0].font_style, 0);
    assert!(chunks[0].font_face.units().is_empty());
}

#[test]
fn a3_setcolor_channel_out_of_range_is_code_error() {
    // 锚：Kotlin `evalColorFlat`（:1627-1645）越界抛 CodeEE。
    let msg = code_error_text(run(build_color(false, false, 256, 0, 0)).1);
    assert!(msg.contains("255"), "unexpected message: {msg}");
    let msg = code_error_text(run(build_color(false, false, 0, -1, 0)).1);
    assert!(msg.contains("0"), "unexpected message: {msg}");
}

#[test]
fn a3_resetcolor_resets_only_the_selected_channel() {
    // 锚：Kotlin `StatementExecutor.kt:493-497`（RESETCOLOR / RESETBGCOLOR）。
    let img = build_main(|b| {
        let packed = b.int_const(0x44_55_66);
        b.add_stmt(
            OP_SET_COLOR,
            Site::SetColor {
                back: false,
                single: true,
                r: packed,
                g: NO_EXPR,
                b: NO_EXPR,
            },
        );
        let r = b.int_const(7);
        let g = b.int_const(8);
        let bl = b.int_const(9);
        b.add_stmt(
            OP_SET_COLOR,
            Site::SetColor {
                back: true,
                single: false,
                r,
                g,
                b: bl,
            },
        );
        b.add_stmt(OP_RESET_COLOR, Site::ResetColor { back: false });
    });
    let (exec, out) = run(img);
    assert!(out.is_ok());
    assert_eq!(exec.console_fore_color(), None);
    assert_eq!(exec.console_back_color(), Some((7, 8, 9)));

    let img = build_main(|b| {
        let r = b.int_const(7);
        let g = b.int_const(8);
        let bl = b.int_const(9);
        b.add_stmt(
            OP_SET_COLOR,
            Site::SetColor {
                back: true,
                single: false,
                r,
                g,
                b: bl,
            },
        );
        b.add_stmt(OP_RESET_COLOR, Site::ResetColor { back: true });
    });
    let (exec, out) = run(img);
    assert!(out.is_ok());
    assert_eq!(exec.console_back_color(), None);
}

// ---------- THROW / ASSERT ----------

#[test]
fn a3_throw_expands_form_and_raises_code_error() {
    // 锚：Kotlin `StatementExecutor.kt:1193-1197`（THROW 展开 form 文本后抛 CodeEE）。
    let img = build_main(|b| {
        let seven = b.int_const(7);
        let form = b.template_form("boom {}", &[seven]);
        b.add_stmt(OP_THROW, Site::Throw { form });
    });
    let msg = code_error_text(run(img).1);
    assert_eq!(msg, "boom 7");
}

#[test]
fn a3_assert_zero_raises_and_nonzero_passes() {
    // 锚：Kotlin `StatementExecutor.kt:1190-1192`（ASSERT 0 → CodeEE）。
    let img0 = build_main(|b| {
        let zero = b.int_const(0);
        b.add_stmt(OP_ASSERT, Site::Assert { cond: zero });
    });
    let (exec0, out0) = run(img0);
    let msg = code_error_text(out0);
    assert!(msg.contains("ASSERT"), "unexpected message: {msg}");
    assert!(exec0.latched_error().is_some(), "error must latch in exec state machine");

    let img1 = build_main(|b| {
        let one = b.int_const(1);
        b.add_stmt(OP_ASSERT, Site::Assert { cond: one });
    });
    let (_, out1) = run(img1);
    assert!(out1.is_ok(), "ASSERT 1 must pass: {out1:?}");
}

// ---------- ALIGNMENT / REDRAW ----------

#[test]
fn a3_alignment_sets_state_case_insensitively_and_redraw_writes_mode() {
    // 锚：Kotlin `StatementExecutor.kt:519-527`、`:529-531`。
    let img = build_main(|b| {
        let center = b.str_const("center");
        b.add_stmt(OP_ALIGNMENT, Site::Alignment { expr: center });
        let two = b.int_const(2);
        b.add_stmt(OP_REDRAW, Site::Redraw { expr: two });
    });
    let (exec, out) = run(img);
    assert!(out.is_ok());
    assert_eq!(exec.console_alignment(), Alignment::Center);
    assert_eq!(exec.console_redraw(), 2);
}

#[test]
fn a3_alignment_invalid_keyword_is_code_error() {
    let img = build_main(|b| {
        let mid = b.str_const("MIDDLE");
        b.add_stmt(OP_ALIGNMENT, Site::Alignment { expr: mid });
    });
    let msg = code_error_text(run(img).1);
    assert!(msg.contains("ALIGNMENT") && msg.contains("MIDDLE"), "unexpected message: {msg}");
}

// ---------- WAIT / WAITANYKEY / FORCEWAIT（Site::WaitInput） ----------

#[test]
fn a3_wait_site_enters_input_awaiting_state() {
    // 锚：Kotlin `StatementExecutor.kt:700-725`（WAIT/WAITANYKEY/FORCEWAIT 进入输入等待）。
    let img = build_main(|b| {
        b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    });
    let (exec, out) = run(img);
    assert!(out.is_ok(), "WAIT call returns a budget outcome instead of error: {out:?}");
    assert_eq!(exec.awaiting(), Some(Awaiting::Input));
}
