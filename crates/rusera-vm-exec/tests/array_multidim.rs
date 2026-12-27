//! W25-L2 数组 2D/3D 末维扫描端到端冒烟：SUM/MAX/MINARRAY、STRJOIN 的
//! `elemIndices`/`ScanSlot` 语义（Kotlin `fn/VarMethods.kt:198-211,276-307,361-388`）。
//!
//! 系统布局：2D 非角色整数数组 `DA..DE`（[100,100]，layout_generated.rs:79）、
//! 3D `TA/TB`（[100,100,100]，:88）。调用方给全前导下标 + 末维占位 0，
//! exec sys 路径保留 `indices.dropLast()` 前缀、把扫描值写入最后一格（expr.rs eval_sum_array /
//! eval_int_array_extreme / eval_str_join）。夹具镜像 `tests/array_fold.rs`。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome, VarRef,
    YieldKind, EXPR_EQ, OP_RETURN,
};
use rusera_vm_store::VariableStore;
use rusera_vm_types::ErbError;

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

enum Arg {
    Str(&'static str),
    Int(i64),
}

/// `FN(<var>[<ref_indices>], <args...>)`；`expected_str=Some` 时程序内 EXPR_EQ 比较字符串返回 1/0，
/// 否则直接返回整数结果。
fn run_sys(
    store: VariableStore,
    fn_name: &str,
    var: &str,
    ref_indices: &[i64],
    args: &[Arg],
    expected_str: Option<&str>,
) -> Result<i64, String> {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let ref_exprs: Vec<_> = ref_indices.iter().map(|i| b.int_const(*i)).collect();
    let sys_rec = b.add_sys_ref(var, &ref_exprs);
    let var_expr = b.var_expr(VarRef::SysInt(sys_rec));
    let mut call_args = vec![var_expr];
    for a in args {
        match a {
            Arg::Str(s) => call_args.push(b.str_const(s)),
            Arg::Int(n) => call_args.push(b.int_const(*n)),
        }
    }
    let call = b.add_func_call(fn_name, &call_args);
    let ret = match expected_str {
        Some(want) => {
            let want_e = b.str_const(want);
            b.binary(EXPR_EQ, call, want_e)
        }
        None => call,
    };
    b.add_stmt(OP_RETURN, Site::Return { expr: ret });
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

/// DA[1,0..3] = 10/20/30；干扰项在别的前导行（DA[0,*]）与末维越界位（DA[1,9]）。
fn da_store() -> VariableStore {
    let mut s = VariableStore::new_system(3);
    write_int(&mut s, "DA", &[1, 0], 10);
    write_int(&mut s, "DA", &[1, 1], 20);
    write_int(&mut s, "DA", &[1, 2], 30);
    write_int(&mut s, "DA", &[0, 0], 999);
    write_int(&mut s, "DA", &[1, 9], 999);
    s
}

#[test]
fn dim2_last_dim_sum_max_min_and_join() {
    // SUMARRAY(DA[1,0], 0, 3)：固定前导维=1，扫末维 0..3 → 10+20+30=60。
    assert_eq!(
        run_sys(da_store(), "SUMARRAY", "DA", &[1, 0], &[Arg::Int(0), Arg::Int(3)], None).unwrap(),
        60
    );
    assert_eq!(
        run_sys(da_store(), "MAXARRAY", "DA", &[1, 0], &[Arg::Int(0), Arg::Int(3)], None).unwrap(),
        30
    );
    assert_eq!(
        run_sys(da_store(), "MINARRAY", "DA", &[1, 0], &[Arg::Int(0), Arg::Int(3)], None).unwrap(),
        10
    );
    // 子区间 [1,3) = 20+30=50。
    assert_eq!(
        run_sys(da_store(), "SUMARRAY", "DA", &[1, 0], &[Arg::Int(1), Arg::Int(3)], None).unwrap(),
        50
    );
    // STRJOIN 末维：var, delim, start, count。
    assert_eq!(
        run_sys(
            da_store(),
            "STRJOIN",
            "DA",
            &[1, 0],
            &[Arg::Str(","), Arg::Int(0), Arg::Int(3)],
            Some("10,20,30")
        )
        .unwrap(),
        1
    );
    assert_eq!(
        run_sys(
            da_store(),
            "STRJOIN",
            "DA",
            &[1, 0],
            &[Arg::Str(","), Arg::Int(1), Arg::Int(2)],
            Some("20,30")
        )
        .unwrap(),
        1
    );
    // 不匹配串 → 0（证明比较的是末维拼接而非干扰项）。
    assert_eq!(
        run_sys(
            da_store(),
            "STRJOIN",
            "DA",
            &[1, 0],
            &[Arg::Str(","), Arg::Int(0), Arg::Int(3)],
            Some("999,999,999")
        )
        .unwrap(),
        0
    );
}

/// TA[2,3,0..3] = 1/2/3；干扰项在别的第二前导维（TA[2,4,*]）与第一前导维（TA[1,3,*]）。
fn ta_store() -> VariableStore {
    let mut s = VariableStore::new_system(3);
    write_int(&mut s, "TA", &[2, 3, 0], 1);
    write_int(&mut s, "TA", &[2, 3, 1], 2);
    write_int(&mut s, "TA", &[2, 3, 2], 3);
    write_int(&mut s, "TA", &[2, 4, 0], 999);
    write_int(&mut s, "TA", &[1, 3, 0], 999);
    s
}

#[test]
fn dim3_last_dim_scan() {
    // SUMARRAY(TA[2,3,0], 0, 3)：固定前导 [2,3]，扫末维 → 6。
    assert_eq!(
        run_sys(ta_store(), "SUMARRAY", "TA", &[2, 3, 0], &[Arg::Int(0), Arg::Int(3)], None).unwrap(),
        6
    );
    assert_eq!(
        run_sys(ta_store(), "MAXARRAY", "TA", &[2, 3, 0], &[Arg::Int(0), Arg::Int(3)], None).unwrap(),
        3
    );
    assert_eq!(
        run_sys(ta_store(), "MINARRAY", "TA", &[2, 3, 0], &[Arg::Int(0), Arg::Int(3)], None).unwrap(),
        1
    );
}
