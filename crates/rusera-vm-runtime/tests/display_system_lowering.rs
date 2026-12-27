//! W28-L1 语句降级生产臂补齐：合成 erbc（`CodeBuilder` + 临时 `program.meta`）验证
//! 本 lane 新增/修正的全部语句名在 `lower_stmt.rs` 发射正确的 exec 站点形状：
//! - W27-L2 显示族 `W19Long kind=40..52`（BAR/BARL、SETBGCOLORBYNAME、HTML_PRINT_ISLAND(_CLEAR)、
//!   PRINT_ABL 族、PRINT_PALAM、PRINT_ITEM/SHOPITEM、SET/REMOVE/CLEARBGIMAGE、PRINT_IMG）；
//! - W27-L5 系统族 `kind=53..61`（SETBGMVOLUME/SKIPLOG/FORCEKANA/UPDATECHECK/CALLTRAIN/
//!   STOPCALLTRAIN/QUIT 族）；
//! - PRINT_RECT/PRINT_SPACE 的 tag32 Shape 经 Site::PrintImg packed 侧表无损打包（三名字槽全 NO_EXPR + kind tag）；
//! - REF/REFBYNAME 别名（kind27）；
//! - RETURNF/RETURNFORM → `OP_RETURNF/OP_RETURNFORM` + `Site::Return`；
//! - CALLSHARP → `OP_CALLSHARP` + `Site::CallByName`。
//!
//! 只做静态站点/表达式形状断言（不跑 KernelExec），避免 QUIT 族副作用与宿主端口依赖。
//! 语义锚：Kotlin `core-vm/.../sem/StatementExecutor.kt`、`stmt/ArgBuilders.kt`、
//! `code/OpcodeTable.kt`；exec 载荷契约 `rusera-vm-exec/src/display.rs`、
//! `sys.rs`、`flow.rs`、`slots.rs`。
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusera_vm_exec::{
    ExprIdx, FlatStmtSource, Site, EXPR_INT, EXPR_STR, NO_EXPR, OP_CALLSHARP, OP_RETURNF,
    OP_RETURNFORM, OP_W19_LONG,
};
use rusera_vm_ir::program::{self, Arg, ArgBody, CodeBuilder, ExprNode, Stmt, StmtBody, StmtPool};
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
            "rusera-w28-l1-{tag}-{}-{stamp}-{n}",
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

fn int_idx(b: &mut CodeBuilder, v: i64) -> u32 {
    b.intern_stmt_node(int_node(v))
}

fn str_idx(b: &mut CodeBuilder, s: &str) -> u32 {
    b.intern_stmt_node(str_node(s))
}

/// 构造一条 NoFields 语句并以 marker 29（路由 `lower_stmt`）发射；`body=None` 表示无参。
fn emit_nf(b: &mut CodeBuilder, name: &str, tag: u8, body: Option<ArgBody>) -> u32 {
    let code = b.seed_stmt_string(name);
    let arg = Some(match body {
        Some(body) => Arg {
            tag,
            is_const: false,
            konst: None,
            body,
        },
        None => Arg {
            tag: 0,
            is_const: false,
            konst: None,
            body: ArgBody::Void,
        },
    });
    let s = b.add_statement(Stmt {
        tag: 1,
        line: 1,
        raw: 0,
        code,
        body: StmtBody::NoFields,
        arg,
    });
    b.emit(29, s as i32, 0, 0, 1);
    s
}

fn int_val(ad: &AdaptedImage, e: u32) -> i64 {
    assert_ne!(e, NO_EXPR, "expected int expression, got NO_EXPR");
    let rec = ad.expr(e);
    assert_eq!(
        rec.kind, EXPR_INT,
        "expected EXPR_INT, got kind {}",
        rec.kind
    );
    ad.expr_const(rec.a)
}

fn assert_str_expr(ad: &AdaptedImage, e: u32) {
    assert_ne!(e, NO_EXPR, "expected string expression, got NO_EXPR");
    assert_eq!(ad.expr(e).kind, EXPR_STR, "expected EXPR_STR");
}

fn assert_none(e: u32) {
    assert_eq!(e, NO_EXPR, "expected NO_EXPR slot, got {e}");
}

type W19Rec = (u8, u8, u32, u32, u32); // (op, kind, a, b, c)

fn find_kind(w: &[W19Rec], kind: u8) -> (u32, u32, u32) {
    let hits: Vec<&W19Rec> = w.iter().filter(|(_, k, _, _, _)| *k == kind).collect();
    assert_eq!(
        hits.len(),
        1,
        "kind {kind} expected exactly 1 site, got {}",
        hits.len()
    );
    let (_, _, a, b, c) = *hits[0];
    (a, b, c)
}

fn find_kind_all(w: &[W19Rec], kind: u8) -> Vec<(u32, u32, u32)> {
    w.iter()
        .filter(|(_, k, _, _, _)| *k == kind)
        .map(|(_, _, a, b, c)| (*a, *b, *c))
        .collect()
}

#[test]
fn all_new_arms_lower_to_expected_sites() {
    let mut b = CodeBuilder::new();

    // ===== W27-L2 显示族 kind40..52 =====
    let (i1, i2, i3) = (int_idx(&mut b, 1), int_idx(&mut b, 2), int_idx(&mut b, 3));
    emit_nf(&mut b, "BAR", 16, Some(ArgBody::U32x3([i1, i2, i3])));
    let (j1, j2, j3) = (
        int_idx(&mut b, 10),
        int_idx(&mut b, 11),
        int_idx(&mut b, 12),
    );
    emit_nf(&mut b, "BARL", 16, Some(ArgBody::U32x3([j1, j2, j3])));

    let bg = str_idx(&mut b, "BGNAME");
    emit_nf(&mut b, "SETBGCOLORBYNAME", 2, Some(ArgBody::One(bg)));

    let island = str_idx(&mut b, "ISLAND");
    emit_nf(
        &mut b,
        "HTML_PRINT_ISLAND",
        27,
        Some(ArgBody::U32x2([island, i1])),
    );
    emit_nf(&mut b, "HTML_PRINT_ISLAND_CLEAR", 0, None);

    let abl = int_idx(&mut b, 5);
    emit_nf(&mut b, "PRINT_ABL", 2, Some(ArgBody::One(abl)));
    let talent = int_idx(&mut b, 7);
    emit_nf(&mut b, "PRINT_TALENT", 2, Some(ArgBody::One(talent))); // variant1 别名
    let palam = int_idx(&mut b, 6);
    emit_nf(&mut b, "PRINT_PALAM", 2, Some(ArgBody::One(palam)));

    emit_nf(&mut b, "PRINT_ITEM", 0, None);
    emit_nf(&mut b, "PRINT_SHOPITEM", 0, None);

    let bgimg = str_idx(&mut b, "IMG");
    let depth = int_idx(&mut b, 8);
    let opacity = int_idx(&mut b, 9);
    emit_nf(
        &mut b,
        "SETBGIMAGE",
        3,
        Some(ArgBody::ExprList(vec![bgimg, depth, opacity])),
    );
    let rm = str_idx(&mut b, "RMIMG");
    emit_nf(
        &mut b,
        "REMOVEBGIMAGE",
        3,
        Some(ArgBody::ExprList(vec![rm])),
    );
    emit_nf(&mut b, "CLEARBGIMAGE", 0, None);
    let sound = str_idx(&mut b, "se.ogg");
    let repeat = int_idx(&mut b, 3);
    emit_nf(
        &mut b,
        "PLAYSOUND",
        27,
        Some(ArgBody::U32x2([sound, repeat])),
    );

    let (im1, im2, im3) = (
        str_idx(&mut b, "A"),
        str_idx(&mut b, "B"),
        str_idx(&mut b, "C"),
    );
    emit_nf(
        &mut b,
        "PRINT_IMG",
        31,
        Some(ArgBody::PrintImg {
            name: im1,
            nameb: im2,
            namem: im3,
            parts: None,
        }),
    );
    let (p0, p1) = (int_idx(&mut b, 4), int_idx(&mut b, 9));
    emit_nf(
        &mut b,
        "PRINT_IMG",
        31,
        Some(ArgBody::PrintImg {
            name: im3,
            nameb: im2,
            namem: im1,
            parts: Some(vec![(p0, 0), (p1, 1)]),
        }),
    );

    // ===== W27-L5 系统族 kind53..61 =====
    let vol = int_idx(&mut b, 1);
    emit_nf(&mut b, "SETBGMVOLUME", 2, Some(ArgBody::One(vol)));
    let skip = int_idx(&mut b, 1);
    emit_nf(&mut b, "SKIPLOG", 2, Some(ArgBody::One(skip)));
    let kana = int_idx(&mut b, 0);
    emit_nf(&mut b, "FORCEKANA", 2, Some(ArgBody::One(kana)));
    emit_nf(&mut b, "UPDATECHECK", 0, None);
    let train = int_idx(&mut b, 2);
    emit_nf(&mut b, "CALLTRAIN", 2, Some(ArgBody::One(train)));
    emit_nf(&mut b, "STOPCALLTRAIN", 0, None);
    emit_nf(&mut b, "FORCE_QUIT", 0, None);
    emit_nf(&mut b, "QUIT_AND_RESTART", 0, None);
    emit_nf(&mut b, "FORCE_QUIT_AND_RESTART", 0, None);

    // ===== PRINT_RECT/PRINT_SPACE tag32 Shape（packed Site::PrintImg，三名字槽全 NO_EXPR）=====
    let (r0, r1, r2) = (int_idx(&mut b, 1), int_idx(&mut b, 2), int_idx(&mut b, 3));
    emit_nf(
        &mut b,
        "PRINT_RECT",
        32,
        Some(ArgBody::Shape(vec![(r0, 0), (r1, 0), (r2, 0)])),
    );
    let sp = int_idx(&mut b, 5);
    emit_nf(
        &mut b,
        "PRINT_SPACE",
        32,
        Some(ArgBody::Shape(vec![(sp, 0)])),
    );

    // ===== REF / REFBYNAME 别名（kind27，exec ref_fault）=====
    emit_nf(&mut b, "REF", 11, None);
    emit_nf(&mut b, "REFBYNAME", 11, None);

    // ===== RETURNF / RETURNFORM → OP_RETURNF/OP_RETURNFORM + Site::Return =====
    let rf = int_idx(&mut b, 3);
    emit_nf(&mut b, "RETURNF", 2, Some(ArgBody::One(rf)));
    emit_nf(&mut b, "RETURNF", 0, None); // 无参 RETURNF → Return{expr:NO_EXPR}
    let rf_form = int_idx(&mut b, 4);
    emit_nf(&mut b, "RETURNFORM", 2, Some(ArgBody::One(rf_form)));

    // ===== CALLSHARP → OP_CALLSHARP + Site::CallByName（name 为方法名表达式节点）=====
    let sharp_name = str_idx(&mut b, "#SHARP_TEST");
    let sharp_arg0 = int_idx(&mut b, 41);
    let sharp_arg1 = str_idx(&mut b, "hello");
    emit_nf(
        &mut b,
        "CALLSHARP",
        21,
        Some(ArgBody::Call {
            name: sharp_name,
            args: vec![],
            params: vec![sharp_arg0, sharp_arg1],
        }),
    );

    b.emit(23, -1, 0, 0, 1); // _RET
    b.declare_function("MAIN", 0, 0, 0, vec![]).unwrap();
    let prog = b.build(0).unwrap();
    let dir = write_program("w28-l1", &prog);
    let adapted = AdaptedImage::open(&dir.path).expect("open synthetic program");
    assert!(
        adapted.deferred_gaps().is_empty(),
        "all W28-L1 arms must lower without deferred gap: {:?}",
        adapted.deferred_gaps()
    );

    // 扫描平铺站点。
    let mut w19: Vec<W19Rec> = Vec::new();
    let mut rets: Vec<(u8, u32)> = Vec::new();
    let mut sharp: Vec<Site> = Vec::new();
    let mut images: Vec<(u8, ExprIdx, ExprIdx, ExprIdx, u32, u8)> = Vec::new();
    let mut shapes: Vec<(u8, ExprIdx, ExprIdx, ExprIdx, u32, u8)> = Vec::new();
    for pc in 0..adapted.stmt_count() {
        let op = adapted.op(pc);
        match adapted.site(pc) {
            Site::W19Long { kind, a, b, c } => w19.push((op, kind, a, b, c)),
            Site::Return { expr } if op == OP_RETURNF || op == OP_RETURNFORM => {
                rets.push((op, expr))
            }
            s @ Site::CallByName { .. } if op == OP_CALLSHARP => sharp.push(s),
            Site::PrintImg {
                name,
                name_b,
                name_m,
                parts_start,
                parts_len,
            } => {
                if name == NO_EXPR && name_b == NO_EXPR && name_m == NO_EXPR {
                    shapes.push((op, name, name_b, name_m, parts_start, parts_len));
                } else {
                    images.push((op, name, name_b, name_m, parts_start, parts_len));
                }
            }
            _ => {}
        }
    }

    // 25 条 W19Long 站点：PRINT_IMG 走专用 PrintImg 站点，PRINT_RECT/PRINT_SPACE 改走同一
    // packed 侧表载体（三名字槽全 NO_EXPR 区分），不再占 kind16/17/52。
    assert_eq!(w19.len(), 25, "unexpected W19Long site count: {w19:?}");
    assert!(
        w19.iter().all(|(op, _, _, _, _)| *op == OP_W19_LONG),
        "all W19Long sites carry OP_W19_LONG"
    );

    // --- 显示族 ---
    let (a, b, c) = find_kind(&w19, 40);
    assert_eq!(int_val(&adapted, a), 1);
    assert_eq!(int_val(&adapted, b), 2);
    assert_eq!(int_val(&adapted, c), 3);
    let (a, b, c) = find_kind(&w19, 41);
    assert_eq!(int_val(&adapted, a), 10);
    assert_eq!(int_val(&adapted, b), 11);
    assert_eq!(int_val(&adapted, c), 12);

    let (a, _, _) = find_kind(&w19, 42);
    assert_str_expr(&adapted, a);

    let (a, b, c) = find_kind(&w19, 43);
    assert_str_expr(&adapted, a);
    assert_none(b);
    assert_none(c);

    let (a, b, c) = find_kind(&w19, 44);
    assert_none(a);
    assert_none(b);
    assert_none(c);

    let abl_sites = find_kind_all(&w19, 45);
    assert_eq!(
        abl_sites.len(),
        2,
        "PRINT_ABL + PRINT_TALENT both map to kind45"
    );
    let abl_vals: Vec<i64> = abl_sites
        .iter()
        .map(|(a, _, _)| int_val(&adapted, *a))
        .collect();
    assert!(
        abl_vals.contains(&5) && abl_vals.contains(&7),
        "kind45 values {abl_vals:?}"
    );

    let (a, _, _) = find_kind(&w19, 46);
    assert_eq!(int_val(&adapted, a), 6);

    for kind in [47u8, 48, 51] {
        let (a, b, c) = find_kind(&w19, kind);
        assert_none(a);
        assert_none(b);
        assert_none(c);
    }

    let (a, b, c) = find_kind(&w19, 49);
    assert_str_expr(&adapted, a);
    assert_eq!(int_val(&adapted, b), 8);
    assert_eq!(int_val(&adapted, c), 9);

    let (a, _, _) = find_kind(&w19, 50);
    assert_str_expr(&adapted, a);

    let (sa, sb, sc) = find_kind(&w19, 11);
    assert_str_expr(&adapted, sa);
    assert_eq!(
        int_val(&adapted, sb),
        3,
        "PLAYSOUND repeat argument must reach W19Long kind11"
    );
    assert_none(sc);

    assert_eq!(
        images.len(),
        2,
        "both PRINT_IMG statements must use dedicated sites"
    );
    for &(op, a, b, c, _, _) in &images {
        assert_eq!(op, OP_W19_LONG);
        assert_str_expr(&adapted, a);
        assert_str_expr(&adapted, b);
        assert_str_expr(&adapted, c);
    }
    let (_, _, _, _, s1, l1) = images[0];
    assert_eq!(l1, 0);
    assert!(adapted.w21l4_args(s1, l1).is_empty());
    let (_, _, _, _, s2, l2) = images[1];
    assert_eq!(l2, 2);
    let packed = adapted.w21l4_args(s2, l2).to_vec();
    assert_eq!(packed.len(), 2);
    assert_eq!(int_val(&adapted, packed[0] & 0x7fff_ffff), 4);
    assert_eq!(packed[0] & 0x8000_0000, 0, "first part is percent/non-px");
    assert_eq!(int_val(&adapted, packed[1] & 0x7fff_ffff), 9);
    assert_eq!(packed[1] & 0x8000_0000, 0x8000_0000, "second part is px");

    // --- 系统族 ---
    let (a, _, _) = find_kind(&w19, 53);
    assert_eq!(int_val(&adapted, a), 1);
    let (a, _, _) = find_kind(&w19, 54);
    assert_eq!(int_val(&adapted, a), 1);
    let (a, _, _) = find_kind(&w19, 55);
    assert_eq!(int_val(&adapted, a), 0);
    for kind in [56u8, 58, 59, 60, 61] {
        let (a, b, c) = find_kind(&w19, kind);
        assert_none(a);
        assert_none(b);
        assert_none(c);
    }
    let (a, _, _) = find_kind(&w19, 57);
    assert_eq!(int_val(&adapted, a), 2);

    // --- Shape 族（packed Site::PrintImg；不再降为 kind16/17 三槽）---
    assert!(
        !w19.iter().any(|(_, k, _, _, _)| *k == 16 || *k == 17),
        "PRINT_RECT/PRINT_SPACE must not use legacy W19Long 3-slot site"
    );
    assert_eq!(
        shapes.len(),
        2,
        "PRINT_RECT + PRINT_SPACE must both use packed PrintImg sites: {shapes:?}"
    );
    for &(op, _, _, _, _, _) in &shapes {
        assert_eq!(
            op, OP_W19_LONG,
            "packed shape sites reuse OP_W19_LONG dispatch chain"
        );
    }
    // RECT：Shape([(1,0),(2,0),(3,0)]) → packed = [tag(px=0, low=首项Expr), 1, 2, 3]。
    let (_, _, _, _, rs, rl) = shapes[0];
    assert_eq!(rl, 4, "RECT: 1 kind tag + 3 terms (no truncation)");
    let rpack = adapted.w21l4_args(rs, rl).to_vec();
    assert_eq!(rpack[0] & 0x8000_0000, 0, "RECT kind tag px bit must be 0");
    assert_eq!(
        int_val(&adapted, rpack[0] & 0x7fff_ffff),
        1,
        "tag low bits borrow first term expr"
    );
    let rvals: Vec<i64> = rpack[1..]
        .iter()
        .map(|&e| int_val(&adapted, e & 0x7fff_ffff))
        .collect();
    assert_eq!(
        rvals,
        vec![1, 2, 3],
        "RECT forwards all three ordered terms"
    );
    assert!(
        rpack[1..].iter().all(|&e| e & 0x8000_0000 == 0),
        "all RECT terms are non-px"
    );
    // SPACE：Shape([(5,0)]) → packed = [tag(px=1, low=首项Expr), 5]。
    let (_, _, _, _, ss, sl) = shapes[1];
    assert_eq!(sl, 2, "SPACE: 1 kind tag + 1 term");
    let spack = adapted.w21l4_args(ss, sl).to_vec();
    assert_eq!(
        spack[0] & 0x8000_0000,
        0x8000_0000,
        "SPACE kind tag px bit must be 1"
    );
    assert_eq!(
        int_val(&adapted, spack[0] & 0x7fff_ffff),
        5,
        "tag low bits borrow first term expr"
    );
    assert_eq!(int_val(&adapted, spack[1] & 0x7fff_ffff), 5);
    assert_eq!(spack[1] & 0x8000_0000, 0, "SPACE term is non-px");

    // --- REF / REFBYNAME ---
    let ref_sites = find_kind_all(&w19, 27);
    assert_eq!(ref_sites.len(), 2, "REF + REFBYNAME both map to kind27");
    for (a, b, c) in ref_sites {
        assert_none(a);
        assert_none(b);
        assert_none(c);
    }

    // --- RETURNF / RETURNFORM ---
    assert_eq!(rets.len(), 3, "two RETURNF + one RETURNFORM");
    let rf_exprs: Vec<u32> = rets
        .iter()
        .filter(|(op, _)| *op == OP_RETURNF)
        .map(|(_, e)| *e)
        .collect();
    assert_eq!(rf_exprs.len(), 2);
    assert!(rf_exprs.contains(&NO_EXPR), "bare RETURNF → NO_EXPR");
    assert!(
        rf_exprs
            .iter()
            .any(|e| *e != NO_EXPR && int_val(&adapted, *e) == 3),
        "RETURNF with value 3"
    );
    let rf_form: Vec<u32> = rets
        .iter()
        .filter(|(op, _)| *op == OP_RETURNFORM)
        .map(|(_, e)| *e)
        .collect();
    assert_eq!(rf_form.len(), 1);
    assert_eq!(int_val(&adapted, rf_form[0]), 4);

    // --- CALLSHARP ---
    assert_eq!(sharp.len(), 1, "CALLSHARP → one CallByName site");
    match &sharp[0] {
        Site::CallByName {
            name,
            spec_start,
            spec_len,
            ..
        } => {
            assert_str_expr(&adapted, *name);
            assert_eq!(*spec_len, 2, "CALLSHARP row arguments must be preserved");
            let a0 = adapted.call_arg_spec(*spec_start);
            assert!(a0.present);
            assert_eq!(int_val(&adapted, a0.expr), 41);
            let a1 = adapted.call_arg_spec(*spec_start + 1);
            assert!(a1.present);
            assert_str_expr(&adapted, a1.expr);
        }
        other => panic!("expected Site::CallByName, got {other:?}"),
    }
}
