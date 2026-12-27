//! guest 端编程面：`ModGuest` trait、命令缓冲、错误码与 ABI 打包工具。
//!
//! 第一方扩展直接用 Rust trait 实现本模块，由 [`crate::rusera_mod!`] 宏
//! 生成 wasm 导出符号；不存在 Kotlin 反射、类加载或 Java 序列化面。

use crate::abi::MAX_HOOK_NAME_BYTES;
use crate::commands::{encode_commands, Command};
use crate::host::{self, HostError};
use crate::wire::{Reader, WireError, Writer};

/// guest 主动返回的错误（码恒为正数；宿主侧以“负返回值”解码）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModGuestError {
    code: i32,
}

impl ModGuestError {
    /// 构造：任何非正输入都归一到 `1`，保证打包后的返回值符号位稳定为负。
    pub fn new(code: i32) -> Self {
        Self {
            code: if code <= 0 { 1 } else { code },
        }
    }

    /// 宿主拒绝时携带的负错误码转正。
    pub fn from_host(e: HostError) -> Self {
        Self::new(e.as_guest_code())
    }

    pub fn code(self) -> i32 {
        self.code
    }

    /// 未知 hook 名。
    pub fn invalid_hook() -> Self {
        Self::new(0x1001)
    }

    /// 状态载荷不合法。
    pub fn bad_state() -> Self {
        Self::new(0x1002)
    }

    /// 内部错误。
    pub fn internal() -> Self {
        Self::new(0x1003)
    }

    /// 本地命令无法编码为协议合法字节。
    pub fn invalid_command() -> Self {
        Self::new(0x1004)
    }
}

impl core::fmt::Display for ModGuestError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "guest error {}", self.code)
    }
}

impl std::error::Error for ModGuestError {}

/// 事务式命令缓冲：收集副作用，[`CommandBuffer::flush`] 一次提交。
#[derive(Debug, Default, Clone)]
pub struct CommandBuffer {
    cmds: Vec<Command>,
}

impl CommandBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn log(&mut self, level: u8, message: impl Into<String>) {
        self.cmds.push(Command::Log {
            level,
            message: message.into(),
        });
    }

    pub fn write_console(&mut self, line: impl Into<String>) {
        self.cmds.push(Command::WriteConsole(line.into()));
    }

    pub fn set_var(&mut self, name: impl Into<String>, value: i64) {
        self.cmds.push(Command::SetVar {
            name: name.into(),
            value,
        });
    }

    pub fn schedule(&mut self, delay: u64, name: impl Into<String>) {
        self.cmds.push(Command::Schedule {
            delay,
            name: name.into(),
        });
    }

    pub fn notify(&mut self, channel: impl Into<String>, payload: impl Into<Vec<u8>>) {
        self.cmds.push(Command::Notify {
            channel: channel.into(),
            payload: payload.into(),
        });
    }

    pub fn pending(&self) -> &[Command] {
        &self.cmds
    }

    pub fn len(&self) -> usize {
        self.cmds.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cmds.is_empty()
    }

    pub fn clear(&mut self) {
        self.cmds.clear();
    }

    /// 当前缓冲的 wire 字节（供 Mock host / 单测检查）。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        encode_commands(&self.cmds)
    }

    /// 提交整批命令；成功才清空，被宿主拒绝则保留并返回错误。
    pub fn flush(&mut self) -> Result<(), ModGuestError> {
        if self.cmds.is_empty() {
            return Ok(());
        }
        let bytes = encode_commands(&self.cmds).map_err(|_| ModGuestError::invalid_command())?;
        host::emit_commands(&bytes).map_err(ModGuestError::from_host)?;
        self.cmds.clear();
        Ok(())
    }
}

/// guest 程序的 Rust 第一方面。高频扩展走编译期 trait 实现。
pub trait ModGuest: Sized + 'static {
    /// 内部状态语义版本；热替换时宿主据此选择迁移链。
    const STATE_SCHEMA: u16;

    fn new() -> Self;

    /// 实例初始化；可经 `out` 发命令。
    fn init(&mut self, out: &mut CommandBuffer) -> Result<(), ModGuestError>;

    /// 名称为 `hook` 的具名入口（manifest `hooks` 声明过才会被宿主调用）。
    fn on_hook(
        &mut self,
        hook: &str,
        input: &[u8],
        out: &mut CommandBuffer,
    ) -> Result<Vec<u8>, ModGuestError>;

    /// 导出内部状态（原始字节，schema 由宿主信封携带）。
    fn snapshot(&self) -> Vec<u8>;

    /// 从迁移后的状态字节恢复。
    fn restore(&mut self, data: &[u8]) -> Result<(), ModGuestError>;
}

/// 把输出字节泄漏成 ABIs 的 `i64` 打包指针（低 32 位 ptr | 高 32 位 len）；
/// 空输出返回 `0`。宿主读完调用 `rusera_free` 归还。
#[doc(hidden)]
pub fn pack_ok(bytes: &[u8]) -> i64 {
    if bytes.is_empty() {
        return 0;
    }
    let boxed = bytes.to_vec().into_boxed_slice();
    let ptr = boxed.as_ptr() as u64 & 0xFFFF_FFFF;
    let len = boxed.len() as u64;
    core::mem::forget(boxed);
    ((len << 32) | ptr) as i64
}

/// 把错误码打成负的 `i64` 返回值。
#[doc(hidden)]
pub fn pack_error(code: i32) -> i64 {
    // 0 也按 1 处理：返回值 0 在输出打包协议里表示“空成功”。
    let magnitude = code.unsigned_abs().max(1);
    -(magnitude.min(i32::MAX as u32) as i64)
}

/// hook 入口的输入线协议：`u16 name_len | name | payload`。
pub fn encode_hook_input(hook: &str, payload: &[u8]) -> Result<Vec<u8>, WireError> {
    let name = hook.as_bytes();
    if name.is_empty() || name.len() > MAX_HOOK_NAME_BYTES {
        return Err(WireError::InvalidField("hook name"));
    }
    let mut w = Writer::with_capacity(2 + name.len() + payload.len());
    w.put_u16(name.len() as u16);
    w.put_bytes(name);
    w.put_bytes(payload);
    Ok(w.into_bytes())
}

/// 解析 hook 入口输入；host 侧同源调用做格式校验。
pub fn decode_hook_input(bytes: &[u8]) -> Result<(&str, &[u8]), WireError> {
    let mut r = Reader::new(bytes);
    let name_len = r.get_u16()? as usize;
    if name_len == 0 || name_len > MAX_HOOK_NAME_BYTES {
        return Err(WireError::InvalidField("hook name"));
    }
    let name = core::str::from_utf8(r.get_bytes(name_len)?).map_err(|_| WireError::BadUtf8)?;
    let payload = r.take_remaining();
    Ok((name, payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_input_roundtrip_and_rejects_bad_name() {
        let bytes = encode_hook_input("greet", b"payload").unwrap();
        let (name, payload) = decode_hook_input(&bytes).unwrap();
        assert_eq!(name, "greet");
        assert_eq!(payload, b"payload");
        assert_eq!(
            decode_hook_input(&[0, 0]),
            Err(WireError::InvalidField("hook name"))
        );
        assert_eq!(decode_hook_input(&[1]), Err(WireError::UnexpectedEof));
        assert_eq!(
            encode_hook_input("", b""),
            Err(WireError::InvalidField("hook name"))
        );
    }

    #[test]
    fn pack_ok_empty_is_zero_and_nonempty_packs_len_high() {
        assert_eq!(pack_ok(&[]), 0);
        let packed = pack_ok(&[1, 2, 3]);
        assert!(packed > 0);
        assert_eq!((packed as u64) >> 32, 3);
        // 只有在真正的 wasm32 guest 里低 32 位才等于完整指针；原生测试宿主是 64 位，
        // 截断后的指针不能解引用（3 字节泄漏仅限单测进程，随进程结束回收）。
        #[cfg(target_arch = "wasm32")]
        {
            let ptr = (packed as u64 & 0xFFFF_FFFF) as *mut u8;
            let raw = core::ptr::slice_from_raw_parts_mut(ptr, 3);
            unsafe {
                drop(Box::from_raw(raw));
            }
        }
    }

    #[test]
    fn pack_error_normalizes_positive_code() {
        assert_eq!(pack_error(1), -1);
        assert_eq!(pack_error(-3), -3);
        assert_eq!(pack_error(0), -1);
    }

    #[test]
    fn command_buffer_collects_and_encodes() {
        let mut cb = CommandBuffer::new();
        cb.log(2, "l");
        cb.write_console("c");
        cb.set_var("v", 1);
        cb.schedule(5, "s");
        cb.notify("n", vec![1]);
        assert_eq!(cb.len(), 5);
        assert!(!cb.is_empty());
        // 没有安装 host 时原生 flush 被宿主拒绝（ERR_BAD_ARGS），缓冲保留。
        assert!(cb.flush().is_err());
        assert_eq!(cb.len(), 5);
        let bytes = cb.encode().unwrap();
        let decoded = crate::commands::decode_commands(&bytes, 16).unwrap();
        assert_eq!(decoded.len(), 5);
    }

    #[test]
    fn guest_error_codes_do_not_collide_with_host_error_space() {
        let host_codes = 1..=6;
        let guest_codes = [
            ModGuestError::invalid_hook().code(),
            ModGuestError::bad_state().code(),
            ModGuestError::internal().code(),
            ModGuestError::invalid_command().code(),
        ];
        assert!(guest_codes.iter().all(|code| *code > 0 && *code < 0x2000));
        assert!(guest_codes.iter().all(|code| !host_codes.contains(code)));
        assert_eq!(ModGuestError::from_host(HostError(-4)).code(), 4);
    }
}
