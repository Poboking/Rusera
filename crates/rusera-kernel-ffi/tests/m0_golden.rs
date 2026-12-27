#![cfg(feature = "c-abi")]
//! `tests/m0_golden.rs` — M0 对拍样例的驱动侧单测（CONTRACT-RUST-KERNEL §4.4 M0-2/3/4/8）。
//!
//! 真实 erbc.v1 夹具在仓库里（Kotlin erbcc 编译 → `fixtures/kernel-m0/erbc-out{,-big}/`），
//! 对应 JVM golden 在 `fixtures/kernel-golden/{m0,m0-big}/`；FFI `LoadArtifact` 自 K0
//! 起按 `ERBC` 魔数走 `ProgramImage::open → AdaptedImage::from_image`。因此：
//!   - `driver_roundtrip_*`：用 ProgramBuilder 造 ERIM 夹具，真跑 `examples/m0_driver` 二进制，
//!     检查 `--max-instr-per-call` 预算续跑、events.jsonl 的 seq 连续与 state.json 四键；
//!   - `golden_fixture_*`：真跑 m0_driver 覆盖真实 erbc.v1（小/大夹具，budget=7 续跑），
//!     再与 golden 逐字节比对（compare_golden.py）。
//!   - V1 口径：夹具 / golden / 驱动缺失或装载失败一律 **panic（硬失败）**，绝不 SKIP 假绿；
//!     `m0_driver` 未预先构建时由本测试自动 `cargo build --offline --example m0_driver`。
//!   - `driver_skips_when_fixture_missing` 仍钉住 `examples/m0_driver` CLI 现有的「缺夹具
//!     → exit 0 + `SKIP:`」行为（M0-8 旧条件项）；该 example 不在本 lane 写面，
//!     改成非零退出由组长接线（见交付 TODO）。

use std::path::PathBuf;
use std::process::Command;

use rusera_vm_exec::{FuncMeta, ProgramBuilder, Site, VarRef, OP_ASSIGN, OP_PRINTV, OP_RETURN};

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

/// 找到 `examples/m0_driver` 编译产物（`<profile>/examples/m0_driver[.exe]`）；
/// 不存在就用 cargo 现场构建，构建失败或产物仍缺失直接 panic（不 SKIP）。
fn driver_path() -> PathBuf {
    if let Ok(p) = std::env::var("M0_DRIVER") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return pb;
        }
        panic!(
            "M0_DRIVER env var points to a missing file: {}",
            pb.display()
        );
    }
    let exe = std::env::current_exe().expect("current_exe");
    let profile_dir = exe
        .parent()
        .and_then(|p| p.parent())
        .expect(".../<profile>/deps/<test>.exe → <profile>");
    let name = if cfg!(windows) {
        "m0_driver.exe"
    } else {
        "m0_driver"
    };
    let cand = profile_dir.join("examples").join(name);
    if cand.is_file() {
        return cand;
    }
    // `cargo test --test m0_golden` 只编译测试目标，不保证产出 examples；现场补建。
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let out = Command::new(&cargo)
        .args([
            "build",
            "--offline",
            "-p",
            "rusera-kernel-ffi",
            "--example",
            "m0_driver",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap_or_else(|e| panic!("failed to spawn {cargo} to build m0_driver: {e}"));
    assert!(
        out.status.success(),
        "building m0_driver example failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if cand.is_file() {
        return cand;
    }
    // 兜底：若测试进程的 target dir 布局与默认不同，按 CARGO_TARGET_DIR 再找。
    if let Ok(td) = std::env::var("CARGO_TARGET_DIR") {
        let alt = PathBuf::from(td).join("debug").join("examples").join(name);
        if alt.is_file() {
            return alt;
        }
    }
    panic!(
        "m0_driver example binary still missing after cargo build: {}",
        cand.display()
    );
}

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "rusera-m0-golden-{}-{}-{}",
        std::process::id(),
        tag,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&d).expect("create tmp dir");
    d
}

fn build_print_return() -> ProgramBuilder {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let v3 = b.int_const(3);
    let v7 = b.int_const(7);
    let g = b.var_expr(VarRef::GlobalInt(0));
    b.add_func(meta("MAIN", 0, 5));
    b.add_stmt(
        OP_PRINTV,
        Site::PrintValue {
            expr: v3,
            newline: true,
            wait: false,
        },
    );
    b.add_stmt(
        OP_PRINTV,
        Site::PrintValue {
            expr: v7,
            newline: false,
            wait: false,
        },
    );
    // 3 条赋值让预算 2 时也至少要续跑 2 次
    let c1 = b.int_const(1);
    let add = b.binary(rusera_vm_exec::EXPR_ADD, g, c1);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: add,
        },
    );
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: add,
        },
    );
    // return 42（直接常量，返回值种类 Int）
    let v42 = b.int_const(42);
    b.add_stmt(OP_RETURN, Site::Return { expr: v42 });
    b
}

/// 解析 events.jsonl 的 seq 序列，断言 0,1,2,… 连续。
fn assert_seq_contiguous(jsonl: &str, tag: &str) -> usize {
    let mut expect = 0u64;
    let mut n = 0usize;
    for line in jsonl.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let seq_key = format!("\"seq\":{}", expect);
        assert!(
            line.starts_with(&format!("{{{seq_key},")),
            "{tag}: line #{n} should start with {seq_key}: {line}"
        );
        assert!(
            line.contains("\"kind\":\"print\"") || line.contains("\"kind\":\"newline\""),
            "{tag}: bad kind: {line}"
        );
        expect += 1;
        n += 1;
    }
    n
}

#[test]
fn driver_skips_when_fixture_missing() {
    let drv = driver_path();
    let d = tmp_dir("skip");
    let missing = d.join("does-not-exist");
    let out = Command::new(&drv)
        .args(["--fixture", missing.to_str().unwrap(), "--smoke-only"])
        .output()
        .expect("spawn m0_driver");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "skip mode should exit 0; stdout={stdout:?} stderr={:?}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout.contains("SKIP:"),
        "stdout should mention SKIP: {stdout:?}"
    );
}

#[test]
fn driver_roundtrip_erim_fixture_with_budget_2() {
    let drv = driver_path();
    let d = tmp_dir("roundtrip");
    let fixture = d.join("erbc-out");
    std::fs::create_dir_all(&fixture).unwrap();
    let b = build_print_return();
    std::fs::write(
        fixture.join("program.erbc"),
        b.encode().expect("encode image"),
    )
    .unwrap();
    // meta / stmt.idx 本 lane 的 ERIM 装载不读，但路径要存在（env 传三路径）
    std::fs::write(fixture.join("program.meta"), b"").unwrap();
    std::fs::write(fixture.join("program.stmt.idx"), b"").unwrap();
    let out_dir = d.join("out");

    let out = Command::new(&drv)
        .args([
            "--fixture",
            fixture.to_str().unwrap(),
            "--out",
            out_dir.to_str().unwrap(),
            "--max-instr-per-call",
            "2",
        ])
        .output()
        .expect("spawn m0_driver");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "driver failed: stdout={stdout:?} stderr={stderr:?}"
    );
    assert!(
        stdout.contains("FINAL"),
        "stdout should contain FINAL stats line: {stdout:?}"
    );
    assert!(
        stdout.contains("DONE return_int=42"),
        "stdout should show return 42: {stdout:?}"
    );

    // events.jsonl：seq 0,1,2,… 连续，至少有一条 print
    let events = std::fs::read_to_string(out_dir.join("events.jsonl")).expect("read events");
    let n = assert_seq_contiguous(&events, "events");
    assert!(n >= 1, "expected at least one console event, got {n}");

    // state.json：四键、return_int=42
    let state = std::fs::read_to_string(out_dir.join("state.json")).expect("read state");
    assert_eq!(
        state, "{\"return_int\":42,\"rng_state_hex\":\"\",\"pc\":0,\"call_depth\":0}",
        "state.json schema mismatch"
    );
}

#[test]
fn golden_fixture_compare_real_erbc_with_driver() {
    // 夹具 + golden 本就在仓库里（V1：缺失 = 硬失败，不 SKIP）。
    //   <workspace-android>/fixtures/kernel-m0/erbc-out{,-big}/program.erbc
    //   <workspace-android>/fixtures/kernel-golden/{m0,m0-big}/{events,state}.json*
    let rusera_android = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("crates/<pkg> → workspace-android")
        .to_path_buf();
    let fixtures = rusera_android.join("fixtures");
    let compare = rusera_android
        .join("tools")
        .join("kernel-oracle")
        .join("compare_golden.py");
    assert!(
        compare.is_file(),
        "compare_golden.py missing: {}",
        compare.display()
    );
    let drv = driver_path();

    for (fixture, golden, expected_return) in [
        ("erbc-out", "m0", 40i64),
        ("erbc-out-big", "m0-big", 285i64),
    ] {
        let fixture_dir = fixtures.join("kernel-m0").join(fixture);
        let erbc_out = fixture_dir.join("program.erbc");
        let golden_dir = fixtures.join("kernel-golden").join(golden);
        assert!(
            erbc_out.is_file(),
            "oracle erbc.v1 fixture missing (must be committed): {}",
            erbc_out.display()
        );
        assert!(
            golden_dir.join("events.jsonl").is_file() && golden_dir.join("state.json").is_file(),
            "golden missing for {fixture}: {}",
            golden_dir.display()
        );
        let d = tmp_dir(&format!("golden-{golden}"));
        let out_dir = d.join("actual");
        let out = Command::new(&drv)
            .args([
                "--fixture",
                fixture_dir.to_str().unwrap(),
                "--out",
                out_dir.to_str().unwrap(),
                "--max-instr-per-call",
                "7",
            ])
            .output()
            .expect("spawn m0_driver");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "{golden}: m0_driver failed on real erbc.v1 fixture: stdout={stdout:?} stderr={stderr:?}"
        );
        assert!(
            stdout.contains(&format!("DONE return_int={expected_return}")),
            "{golden}: driver must report return_int={expected_return}; stdout={stdout:?}"
        );
        let py = Command::new("python")
            .args([
                "-X",
                "utf8",
                compare.to_str().unwrap(),
                "--golden",
                golden_dir.to_str().unwrap(),
                "--actual",
                out_dir.to_str().unwrap(),
                "--ignore-executed-counts",
            ])
            .output()
            .expect("spawn python compare_golden");
        assert!(
            py.status.success(),
            "{golden}: golden compare failed: {}{}",
            String::from_utf8_lossy(&py.stdout),
            String::from_utf8_lossy(&py.stderr)
        );
    }
}
