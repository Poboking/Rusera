//! W22-L2 定向回归：FINDCHARA / FINDLASTCHARA ref-aware 角色变量扫描。
//!
//! 语义锚：
//! - C# `FunctionMethodCreator.cs:3334-3385`（首参 `VariableTerm` 引用、elem 下标、区间）、
//!   `VariableEvaluator.cs:1469-1549`（正向/反向扫描、字符串/整型相等、无 LAST_CHARA 写）；
//! - Kotlin `VarMethods.kt:750-782`（count=characters.count、start=0/end=count、
//!   elem=ref.indices.drop(1)、last 反向、目标缺省）。
//!
//! 首参必须是角色变量引用（`add_sys_ref` 构造 EXPR_SYS_INT/STR），引擎丢弃角色位下标、
//! 用扫描槽 i 替换，绝不把首参当值求值。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome, VarRef,
    YieldKind, OP_ASSIGN, OP_RETURN,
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

fn write_str(store: &mut VariableStore, name: &str, idx: &[i64], value: &str) {
    let id = store.def_id(name).unwrap_or_else(|| panic!("missing system def {name}"));
    store
        .write_str_def(id, idx, &ErbStr::from_str(value))
        .expect("write str def");
}

/// 3 个激活角色槽：TALENT[slot,0] = [5,7,5]；CALLNAME[slot] = [Hero,Mage,Hero]。
fn chara_store() -> VariableStore {
    let mut store = VariableStore::new_system(3);
    for _ in 0..3 {
        store.add_chara_slot().expect("activate chara slot");
    }
    for (slot, v) in [(0i64, 5i64), (1, 7), (2, 5)] {
        write_int(&mut store, "TALENT", &[slot, 0], v);
    }
    for (slot, name) in [(0i64, "Hero"), (1, "Mage"), (2, "Hero")] {
        write_str(&mut store, "CALLNAME", &[slot], name);
    }
    store
}

enum Arg<'a> {
    Int(i64),
    Str(&'a str),
}

/// 构造 `FINDCHARA(<var>[<ref_idx>], <args...>)` 并在最小 MAIN 中执行。
/// `ref_idx` 是首参角色变量自带的下标常量（TALENT=[chara,component]、CALLNAME=[chara]）。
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

#[test]
fn findchara_int_forward_last_miss_and_subrange() {
    // TALENT[slot,0] = [5,7,5]；首参引用 TALENT:0:0（elem=[0]，角色位扫描替换）。
    // 正向首命中：槽 0。
    assert_eq!(
        run_find(chara_store(), "FINDCHARA", "TALENT", false, &[0, 0], &[Arg::Int(5)]).unwrap(),
        0
    );
    // FINDLASTCHARA 反向末命中：槽 2。
    assert_eq!(
        run_find(chara_store(), "FINDLASTCHARA", "TALENT", false, &[0, 0], &[Arg::Int(5)]).unwrap(),
        2
    );
    // 未命中 → -1。
    assert_eq!(
        run_find(chara_store(), "FINDCHARA", "TALENT", false, &[0, 0], &[Arg::Int(99)]).unwrap(),
        -1
    );
    // 子区间 [1,3)：槽 1=7、槽 2=5 → 正向命中槽 2。
    assert_eq!(
        run_find(
            chara_store(),
            "FINDCHARA",
            "TALENT",
            false,
            &[0, 0],
            &[Arg::Int(5), Arg::Int(1), Arg::Int(3)]
        )
        .unwrap(),
        2
    );
    // 反向子区间 [0,2)：槽 1=7、槽 0=5 → 末命中槽 0。
    assert_eq!(
        run_find(
            chara_store(),
            "FINDLASTCHARA",
            "TALENT",
            false,
            &[0, 0],
            &[Arg::Int(5), Arg::Int(0), Arg::Int(2)]
        )
        .unwrap(),
        0
    );
    // 空区间 start>=end → -1（C# FindChara startIndex>=lastIndex 直接返回）。
    assert_eq!(
        run_find(
            chara_store(),
            "FINDCHARA",
            "TALENT",
            false,
            &[0, 0],
            &[Arg::Int(5), Arg::Int(2), Arg::Int(2)]
        )
        .unwrap(),
        -1
    );
}

#[test]
fn findchara_with_zero_characters_and_default_range_returns_miss() {
    let empty = VariableStore::new_system(1);
    assert_eq!(empty.active_chara_count(), 0);
    assert_eq!(
        run_find(VariableStore::new_system(1), "FINDCHARA", "TALENT", false, &[0, 0], &[Arg::Int(5)]).unwrap(),
        -1
    );
    assert_eq!(
        run_find(VariableStore::new_system(1), "FINDLASTCHARA", "CALLNAME", true, &[0], &[Arg::Str("Hero")]).unwrap(),
        -1
    );
}

#[test]
fn findchara_str_branch_and_elem_subscript() {
    // CALLNAME 字符串角色变量（chara 1D）：Hero@0、Mage@1、Hero@2。
    assert_eq!(
        run_find(chara_store(), "FINDCHARA", "CALLNAME", true, &[0], &[Arg::Str("Hero")]).unwrap(),
        0
    );
    assert_eq!(
        run_find(
            chara_store(),
            "FINDLASTCHARA",
            "CALLNAME",
            true,
            &[0],
            &[Arg::Str("Hero")]
        )
        .unwrap(),
        2
    );
    assert_eq!(
        run_find(chara_store(), "FINDCHARA", "CALLNAME", true, &[0], &[Arg::Str("Zzz")]).unwrap(),
        -1
    );
    // 子区间 [1,3) 字符串：只剩槽 2=Hero → 2。
    assert_eq!(
        run_find(
            chara_store(),
            "FINDCHARA",
            "CALLNAME",
            true,
            &[0],
            &[Arg::Str("Hero"), Arg::Int(1), Arg::Int(3)]
        )
        .unwrap(),
        2
    );
    // 大小写敏感精确比较（Kotlin readStr == target）。
    assert_eq!(
        run_find(chara_store(), "FINDCHARA", "CALLNAME", true, &[0], &[Arg::Str("hero")]).unwrap(),
        -1
    );
}

#[test]
fn findchara_ref_aware_replaces_chara_subscript_and_validates_range() {
    // 首参引用自带的角色位下标常量 99 若被当值求值会越界；ref-aware 分派丢弃它、
    // 用扫描槽 i 替换（elem=[0] 分量保留），故仍命中槽 0。
    assert_eq!(
        run_find(chara_store(), "FINDCHARA", "TALENT", false, &[99, 0], &[Arg::Int(5)]).unwrap(),
        0
    );
    // 第 3 参 start 越界（start>=count）→ 官方角色位置范围文案。
    let err_start = run_find(
        chara_store(),
        "FINDCHARA",
        "TALENT",
        false,
        &[0, 0],
        &[Arg::Int(5), Arg::Int(3)],
    )
    .unwrap_err();
    assert!(err_start.contains("第3个参数(3)超出角色位置范围"), "{err_start}");
    // 第 4 参 end 越界（end>count）。
    let err_end = run_find(
        chara_store(),
        "FINDCHARA",
        "TALENT",
        false,
        &[0, 0],
        &[Arg::Int(5), Arg::Int(0), Arg::Int(4)],
    )
    .unwrap_err();
    assert!(err_end.contains("第4个参数(4)超出角色位置范围"), "{err_end}");
    // end==count 合法（闭区间右端）：[0,3) 全扫，命中槽 0。
    assert_eq!(
        run_find(
            chara_store(),
            "FINDCHARA",
            "TALENT",
            false,
            &[0, 0],
            &[Arg::Int(5), Arg::Int(0), Arg::Int(3)]
        )
        .unwrap(),
        0
    );
}
