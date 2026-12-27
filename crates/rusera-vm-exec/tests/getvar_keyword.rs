//! [W25-L1] GETVARS/SETVAR 动态名串的变量下标关键字解析回归。
//!
//! 现象（两 golden step34 受控 Exec/StackOverflow，MAX_CALL_DEPTH=256，vm.rs:30）：
//! 栈尾 `FIRSTTIME#32 ↔ SET_UPDATECHECK#121229 → GET_REF_VARNAME#121231` 互递归；
//! 语料 `Misc.ERB:217-289`（FIRSTTIME）/ `COMMON.ERB:312-320`（SET_UPDATECHECK）经
//! `GET_REF_VARNAME("CSTR:FIRSTTIME", charId)` 拼出动态名 `CSTR:1:FIRSTTIME`，再由
//! `GETVARS`/`SETVAR` 间接读写标记。
//!
//! 根因：`getvar.rs` 手写运行期解析器把变量下标位的裸标识符 `FIRSTTIME` 当成零参
//! 用户函数调用（`parse_after_ident` 无括号也发 `Ast::FuncCall`），`eval_indices` 求值时
//! 递归进入 FIRSTTIME → 栈溢出。C# 真确语义（`ExpressionParser.cs:404-443` +
//! `IdentifierDictionary.cs:540-547`）：裸标识符（arguments==null）仅查 refmethodDic，
//! 用户 #FUNCTIONS 不命中，随后经 ConstantData/关键字表回落为字符串下标；`CSTR.csv`
//! `FIRSTTIME=0`（`AutoConst_CSTR.ERH` 同源）。修复后下标经 owner 关键字表解析为整数。
//!
//! 本测试锁死 exec 下游契约（不跑全闸）：
//! 1. `GETVARS("CSTR:1:FIRSTTIME")` 把末位当 CSTR 关键字下标 0 读回，且**不调用**镜像里
//!    同名用户函数 FIRSTTIME（旧实现会在此递归至 StackOverflow）。
//! 2. `SETVAR("CSTR:1:FIRSTTIME", ...)` 经同一关键字解析写槽，随后 GETVARS 读回一致。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    ExecConfig, FuncMeta, KernelExec, KeywordTable, KeywordTables, ProgramBuilder, Site, VarRef,
    YieldKind, EXPR_EQ, OP_ASSIGN, OP_RETURN,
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

/// CSTR.csv 关键字表：FIRSTTIME → 0（与游戏根 CSV/CSTR.csv 一致）。
fn cstr_keywords() -> KeywordTables {
    let mut tables = KeywordTables::new();
    let mut cstr = KeywordTable::new();
    cstr.insert_keyword("FIRSTTIME", 0);
    tables.set_csv("CSTR", cstr);
    tables
}

fn return_int(out: &rusera_vm_exec::StepOutcome) -> i64 {
    match out.kind {
        YieldKind::Returned { has_value: true, int, .. } => int,
        ref k => panic!("expected Returned(int), got {k:?}"),
    }
}

/// 测试 1：GETVARS 动态名 `CSTR:1:FIRSTTIME` 末位是关键字下标，不得零参调用用户函数。
#[test]
fn getvars_bare_keyword_index_resolves_cstr_without_calling_user_function() {
    let mut b = ProgramBuilder::new();
    b.globals(2, 2);

    // 镜像内放一个同名用户函数 FIRSTTIME：若解析器误把下标编成零参调用，
    // GETVARS 求值会递归进入它直至 StackOverflow；其函数体写 GlobalInt(1)=1 作调用探针。
    let ft_entry = b.stmt_count();
    let one = b.int_const(1);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(1), expr: one });
    let zero = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });
    let ft_end = b.stmt_count();
    b.add_func(meta("FIRSTTIME", ft_entry, ft_end));

    // MAIN：GETVARS("CSTR:1:FIRSTTIME") == ""（默认空槽）→ GlobalInt(0)。
    let main_entry = b.stmt_count();
    let name = b.str_const("CSTR:1:FIRSTTIME");
    let gv = b.add_func_call("GETVARS", &[name]);
    let empty = b.str_const("");
    let eq = b.binary(EXPR_EQ, gv, empty);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: eq });
    let ret = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: ret });
    let main_end = b.stmt_count();
    b.add_func(meta("MAIN", main_entry, main_end));

    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    exec.set_keyword_tables(cstr_keywords());
    exec.system_store_mut().set_active_chara_count(2).expect("register chara 0/1");

    let out = exec.call_function("MAIN", 100_000, 0).unwrap_or_else(|e| {
        panic!(
            "GETVARS keyword index must succeed: {}",
            e.erb().map(|x| x.display_text()).unwrap_or_else(|| format!("{e:?}"))
        )
    });
    assert_eq!(return_int(&out), 1, "空 CSTR 槽经关键字下标读回应为空串");
    assert_eq!(exec.global_int(1), Some(0), "FIRSTTIME 用户函数不得被下标解析调用");
}

/// 测试 2：SETVAR 经关键字下标写 CSTR 槽，GETVARS 同路径读回一致（写回缺口回归）。
#[test]
fn setvar_bare_keyword_index_writes_and_getvars_reads_back() {
    let mut b = ProgramBuilder::new();
    b.globals(2, 2);

    let main_entry = b.stmt_count();
    let name = b.str_const("CSTR:1:FIRSTTIME");
    let val = b.str_const("/123/");
    let sv = b.add_func_call("SETVAR", &[name, val]);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: sv });

    let gv = b.add_func_call("GETVARS", &[name]);
    let want = b.str_const("/123/");
    let eq = b.binary(EXPR_EQ, gv, want);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(1), expr: eq });
    let ret = b.var_expr(VarRef::GlobalInt(1));
    b.add_stmt(OP_RETURN, Site::Return { expr: ret });
    let main_end = b.stmt_count();
    b.add_func(meta("MAIN", main_entry, main_end));

    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    exec.set_keyword_tables(cstr_keywords());
    exec.system_store_mut().set_active_chara_count(2).expect("register chara 0/1");

    let out = exec.call_function("MAIN", 100_000, 0).unwrap_or_else(|e| {
        panic!(
            "SETVAR/GETVARS keyword round-trip must succeed: {}",
            e.erb().map(|x| x.display_text()).unwrap_or_else(|| format!("{e:?}"))
        )
    });
    assert_eq!(return_int(&out), 1, "写后 GETVARS 应读回 /123/");
    assert_eq!(exec.global_int(0), Some(1), "SETVAR 成功返回 1");
    assert_eq!(exec.global_int(1), Some(1), "读回比较应为真");
}

#[test]
fn getvar_rejects_left_deep_dynamic_expression_before_recursive_eval() {
    let mut deep = String::from("FLAG:1");
    for _ in 0..600 {
        deep.push_str("+1");
    }
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let main_entry = b.stmt_count();
    let name = b.str_const(&deep);
    let gv = b.add_func_call("GETVAR", &[name]);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: gv });
    let ret = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: ret });
    let main_end = b.stmt_count();
    b.add_func(meta("MAIN", main_entry, main_end));

    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let err = exec
        .call_function("MAIN", 10_000, 0)
        .expect_err("over-depth dynamic expression must be a catchable CodeEE");
    let text = err.erb().map(|e| e.display_text()).unwrap_or_else(|| format!("{err:?}"));
    assert!(text.contains("表达式嵌套过深"), "{text}");
}
