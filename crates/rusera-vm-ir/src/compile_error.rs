//! 编译期错误（ERB 语句 → 字节码）。移植自 core/compile/CompileError.kt:20-24。
//!
//! 与解析层错误分层：解析层保证块平衡与语法合法，编译层只对「语义上无法落成指令流」
//! 报错（GOTO 目标缺失、CASE IS 运算符非法、函数重名、块栈错位等）。
//!
//! `line` 为内部 0 基源码行下标（-1 = 函数级错误，如重名）；给人读的消息串按
//! [`CompileError::display_line`] 归一到 1 基（全工程只许这一处 `+1`，锚 err/CodeEE.kt:162）。

use std::fmt;

/// 编译期错误：所在函数名（`None` = 全局/函数级）、0 基行号、消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileError {
    pub function_name: Option<String>,
    pub line: i32,
    pub message: String,
}

impl CompileError {
    pub fn new(function_name: Option<String>, line: i32, message: impl Into<String>) -> Self {
        Self { function_name, line, message: message.into() }
    }

    /// 内部 0 基 → 展示 1 基；`-1`（函数级）保持 `-1`。锚 err/CodeEE.kt:162 `erbDisplayLine`。
    pub fn display_line(line0: i32) -> i32 {
        if line0 >= 0 {
            line0 + 1
        } else {
            line0
        }
    }
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fn_name = self.function_name.as_deref().unwrap_or("?");
        write!(
            f,
            "编译错误(函数:{}, 行:{}): {}",
            fn_name,
            Self::display_line(self.line),
            self.message
        )
    }
}

impl std::error::Error for CompileError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_normalizes_zero_based_line() {
        let e = CompileError::new(Some("F".into()), 0, "bad");
        assert_eq!(e.to_string(), "编译错误(函数:F, 行:1): bad");
        let fn_level = CompileError::new(None, -1, "dup");
        assert_eq!(fn_level.to_string(), "编译错误(函数:?, 行:-1): dup");
    }
}
