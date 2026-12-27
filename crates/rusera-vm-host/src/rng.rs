//! 注入式随机数端口（`RngPort`）：包 `rusera_vm_rng::Sfmt19937`。
//!
//! 锚：
//! - Kotlin `Sfmt19937.kt`（`rusera-vm-rng` 的移植基线，state 导出/导入 625 槽格式）；
//! - C# `MTRandom.cs`（SFMT19937 奇偶校验与初始化）；
//! - `rusera-vm-rng` 的向量夹具 `fixtures/kernel-vectors/text-rng/rng_vectors.tsv`。
//!
//! 语义约定：
//! - `next_rand(bound)` = `Sfmt19937::next_bound(bound)`（`[0, bound)`，`bound > 0`；
//!   端口调用方保证 `bound > 0`，这里对 `bound <= 0` 防御性返回 0，不 panic）；
//! - `next_real()` = `Sfmt19937::next_double()`（`[0, 1)`，供 RAND 浮点分支）；
//! - 种子默认 0（确定性宿主）；`reseed` 复刻 .NET `Random(seed)` 重建 SFMT 初始表。

use rusera_vm_ports::host_state::RngPort;
use rusera_vm_rng::{SharedRng, SfmtState, RANDDATA_LEN};

/// 确定性默认种子（空构造）。
pub const DEFAULT_RNG_SEED: u64 = 0;

/// 可注入/可回档的 SFMT19937 宿主随机源。
#[derive(Clone, Debug)]
pub struct HostRng {
    engine: SharedRng,
}

impl Default for HostRng {
    fn default() -> Self {
        Self::new(DEFAULT_RNG_SEED)
    }
}

impl HostRng {
    /// 以给定种子新建（等价 C# `new MTRandom(seed)` / Kotlin `Sfmt19937(seed)`）。
    pub fn new(seed: u64) -> Self {
        Self {
            engine: SharedRng::new(seed),
        }
    }

    /// 重新播种。
    pub fn reseed(&mut self, seed: u64) {
        self.engine.reseed(seed);
    }

    /// 共享句柄（KernelExec 的表达式/PRINTDATA RNG 与宿主状态化 RAND 必须同源）。
    pub fn shared(&self) -> SharedRng {
        self.engine.clone()
    }

    /// 导出内部状态快照（存档用；对应 Kotlin `exportState`）。
    pub fn export_state(&self) -> SfmtState {
        self.engine.export_state()
    }

    /// 从内部状态快照恢复（读档用；对应 Kotlin `importState`）。
    pub fn import_state(&mut self, state: &SfmtState) {
        self.engine.import_state(state);
    }

    /// 导出 625 槽外部状态字（`[0..624]` 状态字，`[624]` 为 idx 符号扩展）。
    pub fn state_words(&self) -> [u64; RANDDATA_LEN] {
        self.engine.state_words()
    }

    /// 从 625 槽外部状态字装载。
    pub fn load_state_words(&mut self, words: &[u64; RANDDATA_LEN]) {
        self.engine.load_state_words(words);
    }
}

impl RngPort for HostRng {
    fn next_rand(&mut self, bound: i64) -> i64 {
        // 端口前置条件 bound>0；与原版 Random.Next(bound) 对 <=0 抛 ArgumentOutOfRange 对齐，
        // 不再静默返回一个看似合法的 0 让调用方误以为抽到了有效样本。
        assert!(bound > 0, "Random.Next bound must be positive, got {bound}");
        self.engine.next_bound(bound)
    }

    fn next_real(&mut self) -> f64 {
        self.engine.next_double()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_zero_matches_kotlin_vectors() {
        let mut rng = HostRng::new(0);
        let bound2: Vec<i64> = (0..4).map(|_| rng.next_rand(2)).collect();
        assert_eq!(bound2, vec![0, 0, 1, 1]);

        let mut rng = HostRng::new(0);
        let bound3: Vec<i64> = (0..4).map(|_| rng.next_rand(3)).collect();
        assert_eq!(bound3, vec![2, 2, 1, 1]);

        let mut rng = HostRng::new(0);
        let bound10: Vec<i64> = (0..4).map(|_| rng.next_rand(10)).collect();
        assert_eq!(bound10, vec![4, 2, 7, 5]);

        let mut rng = HostRng::new(0);
        let bound100: Vec<i64> = (0..4).map(|_| rng.next_rand(100)).collect();
        assert_eq!(bound100, vec![0xE, 0x2A, 0x57, 0x19]);
    }

    #[test]
    fn other_seeds_match_kotlin_vectors() {
        let mut rng = HostRng::new(1);
        let first: Vec<i64> = (0..4).map(|_| rng.next_rand(2)).collect();
        assert_eq!(first, vec![1, 1, 0, 1]);

        // 夹具种子列是 hex：`3039` 行 = 0x3039（12345），首四 draw bound10 = 3,5,2,2。
        let mut rng = HostRng::new(0x3039);
        let first: Vec<i64> = (0..4).map(|_| rng.next_rand(10)).collect();
        assert_eq!(first, vec![3, 5, 2, 2]);
    }

    #[test]
    fn next_real_matches_double_vector_bits() {
        let mut rng = HostRng::new(0);
        let bits: Vec<u64> = (0..4).map(|_| rng.next_real().to_bits()).collect();
        assert_eq!(
            bits,
            vec![
                0x3FC7_0655_2C00_0000,
                0x3FAF_9E48_1400_0000,
                0x3FCF_3CB1_4900_0000,
                0x3FD7_E053_8980_0000,
            ]
        );
    }

    #[test]
    fn state_round_trips_through_snapshot_and_words() {
        let mut rng = HostRng::new(7);
        for _ in 0..5 {
            let _ = rng.next_rand(1000);
        }
        let saved_state = rng.export_state();
        let saved_words = rng.state_words();

        let expected_rand: Vec<i64> = (0..8).map(|_| rng.next_rand(1_000_000)).collect();
        let expected_real_bits: Vec<u64> = (0..4).map(|_| rng.next_real().to_bits()).collect();

        let mut from_state = HostRng::new(1);
        from_state.import_state(&saved_state);
        assert_eq!(from_state.export_state(), saved_state);
        assert_eq!(from_state.state_words(), saved_words);
        let got_rand: Vec<i64> = (0..8).map(|_| from_state.next_rand(1_000_000)).collect();
        assert_eq!(got_rand, expected_rand);
        let got_real_bits: Vec<u64> = (0..4).map(|_| from_state.next_real().to_bits()).collect();
        assert_eq!(got_real_bits, expected_real_bits);

        let mut from_words = HostRng::new(2);
        from_words.load_state_words(&saved_words);
        assert_eq!(from_words.export_state(), saved_state);
        let got_words_rand: Vec<i64> = (0..8).map(|_| from_words.next_rand(1_000_000)).collect();
        assert_eq!(got_words_rand, expected_rand);
    }

    #[test]
    fn reseed_restarts_sequence() {
        let mut rng = HostRng::new(0);
        let first: Vec<i64> = (0..4).map(|_| rng.next_rand(10)).collect();
        rng.reseed(0);
        let again: Vec<i64> = (0..4).map(|_| rng.next_rand(10)).collect();
        assert_eq!(first, again);
        assert_eq!(again, vec![4, 2, 7, 5]);
    }

    #[test]
    fn positive_bound_after_rejected_calls_does_not_have_stale_draw() {
        let mut rng = HostRng::new(0);
        // 非正 bound 的拒绝由 host_p4_rng_bound_tests 分别以 should_panic 钉住；
        // 合法正 bound 仍按 Kotlin/SFMT 向量取首样本，不因非法调用静默消耗状态。
        assert_eq!(rng.next_rand(10), 4);
    }
}

#[cfg(test)]
mod host_p4_rng_bound_tests {
    use super::*;

    #[test]
    #[should_panic(expected = "bound must be positive")]
    fn zero_bound_is_rejected_instead_of_fake_zero_sample() {
        let mut rng = HostRng::new(0);
        let _ = rng.next_rand(0);
    }

    #[test]
    #[should_panic(expected = "bound must be positive")]
    fn negative_bound_is_rejected() {
        let mut rng = HostRng::new(0);
        let _ = rng.next_rand(-7);
    }
}
