//! W19-L3 P0-5 runtime 降级端到端：合成 `_CALL`（op22）bit31（TRYCALL 族）。
//!
//! 验证 eager 降级路径（`AdaptedImage::open` → `lower_program_inner` → `Lower::_CALL`）：
//! 1. flags=0x80000000（bit31）→ 发射 `Site::CallTypedTry { is_try: true }`，无 deferred gap；
//!    运行期 MAIN 调有效 CALLEE 正常返回（bit31 对已解析静态目标惰性）。
//! 2. flags=0（非 try）→ 仍发射普通 `Site::CallTyped`（回归：未误伤普通 `_CALL`）。
//!
//! 语义锚：
//! - Kotlin `core-vm/.../code/Vm.kt:2179-2201`（静态 `_CALL` 不读 bit31）、
//!   `ErbProgramCompiler.kt:2158-2164`（已解析目标 TRY 位运行期惰性）。
//! - C# `reference/emuera-cs/.../FunctionIdentifier.cs:3489-3620`（isTry + null callee 吞掉）。
//! - 降级实现：`rusera-vm-runtime/src/lower_driver.rs` `_CALL` 分支（W19-L3 旗标解析/发射）。
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusera_vm_exec::{ExecConfig, FlatStmtSource, KernelExec, Site, NO_DST};
use rusera_vm_ir::program::{self, Arg, ArgBody, CodeBuilder, Stmt, StmtBody};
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
            "rusera-w19-l3-call-{tag}-{}-{stamp}-{n}",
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

    let pool: &program::StmtPool = prog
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

/// 构造 MAIN(fn0) 调 CALLEE(fn1) 的最小程序；`flags` 透传 op22 的 b 字段。
fn build_call_program(flags: i32) -> program::Program<'static> {
    let mut b = CodeBuilder::new();
    // 保证 stmt 池存在（AdaptedImage::open 读 stmt.idx sidecar），但不发射 op121。
    let code = b.seed_stmt_string("_RET");
    let _dummy = b.add_statement(Stmt {
        tag: 1,
        line: 1,
        raw: 0,
        code,
        body: StmtBody::NoFields,
        arg: Some(Arg {
            tag: 0,
            is_const: false,
            konst: None,
            body: ArgBody::Void,
        }),
    });
    // MAIN：_CALL a=1 b=flags|argc=0 c=-1(NO_DST)；_RET。
    b.emit(22, 1, flags, -1, 1);
    b.emit(23, -1, 0, 0, 1);
    b.declare_function("MAIN", 0, 0, 0, vec![]).unwrap();
    // CALLEE(fn1)：_RET 0。
    b.declare_function("CALLEE", b.here(), 0, 0, vec![])
        .unwrap();
    b.emit(23, -1, 0, 0, 1);
    b.build(0).unwrap()
}

fn find_call_site(adapted: &AdaptedImage) -> Option<Site> {
    for i in 0..adapted.stmt_count() {
        if let s @ (Site::CallTyped { .. } | Site::CallTypedTry { .. }) = adapted.site(i) {
            return Some(s);
        }
    }
    None
}

#[test]
fn call_bit31_lowers_to_try_site_and_runs() {
    let prog = build_call_program(0x8000_0000u32 as i32);
    let dir = write_program("try", &prog);
    let adapted = AdaptedImage::open(&dir.path).unwrap_or_else(|e| panic!("open: {e}"));
    assert!(
        adapted.deferred_gaps().is_empty(),
        "bit31 _CALL must fully lower, gaps: {:?}",
        adapted.deferred_gaps()
    );
    match find_call_site(&adapted) {
        Some(Site::CallTypedTry {
            callee,
            is_try,
            dst,
            ..
        }) => {
            assert_eq!(callee, 1);
            assert!(is_try, "bit31 必须映射为 try 标志");
            assert_eq!(dst, NO_DST, "c=-1 → NO_DST");
        }
        other => panic!("expected CallTypedTry, got {other:?}"),
    }

    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let (ret, _steps) =
        run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000).unwrap_or_else(|e| panic!("run: {e}"));
    assert_eq!(ret, 0, "有效被调正常返回，TRY 位惰性不影响已解析目标");
}

#[test]
fn call_without_bit31_lowers_to_plain_site() {
    let prog = build_call_program(0);
    let dir = write_program("plain", &prog);
    let adapted = AdaptedImage::open(&dir.path).unwrap_or_else(|e| panic!("open: {e}"));
    assert!(
        adapted.deferred_gaps().is_empty(),
        "plain _CALL must fully lower, gaps: {:?}",
        adapted.deferred_gaps()
    );
    match find_call_site(&adapted) {
        Some(Site::CallTyped { callee, .. }) => assert_eq!(callee, 1),
        other => panic!("expected plain CallTyped, got {other:?}"),
    }
}
