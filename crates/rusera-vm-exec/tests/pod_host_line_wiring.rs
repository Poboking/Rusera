//! L07-P2-7 exec 接线回归：表达式态与 W21 DT/statement 通道把当前源码行号交给 HostBundle。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site, VarRef,
    NO_EXPR, OP_ASSIGN, OP_RETURN, OP_W21_L4,
};
use rusera_vm_host::HostBundle;
use rusera_vm_types::{ErbError, ErbStr, ExecErrorKind, Value};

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

fn image_with_host_error_line(assign_error_expr: impl FnOnce(&mut ProgramBuilder) -> u32, line: i32) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let call = assign_error_expr(&mut b);
    let pc = b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: call,
        },
    );
    b.set_stmt_source_line(pc, line);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.add_func(meta("MAIN", 0, 2));
    b.finish().expect("valid image")
}

fn erb(err: CallError) -> ErbError {
    match err {
        CallError::Erb(e) => e,
        other => panic!("expected CallError::Erb, got {other:?}"),
    }
}

#[test]
fn compiled_expr_stateful_codeee_carries_current_source_line() {
    let img = image_with_host_error_line(
        |b| {
            let g = b.int_const(0);
            let zero_w = b.int_const(0);
            let h = b.int_const(1);
            b.add_func_call("GCREATE", &[g, zero_w, h])
        },
        41,
    );
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(HostBundle::new());
    let err = erb(exec.call_function("MAIN", 1_000, 0).expect_err("GCREATE width=0 must fail"));
    match err {
        ErbError::Code { message, line, .. } => {
            assert_eq!(line, 41, "host CodeEE must carry statement source line: {message}");
            assert!(message.to_string().contains("宽度必须为正数"), "{message}");
        }
        other => panic!("expected CodeEE, got {other:?}"),
    }
}

fn seeded_host() -> HostBundle {
    let mut host = HostBundle::new();
    let s = |t: &str| Some(Value::Str(ErbStr::from_str(t)));
    assert_eq!(
        host.invoke_stateful_named("DT_CREATE", &[s("T")]).unwrap(),
        Value::Int(1)
    );
    assert_eq!(
        host.invoke_stateful_named("DT_COLUMN_ADD", &[s("T"), s("B"), Some(Value::Int(1))])
            .unwrap(),
        Value::Int(1)
    );
    host
}

#[test]
fn w21_dt_column_options_host_error_reports_inner_and_outer_source_line() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let dt = b.str_const("T");
    let col = b.str_const("B");
    let bad_default = b.str_const("not-an-int");
    let args_start = b.push_w21l4_args(&[bad_default]);
    let pc = b.add_stmt(
        OP_W21_L4,
        Site::W21L4(Box::new(rusera_vm_exec::W21L4Site {
            kind: 12, // DT_COLUMN_OPTIONS
            a: dt,
            b: col,
            c: NO_EXPR,
            d: 0,
            dst: VarRef::GlobalInt(0),
            num_dst: u32::MAX,
            args_start,
            arg_count: 1,
        })),
    );
    b.set_stmt_source_line(pc, 91);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.add_func(meta("MAIN", 0, 2));
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    exec.set_host(seeded_host());
    let err = erb(exec.call_function("MAIN", 1_000, 0).expect_err("str default for int column must fail"));
    match err {
        ErbError::Exec { message, line, .. } => {
            assert_eq!(line, 91);
            let text = message.to_string();
            assert!(text.contains("DT_COLUMN_OPTIONS"), "{text}");
            assert!(
                text.contains("line: 91"),
                "inner host CodeEE line must be passed through source_line: {text}"
            );
        }
        other => panic!("expected Exec wrapper, got {other:?}"),
    }
}

#[test]
fn poisoned_budget_error_uses_ports_formatter_and_current_source_line() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let seven = b.int_const(7);
    let pc = b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::LocalFloat(100),
            expr: seven,
        },
    );
    b.set_stmt_source_line(pc, 88);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.add_func(meta("MAIN", 0, 2));
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    exec.set_heap_limit(16);
    let err = erb(exec.call_function("MAIN", 100, 0).expect_err("LOCALF growth exceeding 16B must poison"));
    let report = exec.oom_report().expect("poisoned exec must keep numeric OOM report");
    let expected = rusera_vm_ports::budget::format_oom_prefix(
        report.class,
        report.requested,
        report.committed,
        report.limit,
    );
    match err {
        ErbError::Exec {
            kind: ExecErrorKind::OutOfMemory,
            message,
            line,
        } => {
            assert_eq!(message.to_string(), expected);
            assert_eq!(line, 88, "poison_error must use active statement source line");
        }
        other => panic!("expected OutOfMemory Exec, got {other:?}"),
    }
}
