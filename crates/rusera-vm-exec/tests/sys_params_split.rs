//! W20-L2 B4/B7 定向单测（exec 侧）：
//! - B4 TARGET/PLAYER 系统角色形参：调用时刻经 `VarRef::SysInt` 记录写回系统 store，
//!   被调函数体经同一系统变量读回（Kotlin ProcessRuntime.kt:3861-3904 writeSystemParam）。
//! - B7 SPLIT 写系统字符串数组（内置 RESULTS）：`h_split` 的 `VarRef::SysStr` 臂逐元素
//!   写回 store（lower_stmt.rs SPLIT RESULTS 分支发射 `add_sys_ref("RESULTS",&[0])`）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallArgSpec, ExecConfig, FuncMeta, KernelExec, ParamSlot, ParamTarget, ProgramBuilder, Site,
    SplitRec, StepOutcome, VarRef, YieldKind, EXPR_EQ, OP_CALL_TYPED, OP_RETURN, OP_SPLIT,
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

fn return_int(out: &StepOutcome) -> i64 {
    match out.kind {
        YieldKind::Returned {
            has_value: true,
            int,
            ..
        } => int,
        ref k => panic!("expected Returned(int), got {k:?}"),
    }
}

fn int_spec(b: &mut ProgramBuilder, value: i64) -> u32 {
    let expr = b.int_const(value);
    b.add_call_arg_spec(CallArgSpec { expr, present: true })
}

fn call_typed(b: &mut ProgramBuilder, callee: u32, spec_start: u32, spec_len: u16, dst: u32) {
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped { callee, spec_start, spec_len, dst, ret_str: false },
    );
}

/// B4：TARGET 系统形参把实参 42 写进 store 的 TARGET[0]，CALLEE 读回返回。
#[test]
fn target_system_param_binds_to_sys_store() {
    let mut b = ProgramBuilder::new();
    let spec = int_spec(&mut b, 42);
    call_typed(&mut b, 1, spec, 1, 0);
    let main_ret = b.var_expr(VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: main_ret });

    // CALLEE：TARGET 形参槽 = SysInt 记录（名字 TARGET + 常量下标 0）；函数体读同一记录。
    let zero = b.int_const(0);
    let rec = b.add_sys_ref("TARGET", &[zero]);
    let read_back = b.var_expr(VarRef::SysInt(rec));
    b.add_stmt(OP_RETURN, Site::Return { expr: read_back });

    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 1;
    let m_callee = meta("CALLEE", 2, 3);
    b.add_func(m_main);
    b.add_func(m_callee);
    b.set_func_params(
        1,
        vec![ParamSlot {
            target: ParamTarget::Var(VarRef::SysInt(rec)),
            is_str: false,
            is_ref: false, ref_scalar: false,
        }],
    );
    b.set_func_param_defaults(1, vec![None]);

    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("TARGET bind");
    assert_eq!(return_int(&out), 42, "TARGET 系统形参应写回 store 并被读回");
}

/// B4：PLAYER 系统形参同理（CAN_COM702/EQUIP_COM712 族）。
#[test]
fn player_system_param_binds_to_sys_store() {
    let mut b = ProgramBuilder::new();
    let spec = int_spec(&mut b, 7);
    call_typed(&mut b, 1, spec, 1, 0);
    let main_ret = b.var_expr(VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: main_ret });

    let zero = b.int_const(0);
    let rec = b.add_sys_ref("PLAYER", &[zero]);
    let read_back = b.var_expr(VarRef::SysInt(rec));
    b.add_stmt(OP_RETURN, Site::Return { expr: read_back });

    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 1;
    let m_callee = meta("CALLEE", 2, 3);
    b.add_func(m_main);
    b.add_func(m_callee);
    b.set_func_params(
        1,
        vec![ParamSlot {
            target: ParamTarget::Var(VarRef::SysInt(rec)),
            is_str: false,
            is_ref: false, ref_scalar: false,
        }],
    );
    b.set_func_param_defaults(1, vec![None]);

    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("PLAYER bind");
    assert_eq!(return_int(&out), 7, "PLAYER 系统形参应写回 store 并被读回");
}

/// B7：SPLIT 写入系统字符串数组 RESULTS：`a,b,c` 按逗号切 3 段，RESULTS[1] == "b"。
#[test]
fn split_sys_str_results_writes_elements() {
    let mut b = ProgramBuilder::new();
    let target = b.str_const("a,b,c");
    let sep = b.str_const(",");
    let zero = b.int_const(0);
    let dst_rec = b.add_sys_ref("RESULTS", &[zero]);
    let num_slot = VarRef::LocalInt(0);
    let rec = b.add_split_rec(SplitRec {
        target,
        split: sep,
        num_kind: num_slot.kind(),
        num_index: num_slot.index(),
        dst_kind: VarRef::SysStr(dst_rec).kind(),
        dst_index: dst_rec,
        cap: u32::MAX,
    });
    b.add_stmt(OP_SPLIT, Site::Split { rec });

    // 读 RESULTS[1] 与 "b" 比较，相等返回 1。
    let one = b.int_const(1);
    let read_rec = b.add_sys_ref("RESULTS", &[one]);
    let got = b.var_expr(VarRef::SysStr(read_rec));
    let want = b.str_const("b");
    let eq = b.binary(EXPR_EQ, got, want);
    b.add_stmt(OP_RETURN, Site::Return { expr: eq });

    let mut m_main = meta("MAIN", 0, 2);
    m_main.local_int = 1;
    b.add_func(m_main);

    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("SPLIT SysStr");
    assert_eq!(return_int(&out), 1, "SPLIT 应逐元素写入 RESULTS，RESULTS[1]=\"b\"");
}
