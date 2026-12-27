//! lane K4 定向单测：M3a 表达式补全（NaN 比较、MIN%-1、前/后缀自增自减、
//! 关键字下标编码与 runtime 缺口报错、扩展表达式往返编解码）。
//! 锚：`core-vm/.../expr/Expr.kt` 的 `Binary.getIntValue`/`floatCompareToLong`/`Unary`/`UnaryAfter`/`KeywordIndexArg`。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    ledger, ledger_summary, unregistered_statement_names, Coverage, ExecConfig, FlatStmtSource,
    FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome, VarRef, YieldKind, EXPR_AND,
    EXPR_DEC, EXPR_DEC_AFTER, EXPR_EQ, EXPR_GE, EXPR_GT, EXPR_INC, EXPR_INC_AFTER, EXPR_LE,
    EXPR_LT, EXPR_MOD, EXPR_NE, OP_ASSIGN, OP_RETURN,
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

fn return_int(out: &StepOutcome) -> i64 {
    match out.kind {
        YieldKind::Returned {
            has_value: true,
            int,
            ..
        } => int,
        ref k => panic!("expected Returned, got {k:?}"),
    }
}

#[test]
fn k4_nan_comparison_follows_ieee() {
    // Kotlin floatCompareToLong（Expr.kt:1000-1050）：NaN == x false，NaN != x true，
    // 其余 < <= > >= 一律 false（不是类型错误）。
    let mut b = ProgramBuilder::new();
    b.globals(6, 0);
    let nan = b.float_const(f64::NAN);
    let one = b.float_const(1.0);
    let eq = b.binary(EXPR_EQ, nan, one);
    let ne = b.binary(EXPR_NE, nan, one);
    let lt = b.binary(EXPR_LT, nan, one);
    let le = b.binary(EXPR_LE, nan, one);
    let gt = b.binary(EXPR_GT, nan, one);
    let ge = b.binary(EXPR_GE, nan, one);
    b.add_func(meta("MAIN", 0, 7));
    for (i, e) in [eq, ne, lt, le, gt, ge].into_iter().enumerate() {
        b.add_stmt(
            OP_ASSIGN,
            Site::Assign {
                dst: VarRef::GlobalInt(i as u32),
                expr: e,
            },
        );
    }
    let zero = b.int_const(0);
    let one_i = b.int_const(1);
    let g0v = b.var_expr(VarRef::GlobalInt(0));
    let mut acc = b.binary(EXPR_EQ, g0v, zero);
    let g1v = b.var_expr(VarRef::GlobalInt(1));
    let c1 = b.binary(EXPR_EQ, g1v, one_i);
    acc = b.binary(EXPR_AND, acc, c1);
    for i in 2..=5u32 {
        let giv = b.var_expr(VarRef::GlobalInt(i));
        let ci = b.binary(EXPR_EQ, giv, zero);
        acc = b.binary(EXPR_AND, acc, ci);
    }
    b.add_stmt(OP_RETURN, Site::Return { expr: acc });
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("NaN comparisons must not error");
    assert_eq!(return_int(&out), 1);
}

#[test]
fn k4_int_min_mod_minus_one_is_zero() {
    // Kotlin Binary MOD：`l % r`，Long.MIN % -1 == 0（无告警）；只有 DIV 抛「除算溢出」。
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let min = b.int_const(i64::MIN);
    let m1 = b.int_const(-1);
    let m = b.binary(EXPR_MOD, min, m1);
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: m });
    let zero = b.int_const(0);
    let g0v = b.var_expr(VarRef::GlobalInt(0));
    let chk = b.binary(EXPR_EQ, g0v, zero);
    b.add_stmt(OP_RETURN, Site::Return { expr: chk });
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("MIN % -1 must be 0");
    assert_eq!(return_int(&out), 1);
    assert_eq!(exec.arithmetic_warning_count(), 0);
}

#[test]
fn k4_prefix_and_postfix_inc_dec() {
    // Unary(INC/DEC) 返回新值；UnaryAfter 返回旧值（Expr.kt:647-782）。
    let mut b = ProgramBuilder::new();
    b.globals(5, 0);
    let five = b.int_const(5);
    let seven = b.int_const(7);
    let six = b.int_const(6);
    let g0 = VarRef::GlobalInt(0);
    let inc = b.inc_dec(EXPR_INC, g0);
    b.add_func(meta("MAIN", 0, 7));
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: five });
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(1), expr: inc });
    let inc_after = b.inc_dec(EXPR_INC_AFTER, g0);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(2), expr: inc_after });
    // 此刻 g0=7, g1=6, g2=6；立刻折算成检查值落 g3。
    let ga = b.var_expr(VarRef::GlobalInt(0));
    let mut acc = b.binary(EXPR_EQ, ga, seven);
    let gb = b.var_expr(VarRef::GlobalInt(1));
    let cb = b.binary(EXPR_EQ, gb, six);
    acc = b.binary(EXPR_AND, acc, cb);
    let gc = b.var_expr(VarRef::GlobalInt(2));
    let cc = b.binary(EXPR_EQ, gc, six);
    acc = b.binary(EXPR_AND, acc, cc);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(3), expr: acc });
    // 再用 DEC/DEC_AFTER：dec→g0=6（g1=6），dec_after→g0=5（g2=6）。
    let dec = b.inc_dec(EXPR_DEC, g0);
    let dec_after = b.inc_dec(EXPR_DEC_AFTER, g0);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(1), expr: dec });
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(2), expr: dec_after });
    let five2 = b.int_const(5);
    let gd = b.var_expr(VarRef::GlobalInt(0));
    let c4 = b.binary(EXPR_EQ, gd, five2);
    let ge2 = b.var_expr(VarRef::GlobalInt(1));
    let c5 = b.binary(EXPR_EQ, ge2, six);
    let gf = b.var_expr(VarRef::GlobalInt(2));
    let c6 = b.binary(EXPR_EQ, gf, six);
    let mut acc2 = b.binary(EXPR_AND, c4, c5);
    acc2 = b.binary(EXPR_AND, acc2, c6);
    let g3v = b.var_expr(VarRef::GlobalInt(3));
    let all = b.binary(EXPR_AND, g3v, acc2);
    b.add_stmt(OP_RETURN, Site::Return { expr: all });
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("inc/dec");
    assert_eq!(return_int(&out), 1);
    assert_eq!(exec.arithmetic_warning_count(), 0);
}

#[test]
fn k4_post_inc_at_max_saturates_and_returns_max_minus_one() {
    // Kotlin UnaryAfter：newVal = SafeAdd(MAX, 1) 饱和到 MAX 并告警；返回 newVal - 1。
    let mut b = ProgramBuilder::new();
    b.globals(2, 0);
    let max = b.int_const(i64::MAX);
    let g0 = VarRef::GlobalInt(0);
    let inc_after = b.inc_dec(EXPR_INC_AFTER, g0);
    b.add_func(meta("MAIN", 0, 3));
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: max });
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(1), expr: inc_after });
    let emax = b.int_const(i64::MAX);
    let emaxm1 = b.int_const(i64::MAX - 1);
    let gx = b.var_expr(VarRef::GlobalInt(0));
    let c0 = b.binary(EXPR_EQ, gx, emax);
    let gy = b.var_expr(VarRef::GlobalInt(1));
    let c1 = b.binary(EXPR_EQ, gy, emaxm1);
    let acc = b.binary(EXPR_AND, c0, c1);
    b.add_stmt(OP_RETURN, Site::Return { expr: acc });
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("saturating post-inc");
    assert_eq!(return_int(&out), 1);
    assert_eq!(exec.arithmetic_warning_count(), 1);
}

#[test]
fn k4_keyword_index_evaluates_keyword_and_reports_runtime_requirement() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let kw = b.str_const("Alice");
    let e = b.keyword_index("RELATION", 1, kw);
    b.add_func(meta("MAIN", 0, 2));
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: e });
    let g0 = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g0 });
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    let err = exec.call_function("MAIN", 100, 0).unwrap_err();
    match err.erb() {
        Some(ErbError::Exec { kind, .. }) => assert_eq!(*kind, ExecErrorKind::UnsupportedExpression),
        other => panic!("expected Exec(UnsupportedExpression), got {other:?}"),
    }
    let msg = err.to_string();
    assert!(msg.contains("RELATION") && msg.contains("dim=1") && msg.contains("Alice"), "{msg}");
}

#[test]
fn k4_new_expr_kinds_roundtrip_encode_decode() {
    let mut b = ProgramBuilder::new();
    b.globals(2, 0);
    let max = b.int_const(i64::MAX);
    let g0 = VarRef::GlobalInt(0);
    let after = b.inc_dec(EXPR_INC_AFTER, g0);
    b.add_func(meta("MAIN", 0, 3));
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: max });
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(1), expr: after });
    let emaxm1 = b.int_const(i64::MAX - 1);
    let gz = b.var_expr(VarRef::GlobalInt(1));
    let chk = b.binary(EXPR_EQ, gz, emaxm1);
    b.add_stmt(OP_RETURN, Site::Return { expr: chk });
    let bytes = b.encode().unwrap();
    let img2 = ProgramBuilder::decode(&bytes).unwrap();
    let expr_count = img2.expr_count();
    assert!((0..expr_count).any(|i| img2.expr(i).kind == EXPR_INC_AFTER));
    let mut exec = KernelExec::new(img2, ExecConfig::default());
    let out = exec.call_function("MAIN", 100, 0).expect("roundtrip");
    assert_eq!(return_int(&out), 1);
}

#[test]
fn k4_ledger_covers_all_250_with_explicit_basis() {
    let rows = ledger();
    assert_eq!(rows.len(), 250, "台账必须逐行覆盖 OPCODES 250 槽");
    assert!(
        unregistered_statement_names().is_empty(),
        "语句槽未逐项登记：{:?}",
        unregistered_statement_names()
    );
    let fallback = "缺失：语句面未挂槽（见产物缺口表）";
    for r in &rows {
        assert!(!r.carrier.is_empty(), "{} 缺依据", r.name);
        assert_ne!(r.carrier, fallback, "{} 走通用兜底，未逐项登记依据", r.name);
        if !r.class.is_statement_class() {
            assert_eq!(
                r.coverage,
                Coverage::CompileOnly,
                "非语句槽 {} 必须登记 compile_only",
                r.name
            );
        }
    }
    let s = ledger_summary();
    assert_eq!(s.total, 250);
    assert_eq!(s.total, s.implemented + s.partial + s.pending + s.compile_only);
    assert_eq!(
        (s.implemented, s.partial, s.pending, s.compile_only),
        (144, 10, 0, 96),
        "台账计数应与逐项登记一致（10 条在册 Partial 见 dispatch_audit）"
    );
    let by = |n: &str| {
        rows.iter()
            .find(|r| r.name == n)
            .unwrap_or_else(|| panic!("missing {n}"))
    };
    // compile_only 的语句槽要有依据锚：FUNC 定义头、DO_NOTHING 别名 marker
    assert_eq!(by("FUNC").coverage, Coverage::CompileOnly);
    assert!(by("FUNC").carrier.contains("OpcodeTable.kt:386"), "{}", by("FUNC").carrier);
    assert_eq!(by("DO_NOTHING").coverage, Coverage::CompileOnly);
    assert!(by("DO_NOTHING").carrier.contains("无运行时行为"), "{}", by("DO_NOTHING").carrier);
    // 非语句槽依据指向适配器/fused 降级
    assert_eq!(by("_JUMP").coverage, Coverage::CompileOnly);
    assert!(by("_JUMP").carrier.contains("OP_JUMP"), "{}", by("_JUMP").carrier);
    assert_eq!(by("_CALL_BY_NAME").coverage, Coverage::CompileOnly);
    assert!(by("_CALL_BY_NAME").carrier.contains("OP_CALLFORM"), "{}", by("_STK_ADD").carrier);
    assert!(by("_STK_ADD").carrier.contains("表达式"), "{}", by("_STK_ADD").carrier);
    // Pending 行必须写明缺口类别（「未接：」开头），不是空话
    for r in &rows {
        if r.coverage == Coverage::Pending {
            assert!(r.carrier.starts_with("未接："), "{}: {}", r.name, r.carrier);
        }
    }
    let tsv = rusera_vm_exec::ledger_tsv();
    assert_eq!(tsv.lines().count(), 251, "表头 + 250 行");
}
