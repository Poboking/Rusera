//! W26-L2 STRFORM 端到端冒烟（Kotlin fn/PureMethods.kt:1811-1835；
//! 转换语义 expr/FormStringTerm.kt:107-244）。
//!
//! 程序内把 STRFORM 结果与期望串做 EXPR_EQ，返回 1/0；调用期错误返回 Err 文案。
//! 覆盖：Curly 算术+宽度/对齐、Percent 宽度、YenAt 真假支与惰性选支、错误包裹。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FuncMeta, KernelExec, ProgramBuilder, Site, YieldKind, EXPR_EQ,
    OP_RETURN,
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

fn return_int(out: &rusera_vm_exec::StepOutcome) -> i64 {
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

fn run_strform_with<F: FnOnce(&mut KernelExec)>(
    format: &str,
    expected: &str,
    setup: F,
) -> Result<i64, String> {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let f = b.str_const(format);
    let call = b.add_func_call("STRFORM", &[f]);
    let want = b.str_const(expected);
    let eq = b.binary(EXPR_EQ, call, want);
    b.add_stmt(OP_RETURN, Site::Return { expr: eq });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_system_store(VariableStore::new_system(3));
    setup(&mut exec);
    match exec.call_function("MAIN", 100, 0) {
        Ok(out) => Ok(return_int(&out)),
        Err(e) => Err(code_message(&e)),
    }
}

fn run_strform(format: &str, expected: &str) -> Result<i64, String> {
    run_strform_with(format, expected, |_| {})
}

#[test]
fn strform_curly_width_and_align() {
    // 字面量 + 内层算术（运行期 eval_ast）。
    assert_eq!(run_strform("A={1+2}B", "A=3B").unwrap(), 1);
    // 右对齐缺省（PadLeft）：42 → "   42"。
    assert_eq!(run_strform("{42,5}", "   42").unwrap(), 1);
    // LEFT → PadRight："42   "。
    assert_eq!(run_strform("{42,5,LEFT}", "42   ").unwrap(), 1);
}

#[test]
fn strform_percent_and_yenat() {
    // Percent 字符串宽度（内层为字符串表达式；ASCII 码页字节=字符数），缺省右对齐。
    assert_eq!(run_strform(r#"%"abc",6%"#, "   abc").unwrap(), 1);
    assert_eq!(run_strform(r#"%"abc",6,LEFT%"#, "abc   ").unwrap(), 1);
    // YenAt 条件选支：非 0 取真、0 取假。
    assert_eq!(run_strform("\\@1?yes:no\\@", "yes").unwrap(), 1);
    assert_eq!(run_strform("\\@0?yes:no\\@", "no").unwrap(), 1);
    // 惰性：cond=0 只展开假支，真支里的除零表达式不被求值。
    assert_eq!(run_strform("\\@0?{1/0}:ok\\@", "ok").unwrap(), 1);
}

#[test]
fn strform_inner_error_wrapped() {
    let err = run_strform("{NO_SUCH_VAR_999}", "").unwrap_err();
    assert!(err.contains("STRFORM函数"), "got: {err}");
    assert!(err.contains("展开错误"), "got: {err}");
}

#[test]
fn strform_unclosed_brace_and_percent_error() {
    // Kotlin LexicalAnalyzer.kt:804-805（未闭合 `{`）/ :793-794（未闭合 `%`）抛 LexError，
    // 经 PureMethods.kt:1825-1828 包成「STRFORM函数…展开错误」；Rust 不再把起始记号当字面量透传。
    let err_brace = run_strform("{abc", "").unwrap_err();
    assert!(err_brace.contains("STRFORM函数"), "got: {err_brace}");
    assert!(err_brace.contains("展开错误"), "got: {err_brace}");
    let err_percent = run_strform("%abc", "").unwrap_err();
    assert!(err_percent.contains("展开错误"), "got: {err_percent}");
}

#[test]
fn strform_triple_symbols_resolve_role_name_and_callname() {
    let got = run_strform_with("***|+++|===|///|$$$", "太郎|Hanako|Player2|花子|Taro", |exec| {
        let store = exec.system_store_mut();
        for _ in 0..3 {
            store.add_chara_slot().unwrap();
        }
        for (name, value) in [("TARGET", 0), ("MASTER", 1), ("PLAYER", 2), ("ASSI", 1)] {
            store.write_int(name, &[0], value).unwrap();
        }
        store.write_str("NAME", &[0], &rusera_vm_types::ErbStr::from_str("太郎")).unwrap();
        store.write_str("NAME", &[1], &rusera_vm_types::ErbStr::from_str("花子")).unwrap();
        store.write_str("CALLNAME", &[0], &rusera_vm_types::ErbStr::from_str("Taro")).unwrap();
        store.write_str("CALLNAME", &[1], &rusera_vm_types::ErbStr::from_str("Hanako")).unwrap();
        store.write_str("CALLNAME", &[2], &rusera_vm_types::ErbStr::from_str("Player2")).unwrap();
    })
    .unwrap_or_else(|e| panic!("triple symbols failed: {e}"));
    assert_eq!(got, 1);
}

#[test]
fn strform_backslash_escapes_and_literals() {
    assert_eq!(
        run_strform(r"\S A\n B\s C\t D\q\\E", "　 A\n B  C\t Dq\\E").unwrap(),
        1
    );
    // 被转义的定界符只当字面量：不开启 %/% 转换、三连记号或 {expr}。
    assert_eq!(run_strform(r"\%abc\% \{def\} \$ \$ \$", "%abc% {def} $ $ $").unwrap(), 1);
    let err = run_strform("tail\\", "").unwrap_err();
    assert!(err.contains("转义符") && err.contains("缺少字符"), "got: {err}");
}

#[test]
fn strform_conversion_type_gates_match_4_981() {
    let curly = run_strform(r#"{"abc"}"#, "").unwrap_err();
    assert!(curly.contains("{ } 内的表达式不是数值型"), "got: {curly}");
    let percent = run_strform("%1+2%", "").unwrap_err();
    assert!(percent.contains("% % 内的表达式不是字符串型"), "got: {percent}");
}

#[test]
fn strform_yenat_accepts_authoritative_hash_and_legacy_colon() {
    assert_eq!(run_strform("\\@1?yes#no\\@", "yes").unwrap(), 1);
    assert_eq!(run_strform("\\@0?yes#no\\@", "no").unwrap(), 1);
    assert_eq!(run_strform("\\@0?yes\\@", "").unwrap(), 1);
    // 历史冒号写法保持兼容。
    assert_eq!(run_strform("\\@1?yes:no\\@", "yes").unwrap(), 1);
}
