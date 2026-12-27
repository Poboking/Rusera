//! SP_SET_ARRAY（`Site::SetArray`）批量赋值定向单测。
//!
//! 语义锚：
//! - Kotlin `StatementExecutor.kt:1704-1731`（flat）/ `:5068-5094`（tree）：
//!   `SET X, a, b, ...` 整型走 `constIntList`（全常量时）或逐项 `intValueOfOpt`，
//!   随后 `ctx.variables.setValues(name, idx, vals)`。
//! - Kotlin `VariableStore.kt` 的 `setValues`：`lastDim = indices.size - 1; start = indices[lastDim]`，
//!   第 i 项写入下标 `lastDim = start + i`（最后一维递增）；越界/越行报错。
//! - C# 浮点右值给整型变量：`(long)fValue` 截断（`Term.cs:117-120`；见 Kotlin
//!   `ArgBuilders.kt` SP_SET_ARRAY 注释），本测试用常量列表与串数组覆盖主路径。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, ProgramBuilder, SetArrayRec, Site,
    StepOutcome, VarRef, YieldKind, NO_EXPR, OP_ASSIGN, OP_RETURN, VAR_GLOBAL_INT,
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

fn build_main<F: FnOnce(&mut ProgramBuilder)>(fill: F) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(4, 2);
    fill(&mut b);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
}

fn run(img: FlatImage) -> (KernelExec, Result<StepOutcome, CallError>) {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0);
    (exec, out)
}

fn assert_returned(out: &Result<StepOutcome, CallError>) {
    match out {
        Ok(StepOutcome { kind: YieldKind::Returned { .. }, .. }) => {}
        other => panic!("expected Returned, got {other:?}"),
    }
}

#[test]
fn set_array_int_const_list_writes_row_from_start() {
    // 锚：Kotlin StatementExecutor.kt:1704-1731（constIntList 路径）+
    // VariableStore.setValues（lastDim=start+i）。
    // 全局整型数组槽 [0,3)：本测试直接给 3 个槽；`room = 3` 模拟 2-D 末维整行。
    let img = build_main(|b| {
        let e0 = b.int_const(7);
        let e1 = b.int_const(-2);
        let e2 = b.int_const(42);
        let vs = b.set_array_val_count();
        for e in [e0, e1, e2] {
            b.push_set_array_val(e);
        }
        let rec = b.add_set_array_rec(SetArrayRec {
            dst: VarRef::GlobalInt(0),
            room: 3,
            val_start: vs,
            val_len: 3,
        });
        b.add_stmt(OP_ASSIGN, Site::SetArray { rec });
    });
    let (exec, out) = run(img);
    assert_returned(&out);
    assert_eq!(exec.global_int(0), Some(7));
    assert_eq!(exec.global_int(1), Some(-2));
    assert_eq!(exec.global_int(2), Some(42));
}

#[test]
fn set_array_int_expr_terms_evaluate_in_order() {
    // 非 constIntList：逐项表达式求值（`Value::Int`）。
    let img = build_main(|b| {
        let e0 = b.var_expr(VarRef::GlobalInt(0));
        let e1 = b.var_expr(VarRef::GlobalInt(1));
        let vs = b.set_array_val_count();
        b.push_set_array_val(e0);
        b.push_set_array_val(e1);
        let rec = b.add_set_array_rec(SetArrayRec {
            dst: VarRef::GlobalInt(0),
            room: 2,
            val_start: vs,
            val_len: 2,
        });
        b.add_stmt(OP_ASSIGN, Site::SetArray { rec });
    });
    let (exec, out) = run(img);
    assert_returned(&out);
    // 先求值后写入：e0=G0=0, e1=G1=0（Kotlin 先算 vals 再 setValues）。
    assert_eq!(exec.global_int(0), Some(0));
    assert_eq!(exec.global_int(1), Some(0));
}

#[test]
fn set_array_str_const_list_writes_strings() {
    // 锚：Kotlin setValues(str)：逐项 `writeStr`，lastDim 递增。
    let img = build_main(|b| {
        let e0 = b.str_const("ab");
        let e1 = b.str_const("cd");
        let vs = b.set_array_val_count();
        b.push_set_array_val(e0);
        b.push_set_array_val(e1);
        let rec = b.add_set_array_rec(SetArrayRec {
            dst: VarRef::GlobalStr(0),
            room: 2,
            val_start: vs,
            val_len: 2,
        });
        b.add_stmt(OP_ASSIGN, Site::SetArray { rec });
    });
    let (exec, out) = run(img);
    assert_returned(&out);
    assert_eq!(exec.global_str(0), Some(rusera_vm_types::ErbStr::from_str("ab")));
    assert_eq!(exec.global_str(1), Some(rusera_vm_types::ErbStr::from_str("cd")));
}

#[test]
fn set_array_over_row_room_rejects_without_partial_write() {
    // 锚：Kotlin `setValues` 的越界校验（`checkFlat`/`checkElement`）：第 3 项越过末维
    // 一行 `room=2` → 报错，且前两项不应已落盘（本实现先验容量再写）。
    let img = build_main(|b| {
        let vs = b.set_array_val_count();
        for v in [1i64, 2, 3] {
            let e = b.int_const(v);
            b.push_set_array_val(e);
        }
        let rec = b.add_set_array_rec(SetArrayRec {
            dst: VarRef::GlobalInt(0),
            room: 2,
            val_start: vs,
            val_len: 3,
        });
        b.add_stmt(OP_ASSIGN, Site::SetArray { rec });
    });
    let (exec, out) = run(img);
    match out {
        Err(CallError::Erb(_)) => {}
        other => panic!("expected ErbError, got {other:?}"),
    }
    assert_eq!(exec.global_int(0), Some(0));
    assert_eq!(exec.global_int(1), Some(0));
    assert_eq!(exec.global_int(2), Some(0));
}

#[test]
fn set_array_dyn_int_writes_contiguous_from_runtime_index() {
    // 锚：Kotlin setValues lastDim=start+i（StatementExecutor.kt:1704-1731）。
    // 动态下标 `ARR[1]`（1-D 长度 4）解析到全局槽 1；运行期 room=4-1=3，写 2 值落槽 1/2。
    let img = build_main(|b| {
        let idx = b.int_const(1);
        let dyn_rec = b.add_dyn_var_ref(VAR_GLOBAL_INT, 0, &[4], &[idx]);
        let e0 = b.int_const(7);
        let e1 = b.int_const(42);
        let vs = b.set_array_val_count();
        b.push_set_array_val(e0);
        b.push_set_array_val(e1);
        let rec = b.add_set_array_rec(SetArrayRec {
            dst: VarRef::DynInt(dyn_rec),
            room: 1, // 适配器对动态目标保守置 1；运行期由末维坐标覆盖为 3。
            val_start: vs,
            val_len: 2,
        });
        b.add_stmt(OP_ASSIGN, Site::SetArray { rec });
    });
    let (exec, out) = run(img);
    assert_returned(&out);
    assert_eq!(exec.global_int(0), Some(0));
    assert_eq!(exec.global_int(1), Some(7));
    assert_eq!(exec.global_int(2), Some(42));
    assert_eq!(exec.global_int(3), Some(0));
}

#[test]
fn set_array_dyn_int_over_runtime_room_rejects_without_partial_write() {
    // 动态下标 `ARR[3]`（长度 4）运行期 room=1；2 个右值越末维 → 报错且不写任何槽。
    let img = build_main(|b| {
        let idx = b.int_const(3);
        let dyn_rec = b.add_dyn_var_ref(VAR_GLOBAL_INT, 0, &[4], &[idx]);
        let vs = b.set_array_val_count();
        for v in [1i64, 2] {
            let e = b.int_const(v);
            b.push_set_array_val(e);
        }
        let rec = b.add_set_array_rec(SetArrayRec {
            dst: VarRef::DynInt(dyn_rec),
            room: 1,
            val_start: vs,
            val_len: 2,
        });
        b.add_stmt(OP_ASSIGN, Site::SetArray { rec });
    });
    let (exec, out) = run(img);
    match out {
        Err(CallError::Erb(_)) => {}
        other => panic!("expected ErbError, got {other:?}"),
    }
    assert_eq!(exec.global_int(0), Some(0));
    assert_eq!(exec.global_int(1), Some(0));
    assert_eq!(exec.global_int(2), Some(0));
    assert_eq!(exec.global_int(3), Some(0));
}
