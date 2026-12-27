//! W26-L4：`core/host/LineBufferConsoleSink.kt` 的 REUSELASTLINE / ECHO-INPUT 抑制档纯核。
//!
//! 两块 W25-L4 `host_logic/console_sink.rs` 显式剩余的控制台状态：
//! 1. **REUSELASTLINE 临时行替换决策**：`printTemporaryLine`（`host/LineBufferConsoleSink.kt:2146-2152`）
//!    与 C# `EmueraConsole.cs:2891-2893,3053-3056`——末行已是临时行则替换，否则追加一条临时行。
//! 2. **suppressed-echo 行账本**：`noteSuppressedEchoLine`（`:2073-2080`）与
//!    `consumeSuppressedEchoLocked`（`:2259-2268`）——ECHO-INPUT 抑制档「只有账、没有显示行」，
//!    CLEARLINE 时先按表尾虚拟回显行折算，余量才交真行表。
//!
//! 本模块只落决策/计数核；显示行表增删、`deleteRowsLocked` 的 MaxLog 补行/淘汰、帧闸发布
//! 仍在 `LineBufferConsole` 装配侧（`host_logic/console_sink.rs`），由接线步把本核接进去。

#![forbid(unsafe_code)]

/// REUSELASTLINE 临时行写入动作（`printTemporaryLine` 的末行判定）。
/// 锚：`host/LineBufferConsoleSink.kt:2140-2152`；C# `EmueraConsole.cs:2891-2893`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemporaryLineAction {
    /// 文本为空：原版直接 return，不动行表。
    NoOp,
    /// 末行已是临时行：先删末行再追加（连续 REUSELASTLINE 表现为「替换」）。
    ReplaceLast,
    /// 末行不是临时行：追加一条临时行（下一次正常输出先删它）。
    Append,
}

/// 按「末行是否临时 + 文本是否为空」决定临时行动作。
/// 锚：`host/LineBufferConsoleSink.kt:2146-2152`。
pub fn decide_temporary_line(last_is_temporary: bool, text_empty: bool) -> TemporaryLineAction {
    if text_empty {
        return TemporaryLineAction::NoOp;
    }
    if last_is_temporary {
        TemporaryLineAction::ReplaceLast
    } else {
        TemporaryLineAction::Append
    }
}

/// ECHO-INPUT 抑制档的虚拟回显行账本（`suppressedEchoRows` + `logicalLineCount` + `deletedLines`）。
///
/// 只在 VM 线程、显示行锁内读写（Kotlin `synchronized(displayLines)`，`:2074,2218`）；
/// Rust 单线程宿主无需锁，装配侧保证单生产纪律。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SuppressedEchoLedger {
    /// 表尾连续虚拟回显行数（`suppressedEchoRows`，`:2059`）；每轮输入 +1，打印发生时归零。
    suppressed_echo_rows: i32,
    /// 逻辑行计数（`logicalLineCount`，LINECOUNT 口径）；虚拟行与真行对称回退。
    logical_line_count: i64,
    /// 删除量记账（`deletedLines`，收尾 `deletedLines -= argNum` 的对称侧）。
    deleted_lines: i64,
}

impl SuppressedEchoLedger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn suppressed_echo_rows(&self) -> i32 {
        self.suppressed_echo_rows
    }
    pub fn logical_line_count(&self) -> i64 {
        self.logical_line_count
    }
    pub fn deleted_lines(&self) -> i64 {
        self.deleted_lines
    }

    /// `noteSuppressedEchoLine()`（`:2073-2080`）：本轮输入记一笔虚拟回显，
    /// `suppressedEchoRows` 饱和在 `i32::MAX`（防溢出，`:2075-2077`），`logicalLineCount++`。
    pub fn note_suppressed_echo_line(&mut self) {
        if self.suppressed_echo_rows < i32::MAX {
            self.suppressed_echo_rows += 1;
        }
        self.logical_line_count += 1;
    }

    /// 真实打印发生（`appendGroup`）：表尾虚拟回显深度归零，旧账不再参与后续 CLEARLINE 折算。
    /// 锚：`host/LineBufferConsoleSink.kt:2061-2063`（「打印一旦发生，深度归零」）。
    pub fn note_real_print(&mut self) {
        self.suppressed_echo_rows = 0;
    }

    /// `consumeSuppressedEchoLocked(count)`（`:2259-2268`）。
    ///
    /// 返回真正要摘的**显示行数**：
    /// - `None`：整次删除都花在虚拟行上（折算后为 0），调用方不得再进 `deleteRowsLocked`
    ///   （否则触发 `CLEARLINE 0` 在 MaxLog 恰满时摘最旧行的怪癖，`:2250-2251`）。
    /// - `Some(effective)`：余量交给真行表；`count<=0` 或无虚拟行时原样返回 `Some(count)`
    ///   （`CLEARLINE 0`/负数有独立收尾行为，不被账本吃掉，`:2248-2249`）。
    pub fn consume(&mut self, count: i32) -> Option<i32> {
        if self.suppressed_echo_rows <= 0 || count <= 0 {
            return Some(count);
        }
        let consumed = count.min(self.suppressed_echo_rows);
        self.suppressed_echo_rows -= consumed;
        // 每笔虚拟行在原版都是真行：logicalLineCount 与 deletedLines 两侧对称回退。
        self.logical_line_count -= consumed as i64;
        self.deleted_lines -= consumed as i64;
        let rest = count - consumed;
        if rest > 0 {
            Some(rest)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_line_decision_matches_last_line_state() {
        // 参数顺序 = (末行是否临时, 文本是否为空)。
        // 末行非临时 + 非空 ⇒ 追加临时行。
        assert_eq!(
            decide_temporary_line(false, false),
            TemporaryLineAction::Append
        );
        // 末行已是临时 + 非空 ⇒ 替换末行（连续 REUSELASTLINE 表现为替换）。
        assert_eq!(
            decide_temporary_line(true, false),
            TemporaryLineAction::ReplaceLast
        );
        // 空文本一律 no-op，即使末行是临时行（原版 `if (text.isEmpty()) return`）。
        assert_eq!(
            decide_temporary_line(true, true),
            TemporaryLineAction::NoOp
        );
        assert_eq!(
            decide_temporary_line(false, true),
            TemporaryLineAction::NoOp
        );
    }

    #[test]
    fn suppressed_echo_notes_and_consumes_tail_rows() {
        let mut led = SuppressedEchoLedger::new();
        led.note_suppressed_echo_line();
        led.note_suppressed_echo_line();
        assert_eq!(led.suppressed_echo_rows(), 2);
        assert_eq!(led.logical_line_count(), 2);

        // CLEARLINE 1：先折掉 1 笔虚拟行，余 0 ⇒ None（不进真行删除）。
        assert_eq!(led.consume(1), None);
        assert_eq!(led.suppressed_echo_rows(), 1);
        assert_eq!(led.logical_line_count(), 1);
        assert_eq!(led.deleted_lines(), -1);

        // 再 CLEARLINE 5：折掉剩余 1 笔，余 4 交真行表。
        assert_eq!(led.consume(5), Some(4));
        assert_eq!(led.suppressed_echo_rows(), 0);
        assert_eq!(led.logical_line_count(), 0);
        assert_eq!(led.deleted_lines(), -2);
    }

    #[test]
    fn suppressed_echo_zero_and_negative_count_pass_through() {
        let mut led = SuppressedEchoLedger::new();
        led.note_suppressed_echo_line();
        // count<=0 不折算（CLEARLINE 0 / 负数独立收尾）。
        assert_eq!(led.consume(0), Some(0));
        assert_eq!(led.consume(-3), Some(-3));
        assert_eq!(led.suppressed_echo_rows(), 1);
        // 无虚拟行时原样返回。
        let mut empty = SuppressedEchoLedger::new();
        assert_eq!(empty.consume(4), Some(4));
    }

    #[test]
    fn real_print_resets_echo_depth() {
        let mut led = SuppressedEchoLedger::new();
        led.note_suppressed_echo_line();
        led.note_suppressed_echo_line();
        led.note_real_print();
        assert_eq!(led.suppressed_echo_rows(), 0);
        // 打印后 CLEARLINE 不再折虚拟账，整笔交真行表。
        assert_eq!(led.consume(2), Some(2));
    }
}
