//! `SaveBridge` 按 `system_save_in_binary` 统一分派文本档。
//!
//! 覆盖：
//! - `system_save_in_binary=false` 时 Normal/Global `capture` 产 [`Save::Text`]，经 `encode`/`decode`
//!   后 `apply` 写回 store（复用 text_normal/text_global，不复制映射）；
//! - 默认 `true` 仍产 [`Save::Binary`]（binary 路径零行为变化）；
//! - Var/CharVar 文本作用域 codec 未覆盖，明确报 `BridgeError::Shape`（不伪造成功）。
//!
//! 注：Normal 端到端往返用系统角色标量 `NO`（CInt0 经典槽，r8 text_normal 已验证映射）；
//! 顶层用户自定义 GInt1 高 index（≥60）的文本槽位归属属 text codec 层复核项，不在桥分派范围。

use std::collections::BTreeSet;

use rusera_vm_save::bridge::{BridgeError, BridgeOptions, SaveBridge, SaveMeta, SaveScope};
use rusera_vm_save::{decode, encode, Save};
use rusera_vm_store::{make_def, Storage, VariableStore};

fn text_options() -> BridgeOptions {
    BridgeOptions {
        user_savedata: None,
        system_save_in_binary: false,
        chara_positions: None,
        var_names: None,
        text_segments: rusera_vm_save::text::TextExtensionSegments::Classic6,
    }
}

fn binary_options() -> BridgeOptions {
    BridgeOptions::default()
}

/// 构造带一个顶层用户 Int 变量的 store（GInt1 槽位取系统表最大 index+1）。
/// 仅用于 binary 产出 / 子集透传断言（不做文本 apply 往返，避开 Normal 经典槽 index 边界）。
fn user_int_store(value: i64) -> (VariableStore, u32) {
    let mut defs = rusera_vm_store::system_defs();
    let next_col = defs
        .iter()
        .filter(|d| d.storage == Storage::GInt1)
        .map(|d| d.index + 1)
        .max()
        .unwrap_or(0);
    let id = defs.len() as u32;
    let mut def = make_def("W28_USR_INT", Storage::GInt1, next_col, &[4], true);
    def.is_user = true;
    defs.push(def);
    let mut store = VariableStore::from_defs(defs, 0);
    store.write_int_def(id, &[0], value).unwrap();
    (store, id)
}

#[test]
fn normal_text_capture_encode_decode_apply_roundtrip() {
    // 系统角色标量 NO（CInt0，经典角色槽 slot 0）；new_system(2) 预置 2 个角色容量。
    let mut src = VariableStore::new_system(2);
    src.set_active_chara_count(2).unwrap();
    let no_id = src.def_id("NO").expect("NO chara sysvar");
    src.write_int_def(no_id, &[0], 42).unwrap(); // pos=0（CInt0 rank0，下标仅角色位）

    let saved = SaveBridge::capture(&src, SaveScope::Normal, SaveMeta::default(), &text_options()).unwrap();
    assert!(matches!(saved, Save::Text(_)), "flag=false 应产 Save::Text");

    let decoded = decode(&encode(&saved)).unwrap();
    assert!(matches!(decoded, Save::Text(_)), "文本档经 encode/decode 仍为 Text");

    let defs = src.defs().to_vec();
    let mut dst = VariableStore::from_defs(defs, 2);
    let report = SaveBridge::apply(&decoded, &mut dst, SaveScope::Normal).unwrap();
    assert!(report.applied >= 1, "至少写回一条，实际 {}", report.applied);
    assert_eq!(dst.read_int_def(no_id, &[0]).unwrap(), 42);
}

#[test]
fn global_text_capture_and_apply() {
    let mut src = VariableStore::new_system(1);
    let gid = src.def_id("GLOBAL").expect("GLOBAL sysvar");
    src.write_int_def(gid, &[0], 77).unwrap();

    let saved = SaveBridge::capture(&src, SaveScope::Global, SaveMeta::default(), &text_options()).unwrap();
    assert!(matches!(saved, Save::Text(_)));

    let decoded = decode(&encode(&saved)).unwrap();
    let mut dst = VariableStore::new_system(1);
    let report = SaveBridge::apply(&decoded, &mut dst, SaveScope::Global).unwrap();
    assert!(report.applied >= 1, "Global 至少写回一条，实际 {}", report.applied);
    assert_eq!(dst.read_int_def(gid, &[0]).unwrap(), 77);
}

#[test]
fn default_flag_still_captures_binary() {
    let (src, _id) = user_int_store(1);
    let saved = SaveBridge::capture(&src, SaveScope::Normal, SaveMeta::default(), &binary_options()).unwrap();
    assert!(matches!(saved, Save::Binary(_)), "默认 system_save_in_binary=true 应产 Binary");
}

#[test]
fn text_scope_var_is_rejected_without_fake_success() {
    let (src, _id) = user_int_store(1);
    let err = SaveBridge::capture(&src, SaveScope::Var, SaveMeta::default(), &text_options()).unwrap_err();
    assert!(matches!(err, BridgeError::Shape { .. }), "Var 文本作用域应明确报错: {err}");
}

#[test]
fn text_options_carry_user_savedata_subset() {
    // 子集选择经 BridgeOptions 透传到文本捕获（铁律 11：不复制过滤）；
    // 仅登记 W28_USR_INT 时文本档仍可正常产出（过滤口径与 binary 一致由 text_normal 门面保证）。
    let (src, _id) = user_int_store(9);
    let mut set = BTreeSet::new();
    set.insert("W28_USR_INT".to_string());
    let opts = BridgeOptions {
        user_savedata: Some(set),
        system_save_in_binary: false,
        chara_positions: None,
        var_names: None,
        text_segments: rusera_vm_save::text::TextExtensionSegments::Classic6,
    };
    let saved = SaveBridge::capture(&src, SaveScope::Normal, SaveMeta::default(), &opts).unwrap();
    assert!(matches!(saved, Save::Text(_)));
}

#[test]
fn high_index_user_gint1_roundtrips_through_text_normal() {
    // 系统 GInt1 经典槽为 0..59（GLOBAL 聚合占 #63，仅 Global 档）；用户自定义 GInt1 取
    // 系统表之后的高 index（≥60）。修复前被误登记为经典 code=0，在文本 Normal 档既不进
    // 经典槽也不进扩展段而丢失（r9 遗留 #3）；修复后应走 EMU_START 用户段往返。
    let (src, id) = user_int_store(12345);
    let saved = SaveBridge::capture(&src, SaveScope::Normal, SaveMeta::default(), &text_options()).unwrap();
    assert!(matches!(saved, Save::Text(_)), "flag=false 应产 Save::Text");

    let decoded = decode(&encode(&saved)).unwrap();
    let defs = src.defs().to_vec();
    let mut dst = VariableStore::from_defs(defs, 0);
    let report = SaveBridge::apply(&decoded, &mut dst, SaveScope::Normal).unwrap();
    assert!(report.applied >= 1, "至少写回一条，实际 {}", report.applied);
    assert_eq!(dst.read_int_def(id, &[0]).unwrap(), 12345);
}

#[test]
fn restore_text_normal_builds_store_and_applies() {
    let (src, id) = user_int_store(777);
    let saved = SaveBridge::capture(&src, SaveScope::Normal, SaveMeta::default(), &text_options()).unwrap();
    let decoded = decode(&encode(&saved)).unwrap();
    let defs = src.defs().to_vec();
    let (restored, report) = SaveBridge::restore(&decoded, defs, SaveScope::Normal).unwrap();
    assert!(report.applied >= 1, "restore 应写回变量，实际 {}", report.applied);
    assert_eq!(restored.read_int_def(id, &[0]).unwrap(), 777);
}
