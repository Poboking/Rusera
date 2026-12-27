//! [W21-L5] 静态私有 FLOAT → 进程级 REAL 全局槽（镜像 W17 `globals_real`）定向用例。
//!
//! 真实 erbc.v1（261116）全量 meta 实测静态私有 FLOAT = 0 条（仅 2 条非静态帧 FLOAT，
//! 已由 `locals_float` 帧桶支持），故本测试用合成镜像验证机制本身：
//! `VarRef::GlobalReal` 读走 `EXPR_GLOBAL_REAL`/`read_global_real`，写走
//! `write_global_real`，槽位挂在 `KernelExec.globals_real` 进程桶（不随函数帧销毁）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{ExecConfig, FuncMeta, KernelExec, ProgramBuilder, Site, VarRef, OP_ASSIGN, OP_RETURN};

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

#[test]
fn static_real_slot_is_process_wide_and_converts_int() {
    let mut b = ProgramBuilder::new();
    b.globals_real(2);

    // MAIN: GlobalReal(0) = 42（Int→Real 隐式转换）；GlobalReal(1) = GlobalReal(0)（读拷贝）。
    let c42 = b.int_const(42);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalReal(0),
            expr: c42,
        },
    );
    let r0 = b.var_expr(VarRef::GlobalReal(0));
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalReal(1),
            expr: r0,
        },
    );
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });
    b.add_func(meta("MAIN", 0, 3));

    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    exec.call_function("MAIN", 1000, 0).expect("static real roundtrip");

    // 进程级桶：两槽都在调用返回后保留（非帧局部），且 Int 已转 f64。
    assert_eq!(exec.global_real(0), Some(42.0));
    assert_eq!(exec.global_real(1), Some(42.0));

    // 再次调用同一函数（模拟跨调用持久）：槽位仍在，写覆盖生效。
    exec.call_function("MAIN", 1000, 0).expect("second call");
    assert_eq!(exec.global_real(0), Some(42.0));
    assert_eq!(exec.global_real(1), Some(42.0));
}

#[test]
fn global_real_out_of_range_faults() {
    let mut b = ProgramBuilder::new();
    b.globals_real(1); // 仅 1 槽（下标 0）
    let c1 = b.int_const(1);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalReal(3), // 越界
            expr: c1,
        },
    );
    let z = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: z });
    b.add_func(meta("MAIN", 0, 2));

    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let err = exec
        .call_function("MAIN", 1000, 0)
        .expect_err("out-of-range REAL slot must fault");
    let msg = match err.erb() {
        Some(rusera_vm_types::ErbError::Exec { message, .. }) => message.to_string(),
        other => format!("{other:?}"),
    };
    assert!(msg.contains("real variable index out of range"), "unexpected: {msg}");
}
