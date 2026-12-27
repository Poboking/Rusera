//! 测试探针 guest：直接驱动 `rusera` 宿主导入，覆盖 SDK 高级 API 才能触达的边界
//! （跨 mod / 旧代际句柄、原始命令字节、越界访问 trap、未知 op）。
//!
//! 由 `rusera-mod-wasm/tests/e2e.rs` 装载；manifest 需声明 hooks：
//! `open`, `raw_get`, `raw_set`, `emit`, `oob`, `bad_op`。

use rusera_mod_sdk::host::{self, Handle};
use rusera_mod_sdk::prelude::*;

pub struct ProbeGuest {
    trap_snapshot: bool,
}

impl ModGuest for ProbeGuest {
    const STATE_SCHEMA: u16 = 1;

    fn new() -> Self {
        Self { trap_snapshot: false }
    }

    fn init(&mut self, out: &mut CommandBuffer) -> Result<(), ModGuestError> {
        out.write_console("probe ready");
        out.flush()
    }

    fn on_hook(
        &mut self,
        hook: &str,
        input: &[u8],
        _out: &mut CommandBuffer,
    ) -> Result<Vec<u8>, ModGuestError> {
        match hook {
            // 输入：变量名 UTF-8。输出：句柄 id（8 字节 LE）。
            "open" => {
                let name = core::str::from_utf8(input).map_err(|_| ModGuestError::bad_state())?;
                let h = handle_open_var(name).map_err(ModGuestError::from_host)?;
                Ok(h.0.to_le_bytes().to_vec())
            }
            // 输入：句柄 id（8 字节 LE）。输出：变量值（8 字节 LE）。
            "raw_get" => {
                if input.len() != 8 {
                    return Err(ModGuestError::bad_state());
                }
                let mut a = [0u8; 8];
                a.copy_from_slice(input);
                let h = Handle(u64::from_le_bytes(a));
                host::handle_call(h, OP_VAR_GET, &[], 8).map_err(ModGuestError::from_host)
            }
            // 输入：句柄 id（8 LE）|| 值（8 LE）。
            "raw_set" => {
                if input.len() != 16 {
                    return Err(ModGuestError::bad_state());
                }
                let mut a = [0u8; 8];
                a.copy_from_slice(&input[0..8]);
                let h = Handle(u64::from_le_bytes(a));
                host::handle_call(h, OP_VAR_SET, &input[8..16], 0)
                    .map_err(ModGuestError::from_host)?;
                Ok(Vec::new())
            }
            // 输入：原始命令 wire 字节，直接走 host_emit_commands。
            "emit" => {
                host::emit_commands(input).map_err(ModGuestError::from_host)?;
                Ok(Vec::new())
            }
            // 直接导入写日志/写变量/开句柄后 trap：宿主必须整笔回滚这三类副作用。
            "mutate_then_trap" => {
                if input.len() != 16 {
                    return Err(ModGuestError::bad_state());
                }
                let mut id = [0u8; 8];
                id.copy_from_slice(&input[..8]);
                let h = Handle(u64::from_le_bytes(id));
                host::log(2, "transaction must roll back");
                host::handle_call(h, OP_VAR_SET, &input[8..16], 0)
                    .map_err(ModGuestError::from_host)?;
                let _new_handle = handle_open_var("affection").map_err(ModGuestError::from_host)?;
                panic!("probe transaction rollback trap");
            }
            "arm_snapshot_trap" => {
                self.trap_snapshot = true;
                Ok(Vec::new())
            }
            // 越界读：越过线性内存末尾，wasmi 应报 trap 而非宿主崩溃。
            "oob" => {
                let addr = core::hint::black_box(0xFFFF_FF00u32);
                let _ = unsafe { core::ptr::read_volatile(addr as *const u8) };
                Ok(Vec::new())
            }
            // 未知句柄 op=99：宿主应回 ERR_BAD_ARGS(-4) → guest code 4。
            "bad_op" => {
                if input.len() != 8 {
                    return Err(ModGuestError::bad_state());
                }
                let mut a = [0u8; 8];
                a.copy_from_slice(input);
                let h = Handle(u64::from_le_bytes(a));
                host::handle_call(h, 99, &[], 0).map_err(ModGuestError::from_host)?;
                Ok(Vec::new())
            }
            _ => Err(ModGuestError::invalid_hook()),
        }
    }

    fn snapshot(&self) -> Vec<u8> {
        if self.trap_snapshot {
            panic!("probe snapshot trap");
        }
        Vec::new()
    }

    fn restore(&mut self, _data: &[u8]) -> Result<(), ModGuestError> {
        Ok(())
    }
}

rusera_mod!(ProbeGuest);
