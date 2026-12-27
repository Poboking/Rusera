//! W7-keyword 定向单测（exec 层）：`KeywordTables` 注入 `KernelExec` 后驱动
//! GETNUM / GETNUMB / ERDNAME 三条 AST 级特判；以及 `FlatImage` 的
//! `FlatStmtSource` 新增默认方法（`keyword_var` / `keyword_var_decls` / `expr_var_ref`）。
//!
//! 语义锚（4.981 C#，按 recon 取 C# 口径）：
//! - `ConstantData.cs:1209-1234` `TryKeywordToInteger`、`:1237-1253` `TryIntegerToKeyword`；
//! - `Creator.Method.cs:5250-5301` GETNUM、`:5303-5342` GETNUMB、`:9558-9589` ERDNAME；
//! - `ErhLoader.cs:305-342`（1 维裸名、多维 `Name@dim` 键）；
//! - Kotlin 对照 `VarMethods.kt:240-263`（分歧① ERDNAME 系统回退 = Kotlin 有/C# 无；
//!   分歧② GETNUMB 原串键 = C# raw / Kotlin 归一；两处均按 C# 落地）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FlatStmtSource, FuncMeta, KeywordTable, KeywordTables,
    KeywordVarLookup, KeywordVarMeta, NamedVar, NamedVarLookup, NamedVarTable, ProgramBuilder,
    Site, VarRef, YieldKind, EXPR_ADD, EXPR_EQ, VAR_GLOBAL_INT,
};
use rusera_vm_exec::{
    KernelExec, OP_ASSIGN, OP_RETURN,
};
use rusera_vm_types::{CodeErrorKind, ErbError, ExecErrorKind};

fn meta() -> FuncMeta {
    FuncMeta {
        name: "MAIN".to_string(),
        entry: 0,
        end: 0,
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

/// 构造单函数 MAIN：表达式求值后赋给 `GLOBAL_INT(0)` 并 `RETURN` 该值。
fn build_image(
    named: NamedVarTable,
    globals: (u32, u32),
    build: impl FnOnce(&mut ProgramBuilder) -> u32,
) -> FlatImage {
    let mut b = ProgramBuilder::new();
    let expr = build(&mut b);
    b.globals(globals.0, globals.1);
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
    let mut m = meta();
    m.entry = entry;
    m.end = end;
    b.add_func(m);
    b.set_named_vars(named);
    b.finish().expect("valid image")
}

/// 跑一个返回整型的表达式（显式注入 `tables`）。
fn run_expr(
    named: NamedVarTable,
    globals: (u32, u32),
    tables: KeywordTables,
    build: impl FnOnce(&mut ProgramBuilder) -> u32,
) -> Result<i64, CallError> {
    let img = build_image(named, globals, build);
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_keyword_tables(tables);
    match exec.call_function("MAIN", 10_000, 0) {
        Ok(out) => match out.kind {
            YieldKind::Returned {
                has_value: true, int,
            } => Ok(int),
            k => panic!("unexpected yield {k:?}"),
        },
        Err(e) => Err(e),
    }
}

fn expect_code_err(r: Result<i64, CallError>) -> (CodeErrorKind, String) {
    match r {
        Err(CallError::Erb(ErbError::Code { kind, message, .. })) => (kind, message.to_string()),
        other => panic!("expected CodeEE, got {other:?}"),
    }
}

fn expect_exec_err(r: Result<i64, CallError>) -> (ExecErrorKind, String) {
    match r {
        Err(CallError::Erb(ErbError::Exec { kind, message, .. })) => (kind, message.to_string()),
        other => panic!("expected Exec error, got {other:?}"),
    }
}

fn keyword_table(entries: &[(&str, u32)]) -> KeywordTable {
    let mut t = KeywordTable::new();
    for &(kw, idx) in entries {
        t.insert_keyword(kw, idx);
    }
    t
}

/// 全局整型用户变量表（单变量，`base = 0`，对应 `VarRef::GlobalInt(0)`）。
fn global_int_dim(name: &str, rank: u8, dims: [u32; 3]) -> NamedVarTable {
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

fn getnum(
    named: &NamedVarTable,
    tables: &KeywordTables,
    kw: &str,
    dim: Option<i64>,
) -> Result<i64, CallError> {
    run_expr(named.clone(), (16, 0), tables.clone(), |b| {
        let v = b.var_expr(VarRef::GlobalInt(0));
        let k = b.str_const(kw);
        if let Some(d) = dim {
            let de = b.int_const(d);
            b.add_func_call("GETNUM", &[v, k, de])
        } else {
            b.add_func_call("GETNUM", &[v, k])
        }
    })
}

fn getnum_sys(
    tables: &KeywordTables,
    sys_name: &str,
    kw: &str,
    dim: Option<i64>,
) -> Result<i64, CallError> {
    run_expr(NamedVarTable::new(0, 0, 0), (16, 0), tables.clone(), |b| {
        let rec = b.add_sys_ref(sys_name, &[]);
        let v = b.var_expr(VarRef::SysInt(rec));
        let k = b.str_const(kw);
        if let Some(d) = dim {
            let de = b.int_const(d);
            b.add_func_call("GETNUM", &[v, k, de])
        } else {
            b.add_func_call("GETNUM", &[v, k])
        }
    })
}

fn getnumb(
    named: NamedVarTable,
    tables: &KeywordTables,
    name: &str,
    kw: &str,
) -> Result<i64, CallError> {
    run_expr(named, (16, 0), tables.clone(), |b| {
        let n = b.str_const(name);
        let k = b.str_const(kw);
        b.add_func_call("GETNUMB", &[n, k])
    })
}

/// ERDNAME 结果与期望串做相等比较：返回 1 = 相等，0 = 不等（经 `EXPR_EQ` 整型化）。
fn erdname_eq(
    named: &NamedVarTable,
    tables: &KeywordTables,
    sys_name: Option<&str>,
    value: ExprArg,
    dim: Option<i64>,
    expected: &str,
) -> Result<i64, CallError> {
    run_expr(named.clone(), (16, 0), tables.clone(), |b| {
        let v = match sys_name {
            Some(n) => {
                let rec = b.add_sys_ref(n, &[]);
                b.var_expr(VarRef::SysInt(rec))
            }
            None => b.var_expr(VarRef::GlobalInt(0)),
        };
        let val = match value {
            ExprArg::Const(n) => b.int_const(n),
            ExprArg::Add(a, b2) => {
                let ea = b.int_const(a);
                let eb = b.int_const(b2);
                b.add_expr(EXPR_ADD, ea, eb)
            }
            ExprArg::Str(s) => b.str_const(s),
        };
        let mut args = vec![v, val];
        if let Some(d) = dim {
            let de = b.int_const(d);
            args.push(de);
        }
        let call = b.add_func_call("ERDNAME", &args);
        let want = b.str_const(expected);
        b.add_expr(EXPR_EQ, call, want)
    })
}

enum ExprArg {
    Const(i64),
    Add(i64, i64),
    Str(&'static str),
}

// ---- GETNUM：用户 ERD（2 维 @n / 省略后缀 / 越界 / 大小写 / 空关键字）----

#[test]
fn getnum_user_erd_two_dim_suffix_and_lookup() {
    let named = global_int_dim("AME", 2, [2, 3, 0]);
    let mut tables = KeywordTables::new();
    tables.set_erd("AME@1", keyword_table(&[("A", 1), ("X", 1)]));
    tables.set_erd("AME@2", keyword_table(&[("B", 2), ("Y", 2)]));

    // 显式 @dim 命中（dim = 1 起，C# `Identifier.Name + "@" + arguments[2].GetIntValue`）。
    assert_eq!(getnum(&named, &tables, "X", Some(1)).expect("ok"), 1);
    assert_eq!(getnum(&named, &tables, "Y", Some(2)).expect("ok"), 2);
    // 省略后缀 → 裸名键 `AME` 无表 → -1。
    assert_eq!(getnum(&named, &tables, "X", None).expect("ok"), -1);
    // 错维：X 只在 @1，B 只在 @2。
    assert_eq!(getnum(&named, &tables, "X", Some(2)).expect("ok"), -1);
    assert_eq!(getnum(&named, &tables, "B", Some(1)).expect("ok"), -1);
    // 后缀不做范围校验：@0 / @9 拼串后落空 → -1。
    assert_eq!(getnum(&named, &tables, "X", Some(0)).expect("ok"), -1);
    assert_eq!(getnum(&named, &tables, "X", Some(9)).expect("ok"), -1);
    // 关键字比较大小写敏感；空关键字不命中。
    assert_eq!(getnum(&named, &tables, "x", Some(1)).expect("ok"), -1);
    assert_eq!(getnum(&named, &tables, "", Some(1)).expect("ok"), -1);
    // third arg 非 Int 值视为无后缀（Kotlin `as? IntV`）→ 裸名键落空。
    let r = run_expr(named.clone(), (16, 0), tables.clone(), |b| {
        let v = b.var_expr(VarRef::GlobalInt(0));
        let k = b.str_const("X");
        let d = b.str_const("1");
        b.add_func_call("GETNUM", &[v, k, d])
    });
    assert_eq!(r.expect("ok"), -1);
}

#[test]
fn getnum_user_one_dim_and_declared_name_case_fold() {
    // 声明小写 `ame`：镜像 ERD 键规范大写 `AME`；GETNUM 取 VarRef 名后规范大写查表。
    let named = global_int_dim("ame", 1, [4, 0, 0]);
    let mut tables = KeywordTables::new();
    tables.set_erd("AME", keyword_table(&[("K", 5)]));
    assert_eq!(getnum(&named, &tables, "K", None).expect("ok"), 5);
    // 1 维变量显式给后缀 → `AME@1` 无表 → -1（原版同：1 维只有裸名键）。
    assert_eq!(getnum(&named, &tables, "K", Some(1)).expect("ok"), -1);
    // 空表（默认）→ -1，不依赖外部数据。
    assert_eq!(
        getnum(&named, &KeywordTables::default(), "K", None).expect("ok"),
        -1
    );
}

#[test]
fn getnum_first_arg_non_ref_is_code_error() {
    let r = run_expr(NamedVarTable::new(0, 0, 0), (16, 0), KeywordTables::new(), |b| {
        let s = b.str_const("ABL");
        let k = b.str_const("A");
        b.add_func_call("GETNUM", &[s, k])
    });
    let (kind, msg) = expect_code_err(r);
    assert_eq!(kind, CodeErrorKind::Other);
    assert_eq!(msg, "函数 GETNUM 的第 1 个参数必须是变量引用");
}

// ---- GETNUM：系统 CSV 表（lookup_keyword → spec.table）与关系路由 ----

#[test]
fn getnum_system_csv_and_by_dim_table() {
    let mut tables = KeywordTables::new();
    let mut abl = KeywordTable::new();
    abl.insert_name(0, "A");
    abl.insert_name(1, "B");
    abl.insert_keyword("a", 2); // 小写关键字须精确命中
    tables.set_csv("ABL", abl);
    tables.set_csv("CDFLAG1", keyword_table(&[("ON", 7)]));
    tables.set_csv("CDFLAG2", keyword_table(&[("Z", 9)]));

    // 直接 ABL 表。
    assert_eq!(getnum_sys(&tables, "ABL", "A", None).expect("ok"), 0);
    assert_eq!(getnum_sys(&tables, "ABL", "B", None).expect("ok"), 1);
    assert_eq!(getnum_sys(&tables, "ABL", "a", None).expect("ok"), 2);
    // 关键字大小写敏感：ABL 无大写 "a" 之外的别名；空关键字/未知关键字 → -1。
    assert_eq!(getnum_sys(&tables, "ABL", "b", None).expect("ok"), -1);
    assert_eq!(getnum_sys(&tables, "ABL", "", None).expect("ok"), -1);
    assert_eq!(getnum_sys(&tables, "ABL", "NOPE", None).expect("ok"), -1);
    // 第三参对系统第一跳无影响（只影响 ERD 键后缀）。
    assert_eq!(getnum_sys(&tables, "ABL", "A", Some(5)).expect("ok"), 0);
    // 系统名大小写不敏感（`sys.resolve` 归一）→ 大写/小写都走系统表。
    assert_eq!(getnum_sys(&tables, "abl", "B", None).expect("ok"), 1);
    // by_dim 系统变量（CDFLAG → spec.table = CDFLAG1）由 store 布局表选表，不在 exec 手写。
    assert_eq!(getnum_sys(&tables, "CDFLAG", "ON", None).expect("ok"), 7);
    // CDFLAGNAME2 → CDFLAG2。
    assert_eq!(getnum_sys(&tables, "CDFLAGNAME2", "Z", None).expect("ok"), 9);
    // 无 KeywordSpec 的系统变量（MONEY）→ -1。
    assert_eq!(getnum_sys(&tables, "MONEY", "A", None).expect("ok"), -1);
}

#[test]
fn getnum_relation_names_route_and_gate() {
    let mut tables = KeywordTables::new();
    tables.set_csv("ABL", keyword_table(&[("A", 0)]));
    // 路由名单（NAME/CALLNAME/RELATION）→ CharacterPort 未接线：显式 UnsupportedExpression。
    let name_var = global_int_dim("NAME", 1, [4, 0, 0]);
    let r = getnum(&name_var, &tables, "A", None);
    let (kind, msg) = expect_exec_err(r);
    assert_eq!(kind, ExecErrorKind::UnsupportedExpression);
    assert!(msg.contains("CharacterPort"), "msg={msg}");
    // 门控名单（NICKNAME/MASTERNAME）snake 4.981 开关 = 关 → 恒 -1（不报错）。
    let nick = global_int_dim("NICKNAME", 1, [4, 0, 0]);
    assert_eq!(getnum(&nick, &tables, "A", None).expect("ok"), -1);
    // 大小写不敏感地判名单（`relation` 小写也按 RELATION 路由）。
    let rel = global_int_dim("relation", 1, [4, 0, 0]);
    let (kind, _) = expect_exec_err(getnum(&rel, &tables, "A", None));
    assert_eq!(kind, ExecErrorKind::UnsupportedExpression);
}

// ---- GETNUMB ----

#[test]
fn getnumb_system_table_raw_erd_and_errors() {
    let mut tables = KeywordTables::new();
    tables.set_csv("ABL", keyword_table(&[("A", 0), ("B", 1)]));
    tables.set_erd("AME", keyword_table(&[("X", 3)]));
    tables.set_erd("AME@1", keyword_table(&[("X", 4)]));
    let empty_named = NamedVarTable::new(0, 0, 0);

    // 系统变量经第一跳（变量名校验大小写不敏感）。
    assert_eq!(
        getnumb(empty_named.clone(), &tables, "ABL", "A").expect("ok"),
        0
    );
    assert_eq!(
        getnumb(empty_named.clone(), &tables, "abl", "B").expect("ok"),
        1
    );
    assert_eq!(
        getnumb(empty_named.clone(), &tables, "ABL", "b").expect("ok"),
        -1
    );

    // 无效变量名 → CodeEE（产品文案，`specs/error-texts.yaml:1744`）。
    let r = getnumb(empty_named.clone(), &tables, "NO_SUCH_VAR_Q", "A");
    let (kind, msg) = expect_code_err(r);
    assert_eq!(kind, CodeErrorKind::Other);
    assert_eq!(msg, "函数 GETNUMB：第 1 个参数(\"NO_SUCH_VAR_Q\")不是变量名");

    // C# raw 口径（分歧②）：ERD 键 = 实参原串，不做大写归一。
    let named = global_int_dim("ame", 1, [4, 0, 0]);
    assert_eq!(
        getnumb(named.clone(), &tables, "AME", "X").expect("ok"),
        3,
        "raw uppercase arg hits ERD key AME"
    );
    assert_eq!(
        getnumb(named.clone(), &tables, "ame", "X").expect("ok"),
        -1,
        "raw lowercase arg misses uppercase ERD key (C# semantics)"
    );
    // 多维表（加载器只登记 `AME@1`/`AME@2`，无裸 `AME` 键）在 GETNUMB（无维度参数）恒 -1。
    let named2 = global_int_dim("ame", 2, [2, 3, 0]);
    let mut tables2 = KeywordTables::new();
    tables2.set_erd("AME@1", keyword_table(&[("X", 4)]));
    tables2.set_erd("AME@2", keyword_table(&[("X", 4)]));
    assert_eq!(
        getnumb(named2, &tables2, "AME", "X").expect("ok"),
        -1
    );

    // 用户变量声明不受支持 → 显式错误（不静默 -1）。
    let mut unsupported = NamedVarTable::new(0, 0, 0);
    unsupported.insert_global(
        "REFV",
        NamedVarLookup::Unsupported("REF is not supported".to_string()),
    );
    let r = getnumb(unsupported, &tables, "REFV", "X");
    let (kind, msg) = expect_exec_err(r);
    assert_eq!(kind, ExecErrorKind::UnsupportedExpression);
    assert!(msg.contains("REF is not supported"), "msg={msg}");

    // 非字符串实参 → CodeEE 类型错误（Kotlin `requiredStrArg` → `sv`）。
    let r = run_expr(empty_named.clone(), (16, 0), tables.clone(), |b| {
        let a = b.int_const(1);
        let k = b.str_const("A");
        b.add_func_call("GETNUMB", &[a, k])
    });
    let (kind, msg) = expect_code_err(r);
    assert_eq!(kind, CodeErrorKind::Other);
    assert_eq!(msg, "函数参数类型错误：需要字符串");
}

#[test]
fn getnumb_relation_names_route_and_gate() {
    let named = global_int_dim("NAME", 1, [4, 0, 0]);
    let (kind, msg) = expect_exec_err(getnumb(named.clone(), &KeywordTables::new(), "NAME", "A"));
    assert_eq!(kind, ExecErrorKind::UnsupportedExpression);
    assert!(msg.contains("CharacterPort"), "msg={msg}");
    let nick = global_int_dim("NICKNAME", 1, [4, 0, 0]);
    assert_eq!(
        getnumb(nick, &KeywordTables::new(), "NICKNAME", "A").expect("ok"),
        -1
    );
}

// ---- ERDNAME ----

#[test]
fn erdname_erd_reverse_first_match_and_system_empty() {
    let named = global_int_dim("AME", 2, [2, 3, 0]);
    let mut tables = KeywordTables::new();
    tables.set_erd("AME", keyword_table(&[("K", 5), ("L", 5)]));
    tables.set_erd("AME@1", keyword_table(&[("A", 1), ("B", 2)]));
    tables.set_csv("ABL", keyword_table(&[("A", 0)]));

    // 2 维 @1：value 1 → "A"，value 2 → "B"。
    assert_eq!(
        erdname_eq(&named, &tables, None, ExprArg::Const(1), Some(1), "A").expect("ok"),
        1
    );
    assert_eq!(
        erdname_eq(&named, &tables, None, ExprArg::Const(2), Some(1), "B").expect("ok"),
        1
    );
    // 省略后缀 → 键 `AME`：value 5 命中首个登记条目 "K"（插入序 FirstOrDefault）。
    assert_eq!(
        erdname_eq(&named, &tables, None, ExprArg::Const(5), None, "K").expect("ok"),
        1
    );
    // value 1 在 `AME` 表无对应 → 空串。
    assert_eq!(
        erdname_eq(&named, &tables, None, ExprArg::Const(1), None, "").expect("ok"),
        1
    );
    // 负数 / 越界 → 空串。
    assert_eq!(
        erdname_eq(&named, &tables, None, ExprArg::Const(-1), Some(1), "").expect("ok"),
        1
    );
    assert_eq!(
        erdname_eq(&named, &tables, None, ExprArg::Const(99), Some(1), "").expect("ok"),
        1
    );
    // 第三参非整型 → 无后缀（键 `AME`，value 1 落空）→ 空串。
    assert_eq!(
        erdname_eq(&named, &tables, None, ExprArg::Const(1), Some(1), "A").expect("ok"),
        1
    );
    // 第二参非常量表达式：1+1=2 → @1 命中 "B"（实参正常求值）。
    assert_eq!(
        erdname_eq(&named, &tables, None, ExprArg::Add(1, 1), Some(1), "B").expect("ok"),
        1
    );
    // 第二参非整型（字符串）→ 空串（Kotlin `as? IntV ?: ""`）。
    assert_eq!(
        erdname_eq(&named, &tables, None, ExprArg::Str("1"), Some(1), "").expect("ok"),
        1
    );
    // 分歧①（取 C#）：系统变量 `ABL` 有 CSV 表也不反查（只查 ERD 字典 → 空串）。
    assert_eq!(
        erdname_eq(&NamedVarTable::new(0, 0, 0), &tables, Some("ABL"), ExprArg::Const(0), None, "")
            .expect("ok"),
        1
    );
    // 未知/未登记变量 → 空串。
    assert_eq!(
        erdname_eq(&named, &tables, None, ExprArg::Const(7), Some(9), "").expect("ok"),
        1
    );
}

#[test]
fn erdname_first_arg_non_ref_is_code_error() {
    let r = run_expr(NamedVarTable::new(0, 0, 0), (16, 0), KeywordTables::new(), |b| {
        let s = b.str_const("AME");
        let v = b.int_const(1);
        b.add_func_call("ERDNAME", &[s, v])
    });
    let (kind, msg) = expect_code_err(r);
    assert_eq!(kind, CodeErrorKind::Other);
    assert_eq!(msg, "函数 ERDNAME 的第 1 个参数必须是变量引用");
}

// ---- FlatStmtSource 新增默认方法（FlatImage 路径）--------

#[test]
fn flat_image_keyword_var_meta_decls_and_expr_ref() {
    let named = global_int_dim("ame", 2, [2, 3, 0]);
    let mut b = ProgramBuilder::new();
    let v = b.var_expr(VarRef::GlobalInt(0));
    let k = b.str_const("X");
    let call = b.add_func_call("GETNUM", &[v, k]);
    let sys_rec = b.add_sys_ref("ABL", &[]);
    let sys_expr = b.var_expr(VarRef::SysInt(sys_rec));
    let lit = b.str_const("ABL");
    b.globals(16, 0);
    let entry = b.stmt_count();
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: call,
        },
    );
    let ret_val = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: ret_val });
    let end = b.stmt_count();
    let mut m = meta();
    m.entry = entry;
    m.end = end;
    b.add_func(m);
    b.set_named_vars(named.clone());
    let img = b.finish().expect("valid image");

    // keyword_var：大小写不敏感查名，名称统一大写（`KeywordVarMeta.name` 契约）。
    assert_eq!(
        img.keyword_var("ame", 0),
        KeywordVarLookup::Found(KeywordVarMeta {
            name: "AME".to_string(),
            rank: 2,
            dims: [2, 3, 0],
            is_chara_data: false,
            is_user: true,
        })
    );
    assert_eq!(
        img.keyword_var("AME", 0),
        KeywordVarLookup::Found(KeywordVarMeta {
            name: "AME".to_string(),
            rank: 2,
            dims: [2, 3, 0],
            is_chara_data: false,
            is_user: true,
        })
    );
    assert_eq!(img.keyword_var("NOPE", 0), KeywordVarLookup::Missing);

    // keyword_var_decls：全部用户 #DIM 声明（大写名、按名去重）。
    let decls = img.keyword_var_decls();
    assert_eq!(decls.len(), 1);
    assert_eq!(decls[0].name, "AME");
    assert_eq!(decls[0].rank, 2);
    assert!(!decls[0].is_chara_data && decls[0].is_user);

    // expr_var_ref：GlobalInt(0) → 声明原名；Sys 记录 → 系统名串。
    let expr_rec = img.expr(call);
    assert_eq!(expr_rec.kind, rusera_vm_exec::EXPR_FUNC_CALL);
    let call_rec = img.call_expr(expr_rec.a);
    let arg0 = img.call_arg(call_rec.arg_start);
    let arg1 = img.call_arg(call_rec.arg_start + 1);
    let r0 = img.expr_var_ref(arg0, 0).expect("global ref name");
    assert_eq!(r0.name, "ame");
    assert!(!r0.is_system);
    assert!(img.expr_var_ref(arg1, 0).is_none(), "string const is not a var ref");
    let rs = img.expr_var_ref(sys_expr, 0).expect("sys ref name");
    assert_eq!(rs.name, "ABL");
    assert!(rs.is_system);
    let _ = lit;
}

#[test]
fn kernel_exec_default_keyword_tables_empty_and_setter_roundtrip() {
    let img = build_image(NamedVarTable::new(0, 0, 0), (16, 0), |b| b.int_const(0));
    let mut exec = KernelExec::new(img, ExecConfig::default());
    assert!(exec.keyword_tables().is_empty());
    let mut tables = KeywordTables::new();
    tables.set_csv("ABL", keyword_table(&[("A", 0)]));
    exec.set_keyword_tables(tables);
    assert_eq!(exec.keyword_tables().csv_lookup("ABL", "A"), Some(0));
}
