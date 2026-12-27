//! rall-4：段 8 形参名缺失（stub/禁载函数）不得让整份 eager 装载被拒。
//!
//! 现象：261116 真实语料 eager 装载在
//! `function \`状态_INFO\` declared param_count 1 disagrees with params int=0 str=0` 处整体
//! 拒载。根因不在产物：product 侧对 stub/禁载函数按定义括号给 arity 而 `paramNames=[]`
//! （`tools/erbcc-rs/src/family.rs:415`），派生侧把「名字条数」当形参个数。
//!
//! 本用例钉三件事：
//! 1) 段 8 缺名（GAPPED）不再拒载，且该函数入口落 fail-closed 缺口；
//! 2) 段 8 齐全（NAMED）无缺口、桶数按名字分类；
//! 3) param-defaults（WITHDEF）逐位反序列化后与写入侧一致（int 默认 / str 默认 / 缺省）。
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusera_vm_exec::{FlatStmtSource, ParamDefault};
use rusera_vm_ir::program::{self, CodeBuilder};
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
            "rusera-rall4-{tag}-{}-{stamp}-{n}",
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

/// 三函数合成程序：GAPPED(arity 1，段 8 空) / NAMED(arity 1，名字 X) /
/// WITHDEF(arity 2，名字 A,B + param-defaults)。
fn write_program(tag: &str) -> TempDir {
    let mut b = CodeBuilder::new();
    // pc 0..2 = 三个函数的入口各一条 `_RET`（无副作用，够装载/降级用）。
    for _ in 0..3 {
        b.emit(23, -1, 0, 0, 1);
    }
    b.declare_function("GAPPED", 0, 1, 1, vec![]).unwrap();
    // 名字用 `ARG`（形参桶可解析）——纯私有名/系统变量名在 M0 要 store 绑定，会另落缺口，
    // 与本用例要钉的「段 8 缺名」不是同一件事。
    b.declare_function("NAMED", 1, 1, 1, vec!["ARG".to_string()])
        .unwrap();
    b.declare_function(
        "WITHDEF",
        2,
        2,
        2,
        vec!["ARG".to_string(), "ARGS".to_string()],
    )
    .unwrap();
    let prog = b.build(0).unwrap();

    let dir = TempDir::new(tag);
    fs::write(
        dir.path.join("program.erbc"),
        prog.encode().expect("encode"),
    )
    .unwrap();
    let meta = [
        "format-version 3",
        "engine \"test\"",
        "program-sha256 -",
        "labels 0",
        "files 0",
        "data-sections 0",
        "functions 3",
        // index defIndex "key" "name" flags argInt argStr localSize localsSize "position"
        "function 0 0 \"GAPPED\" \"GAPPED\" 0 1 0 1 1 \"t.ERB:1\"",
        "function 1 1 \"NAMED\" \"NAMED\" 0 1 0 1 1 \"t.ERB:2\"",
        "function 2 2 \"WITHDEF\" \"WITHDEF\" 0 1 1 2 2 \"t.ERB:3\"",
        "global-dims 0",
        "private-dims 0",
        "dim-config 0",
        "macros 0",
        "constants 0",
        "param-defaults 1",
        "param-default \"WITHDEF\" ( (int 5) (str \"dflt\") )",
        "end",
    ]
    .join("\n");
    fs::write(dir.path.join("program.meta"), meta).unwrap();

    // 合成程序只用内部指令（`_RET`），不建段 3 语句池 ⇒ 侧车 0 条（判据同 `ProgramImage::open`：
    // 容器无段 3 时侧车语句数必须为 0）。
    let (records, offsets) = match prog.stmts.as_ref() {
        Some(pool) => program::encode_stmt_records(pool).expect("encode stmt records"),
        None => (Vec::new(), Vec::new()),
    };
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

#[test]
fn eager_loads_with_missing_param_names_and_keeps_param_defaults() {
    let dir = write_program("param-name-gap");
    let adapted = AdaptedImage::open_eager(&dir.path)
        .expect("段 8 缺名不得让整份 eager 装载被拒（rall-4 根因修复）");

    // 1) 缺名函数入口落 fail-closed 缺口，原因点名「段 8 形参名不足」。
    let gaps = adapted.deferred_gaps();
    assert_eq!(gaps.len(), 1, "只应有 GAPPED 一个缺口，实得 {gaps:?}");
    let gap = &gaps[0];
    assert_eq!(gap.pc, 0, "缺口应落在 GAPPED 入口 pc=0");
    assert!(
        gap.what.contains("段 8") && gap.what.contains("形参名"),
        "缺口原因应点名段 8 形参名，实得 `{}`",
        gap.what
    );

    // 2) 名字齐全的函数不受影响：桶数按名字分类（各 1 个 int 形参）。
    let named = adapted
        .resolve_function("NAMED")
        .expect("NAMED 必须在函数表里");
    let f = adapted.func(named);
    assert_eq!((f.arg_int, f.arg_str), (1, 0), "NAMED 应按名字落 int 桶");
    assert_eq!(adapted.func_params(named).len(), 1);

    // 3) param-defaults 逐位反序列化：int 默认 5 / str 默认 \"dflt\"。
    let withdef = adapted
        .resolve_function("WITHDEF")
        .expect("WITHDEF 必须在函数表里");
    let defs = adapted.func_param_defaults(withdef);
    assert_eq!(defs.len(), 2, "两位形参各一条默认值，实得 {defs:?}");
    assert_eq!(
        defs[0],
        Some(ParamDefault::Int(5)),
        "第 1 位应是 int 缺省 5"
    );
    match defs[1] {
        Some(ParamDefault::Str(sid)) => {
            let units = adapted.string(sid);
            let text = String::from_utf16_lossy(units);
            assert_eq!(text, "dflt", "第 2 位应是 str 缺省 dflt");
        }
        other => panic!("第 2 位应是 str 缺省，实得 {other:?}"),
    }
}

#[test]
fn gapped_function_call_is_fail_closed_not_silent() {
    let dir = write_program("param-name-gap-call");
    let mut kernel = rusera_vm_runtime::kernel_from_dir(&dir.path).expect("eager kernel");
    // 先按 arity=1 补齐实参，确保错误面来自入口缺口而非「实参太少」。
    let err = rusera_vm_exec::KernelExec::call_with_args(
        &mut kernel,
        "GAPPED",
        &[rusera_vm_types::Value::Int(1)],
        100,
        0,
    )
    .expect_err("缺名形参函数必须 fail-closed 报错，不得静默跑");
    let text = err.to_string();
    assert!(
        text.contains("段 8") || text.contains("Unsupported") || text.contains("unsupported"),
        "错误面应点名未支持语句/缺名形参，实得 `{text}`"
    );
}
