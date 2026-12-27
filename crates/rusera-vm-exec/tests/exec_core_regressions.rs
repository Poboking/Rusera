//! Rust 执行核心回归：JUMP 原地换帧、GETVAR 与主表达式单一语义、动态 LOCAL 窗口。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallArgSpec, CallError, ExecConfig, FuncMeta, KernelExec, NamedVar, NamedVarLookup,
    NamedVarTable, ParamSlot, ParamTarget, ProgramBuilder, Site, StepOutcome, VarRef, YieldKind,
    EXPR_ADD, EXPR_DIV, EXPR_EQ, EXPR_GT, EXPR_INC_AFTER, EXPR_LE, EXPR_MOD, EXPR_MUL, EXPR_NE,
    EXPR_NEG, EXPR_REF_ARG, EXPR_STR_ADD, EXPR_SUB, NO_DST, NO_EXPR, OP_ASSIGN, OP_CALL_TYPED,
    OP_ADDCHARA, OP_FOR, OP_JUMP_IF_FALSE, OP_NEXT, OP_RETURN, OP_SET_FONT, TAIL_CALL_DST, VAR_GLOBAL_INT, VAR_GLOBAL_STR,
    VAR_LOCAL_INT, VAR_LOCAL_STR,
};
use rusera_vm_types::ErbError;
use rusera_vm_ports::BudgetClass;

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
        ref k => panic!("expected Returned(int), got {k:?}"),
    }
}

fn one_spec(b: &mut ProgramBuilder, expr: u32) -> u32 {
    b.add_call_arg_spec(CallArgSpec {
        expr,
        present: true,
    })
}

fn ref_spec(b: &mut ProgramBuilder, name: &str) -> (u32, u32) {
    let sid = b.push_string(name);
    let expr = b.add_expr(EXPR_REF_ARG, sid, 0);
    (expr, one_spec(b, expr))
}

fn int_arg0_param() -> ParamSlot {
    ParamSlot {
        target: ParamTarget::ArgInt(0),
        is_str: false,
        is_ref: false,
        ref_scalar: false,
    }
}

fn ref_param(base: u32) -> ParamSlot {
    ParamSlot {
        target: ParamTarget::Var(VarRef::LocalInt(base)),
        is_str: false,
        is_ref: true,
        ref_scalar: true,
    }
}

/// >256 层尾递归：T(n) 在 n>0 时 JUMP 尾调 T(n-1)，n==0 返回 42；MAIN 普通调用 T。
/// 断言返回直达 MAIN、最大深度恒为 2、Variables 峰值只含 MAIN+T 各一份且返回后归零。
fn run_tail_countdown(n: i64) -> (StepOutcome, rusera_vm_exec::ExecStats) {
    let mut b = ProgramBuilder::new();
    let arg = b.var_expr(VarRef::ArgInt(0));
    let zero = b.int_const(0);
    let cond = b.binary(EXPR_GT, arg, zero);
    let one = b.int_const(1);
    let sub = b.binary(EXPR_SUB, arg, one);
    let tail_spec = one_spec(&mut b, sub);
    let answer = b.int_const(42);
    b.add_stmt(
        OP_JUMP_IF_FALSE,
        Site::JumpIfFalse { expr: cond, target: 2 },
    );
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 0,
            spec_start: tail_spec,
            spec_len: 1,
            dst: TAIL_CALL_DST,
            ret_str: false,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: answer });

    let start = b.int_const(n);
    let main_spec = one_spec(&mut b, start);
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 0,
            spec_start: main_spec,
            spec_len: 1,
            dst: 0,
            ret_str: false,
        },
    );
    let ret = b.var_expr(VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: ret });

    let mut t = meta("T", 0, 3);
    t.local_int = 4;
    t.arg_int = 1;
    t.int_required = 1;
    let mut main = meta("MAIN", 3, 5);
    main.local_int = 1;
    b.add_func(t);
    b.add_func(main);
    b.set_func_params(0, vec![int_arg0_param()]);
    b.set_func_param_defaults(0, vec![None]);
    let mut exec = KernelExec::new(b.finish().expect("valid tail image"), ExecConfig::default());
    let out = exec
        .call_function("MAIN", 100_000, 0)
        .expect("tail recursion must not hit MAX_CALL_DEPTH");
    (out, exec.stats())
}

#[test]
fn tail_call_reuses_frame_past_256_levels_and_releases_variables() {
    let (out300, st300) = run_tail_countdown(300);
    assert_eq!(return_int(&out300), 42, "尾调最终 RETURN 必须直达最初调用者");
    assert_eq!(st300.max_depth, 2, "MAIN + 唯一复用帧；不得增长到 256 深度");
    assert_eq!(st300.calls, 302, "MAIN + 首次进入 T + 300 次尾调");
    assert_eq!(st300.returns, 2, "仅 T 实际返回与 MAIN 返回；尾调不积累返回帧");
    let variables = BudgetClass::Variables.index();
    assert_eq!(
        st300.class_committed[variables], 0,
        "返回后 Variables 预算必须全部释放"
    );
    assert_eq!(
        st300.heap_peak, 48,
        "峰值只含 MAIN 8B + T 40B；旧帧在申请新帧前已释放"
    );
    let (out600, st600) = run_tail_countdown(600);
    assert_eq!(return_int(&out600), 42);
    assert_eq!(st600.max_depth, 2);
    assert_eq!(st600.heap_peak, st300.heap_peak, "峰值不得随尾调深度线性增长");
    assert_eq!(st600.class_committed[variables], 0);
}

/// 尾调必须丢弃被替换函数帧的循环状态，同时保留更外层的正常循环。
#[test]
fn tail_call_drops_replaced_frame_loop_and_keeps_outer_caller_loop() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let zero = b.int_const(0);
    let two = b.int_const(2);
    let hundred = b.int_const(100);
    let rec_outer = b.add_for_rec(Some(VarRef::GlobalInt(0)), zero, two, NO_EXPR);
    let rec_inner = b.add_for_rec(None, zero, hundred, NO_EXPR);
    let answer = b.int_const(7);

    b.add_stmt(OP_FOR, Site::ForInit { rec: rec_outer });
    b.set_for_bounds(rec_outer, 1, 2).unwrap();
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 1,
            spec_start: 0,
            spec_len: 0,
            dst: 0,
            ret_str: false,
        },
    );
    b.add_stmt(OP_NEXT, Site::Next { rec: rec_outer });
    let loop_var = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: loop_var });

    b.add_stmt(OP_FOR, Site::ForInit { rec: rec_inner });
    b.set_for_bounds(rec_inner, 5, 6).unwrap();
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 2,
            spec_start: 0,
            spec_len: 0,
            dst: TAIL_CALL_DST,
            ret_str: false,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: answer });

    let mut main = meta("MAIN", 0, 4);
    main.local_int = 1;
    b.add_func(main);
    b.add_func(meta("T", 4, 6));
    b.add_func(meta("U", 6, 7));

    let mut exec = KernelExec::new(b.finish().expect("valid loop tail image"), ExecConfig::default());
    let out = exec
        .call_function("MAIN", 10_000, 0)
        .expect("被替换帧的循环必须清除，MAIN 的 FOR 必须继续");
    assert_eq!(return_int(&out), 2);
    assert_eq!(exec.global_int(0), Some(2));
    assert_eq!(exec.stats().max_depth, 2, "MAIN → T→U 原地替换，深度不增加");
}

fn named_private(kind: u8, base: u32, len: u32, is_str: bool) -> NamedVarLookup {
    NamedVarLookup::Found(NamedVar {
        kind,
        base,
        len,
        rank: 0,
        dims: [0; 3],
        is_str,
    })
}

/// REF 实参沿尾调转发：T(R) --JUMP--> U(S)，U 经 S 写回时仍落到 MAIN.X；
/// 旧帧的 REF 别名随换帧释放，新帧别名独立重建，返回值直达 MAIN。
#[test]
fn tail_call_rebinds_ref_alias_and_returns_through_replaced_frame() {
    let mut b = ProgramBuilder::new();
    let (_, spec_main) = ref_spec(&mut b, "X");
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 1,
            spec_start: spec_main,
            spec_len: 1,
            dst: NO_DST,
            ret_str: false,
        },
    );
    let x = b.var_expr(VarRef::LocalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: x });

    let (_, spec_tail) = ref_spec(&mut b, "R");
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 2,
            spec_start: spec_tail,
            spec_len: 1,
            dst: TAIL_CALL_DST,
            ret_str: false,
        },
    );

    let ninety_nine = b.int_const(99);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::LocalInt(0),
            expr: ninety_nine,
        },
    );
    let zero = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });

    let mut main = meta("MAIN", 0, 2);
    main.local_int = 1;
    let mut t = meta("T", 2, 3);
    t.local_int = 2;
    let mut u = meta("U", 3, 5);
    u.local_int = 1;
    b.add_func(main);
    b.add_func(t);
    b.add_func(u);
    b.set_func_params(1, vec![ref_param(1)]);
    b.set_func_param_defaults(1, vec![None]);
    b.set_func_params(2, vec![ref_param(0)]);
    b.set_func_param_defaults(2, vec![None]);
    let mut vars = NamedVarTable::new(0, 0, 0);
    vars.insert_private(0, "X", named_private(VAR_LOCAL_INT, 0, 1, false));
    vars.insert_private(1, "R", named_private(VAR_LOCAL_INT, 1, 1, false));
    vars.insert_private(2, "S", named_private(VAR_LOCAL_INT, 0, 1, false));
    b.set_named_vars(vars);

    let mut exec = KernelExec::new(b.finish().expect("valid REF tail image"), ExecConfig::default());
    let out = exec
        .call_function("MAIN", 10_000, 0)
        .expect("tail-forwarded REF must write through to MAIN.X");
    assert_eq!(return_int(&out), 99);
    assert_eq!(
        exec.stats().class_committed[BudgetClass::Variables.index()],
        0,
        "REF 尾调返回后不得残留帧或别名预算"
    );
}

// ---------------------------------------------------------------------------
// L31-P1-2：GETVAR 动态 AST 与主 ExprRec 求值对拍
// ---------------------------------------------------------------------------

fn test_named_globals() -> NamedVarTable {
    let mut t = NamedVarTable::new(0, 0, 0);
    let mut int_var = |name: &str, base: u32, len: u32| {
        t.insert_global(
            name,
            NamedVarLookup::Found(NamedVar {
                kind: VAR_GLOBAL_INT,
                base,
                len,
                rank: 1,
                dims: [len, 0, 0],
                is_str: false,
            }),
        );
    };
    int_var("ARR", 0, 16);
    int_var("A", 16, 16);
    t.insert_global(
        "S",
        NamedVarLookup::Found(NamedVar {
            kind: VAR_GLOBAL_INT,
            base: 32,
            len: 1,
            rank: 0,
            dims: [0; 3],
            is_str: false,
        }),
    );
    for (i, name) in ["S0", "S1", "S2"].iter().enumerate() {
        t.insert_global(
            name,
            NamedVarLookup::Found(NamedVar {
                kind: VAR_GLOBAL_STR,
                base: i as u32,
                len: 1,
                rank: 1,
                dims: [1, 0, 0],
                is_str: true,
            }),
        );
    }
    t
}

fn parity_builder(named: &NamedVarTable) -> ProgramBuilder {
    let mut b = ProgramBuilder::new();
    b.globals(64, 8);
    b.set_named_vars(named.clone());
    b
}

fn finish_parity_image(
    mut b: ProgramBuilder,
    expr: u32,
    ints: &[(u32, i64)],
    strs: &[(u32, Vec<u16>)],
) -> KernelExec {
    // 用户函数 NANVAL(): FLOAT = NaN，供动态 AST 与主 expr 的 IEEE 比较对拍。
    let nan = b.float_const(f64::NAN);
    let nan_entry = b.stmt_count();
    b.add_stmt(OP_RETURN, Site::Return { expr: nan });
    let nan_end = b.stmt_count();
    b.add_func(meta("NANVAL", nan_entry, nan_end));

    let main_entry = b.stmt_count();
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(63),
            expr,
        },
    );
    let result = b.var_expr(VarRef::GlobalInt(63));
    b.add_stmt(OP_RETURN, Site::Return { expr: result });
    let main_end = b.stmt_count();
    b.add_func(meta("MAIN", main_entry, main_end));
    let mut exec = KernelExec::new(b.finish().expect("valid parity image"), ExecConfig::default());
    let mut all_ints: Vec<(u32, i64)> = (0..16).map(|i| (i as u32, i as i64)).collect();
    all_ints.extend_from_slice(ints);
    exec.load_user_globals_units(&all_ints, strs);
    exec
}

fn run_main_expr<F>(
    named: &NamedVarTable,
    ints: &[(u32, i64)],
    strs: &[(u32, Vec<u16>)],
    build: F,
) -> (Result<i64, CallError>, u64)
where
    F: FnOnce(&mut ProgramBuilder) -> u32,
{
    let mut b = parity_builder(named);
    let expr = build(&mut b);
    let mut exec = finish_parity_image(b, expr, ints, strs);
    let result = exec
        .call_function("MAIN", 100_000, 0)
        .map(|out| return_int(&out));
    let warnings = exec.arithmetic_warning_count();
    (result, warnings)
}

fn run_dynamic_expr(
    named: &NamedVarTable,
    ints: &[(u32, i64)],
    strs: &[(u32, Vec<u16>)],
    body: &str,
) -> (Result<i64, CallError>, u64) {
    let mut b = parity_builder(named);
    // 整个动态表达式作为一个下标括号项；GETVAR 顶层仍必须是变量 ARR。
    let text = format!("ARR:({body})");
    let name = b.str_const(&text);
    let expr = b.add_func_call("GETVAR", &[name]);
    let mut exec = finish_parity_image(b, expr, ints, strs);
    let result = exec
        .call_function("MAIN", 100_000, 0)
        .map(|out| return_int(&out));
    let warnings = exec.arithmetic_warning_count();
    (result, warnings)
}

fn error_signature(e: &CallError) -> (String, String) {
    match e.erb() {
        Some(ErbError::Exec { kind, message, .. }) => (format!("{kind:?}"), message.to_string()),
        Some(ErbError::Code { kind, message, .. }) => (format!("Code/{kind:?}"), message.to_string()),
        Some(other) => ("other".to_string(), other.display_text().to_string()),
        None => ("call".to_string(), format!("{e:?}")),
    }
}

fn assert_parity_case<F>(
    label: &str,
    named: &NamedVarTable,
    ints: &[(u32, i64)],
    strs: &[(u32, Vec<u16>)],
    build: F,
    dynamic_body: &str,
    expected: Result<i64, ()>,
    expected_warnings: u64,
) where
    F: FnOnce(&mut ProgramBuilder) -> u32,
{
    let (main_res, main_warn) = run_main_expr(named, ints, strs, build);
    let (dyn_res, dyn_warn) = run_dynamic_expr(named, ints, strs, dynamic_body);
    match (&main_res, &dyn_res) {
        (Ok(a), Ok(b)) => {
            assert_eq!(a, b, "{label}: GETVAR 与主 expr 数值必须一致");
            if let Ok(want) = expected {
                assert_eq!(*a, want, "{label}: 数值不符");
            } else {
                panic!("{label}: 期望错误，却得到值 {a}");
            }
        }
        (Err(a), Err(b)) => {
            assert_eq!(error_signature(a), error_signature(b), "{label}: 错误种类/文案必须一致");
            assert!(expected.is_err(), "{label}: 期望成功值，却两侧同错 {:?}", error_signature(a));
        }
        _ => panic!(
            "{label}: 一侧成功一侧失败 main={} dyn={}",
            describe_result(&main_res),
            describe_result(&dyn_res)
        ),
    }
    assert_eq!(main_warn, dyn_warn, "{label}: 溢出告警计数必须一致");
    assert_eq!(main_warn, expected_warnings, "{label}: 告警读数不符");
}

fn describe_result(r: &Result<i64, CallError>) -> String {
    match r {
        Ok(v) => format!("Ok({v})"),
        Err(e) => format!("Err({:?})", error_signature(e)),
    }
}

fn g(b: &mut ProgramBuilder, idx: u32) -> u32 {
    b.var_expr(VarRef::GlobalInt(idx))
}

fn gs(b: &mut ProgramBuilder, idx: u32) -> u32 {
    b.var_expr(VarRef::GlobalStr(idx))
}

#[test]
fn getvar_matches_main_arithmetic_and_overflow_semantics() {
    let named = test_named_globals();
    let vars = |b: &mut ProgramBuilder| {
        let a0 = g(b, 16);
        let a1 = g(b, 17);
        let a2 = g(b, 18);
        let a3 = g(b, 19);
        let a4 = g(b, 20);
        let mul = b.binary(EXPR_MUL, a1, a2);
        let add = b.binary(EXPR_ADD, a0, mul);
        let sub = b.binary(EXPR_SUB, add, a3);
        b.binary(EXPR_DIV, sub, a4)
    };
    assert_parity_case(
        "normal precedence",
        &named,
        &[(16, 2), (17, 3), (18, 4), (19, 5), (20, 2)],
        &[],
        vars,
        "(A:0+A:1*A:2-A:3)/A:4",
        Ok(4),
        0,
    );

    assert_parity_case(
        "div zero -> 0 + warning",
        &named,
        &[(16, 9)],
        &[],
        |b| {
            let a = g(b, 16);
            let zero = b.int_const(0);
            let q = b.binary(EXPR_DIV, a, zero);
            let three = b.int_const(3);
            b.binary(EXPR_ADD, q, three)
        },
        "(A:0/0)+3",
        Ok(3),
        1,
    );
    assert_parity_case(
        "mod zero -> 0 + warning",
        &named,
        &[(16, 9)],
        &[],
        |b| {
            let a = g(b, 16);
            let zero = b.int_const(0);
            let r = b.binary(EXPR_MOD, a, zero);
            let three = b.int_const(3);
            b.binary(EXPR_ADD, r, three)
        },
        "(A:0%0)+3",
        Ok(3),
        1,
    );

    let overflow_cases = [
        ("add saturation", i64::MAX, 1, i64::MAX, EXPR_ADD, "+", 1),
        ("sub saturation", i64::MIN, 1, i64::MIN, EXPR_SUB, "-", 1),
        ("mul saturation", i64::MAX, 2, i64::MAX, EXPR_MUL, "*", 1),
    ];
    for (name, a0, a1, want, kind, op, warns) in overflow_cases {
        assert_parity_case(
            name,
            &named,
            &[(16, a0), (17, a1), (18, want)],
            &[],
            move |b| {
                let lhs = g(b, 16);
                let rhs = g(b, 17);
                let v = b.binary(kind, lhs, rhs);
                let want = g(b, 18);
                b.binary(EXPR_EQ, v, want)
            },
            &format!("((A:0{op}A:1)==A:2)"),
            Ok(1),
            warns,
        );
    }

    assert_parity_case(
        "unary neg MIN -> MAX + warning",
        &named,
        &[(16, i64::MIN), (17, i64::MAX)],
        &[],
        |b| {
            let min = g(b, 16);
            let neg = b.add_expr(EXPR_NEG, min, 0);
            let want = g(b, 17);
            b.binary(EXPR_EQ, neg, want)
        },
        "((-A:0)==A:1)",
        Ok(1),
        1,
    );
    assert_parity_case(
        "postfix ++ saturation",
        &named,
        &[(16, i64::MAX), (17, i64::MAX - 1)],
        &[],
        |b| {
            let after = b.inc_dec(EXPR_INC_AFTER, VarRef::GlobalInt(16));
            let want = g(b, 17);
            b.binary(EXPR_EQ, after, want)
        },
        "((A:0++)==A:1)",
        Ok(1),
        1,
    );
    assert_parity_case(
        "prefix ++ saturation",
        &named,
        &[(16, i64::MAX), (17, i64::MAX)],
        &[],
        |b| {
            let after = b.inc_dec(rusera_vm_exec::EXPR_INC, VarRef::GlobalInt(16));
            let want = g(b, 17);
            b.binary(EXPR_EQ, after, want)
        },
        "((++A:0)==A:1)",
        Ok(1),
        1,
    );
    assert_parity_case(
        "MIN / -1 same error",
        &named,
        &[(16, i64::MIN), (17, -1)],
        &[],
        |b| {
            let lhs = g(b, 16);
            let rhs = g(b, 17);
            b.binary(EXPR_DIV, lhs, rhs)
        },
        "A:0/A:1",
        Err(()),
        0,
    );
}

#[test]
fn getvar_matches_main_utf16_concat_and_ieee_nan_comparisons() {
    let named = test_named_globals();
    // 孤立高代理项 + 'x'：主 expr 的 UTF-16 拼接必须保留 D83D；旧 GETVAR 经 Display 变成 FFFD。
    let strs = vec![
        (0, vec![0xD83D]),
        (1, vec![b'x' as u16]),
        (2, vec![0xD83D, b'x' as u16]),
    ];
    assert_parity_case(
        "UTF-16 concat preserves lone surrogate",
        &named,
        &[],
        &strs,
        |b| {
            let a = gs(b, 0);
            let c = gs(b, 1);
            let sum = b.binary(EXPR_STR_ADD, a, c);
            let want = gs(b, 2);
            b.binary(EXPR_EQ, sum, want)
        },
        "((S0:0+S1:0)==S2:0)",
        Ok(1),
        0,
    );
    assert_parity_case(
        "NaN == NaN is false",
        &named,
        &[],
        &[],
        |b| {
            let l = b.add_func_call("NANVAL", &[]);
            let r = b.add_func_call("NANVAL", &[]);
            b.binary(EXPR_EQ, l, r)
        },
        "NANVAL()==NANVAL()",
        Ok(0),
        0,
    );
    assert_parity_case(
        "NaN != NaN is true",
        &named,
        &[],
        &[],
        |b| {
            let l = b.add_func_call("NANVAL", &[]);
            let r = b.add_func_call("NANVAL", &[]);
            b.binary(EXPR_NE, l, r)
        },
        "NANVAL()!=NANVAL()",
        Ok(1),
        0,
    );
    assert_parity_case(
        "NaN <= 1 is false",
        &named,
        &[],
        &[],
        |b| {
            let l = b.add_func_call("NANVAL", &[]);
            let r = b.int_const(1);
            b.binary(EXPR_LE, l, r)
        },
        "NANVAL()<=1",
        Ok(0),
        0,
    );
}

// ---------------------------------------------------------------------------
// L05-P2-1：动态 LOCAL/LOCALS 的 [0,tbase) 窗口
// ---------------------------------------------------------------------------

fn build_dyn_local_read(is_str: bool, limit: u32) -> KernelExec {
    let mut b = ProgramBuilder::new();
    b.globals(2, 2);
    let idx = b.var_expr(VarRef::GlobalInt(0));
    let rec = b.add_dyn_var_ref(
        if is_str { VAR_LOCAL_STR } else { VAR_LOCAL_INT },
        0,
        &[limit],
        &[idx],
    );
    let mut main = meta("MAIN", 0, 0);
    main.local_int = 5; // tbase=2，匿名/私有槽从 2 起；旧实现会别名到槽 2/3/4。
    main.local_str = 5;
    if is_str {
        let hit = b.str_const("hit");
        b.add_stmt(
            OP_ASSIGN,
            Site::Assign {
                dst: VarRef::LocalStr(1),
                expr: hit,
            },
        );
        let secret = b.str_const("secret");
        b.add_stmt(
            OP_ASSIGN,
            Site::Assign {
                dst: VarRef::LocalStr(2),
                expr: secret,
            },
        );
        let read = b.var_expr(VarRef::DynStr(rec));
        b.add_stmt(
            OP_ASSIGN,
            Site::Assign {
                dst: VarRef::GlobalStr(0),
                expr: read,
            },
        );
    } else {
        let hit = b.int_const(77);
        b.add_stmt(
            OP_ASSIGN,
            Site::Assign {
                dst: VarRef::LocalInt(1),
                expr: hit,
            },
        );
        let secret = b.int_const(999);
        b.add_stmt(
            OP_ASSIGN,
            Site::Assign {
                dst: VarRef::LocalInt(2),
                expr: secret,
            },
        );
        let read = b.var_expr(VarRef::DynInt(rec));
        b.add_stmt(
            OP_ASSIGN,
            Site::Assign {
                dst: VarRef::GlobalInt(1),
                expr: read,
            },
        );
    }
    let zero = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });
    main.end = b.stmt_count();
    b.add_func(main);
    let mut exec = KernelExec::new(b.finish().expect("valid dyn-local image"), ExecConfig::default());
    exec.write_global_int(0, 0).unwrap();
    exec
}

fn assert_code_error(res: Result<StepOutcome, CallError>, label: &str) {
    match res {
        Err(CallError::Erb(ErbError::Code { message, .. })) => {
            let text = message.to_string();
            assert!(
                text.contains("LOCAL") && text.contains("超出数组范围"),
                "{label}: expected explicit CodeEE, got {text}"
            );
        }
        other => panic!("{label}: expected explicit CodeEE, got {other:?}"),
    }
}

#[test]
fn dynamic_local_localstr_enforce_declared_window() {
    for is_str in [false, true] {
        let name = if is_str { "LOCALS" } else { "LOCAL" };
        let mut exec = build_dyn_local_read(is_str, 2);
        exec.write_global_int(0, 1).unwrap();
        exec.call_function("MAIN", 1000, 0)
            .unwrap_or_else(|e| panic!("{name}: coord<tbase must succeed: {e:?}"));
        if is_str {
            assert_eq!(
                exec.global_str(0).map(|s| s.to_string()).as_deref(),
                Some("hit")
            );
        } else {
            assert_eq!(exec.global_int(1), Some(77));
        }

        for coord in [2i64, 3, 4, -1] {
            let mut exec = build_dyn_local_read(is_str, 2);
            exec.write_global_int(0, coord).unwrap();
            let res = exec.call_function("MAIN", 1000, 0);
            assert_code_error(res, &format!("{name}:{coord}"));
            // 越界写/读不得穿到匿名槽或私有槽：前一步的探针值原样未读出（全局输出仍空/0）。
            if is_str {
                assert_eq!(exec.global_str(0).unwrap().to_string(), "");
            } else {
                assert_eq!(exec.global_int(1), Some(0));
            }
        }
    }
    // tbase=0 的 runtime 产物由 runtime/tests/dyn_var.rs 的 lowering→exec 回归覆盖；
    // 手工 FlatImage 校验禁止维度 0（validate_dyn_vars），故本用例只测正窗口。
}

#[test]
fn addchara_no_port_is_observable_and_stats_include_real_and_font() {
    // P3-2：无 CharacterPort 的旧空槽行为保留，但降级计数可查询，不再静默。
    let mut b = ProgramBuilder::new();
    b.globals(1, 1);
    b.globals_real(3);
    let no = b.int_const(7);
    b.add_stmt(OP_ADDCHARA, Site::AddChara { expr: no });
    let font = b.str_const("StatsFont");
    b.add_stmt(OP_SET_FONT, Site::SetFont { expr: font });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let mut exec = KernelExec::new(b.finish().expect("valid stats image"), ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0).expect("ADDCHARA/SETFONT");
    assert!(matches!(out.kind, YieldKind::Returned { .. }));
    assert_eq!(exec.system_store().active_chara_count(), 1);
    assert_eq!(exec.chara_template_degraded(), (1, 0), "无端口一次、未写模板故缺定义计 0");
    let st = exec.stats();
    assert_eq!(st.variables_bytes, 8 * (1 + 1 + 3), "必须计入 globals_real");
    assert!(st.strings_live_count >= 1, "活字体串必须计入字符串统计");
    assert!(st.strings_live_bytes >= "StatsFont".len() as u64 * 2);
    assert!(!exec.cfg().error_context && !exec.cfg().error_stack, "错误上下文默认关闭");
}
