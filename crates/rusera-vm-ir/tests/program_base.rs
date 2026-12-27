//! W26-L3 定向单测：`code/ProgramBase.kt` 六基线值对象（构造校验 + instructionBase）。
use rusera_vm_ir::program_base::ProgramBase;

#[test]
fn none_is_all_zero() {
    let b = ProgramBase::NONE;
    assert_eq!(b.code_base, 0);
    assert_eq!(b.function_base, 0);
    assert_eq!(b.statement_base, 0);
    assert_eq!(b.string_base, 0);
    assert_eq!(b.long_base, 0);
    assert_eq!(b.expr_base, 0);
    assert_eq!(b.instruction_base(), 0);
}

#[test]
fn valid_bases_and_instruction_base() {
    // codeBase=4 字 = 1 条指令（Instruction.WORDS=4）。
    let b = ProgramBase::new(4, 1, 2, 3, 4, 5).unwrap();
    assert_eq!(b.instruction_base(), 1);
    assert_eq!(b.function_base, 1);
    assert_eq!(b.statement_base, 2);
    assert_eq!(b.string_base, 3);
    assert_eq!(b.long_base, 4);
    assert_eq!(b.expr_base, 5);
}

#[test]
fn rejects_negative_and_unaligned_code_base() {
    assert!(ProgramBase::new(-1, 0, 0, 0, 0, 0).is_err(), "codeBase 负");
    assert!(ProgramBase::new(5, 0, 0, 0, 0, 0).is_err(), "codeBase 非 4 对齐");
    assert!(ProgramBase::new(0, -1, 0, 0, 0, 0).is_err(), "functionBase 负");
    assert!(ProgramBase::new(0, 0, -1, 0, 0, 0).is_err(), "statementBase 负");
    assert!(ProgramBase::new(0, 0, 0, -1, 0, 0).is_err(), "stringBase 负");
    assert!(ProgramBase::new(0, 0, 0, 0, -1, 0).is_err(), "longBase 负");
    assert!(ProgramBase::new(0, 0, 0, 0, 0, -1).is_err(), "exprBase 负");
    // 8 是 4 的整数倍，通过。
    assert!(ProgramBase::new(8, 0, 0, 0, 0, 0).is_ok());
}
