//! W26-L5 `mod/WitnessFrame.kt` + `WitnessFrameReader.kt` 定向单测。
use std::cell::Cell;
use std::collections::HashMap;

use rusera_vm_mod::{WitnessFrameReader, WitnessLayout, WitnessStoreReader};

struct FakeStore {
    count: i32,
    values: HashMap<(String, Vec<i64>), i64>,
    calls: Cell<u32>,
}

impl FakeStore {
    fn new(count: i32) -> Self {
        Self { count, values: HashMap::new(), calls: Cell::new(0) }
    }
    fn set(&mut self, var: &str, idx: &[i64], value: i64) {
        self.values.insert((var.to_string(), idx.to_vec()), value);
    }
}

impl WitnessStoreReader for FakeStore {
    fn read_int(&self, var_name: &str, indices: &[i64]) -> Option<i64> {
        self.calls.set(self.calls.get() + 1);
        self.values
            .get(&(var_name.to_string(), indices.to_vec()))
            .copied()
    }
    fn chara_count(&self) -> Option<i32> {
        Some(self.count)
    }
}

fn layout(max_members: usize) -> WitnessLayout {
    WitnessLayout::new(
        Some(1),
        vec![("rel".to_string(), 2)],
        "CFLAG",
        "TARGET",
        "DAY",
        "TIME",
        0,
        "witness",
        max_members,
    )
    .unwrap()
}

#[test]
fn frame_collects_same_position_members_and_relations() {
    let mut store = FakeStore::new(5);
    store.set("TARGET", &[0], 2);
    store.set("CFLAG", &[2, 1], 7); // 锚点位置
    store.set("CFLAG", &[0, 1], 7);
    store.set("CFLAG", &[1, 1], 9); // 不同位置
    store.set("CFLAG", &[3, 1], 7);
    store.set("CFLAG", &[4, 1], 7);
    store.set("CFLAG", &[0, 2], 10);
    store.set("CFLAG", &[3, 2], 30);
    store.set("CFLAG", &[4, 2], 40);
    store.set("DAY", &[0], 12);
    store.set("TIME", &[0], 3);

    let reader = WitnessFrameReader::new(&store, layout(32));
    let frame = reader.read().expect("应产出帧");

    assert_eq!(frame.anchor, 2);
    assert_eq!(frame.target_position, 7);
    assert_eq!(frame.day, Some(12));
    assert_eq!(frame.time, Some(3));
    assert_eq!(frame.witness_nos(), vec![0, 3, 4]);
    assert!(!frame.truncated);
    assert_eq!(
        frame.metadata(),
        vec![
            ("witness".to_string(), "0,3,4".to_string()),
            ("witnessCount".to_string(), "3".to_string()),
            ("target".to_string(), "2".to_string()),
            ("targetPos".to_string(), "7".to_string()),
            ("day".to_string(), "12".to_string()),
            ("time".to_string(), "3".to_string()),
            ("witness.rel".to_string(), "0:10,3:30,4:40".to_string()),
        ]
    );
}

#[test]
fn disabled_layout_reads_nothing() {
    let store = FakeStore::new(5);
    let reader = WitnessFrameReader::new(&store, WitnessLayout::disabled());
    assert!(!reader.enabled());
    assert!(reader.read().is_none());
    assert_eq!(store.calls.get(), 0);
}

#[test]
fn truncation_keeps_smallest_chara_nos_and_flags() {
    let mut store = FakeStore::new(5);
    store.set("TARGET", &[0], 2);
    store.set("CFLAG", &[2, 1], 7);
    for no in [0_i64, 3, 4] {
        store.set("CFLAG", &[no, 1], 7);
        store.set("CFLAG", &[no, 2], no * 10);
    }
    let reader = WitnessFrameReader::new(&store, layout(2));
    let frame = reader.read().expect("应产出帧");
    assert_eq!(frame.witness_nos(), vec![0, 3]);
    assert!(frame.truncated);
    assert_eq!(
        frame.metadata().iter().find(|(k, _)| k == "witness.rel").unwrap().1,
        "0:0,3:30"
    );
}

#[test]
fn invalid_anchor_returns_none_without_half_frame() {
    let mut store = FakeStore::new(5);
    store.set("TARGET", &[0], 9); // 越界角色号
    store.set("CFLAG", &[9, 1], 7);
    let reader = WitnessFrameReader::new(&store, layout(32));
    assert!(reader.read().is_none());
}

#[test]
fn layout_rejects_bad_slot_name_and_zero_max() {
    assert!(WitnessLayout::new(
        Some(1),
        vec![("1bad".to_string(), 2)],
        "CFLAG", "TARGET", "DAY", "TIME", 0, "w", 32
    )
    .is_err());
    assert!(WitnessLayout::new(
        Some(1),
        vec![],
        "CFLAG", "TARGET", "DAY", "TIME", 0, "w", 0
    )
    .is_err());
}
