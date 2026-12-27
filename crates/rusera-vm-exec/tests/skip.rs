//! W19-L1 SKIPDISP / NOSKIP / ENDNOSKIP + skipPrint 状态机 exec 侧定向单测。
//!
//! 语义锚：
//! - Kotlin `StatementExecutor.kt:1043-1060`（SKIPDISP 置位 + RESULT:0；NOSKIP 保存清零；ENDNOSKIP 恢复）。
//! - C# `Process.cs:1587-1613`（`SkipPrint`/`saveSkip` 单槽）、`Process.cs:1035-1044`（IsPrint 整体跳过）。
//!
//! 覆盖：RESULT:0 写值、skip 下不发 ConsoleChunk、嵌套 NOSKIP 单槽语义、
//! NOSKIP/ENDNOSKIP 配对恢复、console_delta 快照往返、Site 二进制往返。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, PrintKind, ProgramBuilder, Site, StepOutcome,
    OP_END_NOSKIP, OP_NOSKIP, OP_PRINT, OP_RETURN, OP_SKIP_DISP,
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
    b.globals(1, 0); // 至少 1 个整型全局槽：RESULT:0 → GlobalInt(0)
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

fn print_stmt(b: &mut ProgramBuilder, text: &str, newline: bool) {
    let form = b.literal_form(text);
    b.add_stmt(OP_PRINT, Site::Print { form, newline, wait: false });
}

#[test]
fn skipdisp_sets_state_and_writes_result_zero() {
    // 锚：Kotlin StatementExecutor.kt:1043-1048；C# Process.cs:1587-1594。
    let img = build_main(|b| {
        let one = b.int_const(1);
        b.add_stmt(OP_SKIP_DISP, Site::SkipDisp { expr: one });
        let zero = b.int_const(0);
        b.add_stmt(OP_SKIP_DISP, Site::SkipDisp { expr: zero });
    });
    let (exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert!(!exec.skip_print_state(), "SKIPDISP 0 后应清零");
    assert_eq!(exec.global_int(0), Some(0), "RESULT:0 应写最后一次值 0");

    // 单独验证写 1。
    let img = build_main(|b| {
        let one = b.int_const(1);
        b.add_stmt(OP_SKIP_DISP, Site::SkipDisp { expr: one });
    });
    let (exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert!(exec.skip_print_state());
    assert_eq!(exec.global_int(0), Some(1), "SKIPDISP 1 应写 RESULT:0=1");
}

#[test]
fn skip_suppresses_all_console_text_chunks() {
    // 锚：C# Process.cs:1035-1044 执行循环对 IsPrint 语句整体跳过；
    // Kotlin 各 PRINT 分支 `if (!ctx.skipPrint)`。门控落在 emit_text 漏斗。
    let img = build_main(|b| {
        let one = b.int_const(1);
        b.add_stmt(OP_SKIP_DISP, Site::SkipDisp { expr: one });
        print_stmt(b, "hidden", true);
        let zero = b.int_const(0);
        b.add_stmt(OP_SKIP_DISP, Site::SkipDisp { expr: zero });
        print_stmt(b, "shown", true);
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert_eq!(text_chunks(&mut exec), vec!["shown".to_string()]);
}

#[test]
fn noskip_saves_clears_and_endnoskip_restores() {
    // 锚：Kotlin StatementExecutor.kt:1049-1057；C# Process.cs:1595-1613。
    let img = build_main(|b| {
        let one = b.int_const(1);
        b.add_stmt(OP_SKIP_DISP, Site::SkipDisp { expr: one });
        b.add_stmt(OP_NOSKIP, Site::NoSkip);
        print_stmt(b, "during-noskip", true);
        b.add_stmt(OP_END_NOSKIP, Site::EndNoSkip);
        print_stmt(b, "after-end", true);
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    // ENDNOSKIP 恢复 save_skip=true → skip 重新置位，after-end 被压制。
    assert!(exec.skip_print_state());
    assert_eq!(exec.save_skip_state(), true);
    assert_eq!(text_chunks(&mut exec), vec!["during-noskip".to_string()]);
}

#[test]
fn nested_noskip_uses_single_slot_last_save_wins() {
    // 忠实 Kotlin/C# 单槽语义（非栈）：内层 NOSKIP 覆盖外层 saveSkip，
    // 内层 ENDNOSKIP 时 saveSkip=false 不恢复；外层 ENDNOSKIP 同样不恢复。
    // 锚：Kotlin StatementExecutor.kt:1049-1057（`ctx.saveSkip = ctx.skipPrint` 单 bool）；
    // C# Process.cs:1595-1613（`saveSkip` 单字段）。
    let img = build_main(|b| {
        let one = b.int_const(1);
        b.add_stmt(OP_SKIP_DISP, Site::SkipDisp { expr: one }); // skip=true
        b.add_stmt(OP_NOSKIP, Site::NoSkip); // save=true, skip=false
        b.add_stmt(OP_NOSKIP, Site::NoSkip); // save=false（覆盖）, skip=false
        b.add_stmt(OP_END_NOSKIP, Site::EndNoSkip); // save=false → 不恢复
        b.add_stmt(OP_END_NOSKIP, Site::EndNoSkip); // 仍 save=false
    });
    let (exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");
    assert!(!exec.skip_print_state(), "单槽被内层覆盖后不应恢复");
    assert_eq!(exec.save_skip_state(), false);
}

#[test]
fn skip_state_machine_console_snapshot_roundtrip() {
    // 快照往返：console_delta(0) 只含未被门控的块；游标增量读取一致。
    let img = build_main(|b| {
        print_stmt(b, "before", true);
        let one = b.int_const(1);
        b.add_stmt(OP_SKIP_DISP, Site::SkipDisp { expr: one });
        print_stmt(b, "hidden", true);
        b.add_stmt(OP_NOSKIP, Site::NoSkip);
        print_stmt(b, "noskip-visible", true);
        b.add_stmt(OP_END_NOSKIP, Site::EndNoSkip);
        print_stmt(b, "hidden2", true);
        let zero = b.int_const(0);
        b.add_stmt(OP_SKIP_DISP, Site::SkipDisp { expr: zero });
        print_stmt(b, "after", true);
    });
    let (mut exec, out) = run(img);
    assert!(out.is_ok(), "call failed: {out:?}");

    let full = exec.console_delta(0);
    let texts: Vec<String> = full
        .chunks
        .iter()
        .filter(|c| c.kind == PrintKind::Text)
        .map(|c| c.text.to_string())
        .collect();
    assert_eq!(texts, vec!["before", "noskip-visible", "after"]);

    // 增量游标：从 full 最后 seq 之后再取应为空（无新块）。
    let last_seq = full.chunks.last().map(|c| c.seq).unwrap_or(0);
    // console_delta 取 `seq >= seq_base`（含边界），故增量游标传 last_seq+1。
    let delta = exec.console_delta(last_seq + 1);
    assert!(delta.chunks.is_empty(), "游标之后不应有新块");
}

#[test]
fn skip_sites_roundtrip_through_encode_decode() {
    // 契约 §2.1.1：新 Site 变体经 site_to_rec/site_from_rec 二进制往返。
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let one = b.int_const(1);
    b.add_stmt(OP_SKIP_DISP, Site::SkipDisp { expr: one });
    b.add_stmt(OP_NOSKIP, Site::NoSkip);
    b.add_stmt(OP_END_NOSKIP, Site::EndNoSkip);
    b.add_stmt(OP_RETURN, Site::Return { expr: rusera_vm_exec::NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let bytes = b.encode().expect("encode");
    let decoded = ProgramBuilder::decode(&bytes).expect("decode");
    let (exec, out) = run(decoded);
    assert!(out.is_ok(), "call failed: {out:?}");
    // 序列：SKIPDISP 1 → NOSKIP（清）→ ENDNOSKIP（save=true 恢复）。
    assert!(exec.skip_print_state());
    assert_eq!(exec.global_int(0), Some(1));
}
