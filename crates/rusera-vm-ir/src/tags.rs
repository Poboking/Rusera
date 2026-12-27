//! 线格式标签符号常量（锚：`ErbcFormat.kt` StmtTag / ArgTag；数值即线上 u8 字节）。
pub mod stmt {
    pub const INSTRUCTION: u8 = 1;
    pub const JUMP: u8 = 5;
    pub const CALL: u8 = 6;
    pub const CALL_F: u8 = 7;
    pub const METHOD: u8 = 9;
    pub const IF: u8 = 11;
    pub const ELSE_IF: u8 = 12;
    pub const ELSE: u8 = 13;
    pub const END_IF: u8 = 14;
    pub const SELECT_CASE: u8 = 15;
    pub const CASE: u8 = 16;
    pub const CASE_ELSE: u8 = 17;
    pub const END_SELECT: u8 = 18;
    pub const FOR: u8 = 19;
    pub const NEXT: u8 = 20;
    pub const REPEAT: u8 = 21;
    pub const REND: u8 = 22;
    pub const WHILE: u8 = 23;
    pub const WEND: u8 = 24;
    pub const LOOP: u8 = 26;
    pub const RETURN_F: u8 = 33;
    pub const DATA: u8 = 37;
}

pub mod arg {
    pub const EXPRESSION: u8 = 2;
    pub const METHOD: u8 = 9;
    pub const PRINT_DATA: u8 = 10;
    pub const STR_DATA: u8 = 12;
    pub const SP_GET_INT: u8 = 26;
    pub const SP_VARSIZE: u8 = 45;
}

#[cfg(test)]
mod tests {
    #[test]
    fn wire_tag_values_are_stable() {
        use super::{arg, stmt};
        assert_eq!([stmt::INSTRUCTION, stmt::JUMP, stmt::CALL, stmt::CALL_F, stmt::METHOD], [1, 5, 6, 7, 9]);
        assert_eq!([stmt::IF, stmt::ELSE_IF, stmt::ELSE, stmt::END_IF], [11, 12, 13, 14]);
        assert_eq!([stmt::SELECT_CASE, stmt::CASE, stmt::CASE_ELSE, stmt::END_SELECT], [15, 16, 17, 18]);
        assert_eq!([stmt::FOR, stmt::NEXT, stmt::REPEAT, stmt::REND, stmt::WHILE, stmt::WEND], [19, 20, 21, 22, 23, 24]);
        assert_eq!([stmt::LOOP, stmt::RETURN_F, stmt::DATA], [26, 33, 37]);
        assert_eq!([arg::EXPRESSION, arg::METHOD, arg::PRINT_DATA, arg::STR_DATA, arg::SP_GET_INT, arg::SP_VARSIZE], [2, 9, 10, 12, 26, 45]);
    }
}
