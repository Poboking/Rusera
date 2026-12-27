//! W15-A SETFONT runtime 降级端到端：合成 v2 容器 → AdaptedImage::open（lower_stmt NoFields
//! 的 SETFONT 臂）→ KernelExec 跑 MAIN，断言 `console_font` 活状态。
//!
//! 锚：C# `Process.cs:1531-1534`（Console.SetFont）；Kotlin `StatementExecutor.kt:515-518`；
//! 空串/NO_EXPR 回落默认字体 `EmueraConsole.cs:2826-2836`。
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusera_vm_exec::{ExecConfig, KernelExec};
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
            "rusera-w15-setfont-{tag}-{}-{stamp}-{n}",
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
    fs::copy(fixture, dir.path.join("program.meta")).unwrap();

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

fn setfont_stmt(code: u32, arg: Arg) -> Stmt {
    Stmt {
        tag: 1, // INSTRUCTION（NoFields）
        line: 1,
        raw: 0,
        code,
        body: StmtBody::NoFields,
        arg: Some(arg),
    }
}

fn str_node(s: &str) -> ExprNode {
    ExprNode::StrLiteral {
        value: s.to_string(),
        line: 1,
        col: 1,
    }
}

fn finish_program(mut b: CodeBuilder, stmts: &[u32]) -> program::Program<'static> {
    for s in stmts {
        b.emit(121, *s as i32, 0, 0, 1);
    }
    b.emit(23, -1, 0, 0, 1); // _RET
    b.declare_function("MAIN", 0, 0, 0, vec![]).unwrap();
    b.declare_function("ADD2", b.here(), 2, 2, vec!["ARG".into(), "ARGS".into()])
        .unwrap();
    b.emit(23, -1, 0, 0, 1);
    b.build(0).unwrap()
}

/// 用闭包在同一 CodeBuilder 内构造 SETFONT 的 Arg（const 串下标 / 表达式节点都依赖 b）。
fn run_setfont(tag: &str, build_arg: impl FnOnce(&mut CodeBuilder) -> Arg) -> String {
    let mut b = CodeBuilder::new();
    let code = b.seed_stmt_string("SETFONT");
    let arg = build_arg(&mut b);
    let s0 = b.add_statement(setfont_stmt(code, arg));
    let prog = finish_program(b, &[s0]);
    let dir = write_program(tag, &prog);
    let adapted = AdaptedImage::open(&dir.path).unwrap_or_else(|e| panic!("open: {e}"));
    assert!(
        adapted.deferred_gaps().is_empty(),
        "SETFONT must fully lower, gaps: {:?}",
        adapted.deferred_gaps()
    );
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let (ret, _steps) =
        run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000).unwrap_or_else(|e| panic!("run: {e}"));
    assert_eq!(ret, 0);
    kernel.console_font().to_string()
}

#[test]
fn setfont_const_lowers_and_sets_font() {
    let font = run_setfont("const", |b| {
        let idx = b.seed_stmt_string("MS Gothic");
        let dummy = b.intern_stmt_node(str_node("unused"));
        Arg {
            tag: 2,
            is_const: true,
            konst: Some((idx, 0)),
            body: ArgBody::One(dummy),
        }
    });
    assert_eq!(font, "MS Gothic");
}

#[test]
fn setfont_expr_lowers_and_sets_font() {
    let font = run_setfont("expr", |b| {
        let node = b.intern_stmt_node(str_node("Yu Gothic"));
        Arg {
            tag: 2,
            is_const: false,
            konst: None,
            body: ArgBody::One(node),
        }
    });
    assert_eq!(font, "Yu Gothic");
}

#[test]
fn setfont_void_arg_defaults_to_empty() {
    let font = run_setfont("void", |_| Arg {
        tag: 0,
        is_const: false,
        konst: None,
        body: ArgBody::Void,
    });
    assert!(font.is_empty(), "NO_EXPR/Void 落默认空字体，got {font:?}");
}
