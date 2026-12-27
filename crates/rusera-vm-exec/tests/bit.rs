//! SETBIT/CLEARBIT/INVERTBIT（`Site::Bit`）逐位读改写定向单测。
//!
//! 语义锚：
//! - Kotlin `StatementExecutor.kt:2147-2174`（`execBitFlat`）：逐 term 求值位号；
//!   `bit < 0 || bit > 63` 抛 CodeEE `第{n}参数({bit})超出范围(0-63)`；
//!   `mask = 1L shl bit`；op 1=SETBIT（OR）/ 0=CLEARBIT（AND NOT）/ 2=INVERTBIT（XOR）；
//!   每 term 重新读回目标、改写后写回。
//! - Kotlin `:143` `BIT_ARG_MAX = 63L`（long 域 64 位，合法 0..63）。
//! - C# `FunctionIdentifier.cs:731-760`（SETBIT_Instruction）。
//!
//! 上游 W14 合并后 `Site::Bit` 为单项载荷 `{ dst, op, arg_no, expr }`：
//! 多 term 由 lowering 拆成多条 `OP_BIT` 顺序执行（逐项重读/回写等价）。
#![forbid(unsafe_code)]

use rusera_vm_exec::{
    CallError, ExecConfig, FlatImage, FuncMeta, KernelExec, ProgramBuilder, Site, StepOutcome,
    VarRef, YieldKind, NO_EXPR, OP_BIT, OP_RETURN,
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

fn run(img: FlatImage) -> (KernelExec, Result<StepOutcome, CallError>) {
    let mut exec = KernelExec::new(img, ExecConfig::default());
    let out = exec.call_function("MAIN", 100_000, 0);
    (exec, out)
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

fn finish(mut b: ProgramBuilder) -> FlatImage {
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(meta("MAIN", 0, end));
    b.finish().expect("valid image")
}

fn bit_stmt(b: &mut ProgramBuilder, dst: VarRef, op: u8, arg_no: u8, expr: u32) {
    b.add_stmt(OP_BIT, Site::Bit { dst, op, arg_no, expr });
}

#[test]
fn setbit_sets_two_bits() {
    // 锚：Kotlin execBitFlat :2167-2171（op 1 = v or mask）。G0=0；置位 0、2 → 1 | 4 = 5。
    let mut b = ProgramBuilder::new();
    b.globals(3, 2);
    let zero = b.int_const(0);
    let two = b.int_const(2);
    bit_stmt(&mut b, VarRef::GlobalInt(0), 1, 2, zero);
    bit_stmt(&mut b, VarRef::GlobalInt(0), 1, 3, two);
    let (exec, out) = run(finish(b));
    assert_returned(&out);
    assert_eq!(exec.global_int(0), Some(5));
}

#[test]
fn clearbit_clears_bit() {
    // 锚：Kotlin :2169（op 0 = v and mask.inv()）。G0=7（bits 0/1/2）；清位 1 → 7 & ~2 = 5。
    let mut b = ProgramBuilder::new();
    b.globals(3, 2);
    b.push_global_int_init(0, 7);
    let one = b.int_const(1);
    bit_stmt(&mut b, VarRef::GlobalInt(0), 0, 2, one);
    let (exec, out) = run(finish(b));
    assert_returned(&out);
    assert_eq!(exec.global_int(0), Some(5));
}

#[test]
fn invertbit_flips_bit() {
    // 锚：Kotlin :2170（op 2 = v xor mask）。G0=0；翻位 0 → 1。
    let mut b = ProgramBuilder::new();
    b.globals(3, 2);
    let zero = b.int_const(0);
    bit_stmt(&mut b, VarRef::GlobalInt(0), 2, 2, zero);
    let (exec, out) = run(finish(b));
    assert_returned(&out);
    assert_eq!(exec.global_int(0), Some(1));
}

#[test]
fn out_of_range_bit_rejected() {
    // 锚：Kotlin :2164（bit > 63 → CodeEE，带参数号与位号）。位 64 非法。
    let mut b = ProgramBuilder::new();
    b.globals(3, 2);
    let sixty_four = b.int_const(64);
    bit_stmt(&mut b, VarRef::GlobalInt(0), 1, 2, sixty_four);
    let (_exec, out) = run(finish(b));
    match out {
        Err(CallError::Erb(rusera_vm_types::ErbError::Code { message, .. })) => {
            let text = String::from_utf16_lossy(message.units());
            assert_eq!(text, "第2参数(64)超出范围(0-63)");
        }
        other => panic!("expected CodeEE, got {other:?}"),
    }
}

#[test]
fn negative_bit_rejected() {
    // 锚：Kotlin :2164（bit < 0 同一条越界文案）。位 -1 非法。
    let mut b = ProgramBuilder::new();
    b.globals(3, 2);
    let neg = b.int_const(-1);
    bit_stmt(&mut b, VarRef::GlobalInt(0), 2, 2, neg);
    let (_exec, out) = run(finish(b));
    match out {
        Err(CallError::Erb(rusera_vm_types::ErbError::Code { message, .. })) => {
            let text = String::from_utf16_lossy(message.units());
            assert_eq!(text, "第2参数(-1)超出范围(0-63)");
        }
        other => panic!("expected CodeEE, got {other:?}"),
    }
}

#[test]
fn real_term_truncates_to_bit() {
    // 锚：Kotlin 位号经 `getIntValue`（Real 截断为 long，与既有整型项同口径）。2.9 → 2；
    // G0=0；SETBIT G0, 2.9 → 4。
    let mut b = ProgramBuilder::new();
    b.globals(3, 2);
    let r = b.float_const(2.9);
    bit_stmt(&mut b, VarRef::GlobalInt(0), 1, 2, r);
    let (exec, out) = run(finish(b));
    assert_returned(&out);
    assert_eq!(exec.global_int(0), Some(4));
}