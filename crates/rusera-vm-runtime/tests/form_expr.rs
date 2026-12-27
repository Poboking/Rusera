//! `FormString` **表达式节点**（`ExprNode::FormString`）端到端：合成 v2 容器（`CodeBuilder`）→
//! `AdaptedImage::open`（`lib.rs::Lower::lower_expr` 的 `FormString` 臂 + `lower_form_expr`）→
//! `KernelExec` 跑 MAIN。
//!
//! 根因面：realturn `Exec/UnsupportedStatement: expression node FormString not mapped in M0 runtime`
//! （after3 pc=759447）。此前 `FormString` 只在 PRINT 语句家族里有专用降级
//! （`stmt_print.rs::lower_print_form`），通用表达式位没有映射。本文件钉的是通用表达式位：
//! 赋值右值（`LOCALS:0 = @"..."`）、字符串二元 `+` 操作数、以及全部片段类型。
//!
//! 锚：
//! - Kotlin `FormStringTerm.kt:58-142`（顺序拼接 / `formatCurlyBrace:107-119` /
//!   `formatPercent:126-134` / `formatYenAt:136-138`）；
//! - C# `StrForm.cs:45-60`（Curly）、`:62-84`（Percent）、`:86-96`（YenAt）；
//! - Kotlin `Expr.kt:940-968`（`Binary.getStrValue`：`+` 拼接 / `*` 重复）；
//! - 4.981 fork Curly 浮点支 `StrForm.cs:231-248`。
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusera_vm_exec::{ExecConfig, KernelExec};
use rusera_vm_ir::program::{
    self, Arg, ArgBody, CodeBuilder, ExprNode, FormConv, FormPart, Stmt, StmtBody, StmtPool,
};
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
            "rusera-w5-form-{tag}-{}-{stamp}-{n}",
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

/// 写三件套到临时目录（与 `a3_print_lowering.rs` 同法）。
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

fn form_node(parts: Vec<FormPart>) -> ExprNode {
    ExprNode::FormString {
        parts,
        line: 1,
        col: 1,
    }
}

fn text(t: &str) -> FormPart {
    FormPart::Text(t.to_string())
}

fn embedded(ast: u32, conv: FormConv) -> FormPart {
    FormPart::Embedded { ast, conv }
}

fn local_str_node(index_node: u32) -> ExprNode {
    ExprNode::VarRef {
        name: "LOCALS".into(),
        sub_key: None,
        operand_type: 1,
        is_no_arg: false,
        is_const: false,
        indices: vec![index_node],
        line: 1,
        col: 1,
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

fn assign_stmt(code: u32, op: u32, dest: u32, term: u32) -> Stmt {
    Stmt {
        tag: 4,
        line: 1,
        raw: 0,
        code,
        body: StmtBody::Assign { dest, op },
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

/// 跑一个程序：emit 每条 stmt 的标记指令 + `_RET`，声明 MAIN，开跑并返回控制台文本。
/// 失败时返回错误串（不 panic，用于断言语义错误）。
fn run_synthetic(
    tag: &str,
    mut b: CodeBuilder,
    stmts: &[(i32, u32)],
) -> Result<Vec<String>, String> {
    for (marker, s) in stmts {
        b.emit(*marker, *s as i32, 0, 0, 1);
    }
    b.emit(23, -1, 0, 0, 1); // _RET
    b.declare_function("MAIN", 0, 0, 0, vec![]).unwrap();
    let prog = b.build(0).unwrap();
    let dir = write_program(tag, &prog);
    let adapted = AdaptedImage::open(&dir.path).map_err(|e| format!("open: {e}"))?;
    if !adapted.deferred_gaps().is_empty() {
        return Err(format!("deferred gaps: {:?}", adapted.deferred_gaps()));
    }
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let (_ret, _steps) = run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000)?;
    let events = console_event_lines(&kernel.console_delta(0));
    Ok(event_texts(&events))
}

/// 生成「`LOCALS:0 = form` + `PRINTV LOCALS:0`」的程序骨架：
/// `fill` 向 stmt 节点池追加节点（返回 form 节点下标），组装两条语句。
fn build_assign_form(
    b: &mut CodeBuilder,
    fill: impl FnOnce(&mut CodeBuilder, u32) -> u32,
) -> Vec<(i32, u32)> {
    let code_assign = b.seed_stmt_string("ASSIGNMENT");
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");
    let zero = b.intern_stmt_node(int_node(0));
    let dest = b.intern_stmt_node(local_str_node(zero));
    let form = fill(b, zero);
    let s0 = b.add_statement(assign_stmt(code_assign, code_assign, dest, form));
    let s1 = b.add_statement(printv_stmt(code_printv, at_v, vec![dest]));
    // 29 = ASSIGN 语句标记、121 = PRINT 语句标记（a3_print_lowering 同法；op 29..=197 为语句标记）。
    vec![(29, s0), (121, s1)]
}

#[test]
fn assign_form_expr_to_local_str_and_printv() {
    // `LOCALS:0 = @"n={42,5,LEFT}/%あ,5%/\@5?T:F\@"`；
    // width 用算术表达式（2+3）证明宽度节点走通用表达式降级。
    let mut b = CodeBuilder::new();
    let stmts = build_assign_form(&mut b, |b, zero| {
        let n42 = b.intern_stmt_node(int_node(42));
        let two = b.intern_stmt_node(int_node(2));
        let three = b.intern_stmt_node(int_node(3));
        let width_expr = b.intern_stmt_node(ExprNode::Binary {
            op: "PLUS".into(),
            left: two,
            right: three,
            operand_type: 0,
            line: 1,
            col: 1,
        });
        let five_pct = b.intern_stmt_node(int_node(5));
        let s_a = b.intern_stmt_node(str_node("あ"));
        let cond5 = b.intern_stmt_node(int_node(5));
        let str_t = b.intern_stmt_node(str_node("T"));
        let str_f = b.intern_stmt_node(str_node("F"));
        let _ = zero;
        b.intern_stmt_node(form_node(vec![
            text("n="),
            embedded(
                n42,
                FormConv::Curly {
                    width: Some(width_expr),
                    align_left: true,
                },
            ),
            text("/"),
            embedded(
                s_a,
                FormConv::Percent {
                    width: Some(five_pct),
                    align_left: false,
                },
            ),
            text("/"),
            embedded(
                cond5,
                FormConv::YenAt {
                    if_true: str_t,
                    if_false: str_f,
                },
            ),
        ]))
    });
    let texts = run_synthetic("assign-local", b, &stmts).expect("MAIN run");
    // Curly "{42,5,LEFT}" → "42   "；Percent "%あ,5%" → "   あ"（CP932 补偿 1）；
    // YenAt "\@5?T:F\@" → "T"。
    assert_eq!(texts, vec!["n=42   /   あ/T".to_string()]);
}

#[test]
fn form_expr_as_string_binary_operand() {
    // 字符串拼接：`LOCALS:0 = (@"a{7}" + "b")` → "a7b"（EXPR_STR_ADD 路径一并钉）。
    let mut b = CodeBuilder::new();
    let stmts = build_assign_form(&mut b, |b, _zero| {
        let n7 = b.intern_stmt_node(int_node(7));
        let form = b.intern_stmt_node(form_node(vec![
            text("a"),
            embedded(
                n7,
                FormConv::Curly {
                    width: None,
                    align_left: false,
                },
            ),
        ]));
        let rb = b.intern_stmt_node(str_node("b"));
        b.intern_stmt_node(ExprNode::Binary {
            op: "PLUS".into(),
            left: form,
            right: rb,
            operand_type: 1,
            line: 1,
            col: 1,
        })
    });
    let texts = run_synthetic("str-plus", b, &stmts).expect("MAIN run");
    assert_eq!(texts, vec!["a7b".to_string()]);
}

#[test]
fn form_expr_string_multiply_operand() {
    // 字符串重复：`(@"x{2}" * 3)` → "x2x2x2"（Kotlin Expr.kt:943-966）。
    let mut b = CodeBuilder::new();
    let stmts = build_assign_form(&mut b, |b, _zero| {
        let n2 = b.intern_stmt_node(int_node(2));
        let form = b.intern_stmt_node(form_node(vec![
            text("x"),
            embedded(
                n2,
                FormConv::Curly {
                    width: None,
                    align_left: false,
                },
            ),
        ]));
        let three = b.intern_stmt_node(int_node(3));
        b.intern_stmt_node(ExprNode::Binary {
            op: "MULT".into(),
            left: form,
            right: three,
            operand_type: 1,
            line: 1,
            col: 1,
        })
    });
    let texts = run_synthetic("str-mult", b, &stmts).expect("MAIN run");
    assert_eq!(texts, vec!["x2x2x2".to_string()]);
}

#[test]
fn form_expr_empty_parts_is_empty_string() {
    // 空 FormString（parts 为空）：Kotlin 循环零次 → ""；降级成 str_const("")。
    let mut b = CodeBuilder::new();
    let stmts = build_assign_form(&mut b, |b, _zero| b.intern_stmt_node(form_node(vec![])));
    let texts = run_synthetic("empty-form", b, &stmts).expect("MAIN run");
    assert!(texts.iter().all(|t| t.is_empty()), "texts={texts:?}");
}

#[test]
fn form_expr_yen_at_missing_branch_is_empty_string() {
    // `\@0?T\@` 缺假支：IR 以 NONE_REF 表缺失 → 空串（Kotlin fromLexerStrForm 用 StrLiteral("")）。
    let mut b = CodeBuilder::new();
    let stmts = build_assign_form(&mut b, |b, _zero| {
        let cond0 = b.intern_stmt_node(int_node(0));
        let str_t = b.intern_stmt_node(str_node("T"));
        b.intern_stmt_node(form_node(vec![
            text("<"),
            embedded(
                cond0,
                FormConv::YenAt {
                    if_true: str_t,
                    if_false: program::NONE_REF,
                },
            ),
            text(">"),
        ]))
    });
    let texts = run_synthetic("yenat-none", b, &stmts).expect("MAIN run");
    assert_eq!(texts, vec!["<>".to_string()]);
}

#[test]
fn form_expr_yen_at_numeric_branch_yields_empty_not_error() {
    // Kotlin `Expr.getStrValue` 基类对数值表达式返回 ""（仅 Str 槽返回文本）：
    // `\@1?5:F\@` → ""（不报错，也不输出 "5"）。
    let mut b = CodeBuilder::new();
    let stmts = build_assign_form(&mut b, |b, _zero| {
        let cond1 = b.intern_stmt_node(int_node(1));
        let int_branch = b.intern_stmt_node(int_node(5));
        let str_f = b.intern_stmt_node(str_node("F"));
        b.intern_stmt_node(form_node(vec![
            text("<"),
            embedded(
                cond1,
                FormConv::YenAt {
                    if_true: int_branch,
                    if_false: str_f,
                },
            ),
            text(">"),
        ]))
    });
    let texts = run_synthetic("yenat-num", b, &stmts).expect("MAIN run");
    assert_eq!(texts, vec!["<>".to_string()]);
}

#[test]
fn form_expr_percent_dynamic_kana_and_negative_width_silent() {
    // Percent 负宽不报错原样输出（Kotlin FormStringTerm.kt:126-134 无负宽闸，见 form_render.rs 既有钉）。
    let mut b = CodeBuilder::new();
    let stmts = build_assign_form(&mut b, |b, _zero| {
        let s_abc = b.intern_stmt_node(str_node("abc"));
        let neg = b.intern_stmt_node(int_node(-3));
        b.intern_stmt_node(form_node(vec![embedded(
            s_abc,
            FormConv::Percent {
                width: Some(neg),
                align_left: true,
            },
        )]))
    });
    let texts = run_synthetic("pct-neg", b, &stmts).expect("MAIN run");
    assert_eq!(texts, vec!["abc".to_string()]);
}

#[test]
fn form_expr_curly_negative_width_errors_as_semantic_error() {
    // Curly 负宽 = 语义错误（InvalidOperand），不是 panic：run_entry 返回 Err。
    let mut b = CodeBuilder::new();
    let stmts = build_assign_form(&mut b, |b, _zero| {
        let v = b.intern_stmt_node(int_node(42));
        let neg = b.intern_stmt_node(int_node(-1));
        b.intern_stmt_node(form_node(vec![embedded(
            v,
            FormConv::Curly {
                width: Some(neg),
                align_left: false,
            },
        )]))
    });
    let err = run_synthetic("curly-neg", b, &stmts).expect_err("negative Curly width must error");
    assert!(
        err.contains("宽度(-1)") || err.contains("InvalidOperand"),
        "err={err}"
    );
}

#[test]
fn form_expr_width_from_string_errors_as_semantic_error() {
    // 宽度表达式是 Str 槽：执行期应报「format width must be numeric」（不 panic）。
    let mut b = CodeBuilder::new();
    let stmts = build_assign_form(&mut b, |b, _zero| {
        let v = b.intern_stmt_node(int_node(42));
        let w_bad = b.intern_stmt_node(str_node("5"));
        b.intern_stmt_node(form_node(vec![embedded(
            v,
            FormConv::Curly {
                width: Some(w_bad),
                align_left: false,
            },
        )]))
    });
    let err = run_synthetic("width-str", b, &stmts).expect_err("string width must error");
    assert!(err.contains("format width must be numeric"), "err={err}");
}
