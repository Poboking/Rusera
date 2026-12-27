//! Rust-side leg for `fixtures/kernel-vectors/errors/manifest.tsv`.
//!
//! The Kotlin oracle (GenErrorVectors.kt on the JVM ProcessRuntime) produces the
//! committed vectors. This runner checks, against the live Rust table
//! `rusera_vm_tables::ERROR_TEXTS`, that every CodeEE message in those vectors
//! really is reproducible from a Rust error-text template (zhs) with concrete
//! arguments — or is explicitly listed as a message that has no table row yet
//! (so a silent drift between Kotlin literals and the Rust table cannot hide).
//!
//! Exit codes: 0 pass, 1 mismatch/fail, 2 usage, 3 missing manifest.

use rusera_vm_tables::ERROR_TEXTS;
use std::env;
use std::fs;
use std::process::ExitCode;

/// Kotlin-oracle CodeEE messages that intentionally have no row in
/// `ERROR_TEXTS` (Kotlin-side literals not yet moved into specs/error-texts.yaml).
/// Each one is printed on every run so the debt stays visible.
const NOT_IN_TABLE: &[(&str, &str)] = &[
    ("没有找到指定的函数\"@NO_SUCH_FUNC\"", "undef_user_func_call"),
    (
        "不能将\"@SUB\"的第1个参数从字符串型转换为整型",
        "tryc_catches_call_arg_mismatch",
    ),
    ("函数参数类型错误：需要字符串", "builtin_arg_type_mismatch"),
    (
        "函数 GETTEXTBOX：文本框宿主尚未接线（需要宿主注入 BuiltinHost.textBox）",
        "host_not_wired_textbox",
    ),
    (
        "@SUB的第1个参数不能省略(此警告可以用兼容性配置「ユーザー関数の全ての引数の省略を許可する/ALLOW ARGUMENTS OMISSION FOR USER FUNCTIONS」来无视)",
        "user_func_arg_count_mismatch",
    ),
];

fn hex_to_utf16le(hex: &str) -> Option<String> {
    if hex.is_empty() {
        return Some(String::new());
    }
    let bytes = hex.as_bytes();
    if bytes.len() % 4 != 0 {
        return None;
    }
    let mut units = Vec::with_capacity(bytes.len() / 4);
    for chunk in bytes.chunks(4) {
        let hi = (chunk[0] as char).to_digit(16)?;
        let lo = (chunk[1] as char).to_digit(16)?;
        let b0 = ((hi << 4) | lo) as u8;
        let hi = (chunk[2] as char).to_digit(16)?;
        let lo = (chunk[3] as char).to_digit(16)?;
        let b1 = ((hi << 4) | lo) as u8;
        units.push(u16::from_le_bytes([b0, b1]));
    }
    String::from_utf16(&units).ok()
}

/// Match `msg` against a `{0}`,`{1}`,... template; returns captured args.
fn match_template(tpl: &str, msg: &str) -> Option<Vec<String>> {
    let mut parts: Vec<String> = Vec::new();
    let mut rest = tpl;
    while let Some(open) = rest.find('{') {
        let Some(close_rel) = rest[open..].find('}') else {
            return None;
        };
        parts.push(rest[..open].to_string());
        rest = &rest[open + close_rel + 1..];
    }
    parts.push(rest.to_string());
    // parts.len() == placeholders + 1
    if parts.len() < 2 {
        return if msg == tpl { Some(Vec::new()) } else { None };
    }
    fn step(parts: &[String], idx: usize, tail: &str, acc: &mut Vec<String>) -> bool {
        if idx == parts.len() - 1 {
            let last = &parts[idx];
            if tail == last {
                return true;
            }
            return false;
        }
        let lit = &parts[idx];
        if !tail.starts_with(lit) {
            return false;
        }
        let after = &tail[lit.len()..];
        let next_lit = &parts[idx + 1];
        let mut search_from = 0usize;
        while let Some(rel) = after[search_from..].find(next_lit.as_str()) {
            let cut = search_from + rel;
            let arg = &after[..cut];
            if !arg.is_empty() {
                acc.push(arg.to_string());
                if step(parts, idx + 1, &after[cut..], acc) {
                    return true;
                }
                acc.pop();
            }
            let advance = after[cut..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            search_from = cut + advance;
            if search_from >= after.len() {
                break;
            }
        }
        false
    }
    let mut acc = Vec::new();
    if step(&parts, 0, msg, &mut acc) {
        Some(acc)
    } else {
        None
    }
}

#[allow(dead_code)]
struct Row {
    id: String,
    group: String,
    status: String,
    error_class: String,
    error_line0: String,
    display_line: String,
    error_func: String,
    error_pc: String,
    message: String,
    console: String,
}

fn parse_manifest(text: &str) -> Vec<Row> {
    let mut out = Vec::new();
    for line in text.lines().skip(1) {
        if line.trim().is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 10 {
            continue;
        }
        out.push(Row {
            id: f[0].to_string(),
            group: f[1].to_string(),
            status: f[2].to_string(),
            error_class: f[3].to_string(),
            error_line0: f[4].to_string(),
            display_line: f[5].to_string(),
            error_func: f[6].to_string(),
            error_pc: f[7].to_string(),
            message: hex_to_utf16le(f[8]).unwrap_or_default(),
            console: hex_to_utf16le(f[9]).unwrap_or_default(),
        });
    }
    out
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let manifest = args.get(1).map(|s| s.as_str()).unwrap_or(
        "fixtures/kernel-vectors/errors/manifest.tsv",
    );
    let text = match fs::read_to_string(manifest) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[error-vectors] cannot read {manifest}: {e}");
            return ExitCode::from(3);
        }
    };
    let rows = parse_manifest(&text);
    if rows.is_empty() {
        eprintln!("[error-vectors] empty manifest {manifest}");
        return ExitCode::from(3);
    }

    let mut fail = 0usize;
    let mut table_matched = 0usize;
    let mut allowlisted = 0usize;
    let mut matches: Vec<(String, String, Vec<String>)> = Vec::new();
    for r in &rows {
        if r.status != "error" || r.error_class != "CodeEE" {
            continue;
        }
        let mut hit: Option<(String, Vec<String>)> = None;
        for row in ERROR_TEXTS.iter() {
            if let Some(caps) = match_template(row.zhs, &r.message) {
                // arity must agree: count of {n} placeholders == caps.len()
                let arity = row.zhs.matches('{').count();
                if arity == caps.len() {
                    hit = Some((row.id.to_string(), caps));
                    break;
                }
            }
        }
        if let Some((id, caps)) = hit {
            println!(
                "[error-vectors] OK  {} <- table {} args={:?}",
                r.id, id, caps
            );
            matches.push((r.id.clone(), id, caps));
            table_matched += 1;
            continue;
        }
        if NOT_IN_TABLE.iter().any(|(m, _)| *m == r.message) {
            println!("[error-vectors] OK  {} <- allowlisted non-table message", r.id);
            allowlisted += 1;
            continue;
        }
        println!(
            "[error-vectors] FAIL {} message has no Rust table row and is not allowlisted: {:?}",
            r.id, r.message
        );
        fail += 1;
    }

    // Pinned table rows the oracle vectors rely on (exact Kotlin zhs text).
    let want: &[(&str, &str)] = &[
        ("DivideByZero", "除数为0的除法运算"),
        (
            "OoRVarArg",
            "数组变量\"{0}\"的第{1}参数({2})超出数组范围",
        ),
        ("ArgsCountNotMatches", "{0}函数: 需要{1}个参数，但传入了{2}个"),
    ];
    for (id, zhs) in want {
        match ERROR_TEXTS.iter().find(|r| r.id == *id) {
            Some(r) if r.zhs == *zhs => println!("[error-vectors] OK  table {id} zhs pinned"),
            Some(r) => {
                println!(
                    "[error-vectors] FAIL table {id} zhs drifted: {:?} != {:?}",
                    r.zhs, zhs
                );
                fail += 1;
            }
            None => {
                println!("[error-vectors] FAIL table row {id} missing");
                fail += 1;
            }
        }
    }

    // Cross-check the concrete vectors that must be table-backed.
    let expect_arg: &[(&str, &str, &[&str])] = &[
        (
            "array_index_oob_read",
            "OoRVarArg",
            &["UARR", "1", "5"],
        ),
        ("system_array_index_oob", "OoRVarArg", &["FLAG", "1", "1000000"]),
        ("local_array_index_oob", "OoRVarArg", &["LOCAL", "1", "1000"]),
        (
            "builtin_arg_count_mismatch",
            "ArgsCountNotMatches",
            &["POWER", "2", "1"],
        ),
    ];
    for (case, tid, args) in expect_arg {
        let got = matches.iter().find(|(c, _, _)| c == case);
        match got {
            Some((_, id, caps)) if id == tid && caps.iter().map(|s| s.as_str()).collect::<Vec<_>>() == *args => {
                println!("[error-vectors] OK  pinned match {case} -> {tid} {args:?}")
            }
            other => {
                println!(
                    "[error-vectors] FAIL pinned match {case}: expected {tid} {args:?}, got {other:?}"
                );
                fail += 1;
            }
        }
    }
    let divz = matches
        .iter()
        .find(|(c, _, _)| c == "float_div_by_zero_runtime");
    match divz {
        Some((_, id, _)) if id == "DivideByZero" => {
            println!("[error-vectors] OK  float_div_by_zero_runtime -> DivideByZero")
        }
        other => {
            println!("[error-vectors] FAIL float_div_by_zero_runtime expected DivideByZero, got {other:?}");
            fail += 1;
        }
    }
    // TRYC / warning rows are behavioral, not table-backed: assert their status shape.
    for (case, status, console) in [
        ("tryc_catches_missing_func", "ok", "CAUGHT\nDONE\n"),
        ("tryc_does_not_catch_runtime_zerodiv", "error", "IN\n"),
        ("tryc_success_path", "ok", "CALLEE\nNO_CATCH\nDONE\n"),
        ("int_div_zero_warning", "ok", "零除: 7 / 0\n"),
    ] {
        let got = rows.iter().find(|r| r.id == case);
        match got {
            Some(r) if r.status == status && r.console == console => {
                println!("[error-vectors] OK  behavior {case} status={status}")
            }
            other => {
                println!("[error-vectors] FAIL behavior {case}: expected status={status} console={console:?}, got {:?}",
                    other.map(|r| (&r.status, &r.console)));
                fail += 1;
            }
        }
    }

    println!(
        "[error-vectors] total={} codeee={} table_matched={} allowlisted={} fail={}",
        rows.len(),
        rows.iter().filter(|r| r.status == "error" && r.error_class == "CodeEE").count(),
        table_matched,
        allowlisted,
        fail
    );
    if table_matched + allowlisted == 0 {
        println!("[error-vectors] FAIL no CodeEE messages were checked");
        return ExitCode::from(1);
    }
    if fail == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
