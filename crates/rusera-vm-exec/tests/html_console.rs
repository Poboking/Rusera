//! W25-L2 HTML/控制台有状态内建 exec 端到端冒烟：
//! `GETDISPLAYLINE` / `HTML_GETPRINTEDSTR` / `HTML_POPPRINTINGSTR` 经 exec 通用 stateful 桥
//! （`expr.rs::eval_func_call` → `HostBundle::invoke_stateful_named` → builtins console 域 → ConsolePort）。
//!
//! 语义锚：Kotlin `fn/HtmlMethods.kt:165-201` 注册；宿主实现 `rusera-vm-host/src/console.rs`
//! （GETDISPLAYLINE 直取下标、HTML_GETPRINTEDSTR 末尾反向取行包 `<p><nobr>`、POP 弹队列）。
//! 宿主 crate 已有单测，本文件只锁 exec→host 活分派不回退。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome, YieldKind,
    EXPR_EQ, OP_RETURN,
};
use rusera_vm_host::HostBundle;
use rusera_vm_store::VariableStore;
use rusera_vm_types::ErbError;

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

fn return_int(out: &StepOutcome) -> i64 {
    match out.kind {
        YieldKind::Returned {
            has_value: true,
            int,
            ..
        } => int,
        ref k => panic!("expected Returned int, got {k:?}"),
    }
}

fn code_message(e: &CallError) -> String {
    match e.erb() {
        Some(ErbError::Code { message, .. }) => message.to_string(),
        other => panic!("expected ErbError::Code, got {other:?}"),
    }
}

enum Arg {
    Str(&'static str),
    Int(i64),
}

/// 构造 `FN(args...)` 并与 `expected` 做程序内 EXPR_EQ，返回 1/0；host 由 `seed` 注入状态。
fn run_host_eq(
    fn_name: &str,
    args: &[Arg],
    expected: &str,
    seed: impl FnOnce(&mut HostBundle),
) -> Result<i64, String> {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let mut exprs = Vec::new();
    for a in args {
        match a {
            Arg::Str(s) => exprs.push(b.str_const(s)),
            Arg::Int(n) => exprs.push(b.int_const(*n)),
        }
    }
    let call = b.add_func_call(fn_name, &exprs);
    let want = b.str_const(expected);
    let eq = b.binary(EXPR_EQ, call, want);
    b.add_stmt(OP_RETURN, Site::Return { expr: eq });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_system_store(VariableStore::new_system(3));
    let mut host = HostBundle::new();
    seed(&mut host);
    exec.set_host(host);
    match exec.call_function("MAIN", 100, 0) {
        Ok(out) => Ok(return_int(&out)),
        Err(e) => Err(code_message(&e)),
    }
}

#[test]
fn getdisplayline_direct_and_negative_index() {
    // 直取下标：L0/L1；越界 → ""；负下标从末尾倒数（count=2，-1 → 下标 1 = L1）。
    assert_eq!(
        run_host_eq("GETDISPLAYLINE", &[Arg::Int(0)], "L0", |h| {
            h.console_mut().push_line_str("L0");
            h.console_mut().push_line_str("L1");
        })
        .unwrap(),
        1
    );
    assert_eq!(
        run_host_eq("GETDISPLAYLINE", &[Arg::Int(1)], "L1", |h| {
            h.console_mut().push_line_str("L0");
            h.console_mut().push_line_str("L1");
        })
        .unwrap(),
        1
    );
    assert_eq!(
        run_host_eq("GETDISPLAYLINE", &[Arg::Int(9)], "", |h| {
            h.console_mut().push_line_str("L0");
        })
        .unwrap(),
        1
    );
    assert_eq!(
        run_host_eq("GETDISPLAYLINE", &[Arg::Int(-1)], "L1", |h| {
            h.console_mut().push_line_str("L0");
            h.console_mut().push_line_str("L1");
        })
        .unwrap(),
        1
    );
}

#[test]
fn html_getprintedstr_wraps_last_line() {
    // 单行 AB：宿主按 console.rs:189-197 包 `<p align='left'><nobr>…</nobr></p>`。
    assert_eq!(
        run_host_eq(
            "HTML_GETPRINTEDSTR",
            &[Arg::Int(0)],
            "<p align='left'><nobr>AB</nobr></p>",
            |h| { h.console_mut().push_line_str("AB"); }
        )
        .unwrap(),
        1
    );
    // 缺省参数（0 参）等价 line_no=0。
    assert_eq!(
        run_host_eq("HTML_GETPRINTEDSTR", &[], "<p align='left'><nobr>AB</nobr></p>", |h| {
            h.console_mut().push_line_str("AB");
        })
        .unwrap(),
        1
    );
}

#[test]
fn html_popprintingstr_fifo_then_empty() {
    // 队列 FIFO：one、two 依次弹出，空队列返回 ""。
    assert_eq!(
        run_host_eq("HTML_POPPRINTINGSTR", &[], "<p>one</p>", |h| {
            h.console_mut().push_printing_html_str("<p>one</p>");
            h.console_mut().push_printing_html_str("<p>two</p>");
        })
        .unwrap(),
        1
    );
    // 每次 run_host_eq 是全新 host；队首即弹出项（FIFO 顺序另由 host crate 单测锁定）。
    assert_eq!(
        run_host_eq("HTML_POPPRINTINGSTR", &[], "<p>two</p>", |h| {
            h.console_mut().push_printing_html_str("<p>two</p>");
        })
        .unwrap(),
        1
    );
    assert_eq!(
        run_host_eq("HTML_POPPRINTINGSTR", &[], "", |_| {}).unwrap(),
        1
    );
}
