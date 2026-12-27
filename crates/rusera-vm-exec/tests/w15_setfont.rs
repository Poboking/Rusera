//! W15-A SETFONT 全链定向单测（exec 侧）：
//! - SETFONT 写 `console_font` 活状态（C# `Process.cs:1531-1534` → `EmueraConsole.cs:2826-2836`）；
//! - 每个 ConsoleChunk 产出时快照 font_face/font_style/fore（Kotlin `LineBufferConsoleSink` 随块携带样式）；
//! - 空串 / NO_EXPR 落为默认字体（空标记，宿主解析默认名）；
//! - RESETDATA 按 Kotlin `ConsoleSink.resetStyle`（`ConsoleSink.kt:380-385`）复位前景/样式位/字体名/对齐；
//! - Site 二进制往返（`site_to_rec`/`site_from_rec`，经 `FlatImage::encode/decode`）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ConsoleChunk, ExecConfig, FlatImage, FuncMeta, KernelExec, PrintKind, ProgramBuilder, Site,
    StepOutcome, NO_EXPR, OP_FONT_STYLE, OP_PRINT, OP_RESETDATA, OP_RETURN, OP_SET_COLOR, OP_SET_FONT,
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

fn text_chunks_mut(exec: &mut KernelExec) -> Vec<ConsoleChunk> {
    exec.console_delta(0)
        .chunks
        .into_iter()
        .filter(|c| c.kind == PrintKind::Text)
        .collect()
}

#[test]
fn setfont_sets_state_and_snapshots_face_on_chunk() {
    // 锚：C# Process.cs:1531-1534；Kotlin StatementExecutor.kt:515-518。
    let img = build_main(|b| {
        let font = b.str_const("MS Gothic");
        b.add_stmt(OP_SET_FONT, Site::SetFont { expr: font });
        let form = b.literal_form("hello");
        b.add_stmt(OP_PRINT, Site::Print { form, newline: true, wait: false });
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert_eq!(exec.console_font().to_string(), "MS Gothic");
    let chunks = text_chunks_mut(&mut exec);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].text.to_string(), "hello");
    assert_eq!(chunks[0].font_face.to_string(), "MS Gothic");
    // 未设样式时快照为默认值。
    assert_eq!(chunks[0].font_style, 0);
    assert_eq!(chunks[0].fore, None);
}

#[test]
fn setfont_and_fontstyle_snapshot_together() {
    // 锚：FONTSTYLE mode0 替换（dispatch.rs h_fontstyle）；SETFONT 后 PRINT 块同时冻结二者。
    let img = build_main(|b| {
        let font = b.str_const("Yu Gothic");
        b.add_stmt(OP_SET_FONT, Site::SetFont { expr: font });
        let mask = b.int_const(3); // 粗体|斜体
        b.add_stmt(OP_FONT_STYLE, Site::FontStyle { mode: 0, expr: mask });
        let form = b.literal_form("x");
        b.add_stmt(OP_PRINT, Site::Print { form, newline: false, wait: false });
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert_eq!(exec.console_font_style(), 3);
    let chunks = text_chunks_mut(&mut exec);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].font_face.to_string(), "Yu Gothic");
    assert_eq!(chunks[0].font_style, 3);
}

#[test]
fn setfont_empty_and_noexpr_mean_default() {
    // 锚：EmueraConsole.cs:2832-2835 空串回落 Config.FontName；内核以空串作默认标记。
    let img = build_main(|b| {
        let empty = b.str_const("");
        b.add_stmt(OP_SET_FONT, Site::SetFont { expr: empty });
        let form = b.literal_form("a");
        b.add_stmt(OP_PRINT, Site::Print { form, newline: true, wait: false });
        b.add_stmt(OP_SET_FONT, Site::SetFont { expr: NO_EXPR });
        let form2 = b.literal_form("b");
        b.add_stmt(OP_PRINT, Site::Print { form: form2, newline: true, wait: false });
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert!(exec.console_font().is_empty());
    let chunks = text_chunks_mut(&mut exec);
    assert_eq!(chunks.len(), 2);
    assert!(chunks[0].font_face.is_empty());
    assert!(chunks[1].font_face.is_empty());
}

#[test]
fn resetdata_clears_fore_font_style_face() {
    // 锚：Kotlin ConsoleSink.resetStyle（ConsoleSink.kt:380-385）= 前景 + 样式位 + 字体名 + 对齐；
    // 不含背景色/文本底/重绘（ConsoleSink.kt:370-371）。
    let img = build_main(|b| {
        let font = b.str_const("Old Font");
        b.add_stmt(OP_SET_FONT, Site::SetFont { expr: font });
        let mask = b.int_const(3);
        b.add_stmt(OP_FONT_STYLE, Site::FontStyle { mode: 0, expr: mask });
        let r = b.int_const(255);
        let g = b.int_const(0);
        let bl = b.int_const(0);
        b.add_stmt(
            OP_SET_COLOR,
            Site::SetColor { back: false, single: false, r, g, b: bl },
        );
        b.add_stmt(OP_RESETDATA, Site::ResetData);
        let form = b.literal_form("after");
        b.add_stmt(OP_PRINT, Site::Print { form, newline: true, wait: false });
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert!(exec.console_font().is_empty(), "font face reset");
    assert_eq!(exec.console_font_style(), 0, "font style reset");
    assert_eq!(exec.console_fore_color(), None, "fore color reset");
    let chunks = text_chunks_mut(&mut exec);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].fore, None);
    assert_eq!(chunks[0].font_style, 0);
    assert!(chunks[0].font_face.is_empty());
}

#[test]
fn setfont_site_roundtrips_through_encode_decode() {
    // 契约 §2.1.1：检查 source.rs 序列化/反序列化往返（SITE_SET_FONT=60）。
    // encode/decode 挂在 ProgramBuilder 上（source.rs:2692 / :2995）。
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    let font = b.str_const("RoundTrip Font");
    b.add_stmt(OP_SET_FONT, Site::SetFont { expr: font });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let bytes = b.encode().expect("encode");
    let decoded = ProgramBuilder::decode(&bytes).expect("decode");
    let (mut exec, out) = run(decoded);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert_eq!(exec.console_font().to_string(), "RoundTrip Font");
}
