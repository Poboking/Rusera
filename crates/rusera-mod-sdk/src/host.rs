//! guest 侧宿主 API 桥接。
//!
//! - `wasm32` 目标：真实调用 `rusera` 模块的宿主导入函数。
//! - 原生目标：走 [`NativeHost`] 线程局部桥，仅用于 SDK 自身单测 / Mock host；
//!   宿主 crate 不依赖这条路径。

use crate::abi::{ERR_BAD_ARGS, OP_VAR_GET, OP_VAR_SET};

/// 宿主拒绝 / 失败的错误码（负值，对应 [`crate::abi`] 里的 `ERR_*`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostError(pub i32);

impl HostError {
    /// 转为正整数 guest 错误码（`-1` → `1`），让 guest 的 `i64` 返回值符号位
    /// 只用来区分“成功/错误”，不会和指针混淆。
    pub fn as_guest_code(self) -> i32 {
        if self.0 < 0 {
            -self.0
        } else {
            self.0
        }
    }
}

impl core::fmt::Display for HostError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "host error {}", self.0)
    }
}

impl std::error::Error for HostError {}

/// 宿主分配的不透明句柄 id（>0）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Handle(pub u64);

impl Handle {
    /// 读变量：8 字节 LE i64。要求能力 `var.read`。
    pub fn var_get(self) -> Result<i64, HostError> {
        let out = handle_call(self, OP_VAR_GET, &[], 8)?;
        if out.len() != 8 {
            return Err(HostError(ERR_BAD_ARGS));
        }
        let mut a = [0u8; 8];
        a.copy_from_slice(&out);
        Ok(i64::from_le_bytes(a))
    }

    /// 写变量：8 字节 LE i64。要求能力 `var.write`。
    pub fn var_set(self, value: i64) -> Result<(), HostError> {
        handle_call(self, OP_VAR_SET, &value.to_le_bytes(), 0)?;
        Ok(())
    }
}

/// 写宿主日志（能力 `log`）。
pub fn log(level: u8, message: &str) {
    let bytes = message.as_bytes();
    let (ptr, len) = ptr_len(bytes);
    #[cfg(target_arch = "wasm32")]
    unsafe {
        sys::host_log(level as u32, ptr, len);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (ptr, len);
        native_call((), |h| h.log(level, message));
    }
}

/// 一次性提交整批命令字节；host 返回 `>=0` 表示已受理，`<0` 是 [`HostError`] 码。
pub fn emit_commands(bytes: &[u8]) -> Result<(), HostError> {
    let (ptr, len) = ptr_len(bytes);
    #[cfg(target_arch = "wasm32")]
    {
        let rc = unsafe { sys::host_emit_commands(ptr, len) };
        if rc < 0 {
            Err(HostError(rc))
        } else {
            Ok(())
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (ptr, len);
        let rc = native_call(ERR_BAD_ARGS, |h| h.emit_commands(bytes));
        if rc < 0 {
            Err(HostError(rc))
        } else {
            Ok(())
        }
    }
}

/// 打开变量句柄（能力 `handle.var`；变量不存在返回 `ERR_NOT_FOUND`）。
pub fn handle_open_var(name: &str) -> Result<Handle, HostError> {
    let kind = crate::abi::HANDLE_KIND_VAR.as_bytes();
    let name_bytes = name.as_bytes();
    let (kp, kl) = ptr_len(kind);
    let (np, nl) = ptr_len(name_bytes);
    #[cfg(target_arch = "wasm32")]
    {
        let rc = unsafe { sys::host_handle_open(kp, kl, np, nl) };
        if rc > 0 {
            Ok(Handle(rc as u64))
        } else {
            Err(HostError(rc as i32))
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (kp, kl, np, nl);
        let rc = native_call(
            ERR_BAD_ARGS as i64,
            |h| h.handle_open(crate::abi::HANDLE_KIND_VAR, name),
        );
        if rc > 0 {
            Ok(Handle(rc as u64))
        } else {
            Err(HostError(rc as i32))
        }
    }
}

/// 句柄调用：`>=0` 是写入输出缓冲的字节数，`<0` 是 [`HostError`] 码。
pub fn handle_call(
    handle: Handle,
    op: u32,
    input: &[u8],
    out_cap: usize,
) -> Result<Vec<u8>, HostError> {
    #[cfg(target_arch = "wasm32")]
    {
        let mut out = vec![0u8; out_cap];
        let (in_ptr, in_len) = ptr_len(input);
        let out_ptr = if out_cap == 0 { 0 } else { out.as_mut_ptr() as u32 };
        let rc = unsafe {
            sys::host_handle_call(
                handle.0 as i64,
                op,
                in_ptr,
                in_len,
                out_ptr,
                out_cap as u32,
            )
        };
        if rc < 0 {
            return Err(HostError(rc));
        }
        let rc = rc as usize;
        if rc > out_cap {
            return Err(HostError(ERR_BAD_ARGS));
        }
        out.truncate(rc);
        Ok(out)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let rc = native_call(Err(ERR_BAD_ARGS), |h| {
            h.handle_call(handle.0, op, input, out_cap)
        })
        .map_err(HostError)?;
        if rc.len() > out_cap {
            return Err(HostError(ERR_BAD_ARGS));
        }
        Ok(rc)
    }
}

#[cfg(target_arch = "wasm32")]
fn ptr_len(bytes: &[u8]) -> (u32, u32) {
    if bytes.is_empty() {
        (0, 0)
    } else {
        (bytes.as_ptr() as u32, bytes.len() as u32)
    }
}

/// 原生目标没有 wasm 线性内存：导出/导入侧的指针打包一律填 0，
/// 那些分支只走 [`NativeHost`] Mock 桥。
#[cfg(not(target_arch = "wasm32"))]
fn ptr_len(_bytes: &[u8]) -> (u32, u32) {
    (0, 0)
}

#[cfg(target_arch = "wasm32")]
mod sys {
    #[link(wasm_import_module = "rusera")]
    extern "C" {
        pub fn host_log(level: u32, ptr: u32, len: u32);
        pub fn host_emit_commands(ptr: u32, len: u32) -> i32;
        pub fn host_handle_open(
            kind_ptr: u32,
            kind_len: u32,
            name_ptr: u32,
            name_len: u32,
        ) -> i64;
        pub fn host_handle_call(
            handle: i64,
            op: u32,
            in_ptr: u32,
            in_len: u32,
            out_ptr: u32,
            out_cap: u32,
        ) -> i32;
    }
}

// ---------------------------------------------------------------------------
// 原生 Mock host 桥（只有非 wasm 目标编译）
// ---------------------------------------------------------------------------

/// SDK 原生单测 / Mock runner 用的宿主接口；真实宿主不实现它。
#[cfg(not(target_arch = "wasm32"))]
pub trait NativeHost {
    fn log(&mut self, level: u8, message: &str);
    fn emit_commands(&mut self, bytes: &[u8]) -> i32;
    fn handle_open(&mut self, kind: &str, name: &str) -> i64;
    fn handle_call(
        &mut self,
        handle: u64,
        op: u32,
        input: &[u8],
        out_cap: usize,
    ) -> Result<Vec<u8>, i32>;
}

#[cfg(not(target_arch = "wasm32"))]
std::thread_local! {
    static NATIVE_HOST: std::cell::RefCell<Option<Box<dyn NativeHost>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(not(target_arch = "wasm32"))]
struct NativeHostGuard;

#[cfg(not(target_arch = "wasm32"))]
impl Drop for NativeHostGuard {
    fn drop(&mut self) {
        NATIVE_HOST.with(|c| *c.borrow_mut() = None);
    }
}

/// 在当前线程安装一个 Mock host，执行 `f` 后必然卸载（panic 也会卸载）。
#[cfg(not(target_arch = "wasm32"))]
pub fn with_native_host<R>(host: Box<dyn NativeHost>, f: impl FnOnce() -> R) -> R {
    NATIVE_HOST.with(|c| *c.borrow_mut() = Some(host));
    let _guard = NativeHostGuard;
    f()
}

#[cfg(not(target_arch = "wasm32"))]
fn native_call<R>(fallback: R, f: impl FnOnce(&mut dyn NativeHost) -> R) -> R {
    NATIVE_HOST.with(|c| match c.try_borrow_mut() {
        Ok(mut slot) => match slot.as_mut() {
            Some(h) => f(h.as_mut()),
            None => fallback,
        },
        Err(_) => fallback,
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::commands::Command;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Default)]
    struct MockState {
        logs: Vec<(u8, String)>,
        emitted: Vec<Vec<u8>>,
        vars: std::collections::BTreeMap<String, i64>,
        handles: Vec<(u64, String, String)>,
        next_id: u64,
        deny_emit: bool,
    }

    struct MockHost {
        state: Rc<RefCell<MockState>>,
    }

    impl NativeHost for MockHost {
        fn log(&mut self, level: u8, message: &str) {
            self.state.borrow_mut().logs.push((level, message.to_string()));
        }
        fn emit_commands(&mut self, bytes: &[u8]) -> i32 {
            let mut s = self.state.borrow_mut();
            if s.deny_emit {
                return crate::abi::ERR_DENIED;
            }
            s.emitted.push(bytes.to_vec());
            bytes.len() as i32
        }
        fn handle_open(&mut self, kind: &str, name: &str) -> i64 {
            let mut s = self.state.borrow_mut();
            if kind != "var" || !s.vars.contains_key(name) {
                return crate::abi::ERR_DENIED as i64;
            }
            s.next_id += 1;
            let id = s.next_id;
            s.handles.push((id, kind.to_string(), name.to_string()));
            id as i64
        }
        fn handle_call(
            &mut self,
            handle: u64,
            op: u32,
            input: &[u8],
            out_cap: usize,
        ) -> Result<Vec<u8>, i32> {
            let mut s = self.state.borrow_mut();
            let name = s
                .handles
                .iter()
                .find(|(id, _, _)| *id == handle)
                .map(|(_, _, n)| n.clone())
                .ok_or(crate::abi::ERR_INVALID_HANDLE)?;
            match op {
                OP_VAR_GET => {
                    if out_cap < 8 {
                        return Err(crate::abi::ERR_BAD_ARGS);
                    }
                    Ok(s.vars.get(&name).copied().unwrap_or(0).to_le_bytes().to_vec())
                }
                OP_VAR_SET => {
                    if input.len() != 8 {
                        return Err(crate::abi::ERR_BAD_ARGS);
                    }
                    let mut a = [0u8; 8];
                    a.copy_from_slice(input);
                    s.vars.insert(name, i64::from_le_bytes(a));
                    Ok(Vec::new())
                }
                _ => Err(crate::abi::ERR_BAD_ARGS),
            }
        }
    }

    #[test]
    fn native_mock_host_roundtrips_handles_and_logs() {
        let state = Rc::new(RefCell::new(MockState {
            vars: [("affection".to_string(), 7i64)].into_iter().collect(),
            ..MockState::default()
        }));
        let host = MockHost {
            state: state.clone(),
        };
        let h = with_native_host(Box::new(host), || {
            log(3, "hello");
            let h = handle_open_var("affection").unwrap();
            assert_eq!(h.var_get().unwrap(), 7);
            h.var_set(9).unwrap();
            let cmds =
                crate::commands::encode_commands(&[Command::WriteConsole("x".into())]).unwrap();
            emit_commands(&cmds).unwrap();
            h
        });
        let s = state.borrow();
        assert_eq!(s.logs, vec![(3, "hello".to_string())]);
        assert_eq!(s.vars["affection"], 9);
        assert_eq!(s.emitted.len(), 1);
        assert!(s.handles.iter().any(|(id, _, _)| *id == h.0));
    }

    #[test]
    fn host_error_codes_are_positive_in_guest_space() {
        let state = Rc::new(RefCell::new(MockState {
            deny_emit: true,
            ..MockState::default()
        }));
        let host = MockHost { state };
        let err = with_native_host(Box::new(host), || emit_commands(&[0, 0, 0, 0]).unwrap_err());
        assert_eq!(err.0, crate::abi::ERR_DENIED);
        assert_eq!(err.as_guest_code(), 1);
    }
}
