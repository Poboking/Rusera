//! W20-L3 B8 Display 语句族定向端到端：
//! - CLEARTEXTBOX：降级零 gap，无宿主时 handler 安全 no-op（有宿主时经 HostBundle.set_text_box("")）。
//! - HTML_PRINTC / HTML_PRINTLC：与 HTML_PRINT 同形 tag27 U32x2，复用 OP_HTML_PRINT 发射文本。
//! - PRINT_RECT / PRINT_SPACE：tag32 SP_PRINT_SHAPE 经 packed Site::PrintImg 降级零 gap；
//!   无宿主时 handler 安全 no-op（skipPrint 下跳过）。
//!
//! 锚：Kotlin StatementExecutor.kt:579-610（HTML_PRINTC/LC）、648-663（PRINT_RECT/SPACE）、
//! 697-699（CLEARTEXTBOX）；C# Process.cs:1798-1800（CLEARTEXTBOX）。
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusera_vm_exec::{ExecConfig, KernelExec, PrintKind};
use rusera_vm_ir::program::{self, Arg, ArgBody, CodeBuilder, ExprNode, Stmt, StmtBody, StmtPool};
use rusera_vm_ir::stmtidx;
use rusera_vm_runtime::{run_entry, AdaptedImage};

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
            "rusera-w20-l3-display-{tag}-{}-{stamp}-{n}",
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

fn write_program(tag: &str, prog: &program::Program<'_>) -> TempDir {
    let dir = TempDir::new(tag);
    let bytes = prog.encode().expect("Program::encode");
    fs::write(dir.path.join("program.erbc"), &bytes).unwrap();
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/kernel-m0/erbc-out/program.meta");
    fs::write(
        dir.path.join("program.meta"),
        fs::read_to_string(fixture).expect("fixture meta"),
    )
    .unwrap();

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

fn nofields(code: u32) -> Stmt {
    Stmt {
        tag: 1,
        line: 1,
        raw: 0,
        code,
        body: StmtBody::NoFields,
        arg: Some(Arg {
            tag: 0,
            is_const: false,
            konst: None,
            body: ArgBody::Void,
        }),
    }
}

fn html_printc_stmt(code: u32, term: u32, opt: u32) -> Stmt {
    Stmt {
        tag: 1,
        line: 1,
        raw: 0,
        code,
        body: StmtBody::NoFields,
        arg: Some(Arg {
            tag: 27,
            is_const: false,
            konst: None,
            body: ArgBody::U32x2([term, opt]),
        }),
    }
}

fn print_shape_stmt(code: u32, terms: Vec<(u32, u8)>) -> Stmt {
    Stmt {
        tag: 1,
        line: 1,
        raw: 0,
        code,
        body: StmtBody::NoFields,
        arg: Some(Arg {
            tag: 32,
            is_const: false,
            konst: None,
            body: ArgBody::Shape(terms),
        }),
    }
}

#[test]
fn cleartextbox_lowers_and_runs_without_host() {
    let mut b = CodeBuilder::new();
    let code = b.seed_stmt_string("CLEARTEXTBOX");
    let s = b.add_statement(nofields(code));
    b.emit(121, s as i32, 0, 0, 1);
    b.emit(23, -1, 0, 0, 1);
    b.declare_function("MAIN", 0, 0, 0, vec![]).unwrap();
    let prog = b.build(0).unwrap();
    let dir = write_program("cleartextbox", &prog);
    let adapted = AdaptedImage::open(&dir.path).expect("open");
    assert!(
        adapted.deferred_gaps().is_empty(),
        "CLEARTEXTBOX must lower: {:?}",
        adapted.deferred_gaps()
    );
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let (ret, _) = run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000).expect("run MAIN");
    assert_eq!(ret, 0);
}

#[test]
fn html_printc_lowers_and_emits_text() {
    let mut b = CodeBuilder::new();
    let code = b.seed_stmt_string("HTML_PRINTC");
    let term = b.intern_stmt_node(str_node("HELLO"));
    let opt = b.intern_stmt_node(int_node(0));
    let s = b.add_statement(html_printc_stmt(code, term, opt));
    b.emit(121, s as i32, 0, 0, 1);
    b.emit(23, -1, 0, 0, 1);
    b.declare_function("MAIN", 0, 0, 0, vec![]).unwrap();
    let prog = b.build(0).unwrap();
    let dir = write_program("htmlprintc", &prog);
    let adapted = AdaptedImage::open(&dir.path).expect("open");
    assert!(
        adapted.deferred_gaps().is_empty(),
        "HTML_PRINTC must lower: {:?}",
        adapted.deferred_gaps()
    );
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000).expect("run MAIN");
    let texts: Vec<String> = kernel
        .console_delta(0)
        .chunks
        .into_iter()
        .filter(|c| c.kind == PrintKind::Text)
        .map(|c| c.text.to_string())
        .collect();
    assert!(
        texts.iter().any(|t| t.contains("HELLO")),
        "HTML_PRINTC should emit HELLO, got {texts:?}"
    );
}

#[test]
fn print_rect_lowers_and_dispatches() {
    let mut b = CodeBuilder::new();
    let code = b.seed_stmt_string("PRINT_RECT");
    let p0 = b.intern_stmt_node(int_node(0));
    let s = b.add_statement(print_shape_stmt(
        code,
        vec![(p0, 0), (p0, 0), (p0, 0), (p0, 0)],
    ));
    b.emit(121, s as i32, 0, 0, 1);
    b.emit(23, -1, 0, 0, 1);
    b.declare_function("MAIN", 0, 0, 0, vec![]).unwrap();
    let prog = b.build(0).unwrap();
    let dir = write_program("printrect", &prog);
    let adapted = AdaptedImage::open(&dir.path).expect("open");
    assert!(
        adapted.deferred_gaps().is_empty(),
        "PRINT_RECT must lower: {:?}",
        adapted.deferred_gaps()
    );
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    // W27-L2：PRINT_RECT 已落真实 handler（host graphics display_shapes 账本；无 host 时 no-op）。
    run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000)
        .expect("PRINT_RECT dispatch handler wired");
}

#[test]
fn print_space_lowers_and_dispatches() {
    let mut b = CodeBuilder::new();
    let code = b.seed_stmt_string("PRINT_SPACE");
    let p0 = b.intern_stmt_node(int_node(56));
    let s = b.add_statement(print_shape_stmt(code, vec![(p0, 0)]));
    b.emit(121, s as i32, 0, 0, 1);
    b.emit(23, -1, 0, 0, 1);
    b.declare_function("MAIN", 0, 0, 0, vec![]).unwrap();
    let prog = b.build(0).unwrap();
    let dir = write_program("printspace", &prog);
    let adapted = AdaptedImage::open(&dir.path).expect("open");
    assert!(
        adapted.deferred_gaps().is_empty(),
        "PRINT_SPACE must lower: {:?}",
        adapted.deferred_gaps()
    );
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    // W27-L2：PRINT_SPACE 已落真实 handler（host graphics display_shapes 账本；无 host 时 no-op）。
    run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000)
        .expect("PRINT_SPACE dispatch handler wired");
}
