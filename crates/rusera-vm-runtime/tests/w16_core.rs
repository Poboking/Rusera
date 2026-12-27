//! W16-L3 定向端到端（runtime 降级 → exec 执行）：
//! 1. 前缀 `Unary(INCREMENT/DECREMENT)` 降级（L1 真机 blocker：
//!    `unary operator INCREMENT not mapped in M0 runtime`，erbc pc 5390321 / flat stmt 78041）。
//!    合成 v2 容器（CodeBuilder）→ AdaptedImage::open → KernelExec 跑 MAIN，
//!    断言前缀自增/自减返回**新值**并写回槽位。
//!    锚：Kotlin `expr/Expr.kt:647-712`（`Unary(INCREMENT/DECREMENT)`）、
//!    `rusera-vm-tables/src/generated/enums.rs:392-393`（op 名）、
//!    exec `rusera-vm-exec/src/expr.rs:402-427`（EXPR_INC/DEC 前缀返回新值）。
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
            "rusera-w16-core-{tag}-{}-{stamp}-{n}",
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

/// 把 fixture meta 的 `global-dims 0` 换成一条 ERH 全局 `#DIM` 原始行（同 dyn_var.rs）。
fn meta_with_global_dim(raw: &str) -> String {
    let line = format!("global-dims 1\nglobal-dim \"test.erh\" 1 \"{raw}\"");
    let m = fixture_meta().replace("global-dims 0", &line);
    assert!(m.contains(&line), "global-dims replacement missed");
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
fn w16_prefix_increment_decrement_unary_lowers_and_runs() {
    // `LOCAL:0 = 5`；`PRINTV ++LOCAL:0` → 6（前缀返回新值，槽位写回 6）；
    // `PRINTV --LOCAL:0` → 5（前缀自减返回新值，槽位写回 5）。
    let mut b = CodeBuilder::new();
    let code_assign = b.seed_stmt_string("ASSIGNMENT");
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");

    let zero = b.intern_stmt_node(int_node(0));
    let five = b.intern_stmt_node(int_node(5));
    let dest_local = b.intern_stmt_node(var_node("LOCAL", false, vec![zero]));
    let s0 = b.add_statement(assign_stmt(code_assign, dest_local, five));

    let zero_inc = b.intern_stmt_node(int_node(0));
    let local_inc = b.intern_stmt_node(var_node("LOCAL", false, vec![zero_inc]));
    let inc = b.intern_stmt_node(ExprNode::Unary {
        op: "INCREMENT".to_string(),
        operand: local_inc,
        line: 1,
        col: 1,
    });
    let s1 = b.add_statement(printv_stmt(code_printv, at_v, vec![inc]));

    let zero_dec = b.intern_stmt_node(int_node(0));
    let local_dec = b.intern_stmt_node(var_node("LOCAL", false, vec![zero_dec]));
    let dec = b.intern_stmt_node(ExprNode::Unary {
        op: "DECREMENT".to_string(),
        operand: local_dec,
        line: 1,
        col: 1,
    });
    let s2 = b.add_statement(printv_stmt(code_printv, at_v, vec![dec]));

    let meta = fixture_meta();
    let texts = run_synthetic("prefix-incdec", b, &[(29, s0), (121, s1), (121, s2)], &meta)
        .expect("MAIN run");
    let trimmed: Vec<String> = texts.iter().map(|t| t.trim().to_string()).collect();
    assert_eq!(
        trimmed,
        vec!["6".to_string(), "5".to_string()],
        "texts={texts:?}"
    );
}

#[test]
fn w16_zero_dim_global_scalar_read_write_end_to_end() {
    // 0 维（rank=0）全局标量：`#DIM GSCALAR`（无 dim 段 → global_dims 计划 len=1、dims 空）。
    // `GSCALAR = 42`；`PRINTV GSCALAR` → "42"。覆盖声明边界 → runtime 降级 GlobalInt 槽 → exec 读写。
    // 锚：global_dims.rs:621-625（无 dims_toks → len=1/dims=[]）、:740-746（无初值不补维）；
    // exec getvar.rs:987-1002（rank=0 时空下标 flatten=0）、:1026（GlobalInt 读）。
    let mut b = CodeBuilder::new();
    let code_assign = b.seed_stmt_string("ASSIGNMENT");
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");

    let forty_two = b.intern_stmt_node(int_node(42));
    let dest = b.intern_stmt_node(var_node("GSCALAR", false, vec![]));
    let s0 = b.add_statement(assign_stmt(code_assign, dest, forty_two));

    let read = b.intern_stmt_node(var_node("GSCALAR", false, vec![]));
    let s1 = b.add_statement(printv_stmt(code_printv, at_v, vec![read]));

    let meta = meta_with_global_dim("#DIM GSCALAR");
    let texts =
        run_synthetic("zero-dim-global", b, &[(29, s0), (121, s1)], &meta).expect("MAIN run");
    let trimmed: Vec<String> = texts.iter().map(|t| t.trim().to_string()).collect();
    assert_eq!(trimmed, vec!["42".to_string()], "texts={texts:?}");
}

/// 在表达式池（epool / `Arena::Expr`）构造前缀或后缀自增自减根，经 code27 `_EVAL`
/// （`lower_expr_root`）写入 temp 槽，再 code24 `_PRINTV` 打印该槽。
fn emit_epool_incdec(b: &mut CodeBuilder, op: &str, after: bool, operand: u32, slot: i32) {
    let node = if after {
        ExprNode::UnaryAfter {
            op: op.to_string(),
            operand,
            line: 1,
            col: 1,
        }
    } else {
        ExprNode::Unary {
            op: op.to_string(),
            operand,
            line: 1,
            col: 1,
        }
    };
    let node_idx = b.intern_expr(node);
    let root = b.expr_root(node_idx);
    b.emit(27, root as i32, slot, 0, 1); // _EVAL root -> temp slot（lower_expr_root/Arena::Expr）
    b.emit(24, slot, 1, 0, 1); // _PRINTV slot newline=1
}

#[test]
fn w16_expr_root_epool_prefix_and_suffix_incdec_lower_via_arena_expr() {
    // R2 回归（L1 真机 blocker，pc=5390321 / flat stmt 78041 / IR stmt 6381442 / fn=122039）：
    // op246 `_EVAL_INT_JZ` / code27 `_EVAL` 经 `lower_expr_root` 以 `Arena::Expr`（epool）进入；
    // 前缀 `Unary(INCREMENT/DECREMENT)` 与后缀 `UnaryAfter` 臂的操作数必须用同一 `arena` 取
    // VarRef。硬编码 `Arena::Stmt` 会跨池误查（epool 下标在 sarena 取到无关 StrLiteral），
    // 报 `node 1025707 is not a variable reference`（lower_expr.rs:209）。
    let mut b = CodeBuilder::new();
    let code_assign = b.seed_stmt_string("ASSIGNMENT");

    // 语句池初始化 LOCAL:0=5、LOCAL:1=5（spool ASSIGNMENT，与 epool 求值同流按序执行）。
    for (slot, val) in [(0u32, 5i64), (1u32, 5i64)] {
        let idx = b.intern_stmt_node(int_node(slot as i64));
        let dest = b.intern_stmt_node(var_node("LOCAL", false, vec![idx]));
        let five = b.intern_stmt_node(int_node(val));
        let s = b.add_statement(assign_stmt(code_assign, dest, five));
        b.emit(29, s as i32, 0, 0, 1);
    }

    // epool 操作数节点（Arena::Expr）；下标 0/1 也是 epool 节点。
    let zero_ep = b.intern_expr(int_node(0));
    let one_ep = b.intern_expr(int_node(1));
    let l0 = b.intern_expr(var_node("LOCAL", false, vec![zero_ep]));
    let l1 = b.intern_expr(var_node("LOCAL", false, vec![one_ep]));

    // A 前缀 ++LOCAL:0：5→6，前缀返回新值 6。
    emit_epool_incdec(&mut b, "INCREMENT", false, l0, 10);
    // B 后缀 ++LOCAL:1：5→6，后缀返回旧值 5。
    emit_epool_incdec(&mut b, "INCREMENT", true, l1, 11);
    // C 前缀 --LOCAL:0：读 A 写回的 6→5，返回 5（证明 A 的写穿透持久）。
    emit_epool_incdec(&mut b, "DECREMENT", false, l0, 12);
    // D 后缀 --LOCAL:1：读 B 写回的 6→5，后缀返回旧值 6。
    emit_epool_incdec(&mut b, "DECREMENT", true, l1, 13);

    b.emit(23, -1, 0, 0, 1); // _RET NONE
    b.declare_function("MAIN", 0, 0, 16, vec![]).unwrap();
    let prog = b.build(0).unwrap();
    let dir = write_program("expr-root-incdec", &prog, &fixture_meta());
    let adapted = AdaptedImage::open(&dir.path).expect("open synthetic");
    assert!(
        adapted.deferred_gaps().is_empty(),
        "synthetic program must fully lower, gaps: {:?}",
        adapted.deferred_gaps()
    );
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let (_ret, _steps) = run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000).expect("run MAIN");
    let events = console_event_lines(&kernel.console_delta(0));
    let texts = event_texts(&events);
    let trimmed: Vec<String> = texts.iter().map(|t| t.trim().to_string()).collect();
    assert_eq!(
        trimmed,
        vec![
            "6".to_string(),
            "5".to_string(),
            "5".to_string(),
            "6".to_string()
        ],
        "texts={texts:?}"
    );
}
