//! W26-L3 定向单测：`code/Disassembler.kt` 指令流反汇编（标签 / 函数头 / _CALL 旗标 / 转义）。
use std::borrow::Cow;

use rusera_vm_ir::program::{FuncInfo, Inst, Program};
use rusera_vm_runtime::disasm::disassemble;

fn sample_program() -> Program<'static> {
    Program {
        version: 1,
        strings: Vec::new(),
        constants: Vec::new(),
        exprs: None,
        stmts: None,
        functions: vec![FuncInfo {
            name: Cow::Owned("MAIN".to_string()),
            entry_pc: 0,
            arity: 0,
            slot_count: 2,
            labels: vec![(Cow::Owned("L3".to_string()), 3)],
            param_names: Vec::new(),
        }],
        entry_function: 0,
        global_slots: 0,
        code: vec![
            Inst::new(0, 0, 0, 0),  // pc0 _NOP
            Inst::new(19, 1, 0, 0), // pc1 _JUMP a=1 -> pc3
            Inst::new(1, 0, 0, 0),  // pc2 _HALT
            Inst::new(1, 0, 0, 0),  // pc3 _HALT
        ].into(),
        lines: None,
        call_args: Vec::new(),
    }
}

#[test]
fn jump_targets_labels_and_func_header() {
    let out = disassemble(&sample_program());
    assert!(
        out.starts_with("; disassembled, 4 instructions\n"),
        "头部: {out}"
    );
    assert!(
        out.contains(".func MAIN arity=0 slots=2\n"),
        "函数头: {out}"
    );
    assert!(out.contains(".label \"L3\" 3\n"), "标签表: {out}");
    assert!(out.contains("L3:\n"), "跳转目标标签: {out}");
    assert!(out.contains("_JUMP L3"), "跳转回印: {out}");
}

#[test]
fn call_prints_argc_and_flag_suffixes() {
    let mut p = sample_program();
    // a=99 函数表缺失 -> `#99`；b = argc=2 | strret(bit28) | jump(bit30) | try(bit31)。
    p.code = vec![Inst::new(22, 99, (0xD000_0000u32 | 2) as i32, 0)].into();
    let out = disassemble(&p);
    assert!(
        out.contains("_CALL #99, 2, R0, strret, jump, try"),
        "call 回印: {out}"
    );
}

#[test]
fn set_str_escapes_and_ret_none() {
    let mut p = sample_program();
    p.strings = vec![Cow::Owned("a\"b\n".to_string())];
    p.constants = vec![42];
    p.code = vec![
        Inst::new(2, 0, 0, 0),   // _SET_INT R0, 42
        Inst::new(3, 0, 0, 0),   // _SET_STR R0, "a\"b\n"
        Inst::new(23, -1, 0, 0), // _RET none
    ]
    .into();
    let out = disassemble(&p);
    assert!(out.contains("_SET_INT R0, 42"), "set-int: {out}");
    assert!(out.contains("_SET_STR R0, \"a\\\"b\\n\""), "set-str: {out}");
    assert!(out.contains("_RET\n"), "ret-none: {out}");
}
