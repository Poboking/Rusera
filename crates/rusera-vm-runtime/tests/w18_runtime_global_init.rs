//! W18-L4 全局 `#DIM` 数组初值拖尾逗号回归（global_dims.rs → lower_expr 引用点端到端）。
//!
//! 真实语料实况（erbc.v1，2026-12-17 基线）：
//! - `fromEN/SEX_CONSTANTS.ERH:32` `#DIM CONST POSE_TO_COMNO,MAXPOSE + 1 =` 后多行
//!   `0, T60正常位, …, 0,`，末值后带拖尾逗号；
//! - `コマンド関連/COMF/日常系/MUSHI_ERH.ERH:2` `#DIM CONST MUSHI_MAXSELECT = 3,` 行尾逗号。
//!
//! 修复前 `split_top_level_commas` 对拖尾逗号产出空 part，`eval_const_expr(&[])` 报
//! `empty constant expression`，整条全局声明被标 `unsupported`，所有引用点（可达
//! fn1775 `SET_逆推口上找补`、fn121903 `QOL_DISPLAY_COM_IMAGE` 等）在 lower_expr 落
//! `global variable X: initializer … empty constant expression` deferred gap。
//!
//! 语义锚：Kotlin `UserVariables.kt:706-727` 整数/字符串初值循环在 `,` 后到 token 末尾
//! 即 `break`（拖尾逗号宽松口径，注释引 MUSHI_MAXSELECT 语料）；Rust 静态装载计划对齐。
//!
//! 本测试用合成 v2 容器（CodeBuilder）构造 MAIN 引用全局数组，断言：
//! 1. 拖尾逗号声明不再产生 deferred gap（修复前必红）；
//! 2. 首格初值经 exec 读槽落到控制台（端到端初值生效）；
//! 3. 字符串侧拖尾逗号同样放行；
//! 4. 非空 part 里的真未解析常量仍报 unsupported（不过度吞错）。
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
            "rusera-w18-ginit-{tag}-{}-{stamp}-{n}",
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

fn meta_with_global_dims(lines: &[&str]) -> String {
    let mut m = fixture_meta();
    let mut block = format!("global-dims {}\n", lines.len());
    for raw in lines {
        block.push_str(&format!("global-dim \"test.erh\" 1 \"{raw}\"\n"));
    }
    assert!(m.contains("global-dims 0"), "fixture missing global-dims 0");
    m = m.replace("global-dims 0", block.trim_end());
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

fn var_ref(name: &str, index_node: u32) -> ExprNode {
    ExprNode::VarRef {
        name: name.to_string(),
        sub_key: None,
        operand_type: 0,
        is_no_arg: false,
        is_const: false,
        indices: vec![index_node],
        line: 1,
        col: 1,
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

/// 构造 MAIN：`PRINTV(NAME[0])`，返回 (dir, adapted)。
fn build_main_ref(tag: &str, dim_raws: &[&str], var_name: &str) -> (TempDir, AdaptedImage) {
    let mut b = CodeBuilder::new();
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");
    // VarRef.indices 是子表达式节点 id（非字面量）：先 intern 下标常量 0。
    let idx0 = b.intern_stmt_node(ExprNode::IntLiteral {
        value: 0,
        line: 1,
        col: 1,
    });
    let v = b.intern_stmt_node(var_ref(var_name, idx0));
    let s0 = b.add_statement(printv_stmt(code_printv, at_v, vec![v]));
    b.emit(121, s0 as i32, 0, 0, 1); // PRINTV
    b.emit(23, -1, 0, 0, 1); // _RET
    b.declare_function("MAIN", 0, 0, 0, vec![]).unwrap();
    let prog = b.build(0).unwrap();
    let dir = write_program(tag, &prog, &meta_with_global_dims(dim_raws));
    let adapted = AdaptedImage::open(&dir.path).expect("open synthetic");
    (dir, adapted)
}

#[test]
fn w18_global_int_array_trailing_comma_lowers_and_inits() {
    // 多行数组初值末值后拖尾逗号（POSE_TO_COMNO 语料形态，纯字面量避免外部常量依赖）。
    let raw = "#DIM CONST POSE_TO_COMNO,3 = 0, 1, 2,";
    let (_dir, adapted) = build_main_ref("int-trail", &[raw], "POSE_TO_COMNO");

    assert!(
        adapted.deferred_gaps().is_empty(),
        "trailing-comma int init must not gap: {:?}",
        adapted.deferred_gaps()
    );

    // 端到端：首格初值 0 经 exec 读槽打印。
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let (_ret, _steps) = run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000).expect("run MAIN");
    let texts = event_texts(&console_event_lines(&kernel.console_delta(0)));
    let trimmed: Vec<String> = texts.iter().map(|t| t.trim().to_string()).collect();
    assert_eq!(trimmed, vec!["0".to_string()], "texts={trimmed:?}");
}

#[test]
fn w18_global_str_array_trailing_comma_lowers() {
    // meta 外层 raw 本身是双引号串，内层字符串字面量的 `"` 需写成 `\"`（meta.rs:684 转义）。
    let raw = r#"#DIMS CONST POSE_NAMES,2 = \"a\", \"b\","#;
    let (_dir, adapted) = build_main_ref("str-trail", &[raw], "POSE_NAMES");
    assert!(
        adapted.deferred_gaps().is_empty(),
        "trailing-comma str init must not gap: {:?}",
        adapted.deferred_gaps()
    );
}

#[test]
fn w18_global_init_unresolved_const_still_gaps() {
    // 非空 part 内的真未解析常量必须继续报 unsupported（不得被空 part 跳过逻辑吞掉）。
    let raw = "#DIM CONST BAD_INIT,2 = 1, NO_SUCH_CONST,";
    let (_dir, adapted) = build_main_ref("bad-const", &[raw], "BAD_INIT");
    let dbg = format!("{:?}", adapted.deferred_gaps());
    assert!(
        !adapted.deferred_gaps().is_empty() && dbg.contains("BAD_INIT"),
        "unresolved const init must still surface a BAD_INIT gap, got: {dbg}"
    );
}
