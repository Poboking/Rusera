//! 控制台块流的两值种类（零依赖共享权威）。
//!
//! `Text=0 / Newline=1` 是内核块流与 wire 的共同编码；`Button/Error` 属发射侧
//! 端口提示，不是块流/线格式取值，留在 `rusera-vm-ports::host_state::ConsolePrintKind`。

/// 块流/线协议可承载的片段种类。
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleChunkKind {
    /// 0：文本片段。
    Text = 0,
    /// 1：换行片段。
    Newline = 1,
}

impl ConsoleChunkKind {
    /// 稳定编码值。
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// 只接受两值编码；2/3 属端口扩展，不伪装成块流种类。
    pub const fn from_u8_value(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Text),
            1 => Some(Self::Newline),
            _ => None,
        }
    }
}
