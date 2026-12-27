//! K1 合成端到端：位运算表达式与 PRINTS(STR_EXPRESSION) 的 lower + 执行语义。
//!
//! 合成 v2 容器（CodeBuilder）→ 写四件套风格的三件（erbc/meta/stmt.idx）→
//! `AdaptedImage::open` → `KernelExec` 跑 MAIN，逐条断言输出文本与返回值。
//! 锚：Operator.kt:36-42、Expr.kt:680/864-869、PrintSpec.kt:64-71、
//! StatementExecutor.kt:3096-3101。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusera_vm_exec::{ExecConfig, KernelExec, YieldKind};
use rusera_vm_ir::program::{
    self, Arg, ArgBody, CodeBuilder, ExprNode, FormConv, FormPart, Stmt, StmtBody, StmtPool,
};
use rusera_vm_ir::stmtidx;
use rusera_vm_ir::ProgramImage;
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
            "rusera-k1-ops-{tag}-{}-{stamp}-{n}",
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

/// 写三件套到临时目录：erbc + 复制的合法 meta + 由 `encode_stmt_records` 生成的 v2 侧车。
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
    sidecar.extend_from_slice(&2u32.to_le_bytes()); // version 2（带 CRC）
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

fn print_stmt(code: u32, arg_type: u32, arg: Arg) -> Stmt {
    Stmt {
        tag: 2, // PRINT
        line: 1,
        raw: 0,
        code,
        // W22-L1 根因①：bits bit0 是 isLineEnd 标记（默认 true），显式换行由 flag 0x100(L)
        // 触发；本夹具的合成 PRINT 均按 PRINTL 语义带换行。
        body: StmtBody::Print {
            arg_type,
            bits: 1,
            flag: 0x100,
        },
        arg: Some(arg),
    }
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

fn bin_node(op: &str, left: u32, right: u32) -> ExprNode {
    ExprNode::Binary {
        op: op.to_string(),
        left,
        right,
        operand_type: 0,
        line: 1,
        col: 1,
    }
}

/// 把 `events.jsonl` 风格的 console 事件行解成可读文本（只取 print 的 utf16le_hex）。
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

/// 构造含以下代码的合成程序：
/// - stmt0: PRINTS("hi {}")      —— 非 const 的 STR_EXPRESSION，花括号必须按字面输出
/// - stmt1: PRINTS 常量 "cs{}"   —— is_const 路径，同样按字面
/// - stmt2: PRINTS FormString("v=" + %7%) —— FormString 节点走 lower_form
/// - 之后 _EVAL 六条位运算表达式并 _PRINTV 输出：BIT_AND/BIT_OR/BIT_XOR/LEFT_SHIFT/RIGHT_SHIFT/BIT_NOT
fn build_ops_program() -> program::Program<'static> {
    let mut b = CodeBuilder::new();
    let code_prints = b.seed_stmt_string("PRINTS");
    let at_str_expr = b.seed_stmt_string("STR_EXPRESSION");

    // stmt0：非 const，body=One(StrLiteral)
    let lit_braces = b.intern_stmt_node(str_node("hi {}"));
    let s0 = b.add_statement(print_stmt(
        code_prints,
        at_str_expr,
        Arg {
            tag: 2,
            is_const: false,
            konst: None,
            body: ArgBody::One(lit_braces),
        },
    ));

    // stmt1：is_const + konst 串（串池下标在段 3 串池）
    let const_idx = b.seed_stmt_string("cs{}");
    let lit_dummy = b.intern_stmt_node(str_node("unused"));
    let s1 = b.add_statement(print_stmt(
        code_prints,
        at_str_expr,
        Arg {
            tag: 2,
            is_const: true,
            konst: Some((const_idx, 0)),
            body: ArgBody::One(lit_dummy),
        },
    ));

    // stmt2：FormString（Text + Embedded Percent 无宽度）
    let emb_int = b.intern_stmt_node(int_node(7));
    let form_node = b.intern_stmt_node(ExprNode::FormString {
        parts: vec![
            FormPart::Text("v=".to_string()),
            FormPart::Embedded {
                ast: emb_int,
                conv: FormConv::Percent {
                    width: None,
                    align_left: false,
                },
            },
        ],
        line: 1,
        col: 1,
    });
    let s2 = b.add_statement(print_stmt(
        code_prints,
        at_str_expr,
        Arg {
            tag: 2,
            is_const: false,
            konst: None,
            body: ArgBody::One(form_node),
        },
    ));

    b.emit(121, s0 as i32, 0, 0, 1);
    b.emit(121, s1 as i32, 0, 0, 1);
    b.emit(121, s2 as i32, 0, 0, 1);

    // 位运算表达式（段 2 表达式池）
    let cases: [(&str, u32, u32, i32); 5] = [
        ("BIT_AND", 12, 10, 0),
        ("BIT_OR", 8, 1, 1),
        ("BIT_XOR", 9, 3, 2),
        ("LEFT_SHIFT", 1, 4, 3),
        ("RIGHT_SHIFT", 256, 4, 4),
    ];
    for (op, l, r, slot) in cases {
        let ln = b.intern_expr(int_node(l as i64));
        let rn = b.intern_expr(int_node(r as i64));
        let node = b.intern_expr(bin_node(op, ln, rn));
        let root = b.expr_root(node);
        b.emit(27, root as i32, slot, 0, 1); // _EVAL root -> temp slot
        b.emit(24, slot, 1, 0, 1); // _PRINTV slot newline=1
    }
    // BIT_NOT(0) = -1
    let zero = b.intern_expr(int_node(0));
    let not_node = b.intern_expr(ExprNode::Unary {
        op: "BIT_NOT".to_string(),
        operand: zero,
        line: 1,
        col: 1,
    });
    let not_root = b.expr_root(not_node);
    b.emit(27, not_root as i32, 5, 0, 1);
    b.emit(24, 5, 1, 0, 1);

    b.emit(23, -1, 0, 0, 1); // _RET NONE
                             // slot_count=6：MAIN 的临时槽 0..=5（_EVAL/_PRINTV 用）。
    b.declare_function("MAIN", 0, 0, 6, vec![]).unwrap();
    b.declare_function("ADD2", b.here(), 2, 2, vec!["ARG".into(), "ARGS".into()])
        .unwrap();
    b.emit(23, -1, 0, 0, 1);
    b.build(0).unwrap()
}

#[test]
fn bitops_and_prints_strexpr_execute_end_to_end() {
    let prog = build_ops_program();
    let dir = write_program("ops", &prog);
    let adapted = AdaptedImage::open(&dir.path)
        .unwrap_or_else(|e| panic!("AdaptedImage::open synthetic: {e}"));
    assert!(
        adapted.deferred_gaps().is_empty(),
        "synthetic program must fully lower, gaps: {:?}",
        adapted.deferred_gaps()
    );
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let (ret, steps) = run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000)
        .unwrap_or_else(|e| panic!("run synthetic: {e}"));
    assert_eq!(ret, 0, "MAIN returns _RET NONE -> 0");
    assert!(steps > 0);
    let events = console_event_lines(&kernel.console_delta(0));
    let texts = event_texts(&events);
    assert_eq!(
        texts,
        vec!["hi {}", "cs{}", "v=7", "8", "9", "10", "16", "16", "-1"],
        "event texts (raw events: {events:#?})"
    );
    // 每条 print 都带 newline（夹具 flag=0x100，L 后缀）
    assert_eq!(
        events.iter().filter(|l| l.contains("\"newline\"")).count(),
        9
    );
}

#[test]
fn printforms_runtime_placeholder_is_explicit_deferred_gap() {
    // PRINTFORMS 的动态二次 FORM 解析未接线时必须显式 deferred gap；旧测试把
    // `x={}` 原样发射钉成绿灯，等于掩盖语义偏差（L06-P1-1）。
    let mut b = CodeBuilder::new();
    let code = b.seed_stmt_string("PRINTFORMS");
    let at = b.seed_stmt_string("STR_EXPRESSION");
    let lit = b.intern_stmt_node(str_node("x={}"));
    let s0 = b.add_statement(print_stmt(
        code,
        at,
        Arg {
            tag: 2,
            is_const: false,
            konst: None,
            body: ArgBody::One(lit),
        },
    ));
    b.emit(121, s0 as i32, 0, 0, 1);
    b.emit(23, -1, 0, 0, 1);
    b.declare_function("MAIN", 0, 0, 0, vec![]).unwrap();
    b.declare_function("ADD2", b.here(), 2, 2, vec!["ARG".into(), "ARGS".into()])
        .unwrap();
    b.emit(23, -1, 0, 0, 1);
    let prog = b.build(0).unwrap();
    let dir = write_program("forms", &prog);
    let adapted = AdaptedImage::open(&dir.path)
        .unwrap_or_else(|e| panic!("AdaptedImage::open synthetic: {e}"));
    let gaps = adapted.deferred_gaps();
    assert_eq!(
        gaps.len(),
        1,
        "placeholder PRINTFORMS must stay explicit: {gaps:?}"
    );
    assert!(
        gaps[0].what.contains("second parse"),
        "gap must explain missing runtime FORM parse: {gaps:?}"
    );
}

#[test]
fn image_open_roundtrip_matches_decoded() {
    // 防呆：合成容器确实被 ProgramImage 解析出同样的程序模型（否则上面的 green 无意义）。
    let prog = build_ops_program();
    let dir = write_program("roundtrip", &prog);
    let image = ProgramImage::open(
        &dir.path.join("program.erbc"),
        &dir.path.join("program.meta"),
        &dir.path.join("program.stmt.idx"),
        &Default::default(),
    )
    .expect("ProgramImage::open synthetic");
    let decoded = image.decoded().expect("decoded");
    assert_eq!(decoded.functions.len(), 2);
    assert_eq!(decoded.functions[0].name.as_ref(), "MAIN");
    assert_eq!(decoded.code.len(), prog.code.len());
    let pool = decoded.stmts.as_ref().expect("stmt pool");
    assert_eq!(pool.stmts.len(), 3);
}
