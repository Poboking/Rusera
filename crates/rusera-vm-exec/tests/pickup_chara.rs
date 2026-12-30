//! PICKUPCHARA 语句层范围校验与 MASTER/ASSI/TARGET 豁免（C# Process.ScriptProc.cs:284；
//! Kotlin StatementExecutor / VariableStore.isSystemVarCode）。同时验证 store O(n) 去重/换位
//! 路径在 exec 语句上端到端一致。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FuncMeta, KernelExec, ProgramBuilder, Site, VarRef, EXPR_ADD, NO_EXPR,
    OP_RETURN, OP_W21_L4, W21L4Site,
};
use rusera_vm_store::VariableStore;
use rusera_vm_types::ErbError;

fn meta() -> FuncMeta {
    FuncMeta {
        name: "MAIN".to_string(),
        entry: 0,
        end: 2,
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

enum Arg {
    Int(i64),
    SysInt(&'static str),
    SysIntPlusZero(&'static str),
}

fn run_pickup(args: &[Arg], setup: impl FnOnce(&mut VariableStore)) -> Result<KernelExec<impl rusera_vm_exec::FlatStmtSource>, String> {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let mut exprs = Vec::new();
    for arg in args {
        match arg {
            Arg::Int(v) => exprs.push(b.int_const(*v)),
            Arg::SysInt(name) => {
                let zero = b.int_const(0);
                let rec = b.add_sys_ref(name, &[zero]);
                exprs.push(b.var_expr(VarRef::SysInt(rec)));
            }
            Arg::SysIntPlusZero(name) => {
                let zero_idx = b.int_const(0);
                let rec = b.add_sys_ref(name, &[zero_idx]);
                let read = b.var_expr(VarRef::SysInt(rec));
                let zero = b.int_const(0);
                exprs.push(b.binary(EXPR_ADD, read, zero));
            }
        }
    }
    let args_start = b.push_w21l4_args(&exprs);
    let site = Site::W21L4(Box::new(W21L4Site {
        kind: 4,
        a: NO_EXPR,
        b: NO_EXPR,
        c: NO_EXPR,
        d: 0,
        dst: VarRef::GlobalInt(0),
        num_dst: u32::MAX,
        args_start,
        arg_count: exprs.len() as u8,
    }));
    b.add_stmt(OP_W21_L4, site);
    let zero = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });
    b.add_func(meta());

    let img = b.finish().expect("valid image");
    let mut store = VariableStore::new_system(4);
    store.set_active_chara_count(4).unwrap();
    setup(&mut store);
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_system_store(store);
    match exec.call_function("MAIN", 100, 0) {
        Ok(_) => Ok(exec),
        Err(err) => Err(code_message(&err)),
    }
}

fn code_message(err: &CallError) -> String {
    match err.erb() {
        Some(ErbError::Code { message, .. }) => message.to_string(),
        other => panic!("expected ErbError::Code, got {other:?}"),
    }
}

fn noop(_: &mut VariableStore) {}

#[test]
fn pickup_rejects_negative_and_out_of_range_non_exempt_args_with_argument_number() {
    let err = run_pickup(&[Arg::Int(1), Arg::Int(-1)], noop).err().unwrap();
    assert!(err.contains("命令PICKUPCHARA的第2个参数的值(-1)超过角色列表的范围"), "{err}");
    let err = run_pickup(&[Arg::Int(4)], noop).err().unwrap();
    assert!(err.contains("命令PICKUPCHARA的第1个参数的值(4)超过角色列表的范围"), "{err}");
    let err = run_pickup(&[Arg::Int(1), Arg::Int(5)], noop).err().unwrap();
    assert!(err.contains("命令PICKUPCHARA的第2个参数的值(5)超过角色列表的范围"), "{err}");
}

#[test]
fn pickup_exempts_direct_system_pointer_var_reads_only() {
    // TARGET=-1 本身不合法范围，但作为直接系统变量引用按 Identifier.Code 豁免并跳过负数项。
    let exec = run_pickup(&[Arg::SysInt("TARGET")], |s| {
        s.write_int("TARGET", &[0], -1).unwrap();
    })
    .unwrap_or_else(|e| panic!("exempt TARGET=-1 must not error: {e}"));
    assert_eq!(exec.system_store().active_chara_count(), 0);

    // TARGET=1 选中一个角色：换到槽 0，指针重绑到 0，尾段降序删除后 active=1。
    let exec = run_pickup(&[Arg::SysInt("TARGET")], |s| {
        s.write_int("TARGET", &[0], 1).unwrap();
    })
    .unwrap();
    assert_eq!(exec.system_store().active_chara_count(), 1);
    assert_eq!(exec.system_store().read_int("TARGET", &[0]).unwrap(), 0);

    // 加了运算的表达式不是直接变量引用，不豁免负值。
    let err = run_pickup(&[Arg::SysIntPlusZero("TARGET")], |s| {
        s.write_int("TARGET", &[0], -1).unwrap();
    })
    .err()
    .unwrap();
    assert!(err.contains("命令PICKUPCHARA的第1个参数的值(-1)超过角色列表的范围"), "{err}");
}