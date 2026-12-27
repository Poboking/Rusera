//! 报告层小工具：JSON 字符串转义、blocked 错误解析、UTC 时间格式化。

use rusera_vm_session::SessionError;
use rusera_vm_types::ErbError;

/// 返回带双引号的 JSON 字符串字面量（含转义）。
pub fn json_string(s: &str) -> String {
    serde_json::to_string(s).expect("serializing a string cannot fail")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockInfo {
    /// 错误类别（`Exec/UnsupportedStatement` 等）。
    pub kind: String,
    /// 完整显示文本。
    pub message: String,
    /// 从消息中解析出的指令地址（支持 `at 83802`）。
    pub pc: Option<u64>,
    /// 从 `unsupported opcode X` 解析出的操作码/语句名。
    pub gap: Option<String>,
    /// ErbError 自带行号。
    pub line: Option<i64>,
}

impl BlockInfo {
    pub fn from_session_error(err: &SessionError) -> Self {
        let mut message = err.to_string();
        let mut kind = match err {
            SessionError::Adapter(_) => "Adapter".to_string(),
            SessionError::Call(_) => "Call".to_string(),
            SessionError::Erb(_) => "Erb".to_string(),
            SessionError::Busy(_) => "Busy".to_string(),
        };
        let mut line = None;
        if let Some(erb) = err.erb() {
            match erb {
                ErbError::Exec { kind: k, line: l, .. } => {
                    kind = format!("Exec/{k:?}");
                    if *l > 0 {
                        line = Some(*l as i64);
                    }
                }
                ErbError::Code { kind: k, line: l, .. } => {
                    kind = format!("Code/{k:?}");
                    if *l > 0 {
                        line = Some(*l as i64);
                    }
                }
                ErbError::Internal { at, .. } => kind = format!("Internal/{at}"),
                ErbError::Aborted => kind = "Aborted".to_string(),
                _ => {}
            }
        }
        // 空文案兜底：CallError/ErbError 的 message 为空时 Display 只剩 "code:Other: "
        // 这类信封/类别前缀（r19 冒烟 B：`call error: code:Other: `）。追加结构化 Debug
        // 字段，让 blocked.json 可自解释；只在 realturn 报告层兜底，不动 exec/session。
        if is_empty_detail(&message) {
            message = format!("{message} [debug] {err:?}");
        }
        // 优先使用 ErbError 的稳定显示文本（不含 SessionError 前缀）解析。
        let parse_text = err
            .erb()
            .map(|e| e.display_text())
            .unwrap_or_else(|| message.clone());
        Self {
            kind,
            message,
            pc: parse_pc(&parse_text),
            gap: parse_gap(&parse_text),
            line,
        }
    }
}

/// 错误 Display 是否只剩信封/类别标签而无正文（如 `call error: code:Other: `）。
fn is_empty_detail(display: &str) -> bool {
    let t = display.trim();
    if !t.ends_with(':') {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    lower.contains("error:")
        || lower.contains("code:")
        || lower.contains("exec:")
        || lower.contains("internal:")
}

/// 解析 `... at <十进制>`（也接受 `at 0x<十六进制>`），以及真实 erbc 的
/// `unmapped erbc pc <十进制>` 形式。
pub fn parse_pc(message: &str) -> Option<u64> {
    for marker in [" at ", "erbc pc "] {
        if let Some(idx) = message.find(marker) {
            let rest = &message[idx + marker.len()..];
            let token: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            let parsed = if let Some(hex) =
                token.strip_prefix("0x").or_else(|| token.strip_prefix("0X"))
            {
                u64::from_str_radix(hex, 16).ok()
            } else {
                token.parse::<u64>().ok()
            };
            if parsed.is_some() {
                return parsed;
            }
        }
    }
    None
}

/// 解析 `unsupported opcode <X>` 的 `<X>`；其它消息返回 `None`。
pub fn parse_gap(message: &str) -> Option<String> {
    let idx = message.find("unsupported opcode ")?;
    let rest = &message[idx + "unsupported opcode ".len()..];
    let token: String = rest
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != '(' && *c != ')' && *c != ',')
        .collect();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

/// Unix 毫秒 → RFC3339 UTC（毫秒精度），不依赖 chrono。
pub fn rfc3339_utc(epoch_ms: u128) -> String {
    let secs = (epoch_ms / 1000) as i64;
    let millis = (epoch_ms % 1000) as u32;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if mo <= 2 { 1 } else { 0 };
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}.{millis:03}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_escape_handles_quotes_controls_and_unicode() {
        assert_eq!(json_string("a\"b\\c\n\u{1}主"), "\"a\\\"b\\\\c\\n\\u0001主\"");
        assert_eq!(json_string(""), "\"\"");
    }

    #[test]
    fn parse_pc_and_gap_from_unsupported_opcode_message() {
        let msg = "exec:UnsupportedStatement: unsupported opcode THROW at 83802";
        assert_eq!(parse_pc(msg), Some(83802));
        assert_eq!(parse_gap(msg), Some("THROW".to_string()));
        assert_eq!(parse_pc("no address"), None);
        assert_eq!(parse_gap("other error"), None);
        assert_eq!(parse_pc("pc at 0x1f"), Some(31));
        let real = "call error: exec:UnsupportedStatement: unmapped erbc pc 8578 (flat stmt 9358): statement `CLEARLINE` (tag 1) not mapped in M0 runtime: NoFields";
        assert_eq!(parse_pc(real), Some(8578));
        assert_eq!(parse_pc("display pc 12 without an address marker"), None);
    }

    #[test]
    fn empty_call_error_message_appends_debug_fields() {
        let err = SessionError::Call(rusera_vm_exec::CallError::Erb(ErbError::Code {
            kind: rusera_vm_types::CodeErrorKind::Other,
            message: rusera_vm_types::ErbStr::empty(),
            line: 0,
        }));
        let info = BlockInfo::from_session_error(&err);
        assert!(info.message.contains("[debug]"), "{}", info.message);
        assert!(info.message.contains("Other"), "{}", info.message);
        assert_eq!(info.kind, "Code/Other");
    }

    #[test]
    fn nonempty_error_message_not_debug_enriched() {
        let err = SessionError::Erb(ErbError::Code {
            kind: rusera_vm_types::CodeErrorKind::Other,
            message: rusera_vm_types::ErbStr::from_str("数组越界"),
            line: 3,
        });
        let info = BlockInfo::from_session_error(&err);
        assert!(!info.message.contains("[debug]"), "{}", info.message);
        assert!(info.message.contains("数组越界"), "{}", info.message);
        assert_eq!(info.kind, "Code/Other");
        assert_eq!(info.line, Some(3));
    }

    #[test]
    fn rfc3339_utc_known_epochs() {
        assert_eq!(rfc3339_utc(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(rfc3339_utc(1_700_000_000_123), "2023-11-14T22:13:20.123Z");
    }
}
