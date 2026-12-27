//! W14 Lane A 定向单测：FINDELEMENT / FINDLASTELEMENT 字符串数组扫描（正则匹配）。
//!
//! 语义锚：
//! - Kotlin `VarMethods.kt:592-645` `findElement`：start/end/exact 求值序、区间校验
//!   （端点在 `[0, len]` 闭区间）、`start >= end` 直接 -1、字符串分支第 2 参按正则解释
//!   且非法正则报 `{fn}函数: 第2参数无法解析为正则表达式: ...`（`VarMethods.kt:627-632`）；
//! - Kotlin `VarMethods.kt:659-662` `findElementWholeMatch`：`isExact != 0` 的判据是
//!   **最左首个命中**恰好覆盖整串（不是整串锚定匹配）；
//! - C# `FunctionMethodCreator.cs:4915-4961`（槽位/正则构造）、
//!   `VariableEvaluator.cs:561-627`（扫描区间与整串命中判据）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallArgSpec, CallError, ExecConfig, FuncMeta, KernelExec, NamedVar, NamedVarLookup,
    NamedVarTable, ParamSlot, ParamTarget, ProgramBuilder, Site, StepOutcome, VarRef, YieldKind,
    EXPR_REF_ARG, NO_EXPR, OP_ASSIGN, OP_CALL_TYPED, OP_RETURN, VAR_GLOBAL_STR, VAR_LOCAL_STR,
};
use rusera_vm_types::{CodeErrorKind, ErbError, ErbStr, Value};

const SAMPLE: [&str; 4] = ["apple pie", "banana", "cherry pie", "pie"];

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

fn str_array(kind: u8, base: u32, len: u32) -> NamedVarLookup {
    NamedVarLookup::Found(NamedVar {
        kind,
        base,
        len,
        rank: 1,
        dims: [len, 0, 0],
        is_str: true,
    })
}

/// FINDELEMENT/FINDLASTELEMENT 的实参槽（不含首参变量引用）。
enum Arg<'a> {
    Str(&'a str),
    Int(i64),
    Omit,
}

fn call_args(b: &mut ProgramBuilder, first: u32, args: &[Arg<'_>]) -> Vec<u32> {
    let mut out = Vec::with_capacity(args.len() + 1);
    out.push(first);
    for a in args {
        out.push(match a {
            Arg::Str(s) => b.str_const(s),
            Arg::Int(v) => b.int_const(*v),
            Arg::Omit => NO_EXPR,
        });
    }
    out
}

fn returned_int(out: StepOutcome) -> i64 {
    match out.kind {
        YieldKind::Returned {
            has_value: true,
            int,
            ..
        } => int,
        k => panic!("expected Returned(int), got {k:?}"),
    }
}

/// 本地 STR 数组 `A`（`LocalStr(0..4)`）上调用 `name`。
fn local_find(name: &str, args: &[Arg<'_>]) -> Result<i64, CallError> {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    for (i, s) in SAMPLE.iter().enumerate() {
        let e = b.str_const(s);
        b.add_stmt(
            OP_ASSIGN,
            Site::Assign {
                dst: VarRef::LocalStr(i as u32),
                expr: e,
            },
        );
    }
    let arr = b.var_expr(VarRef::LocalStr(0));
    let argv = call_args(&mut b, arr, args);
    let call = b.add_func_call(name, &argv);
    b.add_stmt(OP_RETURN, Site::Return { expr: call });
    let end = b.stmt_count();
    let mut m = meta("MAIN", 0, end);
    m.local_str = SAMPLE.len() as u32;
    b.add_func(m);
    let mut t = NamedVarTable::new(0, 0, 0);
    t.insert_private(0, "A", str_array(VAR_LOCAL_STR, 0, SAMPLE.len() as u32));
    b.set_named_vars(t);
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    exec.call_function("MAIN", 100_000, 0).map(returned_int)
}

/// 全局 STR 数组 `GS`（`GlobalStr(0..4)`）上调用 `name`。
fn global_find(name: &str, args: &[Arg<'_>]) -> Result<i64, CallError> {
    let mut b = ProgramBuilder::new();
    b.globals(0, SAMPLE.len() as u32);
    for (i, s) in SAMPLE.iter().enumerate() {
        let e = b.str_const(s);
        b.add_stmt(
            OP_ASSIGN,
            Site::Assign {
                dst: VarRef::GlobalStr(i as u32),
                expr: e,
            },
        );
    }
    let arr = b.var_expr(VarRef::GlobalStr(0));
    let argv = call_args(&mut b, arr, args);
    let call = b.add_func_call(name, &argv);
    b.add_stmt(OP_RETURN, Site::Return { expr: call });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let mut t = NamedVarTable::new(0, 0, 0);
    t.insert_global("GS", str_array(VAR_GLOBAL_STR, 0, SAMPLE.len() as u32));
    b.set_named_vars(t);
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    exec.call_function("MAIN", 100_000, 0).map(returned_int)
}

/// 旧式 `ARG` 字符串数组（`ArgStr(0..4)`，经 `call_with_args` 传入）上调用 `name`。
fn arg_find(name: &str, args: &[Arg<'_>], strs: &[&str]) -> Result<i64, CallError> {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    let arr = b.var_expr(VarRef::ArgStr(0));
    let argv = call_args(&mut b, arr, args);
    let call = b.add_func_call(name, &argv);
    b.add_stmt(OP_RETURN, Site::Return { expr: call });
    let end = b.stmt_count();
    let mut m = meta("MAIN", 0, end);
    m.arg_str = strs.len() as u32;
    m.str_required = strs.len() as u32;
    b.add_func(m);
    let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
    let vals: Vec<Value> = strs
        .iter()
        .map(|s| Value::Str(ErbStr::from_str(s)))
        .collect();
    exec.call_with_args("MAIN", &vals, 100_000, 0).map(returned_int)
}

fn expect_code_err(r: Result<i64, CallError>) -> String {
    match r {
        Err(CallError::Erb(ErbError::Code { kind, message, .. })) => {
            assert_eq!(kind, CodeErrorKind::Other);
            message.to_string()
        }
        other => panic!("expected CodeEE, got {other:?}"),
    }
}

#[test]
fn local_str_find_first_and_last() {
    // 正则任意位置命中：index 0 "apple pie" 含 pie；末次命中 index 3 "pie"。
    assert_eq!(local_find("FINDELEMENT", &[Arg::Str("pie")]).unwrap(), 0);
    assert_eq!(local_find("FINDLASTELEMENT", &[Arg::Str("pie")]).unwrap(), 3);
    // 未命中 → -1。
    assert_eq!(local_find("FINDELEMENT", &[Arg::Str("zzz")]).unwrap(), -1);
    // 大小写：默认敏感；`(?i)` 内联标志生效。
    assert_eq!(local_find("FINDELEMENT", &[Arg::Str("PIE")]).unwrap(), -1);
    assert_eq!(local_find("FINDELEMENT", &[Arg::Str("(?i)pie")]).unwrap(), 0);
}

#[test]
fn local_str_subrange_and_boundaries() {
    // 子区间 [start, end)：第 3 参 start、第 4 参 end。
    assert_eq!(
        local_find("FINDELEMENT", &[Arg::Str("pie"), Arg::Int(1), Arg::Int(3)]).unwrap(),
        2
    );
    assert_eq!(
        local_find("FINDLASTELEMENT", &[Arg::Str("pie"), Arg::Int(0), Arg::Int(3)]).unwrap(),
        2
    );
    assert_eq!(
        local_find("FINDLASTELEMENT", &[Arg::Str("pie"), Arg::Int(1), Arg::Int(2)]).unwrap(),
        -1
    );
    // 空区间 start >= end 直接 -1（先于触碰数组数据）。
    assert_eq!(
        local_find("FINDELEMENT", &[Arg::Str("pie"), Arg::Int(2), Arg::Int(2)]).unwrap(),
        -1
    );
    assert_eq!(
        local_find("FINDELEMENT", &[Arg::Str("pie"), Arg::Int(3), Arg::Int(1)]).unwrap(),
        -1
    );
    // 端点在 [0, len] 闭区间：== len 合法。
    assert_eq!(
        local_find("FINDELEMENT", &[Arg::Str("pie"), Arg::Int(4), Arg::Int(4)]).unwrap(),
        -1
    );
    // 省略 start/end 用缺省（0 / len）。
    assert_eq!(
        local_find(
            "FINDELEMENT",
            &[Arg::Str("pie"), Arg::Omit, Arg::Omit]
        )
        .unwrap(),
        0
    );
}

#[test]
fn local_str_is_exact_requires_first_leftmost_match_whole_text() {
    // isExact=1：只有整串恰好被命中的元素入选。
    assert_eq!(
        local_find(
            "FINDELEMENT",
            &[Arg::Str("pie"), Arg::Omit, Arg::Omit, Arg::Int(1)]
        )
        .unwrap(),
        3
    );
    // `a|abc` 判据：最左首个命中最短（"cherry" 长度 6 != "cherry pie" 长度 10）⇒ 不命中；
    // 整串锚定匹配会回溯吃满整串而误判命中。
    assert_eq!(
        local_find(
            "FINDELEMENT",
            &[
                Arg::Str("cherry|cherry pie"),
                Arg::Omit,
                Arg::Omit,
                Arg::Int(1)
            ]
        )
        .unwrap(),
        -1
    );
    // 反向：首位分支即整串（"cherry pie"）时命中 index 2。
    assert_eq!(
        local_find(
            "FINDELEMENT",
            &[
                Arg::Str("cherry pie|cherry"),
                Arg::Omit,
                Arg::Omit,
                Arg::Int(1)
            ]
        )
        .unwrap(),
        2
    );
}

#[test]
fn local_str_out_of_range_errors_and_invalid_regex() {
    // 越界文案照现有 exec 口径（Kotlin 同判定为 OoRInstructionArg；Kotlin 文案含变量名，见 TODO）。
    let m3 = expect_code_err(local_find("FINDELEMENT", &[Arg::Str("pie"), Arg::Int(5)]));
    assert!(m3.contains("第 3 个参数(5)超出数组范围"), "{m3}");
    let m4 = expect_code_err(local_find(
        "FINDELEMENT",
        &[Arg::Str("pie"), Arg::Omit, Arg::Int(-1)],
    ));
    assert!(m4.contains("第 4 个参数(-1)超出数组范围"), "{m4}");
    // 非法正则：Kotlin `VarMethods.kt:627-632` 文案。
    let re = expect_code_err(local_find("FINDELEMENT", &[Arg::Str("(")]));
    assert!(
        re.starts_with("FINDELEMENT函数: 第2参数无法解析为正则表达式: "),
        "{re}"
    );
    let re_last = expect_code_err(local_find("FINDLASTELEMENT", &[Arg::Str("[")]));
    assert!(
        re_last.starts_with("FINDLASTELEMENT函数: 第2参数无法解析为正则表达式: "),
        "{re_last}"
    );
    // 第 2 参非字符串 → 按空串处理（Kotlin `as? Value.StrV ?: ""`）：空正则匹配任意文本。
    assert_eq!(
        local_find("FINDELEMENT", &[Arg::Int(0)]).unwrap(),
        0
    );
}

#[test]
fn global_and_arg_str_arrays_scan() {
    assert_eq!(
        global_find("FINDELEMENT", &[Arg::Str("banana")]).unwrap(),
        1
    );
    assert_eq!(
        global_find("FINDLASTELEMENT", &[Arg::Str("pie"), Arg::Int(0), Arg::Int(3)]).unwrap(),
        2
    );
    assert_eq!(
        global_find("FINDELEMENT", &[Arg::Str("pie"), Arg::Omit, Arg::Omit, Arg::Int(1)]).unwrap(),
        3
    );
    assert_eq!(
        arg_find("FINDELEMENT", &[Arg::Str("pie")], &SAMPLE).unwrap(),
        0
    );
    assert_eq!(
        arg_find("FINDLASTELEMENT", &[Arg::Str("pie")], &SAMPLE).unwrap(),
        3
    );
    assert_eq!(
        arg_find("FINDELEMENT", &[Arg::Str("banana")], &SAMPLE).unwrap(),
        1
    );
}

#[test]
fn ref_alias_str_array_scans_caller_array() {
    // MAIN: X[0..4]=SAMPLE; r=CALLEE(X); return r
    // CALLEE(R = REF X): return FINDELEMENT(R, "pie") / FINDLASTELEMENT(R, "pie")
    for (name, want) in [("FINDELEMENT", 0i64), ("FINDLASTELEMENT", 3i64)] {
        let mut b = ProgramBuilder::new();
        b.globals(0, 0);
        for (i, s) in SAMPLE.iter().enumerate() {
            let e = b.str_const(s);
            b.add_stmt(
                OP_ASSIGN,
                Site::Assign {
                    dst: VarRef::LocalStr(i as u32),
                    expr: e,
                },
            );
        }
        let sid = b.push_string("X");
        let expr = b.add_expr(EXPR_REF_ARG, sid, 0);
        let spec = b.add_call_arg_spec(CallArgSpec {
            expr,
            present: true,
        });
        b.add_stmt(
            OP_CALL_TYPED,
            Site::CallTyped {
                callee: 1,
                spec_start: spec,
                spec_len: 1,
                dst: 4,
                ret_str: false,
            },
        );
        let r = b.var_expr(VarRef::LocalInt(4));
        b.add_stmt(OP_RETURN, Site::Return { expr: r });
        let arr = b.var_expr(VarRef::LocalStr(0));
        let pat = b.str_const("pie");
        let call = b.add_func_call(name, &[arr, pat]);
        b.add_stmt(OP_RETURN, Site::Return { expr: call });
        let end = b.stmt_count();
        let mut m_main = meta("MAIN", 0, 6);
        m_main.local_int = 6;
        m_main.local_str = SAMPLE.len() as u32;
        let mut m_callee = meta("CALLEE", 6, end);
        m_callee.local_str = SAMPLE.len() as u32;
        b.add_func(m_main);
        b.add_func(m_callee);
        b.set_func_params(
            1,
            vec![ParamSlot {
                target: ParamTarget::Var(VarRef::LocalStr(0)),
                is_str: true,
                is_ref: true, ref_scalar: false,
            }],
        );
        b.set_func_param_defaults(1, vec![None]);
        let mut t = NamedVarTable::new(0, 0, 0);
        t.insert_private(0, "X", str_array(VAR_LOCAL_STR, 0, SAMPLE.len() as u32));
        t.insert_private(1, "R", str_array(VAR_LOCAL_STR, 0, SAMPLE.len() as u32));
        b.set_named_vars(t);
        let mut exec = KernelExec::new(b.finish().expect("valid image"), ExecConfig::default());
        let out = exec
            .call_function("MAIN", 100_000, 0)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!(returned_int(out), want, "{name} via REF alias");
    }
}