//! W28-L2 (4) RESETDATA EM 保存池钩子定向测试。
//!
//! exec 纯内核不持有 EM 保存池（rusera-vm-save / rusera-vm-session 独占），故在
//! RESETDATA 内核复位完成后回调注入的 [`ResetDataHook`]；默认 None=no-op。
//! 语义锚：C# `VariableEvaluator.cs:1727-1744`、`VariableData.cs:4006-4014`。
#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex};

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, ProgramBuilder, ResetDataHook, Site,
    StepOutcome, YieldKind, NO_EXPR, OP_RESETDATA, OP_RETURN,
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

fn build_image() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(4, 4);
    b.add_stmt(OP_RESETDATA, Site::ResetData);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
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

struct CountHook(Arc<Mutex<u32>>);

impl ResetDataHook for CountHook {
    fn on_reset_data(&mut self) {
        *self.0.lock().unwrap() += 1;
    }
}

#[test]
fn resetdata_invokes_injected_hook_once() {
    let img = build_image();
    let count = Arc::new(Mutex::new(0u32));
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_reset_data_hook(Some(Box::new(CountHook(count.clone()))));

    let out = exec.call_function("MAIN", 100_000, 0);
    assert_returned(&out);
    assert_eq!(*count.lock().unwrap(), 1, "RESETDATA 完成后应回调一次钩子");
}

#[test]
fn resetdata_without_hook_is_noop() {
    let img = build_image();
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0);
    assert_returned(&out);
}
