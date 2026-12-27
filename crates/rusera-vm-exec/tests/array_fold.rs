//! W25-L2 数组区间折叠端到端冒烟：MAXARRAY/MINARRAY（非角色）+ SUMCARRAY/MAXCARRAY/MINCARRAY（角色）。
//!
//! 语义锚：Kotlin `fn/VarMethods.kt`
//! - MAXARRAY/MINARRAY：`:208-211` 注册、`:420-463` `rangeFold(initial=null)`；
//! - SUMCARRAY/MAXCARRAY/MINCARRAY：`:203/209/211` 注册、`:466-500` `charaRangeFold`。
//! 经编译表达式活分派（`expr.rs::eval_func_call` → `eval_int_array_extreme` / `eval_chara_int_fold`），
//! 夹具镜像 `tests/cmatch_reset.rs`（ProgramBuilder + VariableStore + KernelExec）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome, VarRef,
    YieldKind, EXPR_EQ, NO_EXPR, OP_ASSIGN, OP_RETURN,
};
use rusera_vm_store::{VarType, VariableStore};
use rusera_vm_types::{ErbError, ErbStr};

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
        ref k => panic!("expected Returned int, got {k:?}"),
    }
}

fn code_message(e: &CallError) -> String {
    match e.erb() {
        Some(ErbError::Code { message, .. }) => message.to_string(),
        other => panic!("expected ErbError::Code, got {other:?}"),
    }
}

fn write_int(store: &mut VariableStore, name: &str, idx: &[i64], value: i64) {
    let id = store.def_id(name).unwrap_or_else(|| panic!("missing system def {name}"));
    store.write_int_def(id, idx, value).expect("write int def");
}

/// 3 个激活角色，TALENT 角色二维 [角色位, 分量0] = 5/5/7。
fn talent_store() -> VariableStore {
    let mut store = VariableStore::new_system(3);
    for _ in 0..3 {
        store.add_chara_slot().expect("activate chara slot");
    }
    write_int(&mut store, "TALENT", &[0, 0], 5);
    write_int(&mut store, "TALENT", &[1, 0], 5);
    write_int(&mut store, "TALENT", &[2, 0], 7);
    store
}

/// FLAG 非角色整数一维数组（layout_generated.rs:281）= [3,1,4,1]。
fn flag_store() -> VariableStore {
    let mut store = VariableStore::new_system(3);
    for (i, v) in [3i64, 1, 4, 1].into_iter().enumerate() {
        write_int(&mut store, "FLAG", &[i as i64], v);
    }
    store
}

/// 构造 `FN(<var>[<ref_indices>], <start>, <end>)` 并在最小 MAIN 中执行，返回 RESULT 整数。
fn run_fold(
    store: VariableStore,
    fn_name: &str,
    var: &str,
    ref_indices: &[i64],
    start: i64,
    end: i64,
) -> Result<i64, String> {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let zero = b.int_const(0);
    let ref_exprs: Vec<_> = ref_indices.iter().map(|_| zero).collect();
    let sys_rec = b.add_sys_ref(var, &ref_exprs);
    let var_expr = b.var_expr(VarRef::SysInt(sys_rec));
    let start_expr = b.int_const(start);
    let end_expr = b.int_const(end);
    let call = b.add_func_call(fn_name, &[var_expr, start_expr, end_expr]);
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: call,
        },
    );
    let g0 = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g0 });
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_system_store(store);
    match exec.call_function("MAIN", 100, 0) {
        Ok(out) => Ok(return_int(&out)),
        Err(e) => Err(code_message(&e)),
    }
}

#[test]
fn chara_folds_sum_max_min_over_talent() {
    // SUMCARRAY：[0,3)=17、[1,3)=12、空区间 0。
    assert_eq!(run_fold(talent_store(), "SUMCARRAY", "TALENT", &[0, 0], 0, 3).unwrap(), 17);
    assert_eq!(run_fold(talent_store(), "SUMCARRAY", "TALENT", &[0, 0], 1, 3).unwrap(), 12);
    assert_eq!(run_fold(talent_store(), "SUMCARRAY", "TALENT", &[0, 0], 0, 0).unwrap(), 0);
    // MAXCARRAY：全区间 7、[0,2)=5、[2,3)=7。
    assert_eq!(run_fold(talent_store(), "MAXCARRAY", "TALENT", &[0, 0], 0, 3).unwrap(), 7);
    assert_eq!(run_fold(talent_store(), "MAXCARRAY", "TALENT", &[0, 0], 0, 2).unwrap(), 5);
    assert_eq!(run_fold(talent_store(), "MAXCARRAY", "TALENT", &[0, 0], 2, 3).unwrap(), 7);
    // MINCARRAY：全区间 5、[2,3)=7、[0,2)=5。
    assert_eq!(run_fold(talent_store(), "MINCARRAY", "TALENT", &[0, 0], 0, 3).unwrap(), 5);
    assert_eq!(run_fold(talent_store(), "MINCARRAY", "TALENT", &[0, 0], 2, 3).unwrap(), 7);
    assert_eq!(run_fold(talent_store(), "MINCARRAY", "TALENT", &[0, 0], 0, 2).unwrap(), 5);

    // 角色区间越界文案（对齐 eval_cmatch 同形校验，VarMethods.kt:480-482）。
    let err = run_fold(talent_store(), "SUMCARRAY", "TALENT", &[0, 0], 3, 3).unwrap_err();
    assert_eq!(err, "函数 SUMCARRAY 的角色范围无效（3,3，角色数 3）");
}

#[test]
fn nonchara_extremes_over_flag() {
    // MAXARRAY：全区间 4、[1,4)=4、[2,3)=4。
    assert_eq!(run_fold(flag_store(), "MAXARRAY", "FLAG", &[0], 0, 4).unwrap(), 4);
    assert_eq!(run_fold(flag_store(), "MAXARRAY", "FLAG", &[0], 1, 4).unwrap(), 4);
    assert_eq!(run_fold(flag_store(), "MAXARRAY", "FLAG", &[0], 2, 3).unwrap(), 4);
    // MINARRAY：全区间 1、[1,4)=1、[2,4)=1。
    assert_eq!(run_fold(flag_store(), "MINARRAY", "FLAG", &[0], 0, 4).unwrap(), 1);
    assert_eq!(run_fold(flag_store(), "MINARRAY", "FLAG", &[0], 1, 4).unwrap(), 1);
    assert_eq!(run_fold(flag_store(), "MINARRAY", "FLAG", &[0], 2, 4).unwrap(), 1);

    // 端点越界（start > len）报第 2 参范围错误。
    let err = run_fold(flag_store(), "MAXARRAY", "FLAG", &[0], 99999, 99999).unwrap_err();
    assert!(err.contains("超出数组范围"), "got: {err}");
}

/// 通用整数实参 runner：`FN(<var>[<ref_indices>], <args...>)`，args 按序为 var 之后的整数常量。
fn run_call_int(
    store: VariableStore,
    fn_name: &str,
    var: &str,
    ref_indices: &[i64],
    args: &[i64],
) -> Result<i64, String> {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let zero = b.int_const(0);
    let ref_exprs: Vec<_> = ref_indices.iter().map(|_| zero).collect();
    let sys_rec = b.add_sys_ref(var, &ref_exprs);
    let var_expr = b.var_expr(VarRef::SysInt(sys_rec));
    let mut call_args = vec![var_expr];
    for a in args {
        call_args.push(b.int_const(*a));
    }
    let call = b.add_func_call(fn_name, &call_args);
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: call,
        },
    );
    let g0 = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g0 });
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_system_store(store);
    match exec.call_function("MAIN", 100, 0) {
        Ok(out) => Ok(return_int(&out)),
        Err(e) => Err(code_message(&e)),
    }
}

#[test]
fn match_counts_nonchara_int_array() {
    // FLAG=[3,1,4,1]；MATCH(var, target, start, end)。
    assert_eq!(run_call_int(flag_store(), "MATCH", "FLAG", &[0], &[1, 0, 4]).unwrap(), 2);
    assert_eq!(run_call_int(flag_store(), "MATCH", "FLAG", &[0], &[4, 0, 4]).unwrap(), 1);
    assert_eq!(run_call_int(flag_store(), "MATCH", "FLAG", &[0], &[1, 1, 4]).unwrap(), 2);
    assert_eq!(run_call_int(flag_store(), "MATCH", "FLAG", &[0], &[9, 0, 4]).unwrap(), 0);
}

#[test]
fn match_rejects_zero_rank_system_integer_without_underflow() {
    let probe = flag_store();
    let scalar = probe
        .layout_dump()
        .into_iter()
        .find_map(|(id, name, ..)| {
            let def = probe.def_by_id(id)?;
            (def.rank == 0 && def.typ == VarType::Int && !def.storage.is_chara()).then_some(name)
        })
        .expect("fixture must expose a scalar system integer");
    let err = run_call_int(flag_store(), "MATCH", &scalar, &[], &[1])
        .expect_err("scalar system int is not a MATCH array");
    assert!(err.contains("不是非角色数组变量"), "{err}");
}

#[test]
fn inrange_count_right_open_and_chara() {
    // INRANGEARRAY(var, lo, hi, start, end) 右开 [lo,hi)：FLAG=[3,1,4,1]。
    assert_eq!(run_call_int(flag_store(), "INRANGEARRAY", "FLAG", &[0], &[1, 4, 0, 4]).unwrap(), 3); // 3,1,1（4 排除）
    assert_eq!(run_call_int(flag_store(), "INRANGEARRAY", "FLAG", &[0], &[1, 5, 0, 4]).unwrap(), 4);
    assert_eq!(run_call_int(flag_store(), "INRANGEARRAY", "FLAG", &[0], &[1, 5, 1, 4]).unwrap(), 3); // [1,4,1]
    // INRANGECARRAY 角色支：TALENT=[5,5,7]，[5,7) 命中 5,5（7 排除）。
    assert_eq!(run_call_int(talent_store(), "INRANGECARRAY", "TALENT", &[0, 0], &[5, 7, 0, 3]).unwrap(), 2);
    assert_eq!(run_call_int(talent_store(), "INRANGECARRAY", "TALENT", &[0, 0], &[5, 8, 0, 3]).unwrap(), 3);
    let err = run_call_int(talent_store(), "INRANGECARRAY", "TALENT", &[0, 0], &[5, 8, 3, 3]).unwrap_err();
    assert_eq!(err, "函数 INRANGECARRAY 的角色范围无效（3,3，角色数 3）");
}

/// 构造 `STRJOIN(<var>[<ref>], <delim>, <start>, <count>)`，程序内与 `expected` 做字符串相等比较，
/// 返回 1（相等）/0（不等）；调用期错误返回 Err 文案。
fn run_strjoin(
    store: VariableStore,
    var: &str,
    ref_indices: &[i64],
    delim: &str,
    start: i64,
    count: i64,
    expected: &str,
) -> Result<i64, String> {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let zero = b.int_const(0);
    let ref_exprs: Vec<_> = ref_indices.iter().map(|_| zero).collect();
    let sys_rec = b.add_sys_ref(var, &ref_exprs);
    let var_expr = b.var_expr(VarRef::SysInt(sys_rec));
    let delim_e = b.str_const(delim);
    let start_e = b.int_const(start);
    let count_e = b.int_const(count);
    let call = b.add_func_call("STRJOIN", &[var_expr, delim_e, start_e, count_e]);
    let want = b.str_const(expected);
    let eq = b.binary(EXPR_EQ, call, want);
    b.add_stmt(OP_RETURN, Site::Return { expr: eq });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_system_store(store);
    match exec.call_function("MAIN", 100, 0) {
        Ok(out) => Ok(return_int(&out)),
        Err(e) => Err(code_message(&e)),
    }
}

#[test]
fn strjoin_int_array_subrange_empty_and_errors() {
    // FLAG=[3,1,4,1]；STRJOIN(var, delim, start, count)。
    assert_eq!(run_strjoin(flag_store(), "FLAG", &[0], ",", 0, 4, "3,1,4,1").unwrap(), 1);
    assert_eq!(run_strjoin(flag_store(), "FLAG", &[0], "-", 1, 3, "1-4-1").unwrap(), 1); // [1,4,1]
    assert_eq!(run_strjoin(flag_store(), "FLAG", &[0], ",", 0, 0, "").unwrap(), 1); // 空区间
    assert_eq!(run_strjoin(flag_store(), "FLAG", &[0], ",", 4, 0, "").unwrap(), 1); // start==len,count==0 合法
    assert_eq!(run_strjoin(flag_store(), "FLAG", &[0], ",", 0, 4, "3,1,4").unwrap(), 0); // 不匹配
    // count 为负 → 第 4 参负数（Kotlin VarMethods.kt:287）。
    let err = run_strjoin(flag_store(), "FLAG", &[0], ",", 0, -1, "").unwrap_err();
    assert!(err.contains("第 4 个参数 -1 为负数"), "got: {err}");
    // end=start+count 超声明维长度 → 区间错误（Kotlin VarMethods.kt:294-295；def.dims 为声明容量）。
    let err = run_strjoin(flag_store(), "FLAG", &[0], ",", 0, 99999, "").unwrap_err();
    assert!(err.contains("越界"), "got: {err}");
}
