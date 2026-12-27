//! W22-L4 定向单测（exec 侧）：4 条 no-fields 缺口语句（kind9-12）的真实派发。
//!
//! - DISABLE_INPUT_MACRO / ENABLE_INPUT_MACRO：C# `Creator.Method.cs:9717-9721` / `:9732-9736`
//!   （inputMacroEnabled=false/true）；Kotlin `StatementExecutor.kt:627-633`。
//! - SEQUENCEINPUT：C# `Creator.Method.cs:9699-9704`（sequenceInputValue + hasSequenceInput）；
//!   Kotlin `StatementExecutor.kt:692-696`。
//! - DT_COLUMN_OPTIONS：C# `FunctionIdentifier.cs:2531-2578`（缺表 RESULT=-1、缺列 RESULT=0、
//!   Default 写列默认值）。
//!
//! 归属与接线：exec `extended_statements.rs` 经 `HostBundle::invoke_stateful_statement`（输入三语句）
//! 与 `invoke_dt_column_options`（DT 专用 Option 通道）派发；builtins 臂写 `HostInput`
//! 宏/序列状态与 DT 列默认值。无宿主时显式报错（禁止 no-op 兜底）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatStmtSource, FuncMeta, KernelExec, ProgramBuilder, Site,
    StepOutcome, VarRef, NO_EXPR, OP_RETURN, OP_W21_L4,
};
use rusera_vm_host::HostBundle;
use rusera_vm_store::VariableStore;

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

fn kind_site(b: &mut ProgramBuilder, kind: u8) -> Site {
    match kind {
        9 | 10 => Site::W21L4(Box::new(rusera_vm_exec::W21L4Site {
            kind,
            a: NO_EXPR,
            b: NO_EXPR,
            c: NO_EXPR,
            d: 0,
            dst: VarRef::GlobalInt(0),
            num_dst: u32::MAX, // [rall-l4] dst2 改侧表；本用例不使用命中标志目标
            args_start: 0, // [rall-l4] 实参改侧表；本用例 arg_count=0，不需要真侧表项
            arg_count: 0,
        })),
        11 => {
            let a = b.str_const("SEQ_TEXT");
            Site::W21L4(Box::new(rusera_vm_exec::W21L4Site {
                kind,
                a,
                b: NO_EXPR,
                c: NO_EXPR,
                d: 0,
                dst: VarRef::GlobalInt(0),
                num_dst: u32::MAX, // [rall-l4] dst2 改侧表；本用例不使用命中标志目标
                args_start: 0, // [rall-l4] 实参改侧表；本用例 arg_count=0，不需要真侧表项
                arg_count: 0,
            }))
        }
        12 => {
            let a = b.str_const("DT_REGION");
            let col = b.str_const("DT_REGION_ABLE");
            let v = b.int_const(1);
            // [rall-l4] 实参改侧表：先写侧表拿起始下标，再填 `args_start`。
            let args_start = b.push_w21l4_args(&[v]);
            Site::W21L4(Box::new(rusera_vm_exec::W21L4Site {
                kind,
                a,
                b: col,
                c: NO_EXPR,
                d: 0,
                dst: VarRef::GlobalInt(0),
                num_dst: u32::MAX, // [rall-l4] dst2 改侧表；本用例不使用命中标志目标
                args_start,
                arg_count: 1,
            }))
        }
        _ => unreachable!("kind {kind}"),
    }
}

fn build_program(kind: u8) -> ProgramBuilder {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0); // GlobalInt(0)：kind12 写 RESULT 槽
    let site = kind_site(&mut b, kind);
    b.add_stmt(OP_W21_L4, site);
    let zero = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });
    b.add_func(meta("MAIN", 0, 2));
    b
}

fn run_kind(kind: u8, with_host: bool) -> Result<StepOutcome, CallError> {
    let b = build_program(kind);
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    if with_host {
        exec.set_host(HostBundle::new());
    }
    exec.call_function("MAIN", 100, 0)
}

/// 构造并跑完带 HostBundle 的 exec，保留 exec 供宿主状态/RESULT 断言。
fn run_hosted_kind(kind: u8) -> KernelExec<impl FlatStmtSource> {
    let b = build_program(kind);
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    exec.set_host(HostBundle::new());
    exec.call_function("MAIN", 100, 0)
        .expect("hosted W21L4 kind must run");
    exec
}

/// 无宿主端口：4 条语句全部显式 fail-closed 报错并点名（不静默成功、不 no-op）。
#[test]
fn no_fields_fail_closed_without_host() {
    for (kind, name) in [
        (9u8, "DISABLE_INPUT_MACRO"),
        (10u8, "ENABLE_INPUT_MACRO"),
        (11u8, "SEQUENCEINPUT"),
        (12u8, "DT_COLUMN_OPTIONS"),
    ] {
        let err = run_kind(kind, false).unwrap_err();
        let dbg = format!("{err}");
        assert!(dbg.contains(name), "kind {kind} 错误须点名 {name}，got {dbg}");
        assert!(dbg.contains("无宿主端口"), "kind {kind} 须 fail-closed 无宿主，got {dbg}");
    }
}

#[test]
fn putform_real_uses_dotnet_double_format() {
    let expected = String::from_utf16(&rusera_vm_exec::format_real(1e20).unwrap()).unwrap();
    assert_ne!(expected, "100000000000000000000");
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let text = b.float_const(1e20);
    b.add_stmt(
        OP_W21_L4,
        Site::W21L4(Box::new(rusera_vm_exec::W21L4Site {
            kind: 5, // PUTFORM
            a: text,
            b: NO_EXPR,
            c: NO_EXPR,
            d: 0,
            dst: VarRef::GlobalInt(0),
            num_dst: u32::MAX,
            args_start: 0,
            arg_count: 0,
        })),
    );
    let zero = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0);
    assert!(matches!(out, Ok(StepOutcome { .. })), "PUTFORM failed: {out:?}");
    let got = exec
        .system_store()
        .read_str("SAVEDATA_TEXT", &[])
        .expect("SAVEDATA_TEXT")
        .to_string();
    assert_eq!(got, expected);
}

#[test]
fn putform_propagates_savedata_text_read_fault() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let text = b.int_const(7);
    b.add_stmt(
        OP_W21_L4,
        Site::W21L4(Box::new(rusera_vm_exec::W21L4Site {
            kind: 5, // PUTFORM
            a: text,
            b: NO_EXPR,
            c: NO_EXPR,
            d: 0,
            dst: VarRef::GlobalInt(0),
            num_dst: u32::MAX,
            args_start: 0,
            arg_count: 0,
        })),
    );
    let zero = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    exec.set_system_store(VariableStore::empty(0));
    let err = exec.call_function("MAIN", 100, 0).expect_err("missing SAVEDATA_TEXT must fail");
    match err.erb() {
        Some(rusera_vm_types::ErbError::Code { message, .. }) => {
            assert!(message.to_string().contains("SAVEDATA_TEXT"), "got: {message}");
        }
        other => panic!("expected CodeEE, got {other:?}"),
    }
}

/// 注入 HostBundle 后四条语句走真实状态通路（不再 fail-closed）：
/// DISABLE/ENABLE 写 HostInput 宏开关、SEQUENCEINPUT 存一次性序列、DT 缺表写 RESULT=-1。
#[test]
fn input_statements_write_host_state() {
    // DISABLE_INPUT_MACRO → inputMacroEnabled=false（C# Creator.Method.cs:9717-9721）。
    let exec = run_hosted_kind(9);
    assert!(
        !exec.host().unwrap().input().input_macro_enabled(),
        "DISABLE_INPUT_MACRO 须关闭宏解析"
    );

    // ENABLE_INPUT_MACRO → true（C# :9732-9736）。
    let exec = run_hosted_kind(10);
    assert!(
        exec.host().unwrap().input().input_macro_enabled(),
        "ENABLE_INPUT_MACRO 须恢复宏解析"
    );

    // SEQUENCEINPUT → 存序列，take 一次性取走（C# :9699-9704）。
    let mut exec = run_hosted_kind(11);
    let host = exec.host_mut().unwrap();
    assert!(host.input().has_sequence_input(), "SEQUENCEINPUT 须写入待消费序列");
    assert_eq!(
        host.input_mut().take_sequence_input().unwrap().to_string(),
        "SEQ_TEXT"
    );
    assert!(!host.input().has_sequence_input(), "序列取走后须清空（一次性）");

    // DT_COLUMN_OPTIONS 缺表 → RESULT=-1（C# FunctionIdentifier.cs:2547）。
    let exec = run_hosted_kind(12);
    assert_eq!(exec.global_int(0), Some(-1), "缺表须写 RESULT=-1");
}
