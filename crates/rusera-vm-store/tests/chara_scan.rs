//! W22-L2 定向回归：`VariableStore::find_chara_int/str` 角色表扫描辅助。
//!
//! 语义锚：C# `VariableEvaluator.cs:1469-1549`（槽位替换 + 正/反向扫描）、
//! Kotlin `VarMethods.kt:750-782`（elem=drop(1)、last 反向）。
//! 仅验证扫描循环本身；区间校验与错误文案在 exec 层（find_chara.rs）。
#![forbid(unsafe_code)]

use rusera_vm_store::VariableStore;
use rusera_vm_types::ErbStr;

fn write_int(store: &mut VariableStore, name: &str, idx: &[i64], value: i64) {
    let id = store.def_id(name).unwrap_or_else(|| panic!("missing system def {name}"));
    store.write_int_def(id, idx, value).expect("write int def");
}

fn write_str(store: &mut VariableStore, name: &str, idx: &[i64], value: &str) {
    let id = store.def_id(name).unwrap_or_else(|| panic!("missing system def {name}"));
    store
        .write_str_def(id, idx, &ErbStr::from_str(value))
        .expect("write str def");
}

fn three_slots() -> VariableStore {
    let mut store = VariableStore::new_system(3);
    for _ in 0..3 {
        store.add_chara_slot().expect("activate chara slot");
    }
    store
}

#[test]
fn find_chara_int_forward_reverse_elem_and_miss() {
    let mut store = three_slots();
    // TALENT[slot, 0] = [5, 7, 5]；elem=[0] 是角色位之后的固定分量下标。
    for (slot, v) in [(0i64, 5i64), (1, 7), (2, 5)] {
        write_int(&mut store, "TALENT", &[slot, 0], v);
    }
    let id = store.def_id("TALENT").unwrap();
    // 正向首命中槽 0。
    assert_eq!(
        store.find_chara_int(id, &[0], 5, 0, 3, false).unwrap(),
        Some(0)
    );
    // 反向末命中槽 2。
    assert_eq!(
        store.find_chara_int(id, &[0], 5, 0, 3, true).unwrap(),
        Some(2)
    );
    // 子区间 [1,3) 正向 → 槽 2。
    assert_eq!(
        store.find_chara_int(id, &[0], 5, 1, 3, false).unwrap(),
        Some(2)
    );
    // 未命中 → None（exec 转 -1）。
    assert_eq!(
        store.find_chara_int(id, &[0], 99, 0, 3, false).unwrap(),
        None
    );
    // 空区间 → None。
    assert_eq!(
        store.find_chara_int(id, &[0], 5, 2, 2, false).unwrap(),
        None
    );
}

#[test]
fn find_chara_str_forward_reverse() {
    let mut store = three_slots();
    // CALLNAME[slot] = [Hero, Mage, Hero]；一维角色变量 elem 为空。
    for (slot, name) in [(0i64, "Hero"), (1, "Mage"), (2, "Hero")] {
        write_str(&mut store, "CALLNAME", &[slot], name);
    }
    let id = store.def_id("CALLNAME").unwrap();
    assert_eq!(
        store.find_chara_str(id, &[], &ErbStr::from_str("Hero"), 0, 3, false).unwrap(),
        Some(0)
    );
    assert_eq!(
        store.find_chara_str(id, &[], &ErbStr::from_str("Hero"), 0, 3, true).unwrap(),
        Some(2)
    );
    assert_eq!(
        store.find_chara_str(id, &[], &ErbStr::from_str("Zzz"), 0, 3, false).unwrap(),
        None
    );
}
