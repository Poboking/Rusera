//! W25-L2 HTML 字符串族端到端冒烟：活分派 `expr.rs::eval_func_call` → `eval_html_*`。
//!
//! 语义锚：Kotlin `fn/HtmlMethods.kt`
//! - 注册：`:102-159`（HTML_STRINGLEN/SUBSTRING/STRINGLINES/TOPLAINTEXT/ESCAPE）；
//! - 实现：`:1068-1446`（度量、截断状态机、纯文本、转义/反转义）。
//! 夹具镜像 `tests/array_fold.rs`（ProgramBuilder + VariableStore + KernelExec）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome, YieldKind,
    EXPR_EQ, OP_RETURN,
};
use rusera_vm_store::VariableStore;
use rusera_vm_types::ErbError;
use rusera_vm_host::HostBundle;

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

enum HtmlArg {
    Str(&'static str),
    Int(i64),
}

fn build_and_run(
    fn_name: &str,
    args: &[HtmlArg],
    compare: Option<&str>,
) -> Result<StepOutcome, CallError> {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let mut arg_exprs = Vec::new();
    for a in args {
        match a {
            HtmlArg::Str(s) => arg_exprs.push(b.str_const(s)),
            HtmlArg::Int(n) => arg_exprs.push(b.int_const(*n)),
        }
    }
    let call = b.add_func_call(fn_name, &arg_exprs);
    let ret = match compare {
        Some(want) => {
            let want_e = b.str_const(want);
            b.binary(EXPR_EQ, call, want_e)
        }
        None => call,
    };
    b.add_stmt(OP_RETURN, Site::Return { expr: ret });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_system_store(VariableStore::new_system(3));
    exec.call_function("MAIN", 100, 0)
}

/// 字符串返回值与 `expected` 做程序内 EXPR_EQ，返回 1/0。
fn run_html_eq(fn_name: &str, args: &[HtmlArg], expected: &str) -> Result<i64, String> {
    match build_and_run(fn_name, args, Some(expected)) {
        Ok(out) => Ok(return_int(&out)),
        Err(e) => Err(code_message(&e)),
    }
}

/// 整数返回值直接 OP_RETURN。
fn run_html_int(fn_name: &str, args: &[HtmlArg]) -> Result<i64, String> {
    match build_and_run(fn_name, args, None) {
        Ok(out) => Ok(return_int(&out)),
        Err(e) => Err(code_message(&e)),
    }
}

#[test]
fn html_stringlen_uses_host_font_port_fontsize_and_first_line_or_fallback() {
    for with_port in [false, true] {
        let mut b = ProgramBuilder::new();
        b.globals(1, 0);
        let html = b.str_const("<b>AB</b>");
        let flag = b.int_const(1);
        let call = b.add_func_call("HTML_STRINGLEN", &[html, flag]);
        b.add_stmt(OP_RETURN, Site::Return { expr: call });
        let end = b.stmt_count();
        b.add_func(meta("MAIN", 0, end));
        let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
        exec.set_system_store(VariableStore::new_system(3));
        let mut host = HostBundle::new();
        host.config_mut().set_int("FONTSIZE", 24);
        assert_eq!(host.effective_font_size(), 24, "fixture runtime font size must be observable");
        if with_port {
            host.set_font_measure_callback(|req: &rusera_vm_ports::TextMeasureRequest| {
                assert_eq!(req.font_size_px, 24);
                assert_eq!(req.text, "AB");
                assert_ne!(req.style_mask, 0);
                Some(req.text.chars().count() as i64 * 100)
            });
        }
        exec.set_host(host);
        assert_eq!(exec.host_mut().expect("host retained").effective_font_size(), 24);
        let out = exec.call_function("MAIN", 100, 0).expect("HTML_STRINGLEN runs");
        assert_eq!(return_int(&out), if with_port { 200 } else { 24 });
    }
    assert_eq!(run_html_int("HTML_STRINGLEN", &[HtmlArg::Str("AB<br>CDEF")]).unwrap(), 2);
}

#[test]
fn html_escape_and_plaintext_dispatch() {
    // HTML_ESCAPE 五字符表（HtmlMethods.kt:1376-1382，' 用 &apos;）。
    assert_eq!(
        run_html_eq(
            "HTML_ESCAPE",
            &[HtmlArg::Str("<a>&\"'")],
            "&lt;a&gt;&amp;&quot;&apos;"
        )
        .unwrap(),
        1
    );
    // HTML_TOPLAINTEXT 删标签后还原实体（HtmlMethods.kt:1352）。
    assert_eq!(
        run_html_eq(
            "HTML_TOPLAINTEXT",
            &[HtmlArg::Str("<i>AB</i>CD")],
            "ABCD"
        )
        .unwrap(),
        1
    );
}

#[test]
fn html_substring_head_and_results_writeback() {
    // 返回值 = 首段（保留未闭合样式标签）；RESULTS:0/1 由 eval_html_substring 写回
    // （Kotlin HtmlMethods.kt:123-125）。
    assert_eq!(
        run_html_eq(
            "HTML_SUBSTRING",
            &[HtmlArg::Str("<i>AB</i>CD"), HtmlArg::Int(3)],
            "<i>AB</i>C"
        )
        .unwrap(),
        1
    );

    // 独立程序：调用后从系统 store 读 RESULTS:0/1 验证写回。
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let src = b.str_const("<i>AB</i>CD");
    let len = b.int_const(3);
    let call = b.add_func_call("HTML_SUBSTRING", &[src, len]);
    b.add_stmt(OP_RETURN, Site::Return { expr: call });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let img = b.finish().expect("valid image");

    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_system_store(VariableStore::new_system(3));
    let out = exec.call_function("MAIN", 100, 0).expect("HTML_SUBSTRING call ok");
    assert!(matches!(out.kind, YieldKind::Returned { .. }));

    let store = exec.system_store();
    let r0 = String::from_utf16_lossy(store.read_str("RESULTS", &[0]).unwrap().units());
    let r1 = String::from_utf16_lossy(store.read_str("RESULTS", &[1]).unwrap().units());
    assert_eq!(r0, "<i>AB</i>C");
    assert_eq!(r1, "D");
}

#[test]
fn html_stringlen_and_stringlines() {
    // HTML_STRINGLEN 默认全角字数：ABCD 半角宽 36px → 2*36/18=4（HtmlMethods.kt:104-111）。
    assert_eq!(run_html_int("HTML_STRINGLEN", &[HtmlArg::Str("ABCD")]).unwrap(), 4);
    // flag 非 0 → 原始像素宽 36。
    assert_eq!(
        run_html_int("HTML_STRINGLEN", &[HtmlArg::Str("ABCD"), HtmlArg::Int(1)]).unwrap(),
        36
    );
    // 全角字符 あ 宽 18px → 2*18/18=2。
    assert_eq!(run_html_int("HTML_STRINGLEN", &[HtmlArg::Str("あ")]).unwrap(), 2);
    // HTML_STRINGLINES("AAAA",2)：每行 2 半角 → 2 行（HtmlMethods.kt:131-148）。
    assert_eq!(
        run_html_int("HTML_STRINGLINES", &[HtmlArg::Str("AAAA"), HtmlArg::Int(2)]).unwrap(),
        2
    );
}

/// 跑一个由闭包搭出的 MAIN（返回 expr 的整数值），用于拿 `UNICODE(unit)` 等
/// 动态构造的期望值与 HTML 出口结果做 `EXPR_EQ`（str_const 只能装合法 &str）。
fn run_int_program(build: impl FnOnce(&mut ProgramBuilder) -> u32) -> Result<i64, String> {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let ret = build(&mut b);
    b.add_stmt(OP_RETURN, Site::Return { expr: ret });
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
fn html_utf16_surrogate_entities_are_lossless_through_exec() {
    // 成对数值实体：十进制/十六进制都还原为 [0xD83D, 0xDE00]，与字面量 "😀" 的 UTF-16 编码逐 unit 相同。
    assert_eq!(
        run_html_eq("HTML_TOPLAINTEXT", &[HtmlArg::Str("<b>&#xD83D;&#xDE00;</b>")], "😀").unwrap(),
        1
    );
    assert_eq!(
        run_html_eq("HTML_TOPLAINTEXT", &[HtmlArg::Str("&#55357;&#56832;")], "😀").unwrap(),
        1
    );
    // 孤立代理：结果 == UNICODE(55296)（单 unit 0xD800），且 != U+FFFD。
    assert_eq!(
        run_int_program(|b| {
            let src = b.str_const("&#xD800;");
            let plain = b.add_func_call("HTML_TOPLAINTEXT", &[src]);
            let code = b.int_const(55296);
            let want = b.add_func_call("UNICODE", &[code]);
            b.binary(EXPR_EQ, plain, want)
        })
        .unwrap(),
        1
    );
    assert_eq!(
        run_int_program(|b| {
            let src = b.str_const("&#xD800;");
            let plain = b.add_func_call("HTML_TOPLAINTEXT", &[src]);
            let replacement = b.str_const("\u{FFFD}");
            b.binary(EXPR_EQ, plain, replacement)
        })
        .unwrap(),
        0
    );
    // HTML_ESCAPE 也按 unit 复制：孤立代理入参经 UNICODE(55296) 构造，转义后仍是同一 unit。
    assert_eq!(
        run_int_program(|b| {
            let code = b.int_const(55296);
            let lone = b.add_func_call("UNICODE", &[code]);
            let escaped = b.add_func_call("HTML_ESCAPE", &[lone]);
            let code2 = b.int_const(55296);
            let want = b.add_func_call("UNICODE", &[code2]);
            b.binary(EXPR_EQ, escaped, want)
        })
        .unwrap(),
        1
    );
    assert_eq!(
        run_html_eq("HTML_ESCAPE", &[HtmlArg::Str("😀<'")], "😀&lt;&apos;").unwrap(),
        1
    );
}

#[test]
fn html_substring_results_keep_surrogate_units_including_split_pairs() {
    // 成对实体 + 大预算：RESULTS:0 = [D83D, DE00, 'A']（完整 😀 后接 A），RESULTS:1 空。
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let src = b.str_const("&#xD83D;&#xDE00;A");
    let len = b.int_const(100);
    let call = b.add_func_call("HTML_SUBSTRING", &[src, len]);
    b.add_stmt(OP_RETURN, Site::Return { expr: call });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    exec.set_system_store(VariableStore::new_system(3));
    assert!(matches!(
        exec.call_function("MAIN", 100, 0).expect("HTML_SUBSTRING ok").kind,
        YieldKind::Returned { .. }
    ));
    let store = exec.system_store();
    assert_eq!(store.read_str("RESULTS", &[0]).unwrap().units(), &[0xD83D, 0xDE00, 0x41]);
    assert!(store.read_str("RESULTS", &[1]).unwrap().units().is_empty());

    // 预算 2 全角字 = 18px：恰好只吃下高代理 unit（全角 18px）；head 以孤立高代理结尾，
    // tail 从低代理开头——与 Kotlin substring(i, i+1) 的 unit 切点一致，不替换成 U+FFFD。
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let src = b.str_const("😀A");
    let len = b.int_const(2);
    let call = b.add_func_call("HTML_SUBSTRING", &[src, len]);
    b.add_stmt(OP_RETURN, Site::Return { expr: call });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    let mut exec = KernelExec::new(b.finish().unwrap(), ExecConfig::default());
    exec.set_system_store(VariableStore::new_system(3));
    assert!(matches!(
        exec.call_function("MAIN", 100, 0).expect("HTML_SUBSTRING ok").kind,
        YieldKind::Returned { .. }
    ));
    let store = exec.system_store();
    let head = store.read_str("RESULTS", &[0]).unwrap();
    let tail = store.read_str("RESULTS", &[1]).unwrap();
    assert_eq!(head.units(), &[0xD83D]);
    assert_eq!(tail.units(), &[0xDE00, 0x41]);
    assert!(!head.units().contains(&0xFFFD));
    assert!(!tail.units().contains(&0xFFFD));
}

#[test]
fn html_stringlen_measures_surrogate_entities_without_loss() {
    // 成对代理实体的 😀：一个补充码点，全角 18px → flag=1 得 18；flag=0 得 2 全角字数。
    assert_eq!(
        run_html_int("HTML_STRINGLEN", &[HtmlArg::Str("&#xD83D;&#xDE00;"), HtmlArg::Int(1)]).unwrap(),
        18
    );
    assert_eq!(
        run_html_int("HTML_STRINGLEN", &[HtmlArg::Str("&#xD83D;&#xDE00;"), HtmlArg::Int(0)]).unwrap(),
        2
    );
    // 孤立代理实体：保留为 1 个全角 unit（18px / 2 全角字），不按字面实体文本量宽。
    assert_eq!(
        run_html_int("HTML_STRINGLEN", &[HtmlArg::Str("&#xD800;"), HtmlArg::Int(1)]).unwrap(),
        18
    );
    assert_eq!(
        run_html_int("HTML_STRINGLEN", &[HtmlArg::Str("&#xD800;"), HtmlArg::Int(0)]).unwrap(),
        2
    );
}
