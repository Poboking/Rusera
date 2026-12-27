//! 跨层共享的 SFMT19937 句柄。
//!
//! 语义锚：Kotlin `VariableStore.randProvider` 只有**一个** RNG（`ProcessRuntime.kt:840`），
//! 表达式 `RAND` 伪变量、PRINTDATA/STRDATA 选组与状态化 `RAND` 内建都消费同一条流。
//! Rust 侧宿主端口（`HostBundle.rng`）与执行器内建字段必须共享同一引擎状态，否则两股流
//! 各自播种、交错消费会立刻漂移。本类型用 `Arc<Mutex<Sfmt19937>>` 提供共享所有权。

use std::sync::{Arc, Mutex};

use crate::{Sfmt19937, SfmtState, RANDDATA_LEN};

/// 可克隆的共享 SFMT19937 句柄；克隆共享同一状态机。
#[derive(Clone, Debug)]
pub struct SharedRng {
    inner: Arc<Mutex<Sfmt19937>>,
}

impl Default for SharedRng {
    fn default() -> Self {
        Self::new(0)
    }
}

impl SharedRng {
    pub fn new(seed: u64) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Sfmt19937::new(seed))),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut Sfmt19937) -> R) -> R {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut guard)
    }

    pub fn reseed(&self, seed: u64) {
        self.with(|r| r.reseed(seed));
    }

    pub fn next_bound(&self, bound: i64) -> i64 {
        self.with(|r| r.next_bound(bound))
    }

    pub fn next_double(&self) -> f64 {
        self.with(|r| r.next_double())
    }

    pub fn export_state(&self) -> SfmtState {
        self.with(|r| r.export_state())
    }

    pub fn import_state(&self, state: &SfmtState) {
        self.with(|r| *r = Sfmt19937::import_state(state));
    }

    pub fn state_words(&self) -> [u64; RANDDATA_LEN] {
        self.with(|r| r.state_words())
    }

    pub fn load_state_words(&self, words: &[u64; RANDDATA_LEN]) {
        self.with(|r| r.load_state_words(words));
    }
}
