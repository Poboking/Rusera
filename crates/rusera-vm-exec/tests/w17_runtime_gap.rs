//! W17-L4 continue-on-gap 合成端到端（exec 运行期）：
//! 构造含未映射 `OP_GAP` 哨兵语句的 MAIN：
//! - 开关开启（`ExecConfig.continue_on_gap=true`）：不 Fault，跳过哨兵继续执行，
//!   `KernelExec::gap_hits` 记录 pc / erbc_pc / 来源 / 消息 / 中性分类（语句位）；
//! - 开关关闭（默认 fail-closed）：仍报 `UnsupportedStatement`，且不产生 gap_hits。
//!
//! 锚：契约 `docs/agent/CONTRACT-RUST-KERNEL-W17.md` §3.1；
//! exec `src/vm.rs`（`ExecConfig` / `GapHit` / `record_gap_hit` / 两个执行循环拦截）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, GapNeutral, GapSource, KernelExec, OP_ASSIGN, OP_GAP, OP_RETURN,
    ProgramBuilder, Site, VarRef, YieldKind,
};
use rusera_vm_types::{ErbError, ExecErrorKind};

fn meta(name: &str, entry: u32, end: u32) -> rusera_vm_exec::FuncMeta {
    rusera_vm_exec::FuncMeta {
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

fn returned_int(out: &rusera_vm_exec::StepOutcome) -> i64 {
    match out.kind {
        YieldKind::Returned { has_value: true, int, .. } => int,
        ref k => panic!("expected Returned, got {k:?}"),
    }
}

/// MAIN 语句布局：GAP, G0=42, GAP, RETURN G0（两条哨兵夹一条赋值）。
fn build_image() -> rusera_vm_exec::FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let entry = b.stmt_count();

    b.add_stmt(OP_GAP, Site::None); // pc=entry：未映射语句位

    let forty_two = b.int_const(42);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(0), expr: forty_two });

    b.add_stmt(OP_GAP, Site::None); // pc=entry+2：第二条哨兵

    let g0 = b.var_expr(VarRef::GlobalInt(0));
    b.add_stmt(OP_RETURN, Site::Return { expr: g0 });

    let end = b.stmt_count();
    b.add_func(meta("MAIN", entry, end));
    b.finish().expect("valid synthetic image")
}

#[test]
fn w17_gap_continue_on_gap_skips_and_records_hits() {
    let img = build_image();
    let cfg = ExecConfig { continue_on_gap: true, ..ExecConfig::default() };
    let mut exec = KernelExec::new(img, cfg);

    let out = exec.call_function("MAIN", 10_000, 0).expect("continue-on-gap runs MAIN");
    assert_eq!(returned_int(&out), 42, "跳过两条 GAP 后赋值/返回仍执行");

    let hits = exec.gap_hits();
    assert_eq!(hits.len(), 2, "两条 OP_GAP 各记一次");
    let entry = 0u32; // MAIN 入口即第一条语句
    assert_eq!(hits[0].pc, entry);
    assert_eq!(hits[1].pc, entry + 2);
    for h in hits {
        assert_eq!(h.neutral, GapNeutral::Statement, "裸 OP_GAP 哨兵按语句位记账");
        assert_eq!(h.source, GapSource::OpGap);
        assert_eq!(h.erbc_pc, None, "手工镜像无 erbc pc 映射");
        assert!(!h.message.is_empty(), "必须带可读消息");
    }

    // clear 后窗口清空（跨调用重置观察）。
    exec.clear_gap_hits();
    assert!(exec.gap_hits().is_empty());
}

#[test]
fn w17_gap_default_fail_closed_still_unsupported_and_no_hits() {
    let img = build_image();
    // 默认配置 continue_on_gap=false（fail-closed）。
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let err = exec
        .call_function("MAIN", 10_000, 0)
        .expect_err("默认关闭时遇到 OP_GAP 必须 Fault");

    match err {
        CallError::Erb(ErbError::Exec { kind, message, .. }) => {
            assert_eq!(kind, ExecErrorKind::UnsupportedStatement);
            let msg = message.to_string();
            assert!(msg.contains("255") || msg.contains("unmapped"), "msg={msg}");
        }
        other => panic!("expected Exec UnsupportedStatement, got {other:?}"),
    }
    assert!(exec.gap_hits().is_empty(), "关闭时不得记账");
}

#[test]
fn w17_gap_runtime_toggle_switches_behavior() {
    // 运行期打开开关 → 成功并记账。
    let mut exec_on = KernelExec::new(build_image(), ExecConfig::default());
    exec_on.set_continue_on_gap(true);
    let out = exec_on.call_function("MAIN", 10_000, 0).expect("toggle on");
    assert_eq!(returned_int(&out), 42);
    assert_eq!(exec_on.gap_hits().len(), 2);

    // 显式关闭（默认即关）→ fail-closed。
    let mut exec_off = KernelExec::new(build_image(), ExecConfig::default());
    exec_off.set_continue_on_gap(false);
    assert!(exec_off.call_function("MAIN", 10_000, 0).is_err(), "toggle off 应 fail-closed");
    assert!(exec_off.gap_hits().is_empty());
}
