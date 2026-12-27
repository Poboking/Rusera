//! 补丁装载期 base 身份的 code 层表示（移植自 `core/code/ProgramBase.kt:39-66`）。
//!
//! 补丁（设备端单独编译的口上 .ERB）在绝对下标空间里只占一个窗口：指令流从
//! `code_base` 字之后开始，四个池与函数表各从自己的 `*_base` 之后开始。`.erbc`
//! 产物本身只存本段条目，基线不进容器，只进补丁头的七个 `base-*` 字段。
//! 装载期从补丁头取出这些值经本类型交给解码侧，读出的 Program 才与写侧绝对口径逐项相等。
//!
//! 负值与非对齐值构造期直接拒绝（不做「取 0」静默纠正）：基线错一位，产物里每个池下标
//! 都会落到别的条目上。

/// 六个基线（单位：字 / 条，与对应容器字段同单位）。
///
/// 锚：`code/ProgramBase.kt:39-46`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct ProgramBase {
    /// 本段第一条指令之前的 base 指令流字数（= [`crate::program::WORDS`] 的整数倍）。
    pub code_base: i32,
    /// 本段第 0 个函数的绝对下标（`_CALL` 的 a 已是绝对口径）。
    pub function_base: i32,
    /// 本段第 0 条语句在绝对下标空间里的位置。
    pub statement_base: i32,
    /// 本段第 0 个字符串在绝对下标空间里的位置。
    pub string_base: i32,
    /// 本段第 0 个 Long 常量在绝对下标空间里的位置。
    pub long_base: i32,
    /// 本段第 0 个表达式在绝对下标空间里的位置。
    pub expr_base: i32,
}

impl ProgramBase {
    /// 无基线：全量产物口径，六个基线全 0（与不传基线的装载路径逐位等价）。
    /// 锚：`code/ProgramBase.kt:64-65`。
    pub const NONE: ProgramBase = ProgramBase {
        code_base: 0,
        function_base: 0,
        statement_base: 0,
        string_base: 0,
        long_base: 0,
        expr_base: 0,
    };

    /// 构造并校验六个基线（Kotlin `init` 块的 `require` 口径）。
    /// 锚：`code/ProgramBase.kt:47-58`。
    pub fn new(
        code_base: i32,
        function_base: i32,
        statement_base: i32,
        string_base: i32,
        long_base: i32,
        expr_base: i32,
    ) -> Result<Self, String> {
        if code_base < 0 {
            return Err(format!("codeBase 不能为负: {code_base}"));
        }
        if code_base % crate::program::WORDS as i32 != 0 {
            return Err(format!(
                "codeBase 必须是 Instruction.WORDS({}) 的整数倍（单位是字，与 CodeSource.wordCount 同口径）: {code_base}",
                crate::program::WORDS
            ));
        }
        if function_base < 0 {
            return Err(format!("functionBase 不能为负: {function_base}"));
        }
        if statement_base < 0 {
            return Err(format!("statementBase 不能为负: {statement_base}"));
        }
        if string_base < 0 {
            return Err(format!("stringBase 不能为负: {string_base}"));
        }
        if long_base < 0 {
            return Err(format!("longBase 不能为负: {long_base}"));
        }
        if expr_base < 0 {
            return Err(format!("exprBase 不能为负: {expr_base}"));
        }
        Ok(Self {
            code_base,
            function_base,
            statement_base,
            string_base,
            long_base,
            expr_base,
        })
    }

    /// `code_base` 的指令口径（= `code_base / WORDS`）：本段第一条指令的绝对 pc。
    /// 锚：`code/ProgramBase.kt:61`。
    pub fn instruction_base(&self) -> i32 {
        self.code_base / crate::program::WORDS as i32
    }
}
