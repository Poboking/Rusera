//! W16 L1 回归：蛇版 4.981 NF 后缀输入指令（TINPUTNF/TINPUTSNF/TONEINPUTNF/
//! TONEINPUTSNF）必须并入 TINPUT 族降层臂，不得再落 `not mapped ... no-fields`。
//!
//! 语义锚：`reference/emuera-skia-4.981/CHANGELOG.md:510-514`（NF=NoFocus，参数/返回值
//! 与 T 前缀基指令相同，仅 UI 不强制滚动、不调 ApplyTextBoxChanges）；
//! `Emuera/Runtime/InputRequest.cs:51`（`NoFocus` 字段）。headless realturn-driver 复用同一
//! `Site::Input`（kind/time/def 一致），NoFocus 焦点差异属 L4 显示域。
//!
//! 夹具照 `w15_setfont_lowering.rs`：合成 v2 容器 → `AdaptedImage::open` 降层 →
//! 断言 `deferred_gaps()` 为空（降层期未映射即登记 gap）。
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusera_vm_ir::program::{self, Arg, ArgBody, CodeBuilder, Stmt, StmtBody, StmtPool};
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
            "rusera-w16-input-nf-{tag}-{}-{stamp}-{n}",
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

fn finish_program(mut b: CodeBuilder, stmts: &[u32]) -> program::Program<'static> {
    for s in stmts {
        b.emit(121, *s as i32, 0, 0, 1);
    }
    b.emit(23, -1, 0, 0, 1); // _RET
    b.declare_function("MAIN", 0, 0, 0, vec![]).unwrap();
    b.build(0).unwrap()
}

/// 构造一条 NF 输入语句（SP_TINPUTS tag=42，U32x6=[time,def,disp,msg,mouse,skip]），
/// 降层后必须无 deferred gap。
fn assert_nf_lowers(name: &str) {
    let mut b = CodeBuilder::new();
    let code = b.seed_stmt_string(name);
    let stmt = Stmt {
        tag: 1, // INSTRUCTION（NoFields）
        line: 1,
        raw: 0,
        code,
        body: StmtBody::NoFields,
        arg: Some(Arg {
            tag: 42,
            is_const: false,
            konst: None,
            // time/def 为表达式节点下标；u32::MAX = NO_EXPR（lower_stmt 短路，不查 arena）。
            body: ArgBody::U32x6([u32::MAX, u32::MAX, 0, 0, 0, 0]),
        }),
    };
    let s0 = b.add_statement(stmt);
    let prog = finish_program(b, &[s0]);
    let dir = write_program(name, &prog);
    let adapted = AdaptedImage::open(&dir.path).unwrap_or_else(|e| panic!("open {name}: {e}"));
    assert!(
        adapted.deferred_gaps().is_empty(),
        "{name} must fully lower into the TINPUT wait site, gaps: {:?}",
        adapted.deferred_gaps()
    );
}

#[test]
fn nf_input_variants_lower_without_deferred_gap() {
    for name in ["TINPUTNF", "TINPUTSNF", "TONEINPUTNF", "TONEINPUTSNF"] {
        assert_nf_lowers(name);
    }
}
