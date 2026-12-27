//! Named IR bytecode operation codes consumed by lowering.
//!
//! Values mirror `rusera_vm_tables::OPCODES` (the generated live registry).
//! The unit test below binds every name to `opcode_by_name`, so table changes
//! fail loudly instead of drifting. Kept private: public consumers use the
//! generated table directly.

#![allow(dead_code)]

pub(crate) const NOP: i32 = 0;
pub(crate) const SET_INT: i32 = 2;
pub(crate) const SET_STR: i32 = 3;
pub(crate) const MOV_INT: i32 = 4;
pub(crate) const MOV_STR: i32 = 5;
pub(crate) const ADD: i32 = 6;
pub(crate) const SUB: i32 = 7;
pub(crate) const MUL: i32 = 8;
pub(crate) const DIV: i32 = 9;
pub(crate) const MOD: i32 = 10;
pub(crate) const NEG: i32 = 11;
pub(crate) const EQ: i32 = 12;
pub(crate) const NE: i32 = 13;
pub(crate) const LT: i32 = 14;
pub(crate) const LE: i32 = 15;
pub(crate) const GT: i32 = 16;
pub(crate) const GE: i32 = 17;
pub(crate) const NOT: i32 = 18;
pub(crate) const JUMP: i32 = 19;
pub(crate) const JUMP_IF_FALSE: i32 = 20;
pub(crate) const JUMP_IF_TRUE: i32 = 21;
pub(crate) const CALL: i32 = 22;
pub(crate) const RET: i32 = 23;
pub(crate) const PRINT_INT: i32 = 24;
pub(crate) const PRINT_STR: i32 = 25;
pub(crate) const PRINT_LITERAL: i32 = 26;
pub(crate) const EVAL_INT: i32 = 27;
pub(crate) const EVAL_STR: i32 = 28;
pub(crate) const AWAIT: i32 = 54;
pub(crate) const INPUTANY: i32 = 141;
pub(crate) const INPUTMOUSEKEY: i32 = 142;
pub(crate) const WAIT: i32 = 151;
pub(crate) const WAITANYKEY: i32 = 152;
pub(crate) const CALL_BY_NAME: i32 = 198;
pub(crate) const RETS: i32 = 201;
pub(crate) const CALL_STR: i32 = 245;
pub(crate) const EVAL_INT_JZ: i32 = 246;
pub(crate) const LT_JZ: i32 = 247;
pub(crate) const GT_JZ: i32 = 248;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_ir_opcodes_match_generated_table() {
        let rows = [
            (NOP, "_NOP"),
            (SET_INT, "_SET_INT"),
            (SET_STR, "_SET_STR"),
            (MOV_INT, "_MOV_INT"),
            (MOV_STR, "_MOV_STR"),
            (ADD, "_ADD"),
            (SUB, "_SUB"),
            (MUL, "_MUL"),
            (DIV, "_DIV"),
            (MOD, "_MOD"),
            (NEG, "_NEG"),
            (EQ, "_EQ"),
            (NE, "_NE"),
            (LT, "_LT"),
            (LE, "_LE"),
            (GT, "_GT"),
            (GE, "_GE"),
            (NOT, "_NOT"),
            (JUMP, "_JUMP"),
            (JUMP_IF_FALSE, "_JUMP_IF_FALSE"),
            (JUMP_IF_TRUE, "_JUMP_IF_TRUE"),
            (CALL, "_CALL"),
            (RET, "_RET"),
            (PRINT_INT, "_PRINT_INT"),
            (PRINT_STR, "_PRINT_STR"),
            (PRINT_LITERAL, "_PRINT_LITERAL"),
            (EVAL_INT, "_EVAL_INT"),
            (EVAL_STR, "_EVAL_STR"),
            (AWAIT, "AWAIT"),
            (INPUTANY, "INPUTANY"),
            (INPUTMOUSEKEY, "INPUTMOUSEKEY"),
            (WAIT, "WAIT"),
            (WAITANYKEY, "WAITANYKEY"),
            (CALL_BY_NAME, "_CALL_BY_NAME"),
            (RETS, "_RETS"),
            (CALL_STR, "_CALL_STR"),
            (EVAL_INT_JZ, "_EVAL_INT_JZ"),
            (LT_JZ, "_LT_JZ"),
            (GT_JZ, "_GT_JZ"),
        ];
        for (value, name) in rows {
            assert_eq!(
                rusera_vm_tables::opcode_by_name(name).map(i32::from),
                Some(value),
                "{name}"
            );
        }
    }
}
