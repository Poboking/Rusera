//! W16-L3 定向单测（exec 表达式边界）：
//! 1. `KeywordIndexArg`（`变量名:关键字`）运行期变量表 + 键表求值：
//!    系统 CSV（spec.dim / by_dim）、用户 ERD（位置 dim → `NAME`/`NAME@n` 键投影）、
//!    未命中/维度不符/未知变量的 CodeEE、RELATION 关系路由保持显式 Unsupported。
//!    锚：`core-vm/.../expr/Expr.kt:556-602`、`vars/VariableStore.kt:1317-1339`、
//!    `vars/VariableRegistry.kt:629-647`。
//! 2. `UnaryAfter` 边界：DEC 饱和下界返回 MIN+1、普通前后缀旧值、动态下标单次读改写
//!    （下标副作用不得因 read/write 各解析一次而执行两遍）。
//!    锚：`expr/Expr.kt:647-782`（`addIntValue` 单次读改写、后缀返回 new∓1）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FuncMeta, KeywordTable, KeywordTables, NamedVar, NamedVarLookup,
    NamedVarTable, KernelExec, OP_ASSIGN, OP_RETURN, ProgramBuilder, Site, VarRef, YieldKind,
    EXPR_AND, EXPR_DEC_AFTER, EXPR_EQ, EXPR_INC_AFTER, VAR_GLOBAL_INT,
};
use rusera_vm_types::{ErbError, ExecErrorKind};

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

fn return_int(out: &rusera_vm_exec::StepOutcome) -> i64 {
    match out.kind {
        YieldKind::Returned {
            has_value: true,
            int,
            ..
        } => int,
        ref k => panic!("expected Returned, got {k:?}"),
    }
}

fn keyword_table(entries: &[(&str, u32)]) -> KeywordTable {
    let mut t = KeywordTable::new();
    for &(kw, idx) in entries {
        t.insert_keyword(kw, idx);
    }
    t
}

/// 单函数 MAIN：把 `build` 产出的表达式赋给 GLOBAL_INT(0) 并 RETURN。
fn run_expr(
    named: NamedVarTable,
    tables: KeywordTables,
    build: impl FnOnce(&mut ProgramBuilder) -> u32,
) -> Result<i64, CallError> {
    let mut b = ProgramBuilder::new();
    let expr = build(&mut b);
    b.globals(2, 0);
    let entry = b.stmt_count();
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr,
        },
    );
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", entry, end));
    b.set_named_vars(named);
    let img = b.finish().expect("valid image");
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_keyword_tables(tables);
    match exec.call_function("MAIN", 10_000, 0) {
        Ok(out) => Ok(return_int(&out)),
        Err(e) => Err(e),
    }
}

fn code_message(r: Result<i64, CallError>) -> String {
    match r {
        Err(CallError::Erb(ErbError::Code { message, .. })) => message.to_string(),
        other => panic!("expected CodeEE, got {other:?}"),
    }
}

fn exec_kind(r: Result<i64, CallError>) -> ExecErrorKind {
    match r {
        Err(CallError::Erb(ErbError::Exec { kind, .. })) => kind,
        other => panic!("expected Exec error, got {other:?}"),
    }
}

/// 全局整型用户变量元数据（`base=0`，对应 `VarRef::GlobalInt(0)`）。
fn named_global_int(name: &str, rank: u8, dims: [u32; 3]) -> NamedVarTable {
    let mut t = NamedVarTable::new(0, 0, 0);
    let mut len = 1u32;
    for d in dims.iter().take(rank as usize) {
        len = len.saturating_mul((*d).max(1));
    }
    t.insert_global(
        name,
        NamedVarLookup::Found(NamedVar {
            kind: VAR_GLOBAL_INT,
            base: 0,
            len,
            rank,
            dims,
            is_str: false,
        }),
    );
    t
}

// ---------- KeywordIndexArg：系统 CSV ----------

#[test]
fn w16_keyword_index_system_csv_hit() {
    // FLAG spec: table=FLAG, dim=0（layout_generated.rs:281）。
    let mut tables = KeywordTables::new();
    tables.set_csv("FLAG", keyword_table(&[("ON", 3), ("OFF", 4)]));
    let r = run_expr(NamedVarTable::new(0, 0, 0), tables, |b| {
        let kw = b.str_const("ON");
        b.keyword_index("FLAG", 0, kw)
    });
    assert_eq!(r.expect("FLAG:ON -> 3"), 3);
}

#[test]
fn w16_keyword_index_system_csv_miss_is_code_error() {
    let mut tables = KeywordTables::new();
    tables.set_csv("FLAG", keyword_table(&[("ON", 3)]));
    let r = run_expr(NamedVarTable::new(0, 0, 0), tables, |b| {
        let kw = b.str_const("NOPE");
        b.keyword_index("FLAG", 0, kw)
    });
    let msg = code_message(r);
    assert!(msg.contains("FLAG") && msg.contains("NOPE"), "{msg}");
}

#[test]
fn w16_keyword_index_system_wrong_dim_is_code_error() {
    // FLAG 关键字位于位置 0；传 dim=1 → Kotlin `dim != spec.dim` CodeEE。
    let mut tables = KeywordTables::new();
    tables.set_csv("FLAG", keyword_table(&[("ON", 3)]));
    let r = run_expr(NamedVarTable::new(0, 0, 0), tables, |b| {
        let kw = b.str_const("ON");
        b.keyword_index("FLAG", 1, kw)
    });
    let msg = code_message(r);
    assert!(msg.contains("第 2 个参数"), "{msg}");
}

#[test]
fn w16_keyword_index_by_dim_selects_cdflag1_cdflag2() {
    // CDFLAG spec by_dim=true：dim=1 → CDFLAG1，dim=2 → CDFLAG2（VariableRegistry.kt:636-640）。
    let mut tables = KeywordTables::new();
    tables.set_csv("CDFLAG1", keyword_table(&[("ON", 7)]));
    tables.set_csv("CDFLAG2", keyword_table(&[("Z", 9)]));
    let r1 = run_expr(NamedVarTable::new(0, 0, 0), tables.clone(), |b| {
        let kw = b.str_const("ON");
        b.keyword_index("CDFLAG", 1, kw)
    });
    assert_eq!(r1.expect("CDFLAG[1,ON] -> 7"), 7);
    let r2 = run_expr(NamedVarTable::new(0, 0, 0), tables, |b| {
        let kw = b.str_const("Z");
        b.keyword_index("CDFLAG", 2, kw)
    });
    assert_eq!(r2.expect("CDFLAG[2,Z] -> 9"), 9);
}

#[test]
fn w16_keyword_index_by_dim_bad_dim_is_code_error() {
    let mut tables = KeywordTables::new();
    tables.set_csv("CDFLAG1", keyword_table(&[("ON", 7)]));
    let r = run_expr(NamedVarTable::new(0, 0, 0), tables, |b| {
        let kw = b.str_const("ON");
        b.keyword_index("CDFLAG", 3, kw)
    });
    let msg = code_message(r);
    assert!(msg.contains("CDFLAGNAME1") || msg.contains("CDFLAGNAME2"), "{msg}");
}

#[test]
fn w16_keyword_index_unknown_var_is_code_error() {
    // 既非用户变量也非系统变量：Kotlin registry 无 spec →「不能用字符串指定下标」。
    let r = run_expr(NamedVarTable::new(0, 0, 0), KeywordTables::new(), |b| {
        let kw = b.str_const("X");
        b.keyword_index("W16_NO_SUCH_VAR", 0, kw)
    });
    let msg = code_message(r);
    assert!(msg.contains("W16_NO_SUCH_VAR") && msg.contains("不能用字符串指定下标"), "{msg}");
}

// ---------- KeywordIndexArg：用户 ERD ----------

#[test]
fn w16_keyword_index_user_erd_one_dim_hit() {
    // 1 维用户变量：位置 0 → 裸名键 `AME`（keyword_tables.rs:510-511）。
    let named = named_global_int("AME", 1, [4, 0, 0]);
    let mut tables = KeywordTables::new();
    tables.set_erd("AME", keyword_table(&[("K", 5)]));
    let r = run_expr(named, tables, |b| {
        let kw = b.str_const("K");
        b.keyword_index("AME", 0, kw)
    });
    assert_eq!(r.expect("AME[K] -> 5"), 5);
}

#[test]
fn w16_keyword_index_user_erd_two_dim_position_keys() {
    // 2 维用户变量：位置 dim=0 → `AME@1`，dim=1 → `AME@2`（非角色，后缀 = dim+1）。
    let named = named_global_int("AME", 2, [2, 3, 0]);
    let mut tables = KeywordTables::new();
    tables.set_erd("AME@1", keyword_table(&[("A", 1)]));
    tables.set_erd("AME@2", keyword_table(&[("B", 2)]));
    let r0 = run_expr(named.clone(), tables.clone(), |b| {
        let kw = b.str_const("A");
        b.keyword_index("AME", 0, kw)
    });
    assert_eq!(r0.expect("AME[0,A] -> 1"), 1);
    let r1 = run_expr(named, tables, |b| {
        let kw = b.str_const("B");
        b.keyword_index("AME", 1, kw)
    });
    assert_eq!(r1.expect("AME[1,B] -> 2"), 2);
}

#[test]
fn w16_keyword_index_user_missing_erd_table_is_code_error() {
    let named = named_global_int("AME", 1, [4, 0, 0]);
    let r = run_expr(named, KeywordTables::new(), |b| {
        let kw = b.str_const("K");
        b.keyword_index("AME", 0, kw)
    });
    let msg = code_message(r);
    assert!(msg.contains("AME") && msg.contains("未找到 ERD 表"), "{msg}");
}

#[test]
fn w16_keyword_index_user_empty_keyword_is_code_error() {
    let named = named_global_int("AME", 1, [4, 0, 0]);
    let mut tables = KeywordTables::new();
    tables.set_erd("AME", keyword_table(&[("K", 5)]));
    let r = run_expr(named, tables, |b| {
        let kw = b.str_const("");
        b.keyword_index("AME", 0, kw)
    });
    let msg = code_message(r);
    assert!(msg.contains("关键字不能为空"), "{msg}");
}

#[test]
fn w16_keyword_index_relation_remains_unsupported() {
    // RELATION 依赖 CharacterPort（未接线）：保持显式 UnsupportedExpression，
    // 文案形态与 k4 旧断言一致（RELATION/dim=1/keyword），不静默 -1。
    let r = run_expr(NamedVarTable::new(0, 0, 0), KeywordTables::new(), |b| {
        let kw = b.str_const("Alice");
        b.keyword_index("RELATION", 1, kw)
    });
    let (kind, msg) = match r {
        Err(CallError::Erb(ErbError::Exec { kind, message, .. })) => (kind, message.to_string()),
        other => panic!("expected Exec error, got {other:?}"),
    };
    assert_eq!(kind, ExecErrorKind::UnsupportedExpression);
    assert!(msg.contains("RELATION") && msg.contains("dim=1") && msg.contains("Alice"), "{msg}");
}

// ---------- UnaryAfter 边界 ----------

#[test]
fn w16_post_dec_at_min_saturates_and_returns_min_plus_one() {
    // Kotlin UnaryAfter：newVal = SafeSub(MIN,1) 饱和到 MIN 并告警；返回 newVal + 1 = MIN+1。
    let mut b = ProgramBuilder::new();
    b.globals(2, 0);
    let min = b.int_const(i64::MIN);
    let g0 = VarRef::GlobalInt(0);
    let dec_after = b.inc_dec(EXPR_DEC_AFTER, g0);
    let entry = b.stmt_count();
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: min });
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(1), expr: dec_after });
    let emin = b.int_const(i64::MIN);
    let eminp1 = b.int_const(i64::MIN + 1);
    let gx = b.var_expr(VarRef::GlobalInt(0));
    let c0 = b.binary(EXPR_EQ, gx, emin);
    let gy = b.var_expr(VarRef::GlobalInt(1));
    let c1 = b.binary(EXPR_EQ, gy, eminp1);
    let acc = b.binary(EXPR_AND, c0, c1);
    b.add_stmt(OP_RETURN, Site::Return { expr: acc });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", entry, end));
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("saturating post-dec");
    assert_eq!(return_int(&out), 1);
    assert_eq!(exec.arithmetic_warning_count(), 1);
}

#[test]
fn w16_postfix_inc_dec_return_old_values() {
    // 普通后缀：INC_AFTER 返回旧值 5 且槽位变 6；DEC_AFTER 返回旧值 6 且槽位变 5。
    let mut b = ProgramBuilder::new();
    b.globals(3, 0);
    let five = b.int_const(5);
    let g0 = VarRef::GlobalInt(0);
    let inc_after = b.inc_dec(EXPR_INC_AFTER, g0);
    let dec_after = b.inc_dec(EXPR_DEC_AFTER, g0);
    let entry = b.stmt_count();
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: five });
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(1), expr: inc_after });
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(2), expr: dec_after });
    let g0v = b.var_expr(VarRef::GlobalInt(0));
    let c0 = b.binary(EXPR_EQ, g0v, five); // 5 -> 6 -> 5
    let g1v = b.var_expr(VarRef::GlobalInt(1));
    let c1 = b.binary(EXPR_EQ, g1v, five); // 后缀自增返回旧值 5
    let g2v = b.var_expr(VarRef::GlobalInt(2));
    let six = b.int_const(6);
    let c2 = b.binary(EXPR_EQ, g2v, six); // 后缀自减返回旧值 6
    let inner = b.binary(EXPR_AND, c0, c1);
    let acc = b.binary(EXPR_AND, inner, c2);
    b.add_stmt(OP_RETURN, Site::Return { expr: acc });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", entry, end));
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("postfix");
    assert_eq!(return_int(&out), 1);
    assert_eq!(exec.arithmetic_warning_count(), 0);
}

#[test]
fn w16_post_inc_dynamic_index_evaluated_once() {
    // 动态下标目标 `ARR[g1++]++`：下标表达式 g1++ 必须只求值一次。
    // 旧实现 read/write 各 resolve_dyn_var 一遍 → g1 自增两次且读写落到不同槽；
    // 单次读改写后 g1=1、槽 0 由 10 变 11、后缀返回旧值 10。
    let mut b = ProgramBuilder::new();
    b.globals(4, 0);
    let zero = b.int_const(0);
    let ten = b.int_const(10);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(1), expr: zero });
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: ten });
    // 下标表达式：g1 后缀自增（返回旧值 0，副作用 g1→1）。
    let idx = b.inc_dec(EXPR_INC_AFTER, VarRef::GlobalInt(1));
    let rec = b.add_dyn_var_ref(VAR_GLOBAL_INT, 0, &[4], &[idx]);
    let target = VarRef::DynInt(rec);
    let dyn_after = b.inc_dec(EXPR_INC_AFTER, target);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(3), expr: dyn_after });
    let g1v = b.var_expr(VarRef::GlobalInt(1));
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(2), expr: g1v });
    // 断言：g3(后缀返回)=10、g2(g1)=1、g0(数组槽)=11。
    let g3 = b.var_expr(VarRef::GlobalInt(3));
    let c3 = b.binary(EXPR_EQ, g3, ten);
    let g2 = b.var_expr(VarRef::GlobalInt(2));
    let one = b.int_const(1);
    let c2 = b.binary(EXPR_EQ, g2, one);
    let g0 = b.var_expr(VarRef::GlobalInt(0));
    let eleven = b.int_const(11);
    let c0 = b.binary(EXPR_EQ, g0, eleven);
    let inner = b.binary(EXPR_AND, c3, c2);
    let acc = b.binary(EXPR_AND, inner, c0);
    b.add_stmt(OP_RETURN, Site::Return { expr: acc });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("dyn post-inc");
    assert_eq!(return_int(&out), 1);
    assert_eq!(exec.arithmetic_warning_count(), 0);
}
