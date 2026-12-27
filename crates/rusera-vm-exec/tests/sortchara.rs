//! W28-L2 (3) SORTCHARA 用户 CHARADATA 全局角色列键定向测试。
//!
//! 验证系统变量桥未命中时，用户 `#DIM CHARADATA` 列（经 `VariableStore::define`
//! 注册进共享 store）可按名解析并排序；元素下标/升降序由 store 既有
//! `sort_characters_by_int` 承担，fixMaster 口径（MASTER 钉位、仅 TARGET/ASSI 重绑）
//! 见 test2。
//! 语义锚：Kotlin `StatementExecutor.kt:987-1005`；C# `FunctionIdentifier.cs:1465-1489`。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FlatStmtSource, FuncMeta, KernelExec, ProgramBuilder, Site,
    StepOutcome, YieldKind, EXPR_INT, EXPR_STR, NO_EXPR, OP_RETURN, OP_W19_LONG,
};
use rusera_vm_ir::program::{
    self, Arg, ArgBody, CodeBuilder, ExprNode, Stmt, StmtBody, StmtPool,
};
use rusera_vm_ir::stmtidx;
use rusera_vm_runtime::AdaptedImage;
use rusera_vm_store::Storage;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

fn meta(name: &str, entry: u32, end: u32) -> FuncMeta {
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

fn build_main<F: FnOnce(&mut ProgramBuilder)>(fill: F) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(8, 8);
    fill(&mut b);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
}

fn assert_returned(out: &Result<StepOutcome, CallError>) {
    match out {
        Ok(StepOutcome {
            kind: YieldKind::Returned { .. },
            ..
        }) => {}
        other => panic!("expected Returned, got {other:?}"),
    }
}

fn w19(kind: u8, a: u32, b: u32, c: u32) -> Site {
    Site::W19Long { kind, a, b, c }
}

/// 定义一个用户 CHARADATA 整型列（CInt2：角色位 + 1 个元素分量），返回 store def id。
fn define_user_chara_int<S: FlatStmtSource>(
    exec: &mut KernelExec<S>,
    name: &str,
    row_len: u64,
) -> u32 {
    exec.system_store_mut()
        .define_user_chara_var(name, Storage::CInt2, &[row_len as u32])
        .expect("register user CHARADATA column through the public store API")
}

#[test]
fn sortchara_user_charadata_key_ascending() {
    // 3 个角色，用户列 MYCOL[c,0] = [30,10,20]；升序后 [10,20,30]。
    let img = build_main(|b| {
        let key = b.str_const("MYCOL");
        let elem = b.int_const(0);
        let order = b.int_const(1); // 1=ASC
        b.add_stmt(OP_W19_LONG, w19(31, key, elem, order));
    });
    let mut exec = KernelExec::new(img, ExecConfig::default());
    for _ in 0..3 {
        exec.system_store_mut().add_chara_slot().unwrap();
    }
    // 显式 MASTER=-1：本用例测全量排序（fixMaster 钉位语义见 test2）。
    let master = exec.system_store_mut().def_id("MASTER").expect("MASTER def");
    exec.system_store_mut()
        .write_int_def(master, &[0], -1)
        .unwrap();
    let id = define_user_chara_int(&mut exec, "MYCOL", 1);
    let seeds = [30i64, 10, 20];
    for (c, v) in seeds.iter().enumerate() {
        exec.system_store_mut()
            .write_int_def(id, &[c as i64, 0], *v)
            .unwrap();
    }

    let out = exec.call_function("MAIN", 100_000, 0);
    assert_returned(&out);

    let store = exec.system_store_mut();
    let got: Vec<i64> = (0..3)
        .map(|c| store.read_int_def(id, &[c, 0]).unwrap())
        .collect();
    assert_eq!(got, vec![10, 20, 30], "用户 CHARADATA 键应参与排序");
}

#[test]
fn sortchara_fixmaster_pins_master_and_remaps_target() {
    // fixMaster 权威语义（C# VariableEvaluator.cs:1414-1466；Kotlin VariableStore.kt:2592-2622）：
    // MASTER 摘出排序后插回原槽位、不重定位；仅 TARGET/ASSI 按旧→新位置重绑。
    // 场景：STAIN[c,2]=[30,10,20]，MASTER=1（旧位 1，键 10）、TARGET=0（旧位 0，键 30）。
    // 升序旧序 [1(10),2(20),0(30)]；MASTER 钉 pos1 → order=[2,1,0]；
    // 行重排后 STAIN=[20,10,30]，MASTER 仍=1，TARGET 旧 0 → 新位 2。
    let img = build_main(|b| {
        let key = b.str_const("STAIN");
        let elem = b.int_const(2);
        let order = b.int_const(1);
        b.add_stmt(OP_W19_LONG, w19(31, key, elem, order));
    });
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let stain = exec.system_store_mut().def_id("STAIN").expect("STAIN def");
    let master = exec.system_store_mut().def_id("MASTER").expect("MASTER def");
    let target = exec.system_store_mut().def_id("TARGET").expect("TARGET def");
    let assi = exec.system_store_mut().def_id("ASSI").expect("ASSI def");
    for _ in 0..3 {
        exec.system_store_mut().add_chara_slot().unwrap();
    }
    let seeds = [30i64, 10, 20];
    for (c, v) in seeds.iter().enumerate() {
        exec.system_store_mut()
            .write_int_def(stain, &[c as i64, 2], *v)
            .unwrap();
    }
    exec.system_store_mut()
        .write_int_def(master, &[0], 1)
        .unwrap();
    exec.system_store_mut()
        .write_int_def(target, &[0], 0)
        .unwrap();
    exec.system_store_mut()
        .write_int_def(assi, &[0], 2)
        .unwrap();

    let out = exec.call_function("MAIN", 100_000, 0);
    assert_returned(&out);

    let store = exec.system_store_mut();
    assert_eq!(store.read_int_def(master, &[0]).unwrap(), 1, "MASTER 钉位不重定位");
    assert_eq!(store.read_int_def(target, &[0]).unwrap(), 2, "TARGET 重绑到旧位 0 的新位");
    assert_eq!(store.read_int_def(assi, &[0]).unwrap(), 0, "ASSI 重绑到旧位 2 的新位");
    let stain_after: Vec<i64> = (0..3)
        .map(|c| store.read_int_def(stain, &[c, 2]).unwrap())
        .collect();
    assert_eq!(stain_after, vec![20, 10, 30], "MASTER 槽位保持原行，其余按序填充");
}

#[test]
fn sortchara_unknown_user_key_and_non_chara_column_are_explicit_code_errors() {
    for name in ["NO_SUCH_CHARA_KEY", "FLAG"] {
        let img = build_main(|b| {
            let key = b.str_const(name);
            let elem = b.int_const(0);
            let order = b.int_const(1);
            b.add_stmt(OP_W19_LONG, w19(31, key, elem, order));
        });
        let mut exec = KernelExec::new(img, ExecConfig::default());
        let err = exec.call_function("MAIN", 100_000, 0).expect_err("invalid SORTCHARA key must fail");
        let text = match err.erb() {
            Some(rusera_vm_types::ErbError::Code { message, .. }) => message.to_string(),
            other => panic!("expected explicit CodeEE, got {other:?}"),
        };
        assert!(text.contains("SORTCHARA") && (text.contains(name) || text.contains("不是角色变量")), "{text}");
    }
}

// ---------------------------------------------------------------------------
// L35-P1-7 联合回归：真实 CodeBuilder → Program encode → runtime AdaptedImage lowering
// → exec Site::W19Long{kind31,...} → store 排序，不再手写已降级站点。
// ---------------------------------------------------------------------------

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
            "rusera-exec-w28l2-{tag}-{}-{stamp}-{n}",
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

fn int_node(v: i64) -> ExprNode {
    ExprNode::IntLiteral {
        value: v,
        line: 1,
        col: 1,
    }
}

/// 构造一条真实的 `SORTCHARA keyVar[0, elem], order` 源语句并写出 erbc 三件套。
/// `ArgBody::SortChara{key,order}` 的 `key` 必须是语句池里的直接 VarRef 节点；
/// runtime `lower_stmt.rs` 从其名字与 `indices[1]` 生成 `Site::W19Long{kind31,a,b,c}`。
fn write_lowered_sortchara(tag: &str, key_name: &str, elem: i64, order: u8) -> TempDir {
    let mut b = CodeBuilder::new();
    let idx0 = b.intern_stmt_node(int_node(0));
    let idx_elem = b.intern_stmt_node(int_node(elem));
    let key = b.intern_stmt_node(ExprNode::VarRef {
        name: key_name.to_string(),
        sub_key: None,
        operand_type: 0,
        is_no_arg: false,
        is_const: false,
        indices: vec![idx0, idx_elem],
        line: 1,
        col: 1,
    });
    let code = b.seed_stmt_string("SORTCHARA");
    let stmt = b.add_statement(Stmt {
        tag: 1,
        line: 1,
        raw: 0,
        code,
        body: StmtBody::NoFields,
        arg: Some(Arg {
            tag: 38,
            is_const: false,
            konst: None,
            body: ArgBody::SortChara { key, order },
        }),
    });
    b.emit(29, stmt as i32, 0, 0, 1); // marker29 → lower_stmt
    b.emit(23, -1, 0, 0, 1); // _RET
    b.declare_function("MAIN", 0, 0, 0, vec![]).unwrap();
    let prog = b.build(0).unwrap();

    let dir = TempDir::new(tag);
    fs::write(dir.path.join("program.erbc"), prog.encode().expect("encode synthetic program"))
        .unwrap();
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/kernel-m0/erbc-out/program.meta");
    fs::write(dir.path.join("program.meta"), fs::read(fixture).expect("fixture meta")).unwrap();
    let pool: &StmtPool = prog.stmts.as_ref().expect("synthetic program has stmt pool");
    let (records, offsets) = program::encode_stmt_records(pool).expect("encode stmt records");
    let mut sidecar = Vec::new();
    sidecar.extend_from_slice(stmtidx::MAGIC);
    sidecar.extend_from_slice(&2u32.to_le_bytes());
    sidecar.extend_from_slice(&(offsets.len() as u32).to_le_bytes());
    sidecar.extend_from_slice(&(records.len() as u32).to_le_bytes());
    sidecar.extend_from_slice(&stmtidx::crc32(&records).to_le_bytes());
    for off in &offsets {
        sidecar.extend_from_slice(&off.to_le_bytes());
    }
    fs::write(dir.path.join("program.stmt.idx"), &sidecar).unwrap();
    dir
}

/// 打开真实 runtime 适配产物，断言降级后的 W19Long kind31 三槽形状，并返回可执行镜像。
fn lowered_sortchara_image(tag: &str, key_name: &str, elem: i64, order: u8) -> AdaptedImage {
    let dir = write_lowered_sortchara(tag, key_name, elem, order);
    let adapted = AdaptedImage::open(&dir.path).expect("runtime must lower synthetic SORTCHARA");
    assert!(
        adapted.deferred_gaps().is_empty(),
        "SORTCHARA must not degrade into deferred gaps: {:?}",
        adapted.deferred_gaps()
    );
    let mut kinds = Vec::new();
    for pc in 0..adapted.stmt_count() {
        if let Site::W19Long { kind, a, b, c } = adapted.site(pc) {
            if kind == 31 {
                assert_eq!(adapted.op(pc), OP_W19_LONG);
                let key_rec = adapted.expr(a);
                assert_eq!(key_rec.kind, EXPR_STR, "kind31 a must be key-name string expression");
                let elem_rec = adapted.expr(b);
                assert_eq!(elem_rec.kind, EXPR_INT, "kind31 b must be fixed component expression");
                assert_eq!(adapted.expr_const(elem_rec.a), elem);
                let order_rec = adapted.expr(c);
                assert_eq!(order_rec.kind, EXPR_INT, "kind31 c must be order expression");
                assert_eq!(adapted.expr_const(order_rec.a), order as i64);
                kinds.push((pc, kind));
            }
        }
    }
    assert_eq!(kinds.len(), 1, "expected exactly one lowered SORTCHARA site, got {kinds:?}");
    adapted
}

#[test]
fn sortchara_runtime_lowering_user_charadata_key_remaps_target_and_assi() {
    let adapted = lowered_sortchara_image("fixmaster", "MYCOL", 0, 1);
    let mut exec = KernelExec::new(adapted, ExecConfig::default());
    let id = define_user_chara_int(&mut exec, "MYCOL", 1);
    for _ in 0..3 {
        exec.system_store_mut().add_chara_slot().unwrap();
    }
    let master = exec.system_store_mut().def_id("MASTER").expect("MASTER def");
    let target = exec.system_store_mut().def_id("TARGET").expect("TARGET def");
    let assi = exec.system_store_mut().def_id("ASSI").expect("ASSI def");
    for (c, v) in [30i64, 10, 20].iter().enumerate() {
        exec.system_store_mut()
            .write_int_def(id, &[c as i64, 0], *v)
            .unwrap();
    }
    exec.system_store_mut().write_int_def(master, &[0], 1).unwrap();
    exec.system_store_mut().write_int_def(target, &[0], 0).unwrap();
    exec.system_store_mut().write_int_def(assi, &[0], 2).unwrap();

    let out = exec.call_function("MAIN", 100_000, 0);
    assert_returned(&out);
    let store = exec.system_store_mut();
    let got: Vec<i64> = (0..3)
        .map(|c| store.read_int_def(id, &[c, 0]).unwrap())
        .collect();
    assert_eq!(got, vec![20, 10, 30], "runtime lowered user CHARADATA key must drive real sort");
    assert_eq!(store.read_int_def(master, &[0]).unwrap(), 1, "MASTER pinned");
    assert_eq!(store.read_int_def(target, &[0]).unwrap(), 2, "TARGET remapped 0→2");
    assert_eq!(store.read_int_def(assi, &[0]).unwrap(), 0, "ASSI remapped 2→0");
}

#[test]
fn sortchara_runtime_lowering_unknown_key_is_explicit_code_error() {
    let adapted = lowered_sortchara_image("badkey", "NO_SUCH_CHARA_KEY", 0, 1);
    let mut exec = KernelExec::new(adapted, ExecConfig::default());
    let err = exec
        .call_function("MAIN", 100_000, 0)
        .expect_err("runtime-lowered unknown key must fail explicitly in exec");
    let text = match err.erb() {
        Some(rusera_vm_types::ErbError::Code { message, .. }) => message.to_string(),
        other => panic!("expected explicit CodeEE, got {other:?}"),
    };
    assert!(text.contains("SORTCHARA") && text.contains("NO_SUCH_CHARA_KEY"), "{text}");
}
