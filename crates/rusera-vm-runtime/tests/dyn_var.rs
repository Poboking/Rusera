//! 动态下标用户变量（`VarRef::DynInt/DynStr` + `EXPR_DYN_INT/STR` + `dyn_vars` 尾表）端到端：
//! 合成 v2 容器（`CodeBuilder`）+ 临时 `program.meta` 注入 `#DIM` 声明 → `AdaptedImage::open` →
//! `KernelExec` 跑 MAIN。
//!
//! 根因面：realturn blocker#2（pc=759447 / flat stmt 871073）：
//! `PRINT_STATE.ERB:411-412` `MAP_RELEASE @"TALENT_%TALENT_CATEGORY_LIST:INDEX%_MAP"` 之类非字面量
//! 数组下标在适配器 `static_flat_index` 被拒「variable index is not an integer literal」。
//!
//! 语义锚：
//! - C# `VariableEvaluator.cs`：下标逐维 `getIntValue` 后按维度尺寸行主序展平；越界 = 运行期错误；
//! - Kotlin `VariableStore`：读写与展平（多维行主序 `i0 * d1 + i1`）；
//! - 装载期面：`meta.rs::parse_private_dim` 的 `dims` 列（逗号分隔）；
//! - 字面量路径不变：`static_flat_index` 仍负责装载期展平与越界报错，非字面量走 `dyn_vars`。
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
            "rusera-w5-dyn-{tag}-{}-{stamp}-{n}",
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

/// 写三件套（同 `form_expr.rs`），`meta` 为注入声明后的 `program.meta` 文本。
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

/// 把 fixture meta 的 `private-dims 0` 换成一条私有数组声明。
/// 行形状：`private-dim "FUNC" "NAME" is_str is_const is_ref is_global is_savedata is_chara_data
/// is_static is_private is_float dims defaultsInt defaultsStr`（`meta.rs:527-636`）。
fn meta_with_private_dim(name: &str, is_str: bool, dims: &str) -> String {
    let line = format!(
        "private-dims 1\nprivate-dim \"MAIN\" \"{name}\" {} 0 0 0 0 0 0 1 0 {dims} - -",
        if is_str { 1 } else { 0 }
    );
    let m = fixture_meta().replace("private-dims 0", &line);
    assert!(m.contains(&line), "private-dims replacement missed");
    m
}

/// 把 fixture meta 的 `global-dims 0` 换成一条 ERH 全局 `#DIM` 原始行。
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

/// 构造「`LOCAL:0 = 1` + `ARR:LOCAL:0 = val` + `PRINTV ARR:LOCAL:0`」骨架。
fn build_dyn_rw(
    b: &mut CodeBuilder,
    arr: &str,
    is_str: bool,
    idx_val: i64,
    val: ExprNode,
) -> Vec<(i32, u32)> {
    let code_assign = b.seed_stmt_string("ASSIGNMENT");
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");
    let zero = b.intern_stmt_node(int_node(0));
    let one = b.intern_stmt_node(int_node(1));
    let zero1 = b.intern_stmt_node(int_node(0));
    let zero2 = b.intern_stmt_node(int_node(0));
    let idx_set = b.intern_stmt_node(int_node(idx_val));
    let local0 = b.intern_stmt_node(var_node("LOCAL", false, vec![zero]));
    let dest_local = b.intern_stmt_node(var_node("LOCAL", false, vec![zero1]));
    let s0 = b.add_statement(assign_stmt(code_assign, dest_local, idx_set));
    let idx_expr = b.intern_stmt_node(var_node("LOCAL", false, vec![zero2]));
    let dest_arr = b.intern_stmt_node(var_node(arr, is_str, vec![idx_expr]));
    let val_node = b.intern_stmt_node(val);
    let s1 = b.add_statement(assign_stmt(code_assign, dest_arr, val_node));
    let arr_read = b.intern_stmt_node(var_node(arr, is_str, vec![idx_expr]));
    let s2 = b.add_statement(printv_stmt(code_printv, at_v, vec![arr_read]));
    let _ = (one, local0);
    vec![(29, s0), (29, s1), (121, s2)]
}

#[test]
fn dyn_index_private_int_array_read_write() {
    // `#DIM ARR(2, 3)`（私有）；`LOCAL:0 = 1`；`ARR:LOCAL:0 = 42`（行主序展平 1*3+0=3）；
    // `PRINTV ARR:LOCAL:0` → "42"。
    let mut b = CodeBuilder::new();
    let stmts = build_dyn_rw(&mut b, "ARR", false, 1, int_node(42));
    let meta = meta_with_private_dim("ARR", false, "2,3");
    let texts = run_synthetic("priv-int", b, &stmts, &meta).expect("MAIN run");
    assert!(texts.iter().any(|t| t.contains("42")), "texts={texts:?}");
}

#[test]
fn dyn_index_private_int_array_honors_row_major_flattening() {
    // `#DIM ARR(2, 3)`；下标 = [LOCAL:0=1, LOCAL:1=2] → 1*3+2 = 5。
    // 再把 0 号行 0 列写 7 确认不同槽位：`ARR:0:0 = 7` 与 `ARR:LOCAL:0` 读出 42 不串。
    let mut b = CodeBuilder::new();
    let code_assign = b.seed_stmt_string("ASSIGNMENT");
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");
    let mk = |b: &mut CodeBuilder, v: i64| b.intern_stmt_node(int_node(v));
    let (d0, d1, v1, v2, v42) = (
        mk(&mut b, 0),
        mk(&mut b, 1),
        mk(&mut b, 1),
        mk(&mut b, 2),
        mk(&mut b, 42),
    );
    let dest0 = b.intern_stmt_node(var_node("LOCAL", false, vec![d0]));
    let s0 = b.add_statement(assign_stmt(code_assign, dest0, v1));
    let dest1 = b.intern_stmt_node(var_node("LOCAL", false, vec![d1]));
    let s1 = b.add_statement(assign_stmt(code_assign, dest1, v2));
    let i0 = b.intern_stmt_node(var_node("LOCAL", false, vec![d0]));
    let i1 = b.intern_stmt_node(var_node("LOCAL", false, vec![d1]));
    let dyn_dest = b.intern_stmt_node(var_node("ARR", false, vec![i0, i1]));
    let s2 = b.add_statement(assign_stmt(code_assign, dyn_dest, v42));
    let c0 = b.intern_stmt_node(int_node(0));
    let c1 = b.intern_stmt_node(int_node(0));
    let lit_dest = b.intern_stmt_node(var_node("ARR", false, vec![c0, c1]));
    let v7 = b.intern_stmt_node(int_node(7));
    let s3 = b.add_statement(assign_stmt(code_assign, lit_dest, v7));
    let read_dyn = b.intern_stmt_node(var_node("ARR", false, vec![i0, i1]));
    let s4 = b.add_statement(printv_stmt(code_printv, at_v, vec![read_dyn]));
    // 字面量 (1,2) 与动态 [LOCAL:0, LOCAL:1] 展平到同一槽（1*3+2=5）。
    let l1 = b.intern_stmt_node(int_node(1));
    let l2 = b.intern_stmt_node(int_node(2));
    let read_lit = b.intern_stmt_node(var_node("ARR", false, vec![l1, l2]));
    let s5 = b.add_statement(printv_stmt(code_printv, at_v, vec![read_lit]));
    // (0,0) 是另一个槽（写了 7）。
    let z0 = b.intern_stmt_node(int_node(0));
    let z1 = b.intern_stmt_node(int_node(0));
    let read_00 = b.intern_stmt_node(var_node("ARR", false, vec![z0, z1]));
    let s6 = b.add_statement(printv_stmt(code_printv, at_v, vec![read_00]));
    let meta = meta_with_private_dim("ARR", false, "2,3");
    let texts = run_synthetic(
        "row-major",
        b,
        &[
            (29, s0),
            (29, s1),
            (29, s2),
            (29, s3),
            (121, s4),
            (121, s5),
            (121, s6),
        ],
        &meta,
    )
    .expect("MAIN run");
    assert_eq!(
        texts,
        vec!["42".to_string(), "42".to_string(), "7".to_string()]
    );
}

#[test]
fn dyn_index_private_str_array_read_write() {
    let mut b = CodeBuilder::new();
    let stmts = build_dyn_rw(&mut b, "SARR", true, 2, str_node("hi"));
    let meta = meta_with_private_dim("SARR", true, "3");
    let texts = run_synthetic("priv-str", b, &stmts, &meta).expect("MAIN run");
    assert!(texts.iter().any(|t| t == "hi"), "texts={texts:?}");
}

#[test]
fn dyn_index_out_of_bounds_errors_not_panic() {
    // `#DIM ARR(2, 3)`；LOCAL:0 = 5 → 第 0 维越界 → Err（不 panic）。
    let mut b = CodeBuilder::new();
    let stmts = build_dyn_rw(&mut b, "ARR", false, 5, int_node(1));
    let meta = meta_with_private_dim("ARR", false, "2,3");
    let err =
        run_synthetic("oob", b, &stmts, &meta).expect_err("out-of-range dynamic index must error");
    assert!(err.contains("variable index out of range"), "err={err}");
}

#[test]
fn dyn_index_global_int_array_read_write() {
    // ERH 全局 `#DIM GARR(3)`；`LOCAL:0 = 2`；`GARR:LOCAL:0 = 7`；`PRINTV GARR:LOCAL:0` → "7"。
    let mut b = CodeBuilder::new();
    let stmts = build_dyn_rw(&mut b, "GARR", false, 2, int_node(7));
    let meta = meta_with_global_dim("#DIM GARR, 3");
    let texts = run_synthetic("glob-int", b, &stmts, &meta).expect("MAIN run");
    assert!(texts.iter().any(|t| t.contains('7')), "texts={texts:?}");
}

/// 单个动态 `LOCAL:`/`LOCALS:` 下标读写；`tbase_slots=4` 时用字面 `LOCAL:3` 将命名局部窗口设为 4。
fn run_dynamic_named_local(
    is_str: bool,
    idx_val: i64,
    tbase_slots: usize,
) -> Result<Vec<String>, String> {
    let mut b = CodeBuilder::new();
    let code_assign = b.seed_stmt_string("ASSIGNMENT");
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");
    let mut stmts: Vec<(i32, u32)> = Vec::new();
    if tbase_slots > 0 {
        // 字面量具名局部槽 0..tbase_slots-1，用于固定 runtime `tbase` 边界。
        let lit_idx = b.intern_stmt_node(int_node((tbase_slots - 1) as i64));
        let lit_dst = b.intern_stmt_node(var_node("LOCAL", false, vec![lit_idx]));
        let zero = b.intern_stmt_node(int_node(0));
        let s_lit = b.add_statement(assign_stmt(code_assign, lit_dst, zero));
        stmts.push((29, s_lit));
    }
    // 非字面量下标表达式（`idx + 0`）：走运行期 dyn_vars，不能落入静态字面量展平。
    let left = b.intern_stmt_node(int_node(idx_val));
    let right = b.intern_stmt_node(int_node(0));
    let idx_expr = b.intern_stmt_node(ExprNode::Binary {
        op: "PLUS".to_string(),
        left,
        right,
        operand_type: 0,
        line: 1,
        col: 1,
    });
    let name = if is_str { "LOCALS" } else { "LOCAL" };
    let dest = b.intern_stmt_node(var_node(name, is_str, vec![idx_expr]));
    let value = if is_str {
        b.intern_stmt_node(str_node("loc-str-ok"))
    } else {
        b.intern_stmt_node(ExprNode::IntLiteral {
            value: 99,
            line: 1,
            col: 1,
        })
    };
    let s_write = b.add_statement(assign_stmt(code_assign, dest, value));
    let read = b.intern_stmt_node(var_node(name, is_str, vec![idx_expr]));
    let s_read = b.add_statement(printv_stmt(code_printv, at_v, vec![read]));
    stmts.push((29, s_write));
    stmts.push((121, s_read));
    run_synthetic(
        if is_str {
            "dyn-local-str"
        } else {
            "dyn-local-int"
        },
        b,
        &stmts,
        &fixture_meta(),
    )
}

#[test]
fn dynamic_local_and_locals_enforce_named_local_window() {
    // 正例：tbase=4，coord 0/3 都在命名局部窗口 [0,4) 内；不得误落到匿名 temp。
    for is_str in [false, true] {
        for idx in [0, 3] {
            let texts = run_dynamic_named_local(is_str, idx, 4)
                .unwrap_or_else(|e| panic!("valid dynamic local idx={idx} is_str={is_str}: {e}"));
            let expected = if is_str { "loc-str-ok" } else { "99" };
            assert!(
                texts.iter().any(|t| t.contains(expected)),
                "idx={idx} is_str={is_str} texts={texts:?}"
            );
        }
    }
    // 越界：>= tbase、负数、以及没有命名局部槽的 tbase=0 都必须显式 CodeEE，不能静默别名。
    for (name, is_str) in [("LOCAL", false), ("LOCALS", true)] {
        for (idx, tbase) in [(4, 4), (-1, 4), (0, 0)] {
            let err = run_dynamic_named_local(is_str, idx, tbase)
                .expect_err("out-of-window dynamic LOCAL/LOCALS must error");
            assert!(
                err.contains(name) && err.contains("超出数组范围"),
                "idx={idx} tbase={tbase} expected {name} CodeEE, got {err}"
            );
        }
    }
}
