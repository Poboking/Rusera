//! W28-L2 (1) RETURNF 嵌套浮点回写 `_RETF` 通道定向测试。
//!
//! 验证嵌套语句调用（MAIN → FLOATFN）中 RETURNF 的浮点结果经 VM 级 `float_result`
//! 寄存器回写（Kotlin `code/Vm.kt:2449-2482` floatResult；C# `FunctionIdentifier.cs:3444-3485`），
//! 而不是只在顶层 return 时可用；顶层 RETURNF 同样落寄存器。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome,
    YieldKind, NO_DST, NO_EXPR, OP_CALL_TYPED, OP_RETURN, OP_RETURNF,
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

fn assert_returned(out: &Result<StepOutcome, CallError>) {
    match out {
        Ok(StepOutcome {
            kind: YieldKind::Returned { .. },
            ..
        }) => {}
        other => panic!("expected Returned, got {other:?}"),
    }
}

/// MAIN 调用 FLOATFN（callee=0），FLOATFN 以 RETURNF 2.5 返回；MAIN 随后 RETURN。
fn build_nested_image() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(2, 2);
    // FLOATFN（fn 0）：stmt0 RETURNF 2.5；stmt1 兜底 RETURN。
    let f = b.float_const(2.5);
    b.add_stmt(OP_RETURNF, Site::Return { expr: f });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    // MAIN（fn 1）：stmt2 CALL_TYPED callee=0（无 int/str dst，浮点走寄存器）；stmt3 RETURN。
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 0,
            spec_start: 0,
            spec_len: 0,
            dst: NO_DST,
            ret_str: false,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.add_func(meta("FLOATFN", 0, 1));
    b.add_func(meta("MAIN", 2, 3));
    b.finish().expect("valid image")
}

#[test]
fn returnf_nested_call_writes_float_result_channel() {
    let img = build_nested_image();
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0);
    assert_returned(&out);
    assert_eq!(
        exec.float_result(),
        Some(2.5),
        "嵌套 RETURNF 必须经 _RETF 通道回写 float_result"
    );
}

#[test]
fn returnf_top_level_writes_float_result_channel() {
    let mut b = ProgramBuilder::new();
    b.globals(2, 2);
    let f = b.float_const(3.5);
    b.add_stmt(OP_RETURNF, Site::Return { expr: f });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0);
    assert_returned(&out);
    assert_eq!(exec.float_result(), Some(3.5));
    // take 后清空，避免跨调用残留。
    assert_eq!(exec.take_float_result(), Some(3.5));
    assert_eq!(exec.float_result(), None);
}
