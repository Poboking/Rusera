//! VARSET（`Site::VarSet` / `OP_VARSET`）定向单测。
//!
//! 语义锚：
//! - Kotlin `StatementExecutor.kt:2195-2240` `execVarSetFlat`：
//!   `start = startTerm?.getIntValue?.toInt() ?: 0`；
//!   `end = endTerm?.getIntValue?.toInt() ?: if ((info?.dimension ?: 1) == 1) getLength(name) else 0`；
//!   起点/终点为负 → `oorInstructionArg("VARSET", 3|4, v, name)`；显式起点且 `start > end` 交换；
//! - `VariableStore.kt:1938-2174` `setAll/setAllStr`：1 维按 `[start, end)`，2/3 维整块覆盖；
//!   `checkRangeEndpoints`（`:2210-2217`）起点 ∉ [0,len] → 第 3 参数，终点 > len → 第 4 参数；
//! - C# `FunctionIdentifier.cs:1625-1669` / `VariableEvaluator.cs:119,157,180`。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome,
    VarRef, VarSetRec, YieldKind, NO_EXPR, OP_ASSIGN, OP_RETURN, OP_VARSET,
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

fn build_main<F: FnOnce(&mut ProgramBuilder)>(fill: F) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(4, 4);
    fill(&mut b);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
}

/// 带 `local_int` 个局部整型槽的 MAIN（私有具名局部变量回归用）。
fn build_main_locals<F: FnOnce(&mut ProgramBuilder)>(local_int: u32, fill: F) -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(4, 4);
    fill(&mut b);
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    let mut m = meta("MAIN", 0, end);
    m.local_int = local_int;
    b.add_func(m);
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

fn error_text(out: &Result<StepOutcome, CallError>) -> String {
    match out {
        Err(CallError::Erb(rusera_vm_types::ErbError::Code { message, .. })) => {
            String::from_utf16_lossy(message.units())
        }
        Err(CallError::Erb(rusera_vm_types::ErbError::Exec { message, .. })) => {
            String::from_utf16_lossy(message.units())
        }
        other => panic!("expected Erb error, got {other:?}"),
    }
}

#[test]
fn varset_scalar_default_value_zero_whole_slot() {
    // 标量：len=1, rank=1；值缺省 0（Kotlin `term?.getIntValue ?: 0L`），
    // 范围缺省 start=0 / end=getLength=1 → 写 [0,1)。
    let img = build_main(|b| {
        let sid = b.push_string("GSCALAR");
        let rec = b.add_varset_rec(VarSetRec {
            dst: VarRef::GlobalInt(2),
            len: 1,
            rank: 1,
            is_str: false,
            term: NO_EXPR,
            start: NO_EXPR,
            end: NO_EXPR,
            name_sid: sid,
        });
        b.add_stmt(OP_VARSET, Site::VarSet { rec });
    });
    let (exec, out) = run(img);
    assert_returned(&out);
    assert_eq!(exec.global_int(2), Some(0));
}

#[test]
fn varset_scalar_int_const_value() {
    // VARSET GSCALAR, 7：单槽写入。
    let img = build_main(|b| {
        let v = b.int_const(7);
        let sid = b.push_string("GSCALAR");
        let rec = b.add_varset_rec(VarSetRec {
            dst: VarRef::GlobalInt(1),
            len: 1,
            rank: 1,
            is_str: false,
            term: v,
            start: NO_EXPR,
            end: NO_EXPR,
            name_sid: sid,
        });
        b.add_stmt(OP_VARSET, Site::VarSet { rec });
    });
    let (exec, out) = run(img);
    assert_returned(&out);
    assert_eq!(exec.global_int(1), Some(7));
}

#[test]
fn varset_int_array_interval_writes_half_open_range() {
    // VARSET GARR, 5, 1, 3：1 维数组 [start,end) = 槽 1、2（Kotlin `from until to`）。
    let img = build_main(|b| {
        let v = b.int_const(5);
        let s = b.int_const(1);
        let e = b.int_const(3);
        let sid = b.push_string("GARR");
        let rec = b.add_varset_rec(VarSetRec {
            dst: VarRef::GlobalInt(0),
            len: 4,
            rank: 1,
            is_str: false,
            term: v,
            start: s,
            end: e,
            name_sid: sid,
        });
        b.add_stmt(OP_VARSET, Site::VarSet { rec });
    });
    let (exec, out) = run(img);
    assert_returned(&out);
    assert_eq!(exec.global_int(0), Some(0));
    assert_eq!(exec.global_int(1), Some(5));
    assert_eq!(exec.global_int(2), Some(5));
    assert_eq!(exec.global_int(3), Some(0));
}

#[test]
fn varset_int_array_swaps_explicit_start_end_when_start_gt_end() {
    // 显式起点且 start > end 交换（Kotlin StatementExecutor.kt:2230-2235）→ 写槽 1、2。
    let img = build_main(|b| {
        let v = b.int_const(9);
        let s = b.int_const(3);
        let e = b.int_const(1);
        let sid = b.push_string("GARR");
        let rec = b.add_varset_rec(VarSetRec {
            dst: VarRef::GlobalInt(0),
            len: 4,
            rank: 1,
            is_str: false,
            term: v,
            start: s,
            end: e,
            name_sid: sid,
        });
        b.add_stmt(OP_VARSET, Site::VarSet { rec });
    });
    let (exec, out) = run(img);
    assert_returned(&out);
    assert_eq!(exec.global_int(0), Some(0));
    assert_eq!(exec.global_int(1), Some(9));
    assert_eq!(exec.global_int(2), Some(9));
    assert_eq!(exec.global_int(3), Some(0));
}

#[test]
fn varset_string_array_interval_writes_strings() {
    // 字符串 1 维数组：值缺省 = 空串，显式冒号值 "ab" 写 [1,4)。
    let img = build_main(|b| {
        let v = b.str_const("ab");
        let s = b.int_const(1);
        let e = b.int_const(4);
        let sid = b.push_string("SARR");
        let rec = b.add_varset_rec(VarSetRec {
            dst: VarRef::GlobalStr(0),
            len: 4,
            rank: 1,
            is_str: true,
            term: v,
            start: s,
            end: e,
            name_sid: sid,
        });
        b.add_stmt(OP_VARSET, Site::VarSet { rec });
    });
    let (exec, out) = run(img);
    assert_returned(&out);
    let text = |i: u32| exec.global_str(i).map(|s| String::from_utf16_lossy(s.units()));
    assert_eq!(text(0), Some(String::new()));
    assert_eq!(text(1), Some("ab".to_string()));
    assert_eq!(text(2), Some("ab".to_string()));
    assert_eq!(text(3), Some("ab".to_string()));
}

#[test]
fn varset_string_scalar_default_empty() {
    let img = build_main(|b| {
        let sid = b.push_string("SSCALAR");
        let rec = b.add_varset_rec(VarSetRec {
            dst: VarRef::GlobalStr(3),
            len: 1,
            rank: 1,
            is_str: true,
            term: NO_EXPR,
            start: NO_EXPR,
            end: NO_EXPR,
            name_sid: sid,
        });
        b.add_stmt(OP_VARSET, Site::VarSet { rec });
    });
    let (exec, out) = run(img);
    assert_returned(&out);
    assert_eq!(exec.global_str(3).map(|s| s.len_units()), Some(0));
}

#[test]
fn varset_negative_start_error_message() {
    // Kotlin oorInstructionArg("VARSET", 3, start, name)，zh 模板：
    // `{0}命令的第{1}个参数({2})超出数组"{3}"的范围`。
    let img = build_main(|b| {
        let v = b.int_const(1);
        let s = b.int_const(-1);
        let sid = b.push_string("GARR");
        let rec = b.add_varset_rec(VarSetRec {
            dst: VarRef::GlobalInt(0),
            len: 4,
            rank: 1,
            is_str: false,
            term: v,
            start: s,
            end: NO_EXPR,
            name_sid: sid,
        });
        b.add_stmt(OP_VARSET, Site::VarSet { rec });
    });
    let (_exec, out) = run(img);
    let text = error_text(&out);
    assert!(
        text.contains("VARSET命令的第3个参数(-1)超出数组\"GARR\"的范围"),
        "unexpected error: {text}"
    );
}

#[test]
fn varset_negative_end_error_message() {
    // endTerm 显式为负：Kotlin 第 4 参数分支（StatementExecutor.kt:2222-2226）。
    // end 显式 -1 → 第 4 参数；但 Kotlin 的 end<0 检查在 `endTerm != null` 时 throw。
    let img = build_main(|b| {
        let v = b.int_const(1);
        let e = b.int_const(-1);
        let sid = b.push_string("GARR");
        let rec = b.add_varset_rec(VarSetRec {
            dst: VarRef::GlobalInt(0),
            len: 4,
            rank: 1,
            is_str: false,
            term: v,
            start: NO_EXPR,
            end: e,
            name_sid: sid,
        });
        b.add_stmt(OP_VARSET, Site::VarSet { rec });
    });
    let (_exec, out) = run(img);
    let text = error_text(&out);
    assert!(
        text.contains("VARSET命令的第4个参数(-1)超出数组\"GARR\"的范围"),
        "unexpected error: {text}"
    );
}

#[test]
fn varset_end_overflow_error_message() {
    // end = 5 > len 4 → checkRangeEndpoints 第 4 参数。
    let img = build_main(|b| {
        let v = b.int_const(1);
        let e = b.int_const(5);
        let sid = b.push_string("GARR");
        let rec = b.add_varset_rec(VarSetRec {
            dst: VarRef::GlobalInt(0),
            len: 4,
            rank: 1,
            is_str: false,
            term: v,
            start: NO_EXPR,
            end: e,
            name_sid: sid,
        });
        b.add_stmt(OP_VARSET, Site::VarSet { rec });
    });
    let (_exec, out) = run(img);
    let text = error_text(&out);
    assert!(
        text.contains("VARSET命令的第4个参数(5)超出数组\"GARR\"的范围"),
        "unexpected error: {text}"
    );
}

#[test]
fn varset_start_overflow_error_message() {
    // 显式 start = 9、end = 12（不触发 start>end 交换）→ checkRangeEndpoints 第 3 参数。
    let img = build_main(|b| {
        let v = b.int_const(1);
        let s = b.int_const(9);
        let e = b.int_const(12);
        let sid = b.push_string("GARR");
        let rec = b.add_varset_rec(VarSetRec {
            dst: VarRef::GlobalInt(0),
            len: 4,
            rank: 1,
            is_str: false,
            term: v,
            start: s,
            end: e,
            name_sid: sid,
        });
        b.add_stmt(OP_VARSET, Site::VarSet { rec });
    });
    let (_exec, out) = run(img);
    let text = error_text(&out);
    assert!(
        text.contains("VARSET命令的第3个参数(9)超出数组\"GARR\"的范围"),
        "unexpected error: {text}"
    );
}

#[test]
fn varset_named_private_local_int_array_writes_declared_length_only() {
    // 私有具名局部变量 ING（声明长度 3）位于 local 帧槽 0..3，槽 3 是别的变量。
    // rec.len=3 时缺省终点 = getLength(ING) = 3（Kotlin localSizeOf），
    // 写 [0,3) 不越界、不碰槽 3（旧实现按整帧 int_len=4 写，越界报错/污染邻槽）。
    let img = build_main_locals(4, |b| {
        let seed = b.int_const(42);
        b.add_stmt(
            OP_ASSIGN,
            Site::Assign {
                dst: VarRef::LocalInt(3),
                expr: seed,
            },
        );
        let five = b.int_const(5);
        let sid = b.push_string("ING");
        let rec = b.add_varset_rec(VarSetRec {
            dst: VarRef::LocalInt(0),
            len: 3,
            rank: 1,
            is_str: false,
            term: five,
            start: NO_EXPR,
            end: NO_EXPR,
            name_sid: sid,
        });
        b.add_stmt(OP_VARSET, Site::VarSet { rec });
        for i in 0..4u32 {
            let src = b.var_expr(VarRef::LocalInt(i));
            b.add_stmt(
                OP_ASSIGN,
                Site::Assign {
                    dst: VarRef::GlobalInt(i),
                    expr: src,
                },
            );
        }
    });
    let (exec, out) = run(img);
    assert_returned(&out);
    assert_eq!(exec.global_int(0), Some(5));
    assert_eq!(exec.global_int(1), Some(5));
    assert_eq!(exec.global_int(2), Some(5));
    assert_eq!(exec.global_int(3), Some(42), "next local slot must stay untouched");
}

#[test]
fn varset_named_private_local_int_array_default_zero_declared_length() {
    // 缺省值 0：终点仍取 rec.len=3，只清 ING 的 3 个槽，槽 3 保持 42。
    let img = build_main_locals(4, |b| {
        let seed = b.int_const(42);
        b.add_stmt(
            OP_ASSIGN,
            Site::Assign {
                dst: VarRef::LocalInt(3),
                expr: seed,
            },
        );
        let sid = b.push_string("ING");
        let rec = b.add_varset_rec(VarSetRec {
            dst: VarRef::LocalInt(0),
            len: 3,
            rank: 1,
            is_str: false,
            term: NO_EXPR,
            start: NO_EXPR,
            end: NO_EXPR,
            name_sid: sid,
        });
        b.add_stmt(OP_VARSET, Site::VarSet { rec });
        for i in 0..4u32 {
            let src = b.var_expr(VarRef::LocalInt(i));
            b.add_stmt(
                OP_ASSIGN,
                Site::Assign {
                    dst: VarRef::GlobalInt(i),
                    expr: src,
                },
            );
        }
    });
    let (exec, out) = run(img);
    assert_returned(&out);
    assert_eq!(exec.global_int(0), Some(0));
    assert_eq!(exec.global_int(1), Some(0));
    assert_eq!(exec.global_int(2), Some(0));
    assert_eq!(exec.global_int(3), Some(42), "next local slot must stay untouched");
}
