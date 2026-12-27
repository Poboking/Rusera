//! 事务式命令流：guest 在 hook/init 里把所有副作用攒成命令，一次性
//! `host_emit_commands` 交给宿主；宿主先整批校验，guest 正常返回后才应用到世界，
//! 中途 trap / 拒绝 / 错误一律整批丢弃。

use crate::abi::{
    CAP_CONSOLE_WRITE, CAP_LOG, CAP_NOTIFY, CAP_SCHEDULE, CAP_VAR_WRITE, MAX_COMMAND_PAYLOAD_BYTES,
    MAX_COMMAND_STR_BYTES,
};
use crate::wire::{Reader, WireError, Writer};

const TAG_LOG: u8 = 1;
const TAG_WRITE_CONSOLE: u8 = 2;
const TAG_SET_VAR: u8 = 3;
const TAG_SCHEDULE: u8 = 4;
const TAG_NOTIFY: u8 = 5;

/// 宿主默认的命令数上限（manifest 的 `limits.max_commands_per_flush` 可覆盖）。
pub const DEFAULT_MAX_COMMANDS_PER_FLUSH: usize = 256;
/// 单次命令流最多携带的命令条数（防御性协议硬上限，不是游戏语义）。
pub const MAX_COMMANDS_ABSOLUTE: usize = 16_384;

/// 一条可应用的命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// 写宿主日志。
    Log { level: u8, message: String },
    /// 写游戏控制台一行。
    WriteConsole(String),
    /// 设置引擎变量。
    SetVar { name: String, value: i64 },
    /// 预约 `delay` 个 tick 后触发具名事件。
    Schedule { delay: u64, name: String },
    /// 向具名通道发通知。
    Notify { channel: String, payload: Vec<u8> },
}

impl Command {
    /// 该命令要求 guest 在 manifest 声明的能力。
    pub fn required_capability(&self) -> &'static str {
        match self {
            Command::Log { .. } => CAP_LOG,
            Command::WriteConsole(_) => CAP_CONSOLE_WRITE,
            Command::SetVar { .. } => CAP_VAR_WRITE,
            Command::Schedule { .. } => CAP_SCHEDULE,
            Command::Notify { .. } => CAP_NOTIFY,
        }
    }

    /// 能力被拒时写进宿主审计记录的动作名。
    pub fn action_name(&self) -> &'static str {
        match self {
            Command::Log { .. } => "cmd.log",
            Command::WriteConsole(_) => "cmd.console.write",
            Command::SetVar { .. } => "cmd.var.write",
            Command::Schedule { .. } => "cmd.schedule",
            Command::Notify { .. } => "cmd.notify",
        }
    }
}

impl Command {
    fn encode_into(&self, w: &mut Writer) -> Result<(), WireError> {
        match self {
            Command::Log { level, message } => {
                w.put_u8(TAG_LOG);
                w.put_u8(*level);
                if message.len() > MAX_COMMAND_STR_BYTES {
                    return Err(WireError::TooLarge);
                }
                w.put_str(message)?;
            }
            Command::WriteConsole(s) => {
                w.put_u8(TAG_WRITE_CONSOLE);
                if s.len() > MAX_COMMAND_STR_BYTES {
                    return Err(WireError::TooLarge);
                }
                w.put_str(s)?;
            }
            Command::SetVar { name, value } => {
                w.put_u8(TAG_SET_VAR);
                if name.is_empty() {
                    return Err(WireError::InvalidField("var name"));
                }
                if name.len() > MAX_COMMAND_STR_BYTES {
                    return Err(WireError::TooLarge);
                }
                w.put_str(name)?;
                w.put_i64(*value);
            }
            Command::Schedule { delay, name } => {
                w.put_u8(TAG_SCHEDULE);
                w.put_u64(*delay);
                if name.is_empty() {
                    return Err(WireError::InvalidField("schedule name"));
                }
                if name.len() > MAX_COMMAND_STR_BYTES {
                    return Err(WireError::TooLarge);
                }
                w.put_str(name)?;
            }
            Command::Notify { channel, payload } => {
                w.put_u8(TAG_NOTIFY);
                if channel.is_empty() {
                    return Err(WireError::InvalidField("notify channel"));
                }
                if channel.len() > MAX_COMMAND_STR_BYTES || payload.len() > MAX_COMMAND_PAYLOAD_BYTES {
                    return Err(WireError::TooLarge);
                }
                w.put_str(channel)?;
                w.put_blob(payload)?;
            }
        }
        Ok(())
    }
}

/// 编码整批命令：`count: u32` + 逐条记录。
pub fn encode_commands(cmds: &[Command]) -> Result<Vec<u8>, WireError> {
    if cmds.len() > MAX_COMMANDS_ABSOLUTE {
        return Err(WireError::TooManyCommands {
            max: MAX_COMMANDS_ABSOLUTE,
            got: cmds.len(),
        });
    }
    let mut w = Writer::with_capacity(4 + cmds.len().saturating_mul(16));
    w.put_u32(cmds.len() as u32);
    for c in cmds {
        c.encode_into(&mut w)?;
    }
    Ok(w.into_bytes())
}

/// 解码整批命令；`max_commands` 由调用方（宿主）给定，
/// 超过上限或输入有残留字节都视为非法流。
pub fn decode_commands(bytes: &[u8], max_commands: usize) -> Result<Vec<Command>, WireError> {
    let mut r = Reader::new(bytes);
    let count = r.get_u32()? as usize;
    if count > max_commands || count > MAX_COMMANDS_ABSOLUTE {
        return Err(WireError::TooManyCommands {
            max: max_commands.min(MAX_COMMANDS_ABSOLUTE),
            got: count,
        });
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let tag = r.get_u8()?;
        let cmd = match tag {
            TAG_LOG => {
                let level = r.get_u8()?;
                let message = r.get_str(MAX_COMMAND_STR_BYTES)?;
                Command::Log { level, message }
            }
            TAG_WRITE_CONSOLE => Command::WriteConsole(r.get_str(MAX_COMMAND_STR_BYTES)?),
            TAG_SET_VAR => {
                let name = r.get_str(MAX_COMMAND_STR_BYTES)?;
                if name.is_empty() {
                    return Err(WireError::InvalidField("var name"));
                }
                let value = r.get_i64()?;
                Command::SetVar { name, value }
            }
            TAG_SCHEDULE => {
                let delay = r.get_u64()?;
                let name = r.get_str(MAX_COMMAND_STR_BYTES)?;
                if name.is_empty() {
                    return Err(WireError::InvalidField("schedule name"));
                }
                Command::Schedule { delay, name }
            }
            TAG_NOTIFY => {
                let channel = r.get_str(MAX_COMMAND_STR_BYTES)?;
                if channel.is_empty() {
                    return Err(WireError::InvalidField("notify channel"));
                }
                let payload = r.get_blob(MAX_COMMAND_PAYLOAD_BYTES)?.to_vec();
                Command::Notify { channel, payload }
            }
            other => return Err(WireError::UnknownTag(other)),
        };
        out.push(cmd);
    }
    r.finish()?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<Command> {
        vec![
            Command::Log {
                level: 2,
                message: "hi".into(),
            },
            Command::WriteConsole("控制台".into()),
            Command::SetVar {
                name: "affection".into(),
                value: 42,
            },
            Command::Schedule {
                delay: 10,
                name: "hello.ping".into(),
            },
            Command::Notify {
                channel: "hello.greet".into(),
                payload: vec![1, 2, 3],
            },
        ]
    }

    #[test]
    fn all_command_variants_roundtrip() {
        let cmds = sample();
        let bytes = encode_commands(&cmds).unwrap();
        let decoded = decode_commands(&bytes, 16).unwrap();
        assert_eq!(decoded, cmds);
    }

    #[test]
    fn decode_rejects_over_limit_truncation_trailing_and_unknown_tag() {
        let bytes = encode_commands(&sample()).unwrap();
        assert_eq!(
            decode_commands(&bytes, 4),
            Err(WireError::TooManyCommands { max: 4, got: 5 })
        );
        assert_eq!(
            decode_commands(&bytes[..bytes.len() - 1], 16),
            Err(WireError::UnexpectedEof)
        );
        let mut extra = bytes.clone();
        extra.push(0);
        assert_eq!(decode_commands(&extra, 16), Err(WireError::TrailingBytes));
        let unknown = {
            let mut w = Writer::new();
            w.put_u32(1);
            w.put_u8(99);
            w.into_bytes()
        };
        assert_eq!(
            decode_commands(&unknown, 16),
            Err(WireError::UnknownTag(99))
        );
    }

    #[test]
    fn decode_rejects_empty_required_fields() {
        let cmds = vec![Command::SetVar {
            name: String::new(),
            value: 1,
        }];
        assert_eq!(
            encode_commands(&cmds),
            Err(WireError::InvalidField("var name"))
        );
        let mut w = Writer::new();
        w.put_u32(1);
        w.put_u8(TAG_SET_VAR);
        w.put_str("").unwrap();
        w.put_i64(1);
        let bytes = w.into_bytes();
        assert_eq!(
            decode_commands(&bytes, 16),
            Err(WireError::InvalidField("var name"))
        );
    }

    #[test]
    fn requirement_mapping_matches_capabilities() {
        assert_eq!(sample()[0].required_capability(), "log");
        assert_eq!(sample()[1].required_capability(), "console.write");
        assert_eq!(sample()[2].required_capability(), "var.write");
        assert_eq!(sample()[3].required_capability(), "schedule");
        assert_eq!(sample()[4].required_capability(), "notify");
    }

    #[test]
    fn encoder_rejects_fields_decoder_would_reject() {
        let bad = [
            Command::Schedule { delay: 0, name: String::new() },
            Command::Notify { channel: String::new(), payload: vec![] },
            Command::Log { level: 0, message: "x".repeat(MAX_COMMAND_STR_BYTES + 1) },
            Command::Notify {
                channel: "x".into(),
                payload: vec![0; MAX_COMMAND_PAYLOAD_BYTES + 1],
            },
        ];
        for command in bad {
            assert!(encode_commands(&[command]).is_err());
        }
        let too_many = vec![Command::WriteConsole(String::new()); MAX_COMMANDS_ABSOLUTE + 1];
        assert!(matches!(
            encode_commands(&too_many),
            Err(WireError::TooManyCommands { .. })
        ));
    }
}
