//! W20-L3 B1 STRDATA 外层 `StmtBody::One` 臂端到端：
//! 真实 4.981 语料里 STRDATA 是 opcode 名，stmt 体类 tag37=DATA（`StmtTag.DATA`），
//! 外层 `One` 是原文串池下标；目标变量在 arg tag12 STR_DATA 的 `ArgBody::One`。
//! 合成 v2 容器（CodeBuilder）→ AdaptedImage::open（lower_stmt One 臂）→ KernelExec 跑 MAIN，
//! 断言：① One 形态 STRDATA 零 deferred gap（降级成功，不落入 `other => unsupported`）；
//! ② DATALIST 开组 + 两条 DATA + ENDLIST 闭组后，STRDATA 随机选到唯一组，组内两行以 `'\n'`
//! 连接写回私有串变量 TALK:0，PRINTV 观测为 `A\nB`（写回语义经真实 lowering→exec 链）。
//!
//! 锚：C# `Process.cs:1801-1829`（STRDATA 随机选组、组内 `'\n'` 连接写回）；
//! Kotlin `StatementExecutor.kt:1881-1892` execStrDataFlat；
//! 线格式 `ErbcFormat.kt:324`（StmtTag.DATA=37）、`ErbcReader.kt:1197`（STR_DATA arg=varRef）、
//! `ErbcWriter.kt:1257`（DATA 体写 `str(s.text)`）。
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
            "rusera-w20-l3-strdata-{tag}-{}-{stamp}-{n}",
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

/// 把 fixture meta 的 `private-dims 0` 换成一条私有字符串数组声明（形状同 assign_str.rs）。
fn meta_with_private_str(name: &str, dims: &str) -> String {
    let line =
        format!("private-dims 1\nprivate-dim \"MAIN\" \"{name}\" 1 0 0 0 0 0 0 1 0 {dims} - -");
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

/// tag37 = DATA 体类（StmtBody::One）；外层 One 是原文串池下标，arg tag2 为表达式节点。
fn data_one_stmt(code: u32, text_idx: u32, expr: u32) -> Stmt {
    Stmt {
        tag: 37,
        line: 1,
        raw: 0,
        code,
        body: StmtBody::One(text_idx),
        arg: Some(Arg {
            tag: 2,
            is_const: false,
            konst: None,
            body: ArgBody::One(expr),
        }),
    }
}

/// STRDATA 真实形态：tag37 + StmtBody::One(原文串下标)，arg tag12 STR_DATA = 目标变量节点。
fn strdata_one_stmt(code: u32, text_idx: u32, dst: u32) -> Stmt {
    Stmt {
        tag: 37,
        line: 1,
        raw: 0,
        code,
        body: StmtBody::One(text_idx),
        arg: Some(Arg {
            tag: 12,
            is_const: false,
            konst: None,
            body: ArgBody::One(dst),
        }),
    }
}

fn nofields(code: u32, tag: u8) -> Stmt {
    Stmt {
        tag,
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

#[test]
fn strdata_one_body_lowers_and_joins_group_into_string_var() {
    let mut b = CodeBuilder::new();
    let code_datalist = b.seed_stmt_string("DATALIST");
    let code_data = b.seed_stmt_string("DATA");
    let code_endlist = b.seed_stmt_string("ENDLIST");
    let code_strdata = b.seed_stmt_string("STRDATA");
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");

    let zero = b.intern_stmt_node(int_node(0));
    let zero2 = b.intern_stmt_node(int_node(0));
    let dst = b.intern_stmt_node(var_node("TALK", true, vec![zero]));
    let read = b.intern_stmt_node(var_node("TALK", true, vec![zero2]));
    let row_a = b.intern_stmt_node(str_node("A"));
    let row_b = b.intern_stmt_node(str_node("B"));

    // DATALIST 开组 → DATA A / DATA B → ENDLIST 闭组（唯一组，STRDATA 必选 idx0）。
    let s_open = b.add_statement(nofields(code_datalist, 28));
    let s_a = b.add_statement(data_one_stmt(code_data, code_data, row_a));
    let s_b = b.add_statement(data_one_stmt(code_data, code_data, row_b));
    let s_close = b.add_statement(nofields(code_endlist, 28));
    // STRDATA 外层 One 形态（B1 新臂）。
    let s_strdata = b.add_statement(strdata_one_stmt(code_strdata, code_strdata, dst));
    // PRINTV TALK:0 观测写回结果。
    let s_print = b.add_statement(printv_stmt(code_printv, at_v, vec![read]));

    for s in [s_open, s_a, s_b, s_close, s_strdata, s_print] {
        b.emit(121, s as i32, 0, 0, 1);
    }
    b.emit(23, -1, 0, 0, 1); // _RET
    b.declare_function("MAIN", 0, 0, 0, vec![]).unwrap();
    let prog = b.build(0).unwrap();

    let dir = write_program("strdata-one", &prog, &meta_with_private_str("TALK", "1"));
    let adapted = AdaptedImage::open(&dir.path).expect("AdaptedImage::open");
    assert!(
        adapted.deferred_gaps().is_empty(),
        "STRDATA One body must fully lower, gaps: {:?}",
        adapted.deferred_gaps()
    );

    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let (ret, _steps) = run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000).expect("run MAIN");
    assert_eq!(ret, 0);

    let texts: Vec<String> = kernel
        .console_delta(0)
        .chunks
        .into_iter()
        .filter(|c| c.kind == PrintKind::Text)
        .map(|c| c.text.to_string())
        .collect();
    assert_eq!(
        texts,
        vec!["A\nB".to_string()],
        "STRDATA 组内两行应以 \\n 连接写回 TALK:0"
    );
}
