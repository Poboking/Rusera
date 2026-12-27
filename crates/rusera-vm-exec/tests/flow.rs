//! W27-L1 定向单测：Flow/异常/调用族新增 exec 槽。
//!
//! 覆盖本 lane 新挂的三个 handler（RETURNF / RETURNFORM / CALLSHARP），
//! 均经 `DispatchTable` → `KernelExec` 真实执行路径（非纯函数悬空）。
//! 族内既有槽（BEGIN/AWAIT/GOTO/CALL/IF/RETURN/SELECTCASE/CALLEVENT/CALLF/TRYCALLF）
//! 由 m3a/m3b/k4/w19 等既有测试覆盖，此处不重复。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    ExecConfig, FuncMeta, KernelExec, ProgramBuilder, Site, YieldKind, OP_CALLSHARP, OP_RETURNF,
    OP_RETURNFORM, OP_RETURN,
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

fn return_int(out: &rusera_vm_exec::StepOutcome) -> i64 {
    match out.kind {
        YieldKind::Returned {
            has_value: true,
            int,
            ..
        } => int,
        ref k => panic!("expected Returned int, got {k:?}"),
    }
}

/// RETURNF：浮点表达式经 h_returnf → Action::Return 正常返回（顶层映射为 Returned）。
#[test]
fn returnf_evaluates_numeric_and_returns() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    let f = b.float_const(3.5);
    b.add_func(meta("MAIN", 0, 1));
    b.add_stmt(OP_RETURNF, Site::Return { expr: f }); // 0
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("RETURNF must run");
    assert!(
        matches!(out.kind, YieldKind::Returned { has_value: true, .. }),
        "RETURNF 应产生 Returned：{:?}",
        out.kind
    );
}

/// RETURNFORM：FORM 串逗号整数表取首项作为 RESULT[0] 返回（C# FunctionIdentifier.cs:3223-3236）。
#[test]
fn returnform_takes_first_comma_integer() {
    let run = |text: &str| -> i64 {
        let mut b = ProgramBuilder::new();
        b.globals(8, 0);
        let s = b.str_const(text);
        b.add_func(meta("MAIN", 0, 1));
        b.add_stmt(OP_RETURNFORM, Site::Return { expr: s }); // 0
        let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
        let out = exec.call_function("MAIN", 100, 0).expect("RETURNFORM must run");
        return_int(&out)
    };
    assert_eq!(run("11, 3"), 11);
    assert_eq!(run(" 42 , 9"), 42);
    assert_eq!(run("7"), 7);
    assert_eq!(run(""), 0);
}

#[test]
fn returnform_evaluates_each_segment_and_writes_all_result_slots() {
    let mut b = ProgramBuilder::new();
    b.globals(8, 0);
    let s = b.str_const("1 + 1, 3 * 4, 9");
    b.add_func(meta("MAIN", 0, 1));
    b.add_stmt(OP_RETURNFORM, Site::Return { expr: s });
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("RETURNFORM expressions");
    assert_eq!(return_int(&out), 2);
    assert_eq!(exec.global_int(0), Some(2));
    assert_eq!(exec.global_int(1), Some(12));
    assert_eq!(exec.global_int(2), Some(9));

    let mut bad = ProgramBuilder::new();
    bad.globals(8, 0);
    let s = bad.str_const("1, no_such_identifier +");
    bad.add_func(meta("MAIN", 0, 1));
    bad.add_stmt(OP_RETURNFORM, Site::Return { expr: s });
    let mut exec = KernelExec::new(bad.finish().unwrap(), ExecConfig::default());
    assert!(exec.call_function("MAIN", 100, 0).is_err(), "malformed segment must not silently return 0");
}

#[test]
fn returnform_real_uses_csharp_double_to_long_boundary() {
    // C# x64 (long)double：NaN 与越界统一 i64::MIN；旧 Rust `as i64` 得 0/MAX。
    for value in [f64::NAN, 1e30, f64::NEG_INFINITY] {
        let mut b = ProgramBuilder::new();
        b.globals(0, 0);
        let f = b.float_const(value);
        b.add_func(meta("MAIN", 0, 1));
        b.add_stmt(OP_RETURNFORM, Site::Return { expr: f });
        let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
        let out = exec.call_function("MAIN", 100, 0).expect("RETURNFORM real must run");
        assert_eq!(return_int(&out), i64::MIN, "value={value}");
    }
}

/// CALLSHARP：无头 exec 无宿主桥，按 Kotlin resolveSharpMethod 未命中语义静默跳过，
/// 随后的 RETURN 正常执行（StatementExecutor.kt:2897-2898）。
#[test]
fn callsharp_headless_skips_and_continues() {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    let name = b.str_const("SHARP_FOO");
    let zero = b.int_const(0);
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(
        OP_CALLSHARP,
        Site::CallByName {
            name,
            spec_start: 0,
            spec_len: 0,
            dst: 0,
            ret_str: false,
            is_try: false,
            is_callf: false,
            is_jump: false,
        },
    ); // 0 静默跳过
    b.add_stmt(OP_RETURN, Site::Return { expr: zero }); // 1 → 0
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("CALLSHARP skip must not error");
    assert_eq!(return_int(&out), 0);
}
