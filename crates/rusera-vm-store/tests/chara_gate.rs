//! W22-L2 定向回归：CSTR 角色字符串数组的**槽维边界**（真实 suite step45 阻塞形 `CSTR:0:140`）。
//!
//! 语义锚（逐条）：
//! - CSTR 一维字符串槽维默认 100：`ConstantData.cs:248-251`（`CharacterStrArrayLength` 默认 100），
//!   `ConstantData.cs:508-510` 由 `VariableSize.csv` 的 `CSTR,100` 设定；
//!   `CharacterData.cs:212-213` 经 `CharacterVarLength` 暴露为 `new int[1]{ CharacterStrArrayLength[code] }`。
//! - 越界校验：`CharaVariableToken.cs:62-64`，`arguments[1] >= sizes[0]` → 错误标号 "2"
//!   （`Lang.cs:1622` `OoRCharaVarArg`；文案虽含「角色登记编号」，arg_no=2 实指第一数组维槽位）。
//! - Kotlin 同口径：`VariableStore.kt:2183-2190` 按 `col.sizes[0]` 校验槽位。
//! - 故槽 140 ≥ CSTR 维 100 在 C# / Kotlin / Rust 均抛 arg2 越界；**不得**放宽、白名单或回退空串。
//!
//! 注：Rust SoA 存储的**角色位**闸（arg1）按预分配容量 `chars.count`（`store.rs`
//! `check_flat_inner`），`chara_active` 仅表活跃登记数（CHARANUM / 扫描）。该口径由
//! `var_oracle` Kotlin 回放与 `vectors` / `named_families` / `chara` 等既有用例锁定，
//! 与 C# `CharacterList.Count` 的映射差异属独立对齐议题，不在本笔 CSTR:140 内改动。
#![forbid(unsafe_code)]

use rusera_vm_store::{StoreFault, VariableStore};
use rusera_vm_types::ErbStr;

fn cstr_id(store: &VariableStore) -> u32 {
    store.def_id("CSTR").expect("system def CSTR")
}

#[test]
fn cstr_slot_dimension_oor_throws_arg2_at_100_and_140() {
    let mut store = VariableStore::new_system(256);
    store.add_chara_slot().expect("activate chara0");
    let id = cstr_id(&store);

    // 边界槽 99（dim=100）读写合法。
    store
        .write_str_def(id, &[0, 99], &ErbStr::from_str("edge"))
        .expect("slot 99 within CSTR dim 100");
    assert_eq!(
        store.read_str_def(id, &[0, 99]).unwrap(),
        &ErbStr::from_str("edge")
    );

    // 槽 100 与 suite 阻塞形 140 均为 arg2 槽维越界（读/写同闸），不得回退空串或白名单。
    for slot in [100i64, 140] {
        let read_err = store.read_str_def(id, &[0, slot]).unwrap_err();
        assert!(
            matches!(read_err, StoreFault::CharaOor { arg_no: 2, val: v, .. } if v == slot),
            "read slot {slot} must be arg2 dimension OoR, got {read_err:?}"
        );
        let write_err = store
            .write_str_def(id, &[0, slot], &ErbStr::from_str("x"))
            .unwrap_err();
        assert!(
            matches!(write_err, StoreFault::CharaOor { arg_no: 2, val: v, .. } if v == slot),
            "write slot {slot} must be arg2 dimension OoR, got {write_err:?}"
        );
    }
}