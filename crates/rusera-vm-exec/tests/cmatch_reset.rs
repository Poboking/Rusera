//! W14 Lane C 回归：CMATCH 角色区间计数 + RESETDATA 镜像初值恢复。
//!
//! 语义锚：
//! - CMATCH（chara 分支）：Kotlin `VarMethods.kt:503-562` `matchCount(chara=true)`
//!   （`VarMethods.kt:538-546` 角色数取 `characters.count`、四条件越界文案）；
//!   C# `FunctionMethodCreator.cs:4464-4493`（`:4481-4485` 角色区间校验 +
//!   `Lang.Error.CharacterRangeInvalid`）；Rust 执行侧 `rusera-vm-exec/src/expr.rs:998-1078`
//!   `eval_cmatch`（`:1025` active_chara_count、`:1043-1046` 文案）。
//! - RESETDATA 全局镜像初值回填：Rust `rusera-vm-exec/src/data.rs:131-160`
//!   `exec_reset_data`（先全量清零 globals，再按 `global_int_init/global_str_init` 回填，
//!   `:159` 清角色槽）；镜像初值由 `ProgramBuilder::push_global_int_init/str_init` 写入，
//!   执行器构造时 `vm.rs:447-458` 装载、RESETDATA 时 `data.rs:139-156` 复用同一镜像。
//!
//! 仅新增测试，不改生产代码；构造器不足处用本文件局部 helper（最小 FlatImage/KernelExec）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome, VarRef,
    YieldKind, NO_EXPR, OP_ASSIGN, OP_RETURN, OP_RESETDATA,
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

fn three_active_chara_store() -> VariableStore {
    // new_system 只分配容量，chara_active 初值 0（store.rs:334）；ADDCHARA 语义由
    // add_chara_slot 逐槽激活（store.rs:537-593），测试里直接激活 3 个角色槽。
    let mut store = VariableStore::new_system(3);
    for _ in 0..3 {
        store.add_chara_slot().expect("activate chara slot");
    }
    store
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

fn talent_store() -> VariableStore {
    let mut store = three_active_chara_store();
    // TALENT 为角色整数二维变量 [角色位, 分量]（a2_sysvar.rs:123-130 同口径）。
    write_int(&mut store, "TALENT", &[0, 0], 5);
    write_int(&mut store, "TALENT", &[1, 0], 5);
    write_int(&mut store, "TALENT", &[2, 0], 7);
    store
}

fn callname_store() -> VariableStore {
    let mut store = three_active_chara_store();
    // CALLNAME 为角色字符串一维变量 [角色位]（a2_sysvar.rs:132-136 同口径）。
    write_str(&mut store, "CALLNAME", &[0], "Hero");
    write_str(&mut store, "CALLNAME", &[1], "Mage");
    write_str(&mut store, "CALLNAME", &[2], "Hero");
    store
}

enum CmatchTarget {
    Int(i64),
    Str(String),
}

/// 构造 `CMATCH(<var>[<ref_indices>], <target>, <start>, <end>)` 并在最小 MAIN 中执行。
/// `ref_indices` 是首参变量引用自带的下标常量（TALENT=[0,0]、CALLNAME=[0]）；
/// 扫描时引擎把角色位替换为区间槽 i（expr.rs:1054-1075）。
fn run_cmatch(
    store: VariableStore,
    var: &str,
    ref_indices: &[i64],
    target: CmatchTarget,
    start: i64,
    end: i64,
) -> Result<i64, String> {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let zero = b.int_const(0);
    let ref_exprs: Vec<_> = ref_indices.iter().map(|_| zero).collect();
    let sys_rec = b.add_sys_ref(var, &ref_exprs);
    let is_str = matches!(target, CmatchTarget::Str(_));
    let var_expr = if is_str {
        b.var_expr(VarRef::SysStr(sys_rec))
    } else {
        b.var_expr(VarRef::SysInt(sys_rec))
    };
    let target_expr = match &target {
        CmatchTarget::Int(v) => b.int_const(*v),
        CmatchTarget::Str(s) => b.str_const(s),
    };
    let start_expr = b.int_const(start);
    let end_expr = b.int_const(end);
    let call = b.add_func_call(
        "CMATCH",
        &[var_expr, target_expr, start_expr, end_expr],
    );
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
fn cmatch_int_branch_counts_matching_chara_slots_and_subrange() {
    // 全区间 [0,3)：角色 0/1 的 TALENT=5 命中，角色 2=7 不命中 → 2。
    assert_eq!(
        run_cmatch(talent_store(), "TALENT", &[0, 0], CmatchTarget::Int(5), 0, 3).unwrap(),
        2
    );
    // 子区间 [1,3)：只剩角色 1=5 命中 → 1。
    assert_eq!(
        run_cmatch(talent_store(), "TALENT", &[0, 0], CmatchTarget::Int(5), 1, 3).unwrap(),
        1
    );
    // 空区间 [0,0)：合法（Kotlin 角色支无 start>=end 报错，VarMethods.kt:544），计数 0。
    assert_eq!(
        run_cmatch(talent_store(), "TALENT", &[0, 0], CmatchTarget::Int(5), 0, 0).unwrap(),
        0
    );
    // 无命中 → 0。
    assert_eq!(
        run_cmatch(talent_store(), "TALENT", &[0, 0], CmatchTarget::Int(99), 0, 3).unwrap(),
        0
    );
}

#[test]
fn cmatch_str_branch_counts_matching_chara_slots() {
    // CALLNAME 字符串分支：Hero 出现在角色 0/2 → 2。
    assert_eq!(
        run_cmatch(callname_store(), "CALLNAME", &[0], CmatchTarget::Str("Hero".into()), 0, 3)
            .unwrap(),
        2
    );
    // 子区间 [1,3)：Mage/Hero → Hero 仅角色 2 → 1。
    assert_eq!(
        run_cmatch(callname_store(), "CALLNAME", &[0], CmatchTarget::Str("Hero".into()), 1, 3)
            .unwrap(),
        1
    );
    // 大小写敏感的精确字符串比较（Kotlin readStr == target，VarMethods.kt:551）。
    assert_eq!(
        run_cmatch(callname_store(), "CALLNAME", &[0], CmatchTarget::Str("hero".into()), 0, 3)
            .unwrap(),
        0
    );
}

#[test]
fn cmatch_chara_range_validation_messages_and_boundaries() {
    // 对齐 VarMethods.kt:544-546 / expr.rs:1043-1046：
    // start >= n || start < 0 || end > n || end < 0 → 角色范围无效文案。
    let msg = |s: i64, e: i64| {
        run_cmatch(talent_store(), "TALENT", &[0, 0], CmatchTarget::Int(5), s, e).unwrap_err()
    };
    assert_eq!(msg(3, 3), "函数 CMATCH 的角色范围无效（3,3，角色数 3）");
    assert_eq!(msg(0, 4), "函数 CMATCH 的角色范围无效（0,4，角色数 3）");
    assert_eq!(msg(-1, 3), "函数 CMATCH 的角色范围无效（-1,3，角色数 3）");
    assert_eq!(msg(0, -1), "函数 CMATCH 的角色范围无效（0,-1，角色数 3）");
    // 端点合法：end == n（闭区间右端，VarMethods.kt:544 仅拦 end > n）。
    assert_eq!(
        run_cmatch(talent_store(), "TALENT", &[0, 0], CmatchTarget::Int(5), 0, 3).unwrap(),
        2
    );
}

#[test]
fn cmatch_zero_active_chara_count_boundary() {
    // 无激活角色（chara_active=0）：[0,0) 也因 start >= n 报错，文案带角色数 0。
    let store = VariableStore::new_system(0);
    let err = run_cmatch(store, "TALENT", &[0, 0], CmatchTarget::Int(5), 0, 0).unwrap_err();
    assert_eq!(err, "函数 CMATCH 的角色范围无效（0,0，角色数 0）");
}

#[test]
fn resetdata_restores_mirror_global_init_and_zeroes_user_globals() {
    let mut b = ProgramBuilder::new();
    b.globals(3, 2);
    // 镜像 CONST 初值：对应语料 `#DIM CONST 人物数量上限 = 200` 一类全局常量槽
    // （执行器构造时 vm.rs:447-458 装载，RESETDATA 时 data.rs:139-156 回填）。
    b.push_global_int_init(0, 200);
    b.push_global_str_init(0, "初始名".to_string());

    let dirty999 = b.int_const(999);
    let dirty123 = b.int_const(123);
    let dirty456 = b.int_const(456);
    let dirty_str = b.str_const("dirty");
    let ordinary_str = b.str_const("ordinary");

    b.add_func(meta("MAIN", 0, 7));
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: dirty999 }); // 0
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(1), expr: dirty123 }); // 1
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(2), expr: dirty456 }); // 2
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalStr(0), expr: dirty_str }); // 3
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalStr(1), expr: ordinary_str }); // 4
    b.add_stmt(OP_RESETDATA, Site::ResetData); // 5
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR }); // 6

    let img = b.finish().expect("valid image");
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.call_function("MAIN", 100, 0).expect("resetdata run");

    // 镜像初值恢复（data.rs:147-156）。
    assert_eq!(exec.global_int(0), Some(200), "镜像 CONST 全局 INT 恢复为 200");
    assert_eq!(exec.global_str(0), Some(ErbStr::from_str("初始名")), "镜像 CONST 全局 STR 恢复");
    // 普通用户全局变量清零（data.rs:141-146 先全量清零，无 init 回填）。
    assert_eq!(exec.global_int(1), Some(0), "普通用户全局 INT 清零");
    assert_eq!(exec.global_int(2), Some(0), "普通用户全局 INT 清零");
    assert_eq!(exec.global_str(1), Some(ErbStr::empty()), "普通用户全局 STR 清零");
    // 未在镜像中的槽位同样为 0/空。
    assert_eq!(exec.global_int(99), None, "越界观察返回 None");
}
