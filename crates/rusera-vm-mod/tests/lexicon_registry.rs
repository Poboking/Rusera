//! W26-L5 `mod/LexiconRegistry.kt` 定向单测（防重复牌堆 / 原子批 / 前缀清场）。
use std::collections::VecDeque;

use rusera_vm_mod::{LexiconEntry, LexiconRegistry, LexiconRng};

/// 脚本化随机源：按队列吐值，耗尽后恒 0（确定性可复现）。
struct ScriptedRng {
    draws: std::cell::RefCell<VecDeque<i64>>,
}

impl ScriptedRng {
    fn new(draws: &[i64]) -> Self {
        Self { draws: std::cell::RefCell::new(draws.iter().copied().collect()) }
    }
}

impl LexiconRng for ScriptedRng {
    fn next(&self, _total_weight: i64) -> i64 {
        self.draws.borrow_mut().pop_front().unwrap_or(0)
    }
}

fn entry(text: &str, weight: i64) -> LexiconEntry {
    LexiconEntry::new(text, weight).unwrap()
}

#[test]
fn anti_repeat_deck_uses_each_once_then_resets() {
    let mut reg = LexiconRegistry::new(ScriptedRng::new(&[]));
    reg.define("s", &[entry("a", 1), entry("b", 1), entry("c", 1)]).unwrap();

    let seq: Vec<String> = (0..3)
        .map(|_| reg.pick("s").unwrap().unwrap())
        .collect();
    assert_eq!(seq, vec!["a", "b", "c"]);
    assert_eq!(reg.reshuffle_count("s"), 1); // 抽尽瞬间整栈重置
    assert_eq!(reg.pick("s").unwrap().unwrap(), "a"); // 新轮首抽
}

#[test]
fn weight_sum_overflow_fails_closed_without_consuming_a_draw() {
    let mut reg = LexiconRegistry::new(ScriptedRng::new(&[0]));
    reg.define(
        "s",
        &[entry("huge", i64::MAX), entry("one", 1)],
    )
    .unwrap();
    assert!(reg.pick("s").unwrap_err().0.contains("溢出"));
}

#[test]
fn weighted_draw_uses_cumulative_bucket() {
    let mut reg = LexiconRegistry::new(ScriptedRng::new(&[5]));
    reg.define("s", &[entry("a", 1), entry("b", 9)]).unwrap();
    assert_eq!(reg.pick("s").unwrap().unwrap(), "b"); // 5 落在 b 的累计区间 [1,10)
}

#[test]
fn batch_duplicate_is_atomic_and_cross_define_dup_rejected() {
    let mut reg = LexiconRegistry::new(ScriptedRng::new(&[]));
    let err = reg.define("s", &[entry("a", 1), entry("a", 1)]);
    assert!(err.is_err());
    assert!(reg.entries("s").is_empty(), "批内重复整批不落");

    reg.define("s", &[entry("a", 1), entry("b", 1)]).unwrap();
    assert!(reg.define("s", &[entry("a", 1)]).is_err());
    assert_eq!(reg.entries("s"), vec!["a", "b"]);
}

#[test]
fn unknown_slot_and_empty_pool_are_none_without_rng() {
    let mut reg = LexiconRegistry::new(ScriptedRng::new(&[]));
    assert_eq!(reg.pick("missing").unwrap(), None);
    assert!(reg.entries("missing").is_empty());
    assert_eq!(reg.reshuffle_count("missing"), 0);

    reg.define("empty", &[]).unwrap(); // 空池占位
    assert_eq!(reg.pick("empty").unwrap(), None);
}

#[test]
fn evict_prefix_removes_whole_package_slots() {
    let mut reg = LexiconRegistry::new(ScriptedRng::new(&[]));
    reg.define("pkgA/s", &[entry("a", 1)]).unwrap();
    reg.define("pkgB/s", &[entry("b", 1)]).unwrap();
    assert_eq!(reg.evict_prefix("pkgA/"), 1);
    assert!(reg.entries("pkgA/s").is_empty());
    assert_eq!(reg.entries("pkgB/s"), vec!["b"]);
    assert_eq!(reg.evict_prefix("pkgA/"), 0); // 幂等
}

#[test]
fn invalid_entry_rejected() {
    assert!(LexiconEntry::new("x", 0).is_err());
    assert!(LexiconEntry::new("  ", 1).is_err());
}
