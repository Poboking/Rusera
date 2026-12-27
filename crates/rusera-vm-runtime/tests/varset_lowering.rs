//! VARSET 端到端（合成 v2 容器 `StmtBody::NoFields` + `ArgBody::U32x4` SP_VAR_SET）：
//! `CodeBuilder` → `AdaptedImage::open`（`lib.rs` NoFields "VARSET" 臂 → `varset_lower`）→
//! `KernelExec` 跑 MAIN → `PRINTV` 读回。
//!
//! 锚：Kotlin `StatementExecutor.kt:2195-2240` `execVarSetFlat`；
//! `VariableStore.kt:1938-2174` `setAll/setAllStr` + `:2210-2217` `checkRangeEndpoints`；
//! C# `FunctionIdentifier.cs:1625-1669` / `VariableEvaluator.cs:119,157,180`。
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusera_vm_exec::{ExecConfig, KernelExec};
use rusera_vm_ir::program::{self, Arg, ArgBody, CodeBuilder, ExprNode, Stmt, StmtBody, StmtPool};
use rusera_vm_ir::stmtidx;
use rusera_vm_runtime::{console_event_lines, run_entry, AdaptedImage};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let n = TEMP_SEQ.fetch_add(1, Ordering::SeqCst);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "rusera-w11-varset-{tag}-{}-{stamp}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write_program(tag: &str, prog: &program::Program<'_>, meta: &str) -> TempDir {
    let dir = TempDir::new(tag);
    let bytes = prog.encode().expect("Program::encode");
    fs::write(dir.path.join("program.erbc"), &bytes).unwrap();
    fs::write(dir.path.join("program.meta"), meta.as_bytes()).unwrap();

    let pool: &StmtPool = prog
        .stmts
        .as_ref()
        .expect("synthetic program has a stmt pool");
    let (records, offsets) = program::encode_stmt_records(pool).expect("encode stmt records");
    assert_eq!(offsets.len(), pool.stmts.len());
    let mut sidecar = Vec::new();
    sidecar.extend_from_slice(stmtidx::MAGIC);
    sidecar.extend_from_slice(&2u32.to_le_bytes());
    sidecar.extend_from_slice(&(offsets.len() as u32).to_le_bytes());
    sidecar.extend_from_slice(&(records.len() as u32).to_le_bytes());
    let crc = stmtidx::crc32(&records);
    sidecar.extend_from_slice(&crc.to_le_bytes());
    for off in &offsets {
        sidecar.extend_from_slice(&off.to_le_bytes());
    }
    fs::write(dir.path.join("program.stmt.idx"), &sidecar).unwrap();
    dir
}

fn fixture_meta() -> String {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/kernel-m0/erbc-out/program.meta");
    fs::read_to_string(fixture).expect("fixture program.meta")
}

/// 把 fixture meta 的 `private-dims 0` 换成一条私有数组声明（行形状同 `assign_str.rs`）。
fn meta_with_private_dim(name: &str, is_str: bool, dims: &str) -> String {
    let line = format!(
        "private-dims 1\nprivate-dim \"MAIN\" \"{name}\" {} 0 0 0 0 0 0 1 0 {dims} - -",
        if is_str { 1 } else { 0 }
    );
    let m = fixture_meta().replace("private-dims 0", &line);
    assert!(m.contains(&line), "private-dims replacement missed");
    m
}

fn int_node(v: i64) -> ExprNode {
    ExprNode::IntLiteral {
        value: v,
        line: 1,
        col: 1,
    }
}

fn str_node(s: &str) -> ExprNode {
    ExprNode::StrLiteral {
        value: s.to_string(),
        line: 1,
        col: 1,
    }
}

fn var_node(name: &str, is_str: bool, indices: Vec<u32>) -> ExprNode {
    ExprNode::VarRef {
        name: name.into(),
        sub_key: None,
        operand_type: if is_str { 1 } else { 0 },
        is_no_arg: false,
        is_const: false,
        indices,
        line: 1,
        col: 1,
    }
}

/// `VARSET` 语句记录：tag 1 = `INSTRUCTION`（NoFields），ArgTag 44 = `SP_VAR_SET`（U32x4）。
fn varset_stmt(code: u32, args: [u32; 4]) -> Stmt {
    Stmt {
        tag: 1,
        line: 1,
        raw: 0,
        code,
        body: StmtBody::NoFields,
        arg: Some(Arg {
            tag: 44,
            is_const: false,
            konst: None,
            body: ArgBody::U32x4(args),
        }),
    }
}

fn printv_stmt(code: u32, at_v: u32, exprs: Vec<u32>) -> Stmt {
    Stmt {
        tag: 2,
        line: 1,
        raw: 0,
        code,
        body: StmtBody::Print {
            arg_type: at_v,
            bits: 0,
            flag: 0,
        },
        arg: Some(Arg {
            tag: 33,
            is_const: false,
            konst: None,
            body: ArgBody::ExprList(exprs),
        }),
    }
}

fn event_texts(events: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for line in events {
        if let Some(at) = line.find("\"utf16le_hex\":\"") {
            let rest = &line[at + "\"utf16le_hex\":\"".len()..];
            let hex = &rest[..rest.find('"').unwrap()];
            let bytes: Vec<u8> = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                .collect();
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            out.push(String::from_utf16(&units).unwrap());
        }
    }
    out
}

fn run_synthetic(
    tag: &str,
    b: CodeBuilder,
    stmts: &[(i32, u32)],
    meta: &str,
) -> Result<Vec<String>, String> {
    let mut b = b;
    for (marker, s) in stmts {
        b.emit(*marker, *s as i32, 0, 0, 1);
    }
    b.emit(23, -1, 0, 0, 1); // _RET
    b.declare_function("MAIN", 0, 0, 0, vec![]).unwrap();
    let prog = b.build(0).unwrap();
    let dir = write_program(tag, &prog, meta);
    let adapted = AdaptedImage::open(&dir.path).map_err(|e| format!("open: {e}"))?;
    if !adapted.deferred_gaps().is_empty() {
        return Err(format!("deferred gaps: {:?}", adapted.deferred_gaps()));
    }
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let (_ret, _steps) = run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000)?;
    let events = console_event_lines(&kernel.console_delta(0));
    Ok(event_texts(&events))
}

const NONE: u32 = u32::MAX;

#[test]
fn varset_lowering_scalar_private_int() {
    // VARSET GSC, 7 → PRINTV GSC → "7"。
    let mut b = CodeBuilder::new();
    let code_varset = b.seed_stmt_string("VARSET");
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");
    let dest = b.intern_stmt_node(var_node("GSC", false, vec![]));
    let term = b.intern_stmt_node(int_node(7));
    let s0 = b.add_statement(varset_stmt(code_varset, [dest, term, NONE, NONE]));
    let read = b.intern_stmt_node(var_node("GSC", false, vec![]));
    let s1 = b.add_statement(printv_stmt(code_printv, at_v, vec![read]));
    let meta = meta_with_private_dim("GSC", false, "1");
    let texts = run_synthetic("scalar-int", b, &[(29, s0), (121, s1)], &meta).expect("MAIN run");
    assert_eq!(texts, vec!["7".to_string()]);
}

#[test]
fn varset_lowering_scalar_private_str() {
    // VARSET SSC, "hi" → PRINTV SSC → "hi"。
    let mut b = CodeBuilder::new();
    let code_varset = b.seed_stmt_string("VARSET");
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");
    let dest = b.intern_stmt_node(var_node("SSC", true, vec![]));
    let term = b.intern_stmt_node(str_node("hi"));
    let s0 = b.add_statement(varset_stmt(code_varset, [dest, term, NONE, NONE]));
    let read = b.intern_stmt_node(var_node("SSC", true, vec![]));
    let s1 = b.add_statement(printv_stmt(code_printv, at_v, vec![read]));
    let meta = meta_with_private_dim("SSC", true, "1");
    let texts = run_synthetic("scalar-str", b, &[(29, s0), (121, s1)], &meta).expect("MAIN run");
    assert_eq!(texts, vec!["hi".to_string()]);
}

#[test]
fn varset_lowering_int_array_interval_via_printv() {
    // VARSET GA, 5, 1, 3 → 槽 1、2 为 5；PRINTV 读回 GA:0..3 → 0 5 5 0。
    let mut b = CodeBuilder::new();
    let code_varset = b.seed_stmt_string("VARSET");
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");
    let dest = b.intern_stmt_node(var_node("GA", false, vec![]));
    let term = b.intern_stmt_node(int_node(5));
    let start = b.intern_stmt_node(int_node(1));
    let end = b.intern_stmt_node(int_node(3));
    let s0 = b.add_statement(varset_stmt(code_varset, [dest, term, start, end]));
    let mut stmts = vec![(29, s0)];
    for i in 0..4u32 {
        let ix = b.intern_stmt_node(int_node(i as i64));
        let read = b.intern_stmt_node(var_node("GA", false, vec![ix]));
        let s = b.add_statement(printv_stmt(code_printv, at_v, vec![read]));
        stmts.push((121, s));
    }
    let meta = meta_with_private_dim("GA", false, "4");
    let texts = run_synthetic("int-interval", b, &stmts, &meta).expect("MAIN run");
    assert_eq!(
        texts,
        vec![
            "0".to_string(),
            "5".to_string(),
            "5".to_string(),
            "0".to_string()
        ]
    );
}

#[test]
fn varset_lowering_str_array_interval_via_printv() {
    // VARSET SA, "ab", 1, 3 → 槽 1、2 为 "ab"；PRINTV 读回 SA:1、SA:2 → ab,ab。
    let mut b = CodeBuilder::new();
    let code_varset = b.seed_stmt_string("VARSET");
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");
    let dest = b.intern_stmt_node(var_node("SA", true, vec![]));
    let term = b.intern_stmt_node(str_node("ab"));
    let start = b.intern_stmt_node(int_node(1));
    let end = b.intern_stmt_node(int_node(3));
    let s0 = b.add_statement(varset_stmt(code_varset, [dest, term, start, end]));
    let mut stmts = vec![(29, s0)];
    for i in 1..3u32 {
        let ix = b.intern_stmt_node(int_node(i as i64));
        let read = b.intern_stmt_node(var_node("SA", true, vec![ix]));
        let s = b.add_statement(printv_stmt(code_printv, at_v, vec![read]));
        stmts.push((121, s));
    }
    let meta = meta_with_private_dim("SA", true, "4");
    let texts = run_synthetic("str-interval", b, &stmts, &meta).expect("MAIN run");
    assert_eq!(texts, vec!["ab".to_string(), "ab".to_string()]);
}

#[test]
fn varset_lowering_out_of_range_end_reports_error() {
    // VARSET GA, 5, 2, 9（len 4）→ 第 4 参数越界。
    let mut b = CodeBuilder::new();
    let code_varset = b.seed_stmt_string("VARSET");
    let dest = b.intern_stmt_node(var_node("GA", false, vec![]));
    let term = b.intern_stmt_node(int_node(5));
    let start = b.intern_stmt_node(int_node(2));
    let end = b.intern_stmt_node(int_node(9));
    let s0 = b.add_statement(varset_stmt(code_varset, [dest, term, start, end]));
    let meta = meta_with_private_dim("GA", false, "4");
    let err = run_synthetic("oor", b, &[(29, s0)], &meta).expect_err("must fail");
    assert!(
        err.contains("VARSET命令的第4个参数(9)超出数组\"GA\"的范围"),
        "unexpected error: {err}"
    );
}

#[test]
fn varset_lowering_ignores_element_subscript_for_user_array() {
    // Kotlin execVarSetFlat：非角色数据变量的 idx 不参与 setAll——`VARSET GA:0, 7`
    // 等价于整段覆盖（start 缺省 0，end 缺省 getLength=4）。PC 705957 的实际形状
    // 即 `VarRef{name:"RECIPE_ORIG_ING", indices:[0]}`。
    let mut b = CodeBuilder::new();
    let code_varset = b.seed_stmt_string("VARSET");
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");
    let sub = b.intern_stmt_node(int_node(0));
    let dest = b.intern_stmt_node(var_node("GA", false, vec![sub]));
    let term = b.intern_stmt_node(int_node(7));
    let s0 = b.add_statement(varset_stmt(code_varset, [dest, term, NONE, NONE]));
    let mut stmts = vec![(29, s0)];
    for i in 0..2u32 {
        let ix = b.intern_stmt_node(int_node(i as i64));
        let read = b.intern_stmt_node(var_node("GA", false, vec![ix]));
        let s = b.add_statement(printv_stmt(code_printv, at_v, vec![read]));
        stmts.push((121, s));
    }
    let meta = meta_with_private_dim("GA", false, "4");
    let texts = run_synthetic("sub-ignored", b, &stmts, &meta).expect("MAIN run");
    assert_eq!(texts, vec!["7".to_string(), "7".to_string()]);
}
