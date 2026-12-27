//! A3 PRINT 族降级的**公共路径**端到端：合成 v2 容器（`CodeBuilder`）→ 三件套 →
//! `AdaptedImage::open`（内部经 `lib.rs::Lower::lower_stmt` 的 Print 臂）→ `KernelExec` 跑 MAIN。
//!
//! 本文件锁的是 `lib.rs::lower_stmt` 的 Print 臂接到 `stmt_print::lower_print_stmt` 之后的
//! 端到端语义：无宽度模板占位（`{}`）与带宽度/对齐、动态 `YenAt`、字面花括号的 `EXPR_FORM`
//! 形态（`Site::PrintValue` 消费）都在这里断言。
//!
//! 锚：`PrintSpec.kt:64-71`（STR_EXPRESSION 覆盖 PRINTS/PRINTFORMS）、
//! `StatementExecutor.kt:1773-1780`（PRINTV 拼接）、`:1788`（isForms 二次解析）、
//! `FormStringTerm.kt:107-119`（Curly 宽度/对齐）、`:126-134`（Percent）、
//! `FormStringTerm.kt:137-138`（YenAt）。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusera_vm_exec::{ExecConfig, KernelExec, YieldKind};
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
            "rusera-a3-print-{tag}-{}-{stamp}-{n}",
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

/// 合成 PRINT 语句。`newline=1` 表达 PRINTL（显式换行 → `flag 0x100` IsNewLine）；
/// `newline=0` 表达普通 PRINT（无 L/W，不发 Newline 块）。`bits bit0` 是 isLineEnd 标记
/// （PRINT 默认 true，仅 N 后缀置 false），不参与换行触发（W22-L1 根因①）。
fn print_stmt(code: u32, arg_type: u32, newline: u16, arg: Arg) -> Stmt {
    Stmt {
        tag: 2, // PRINT
        line: 1,
        raw: 0,
        code,
        body: StmtBody::Print {
            arg_type,
            bits: 1,
            flag: if newline != 0 { 0x100 } else { 0 },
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

/// 把 console 事件行解成可读文本（只取 print 的 utf16le_hex）。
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

/// 把 `statements`（已 `add_statement` 的语句下标）按序 emit 成 MAIN：每条打印 + RET；
/// 再挂一个哑 `ADD2` 函数（与 k1_ops 的合成骨架同形）。
fn finish_program(mut b: CodeBuilder, stmts: &[u32]) -> program::Program<'static> {
    for s in stmts {
        b.emit(121, *s as i32, 0, 0, 1); // PRINT 语句标记
    }
    b.emit(23, -1, 0, 0, 1); // _RET
    b.declare_function("MAIN", 0, 0, 0, vec![]).unwrap();
    b.declare_function("ADD2", b.here(), 2, 2, vec!["ARG".into(), "ARGS".into()])
        .unwrap();
    b.emit(23, -1, 0, 0, 1);
    b.build(0).unwrap()
}

/// 构造「已支持形态」混合程序并开跑，返回 `(texts, events)`。
struct Supported {
    texts: Vec<String>,
    events: Vec<String>,
}

fn build_supported() -> Supported {
    let mut b = CodeBuilder::new();
    let code_print = b.seed_stmt_string("PRINT");
    let code_printv = b.seed_stmt_string("PRINTV");
    let code_printform = b.seed_stmt_string("PRINTFORM");
    let code_prints = b.seed_stmt_string("PRINTS");
    let at_null = b.seed_stmt_string("STR_NULLABLE");
    let at_v = b.seed_stmt_string("SP_PRINTV");
    let at_form = b.seed_stmt_string("FORM_STR_NULLABLE");
    let at_expr = b.seed_stmt_string("STR_EXPRESSION");
    let dummy = b.intern_stmt_node(str_node("unused"));

    // stmt0: PRINT 常量 "lit{}"（is_const → literal_form，花括号原样），带换行。
    let lit_idx = b.seed_stmt_string("lit{}");
    let s0 = b.add_statement(print_stmt(
        code_print,
        at_null,
        1,
        Arg {
            tag: 2,
            is_const: true,
            konst: Some((lit_idx, 0)),
            body: ArgBody::One(dummy),
        },
    ));
    // stmt1: PRINT 非常量表达式 42 → PrintValue。
    let n42 = b.intern_stmt_node(int_node(42));
    let s1 = b.add_statement(print_stmt(
        code_print,
        at_null,
        1,
        Arg {
            tag: 2,
            is_const: false,
            konst: None,
            body: ArgBody::One(n42),
        },
    ));
    // stmt2: PRINTFORM FormString [Text("v="), Percent width=None] → "v=7"。
    let n7 = b.intern_stmt_node(int_node(7));
    let form_v = b.intern_stmt_node(form_node(vec![
        text("v="),
        embedded(
            n7,
            FormConv::Percent {
                width: None,
                align_left: false,
            },
        ),
    ]));
    let s2 = b.add_statement(print_stmt(
        code_printform,
        at_form,
        1,
        Arg {
            tag: 2,
            is_const: false,
            konst: None,
            body: ArgBody::One(form_v),
        },
    ));
    // stmt3: PRINTV ExprList [7, "ab"] → "7ab"（StatementExecutor.kt:1773-1780 拼接）。
    // ArgTag.SP_PRINT_V = 33（ErbcFormat.kt 的 ArgTag 表；码 3 同为 ExprList 的别的语句 tag）。
    let v7 = b.intern_stmt_node(int_node(7));
    let vab = b.intern_stmt_node(str_node("ab"));
    let s3 = b.add_statement(print_stmt(
        code_printv,
        at_v,
        1,
        Arg {
            tag: 33,
            is_const: false,
            konst: None,
            body: ArgBody::ExprList(vec![v7, vab]),
        },
    ));
    // stmt4: PRINTS FormString [Text("x="), Curly width=None] → "x=5"。
    let n5 = b.intern_stmt_node(int_node(5));
    let form_x = b.intern_stmt_node(form_node(vec![
        text("x="),
        embedded(
            n5,
            FormConv::Curly {
                width: None,
                align_left: false,
            },
        ),
    ]));
    let s4 = b.add_statement(print_stmt(
        code_prints,
        at_expr,
        1,
        Arg {
            tag: 2,
            is_const: false,
            konst: None,
            body: ArgBody::One(form_x),
        },
    ));
    // stmt5: PRINTS 非 const StrLiteral "hi {}" → 单占位按 getStrValue 输出 "hi {}"。
    let lit_braces = b.intern_stmt_node(str_node("hi {}"));
    let s5 = b.add_statement(print_stmt(
        code_prints,
        at_expr,
        1,
        Arg {
            tag: 2,
            is_const: false,
            konst: None,
            body: ArgBody::One(lit_braces),
        },
    ));
    // stmt6: PRINTS 常量 "cs{}" → 字面输出（不做 FORM 解析）。
    let cs_idx = b.seed_stmt_string("cs{}");
    let s6 = b.add_statement(print_stmt(
        code_prints,
        at_expr,
        1,
        Arg {
            tag: 2,
            is_const: true,
            konst: Some((cs_idx, 0)),
            body: ArgBody::One(dummy),
        },
    ));
    // stmt7: PRINTFORM 常量 "raw {}" → literal_form，原样输出。
    let raw_idx = b.seed_stmt_string("raw {}");
    let s7 = b.add_statement(print_stmt(
        code_printform,
        at_form,
        1,
        Arg {
            tag: 2,
            is_const: true,
            konst: Some((raw_idx, 0)),
            body: ArgBody::One(dummy),
        },
    ));
    // stmt8: PRINT 常量 "nn"，bits=0（isLineEnd=0）→ 只有文本块、没有换行块。
    let nn_idx = b.seed_stmt_string("nn");
    let s8 = b.add_statement(print_stmt(
        code_print,
        at_null,
        0,
        Arg {
            tag: 2,
            is_const: true,
            konst: Some((nn_idx, 0)),
            body: ArgBody::One(dummy),
        },
    ));

    let prog = finish_program(b, &[s0, s1, s2, s3, s4, s5, s6, s7, s8]);
    let dir = write_program("supported", &prog);
    let adapted = AdaptedImage::open(&dir.path)
        .unwrap_or_else(|e| panic!("AdaptedImage::open synthetic: {e}"));
    assert!(
        adapted.deferred_gaps().is_empty(),
        "synthetic supported program must fully lower, gaps: {:?}",
        adapted.deferred_gaps()
    );
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let (ret, _steps) = run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000)
        .unwrap_or_else(|e| panic!("run synthetic: {e}"));
    assert_eq!(ret, 0, "MAIN returns _RET NONE -> 0");
    let events = console_event_lines(&kernel.console_delta(0));
    let texts = event_texts(&events);
    Supported { texts, events }
}

#[test]
fn print_family_supported_shapes_execute_end_to_end() {
    let out = build_supported();
    assert_eq!(
        out.texts,
        vec!["lit{}", "42", "v=7", "7ab", "x=5", "hi {}", "cs{}", "raw {}", "nn"],
        "event texts (raw events: {:#?})",
        out.events
    );
    // 前 8 条为 PRINTL（flag 0x100）各带一个 newline 事件；最后一条普通 PRINT（flag=0）不带。
    assert_eq!(
        out.events
            .iter()
            .filter(|l| l.contains("\"newline\""))
            .count(),
        8,
        "raw events: {:#?}",
        out.events
    );
}

#[test]
fn literal_brace_in_form_text_renders_verbatim() {
    let mut b = CodeBuilder::new();
    let code = b.seed_stmt_string("PRINTFORM");
    let at = b.seed_stmt_string("FORM_STR_NULLABLE");
    let lit = b.intern_stmt_node(form_node(vec![text("a{b")]));
    let s0 = b.add_statement(print_stmt(
        code,
        at,
        1,
        Arg {
            tag: 2,
            is_const: false,
            konst: None,
            body: ArgBody::One(lit),
        },
    ));
    let prog = finish_program(b, &[s0]);
    let dir = write_program("literal-brace", &prog);
    let adapted = AdaptedImage::open(&dir.path).expect("AdaptedImage::open");
    assert!(
        adapted.deferred_gaps().is_empty(),
        "literal braces now go EXPR_FORM: {:?}",
        adapted.deferred_gaps()
    );
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let (ret, _steps) = run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000).expect("run_entry");
    assert_eq!(ret, 0);
    let events = console_event_lines(&kernel.console_delta(0));
    assert_eq!(event_texts(&events), vec!["a{b".to_string()]);
}

/// 宽度/对齐走 `EXPR_FORM` → `eval_form` → `render_conv_i64`：
/// Curly `{v,4}` 默认补前 / align_left 补后（KT:107-119；StrForm.cs:50-58）；
/// Percent `%v,4%` 按 CP932 宽度计（KT:126-134；StrForm.cs:62-84）。
#[test]
fn width_padding_form_renders_at_end_to_end() {
    // IR 的 `FormConv::Curly/Percent.width` 是**宽度表达式节点下标**（`program.rs:678`）。
    let cases: [(FormConv, bool, &str, &str); 4] = [
        (
            FormConv::Curly {
                width: None,
                align_left: true,
            },
            false,
            "7",
            "v=7   ",
        ),
        (
            FormConv::Curly {
                width: None,
                align_left: false,
            },
            false,
            "7",
            "v=   7",
        ),
        (
            FormConv::Percent {
                width: None,
                align_left: false,
            },
            true,
            "あ",
            "v=  あ",
        ),
        (
            FormConv::Percent {
                width: None,
                align_left: true,
            },
            true,
            "あ",
            "v=あ  ",
        ),
    ];
    for (conv, is_str, value, expected) in cases {
        let mut b = CodeBuilder::new();
        let code = b.seed_stmt_string("PRINTFORM");
        let at = b.seed_stmt_string("FORM_STR_NULLABLE");
        let nv = if is_str {
            b.intern_stmt_node(str_node(value))
        } else {
            b.intern_stmt_node(int_node(7))
        };
        let width_node = b.intern_stmt_node(int_node(4));
        let conv = match conv {
            FormConv::Curly { align_left, .. } => FormConv::Curly {
                width: Some(width_node),
                align_left,
            },
            FormConv::Percent { align_left, .. } => FormConv::Percent {
                width: Some(width_node),
                align_left,
            },
            other => other,
        };
        let node = b.intern_stmt_node(form_node(vec![text("v="), embedded(nv, conv)]));
        let s0 = b.add_statement(print_stmt(
            code,
            at,
            1,
            Arg {
                tag: 2,
                is_const: false,
                konst: None,
                body: ArgBody::One(node),
            },
        ));
        let prog = finish_program(b, &[s0]);
        let dir = write_program("width-pad", &prog);
        let adapted = AdaptedImage::open(&dir.path).expect("AdaptedImage::open");
        assert!(
            adapted.deferred_gaps().is_empty(),
            "width padding must lower to EXPR_FORM: {:?}",
            adapted.deferred_gaps()
        );
        let mut kernel = KernelExec::new(adapted, ExecConfig::default());
        let (ret, _steps) =
            run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000).expect("run_entry");
        assert_eq!(ret, 0);
        let events = console_event_lines(&kernel.console_delta(0));
        assert_eq!(
            event_texts(&events),
            vec![expected.to_string()],
            "case {expected:?}"
        );
    }
}

#[test]
fn yenat_runtime_condition_selects_branch_at_runtime() {
    // 运行期条件的 YenAt（FormStringTerm.kt:137-138）：cond=1+1 真 → if_true 分支。
    let mut b = CodeBuilder::new();
    let code = b.seed_stmt_string("PRINTFORM");
    let at = b.seed_stmt_string("FORM_STR_NULLABLE");
    let one = b.intern_stmt_node(int_node(1));
    let cond = b.intern_stmt_node(ExprNode::Binary {
        op: "PLUS".to_string(),
        left: one,
        right: one,
        operand_type: 0,
        line: 1,
        col: 1,
    });
    let t = b.intern_stmt_node(form_node(vec![text("T")]));
    let f = b.intern_stmt_node(form_node(vec![text("F")]));
    let node = b.intern_stmt_node(form_node(vec![
        text("v="),
        embedded(
            cond,
            FormConv::YenAt {
                if_true: t,
                if_false: f,
            },
        ),
    ]));
    let s0 = b.add_statement(print_stmt(
        code,
        at,
        1,
        Arg {
            tag: 2,
            is_const: false,
            konst: None,
            body: ArgBody::One(node),
        },
    ));
    let prog = finish_program(b, &[s0]);
    let dir = write_program("yenat-runtime", &prog);
    let adapted = AdaptedImage::open(&dir.path).expect("AdaptedImage::open");
    assert!(
        adapted.deferred_gaps().is_empty(),
        "runtime YenAt must lower to EXPR_FORM: {:?}",
        adapted.deferred_gaps()
    );
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let (ret, _steps) = run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000).expect("run_entry");
    assert_eq!(ret, 0);
    let events = console_event_lines(&kernel.console_delta(0));
    assert_eq!(event_texts(&events), vec!["v=T".to_string()]);
}

/// 防呆：合成输出确实走的是 `KernelExec` 的正常返回路径（不是 Gap 报错假绿）。
#[test]
fn supported_program_returns_normally() {
    let mut b = CodeBuilder::new();
    let code = b.seed_stmt_string("PRINT");
    let at = b.seed_stmt_string("STR_NULLABLE");
    let lit_idx = b.seed_stmt_string("ok");
    let dummy = b.intern_stmt_node(str_node("unused"));
    let s0 = b.add_statement(print_stmt(
        code,
        at,
        1,
        Arg {
            tag: 2,
            is_const: true,
            konst: Some((lit_idx, 0)),
            body: ArgBody::One(dummy),
        },
    ));
    let prog = finish_program(b, &[s0]);
    let dir = write_program("normal", &prog);
    let adapted = AdaptedImage::open(&dir.path).expect("AdaptedImage::open");
    assert!(
        adapted.deferred_gaps().is_empty(),
        "gaps: {:?}",
        adapted.deferred_gaps()
    );
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let out: Result<(i64, u64), String> = run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000);
    let (ret, steps) = out.expect("run_entry");
    assert_eq!(ret, 0);
    assert!(steps > 0);
    let events = console_event_lines(&kernel.console_delta(0));
    assert_eq!(event_texts(&events), vec!["ok".to_string()]);
    let steps2 = kernel.call_function("MAIN", 1000, 0);
    assert!(
        matches!(steps2.map(|o| o.kind), Ok(YieldKind::Returned { .. })),
        "second call must return normally"
    );
}

/// 4.981 调试输出（`DEBUGPRINT/DEBUGPRINTL/DEBUGPRINTFORM/DEBUGPRINTFORML/DEBUGCLEAR`）：
/// 实参照常求值（含占位表达式里的函数调用副作用），结果丢弃——生产 Kotlin 的 `ctx.debug`
/// 是 `NoopDebugSink`（`ExecContext.kt:225`），C# 仅在 `DebugMode` 记录
/// （`EmueraConsole.cs:2122-2126`；本移植 `debugMode` 恒 false，`ErbPreprocessor.kt:61`）。
/// 锚：`FunctionIdentifier.cs:540-582`、`StatementExecutor.kt:1200-1209`、`FunctionCode.kt:212-216`。
#[test]
fn debug_print_family_evaluates_but_writes_nothing_to_console() {
    let mut b = CodeBuilder::new();
    let code_dbg_form = b.seed_stmt_string("DEBUGPRINTFORML");
    let code_dbg_line = b.seed_stmt_string("DEBUGPRINTL");
    let code_dbg_clear = b.seed_stmt_string("DEBUGCLEAR");
    let code_print = b.seed_stmt_string("PRINT");
    let at_str = b.seed_stmt_string("STR_NULLABLE");
    let dummy = b.intern_stmt_node(str_node("unused"));

    // 常量模板 DEBUGPRINTFORML "dbg {} raw"（is_const → literal_form）：不上控制台。
    let k = b.seed_stmt_string("dbg {} raw");
    let s_dbg_const = b.add_statement(Stmt {
        tag: 1,
        line: 1,
        raw: 0,
        code: code_dbg_form,
        body: StmtBody::NoFields,
        arg: Some(Arg {
            tag: 2,
            is_const: true,
            konst: Some((k, 0)),
            body: ArgBody::One(dummy),
        }),
    });

    // 非 const FormString：内嵌 `BEEP()`（BEEP 自己 PRINT "BEEP!"），证明调试实参被求值。
    let call = b.intern_stmt_node(ExprNode::FuncCall {
        name: "BEEP".to_string(),
        operand_type: 0,
        args: Vec::new(),
        line: 1,
        col: 1,
    });
    let form = b.intern_stmt_node(form_node(vec![
        text("dbg="),
        embedded(
            call,
            FormConv::Curly {
                width: None,
                align_left: false,
            },
        ),
    ]));
    let s_dbg_eval = b.add_statement(Stmt {
        tag: 1,
        line: 1,
        raw: 0,
        code: code_dbg_form,
        body: StmtBody::NoFields,
        arg: Some(Arg {
            tag: 2,
            is_const: false,
            konst: None,
            body: ArgBody::One(form),
        }),
    });

    // STR_NULLABLE 非 const StrLiteral（DEBUGPRINTL）：求值后丢弃，不上控制台。
    let sl = b.intern_stmt_node(str_node("hello"));
    let s_dbg_str = b.add_statement(Stmt {
        tag: 1,
        line: 1,
        raw: 0,
        code: code_dbg_line,
        body: StmtBody::NoFields,
        arg: Some(Arg {
            tag: 2,
            is_const: false,
            konst: None,
            body: ArgBody::One(sl),
        }),
    });

    // DEBUGCLEAR：VOID → 无操作。
    let s_dbg_clear = b.add_statement(Stmt {
        tag: 1,
        line: 1,
        raw: 0,
        code: code_dbg_clear,
        body: StmtBody::NoFields,
        // 真实 erbc 里无参语句的参数记录是 ArgTag.NONE（tag 0，body Void），与 write_arg 写侧一致。
        arg: Some(Arg::none()),
    });

    // 正常 PRINT 哨兵：证明程序继续执行且控制台只出现非 debug 输出。
    let sent = b.seed_stmt_string("sentinel");
    let s_print = b.add_statement(print_stmt(
        code_print,
        at_str,
        1,
        Arg {
            tag: 2,
            is_const: true,
            konst: Some((sent, 0)),
            body: ArgBody::One(dummy),
        },
    ));
    // BEEP 体内的 PRINT "BEEP!"。
    let beep_s = b.seed_stmt_string("BEEP!");
    let s_beep_print = b.add_statement(print_stmt(
        code_print,
        at_str,
        1,
        Arg {
            tag: 2,
            is_const: true,
            konst: Some((beep_s, 0)),
            body: ArgBody::One(dummy),
        },
    ));

    for s in [s_dbg_const, s_dbg_eval, s_dbg_str, s_dbg_clear, s_print] {
        b.emit(121, s as i32, 0, 0, 1);
    }
    b.emit(23, -1, 0, 0, 1);
    b.declare_function("MAIN", 0, 0, 0, vec![]).unwrap();
    b.declare_function("BEEP", b.here(), 0, 0, vec![]).unwrap();
    b.emit(121, s_beep_print as i32, 0, 0, 1);
    b.emit(23, -1, 0, 0, 1);
    let prog = b.build(0).unwrap();

    let dir = write_program("debug-print", &prog);
    let adapted = AdaptedImage::open(&dir.path)
        .unwrap_or_else(|e| panic!("AdaptedImage::open synthetic: {e}"));
    assert!(
        adapted.deferred_gaps().is_empty(),
        "debug statements must lower without gaps: {:?}",
        adapted.deferred_gaps()
    );
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let (ret, _steps) = run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000)
        .unwrap_or_else(|e| panic!("run synthetic: {e}"));
    assert_eq!(ret, 0);
    let events = console_event_lines(&kernel.console_delta(0));
    assert_eq!(
        event_texts(&events),
        vec!["BEEP!".to_string(), "sentinel".to_string()],
        "debug 文本不得上控制台，但实参表达式必须被求值（BEEP! 是 BEEP 自己的 PRINT）"
    );
    assert_eq!(
        kernel.stats().prints,
        2,
        "debug output must not count as console print"
    );
}

#[test]
fn debug_print_expression_error_propagates_as_exec_error() {
    let mut b = CodeBuilder::new();
    let code = b.seed_stmt_string("DEBUGPRINTFORML");
    let boom = b.intern_stmt_node(ExprNode::FuncCall {
        name: "NO_SUCH_DEBUG_FN".to_string(),
        operand_type: 0,
        args: Vec::new(),
        line: 1,
        col: 1,
    });
    let form = b.intern_stmt_node(form_node(vec![embedded(
        boom,
        FormConv::Curly {
            width: None,
            align_left: false,
        },
    )]));
    let s0 = b.add_statement(Stmt {
        tag: 1,
        line: 1,
        raw: 0,
        code,
        body: StmtBody::NoFields,
        arg: Some(Arg {
            tag: 2,
            is_const: false,
            konst: None,
            body: ArgBody::One(form),
        }),
    });
    let prog = finish_program(b, &[s0]);
    let dir = write_program("debug-print-err", &prog);
    let adapted = AdaptedImage::open(&dir.path).expect("AdaptedImage::open");
    assert!(
        adapted.deferred_gaps().is_empty(),
        "gaps: {:?}",
        adapted.deferred_gaps()
    );
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let res = run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000);
    assert!(
        res.is_err(),
        "debug 实参求值出错必须冒泡为执行错误，got {res:?}"
    );
}
