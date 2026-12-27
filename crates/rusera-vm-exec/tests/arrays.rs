//! W19-L4 P0-4 数组语句族 + P0-7 长尾合并站点的 exec 定向单测。
//!
//! 语义锚（只读参考）：
//! - ARRAYREMOVE：C# `Process.cs:1661-1677`；Kotlin `StatementExecutor.kt:2574-2606`。
//! - ARRAYSHIFT：C# `Process.cs:1614-1660`；Kotlin `StatementExecutor.kt:2494-2571`。
//! - ARRAYSORT：C# `Process.cs:1678-1710`；Kotlin `StatementExecutor.kt:2609-2660`。
//! - SWAP：C# `Process.cs:1371-1395`；Kotlin `StatementExecutor.kt:2177-2193`。
//! - ARRAYCOPY：C# `Process.cs:1711-1772`；Kotlin `StatementExecutor.kt:2668-2728`。
//!
//! 合成 FlatImage：先用 OP_ASSIGN 给全局槽播种，再跑目标语句，最后读槽断言。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, NamedVarTable, ProgramBuilder, Site,
    StepOutcome, VarRef, YieldKind, NO_EXPR, OP_ARRAY_COPY, OP_ARRAY_REMOVE, OP_ARRAY_SHIFT,
    OP_ARRAY_SORT, OP_ASSIGN, OP_RETURN, OP_SWAP, OP_W19_LONG,
};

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

fn build_main<F: FnOnce(&mut ProgramBuilder)>(ints: u32, strs: u32, fill: F) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(ints, strs);
    fill(&mut b);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
}

fn run(img: FlatImage) -> (KernelExec, Result<StepOutcome, CallError>) {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0);
    (exec, out)
}

fn assert_returned(out: &Result<StepOutcome, CallError>) {
    match out {
        Ok(StepOutcome { kind: YieldKind::Returned { .. }, .. }) => {}
        other => panic!("expected Returned, got {other:?}"),
    }
}

fn seed_int(b: &mut ProgramBuilder, idx: u32, v: i64) {
    let e = b.int_const(v);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalInt(idx), expr: e });
}

fn seed_str(b: &mut ProgramBuilder, idx: u32, s: &str) {
    let e = b.str_const(s);
    b.add_stmt(OP_ASSIGN, Site::Assign { dst: VarRef::GlobalStr(idx), expr: e });
}

#[test]
fn array_remove_int_deletes_range_and_pads_zero() {
    // 锚：Kotlin StatementExecutor.kt:2574-2606（[0,start)+[start+num,len) 后补 0）。
    let img = build_main(16, 4, |b| {
        for (i, v) in [1i64, 2, 3, 4, 5].into_iter().enumerate() {
            seed_int(b, i as u32, v);
        }
        let start = b.int_const(1);
        let count = b.int_const(2);
        b.add_stmt(
            OP_ARRAY_REMOVE,
            Site::ArrayRemove(Box::new(rusera_vm_exec::ArrayRemoveSite {
                dst: VarRef::GlobalInt(0),
                len: 5,
                is_str: false,
                start,
                count,
            })),
        );
    });
    let (exec, out) = run(img);
    assert_returned(&out);
    assert_eq!([0, 1, 2, 3, 4].map(|i| exec.global_int(i)), [Some(1), Some(4), Some(5), Some(0), Some(0)]);
}

#[test]
fn array_remove_str_pads_empty_string() {
    // 字符串桶删除后补空串（Kotlin 同算法，fill = ""）。
    let img = build_main(8, 8, |b| {
        seed_str(b, 0, "a");
        seed_str(b, 1, "b");
        seed_str(b, 2, "c");
        let start = b.int_const(1);
        let count = b.int_const(1);
        b.add_stmt(
            OP_ARRAY_REMOVE,
            Site::ArrayRemove(Box::new(rusera_vm_exec::ArrayRemoveSite {
                dst: VarRef::GlobalStr(0),
                len: 3,
                is_str: true,
                start,
                count,
            })),
        );
    });
    let (exec, out) = run(img);
    assert_returned(&out);
    assert_eq!(exec.global_str(0).map(|s| s.to_string()), Some("a".to_string()));
    assert_eq!(exec.global_str(1).map(|s| s.to_string()), Some("c".to_string()));
    assert_eq!(exec.global_str(2), Some(rusera_vm_types::ErbStr::empty()));
}

#[test]
fn array_shift_int_right_fills_head() {
    // 锚：Kotlin StatementExecutor.kt:2544-2570；右移 1，头部填 9。
    let img = build_main(16, 4, |b| {
        for (i, v) in [10i64, 20, 30, 40].into_iter().enumerate() {
            seed_int(b, i as u32, v);
        }
        let shift = b.int_const(1);
        let fill = b.int_const(9);
        let start = b.int_const(0);
        b.add_stmt(
            OP_ARRAY_SHIFT,
            Site::ArrayShift(Box::new(rusera_vm_exec::ArrayShiftSite {
                dst: VarRef::GlobalInt(0),
                len: 4,
                is_str: false,
                shift,
                fill,
                start,
                end: NO_EXPR,
            })),
        );
    });
    let (exec, out) = run(img);
    assert_returned(&out);
    assert_eq!([0, 1, 2, 3].map(|i| exec.global_int(i)), [Some(9), Some(10), Some(20), Some(30)]);
}

#[test]
fn array_sort_int_ascending_and_descending() {
    // 锚：Kotlin StatementExecutor.kt:2609-2660；order 1=升序，2=降序（ErbcFormat.kt:365-366）。
    let img = build_main(16, 4, |b| {
        for (i, v) in [3i64, 1, 2].into_iter().enumerate() {
            seed_int(b, i as u32, v);
        }
        let start = b.int_const(0);
        b.add_stmt(
            OP_ARRAY_SORT,
            Site::ArraySort(Box::new(rusera_vm_exec::ArraySortSite {
                dst: VarRef::GlobalInt(0),
                len: 3,
                is_str: false,
                order: 1,
                start,
                end: NO_EXPR,
            })),
        );
    });
    let (exec, out) = run(img);
    assert_returned(&out);
    assert_eq!([0, 1, 2].map(|i| exec.global_int(i)), [Some(1), Some(2), Some(3)]);

    let img = build_main(16, 4, |b| {
        for (i, v) in [3i64, 1, 2].into_iter().enumerate() {
            seed_int(b, i as u32, v);
        }
        let start = b.int_const(0);
        b.add_stmt(
            OP_ARRAY_SORT,
            Site::ArraySort(Box::new(rusera_vm_exec::ArraySortSite {
                dst: VarRef::GlobalInt(0),
                len: 3,
                is_str: false,
                order: 2,
                start,
                end: NO_EXPR,
            })),
        );
    });
    let (exec, out) = run(img);
    assert_returned(&out);
    assert_eq!([0, 1, 2].map(|i| exec.global_int(i)), [Some(3), Some(2), Some(1)]);
}

fn error_text(err: &CallError) -> String {
    match err.erb() {
        Some(rusera_vm_types::ErbError::Code { message, .. })
        | Some(rusera_vm_types::ErbError::Exec { message, .. }) => message.to_string(),
        other => format!("{other:?}"),
    }
}

#[test]
fn array_sort_rejects_overflowing_range_without_panic() {
    let img = build_main(8, 0, |b| {
        seed_int(b, 0, 2);
        seed_int(b, 1, 1);
        let start = b.int_const(0);
        let count = b.int_const(i64::MAX);
        b.add_stmt(OP_ARRAY_SORT, Site::ArraySort(Box::new(rusera_vm_exec::ArraySortSite {
            dst: VarRef::GlobalInt(0), len: 2, is_str: false, order: 1, start, end: count,
        })));
    });
    let (_, out) = run(img);
    let err = out.expect_err("start + count overflow must be a CodeEE");
    assert!(error_text(&err).contains("範囲を超えています"), "{}", error_text(&err));
}

#[test]
fn array_sort_negative_count_reports_count_not_start() {
    let img = build_main(8, 0, |b| {
        let start = b.int_const(0);
        let count = b.int_const(-5);
        b.add_stmt(OP_ARRAY_SORT, Site::ArraySort(Box::new(rusera_vm_exec::ArraySortSite {
            dst: VarRef::GlobalInt(0), len: 2, is_str: false, order: 1, start, end: count,
        })));
    });
    let (_, out) = run(img);
    let err = out.expect_err("negative count must error");
    assert!(error_text(&err).contains("(-5)"), "{}", error_text(&err));
}

#[test]
fn array_remove_string_rejects_start_at_length_like_int() {
    let img = build_main(0, 3, |b| {
        seed_str(b, 0, "a");
        seed_str(b, 1, "b");
        let start = b.int_const(2);
        let count = b.int_const(1);
        b.add_stmt(OP_ARRAY_REMOVE, Site::ArrayRemove(Box::new(rusera_vm_exec::ArrayRemoveSite {
            dst: VarRef::GlobalStr(0), len: 2, is_str: true, start, count,
        })));
    });
    let (exec, out) = run(img);
    let err = out.expect_err("string ARRAYREMOVE start==len must error");
    assert!(error_text(&err).contains("第二个参数(2)超出了数组的范围"));
    assert_eq!(exec.global_str(1).map(|s| s.to_string()), Some("b".to_string()), "failed op leaves array untouched");
}

#[test]
fn array_shift_noop_still_evaluates_remaining_arguments() {
    // shift=0 是 no-op，但 fill 仍须求值；字符串数组给整数 fill 应在求值时报类型错。
    let img = build_main(0, 2, |b| {
        let zero = b.int_const(0);
        let bad_fill = b.int_const(7);
        b.add_stmt(OP_ARRAY_SHIFT, Site::ArrayShift(Box::new(rusera_vm_exec::ArrayShiftSite {
            dst: VarRef::GlobalStr(0), len: 1, is_str: true, shift: zero,
            fill: bad_fill, start: NO_EXPR, end: NO_EXPR,
        })));
    });
    let (_, out) = run(img);
    assert!(out.is_err(), "fill must be evaluated before shift==0 no-op returns");
}

#[test]
fn swap_int_and_str_exchange() {
    // 锚：C# Process.cs:1371-1395；Kotlin StatementExecutor.kt:2177-2193。
    let img = build_main(8, 8, |b| {
        seed_int(b, 0, 1);
        seed_int(b, 1, 2);
        b.add_stmt(OP_SWAP, Site::Swap(Box::new(rusera_vm_exec::SwapSite { a: VarRef::GlobalInt(0), b: VarRef::GlobalInt(1) })));
    });
    let (exec, out) = run(img);
    assert_returned(&out);
    assert_eq!(exec.global_int(0), Some(2));
    assert_eq!(exec.global_int(1), Some(1));

    let img = build_main(8, 8, |b| {
        seed_str(b, 0, "x");
        seed_str(b, 1, "y");
        b.add_stmt(OP_SWAP, Site::Swap(Box::new(rusera_vm_exec::SwapSite { a: VarRef::GlobalStr(0), b: VarRef::GlobalStr(1) })));
    });
    let (exec, out) = run(img);
    assert_returned(&out);
    assert_eq!(exec.global_str(0).map(|s| s.to_string()), Some("y".to_string()));
    assert_eq!(exec.global_str(1).map(|s| s.to_string()), Some("x".to_string()));
}

#[test]
fn array_copy_result_to_count_min_length() {
    // 锚：C# Process.cs:1711-1772（src→dst，逐格 min(len)）。合成镜像无具名表，
    // 走 RESULT/COUNT 伪数组回落（resolve_named_array 的 Missing 分支）。
    let img = build_main(16, 4, |b| {
        b.set_named_vars(NamedVarTable::new(4, 8, 3));
        for (i, v) in [10i64, 20, 30, 40].into_iter().enumerate() {
            seed_int(b, i as u32, v);
        }
        for i in 8..11u32 {
            seed_int(b, i, 0);
        }
        let src = b.str_const("RESULT");
        let dst = b.str_const("COUNT");
        b.add_stmt(OP_ARRAY_COPY, Site::ArrayCopy { src, dst });
    });
    let (exec, out) = run(img);
    assert_returned(&out);
    // min(RESULT len=4, COUNT len=3) = 3：COUNT[8..11] = RESULT[0..3]。
    assert_eq!(exec.global_int(8), Some(10));
    assert_eq!(exec.global_int(9), Some(20));
    assert_eq!(exec.global_int(10), Some(30));
    assert_eq!(exec.global_int(3), Some(40));
}

#[test]
fn w19long_rng_kinds_execute() {
    // RANDOMIZE(7)/INITRAND(8) 为纯内建 RNG，exec 真实落地（reseed_rng）。
    let img = build_main(8, 4, |b| {
        let seed = b.int_const(12345);
        b.add_stmt(
            OP_W19_LONG,
            Site::W19Long { kind: 7, a: seed, b: NO_EXPR, c: NO_EXPR },
        );
        b.add_stmt(OP_W19_LONG, Site::W19Long { kind: 8, a: NO_EXPR, b: NO_EXPR, c: NO_EXPR });
    });
    let (_exec, out) = run(img);
    assert_returned(&out);
}

#[test]
fn w19long_host_gap_kinds_unsupported_not_fake_success() {
    // LOADCHARA(2)/SETIMAGELAYERL(6) 仍为显式 ErbError，不得伪装成功。
    // QUIT(10) 已由 W27-L5 接通（Action::Quit→quit_request），PLAYSOUND(11) 由 W25-L4 接通。
    for kind in [2u8, 6] {
        let img = build_main(8, 4, |b| {
            b.add_stmt(OP_W19_LONG, Site::W19Long { kind, a: NO_EXPR, b: NO_EXPR, c: NO_EXPR });
        });
        let (_exec, out) = run(img);
        match out {
            Err(CallError::Erb(_)) => {}
            other => panic!("kind {kind} expected ErbError Unsupported, got {other:?}"),
        }
    }
    // QUIT(10) 不再报错：落 quit_request 并正常返回。
    let img = build_main(8, 4, |b| {
        b.add_stmt(OP_W19_LONG, Site::W19Long { kind: 10, a: NO_EXPR, b: NO_EXPR, c: NO_EXPR });
    });
    let (mut exec, out) = run(img);
    assert_returned(&out);
    assert_eq!(
        exec.take_quit_request(),
        Some(rusera_vm_exec::QuitRequest { restart: false, force: false })
    );
}
