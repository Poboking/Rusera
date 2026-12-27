//! W26-L5 `save/SaveService.kt` 纯裁决段定向单测（分片合并 / 声明合并与对账）。
use std::collections::HashMap;

use rusera_vm_save::{
    declarations_for_save, merge_chunks, reconcile_active_declarations, EntityRefScope,
};
use rusera_vm_save::mod_save::PackageChunk;

fn chunk(id: &str, payload: &[u8]) -> PackageChunk {
    PackageChunk { package_id: id.to_string(), payload: payload.to_vec() }
}

fn decl_map(pairs: &[(&str, &str, EntityRefScope)]) -> HashMap<String, HashMap<String, EntityRefScope>> {
    let mut map = HashMap::new();
    for (pkg, key, scope) in pairs {
        map.entry(pkg.to_string())
            .or_insert_with(HashMap::new)
            .insert(key.to_string(), *scope);
    }
    map
}

#[test]
fn merge_chunks_concats_active_then_orphan() {
    let active = chunk("a", b"1");
    let active_payload = active.payload.as_ptr();
    let orphan = chunk("b", b"2");
    let orphan_payload = orphan.payload.as_ptr();
    let merged = merge_chunks(vec![active], vec![orphan]).unwrap();
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[0].package_id, "a");
    assert_eq!(merged[1].package_id, "b");
    assert_eq!(merged[1].payload, b"2");
    assert_eq!(merged[0].payload.as_ptr(), active_payload, "active chunk载荷必须移动而非克隆重分配");
    assert_eq!(merged[1].payload.as_ptr(), orphan_payload, "orphan chunk载荷必须移动而非克隆重分配");
}

#[test]
fn merge_chunks_rejects_duplicate_and_cross_group() {
    assert!(merge_chunks(vec![chunk("a", b"1"), chunk("a", b"2")], vec![]).is_err());
    assert!(merge_chunks(vec![], vec![chunk("a", b"1"), chunk("a", b"2")]).is_err());
    assert!(merge_chunks(vec![chunk("a", b"1")], vec![chunk("a", b"2")]).is_err());
}

#[test]
fn declarations_for_save_empty_active_returns_inherited() {
    let inherited = decl_map(&[("p", "K", EntityRefScope::Global)]);
    let active = HashMap::new();
    let out = declarations_for_save(&active, &inherited).unwrap();
    assert_eq!(out, inherited);
}

#[test]
fn declarations_for_save_merges_matching_and_rejects_drift() {
    let inherited = decl_map(&[("p", "K", EntityRefScope::Global)]);
    let active = decl_map(&[("p", "K", EntityRefScope::Global), ("q", "J", EntityRefScope::Chara)]);
    let out = declarations_for_save(&active, &inherited).unwrap();
    assert_eq!(out.get("p").unwrap().get("K"), Some(&EntityRefScope::Global));
    assert_eq!(out.get("q").unwrap().get("J"), Some(&EntityRefScope::Chara));

    let drift = decl_map(&[("p", "K", EntityRefScope::Chara)]);
    assert!(declarations_for_save(&drift, &inherited).is_err());
}

#[test]
fn reconcile_active_declarations_checks_missing_and_drift() {
    // 空激活直接通过。
    assert!(reconcile_active_declarations(&HashMap::new(), &HashMap::new()).is_ok());

    // 激活非空但存档缺包 → 拒绝。
    let active = decl_map(&[("p", "K", EntityRefScope::Normal)]);
    assert!(reconcile_active_declarations(&HashMap::new(), &active).is_err());

    // 一致 → 通过。
    let saved = decl_map(&[("p", "K", EntityRefScope::Normal)]);
    assert!(reconcile_active_declarations(&saved, &active).is_ok());

    // 作用域漂移 → 拒绝。
    let drifted = decl_map(&[("p", "K", EntityRefScope::Chara)]);
    assert!(reconcile_active_declarations(&saved, &drifted).is_err());

    // 激活包内层声明为空但存档非空 → 漂移拒绝（old != current）。
    let mut empty_inner = HashMap::new();
    empty_inner.insert("p".to_string(), HashMap::new());
    assert!(reconcile_active_declarations(&saved, &empty_inner).is_err());
}
