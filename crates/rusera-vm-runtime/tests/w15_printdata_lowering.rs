//! W15-B DATA/DATALIST/ENDLIST/PRINTDATA runtime 降级端到端：
//! 合成 v2 容器 → AdaptedImage::open（lower_stmt 的 One/NoFields 臂）→ KernelExec 跑 MAIN，
//! 断言无 deferred gap 且 PRINTDATA 经运行期数据表发射组内文本。
//!
//! 锚：C# `FunctionIdentifier.cs:270-319`（PRINTDATA）、`ErbLoader.cs:1466-1499`（DATALIST 成组）；
//! Kotlin `StatementExecutor.kt:1833-1892`。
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
            "rusera-w15-printdata-{tag}-{}-{stamp}-{n}",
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

fn nofields(code: u32, tag: u8, arg: Option<Arg>) -> Stmt {
    let arg = Some(arg.unwrap_or(Arg {
        tag: 0,
        is_const: false,
        konst: None,
        body: ArgBody::Void,
    }));
    Stmt {
        tag,
        line: 1,
        raw: 0,
        code,
        body: StmtBody::NoFields,
        arg,
    }
}

fn run_stmts(tag: &str, build: impl FnOnce(&mut CodeBuilder) -> Vec<u32>) -> String {
    let mut b = CodeBuilder::new();
    let stmts = build(&mut b);
    let prog = finish_program(b, &stmts);
    let dir = write_program(tag, &prog);
    let adapted = AdaptedImage::open(&dir.path).unwrap_or_else(|e| panic!("open: {e}"));
    assert!(
        adapted.deferred_gaps().is_empty(),
        "DATA family must fully lower, gaps: {:?}",
        adapted.deferred_gaps()
    );
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let (ret, _steps) =
        run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000).unwrap_or_else(|e| panic!("run: {e}"));
    assert_eq!(ret, 0);
    kernel
        .console_delta(0)
        .chunks
        .into_iter()
        .filter(|c| c.kind == PrintKind::Text)
        .map(|c| c.text.to_string())
        .collect()
}

#[test]
fn datalist_data_endlist_printdata_lowers_and_prints_group() {
    let out = run_stmts("group", |b| {
        let dl = b.seed_stmt_string("DATALIST");
        let data = b.seed_stmt_string("DATA");
        let el = b.seed_stmt_string("ENDLIST");
        let pd = b.seed_stmt_string("PRINTDATA");
        let ed = b.seed_stmt_string("ENDDATA");
        let node = b.intern_stmt_node(str_node("A"));
        let s_dl = b.add_statement(nofields(dl, 29, None));
        let s_data = b.add_statement(Stmt {
            tag: 37,
            line: 1,
            raw: 0,
            code: data,
            body: StmtBody::One(node),
            arg: Some(Arg {
                tag: 2,
                is_const: false,
                konst: None,
                body: ArgBody::One(node),
            }),
        });
        let s_el = b.add_statement(nofields(el, 30, None));
        let s_pd = b.add_statement(nofields(
            pd,
            3,
            // ArgTag.PRINT_DATA=10 是 One 形状（program.rs:707）；无 dest 用 NONE_REF(u32::MAX)。
            Some(Arg {
                tag: 10,
                is_const: false,
                konst: None,
                body: ArgBody::One(u32::MAX),
            }),
        ));
        // ENDDATA 是 PRINTDATA 的配对块结束标记（C# DO_NOTHING，FunctionIdentifier.cs:4019），
        // 降级为 OP_NOP，不改变输出。
        let s_ed = b.add_statement(nofields(ed, 30, None));
        vec![s_dl, s_data, s_el, s_pd, s_ed]
    });
    assert_eq!(out, "A");
}

#[test]
fn printdatal_suffix_lowers_newline_flag() {
    let out = run_stmts("l-suffix", |b| {
        let data = b.seed_stmt_string("DATA");
        let pd = b.seed_stmt_string("PRINTDATAL");
        let node = b.intern_stmt_node(str_node("B"));
        let s_data = b.add_statement(Stmt {
            tag: 37,
            line: 1,
            raw: 0,
            code: data,
            body: StmtBody::One(node),
            arg: Some(Arg {
                tag: 2,
                is_const: false,
                konst: None,
                body: ArgBody::One(node),
            }),
        });
        let s_pd = b.add_statement(nofields(
            pd,
            3,
            Some(Arg {
                tag: 10,
                is_const: false,
                konst: None,
                body: ArgBody::One(u32::MAX),
            }),
        ));
        vec![s_data, s_pd]
    });
    // L 后缀：组文本后补一个换行。
    assert_eq!(out, "B\n");
}
