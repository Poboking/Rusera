//! W19-L5 prepare/vars 定向回归（真实 erbc 只读资产之外的合成夹具）。
//!
//! 覆盖任务 P0-6 中由 L5 自有 lowering 落地的四类解析：
//! - ⑤ DATA/DATAFORM：类字段 `StmtBody::One` 是**段3串池下标**（原文文本），真正表达式节点在
//!   `arg.tag==2` 的 `ArgBody::One`；旧实现把串下标当表达式节点查池，KOJO 大函数串下标
//!   （如 1116001 > seg3 节点 1063325）硬失败，281 个 lazy prepare failed（W19-L5⑤）。
//! - ① SPLIT target `RESULTS`：内置系统字符串数组（`named_system_defs` Str/GStr1/rank1），
//!   旧臂只认 LOCALS/ARGS/私有/全局，`RESULTS` 报 cannot be resolved。
//! - ② CVARSET 未解析目标：用户 `#DIM CHARADATA X[,n]` 全局变量（EI_BASE/M_CFLAG/
//!   Setting_CFLAG/cMorningGreeting/初期貞操），旧臂只查系统变量表。
//! - ③ `rank 2 exceeds declared rank 1`：标量 CHARADATA（声明无维）在源码里带显式元素下标
//!   `X:CHARA:0`（如 `MAX_DIARY_PAGE:CHARA:0`），补长度 1 占位维让 `[chara,0]` 展平为 chara。
//!
//! 语义锚：
//! - C# `ErbLoader.cs:1432-1451`（DATA/DATAFORM 成组）、`FunctionIdentifier.cs:1671-1732`（CVARSET）；
//! - Kotlin `StatementExecutor.kt:2471-2491`（SPLIT execSplitFlat）、`UserVariables.kt:89-104`
//!   （CHARADATA 隐式首维）、`Parser.kt:619-647`（`[chara, 声明维…]`）。
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusera_vm_exec::{ExecConfig, FlatStmtSource, KernelExec, PrintKind, Site};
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
            "rusera-w19-l5-{tag}-{}-{stamp}-{n}",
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

fn fixture_meta() -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/kernel-m0/erbc-out/program.meta");
    fs::read_to_string(p).expect("fixture program.meta")
}

/// 写合成 erbc；`global_dims` 为注入的 `#DIM ...` 原文行（meta `global-dim` 段）。
fn write_program(tag: &str, prog: &program::Program<'_>, global_dims: &[&str]) -> TempDir {
    let dir = TempDir::new(tag);
    let bytes = prog.encode().expect("Program::encode");
    fs::write(dir.path.join("program.erbc"), &bytes).unwrap();

    let mut meta = fixture_meta();
    let inject = if global_dims.is_empty() {
        "global-dims 0".to_string()
    } else {
        let mut s = format!("global-dims {}\n", global_dims.len());
        for (i, raw) in global_dims.iter().enumerate() {
            s.push_str(&format!("global-dim \"GLOBAL.ERH\" {} \"{raw}\"\n", i + 1));
        }
        s
    };
    meta = meta.replace("global-dims 0", inject.trim_end());
    fs::write(dir.path.join("program.meta"), meta).unwrap();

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

fn int_node(v: i64) -> ExprNode {
    ExprNode::IntLiteral {
        value: v,
        line: 1,
        col: 1,
    }
}

fn var_ref_node(name: &str, indices: Vec<u32>) -> ExprNode {
    ExprNode::VarRef {
        name: name.to_string(),
        sub_key: None,
        operand_type: 0,
        is_no_arg: false,
        is_const: false,
        indices,
        line: -1,
        col: -1,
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

fn has_site(img: &AdaptedImage, pred: impl Fn(&Site) -> bool) -> bool {
    for pc in 0..img.stmt_count() {
        if pred(&img.site(pc)) {
            return true;
        }
    }
    false
}

fn assert_no_gap(img: &AdaptedImage, needle: &str) {
    let bad: Vec<_> = img
        .deferred_gaps()
        .iter()
        .filter(|g| g.what.contains(needle))
        .collect();
    assert!(
        bad.is_empty(),
        "不应出现含 `{needle}` 的 deferred gap: {:?}",
        bad.iter().map(|g| &g.what).collect::<Vec<_>>()
    );
}

/// ⑤ 回归：DATA 类字段是段3串池下标（此处用一个远超表达式节点池的假下标模拟），
/// 真正表达式在 arg.tag2；降级必须取 arg 表达式并能经 PRINTDATA 发射。
#[test]
fn data_arg_tag2_expression_node_lowers_and_runs() {
    let mut b = CodeBuilder::new();
    let dl = b.seed_stmt_string("DATALIST");
    let data = b.seed_stmt_string("DATA");
    let el = b.seed_stmt_string("ENDLIST");
    let pd = b.seed_stmt_string("PRINTDATA");
    let ed = b.seed_stmt_string("ENDDATA");
    let text = b.intern_stmt_node(str_node("「……稍微，借我靠一下」"));

    let s_dl = b.add_statement(nofields(dl, 29, None));
    // 类字段放一个「段3串池下标」形态的大值（旧实现误当表达式节点查池 → out of range）。
    let s_data = b.add_statement(Stmt {
        tag: 37,
        line: 1,
        raw: 0,
        code: data,
        body: StmtBody::One(1_116_001),
        arg: Some(Arg {
            tag: 2,
            is_const: false,
            konst: None,
            body: ArgBody::One(text),
        }),
    });
    let s_el = b.add_statement(nofields(el, 30, None));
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
    let s_ed = b.add_statement(nofields(ed, 30, None));
    let prog = finish_program(b, &[s_dl, s_data, s_el, s_pd, s_ed]);
    let dir = write_program("data-arg2", &prog, &[]);

    let adapted = AdaptedImage::open(&dir.path).expect("open lazy image");
    assert!(
        adapted.deferred_gaps().is_empty(),
        "DATA arg.tag2 必须全量降级: {:?}",
        adapted.deferred_gaps()
    );
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let (ret, _steps) =
        run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000).unwrap_or_else(|e| panic!("run: {e}"));
    assert_eq!(ret, 0);
    let out: String = kernel
        .console_delta(0)
        .chunks
        .into_iter()
        .filter(|c| c.kind == PrintKind::Text)
        .map(|c| c.text.to_string())
        .collect();
    assert_eq!(out, "「……稍微，借我靠一下」");
}

/// ① SPLIT target RESULTS：降级为 SysStr 目标（Site::Split），不再报 cannot be resolved。
#[test]
fn split_results_resolves_sys_str() {
    let mut b = CodeBuilder::new();
    let split_name = b.seed_stmt_string("SPLIT");
    let results_name = b.seed_stmt_string("RESULTS");
    let target = b.intern_stmt_node(str_node("a,b,c"));
    let sep = b.intern_stmt_node(str_node(","));
    let s_split = b.add_statement(nofields(
        split_name,
        1,
        Some(Arg {
            tag: 39,
            is_const: false,
            konst: None,
            body: ArgBody::U32x4([target, sep, results_name, u32::MAX]),
        }),
    ));
    let prog = finish_program(b, &[s_split]);
    let dir = write_program("split-results", &prog, &[]);

    let img = AdaptedImage::open_eager(&dir.path).expect("open eager image");
    assert_no_gap(&img, "RESULTS");
    assert!(
        has_site(&img, |s| matches!(s, Site::Split { .. })),
        "SPLIT RESULTS 应发射 Site::Split"
    );
}

/// ② CVARSET 用户 CHARADATA 全局变量（`#DIM CHARADATA EI_BASE,100`）：降级为
/// GlobalInt 目标的 Site::CVarSet，不再只查系统变量表而报 cannot be resolved。
#[test]
fn cvarset_user_chara_global_resolves() {
    let mut b = CodeBuilder::new();
    let cv_name = b.seed_stmt_string("CVARSET");
    let ei_c = b.intern_stmt_node(int_node(0));
    let ei_e = b.intern_stmt_node(int_node(0));
    let dest = b.intern_stmt_node(var_ref_node("EI_BASE", vec![ei_c, ei_e]));
    let elem = b.intern_stmt_node(int_node(0));
    let value = b.intern_stmt_node(int_node(1));
    let s_cv = b.add_statement(nofields(
        cv_name,
        1,
        Some(Arg {
            tag: 18,
            is_const: false,
            konst: None,
            body: ArgBody::U32x5([dest, elem, value, u32::MAX, u32::MAX]),
        }),
    ));
    let prog = finish_program(b, &[s_cv]);
    let dir = write_program("cvarset-chara", &prog, &["#DIM CHARADATA EI_BASE,100"]);

    let img = AdaptedImage::open_eager(&dir.path).expect("open eager image");
    assert_no_gap(&img, "EI_BASE");
    assert!(
        has_site(&img, |s| matches!(s, Site::CVarSet { .. })),
        "CVARSET EI_BASE 应发射 Site::CVarSet"
    );
}

/// ③ 标量 CHARADATA（声明无维）引用带显式元素下标 `X[chara,0]`：补占位维后 rank 归一化，
/// 不再报 `variable index rank 2 exceeds declared rank 1`。
#[test]
fn scalar_chara_trailing_zero_index_rank_normalized() {
    let mut b = CodeBuilder::new();
    let assign_op = b.seed_stmt_string("ASSIGNMENT");
    let rc = b.intern_stmt_node(int_node(0));
    let re = b.intern_stmt_node(int_node(0));
    let dest = b.intern_stmt_node(var_ref_node("W19_RANK_CHARA", vec![rc, re]));
    let term = b.intern_stmt_node(int_node(100));
    let s_set = b.add_statement(Stmt {
        tag: 4,
        line: 1,
        raw: 0,
        code: assign_op,
        body: StmtBody::Assign { dest, op: 0 },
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
    });
    let prog = finish_program(b, &[s_set]);
    let dir = write_program("rank-chara", &prog, &["#DIM CHARADATA W19_RANK_CHARA"]);

    let img = AdaptedImage::open_eager(&dir.path).expect("open eager image");
    assert_no_gap(&img, "rank 2 exceeds");
    assert!(
        img.deferred_gaps().is_empty(),
        "标量 CHARADATA 两下标赋值应全量降级: {:?}",
        img.deferred_gaps()
    );
    assert!(
        has_site(&img, |s| matches!(s, Site::Assign { .. })),
        "应发射 Site::Assign"
    );
}
