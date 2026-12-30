//! W25-L2 REGEXPMATCH 端到端冒烟：活分派 `expr.rs::eval_func_call` → `eval_regexp_match`。
//!
//! 语义锚：Kotlin `fn/PureMethods.kt:1166-1264`
//! - 2 参只计数；3 参开关非 0 写 RESULT[1]（组数，含 0 组）+ RESULTS 平铺组值；
//! - 4 参第 3 位 RefInt 收组数、第 4 位 RefString1D 收组值。
//! 夹具镜像 `tests/array_fold.rs`。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome, VarRef,
    YieldKind, OP_RETURN,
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

enum Arg {
    Str(&'static str),
    Int(i64),
}

fn run_count(args: &[Arg]) -> Result<i64, String> {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let mut exprs = Vec::new();
    for a in args {
        match a {
            Arg::Str(s) => exprs.push(b.str_const(s)),
            Arg::Int(n) => exprs.push(b.int_const(*n)),
        }
    }
    let call = b.add_func_call("REGEXPMATCH", &exprs);
    b.add_stmt(OP_RETURN, Site::Return { expr: call });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_system_store(VariableStore::new_system(3));
    match exec.call_function("MAIN", 100, 0) {
        Ok(out) => Ok(return_int(&out)),
        Err(e) => Err(code_message(&e)),
    }
}

#[test]
fn regexp_two_arg_counts() {
    assert_eq!(
        run_count(&[Arg::Str("a1 b2"), Arg::Str("[a-z]\\d")]).unwrap(),
        2
    );
    assert_eq!(run_count(&[Arg::Str("xyz"), Arg::Str("\\d+")]).unwrap(), 0);
}

fn expected_groups() -> [&'static str; 6] {
    ["a1", "a", "1", "b2", "b", "2"]
}

#[test]
fn regexp_three_arg_writes_result_and_results() {
    let mut b = ProgramBuilder::new();
    b.globals(2, 0);
    let src = b.str_const("a1 b2");
    let pat = b.str_const("([a-z])(\\d)");
    let switch = b.int_const(1);
    let call = b.add_func_call("REGEXPMATCH", &[src, pat, switch]);
    b.add_stmt(OP_RETURN, Site::Return { expr: call });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_system_store(VariableStore::new_system(3));
    let out = exec.call_function("MAIN", 100, 0).expect("call ok");
    assert_eq!(return_int(&out), 2);

    let store = exec.system_store();
    // RESULT[1] = 组数（含 0 组）= 3（Kotlin PureMethods.kt:1236）。
    assert_eq!(store.read_int("RESULT", &[1]).unwrap(), 3);
    assert_eq!(exec.global_int(1), Some(3), "lowered RESULT:1 reads the canonical global mirror");
    for (i, g) in expected_groups().iter().enumerate() {
        let got = String::from_utf16_lossy(store.read_str("RESULTS", &[i as i64]).unwrap().units());
        assert_eq!(got, *g, "RESULTS[{i}]");
    }
}

#[test]
fn regexp_four_arg_ref_int_and_ref_string1d() {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let zero = b.int_const(0);
    let result_rec = b.add_sys_ref("RESULT", &[zero]);
    let result_ref = b.var_expr(VarRef::SysInt(result_rec));
    let zero2 = b.int_const(0);
    let results_rec = b.add_sys_ref("RESULTS", &[zero2]);
    let results_ref = b.var_expr(VarRef::SysStr(results_rec));

    let src = b.str_const("a1 b2");
    let pat = b.str_const("([a-z])(\\d)");
    let call = b.add_func_call("REGEXPMATCH", &[src, pat, result_ref, results_ref]);
    b.add_stmt(OP_RETURN, Site::Return { expr: call });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_system_store(VariableStore::new_system(3));
    let out = exec.call_function("MAIN", 100, 0).expect("call ok");
    assert_eq!(return_int(&out), 2);

    let store = exec.system_store();
    // 4 参把组数写进第 3 位 RefInt 自身下标 RESULT[0]（Kotlin :1245）。
    assert_eq!(store.read_int("RESULT", &[0]).unwrap(), 3);
    for (i, g) in expected_groups().iter().enumerate() {
        let got = String::from_utf16_lossy(store.read_str("RESULTS", &[i as i64]).unwrap().units());
        assert_eq!(got, *g, "RESULTS[{i}]");
    }
}

fn raw_str_const(b: &mut ProgramBuilder, units: &[u16]) -> rusera_vm_exec::ExprIdx {
    let sid = b.push_string_units(units);
    b.expr_str_ids.push(sid);
    let idx = (b.expr_str_ids.len() - 1) as u32;
    b.add_expr(rusera_vm_exec::EXPR_STR, idx, 0)
}

fn run_count_raw(src_units: &[u16], pattern_units: &[u16]) -> Result<i64, String> {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let src = raw_str_const(&mut b, src_units);
    let pat = raw_str_const(&mut b, pattern_units);
    let call = b.add_func_call("REGEXPMATCH", &[src, pat]);
    b.add_stmt(OP_RETURN, Site::Return { expr: call });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let img = b.finish().expect("valid lone-surrogate fixture image");
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_system_store(VariableStore::new_system(3));
    match exec.call_function("MAIN", 100, 0) {
        Ok(out) => Ok(return_int(&out)),
        Err(e) => Err(code_message(&e)),
    }
}

#[test]
fn regexpmatch_emoji_matches_write_original_utf16_groups_and_offsets() {
    let mut b = ProgramBuilder::new();
    b.globals(2, 0);
    let src_units: Vec<u16> = "甲😀乙😀丙".encode_utf16().collect();
    let pat_units: Vec<u16> = "😀(.)".encode_utf16().collect();
    let src = raw_str_const(&mut b, &src_units);
    let pat = raw_str_const(&mut b, &pat_units);
    let switch = b.int_const(1);
    let call = b.add_func_call("REGEXPMATCH", &[src, pat, switch]);
    b.add_stmt(OP_RETURN, Site::Return { expr: call });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let img = b.finish().expect("valid emoji regex image");
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_system_store(VariableStore::new_system(3));
    assert_eq!(return_int(&exec.call_function("MAIN", 100, 0).expect("call ok")), 2);
    let store = exec.system_store();
    assert_eq!(store.read_int("RESULT", &[1]).unwrap(), 2, "group 0 + one capture");
    let first: Vec<u16> = "😀乙".encode_utf16().collect();
    let second: Vec<u16> = "😀丙".encode_utf16().collect();
    let yi: Vec<u16> = "乙".encode_utf16().collect();
    let bing: Vec<u16> = "丙".encode_utf16().collect();
    let expected = [first.as_slice(), yi.as_slice(), second.as_slice(), bing.as_slice()];
    for (i, units) in expected.iter().enumerate() {
        assert_eq!(store.read_str("RESULTS", &[i as i64]).unwrap().units(), *units, "RESULTS[{i}]");
    }
}

#[test]
fn regexpmatch_lone_surrogate_input_and_pattern_are_explicit_codeee() {
    let err = run_count_raw(&[0xD83D], &['.' as u16]).unwrap_err();
    assert!(err.contains("第1参数") && err.contains("孤立代理项") && err.contains("显式拒绝"), "{err}");
    let err = run_count_raw(&[0xDE00, 'a' as u16], &['.' as u16]).unwrap_err();
    assert!(err.contains("第1参数") && err.contains("U+DE00"), "{err}");
    let err = run_count_raw(&['x' as u16], &['a' as u16, 0xD800]).unwrap_err();
    assert!(err.contains("第2参数") && err.contains("孤立代理项") && err.contains("U+D800"), "{err}");
}

#[test]
fn regexpmatch_scalar_unicode_classes_quantifiers_and_unsupported_constructs() {
    fn pair(src: &'static str, pattern: &'static str) -> Result<i64, String> {
        run_count(&[Arg::Str(src), Arg::Str(pattern)])
    }
    // JDK (?U) probe: fullwidth digits/word/space match Unicode classes; Rust default classes agree.
    assert_eq!(pair("１２3x", "\\d+").unwrap(), 1);
    assert_eq!(pair("中文Ａ_!", "\\w+").unwrap(), 1);
    assert_eq!(pair("　a b", "\\s+").unwrap(), 2);
    assert_eq!(pair("😀😀x", "😀{2}").unwrap(), 1);
    assert_eq!(pair("a\nb", "(?m)^b$").unwrap(), 1);
    assert_eq!(pair("a\nb", "^b$").unwrap(), 0);
    // UTF-16-only/surrogate escapes and non-regular constructs are compile-time explicit errors, not 0/false.
    for (src, pat) in [("x", "\\uD800"), ("aa", "(a)\\1"), ("x", "(?=x)x\\1")] {
        let err = pair(src, pat).unwrap_err();
        assert!(err.contains("第2参数无法解析为正则表达式"), "{pat}: {err}");
    }
    // KOTLIN-KERNEL-AUDIT 同步：lookaround 与命名/未命名混用组现在走同一编译边界。
    assert_eq!(pair("x", "(?=x)x").unwrap(), 1);
    assert_eq!(pair("xy", "(?<b>x)(y)").unwrap(), 1);
}
