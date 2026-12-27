//! W25-L4 C2：exec PRINT 分派 → `HostConsole.line_sink()` 真实接线 smoke。
//!
//! 验证 `KernelExec` 打印漏斗（`flow.rs::push_chunk`）在注入 `HostBundle` 后，
//! 把 PRINT 文本/换行经 `ConsolePort::console_emit_chunk` 喂进 `LineBufferConsole`，
//! 而不是只写内核侧 `ConsoleChunk` 日志态；无 host 时静默跳过、不 panic。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    ExecConfig, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site, OP_PRINTV, OP_RETURN,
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

#[test]
fn print_dispatch_feeds_line_buffer_sink() {
    let img = build_main(|b| {
        let s = b.str_const("hello-sink");
        b.add_stmt(
            OP_PRINTV,
            Site::PrintValue { expr: s, newline: true, wait: false },
        );
    });
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(HostBundle::new());
    let out = exec.call_function("MAIN", 100_000, 0);
    assert!(out.is_ok(), "PRINT 不应报错: {out:?}");

    let host = exec.host().expect("host injected");
    let texts = host.console().line_sink().tail_text(16);
    assert!(
        texts.iter().any(|t| t.contains("hello-sink")),
        "sink 应收到 PRINT 文本，实际 {texts:?}"
    );
}

#[test]
fn print_without_host_does_not_panic() {
    let img = build_main(|b| {
        let s = b.str_const("no-host");
        b.add_stmt(
            OP_PRINTV,
            Site::PrintValue { expr: s, newline: true, wait: false },
        );
    });
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0);
    assert!(out.is_ok(), "无 host 时 PRINT 仍应走内核日志态: {out:?}");
}
