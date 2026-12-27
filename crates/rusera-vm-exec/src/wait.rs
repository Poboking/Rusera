//! W2-wire：等待规格（`WaitSpec`）与输入结果写回的纯语义。
//!
//! 与 `rusera-vm-input::wait::{WaitState, WaitValue}` 一对一映射；exec 只依赖
//! 数据类型，不持有 `WaitMachine`（状态机归 session 持有）。
//!
//! 语义锚：
//! - `INPUT` 数值输入写 `RESULT:0`：`ProcessRuntime.kt` `Process.InputInteger`、
//!   C# `EmueraConsole.cs:1161-1173`（`IntValue`）。
//! - `INPUTS` 文本输入写 `RESULTS:0`：C# `EmueraConsole.cs:1224-1233`、`Process.cs:339-343`。
//! - 超时：`EmueraConsole.cs:1042-1080`（`endTimer`）/`:1003-1013`（`tickTimer`）。
#![forbid(unsafe_code)]

use rusera_vm_input::wait::{HitRegion, WaitState};

/// 输入等待规格（`Awaiting::Input` 的语义细化；由语句源按 pc 提供）。
///
/// 形状与 `rusera-vm-input::wait::WaitState` 对应，但 `Text` 额外携带
/// `max_len`（`INPUTS` 的最大长度；0 = 不限）与 `timeout_ms`（0 = 无超时）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaitSpec {
    /// `WAIT` / `WAITANYKEY`：任意确认键/点击。
    AnyKey,
    /// `FORCEWAIT` / `WAIT`：C# 均走 `ReadAnyKey(anykey: false, stopMesskip: ...)`，
    /// `InputType` 为 `EnterKey`；`FORCEWAIT` 的 `stop_mes_skip=true` 打断消息跳过并清 `MesSkip`。
    /// C# `FunctionIdentifier.cs:773-784`、`EmueraConsole.cs:834-847,1502-1515`。
    EnterKey {
        /// 是否打断 `MesSkip`（`FORCEWAIT=true`，`WAIT=false`）。
        stop_mes_skip: bool,
    },
    /// `INPUTS`：文本输入，`max_len == 0` 表示不限长，写到 `RESULTS:0`。
    Text { max_len: usize, timeout_ms: u64 },
    /// `INPUT`：闭区间 `min..=max` 的整数输入，`timeout_ms == 0` 表示无超时，写到 `RESULT:0`。
    Number { min: i64, max: i64, timeout_ms: u64 },
    /// 通用等键（`TINPUT`/`INPUTMOUSEKEY` 等）：回传键码写 `RESULT:0`。
    WaitKey,
    /// 按钮点击：只认左键 + 命中区 id，回传 id 写 `RESULT:0`。
    Click { regions: Vec<HitRegion> },
    /// `TWAIT` 第2参=0（EnterKey 形态）：任意确认键/点击提交即走，超时照走；不写 RESULT。
    /// 对应 C# `InputType.EnterKey`（`FunctionIdentifier.cs:814-821`），Rust 侧复用 AnyKey 确认面。
    TimedAnyKey { timeout_ms: u64 },
    /// `TWAIT` 第2参!=0（Void 形态）：键盘/点击提交无效，仅超时推进；不写 RESULT
    /// （C# `EmueraConsole.cs:1417-1420`：Void 输入分支直接 return，只有计时器到点推进）。
    Void { timeout_ms: u64 },
    /// 通用等键限时形态（`INPUTMOUSEKEY` 可选 `time`；当前 lowering 未接，预留超时形态）。
    TimedWaitKey { timeout_ms: u64 },
}

impl WaitSpec {
    /// 转为输入状态机的等待状态（`Input` 数值输入 → `Number`；文本 → `Text`）。
    pub fn to_wait_state(&self) -> WaitState {
        match self {
            WaitSpec::AnyKey => WaitState::AnyKey,
            WaitSpec::EnterKey { .. } => WaitState::EnterKey,
            WaitSpec::Text { .. } => WaitState::Text,
            WaitSpec::Number {
                min,
                max,
                timeout_ms,
            } => WaitState::Number {
                min: *min,
                max: *max,
                timeout_ms: *timeout_ms,
            },
            WaitSpec::WaitKey => WaitState::WaitKey,
            WaitSpec::Click { regions } => WaitState::Click {
                regions: regions.clone(),
            },
            WaitSpec::TimedAnyKey { timeout_ms } => WaitState::TimedEnterKey {
                timeout_ms: *timeout_ms,
            },
            WaitSpec::Void { timeout_ms } => WaitState::Void {
                timeout_ms: *timeout_ms,
            },
            WaitSpec::TimedWaitKey { timeout_ms } => WaitState::TimedWaitKey {
                timeout_ms: *timeout_ms,
            },
        }
    }

    /// 超时毫秒（0 = 无超时）；`Text` 的超时由 session 侧按同一判据检查。
    pub fn timeout_ms(&self) -> u64 {
        match self {
            WaitSpec::Text { timeout_ms, .. } => *timeout_ms,
            WaitSpec::Number { timeout_ms, .. } => *timeout_ms,
            WaitSpec::TimedAnyKey { timeout_ms }
            | WaitSpec::Void { timeout_ms }
            | WaitSpec::TimedWaitKey { timeout_ms } => *timeout_ms,
            _ => 0,
        }
    }
}

/// SEQUENCEINPUT 序列拆段（wait 进入时由 session 调用，纯函数、可独立测试）。
///
/// 权威语义（复刻 4.981 蛇版宿主，行号随参考树）：
/// - `macro_enabled == false`：整串作为**一个字面量段**提交，不拆 `\n`、不做宏展开。
///   C# `EmueraConsole.cs:1452-1453`（`changedByMouse || !inputMacroEnabled` → `text=[input]`）
///   + `:1475-1479`（`!inputMacroEnabled` → `RunEmueraProgram(input)` 整串字面提交）。
/// - `macro_enabled == true`：按换行分隔符拆段，逐段喂入下一次输入等待。
///   C# `EmueraConsole.cs:1470`（`input.Split(spliter, StringSplitOptions.None)`，
///   `spliter = ["\\n", "\r\n", "\n", "\r"]`，`:1424`）；Kotlin
///   `StatementExecutor.kt:5699`（`raw.split('\n')`，`SequenceInputState.submit`）。
///
/// 注意：macro=true 段内的输入宏展开（`%MACRO_PRESET:%` / `(...)` 的 `parseInput`，
/// C# `EmueraConsole.cs:1468-1469`）Rust 内核暂无输入宏引擎，当前按拆出的段字面入队，
/// 属宿主输入状态机缺口（见交付报告 TODO(verify)，动态命中 `USERCOM.ERB:177`）。
pub fn split_sequence_segments(raw: &str, macro_enabled: bool) -> Vec<String> {
    if !macro_enabled {
        // macro=false：官方不拆段（C# :1452-1453 / :1475-1479），整串原样一段。
        return vec![raw.to_string()];
    }
    // macro=true：复刻 C# spliter 集合（字面反斜杠+n、CRLF、LF、CR），最长匹配避免 CRLF 双拆。
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < raw.len() {
        let sep_len = if i + 1 < raw.len() && &raw[i..i + 2] == "\r\n" {
            Some(2usize)
        } else if raw[i..].starts_with("\\n") {
            Some(2)
        } else if raw[i..].starts_with('\n') || raw[i..].starts_with('\r') {
            Some(1)
        } else {
            None
        };
        if let Some(len) = sep_len {
            out.push(raw[start..i].to_string());
            i += len;
            start = i;
        } else {
            let ch_len = raw[i..].chars().next().map(char::len_utf8).unwrap_or(1);
            i += ch_len;
        }
    }
    // 末尾分隔符产生空段（C# StringSplitOptions.None / Kotlin split 均保留尾空段）；
    // 空段在 tick_wait_input 走 Number/Text 默认值口径。
    out.push(raw[start..].to_string());
    out
}

/// 文本截断：`max_len == 0` 不限长；按 UTF-16 code unit 截断，不拆代理对
/// （末尾落单的高代理项被丢弃，避免产生非法 UTF-16）。
pub fn truncate_utf16(units: &[u16], max_len: usize) -> Vec<u16> {
    if max_len == 0 || units.len() <= max_len {
        return units.to_vec();
    }
    let mut out = units[..max_len].to_vec();
    if let Some(&last) = out.last() {
        if (0xD800..=0xDBFF).contains(&last) {
            out.pop();
        }
    }
    out
}
