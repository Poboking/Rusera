//! W22-L2 定向回归：FINDELEMENT / FINDLASTELEMENT 的**系统变量引用**首参分派。
//!
//! 真实 suite step37 阻塞：`FINDELEMENT(TARGET, 0)`（TARGET 为本语料 rank1 GInt1[1000]，
//! 见 `system_layout_golden.tsv`）。W14 的 `resolve_scan_array` 只覆盖
//! LOCAL/ARG/GLOBAL/DYN，缺 EXPR_SYS_INT/STR(49/50)，fallback 抛
//! 「函数 FINDELEMENT 的第 1 个参数必须是变量引用」。本测试覆盖编译表达式入口
//! （`expr.rs` `eval_find_element` → `find_chara.rs` `eval_find_element_sys_compiled`）。
//!
//! 语义锚：
//! - C# `FunctionMethodCreator.cs:4906-4980`（首参 VariableTerm 引用、start/end/exact、
//!   int/正则两重载）、`VariableEvaluator.cs:559-635`（start>=end 直接 -1、扫描源
//!   `GetArray()`、正/反向、exact 最左命中覆盖整串）；
//! - Kotlin `VarMethods.kt:592-645`（`refVar` 首参、start=arg2?:0、end=arg3?:len、
//!   exact=arg4、`elem=own.copyOf(own.size-1)` 替换**最后一个**下标、区间校验、
//!   `ScanSlot(elem,chara=false)`、str 正则）。
//!
//! 首参必须是系统变量引用（`add_sys_ref` 构造 EXPR_SYS_INT/STR），扫描替换末下标，
//! 绝不把首参当值求值。AST 入口（`getvar.rs` `eval_find_element_ast`）由编译与
//! suite 共同保证同构。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    ExecConfig, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome, VarRef, YieldKind,
    OP_ASSIGN, OP_RETURN,
};
use rusera_vm_store::VariableStore;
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
        YieldKind::Returned { has_value: true, int, .. } => int,
        ref k => panic!("expected Returned int, got {k:?}"),
    }
}

fn code_message(e: &rusera_vm_exec::CallError) -> String {
    match e.erb() {
        Some(ErbError::Code { message, .. }) => message.to_string(),
        other => panic!("expected ErbError::Code, got {other:?}"),
    }
}

fn write_int(store: &mut VariableStore, name: &str, idx: &[i64], value: i64) {
    let id = store.def_id(name).unwrap_or_else(|| panic!("missing system def {name}"));
    store.write_int_def(id, idx, value).expect("write int def");
}

fn write_str(store: &mut VariableStore, name: &str, idx: &[i64], value: &str) {
    let id = store.def_id(name).unwrap_or_else(|| panic!("missing system def {name}"));
    store
        .write_str_def(id, idx, &ErbStr::from_str(value))
        .expect("write str def");
}

enum Arg<'a> {
    Int(i64),
    Str(&'a str),
    Raw(&'a [u16]),
}

/// 构造 `FINDELEMENT(<sysvar>[<ref_idx>], <args...>)` 并在最小 MAIN 中执行。
fn run_find(
    store: VariableStore,
    name: &str,
    var: &str,
    is_str: bool,
    ref_idx: &[i64],
    args: &[Arg<'_>],
) -> Result<i64, String> {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let ref_exprs: Vec<_> = ref_idx.iter().map(|v| b.int_const(*v)).collect();
    let sys_rec = b.add_sys_ref(var, &ref_exprs);
    let var_expr = if is_str {
        b.var_expr(VarRef::SysStr(sys_rec))
    } else {
        b.var_expr(VarRef::SysInt(sys_rec))
    };
    let mut argv = vec![var_expr];
    for a in args {
        argv.push(match a {
            Arg::Int(v) => b.int_const(*v),
            Arg::Str(s) => b.str_const(s),
            Arg::Raw(units) => {
                let sid = b.push_string_units(units);
                b.expr_str_ids.push(sid);
                let idx = (b.expr_str_ids.len() - 1) as u32;
                b.add_expr(rusera_vm_exec::EXPR_STR, idx, 0)
            }
        });
    }
    let call = b.add_func_call(name, &argv);
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign { dst: VarRef::GlobalInt(0), expr: call },
    );
    let g0 = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g0 });
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    exec.set_system_store(store);
    match exec.call_function("MAIN", 100, 0) {
        Ok(out) => Ok(return_int(&out)),
        Err(e) => Err(code_message(&e)),
    }
}

/// TARGET 为 rank1 GInt1[1000]；仅置 1、3 槽为 7，其余零初始化。
fn target_store() -> VariableStore {
    let mut store = VariableStore::new_system(3);
    write_int(&mut store, "TARGET", &[1], 7);
    write_int(&mut store, "TARGET", &[3], 7);
    store
}

#[test]
fn find_element_sys_int_forward_last_miss_refaware_range() {
    // 正向首命中：槽 1。
    assert_eq!(run_find(target_store(), "FINDELEMENT", "TARGET", false, &[], &[Arg::Int(7)]).unwrap(), 1);
    // FINDLASTELEMENT 反向末命中（子区间 [0,4)）：槽 3。
    assert_eq!(
        run_find(target_store(), "FINDLASTELEMENT", "TARGET", false, &[], &[Arg::Int(7), Arg::Int(0), Arg::Int(4)]).unwrap(),
        3
    );
    // 未命中 → -1。
    assert_eq!(run_find(target_store(), "FINDELEMENT", "TARGET", false, &[], &[Arg::Int(99)]).unwrap(), -1);
    // ref-aware：首参自带下标常量 99 不被当值求值/当基址，扫描替换末下标，仍命中槽 1。
    assert_eq!(
        run_find(target_store(), "FINDELEMENT", "TARGET", false, &[99], &[Arg::Int(7)]).unwrap(),
        1
    );
    // 空区间 start>=end → -1（C# VariableEvaluator.cs:561-564 先于扫描）。
    assert_eq!(
        run_find(target_store(), "FINDELEMENT", "TARGET", false, &[], &[Arg::Int(7), Arg::Int(2), Arg::Int(2)]).unwrap(),
        -1
    );
    // end==len(1000) 合法（闭区间右端）。
    assert_eq!(
        run_find(target_store(), "FINDELEMENT", "TARGET", false, &[], &[Arg::Int(7), Arg::Int(0), Arg::Int(1000)]).unwrap(),
        1
    );
    // 第 3 参 start 越界 → 官方数组范围文案。
    let err_start = run_find(
        target_store(),
        "FINDELEMENT",
        "TARGET",
        false,
        &[],
        &[Arg::Int(7), Arg::Int(5000)],
    )
    .unwrap_err();
    assert!(err_start.contains("第 3 个参数(5000)超出数组范围"), "{err_start}");
    // 第 4 参 end 越界。
    let err_end = run_find(
        target_store(),
        "FINDELEMENT",
        "TARGET",
        false,
        &[],
        &[Arg::Int(7), Arg::Int(0), Arg::Int(1001)],
    )
    .unwrap_err();
    assert!(err_end.contains("第 4 个参数(1001)超出数组范围"), "{err_end}");
}

/// RESULTS 为 rank1 GStr1[100]：apple pie / banana / cherry pie / pie。
fn results_store() -> VariableStore {
    let mut store = VariableStore::new_system(3);
    write_str(&mut store, "RESULTS", &[0], "apple pie");
    write_str(&mut store, "RESULTS", &[1], "banana");
    write_str(&mut store, "RESULTS", &[2], "cherry pie");
    write_str(&mut store, "RESULTS", &[3], "pie");
    store
}

#[test]
fn find_element_sys_str_regex_exact_and_invalid_pattern() {
    // 正则任意位置命中：index 0 "apple pie" 含 pie。
    assert_eq!(run_find(results_store(), "FINDELEMENT", "RESULTS", true, &[], &[Arg::Str("pie")]).unwrap(), 0);
    // 反向末命中（子区间 [0,4)）：index 3 "pie"。
    assert_eq!(
        run_find(results_store(), "FINDLASTELEMENT", "RESULTS", true, &[], &[Arg::Str("pie"), Arg::Int(0), Arg::Int(4)]).unwrap(),
        3
    );
    // exact=1：最左命中须覆盖整串；"apple pie"/"cherry pie" 不整串，仅 index 3 入选。
    assert_eq!(
        run_find(
            results_store(),
            "FINDELEMENT",
            "RESULTS",
            true,
            &[],
            &[Arg::Str("pie"), Arg::Int(0), Arg::Int(4), Arg::Int(1)]
        )
        .unwrap(),
        3
    );
    // 未命中 → -1。
    assert_eq!(run_find(results_store(), "FINDELEMENT", "RESULTS", true, &[], &[Arg::Str("zzz")]).unwrap(), -1);
    // 非法正则：Kotlin VarMethods.kt:627-632 文案。
    let err_re = run_find(results_store(), "FINDELEMENT", "RESULTS", true, &[], &[Arg::Str("(")]).unwrap_err();
    assert!(
        err_re.starts_with("FINDELEMENT函数: 第2参数无法解析为正则表达式: "),
        "{err_re}"
    );
}

fn write_str_units(store: &mut VariableStore, name: &str, idx: &[i64], units: &[u16]) {
    let id = store.def_id(name).unwrap_or_else(|| panic!("missing system def {name}"));
    store
        .write_str_def(id, idx, &ErbStr::from_units(units))
        .expect("write raw UTF-16 str def");
}

#[test]
fn find_element_sys_str_regex_preserves_emoji_and_rejects_lone_surrogates() {
    let emoji_store = || {
        let mut store = VariableStore::new_system(3);
        write_str(&mut store, "RESULTS", &[0], "甲乙丙");
        write_str(&mut store, "RESULTS", &[1], "x😀y");
        write_str(&mut store, "RESULTS", &[2], "😀😀x");
        store
    };
    assert_eq!(
        run_find(emoji_store(), "FINDELEMENT", "RESULTS", true, &[], &[Arg::Str("😀")]).unwrap(),
        1
    );
    assert_eq!(
        run_find(
            emoji_store(), "FINDLASTELEMENT", "RESULTS", true, &[],
            &[Arg::Str("^😀{2}x$"), Arg::Int(0), Arg::Int(3), Arg::Int(1)],
        ).unwrap(),
        2
    );

    let broken_store = || {
        let mut store = VariableStore::new_system(3);
        write_str(&mut store, "RESULTS", &[0], "plain");
        write_str_units(&mut store, "RESULTS", &[1], &[b'x' as u16, 0xD83D, b'y' as u16]);
        write_str_units(&mut store, "RESULTS", &[2], &[b'a' as u16, 0xDE00]);
        store
    };
    let err = run_find(
        broken_store(), "FINDELEMENT", "RESULTS", true, &[], &[Arg::Str("😀")],
    ).unwrap_err();
    assert!(err.contains("FINDELEMENT函数") && err.contains("第1参数") && err.contains("孤立代理项") && err.contains("U+D83D"), "{err}");
    // 跳过含孤立项槽位后仍不返回后面候选：错误必须上抛而非 false 吞掉。
    let err = run_find(
        broken_store(), "FINDLASTELEMENT", "RESULTS", true, &[], &[Arg::Str("😀")],
    ).unwrap_err();
    assert!(err.contains("孤立代理项") && err.contains("U+DE00"), "{err}");

    let err = run_find(
        emoji_store(), "FINDELEMENT", "RESULTS", true, &[], &[Arg::Raw(&[b'x' as u16, 0xD800])],
    ).unwrap_err();
    assert!(err.contains("FINDELEMENT函数") && err.contains("第2参数") && err.contains("孤立代理项") && err.contains("U+D800"), "{err}");
}
