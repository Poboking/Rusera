//! W19-L2 定向单测：TWAIT(198) / AWAIT(11) runtime 降级。
//!
//! 合成 v2 容器 → `AdaptedImage::open`（lazy）/ `open_eager`（eager）→ 断言：
//! 1. 降层期无 deferred gap（静态 gap 209→0 的合成侧证据；真实语料由 m1_coverage 复核）；
//! 2. eager 镜像里 TWAIT/AWAIT 分别落到 `OP_TWAIT`/`OP_AWAIT`（PendingSite→Site 双映射臂）。
//!
//! 语义锚：C# `FunctionIdentifier.cs:808-824`（TWAIT）、`FunctionIdentifier.cs:2581-2606`（AWAIT）；
//! Kotlin `StatementExecutor.kt:727-764`、`StatementExecutor.kt:1236-1259`。
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusera_vm_exec::{FlatStmtSource, OP_AWAIT, OP_TWAIT};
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
            "rusera-w19-l2-{tag}-{}-{stamp}-{n}",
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

fn nofields(code: u32, tag: u8, body: ArgBody) -> Stmt {
    Stmt {
        tag: 1, // INSTRUCTION（NoFields）
        line: 1,
        raw: 0,
        code,
        body: StmtBody::NoFields,
        arg: Some(Arg {
            tag,
            is_const: false,
            konst: None,
            body,
        }),
    }
}

/// TWAIT：tag 40（SP_SWAP_CHARA），U32x2([time, form])；合成夹具用 NONE_REF 短路。
fn twait_stmt(b: &mut CodeBuilder) -> Stmt {
    let code = b.seed_stmt_string("TWAIT");
    nofields(code, 40, ArgBody::U32x2([u32::MAX, u32::MAX]))
}

/// AWAIT：tag 2（EXPRESSION_NULLABLE），One(NONE_REF)=缺省。
fn await_stmt(b: &mut CodeBuilder) -> Stmt {
    let code = b.seed_stmt_string("AWAIT");
    nofields(code, 2, ArgBody::One(u32::MAX))
}

#[test]
fn twait_await_lower_without_deferred_gap_lazy_and_eager() {
    let mut b = CodeBuilder::new();
    let twait = twait_stmt(&mut b);
    let s_twait = b.add_statement(twait);
    let await_stmt = await_stmt(&mut b);
    let s_await = b.add_statement(await_stmt);
    let prog = finish_program(b, &[s_twait, s_await]);
    let dir = write_program("twait-await", &prog);

    // lazy 路径（lower_driver 之外的 lazy.rs 映射臂）：无 deferred gap。
    let lazy = AdaptedImage::open(&dir.path).expect("open lazy");
    assert!(
        lazy.deferred_gaps().is_empty(),
        "TWAIT/AWAIT must fully lower (lazy), gaps: {:?}",
        lazy.deferred_gaps()
    );

    // eager 路径（lower_driver.rs 映射臂）：无 gap，且 OP 码正确落位。
    let eager = AdaptedImage::open_eager(&dir.path).expect("open eager");
    assert!(
        eager.deferred_gaps().is_empty(),
        "TWAIT/AWAIT must fully lower (eager), gaps: {:?}",
        eager.deferred_gaps()
    );
    assert_eq!(eager.op(0), OP_TWAIT, "first lowered stmt must be OP_TWAIT");
    assert_eq!(
        eager.op(1),
        OP_AWAIT,
        "second lowered stmt must be OP_AWAIT"
    );
}

#[test]
fn twait_await_separately_lower_without_gap() {
    for name in ["twait", "await"] {
        let mut b = CodeBuilder::new();
        let s = if name == "twait" {
            let stmt = twait_stmt(&mut b);
            b.add_statement(stmt)
        } else {
            let stmt = await_stmt(&mut b);
            b.add_statement(stmt)
        };
        let prog = finish_program(b, &[s]);
        let dir = write_program(name, &prog);
        let img =
            AdaptedImage::open_eager(&dir.path).unwrap_or_else(|e| panic!("open {name}: {e}"));
        assert!(
            img.deferred_gaps().is_empty(),
            "{name} gaps: {:?}",
            img.deferred_gaps()
        );
    }
}
