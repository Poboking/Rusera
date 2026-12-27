//! 4.981 字符串代入 `'=`（`OperatorCode.ASSIGNMENT_STR`）端到端：合成 v2 容器
//! （`CodeBuilder`）+ 临时 `program.meta` 声明私有字符串数组 → `AdaptedImage::open`
//! （`lib.rs` SET 臂的 `ASSIGNMENT_STR` 识别）→ `KernelExec` 跑 MAIN。
//!
//! 锚：Kotlin `ArgBuilders.kt:1931-1948`（ASSIGNMENT_STR 对字符串变量 = 普通赋值；
//! 整数/浮点左值编译期被拒 `:1784/:1868`），`Operator.kt:46`（`'=` = ASSIGNMENT_STR）；
//! C# `Operator.cs` 同名运算。realturn blocker#4（pc=759468，`PRINT_STATE.ERB:422`）。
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
            "rusera-w5-assignstr-{tag}-{}-{stamp}-{n}",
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

/// 把 fixture meta 的 `private-dims 0` 换成一条私有数组声明（行形状同 `dyn_var.rs`）。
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

fn assign_stmt(code: u32, dest: u32, term: u32) -> Stmt {
    Stmt {
        tag: 4,
        line: 1,
        raw: 0,
        code,
        body: StmtBody::Assign { dest, op: code },
        arg: Some(Arg {
            tag: 36,
            is_const: false,
            konst: None,
            body: ArgBody::Set {
                dest,
                term,
                add_const: 0,
            },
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

#[test]
fn assignment_str_sets_string_value_via_expr_term() {
    // `SARR:0 '= "hi"`（非 const 表达式右值路径）→ `PRINTV SARR:0` → "hi"。
    let mut b = CodeBuilder::new();
    let code_str = b.seed_stmt_string("ASSIGNMENT_STR");
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");
    let zero = b.intern_stmt_node(int_node(0));
    let zero2 = b.intern_stmt_node(int_node(0));
    let dest = b.intern_stmt_node(var_node("SARR", true, vec![zero]));
    let lit = b.intern_stmt_node(str_node("hi"));
    let s0 = b.add_statement(assign_stmt(code_str, dest, lit));
    let read = b.intern_stmt_node(var_node("SARR", true, vec![zero2]));
    let s1 = b.add_statement(printv_stmt(code_printv, at_v, vec![read]));
    let meta = meta_with_private_dim("SARR", true, "3");
    let texts = run_synthetic("assign-str", b, &[(29, s0), (121, s1)], &meta).expect("MAIN run");
    assert_eq!(texts, vec!["hi".to_string()]);
}

#[test]
fn assignment_str_const_rhs_path() {
    // 常量右值（is_const=true，konst 字符串）同样走 ASSIGNMENT_STR 赋值。
    let mut b = CodeBuilder::new();
    let code_str = b.seed_stmt_string("ASSIGNMENT_STR");
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");
    let k = b.seed_stmt_string("const-ok");
    let zero = b.intern_stmt_node(int_node(0));
    let zero2 = b.intern_stmt_node(int_node(0));
    let dest = b.intern_stmt_node(var_node("SARR", true, vec![zero]));
    let dummy = b.intern_stmt_node(str_node("unused"));
    let s0 = b.add_statement(Stmt {
        tag: 4,
        line: 1,
        raw: 0,
        code: code_str,
        body: StmtBody::Assign { dest, op: code_str },
        arg: Some(Arg {
            tag: 36,
            is_const: true,
            konst: Some((k, 0)),
            body: ArgBody::Set {
                dest,
                term: dummy,
                add_const: 0,
            },
        }),
    });
    let read = b.intern_stmt_node(var_node("SARR", true, vec![zero2]));
    let s1 = b.add_statement(printv_stmt(code_printv, at_v, vec![read]));
    let meta = meta_with_private_dim("SARR", true, "3");
    let texts =
        run_synthetic("assign-str-const", b, &[(29, s0), (121, s1)], &meta).expect("MAIN run");
    assert_eq!(texts, vec!["const-ok".to_string()]);
}
