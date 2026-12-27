//! PRINT_RECT / PRINT_SPACE 的跨 crate 真实降级→执行回归（L35-P3-2 收口）。
//!
//! 上半：`rusera-vm-ir::CodeBuilder` 合成 erbc（tag32 `ArgBody::Shape`）→
//! `rusera-vm-runtime::AdaptedImage::open` 走真实 `lower_stmt`/`site_build`
//! （`PendingSite::PrintImg` packed 侧表）→ `KernelExec` 经 `OP_W19_LONG` 派发 →
//! 宿主 `HostBundle.graphics().display_shapes()` 账本。
//! 下半：旧 `Site::W19Long kind16/17` 三槽站点经 `ProgramBuilder` 仍按旧行为转发（兼容）。
//!
//! 权威锚：
//! - Kotlin `core-vm/.../sem/StatementExecutor.kt:3392-3406`：
//!   `params = arg.param.map { (it.num?.getIntValue(ctx.eval) ?: 0L) to it.isPx }`，
//!   `PRINT_RECT` 取执行时前景色（缺省 `0xC0C0C0`）→ `printRect`；`PRINT_SPACE` → `printSpace`；
//! - `core-vm/.../stmt/ArgBuilders.kt:1546-1608`：`splitPxTerm` 的 `px` 后缀→`isPx`；
//!   `printShape` 槽位计数含空槽（1 或 4），但 `SpPrintShapeArgument.param` 只装非空项；
//! - `core-vm/.../expr/Expr.kt:90-126`：FloatLiteral 走整型通道向零截断；
//! - `core-vm/.../host/GraphicsSink.kt:184-211`：`printRect/printSpace` 收 `List<Pair<Long,Boolean>>`。
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusera_vm_exec::{
    ExecConfig, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site, NO_EXPR, OP_RETURN,
    OP_W19_LONG,
};
use rusera_vm_host::{DisplayShapeKind, HostBundle};
use rusera_vm_ir::program::{
    self, Arg, ArgBody, CodeBuilder, ExprNode, Stmt, StmtBody, StmtPool,
};
use rusera_vm_ir::stmtidx;
use rusera_vm_runtime::AdaptedImage;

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
            "rusera-print-shape-e2e-{tag}-{}-{stamp}-{n}",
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
    fs::write(
        dir.path.join("program.meta"),
        fs::read_to_string(fixture).expect("fixture meta"),
    )
    .unwrap();

    let pool: &StmtPool = prog.stmts.as_ref().expect("synthetic program has a stmt pool");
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
    ExprNode::IntLiteral { value: v, line: 1, col: 1 }
}

fn float_node(v: f64) -> ExprNode {
    ExprNode::FloatLiteral { bits: v.to_bits() as i64, line: 1, col: 1 }
}

fn print_shape_stmt(code: u32, terms: Vec<(u32, u8)>) -> Stmt {
    Stmt {
        tag: 1,
        line: 1,
        raw: 0,
        code,
        body: StmtBody::NoFields,
        arg: Some(Arg {
            tag: 32,
            is_const: false,
            konst: None,
            body: ArgBody::Shape(terms),
        }),
    }
}

fn emit_shape(
    b: &mut CodeBuilder,
    name: &str,
    terms: Vec<(u32, u8)>,
) {
    let code = b.seed_stmt_string(name);
    let s = b.add_statement(print_shape_stmt(code, terms));
    b.emit(121, s as i32, 0, 0, 1);
}

fn run_program(tag: &str, mut b: CodeBuilder) -> KernelExec<AdaptedImage> {
    b.emit(23, -1, 0, 0, 1); // _RET
    b.declare_function("MAIN", 0, 0, 0, vec![]).unwrap();
    let prog = b.build(0).unwrap();
    let dir = write_program(tag, &prog);
    let adapted = AdaptedImage::open(&dir.path).expect("open synthetic program");
    assert!(
        adapted.deferred_gaps().is_empty(),
        "{tag}: PRINT shape must lower without gaps: {:?}",
        adapted.deferred_gaps()
    );
    let mut exec = KernelExec::new(adapted, ExecConfig::default());
    exec.set_host(HostBundle::new());
    let out = exec.call_function("MAIN", 1_000_000, 0);
    assert!(out.is_ok(), "{tag}: run MAIN failed: {out:?}");
    exec
}

#[test]
fn packed_shapes_forward_all_terms_px_flags_negative_and_float_values() {
    let mut b = CodeBuilder::new();

    // RECT 4 项：负整数原样、浮点向零截断（2.9→2、-3.9→-3）、px 位逐项保留。
    let r0 = b.intern_stmt_node(int_node(10));
    let r1 = b.intern_stmt_node(int_node(-7));
    let r2 = b.intern_stmt_node(float_node(2.9));
    let r3 = b.intern_stmt_node(float_node(-3.9));
    emit_shape(&mut b, "PRINT_RECT", vec![(r0, 0), (r1, 1), (r2, 0), (r3, 1)]);

    // SPACE 4 项：PRINT_SPACE 也不截成第 1 项（C# / Kotlin 的 list 原样转发）。
    let s0 = b.intern_stmt_node(int_node(-12));
    let s1 = b.intern_stmt_node(int_node(0));
    let s2 = b.intern_stmt_node(float_node(-0.75));
    let s3 = b.intern_stmt_node(int_node(45));
    emit_shape(&mut b, "PRINT_SPACE", vec![(s0, 1), (s1, 0), (s2, 0), (s3, 1)]);

    // 旧 3 项 RECT 形态（全部非 px）仍完整按序转发。
    let t0 = b.intern_stmt_node(int_node(1));
    let t1 = b.intern_stmt_node(int_node(2));
    let t2 = b.intern_stmt_node(int_node(3));
    emit_shape(&mut b, "PRINT_RECT", vec![(t0, 0), (t1, 0), (t2, 0)]);

    // 旧 1 项 SPACE 形态仍按 1 项转发。
    let u0 = b.intern_stmt_node(int_node(56));
    emit_shape(&mut b, "PRINT_SPACE", vec![(u0, 0)]);

    // 手工 IR 缺表达式项（NONE_REF）按执行器 `num?.getIntValue ?: 0L` 取 0，并保留其 isPx。
    let v1 = b.intern_stmt_node(int_node(5));
    emit_shape(&mut b, "PRINT_RECT", vec![(u32::MAX, 1), (v1, 0)]);

    let exec = run_program("all-terms", b);
    let shapes = exec.host().expect("host").graphics().display_shapes();
    assert_eq!(shapes.len(), 5, "all five shape statements must reach host ledger: {shapes:?}");
    let default_color = Some((0xC0, 0xC0, 0xC0));

    assert_eq!(shapes[0].kind, DisplayShapeKind::Rect);
    assert_eq!(
        shapes[0].params,
        vec![(10, false), (-7, true), (2, false), (-3, true)]
    );
    assert_eq!(shapes[0].color, default_color);

    assert_eq!(shapes[1].kind, DisplayShapeKind::Space);
    assert_eq!(
        shapes[1].params,
        vec![(-12, true), (0, false), (0, false), (45, true)]
    );
    assert_eq!(shapes[1].color, None);

    assert_eq!(shapes[2].kind, DisplayShapeKind::Rect);
    assert_eq!(shapes[2].params, vec![(1, false), (2, false), (3, false)]);
    assert_eq!(shapes[2].color, default_color);

    assert_eq!(shapes[3].kind, DisplayShapeKind::Space);
    assert_eq!(shapes[3].params, vec![(56, false)]);
    assert_eq!(shapes[3].color, None);

    assert_eq!(shapes[4].kind, DisplayShapeKind::Rect);
    assert_eq!(shapes[4].params, vec![(0, true), (5, false)]);
    assert_eq!(shapes[4].color, default_color);
}

#[test]
fn packed_shape_with_zero_terms_still_records_empty_command() {
    // Kotlin `printShape` 槽位全空时 `SpPrintShapeArgument.params` 为空表；执行器仍调用
    // printRect/printSpace(emptyList())。packed 载体用 tag-only（parts_len=1）保这一形态，
    // 不与真实 PRINT_IMG（首 name 必选）混淆。
    let mut b = CodeBuilder::new();
    emit_shape(&mut b, "PRINT_RECT", vec![]);
    emit_shape(&mut b, "PRINT_SPACE", vec![]);
    let exec = run_program("empty-terms", b);
    let shapes = exec.host().expect("host").graphics().display_shapes();
    assert_eq!(shapes.len(), 2, "empty shape lists still dispatch host command: {shapes:?}");
    assert_eq!(shapes[0].kind, DisplayShapeKind::Rect);
    assert!(shapes[0].params.is_empty());
    assert_eq!(shapes[0].color, Some((0xC0, 0xC0, 0xC0)));
    assert_eq!(shapes[1].kind, DisplayShapeKind::Space);
    assert!(shapes[1].params.is_empty());
    assert_eq!(shapes[1].color, None);
}

fn legacy_meta(name: &str, entry: u32, end: u32) -> FuncMeta {
    FuncMeta {
        name: name.to_string(),
        entry,
        end,
        local_int: 0,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    }
}

#[test]
fn legacy_w19long_three_slot_rect_and_one_slot_space_keep_old_behavior() {
    // 旧 `Site::W19Long kind16/17` 载体（手织/历史站点）：RECT 取 a/b/c 三槽、SPACE 取 a 槽，
    // px 恒 false；runtime 生产降级已迁 packed PrintImg，但此路径必须继续可执行。
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let a = b.int_const(1);
    let b1 = b.int_const(2);
    let c = b.int_const(3);
    let w = b.int_const(4);
    b.add_stmt(OP_W19_LONG, Site::W19Long { kind: 16, a, b: b1, c });
    b.add_stmt(OP_W19_LONG, Site::W19Long { kind: 17, a: w, b: NO_EXPR, c: NO_EXPR });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(legacy_meta("MAIN", 0, end));
    let img: FlatImage = b.finish().expect("valid legacy image");
    let mut exec = KernelExec::new(img, ExecConfig::default());
    exec.set_host(HostBundle::new());
    let out = exec.call_function("MAIN", 100_000, 0);
    assert!(out.is_ok(), "legacy W19Long shapes failed: {out:?}");
    let shapes = exec.host().expect("host").graphics().display_shapes();
    assert_eq!(shapes.len(), 2, "legacy shapes must still record: {shapes:?}");
    assert_eq!(shapes[0].kind, DisplayShapeKind::Rect);
    assert_eq!(shapes[0].params, vec![(1, false), (2, false), (3, false)]);
    assert_eq!(shapes[0].color, Some((0xC0, 0xC0, 0xC0)));
    assert_eq!(shapes[1].kind, DisplayShapeKind::Space);
    assert_eq!(shapes[1].params, vec![(4, false)]);
    assert_eq!(shapes[1].color, None);
}
