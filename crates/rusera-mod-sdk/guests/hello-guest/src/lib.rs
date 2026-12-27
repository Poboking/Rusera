//! 第一方 WASM guest 示例（Rust）：覆盖 M5b 全链所需的最小语义面。
//!
//! 两个构建产物共用一份源码：
//! - 默认：`state_schema = 1`，内部字段 `bonus` 语义是“奖励分”；
//! - `--features state-v2`：`state_schema = 2`，同一字段语义改为“奖励分×2”
//!   （由宿主侧 `SnapshotMigrator` 在热替换时做 1→2 语义迁移）。

use rusera_mod_sdk::host;
use rusera_mod_sdk::prelude::*;

#[cfg(not(feature = "state-v2"))]
const STATE_SCHEMA: u16 = 1;
#[cfg(feature = "state-v2")]
const STATE_SCHEMA: u16 = 2;

pub struct HelloGuest {
    counter: i64,
    /// v1：奖励分；v2：奖励分的 2 倍（语义随 schema 改变）。
    bonus: i64,
    cached_handle: i64,
}

impl HelloGuest {
    fn counter_bytes(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(16);
        v.extend_from_slice(&self.counter.to_le_bytes());
        v.extend_from_slice(&self.bonus.to_le_bytes());
        v
    }
}

impl ModGuest for HelloGuest {
    const STATE_SCHEMA: u16 = STATE_SCHEMA;

    fn new() -> Self {
        Self {
            counter: 0,
            bonus: 5,
            cached_handle: -1,
        }
    }

    fn init(&mut self, out: &mut CommandBuffer) -> Result<(), ModGuestError> {
        // 直接走 host_log 导入，覆盖“日志导入 + log 能力”这条面。
        host::log(2, "hello-guest init");
        #[cfg(not(feature = "state-v2"))]
        out.write_console("hello-guest ready (v1)");
        #[cfg(feature = "state-v2")]
        out.write_console("hello-guest ready (v2)");
        out.flush()
    }

    fn on_hook(
        &mut self,
        hook: &str,
        _input: &[u8],
        out: &mut CommandBuffer,
    ) -> Result<Vec<u8>, ModGuestError> {
        match hook {
            "ping" => {
                out.notify("hello.ping", b"ok".to_vec());
                out.flush()?;
                Ok(b"pong".to_vec())
            }
            "greet" => {
                let handle = if self.cached_handle > 0 {
                    Handle(self.cached_handle as u64)
                } else {
                    let h = handle_open_var("affection").map_err(ModGuestError::from_host)?;
                    self.cached_handle = h.0 as i64;
                    h
                };
                // 热替换后沿用旧代际句柄会拿到宿主 ERR_STALE_HANDLE(-3) → guest code 3。
                let affection = handle.var_get().map_err(ModGuestError::from_host)?;
                out.log(2, format!("greet affection={affection} counter={}", self.counter));
                out.write_console(format!(
                    "hello affection={affection} counter={}",
                    self.counter
                ));
                out.set_var("affection", affection + 1);
                out.schedule(10, "hello.ping");
                out.notify("hello.greet", format!("affection={affection}").into_bytes());
                out.flush()?;
                self.counter += 1;
                Ok(self.counter.to_le_bytes().to_vec())
            }
            "counter" => {
                self.counter += 1;
                out.write_console(format!("counter={} bonus={}", self.counter, self.bonus));
                out.flush()?;
                Ok(self.counter_bytes())
            }
            "reset_handle" => {
                self.cached_handle = -1;
                Ok(Vec::new())
            }
            "trap" => panic!("hello-guest trap requested"),
            "loop" => {
                let mut x: i64 = 0;
                loop {
                    x = core::hint::black_box(x.wrapping_add(1));
                    if x == i64::MAX {
                        break;
                    }
                }
                Ok(Vec::new())
            }
            "hog" => {
                // 64 MiB 远超 manifest 的 memory 配额；try_reserve 在 memory.grow
                // 被宿主 ResourceLimiter 拒绝时返回 Err（或宿主直接以 MemoryLimit trap）。
                let mut v: Vec<u8> = Vec::new();
                match v.try_reserve_exact(64 * 1024 * 1024) {
                    Ok(()) => {
                        v.resize(64 * 1024 * 1024, 0);
                        self.counter += v.len() as i64;
                        Ok(Vec::new())
                    }
                    Err(_) => Err(ModGuestError::new(8)),
                }
            }
            "rogue" => {
                // 没有 var.write 能力时 flush 会被宿主机拒绝（ERR_DENIED=-1 → guest code 1），
                // 且 self.counter 自增在 flush 之后，不会发生。
                out.set_var("affection", 999);
                out.flush()?;
                self.counter += 100;
                Ok(Vec::new())
            }
            _ => Err(ModGuestError::invalid_hook()),
        }
    }

    fn snapshot(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(24);
        v.extend_from_slice(&self.counter.to_le_bytes());
        v.extend_from_slice(&self.bonus.to_le_bytes());
        v.extend_from_slice(&self.cached_handle.to_le_bytes());
        v
    }

    fn restore(&mut self, data: &[u8]) -> Result<(), ModGuestError> {
        if data.len() != 24 {
            return Err(ModGuestError::bad_state());
        }
        let mut a = [0u8; 8];
        a.copy_from_slice(&data[0..8]);
        self.counter = i64::from_le_bytes(a);
        a.copy_from_slice(&data[8..16]);
        self.bonus = i64::from_le_bytes(a);
        a.copy_from_slice(&data[16..24]);
        self.cached_handle = i64::from_le_bytes(a);
        Ok(())
    }
}

rusera_mod!(HelloGuest);
