//! W17-L4 KeywordIndexArg 降级发射回归（runtime lower_expr → exec 求值端到端）：
//! `ExprNode::KeywordIndexArg { expr: "K", var_name: "AME", dim: 0 }` 此前在
//! `lower_expr.rs` 落入 `other => unsupported`（deferred gap），缺 `LowerSink` 编码。
//! 本测试用合成 v2 容器（CodeBuilder）构造 PRINTV(KeywordIndexArg)：
//! 1. `AdaptedImage::open` 后 `deferred_gaps()` 必须为空（新 arm 成功发射 `EXPR_KEYWORD_INDEX`）；
//! 2. 镜像表达式表中能扫到 `EXPR_KEYWORD_INDEX` 记录（编码落盘）；
//! 3. 注入用户 ERD 关键字表后 `run_entry` 打印关键字对应下标 `5`（exec 求值已有，W16 覆盖）。
//!
//! 锚：契约 §3.2；runtime `src/lower_expr.rs`（arm）、`src/lib.rs`（`LowerSink::keyword_index_arg`）；
//! exec `src/expr.rs::eval_keyword_index_user`。
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusera_vm_exec::{
    ExecConfig, FlatStmtSource, KernelExec, KeywordTable, KeywordTables, EXPR_KEYWORD_INDEX,
};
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
            "rusera-w17-kwidx-{tag}-{}-{stamp}-{n}",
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

fn meta_with_global_dim(raw: &str) -> String {
    let line = format!("global-dims 1\nglobal-dim \"test.erh\" 1 \"{raw}\"");
    let m = fixture_meta().replace("global-dims 0", &line);
    assert!(m.contains(&line), "global-dims replacement missed");
    m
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

fn keyword_table(entries: &[(&str, u32)]) -> KeywordTable {
    let mut t = KeywordTable::new();
    for &(kw, idx) in entries {
        t.insert_keyword(kw, idx);
    }
    t
}

#[test]
fn w17_keyword_index_arg_lowers_and_runs_user_erd() {
    let mut b = CodeBuilder::new();
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");

    // 关键字表达式节点：字符串常量 "K"。
    let kw_expr = b.intern_stmt_node(ExprNode::StrLiteral {
        value: "K".to_string(),
        line: 1,
        col: 1,
    });
    // KeywordIndexArg：用户变量 AME 的位置 0，关键字表达式 kw_expr。
    let kw_arg = b.intern_stmt_node(ExprNode::KeywordIndexArg {
        expr: kw_expr,
        var_name: "AME".to_string(),
        dim: 0,
        line: 1,
        col: 1,
    });
    let s0 = b.add_statement(printv_stmt(code_printv, at_v, vec![kw_arg]));

    b.emit(121, s0 as i32, 0, 0, 1); // PRINTV
    b.emit(23, -1, 0, 0, 1); // _RET
    b.declare_function("MAIN", 0, 0, 0, vec![]).unwrap();
    let prog = b.build(0).unwrap();

    let dir = write_program("kwidx", &prog, &meta_with_global_dim("#DIM AME"));
    let adapted = AdaptedImage::open(&dir.path).expect("open synthetic");

    // 1) 新 arm 成功降级：不得产生 deferred gap（修复前此处为 unsupported 哨兵）。
    assert!(
        adapted.deferred_gaps().is_empty(),
        "KeywordIndexArg must lower without deferred gaps: {:?}",
        adapted.deferred_gaps()
    );

    // 2) 表达式表确实发射了 EXPR_KEYWORD_INDEX 记录。
    let mut found = false;
    for i in 0..adapted.expr_count() {
        if adapted.expr(i).kind == EXPR_KEYWORD_INDEX {
            found = true;
            break;
        }
    }
    assert!(
        found,
        "expected an EXPR_KEYWORD_INDEX expr record in flat image"
    );

    // 3) 注入用户 ERD 关键字表并运行 MAIN：AME[K] -> 5。
    let mut tables = KeywordTables::new();
    tables.set_erd("AME", keyword_table(&[("K", 5)]));
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    kernel.set_keyword_tables(tables);
    let (_ret, _steps) = run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000).expect("run MAIN");
    let events = console_event_lines(&kernel.console_delta(0));
    let texts = event_texts(&events);
    let trimmed: Vec<String> = texts.iter().map(|t| t.trim().to_string()).collect();
    assert_eq!(trimmed, vec!["5".to_string()], "texts={texts:?}");
}
