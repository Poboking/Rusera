//! 存档桥角色遍历对齐活跃登记数 + 装载激活往返。
//!
//! 旧 capture 按预分配容量 `store.chara_count()` 遍历未登记槽，严格读撞角色位闸
//! （W22-L2 实测先撞 `ISASSI:168`）。对齐后：
//! - capture 只遍历 `active_chara_count()`（C# 存档按 `CharacterList.Count`）；
//! - restore/apply 按存档角色块数激活登记表，再写角色块；
//! - 往返后未登记槽仍被角色位闸拒绝，不把容量当活跃。

use std::collections::BTreeSet;

use rusera_vm_save::bridge::{BridgeOptions, SaveBridge, SaveMeta, SaveScope};
use rusera_vm_save::{BinaryBody, Save};
use rusera_vm_store::{make_def, ErbStr, Storage, StoreFault, VariableStore};

fn build_store_with_two_active_slots() -> VariableStore {
    let mut defs = rusera_vm_store::system_defs();

    let c_int_col = defs
        .iter()
        .filter(|d| d.storage == Storage::CInt1)
        .map(|d| d.index + 1)
        .max()
        .unwrap_or(0);
    let mut ci = make_def("W23_CI", Storage::CInt1, c_int_col, &[100], true);
    ci.is_user = true;
    defs.push(ci);

    let c_str_col = defs
        .iter()
        .filter(|d| d.storage == Storage::CStr1)
        .map(|d| d.index + 1)
        .max()
        .unwrap_or(0);
    let mut cs = make_def("W23_CS", Storage::CStr1, c_str_col, &[100], true);
    cs.is_user = true;
    defs.push(cs);

    // 预分配容量 4，但只激活 2 个活跃角色。
    let mut store = VariableStore::from_defs(defs, 4);
    store.add_chara_slot().unwrap();
    store.add_chara_slot().unwrap();

    store.write_int("W23_CI", &[0, 0], 11).unwrap();
    store.write_int("W23_CI", &[1, 0], 22).unwrap();
    store.write_str("W23_CS", &[0, 0], &ErbStr::from_str("Hero")).unwrap();
    store
}

fn user_options() -> BridgeOptions {
    let mut set = BTreeSet::new();
    set.insert("W23_CI".to_string());
    set.insert("W23_CS".to_string());
    BridgeOptions { user_savedata: Some(set), ..Default::default() }
}

#[test]
fn capture_iterates_only_active_slots_and_restore_activates() {
    let store = build_store_with_two_active_slots();
    let opts = user_options();

    // capture 只产出 2 个角色块（容量 4、活跃 2），不遍历未登记槽。
    let saved = SaveBridge::capture(&store, SaveScope::Normal, SaveMeta::default(), &opts).unwrap();
    let Save::Binary(bin) = &saved else { panic!("expected binary save") };
    let BinaryBody::Normal { characters, .. } = &bin.body else { panic!("expected Normal body") };
    assert_eq!(characters.len(), 2);

    // 往返：restore 按块数激活 2 槽，值保留；pos2 仍非活跃、被角色位闸拒绝。
    let (_bytes, restored, report) =
        SaveBridge::roundtrip_store(&store, SaveScope::Normal, SaveMeta::default(), &opts).unwrap();
    assert_eq!(report.character_blocks, 2);
    assert_eq!(restored.active_chara_count(), 2);
    assert_eq!(restored.read_int("W23_CI", &[0, 0]).unwrap(), 11);
    assert_eq!(restored.read_int("W23_CI", &[1, 0]).unwrap(), 22);
    assert_eq!(restored.read_str("W23_CS", &[0, 0]).unwrap().to_string(), "Hero");

    let e = restored.read_int("W23_CI", &[2, 0]).unwrap_err();
    assert!(matches!(e, StoreFault::CharaOor { arg_no: 1, val: 2, .. }), "{e:?}");
}
