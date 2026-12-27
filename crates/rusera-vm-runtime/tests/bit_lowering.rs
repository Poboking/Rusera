//! W23-L1 回归：SETBIT/CLEARBIT/INVERTBIT 的 lowering 必须按**命令名**分派位操作 op。
//!
//! 根因（W23 step6 seq497 首差）：erbc 语句池里三条命令各占一条记录，`st.code` 指向
//! 串池中的 "SETBIT"/"CLEARBIT"/"INVERTBIT"；而 `st.tag` 是 `StmtTag` 语句类标签
//! （INSTRUCTION=1，见 `rusera-vm-ir/src/program.rs:613-620`），**不是** Kotlin
//! `OpcodeTable.kt:1220-1222` 中 `StatementAlias` 的 0/1/2 variant（后者是 Kotlin 侧
//! 同 opcode 122 别名表，不序列化进 erbc Stmt 头）。旧 lowering 误把 `st.tag` 当 variant，
//! 使源 `SETBIT`（st.tag=1）落入 `("SETBIT",1)=>0` 被当成 CLEARBIT 执行，CFLAG:36 恒 0，
//! qol 剧本选择菜单整段不渲染（golden seq499 剧本按钮 vs actual 过滤按钮）。
//!
//! 语义锚：Kotlin `StatementExecutor.kt:4522-4526`（SETBIT→1 / CLEARBIT→0 / else→2）；
//! C# `FunctionIdentifier.cs:756`（op=1 OR / op=0 AND NOT / else XOR）。
//!
//! 合成 v2 容器（`StmtBody::NoFields` + `ArgBody::Bit`，ArgTag 7）→ `AdaptedImage::open`
//! → `KernelExec` 跑 MAIN → `PRINTV` 读回。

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
            "rusera-w23-l1-bit-{tag}-{}-{stamp}-{n}",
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

/// 位操作语句：tag 1 = INSTRUCTION（NoFields），ArgTag 7 = BIT（dest + 位号列）。
fn bit_stmt(code: u32, dest: u32, exprs: Vec<u32>) -> Stmt {
    Stmt {
        tag: 1,
        line: 1,
        raw: 0,
        code,
        body: StmtBody::NoFields,
        arg: Some(Arg {
            tag: 7,
            is_const: false,
            konst: None,
            body: ArgBody::Bit { dest, exprs },
        }),
    }
}

/// VARSET 语句（用于初值）：tag 1 = INSTRUCTION，ArgTag 44 = SP_VAR_SET（U32x4）。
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

/// SETBIT 必须按命令名降为 op=1（置位）。旧 bug 把 st.tag=1 当 CLEAR，GSC 恒 0。
#[test]
fn setbit_lowering_name_dispatches_to_set() {
    let mut b = CodeBuilder::new();
    let code_set = b.seed_stmt_string("SETBIT");
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");
    let dest = b.intern_stmt_node(var_node("GSC", false, vec![]));
    let bit0 = b.intern_stmt_node(int_node(0));
    let bit2 = b.intern_stmt_node(int_node(2));
    let s0 = b.add_statement(bit_stmt(code_set, dest, vec![bit0]));
    let s1 = b.add_statement(bit_stmt(code_set, dest, vec![bit2]));
    let read = b.intern_stmt_node(var_node("GSC", false, vec![]));
    let s2 = b.add_statement(printv_stmt(code_printv, at_v, vec![read]));
    let meta = meta_with_private_dim("GSC", false, "1");
    let texts =
        run_synthetic("setbit", b, &[(29, s0), (29, s1), (121, s2)], &meta).expect("MAIN run");
    assert_eq!(texts, vec!["5".to_string()]);
}

/// CLEARBIT 按命令名降为 op=0（清位）：GSC=7 清 bit1 → 5。
#[test]
fn clearbit_lowering_name_dispatches_to_clear() {
    let mut b = CodeBuilder::new();
    let code_varset = b.seed_stmt_string("VARSET");
    let code_clear = b.seed_stmt_string("CLEARBIT");
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");
    let dest = b.intern_stmt_node(var_node("GSC", false, vec![]));
    let term7 = b.intern_stmt_node(int_node(7));
    let s0 = b.add_statement(varset_stmt(code_varset, [dest, term7, NONE, NONE]));
    let bit1 = b.intern_stmt_node(int_node(1));
    let s1 = b.add_statement(bit_stmt(code_clear, dest, vec![bit1]));
    let read = b.intern_stmt_node(var_node("GSC", false, vec![]));
    let s2 = b.add_statement(printv_stmt(code_printv, at_v, vec![read]));
    let meta = meta_with_private_dim("GSC", false, "1");
    let texts =
        run_synthetic("clearbit", b, &[(29, s0), (29, s1), (121, s2)], &meta).expect("MAIN run");
    assert_eq!(texts, vec!["5".to_string()]);
}

/// INVERTBIT 按命令名降为 op=2（取反）：GSC=0 翻转 bit0 → 1。
#[test]
fn invertbit_lowering_name_dispatches_to_invert() {
    let mut b = CodeBuilder::new();
    let code_inv = b.seed_stmt_string("INVERTBIT");
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");
    let dest = b.intern_stmt_node(var_node("GSC", false, vec![]));
    let bit0 = b.intern_stmt_node(int_node(0));
    let s0 = b.add_statement(bit_stmt(code_inv, dest, vec![bit0]));
    let read = b.intern_stmt_node(var_node("GSC", false, vec![]));
    let s1 = b.add_statement(printv_stmt(code_printv, at_v, vec![read]));
    let meta = meta_with_private_dim("GSC", false, "1");
    let texts = run_synthetic("invertbit", b, &[(29, s0), (121, s1)], &meta).expect("MAIN run");
    assert_eq!(texts, vec!["1".to_string()]);
}
