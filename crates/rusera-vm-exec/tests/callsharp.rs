//! W28-L2 (2) CALLSHARP SharpCallPort 宿主桥定向测试。
//!
//! 验证：注入端口后按方法名分派、实参转换、by-ref 出参回写；无宿主或方法未注册时
//! 保持 Kotlin `resolveSharpMethod` 未命中静默跳过（不求值实参、不回写）。
//! 语义锚：Kotlin `StatementExecutor.kt:2825-2935`；C# `FunctionIdentifier.cs:1212-1234`。
#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex};

use rusera_vm_exec::{
    CallArgSpec, CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site,
    StepOutcome, VarRef, YieldKind, EXPR_INC_AFTER, NO_DST, NO_EXPR, OP_CALLSHARP, OP_RETURN,
};
use rusera_vm_host::HostBundle;
use rusera_vm_ports::sharp_call::{SharpCallError, SharpCallPort, SharpValue};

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

/// Send 安全的实参快照（`SharpValue::Str` 内含 `Rc`，不能跨线程存进 Arc）。
#[derive(Debug, Clone, PartialEq)]
enum RecArg {
    Int(i64),
    Str,
}

/// 记录调用并可把第 0 个整数实参原地改成 42（模拟 by-ref 出参）。
#[derive(Default)]
struct FakeSharp {
    calls: Arc<Mutex<Vec<(String, Vec<RecArg>)>>>,
    mutate_arg0: bool,
}

impl SharpCallPort for FakeSharp {
    fn has_method(&self, name: &str) -> bool {
        name == "CHAT_ACTION"
    }

    fn invoke(&mut self, name: &str, args: &mut [SharpValue]) -> Result<(), SharpCallError> {
        let snapshot: Vec<RecArg> = args
            .iter()
            .map(|a| match a {
                SharpValue::Int(v) => RecArg::Int(*v),
                SharpValue::Str(_) => RecArg::Str,
            })
            .collect();
        self.calls.lock().unwrap().push((name.to_string(), snapshot));
        if self.mutate_arg0 {
            if let Some(SharpValue::Int(v)) = args.get_mut(0) {
                *v = 42;
            }
        }
        Ok(())
    }
}

fn build_image(method: &str) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(4, 4);
    let name = b.str_const(method);
    // 实参 0：全局整数变量引用（by-ref 回写身份）；实参 1：整数字面量（按值）。
    let arg_var = b.var_expr(VarRef::GlobalInt(0));
    let arg_val = b.int_const(7);
    let s0 = b.add_call_arg_spec(CallArgSpec {
        expr: arg_var,
        present: true,
    });
    b.add_call_arg_spec(CallArgSpec {
        expr: arg_val,
        present: true,
    });
    b.add_stmt(
        OP_CALLSHARP,
        Site::CallByName {
            name,
            spec_start: s0,
            spec_len: 2,
            dst: NO_DST,
            ret_str: false,
            is_try: false,
            is_callf: false,
            is_jump: false,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
}

#[test]
fn callsharp_dispatches_and_writes_back_by_ref() {
    let img = build_image("CHAT_ACTION");
    let calls = Arc::new(Mutex::new(Vec::new()));
    let port = FakeSharp {
        calls: calls.clone(),
        mutate_arg0: true,
    };
    let mut host = HostBundle::new();
    host.set_sharp_call_port(Some(Box::new(port)));

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(host);
    let out = exec.call_function("MAIN", 100_000, 0);
    assert_returned(&out);

    let recorded = calls.lock().unwrap();
    assert_eq!(recorded.len(), 1, "端口应被调用一次");
    assert_eq!(recorded[0].0, "CHAT_ACTION");
    assert_eq!(
        recorded[0].1,
        vec![RecArg::Int(0), RecArg::Int(7)],
        "实参按位置转换（变量读当前值 0 + 字面量 7）"
    );
    assert_eq!(
        exec.global_int(0),
        Some(42),
        "by-ref 出参应写回 GlobalInt(0)"
    );
}

#[test]
fn callsharp_without_host_silently_skips() {
    let img = build_image("CHAT_ACTION");
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0);
    assert_returned(&out);
    assert_eq!(exec.global_int(0), Some(0), "无宿主时不回写、不报错");
}

#[test]
fn callsharp_unregistered_method_silently_skips() {
    let img = build_image("NOT_REGISTERED");
    let calls = Arc::new(Mutex::new(Vec::new()));
    let port = FakeSharp {
        calls: calls.clone(),
        mutate_arg0: true,
    };
    let mut host = HostBundle::new();
    host.set_sharp_call_port(Some(Box::new(port)));

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(host);
    let out = exec.call_function("MAIN", 100_000, 0);
    assert_returned(&out);
    assert!(calls.lock().unwrap().is_empty(), "未注册方法不得 invoke");
    assert_eq!(exec.global_int(0), Some(0), "未命中不回写");
}

/// 方法名表达式 `cond ? "CHAT_ACTION" : "OTHER"` 的 cond 对 GlobalInt(1) 做后缀自增，
/// 每求值一次计数器 +1；用来钉死观察端口与派发链共用同一次求值结果。
fn build_image_with_side_effect_method() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(4, 4);
    let increment = b.inc_dec(EXPR_INC_AFTER, VarRef::GlobalInt(1));
    let action = b.str_const("CHAT_ACTION");
    let other = b.str_const("OTHER");
    let name = b.ternary(increment, action, other);
    let arg_var = b.var_expr(VarRef::GlobalInt(0));
    let s0 = b.add_call_arg_spec(CallArgSpec {
        expr: arg_var,
        present: true,
    });
    b.add_stmt(
        OP_CALLSHARP,
        Site::CallByName {
            name,
            spec_start: s0,
            spec_len: 1,
            dst: NO_DST,
            ret_str: false,
            is_try: false,
            is_callf: false,
            is_jump: false,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
}

#[test]
fn callsharp_method_name_expression_evaluates_once_with_wrapper() {
    let img = build_image_with_side_effect_method();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let port = FakeSharp {
        calls: calls.clone(),
        mutate_arg0: false,
    };
    let mut host = HostBundle::new();
    host.set_sharp_call_port(Some(Box::new(port)));

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(host);
    exec.write_global_int(1, 1).unwrap();
    assert_returned(&exec.call_function("MAIN", 100_000, 0));

    assert_eq!(exec.global_int(1), Some(2), "方法名表达式只能求值一次");
    let recorded = calls.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].0, "CHAT_ACTION");
}
