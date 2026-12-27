//! L30-P3-3 provider-side regressions: lowering publishes `tbase` and exec
//! enforces it for named LOCAL read/write/REF without hiding dynamic privates.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusera_vm_exec::{
    CallArgSpec, CallError, ExecConfig, FlatImage, FlatStmtSource, FuncMeta, KernelExec, NamedVar,
    NamedVarLookup, NamedVarTable, ParamSlot, ParamTarget, ProgramBuilder, Site, VarRef, YieldKind,
    EXPR_REF_ARG, OP_ASSIGN, OP_CALL_TYPED, OP_RETURN, VAR_LOCAL_INT,
};
use rusera_vm_ir::program::{
    self, Arg, ArgBody, CodeBuilder, ExprNode, Program, Stmt, StmtBody, StmtPool,
};
use rusera_vm_ir::stmtidx;
use rusera_vm_ir::{LoadOptions, ProgramImage};
use rusera_vm_types::ErbError;

use crate::{
    console_event_lines, run_entry, AdaptedImage, ImageCheckReport, PrivateInitTable, VarDimsTable,
};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::SeqCst);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "rusera-local-window-{tag}-{}-{stamp}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture_meta() -> String {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/kernel-m0/erbc-out/program.meta");
    fs::read_to_string(fixture).expect("fixture program.meta")
}

fn meta_with_private_dim(name: &str, dims: &str) -> String {
    let line = format!(
        "private-dims 1\nprivate-dim \"MAIN\" \"{name}\" {} 0 0 0 0 0 0 1 0 {dims} - -",
        0
    );
    let meta = fixture_meta().replace("private-dims 0", &line);
    assert!(meta.contains(&line), "private-dims replacement missed");
    meta
}

fn meta_with_owned_private_dim(name: &str, dims: &str, owner_def_index: u32) -> String {
    let line = format!(
        "private-dims 1\nprivate-dim \"MAIN\" \"{name}\" 0 0 0 0 0 0 0 1 0 {dims} - - @{owner_def_index}"
    );
    let meta = fixture_meta().replace("private-dims 0", &line);
    assert!(meta.contains(&line), "owned private-dims replacement missed");
    meta
}

fn write_program(tag: &str, prog: &Program<'_>, meta: &str) -> TempDir {
    let dir = TempDir::new(tag);
    let bytes = prog.encode().expect("Program::encode");
    fs::write(dir.0.join("program.erbc"), bytes).unwrap();
    fs::write(dir.0.join("program.meta"), meta).unwrap();
    let pool: &StmtPool = prog.stmts.as_ref().expect("synthetic program stmt pool");
    let (records, offsets) = program::encode_stmt_records(pool).expect("stmt records");
    let mut sidecar = Vec::new();
    sidecar.extend_from_slice(stmtidx::MAGIC);
    sidecar.extend_from_slice(&2u32.to_le_bytes());
    sidecar.extend_from_slice(&(offsets.len() as u32).to_le_bytes());
    sidecar.extend_from_slice(&(records.len() as u32).to_le_bytes());
    sidecar.extend_from_slice(&stmtidx::crc32(&records).to_le_bytes());
    for off in offsets {
        sidecar.extend_from_slice(&off.to_le_bytes());
    }
    fs::write(dir.0.join("program.stmt.idx"), sidecar).unwrap();
    dir
}

fn open_variants(dir: &TempDir, options: &LoadOptions) -> (AdaptedImage, AdaptedImage) {
    let image = ProgramImage::open(
        &dir.0.join("program.erbc"),
        &dir.0.join("program.meta"),
        &dir.0.join("program.stmt.idx"),
        options,
    )
    .expect("open synthetic image");
    let eager = AdaptedImage::from_image_eager(&image).expect("eager adapt");
    let lazy = AdaptedImage::from_image(&image).expect("lazy adapt");
    (eager, lazy)
}

fn int_node(value: i64) -> ExprNode {
    ExprNode::IntLiteral {
        value,
        line: 1,
        col: 1,
    }
}

fn str_node(value: &str) -> ExprNode {
    ExprNode::StrLiteral {
        value: value.to_string(),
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

fn function_call_node(b: &mut CodeBuilder, name: &str, args: Vec<u32>) -> u32 {
    b.intern_stmt_node(ExprNode::FuncCall {
        name: name.into(),
        operand_type: 0,
        args,
        line: 1,
        col: 1,
    })
}

fn finish_program(mut b: CodeBuilder, emitted: &[(i32, u32)], slot_count: i32) -> Program<'static> {
    for &(marker, stmt) in emitted {
        b.emit(marker, stmt as i32, 0, 0, 1);
    }
    b.emit(23, -1, 0, 0, 1);
    b.declare_function("MAIN", 0, 0, slot_count, vec![])
        .unwrap();
    b.build(0).unwrap()
}

/// MAIN has static LOCAL:3 (tbase=4), two anonymous temp slots
/// (`slot_count=2`) and a two-slot dynamic private `PRIV` (frame len=8).
fn lowered_window_program() -> Program<'static> {
    let mut b = CodeBuilder::new();
    let code_assign = b.seed_stmt_string("ASSIGNMENT");
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");
    let mut emitted = Vec::new();

    let i3 = b.intern_stmt_node(int_node(3));
    let local3 = b.intern_stmt_node(var_node("LOCAL", false, vec![i3]));
    let five = b.intern_stmt_node(int_node(5));
    let s_init = b.add_statement(assign_stmt(code_assign, local3, five));
    emitted.push((29, s_init));

    let zero = b.intern_stmt_node(int_node(0));
    let priv0 = b.intern_stmt_node(var_node("PRIV", false, vec![zero]));
    let v37 = b.intern_stmt_node(int_node(37));
    let s_private = b.add_statement(assign_stmt(code_assign, priv0, v37));
    emitted.push((29, s_private));
    let priv_read = b.intern_stmt_node(var_node("PRIV", false, vec![zero]));
    let s_private_read = b.add_statement(printv_stmt(code_printv, at_v, vec![priv_read]));
    emitted.push((121, s_private_read));

    // Named write/read through the runtime builtins consume the new window.
    let local3_name = b.intern_stmt_node(str_node("LOCAL:3"));
    let v77 = b.intern_stmt_node(int_node(77));
    let setvar = function_call_node(&mut b, "SETVAR", vec![local3_name, v77]);
    let zero_dst = b.intern_stmt_node(var_node("LOCAL", false, vec![zero]));
    let s_set = b.add_statement(assign_stmt(code_assign, zero_dst, setvar));
    emitted.push((29, s_set));

    let one = b.intern_stmt_node(int_node(1));
    let get_local3 = b.intern_stmt_node(str_node("LOCAL:3"));
    let getvar = function_call_node(&mut b, "GETVAR", vec![get_local3]);
    let local1 = b.intern_stmt_node(var_node("LOCAL", false, vec![one]));
    let s_get = b.add_statement(assign_stmt(code_assign, local1, getvar));
    emitted.push((29, s_get));
    let local1_read = b.intern_stmt_node(var_node("LOCAL", false, vec![one]));
    let s_get_print = b.add_statement(printv_stmt(code_printv, at_v, vec![local1_read]));
    emitted.push((121, s_get_print));
    finish_program(b, &emitted, 2)
}

fn rejected_probe_program(write: bool) -> Program<'static> {
    let mut b = CodeBuilder::new();
    let code_assign = b.seed_stmt_string("ASSIGNMENT");
    let code_printv = b.seed_stmt_string("PRINTV");
    let at_v = b.seed_stmt_string("SP_PRINTV");
    let mut emitted = Vec::new();
    let i3 = b.intern_stmt_node(int_node(3));
    let local3 = b.intern_stmt_node(var_node("LOCAL", false, vec![i3]));
    let zero = b.intern_stmt_node(int_node(0));
    let s_init = b.add_statement(assign_stmt(code_assign, local3, zero));
    emitted.push((29, s_init));
    let out_name = b.intern_stmt_node(str_node("LOCAL:4"));
    if write {
        let v9 = b.intern_stmt_node(int_node(9));
        let call = function_call_node(&mut b, "SETVAR", vec![out_name, v9]);
        let dst = b.intern_stmt_node(var_node("LOCAL", false, vec![zero]));
        let stmt = b.add_statement(assign_stmt(code_assign, dst, call));
        emitted.push((29, stmt));
    } else {
        let call = function_call_node(&mut b, "GETVAR", vec![out_name]);
        let stmt = b.add_statement(printv_stmt(code_printv, at_v, vec![call]));
        emitted.push((121, stmt));
    }
    finish_program(b, &emitted, 2)
}

fn run_adapted(image: AdaptedImage) -> Result<Vec<String>, String> {
    let mut exec = KernelExec::new(image, ExecConfig::default());
    run_entry(&mut exec, "MAIN", 1_000_000, 1_000_000)?;
    Ok(console_event_lines(&exec.console_delta(0)))
}

fn print_texts(events: &[String]) -> Vec<String> {
    events
        .iter()
        .filter_map(|line| {
            let at = line.find("\"utf16le_hex\":\"")?;
            let rest = &line[at + "\"utf16le_hex\":\"".len()..];
            let hex = &rest[..rest.find('"')?];
            let bytes: Vec<u8> = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                .collect();
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            Some(String::from_utf16(&units).unwrap())
        })
        .collect()
}

#[test]
fn eager_lazy_publish_tbase_and_keep_temps_and_dynamic_private_isolated() {
    let prog = lowered_window_program();
    let dir = write_program("publish", &prog, &meta_with_private_dim("PRIV", "2"));
    let (eager, lazy) = open_variants(&dir, &LoadOptions::default());
    for (label, adapted) in [("eager", eager), ("lazy", lazy)] {
        assert_eq!(adapted.func_local_window(0), Some(4), "{label}: tbase");
        assert_eq!(
            FlatStmtSource::func_local_window(&adapted, 0),
            Some(4),
            "{label}: trait override"
        );
        assert_eq!(adapted.func_local_window(1), None, "{label}: missing fn");
        assert_eq!(adapted.func_local_window(99), None, "{label}: far id");
        let frame = FlatStmtSource::func(&adapted, 0);
        assert_eq!(
            frame.local_int, 8,
            "{label}: frame = tbase 4 + temps 2 + dynamic private 2"
        );
        assert!(frame.local_int > adapted.func_local_window(0).unwrap());
        let events = run_adapted(adapted).expect("windowed program executes");
        let texts = print_texts(&events);
        assert!(
            texts.iter().any(|t| t.contains("37")),
            "{label}: dynamic private readable: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.contains("77")),
            "{label}: LOCAL:3 named read/write: {texts:?}"
        );
    }
}

#[test]
fn owned_private_dim_survives_program_image_open_and_eager_lazy_adapt() {
    // L06-P3-7 磁盘链：meta 文本 -> ProgramImage::meta() -> AdaptedImage(eager/lazy)。
    // MAIN 的 functions.def_index=1，私有 PRIV 的 owner 只由 meta 的 `@1` 给出（Program 无 meta 字段）。
    let prog = lowered_window_program();
    let meta = meta_with_owned_private_dim("PRIV", "2", 1);
    let dir = write_program("owner-image", &prog, &meta);
    let image = ProgramImage::open(
        &dir.0.join("program.erbc"),
        &dir.0.join("program.meta"),
        &dir.0.join("program.stmt.idx"),
        &LoadOptions::default(),
    )
    .expect("open owned meta image");
    assert_eq!(image.meta().private_dims.len(), 1);
    assert_eq!(image.meta().private_dims[0].owner_def_index, Some(1));
    let eager = AdaptedImage::from_image_eager(&image).expect("eager adapt owned meta");
    let lazy = AdaptedImage::from_image(&image).expect("lazy adapt owned meta");
    for (label, adapted) in [("eager", eager), ("lazy", lazy)] {
        let frame = FlatStmtSource::func(&adapted, 0);
        assert_eq!(frame.local_int, 8, "{label}: frame includes owned dynamic private");
        let texts = print_texts(&run_adapted(adapted).expect("owned meta executes"));
        assert!(texts.iter().any(|t| t.contains("37")), "{label}: {texts:?}");
        assert!(texts.iter().any(|t| t.contains("77")), "{label}: {texts:?}");
    }
}

#[test]
fn lowered_named_local_rejects_tbase_but_accepts_tbase_minus_one() {
    for (label_write, write) in [("read", false), ("write", true)] {
        let prog = rejected_probe_program(write);
        let dir = write_program(label_write, &prog, &fixture_meta());
        let (eager, lazy) = open_variants(&dir, &LoadOptions::default());
        for (label, adapted) in [("eager", eager), ("lazy", lazy)] {
            assert_eq!(
                adapted.func_local_window(0),
                Some(4),
                "{label}/{label_write}"
            );
            let error =
                run_adapted(adapted).expect_err("LOCAL:4 must not alias temps/private slots");
            assert!(
                error.contains("LOCAL") && error.contains("超出数组范围"),
                "{label}/{label_write}: {error}"
            );
        }
    }
}

fn wrap_adapted(inner: FlatImage, local_windows: Vec<u32>) -> AdaptedImage {
    AdaptedImage {
        inner,
        entry_id: 0,
        entry_name: "MAIN".into(),
        mapped_bytes: 0,
        strings_bytes: 0,
        block_window_bytes: 0,
        block_blocks: 1,
        checks: ImageCheckReport::default(),
        deferred: Vec::new(),
        gap_classes: Vec::new(),
        var_dims_table: VarDimsTable::default(),
        private_init: PrivateInitTable::default(),
        local_windows,
        lazy: None,
    }
}

fn func_meta(name: &str, entry: u32, end: u32, local: u32) -> FuncMeta {
    FuncMeta {
        name: name.into(),
        entry,
        end,
        local_int: local,
        local_str: local,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    }
}

fn named_get_program() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let name = b.str_const("LOCAL:0");
    let call = b.add_func_call("GETVAR", &[name]);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: call,
        },
    );
    let zero = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });
    let end = b.stmt_count();
    b.add_func(func_meta("MAIN", 0, end, 8));
    b.finish().expect("zero-window probe image")
}

fn ref_probe_image(index: u32) -> FlatImage {
    let mut b = ProgramBuilder::new();
    let name = b.push_string("LOCAL");
    let ref_expr = b.add_expr(EXPR_REF_ARG, name, 0);
    let spec = b.add_call_arg_spec(CallArgSpec {
        expr: ref_expr,
        present: true,
    });
    b.add_stmt(
        OP_CALL_TYPED,
        Site::CallTyped {
            callee: 1,
            spec_start: spec,
            spec_len: 1,
            dst: 4,
            ret_str: false,
        },
    );
    let slot3 = b.var_expr(VarRef::LocalInt(3));
    b.add_stmt(OP_RETURN, Site::Return { expr: slot3 });
    let index_expr = b.int_const(i64::from(index));
    let rec = b.add_dyn_var_ref(VAR_LOCAL_INT, 0, &[], &[index_expr]);
    let v77 = b.int_const(77);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::DynInt(rec),
            expr: v77,
        },
    );
    let zero = b.int_const(0);
    b.add_stmt(OP_RETURN, Site::Return { expr: zero });
    b.add_func(func_meta("MAIN", 0, 2, 8));
    b.add_func(func_meta("CALLEE", 2, 4, 8));
    let formal = NamedVar {
        kind: VAR_LOCAL_INT,
        base: 0,
        len: 1,
        rank: 0,
        dims: [1, 0, 0],
        is_str: false,
    };
    b.set_func_params(
        1,
        vec![ParamSlot {
            target: ParamTarget::Var(VarRef::LocalInt(0)),
            is_str: false,
            is_ref: true,
            ref_scalar: true,
        }],
    );
    b.set_func_param_defaults(1, vec![None]);
    let mut table = NamedVarTable::new(0, 0, 0);
    table.insert_private(1, "R", NamedVarLookup::Found(formal));
    b.set_named_vars(table);
    b.finish().expect("REF probe image")
}

#[test]
fn adapted_image_override_enforces_zero_window_and_ref_bounds() {
    let zero_image = wrap_adapted(named_get_program(), vec![0]);
    assert_eq!(zero_image.func_local_window(0), Some(0));
    assert_eq!(zero_image.func_local_window(1), None);
    let mut zero_exec = KernelExec::new(zero_image, ExecConfig::default());
    let err = zero_exec
        .call_function("MAIN", 10_000, 0)
        .expect_err("Some(0) must expose no named LOCAL even with local_int=8");
    match err {
        CallError::Erb(ErbError::Code { message, .. }) => {
            let text = message.to_string();
            assert!(
                text.contains("LOCAL") && text.contains("超出数组范围"),
                "{text}"
            );
        }
        other => panic!("expected CodeEE, got {other:?}"),
    }

    let mut ok = KernelExec::new(
        wrap_adapted(ref_probe_image(3), vec![4, 4]),
        ExecConfig::default(),
    );
    let out = ok
        .call_function("MAIN", 10_000, 0)
        .expect("REF R[3] is the last named local slot (tbase-1)");
    assert!(
        matches!(
            out.kind,
            YieldKind::Returned {
                has_value: true,
                int: 77
            }
        ),
        "REF write must reach caller LOCAL:3: {:?}",
        out.kind
    );

    let mut bad = KernelExec::new(
        wrap_adapted(ref_probe_image(4), vec![4, 4]),
        ExecConfig::default(),
    );
    let err = bad
        .call_function("MAIN", 10_000, 0)
        .expect_err("REF R[4] must stop at tbase and not reach anonymous temp slot");
    match err {
        CallError::Erb(error) => {
            let text = error.display_text().to_string();
            assert!(
                text.contains("ref array index out of range"),
                "unexpected REF error: {text}"
            );
        }
        other => panic!("expected ErbError from REF bounds, got {other:?}"),
    }
}
