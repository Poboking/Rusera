//! W19-L1 SKIPDISP / NOSKIP / ENDNOSKIP runtime 降级端到端：
//! 合成 v2 容器（CodeBuilder）→ AdaptedImage::open（lower_stmt NoFields 臂）→ KernelExec 跑 MAIN，
//! 断言三语句零 deferred gap、skipPrint 门控在真实降级链路上生效、NOSKIP/ENDNOSKIP 配对恢复。
//!
//! 锚：Kotlin `StatementExecutor.kt:1043-1060`；C# `Process.cs:1587-1613`、`Process.cs:1035-1044`。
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
            "rusera-w19-l1-skip-{tag}-{}-{stamp}-{n}",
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

fn nofields(code: u32, tag: u8, arg: Option<Arg>) -> Stmt {
    Stmt {
        tag,
        line: 1,
        raw: 0,
        code,
        body: StmtBody::NoFields,
        arg,
    }
}

fn print_const(code_print: u32, at_null: u32, lit: u32, dummy: u32) -> Stmt {
    Stmt {
        tag: 2, // PRINT
        line: 1,
        raw: 0,
        code: code_print,
        body: StmtBody::Print {
            arg_type: at_null,
            bits: 1,
            flag: 0,
        },
        arg: Some(Arg {
            tag: 2,
            is_const: true,
            konst: Some((lit, 0)),
            body: ArgBody::One(dummy),
        }),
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

fn run_stmts(
    tag: &str,
    build: impl FnOnce(&mut CodeBuilder) -> Vec<u32>,
) -> (KernelExec<AdaptedImage>, Vec<String>) {
    let mut b = CodeBuilder::new();
    let stmts = build(&mut b);
    let prog = finish_program(b, &stmts);
    let dir = write_program(tag, &prog);
    let adapted = AdaptedImage::open(&dir.path).unwrap_or_else(|e| panic!("open: {e}"));
    assert!(
        adapted.deferred_gaps().is_empty(),
        "SKIPDISP/NOSKIP/ENDNOSKIP must fully lower, gaps: {:?}",
        adapted.deferred_gaps()
    );
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let (ret, _steps) =
        run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000).unwrap_or_else(|e| panic!("run: {e}"));
    assert_eq!(ret, 0);
    let texts = kernel
        .console_delta(0)
        .chunks
        .into_iter()
        .filter(|c| c.kind == PrintKind::Text)
        .map(|c| c.text.to_string())
        .collect();
    (kernel, texts)
}

#[test]
fn skipdisp_noskip_endnoskip_lower_and_gate_output() {
    // 序列：SKIPDISP 1 → PRINT hidden（压制）→ NOSKIP → PRINT visible（放行）
    //       → ENDNOSKIP（恢复 skip）→ PRINT hidden2（压制）→ SKIPDISP 0 → PRINT after（放行）。
    let (kernel, texts) = run_stmts("gate", |b| {
        let code_skip = b.seed_stmt_string("SKIPDISP");
        let code_noskip = b.seed_stmt_string("NOSKIP");
        let code_end = b.seed_stmt_string("ENDNOSKIP");
        let code_print = b.seed_stmt_string("PRINT");
        let at_null = b.seed_stmt_string("STR_NULLABLE");
        let dummy = b.intern_stmt_node(str_node("unused"));

        let n1 = b.intern_stmt_node(int_node(1));
        let n0 = b.intern_stmt_node(int_node(0));
        // stmt tag 28 = NoFields 形状（program.rs:2750）；arg tag 2 = One 表达式（program.rs:2832）。
        let s_skip1 = b.add_statement(nofields(
            code_skip,
            28,
            Some(Arg {
                tag: 2,
                is_const: false,
                konst: None,
                body: ArgBody::One(n1),
            }),
        ));
        let lit_hidden = b.seed_stmt_string("hidden");
        let s_hidden = b.add_statement(print_const(code_print, at_null, lit_hidden, dummy));
        // arg tag 1 = Void（program.rs:2831）。
        let void_arg = || Arg {
            tag: 1,
            is_const: false,
            konst: None,
            body: ArgBody::Void,
        };
        let s_noskip = b.add_statement(nofields(code_noskip, 28, Some(void_arg())));
        let lit_visible = b.seed_stmt_string("visible");
        let s_visible = b.add_statement(print_const(code_print, at_null, lit_visible, dummy));
        let s_end = b.add_statement(nofields(code_end, 28, Some(void_arg())));
        let lit_hidden2 = b.seed_stmt_string("hidden2");
        let s_hidden2 = b.add_statement(print_const(code_print, at_null, lit_hidden2, dummy));
        let s_skip0 = b.add_statement(nofields(
            code_skip,
            28,
            Some(Arg {
                tag: 2,
                is_const: false,
                konst: None,
                body: ArgBody::One(n0),
            }),
        ));
        let lit_after = b.seed_stmt_string("after");
        let s_after = b.add_statement(print_const(code_print, at_null, lit_after, dummy));
        vec![
            s_skip1, s_hidden, s_noskip, s_visible, s_end, s_hidden2, s_skip0, s_after,
        ]
    });
    assert_eq!(texts, vec!["visible".to_string(), "after".to_string()]);
    assert!(!kernel.skip_print_state(), "末尾 SKIPDISP 0 应清零");
    assert_eq!(
        kernel.global_int(0),
        Some(0),
        "末次 SKIPDISP 0 写 RESULT:0=0"
    );
}

#[test]
fn skipdisp_noskip_endnoskip_lower_without_gap_even_without_print() {
    // 纯状态机序列也必须零 deferred gap（golden step15 阻塞点即 SKIPDISP 未映射）。
    let (kernel, _texts) = run_stmts("pure", |b| {
        let code_skip = b.seed_stmt_string("SKIPDISP");
        let code_noskip = b.seed_stmt_string("NOSKIP");
        let code_end = b.seed_stmt_string("ENDNOSKIP");
        let n1 = b.intern_stmt_node(int_node(1));
        let s_skip = b.add_statement(nofields(
            code_skip,
            28,
            Some(Arg {
                tag: 2,
                is_const: false,
                konst: None,
                body: ArgBody::One(n1),
            }),
        ));
        let void_arg = Arg {
            tag: 1,
            is_const: false,
            konst: None,
            body: ArgBody::Void,
        };
        let s_noskip = b.add_statement(nofields(code_noskip, 28, Some(void_arg.clone())));
        let s_end = b.add_statement(nofields(code_end, 28, Some(void_arg)));
        vec![s_skip, s_noskip, s_end]
    });
    // SKIPDISP 1 → NOSKIP 清 → ENDNOSKIP 恢复 save=true。
    assert!(kernel.skip_print_state());
    assert_eq!(kernel.global_int(0), Some(1));
}

#[test]
fn printplain_reuselastline_lower_and_emit() {
    // PRINTPLAIN / PRINTPLAINFORM 在 erbc 均为 tag1 NoFields + arg（lower_stmt NoFields 段），
    // 普通文本正常输出；REUSELASTLINE 的临时行通道缺位由下方独立用例钉显式 Unsupported。
    // 锚：Kotlin StatementExecutor.kt:398-407、:459-462；C# FunctionIdentifier.cs:668-681。
    let (_kernel, texts) = run_stmts("plain", |b| {
        let code_plain = b.seed_stmt_string("PRINTPLAIN");
        let code_pform = b.seed_stmt_string("PRINTPLAINFORM");
        let n_plain = b.intern_stmt_node(str_node("plain-body"));
        let n_pform = b.intern_stmt_node(str_node("pform-body"));
        let arg = |n: u32| Arg {
            tag: 2,
            is_const: false,
            konst: None,
            body: ArgBody::One(n),
        };
        let s1 = b.add_statement(nofields(code_plain, 28, Some(arg(n_plain))));
        let s2 = b.add_statement(nofields(code_pform, 28, Some(arg(n_pform))));
        vec![s1, s2]
    });
    assert_eq!(
        texts,
        vec!["plain-body".to_string(), "pform-body".to_string()]
    );
}

#[test]
fn reuselastline_without_temp_line_channel_is_explicit_unsupported() {
    let mut b = CodeBuilder::new();
    let code_reuse = b.seed_stmt_string("REUSELASTLINE");
    let n_reuse = b.intern_stmt_node(str_node("reuse-body"));
    let s = b.add_statement(nofields(
        code_reuse,
        28,
        Some(Arg {
            tag: 2,
            is_const: false,
            konst: None,
            body: ArgBody::One(n_reuse),
        }),
    ));
    let prog = finish_program(b, &[s]);
    let dir = write_program("reuse-explicit", &prog);
    let adapted = AdaptedImage::open(&dir.path).unwrap_or_else(|e| panic!("open: {e}"));
    assert!(
        adapted.deferred_gaps().is_empty(),
        "lowered statement, runtime explicit error"
    );
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let err = run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000)
        .expect_err("absent temporary-line console channel must not fake permanent output");
    assert!(err.contains("REUSELASTLINE"), "{err}");
}

#[test]
fn printforms_lower_and_emit_with_newline_bit() {
    // PRINTFORMS 走 StmtBody::Print / STR_EXPRESSION 臂（stmt_print.rs）；名后缀与 bit4 都判 isForms。
    // 锚：Kotlin StatementExecutor.kt:3099-3101；C# FunctionIdentifier.cs:203-209。
    let (mut kernel, texts) = run_stmts("forms", |b| {
        let code_forms = b.seed_stmt_string("PRINTFORMS");
        let at_str = b.seed_stmt_string("STR_EXPRESSION");
        let n = b.intern_stmt_node(str_node("forms-body"));
        let s = b.add_statement(Stmt {
            tag: 2,
            line: 1,
            raw: 0,
            code: code_forms,
            body: StmtBody::Print {
                arg_type: at_str,
                bits: 0,
                flag: 0,
            },
            arg: Some(Arg {
                tag: 2,
                is_const: false,
                konst: None,
                body: ArgBody::One(n),
            }),
        });
        // PRINTFORMSL：L 后缀置 flag 0x100（IsNewLine）；bits bit0 仅 isLineEnd 标记。
        let code_formsl = b.seed_stmt_string("PRINTFORMSL");
        let n2 = b.intern_stmt_node(str_node("forms-l"));
        let s2 = b.add_statement(Stmt {
            tag: 2,
            line: 1,
            raw: 0,
            code: code_formsl,
            body: StmtBody::Print {
                arg_type: at_str,
                bits: 1,
                flag: 0x100,
            },
            arg: Some(Arg {
                tag: 2,
                is_const: false,
                konst: None,
                body: ArgBody::One(n2),
            }),
        });
        vec![s, s2]
    });
    assert_eq!(texts, vec!["forms-body".to_string(), "forms-l".to_string()]);
    let nl = kernel
        .console_delta(0)
        .chunks
        .iter()
        .filter(|c| c.kind == PrintKind::Newline)
        .count();
    assert_eq!(nl, 1, "仅 PRINTFORMSL flag 0x100 产生一个换行块");
}

#[test]
fn setcolorbyname_lowers_without_gap_and_emits_no_text() {
    // SETCOLORBYNAME 为纯样式语句（tag1 NoFields + 颜色名 arg），零 deferred gap；
    // 前景色经 exec handler 设入 console_fore（行为由 exec 集成测试断言），不产生文本块。
    // 锚：Kotlin StatementExecutor.kt:485-488；C# Process.cs:1440-1454。
    let (_kernel, texts) = run_stmts("color", |b| {
        let code = b.seed_stmt_string("SETCOLORBYNAME");
        let n = b.intern_stmt_node(str_node("red"));
        let s = b.add_statement(nofields(
            code,
            28,
            Some(Arg {
                tag: 2,
                is_const: false,
                konst: None,
                body: ArgBody::One(n),
            }),
        ));
        vec![s]
    });
    assert!(texts.is_empty(), "SETCOLORBYNAME 不发射文本块");
}
