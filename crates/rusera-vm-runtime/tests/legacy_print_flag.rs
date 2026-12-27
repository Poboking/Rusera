//! W23-L4 定向单测（runtime 侧）：旧 code 段 `_PRINT_INT`(op24) 的换行 flag 是 bit0。
//!
//! 层归属（防误改）：op24/25/26 是**代码段**遗留打印指令，Kotlin 权威解码
//! `Vm.kt:2484-2501` 对三者均 `host.print(if ((b and FLAG_NEWLINE)!=0) text+"\n" else text)`，
//! `FLAG_NEWLINE=1`（`Vm.kt:4078-4079`）。Rust `lower_driver.rs:447/454/465` 的 `(b&1)!=0`
//! 与之一致。`0x100/0x200` 是**语句段** PRINT 后缀 flag（L=IsNewLine / W,N=IsWaitInput，
//! `stmt_print.rs:64-67`；C# `FunctionIdentifier.cs:4250-4253`），由现代语句段路径消费，
//! 不是 code 段 op24/25/26 的操作数位。真实 erbc 直方图 op24/25/26 = 0 次（PRINT 全走
//! 29..=197 STMT marker），故本测试锁定编码契约、防止把两层 flag 混改。
//!
//! 合成程序：4 条 op24，b 依次为 0 / 1 / 0x100 / 0x200；仅 bit0=1 那条产生 newline 事件。
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusera_vm_exec::{ExecConfig, KernelExec};
use rusera_vm_ir::program::{self, CodeBuilder, ExprNode};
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
            "rusera-w23-l4-printflag-{tag}-{}-{stamp}-{n}",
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
    match prog.stmts.as_ref() {
        Some(pool) => {
            let (records, offsets) =
                program::encode_stmt_records(pool).expect("encode stmt records");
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
        }
        None => {
            // 纯 code 段合成程序（无 STMT marker）：写空 v2 侧车（语句数 0）。
            let mut sidecar = Vec::new();
            sidecar.extend_from_slice(stmtidx::MAGIC);
            sidecar.extend_from_slice(&2u32.to_le_bytes());
            sidecar.extend_from_slice(&0u32.to_le_bytes()); // offsets len
            sidecar.extend_from_slice(&0u32.to_le_bytes()); // records len
            sidecar.extend_from_slice(&0u32.to_le_bytes()); // crc32(empty)
            fs::write(dir.path.join("program.stmt.idx"), &sidecar).unwrap();
        }
    }
    dir
}

fn build_program() -> program::Program<'static> {
    let mut b = CodeBuilder::new();
    let node = b.intern_expr(ExprNode::IntLiteral {
        value: 42,
        line: 1,
        col: 1,
    });
    let root = b.expr_root(node);
    // 4 条 _EVAL_INT(root -> slot0) + _PRINT_INT(slot0, b=flag)。
    for flag in [0i32, 1, 0x100, 0x200] {
        b.emit(27, root as i32, 0, 0, 1); // _EVAL_INT
        b.emit(24, 0, flag, 0, 1); // _PRINT_INT
    }
    b.emit(23, -1, 0, 0, 1); // _RET NONE
    b.declare_function("MAIN", 0, 0, 1, vec![]).unwrap();
    b.build(0).unwrap()
}

#[test]
fn legacy_print_int_newline_uses_bit0_not_statement_flags() {
    let prog = build_program();
    let dir = write_program("flag", &prog);
    let adapted = AdaptedImage::open(&dir.path).unwrap_or_else(|e| panic!("open: {e}"));
    assert!(
        adapted.deferred_gaps().is_empty(),
        "synthetic program must fully lower: {:?}",
        adapted.deferred_gaps()
    );
    let mut kernel = KernelExec::new(adapted, ExecConfig::default());
    let (ret, steps) = run_entry(&mut kernel, "MAIN", 1_000_000, 1_000_000).unwrap();
    assert_eq!(ret, 0);
    assert!(steps > 0);

    let events = console_event_lines(&kernel.console_delta(0));
    let prints = events
        .iter()
        .filter(|l| l.contains("\"kind\":\"print\""))
        .count();
    let newlines = events
        .iter()
        .filter(|l| l.contains("\"kind\":\"newline\""))
        .count();
    assert_eq!(prints, 4, "4 条 _PRINT_INT 均发射文本");
    assert_eq!(
        newlines, 1,
        "仅 b bit0=1（flag=1）补换行；0x100/0x200 属语句段 flag，code 段不读"
    );
}
