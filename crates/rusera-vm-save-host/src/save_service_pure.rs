//! Kotlin→Rust 移植：`save/SaveService.kt` 中不依赖实体内核/注册表/投射器的纯裁决段。
//!
//! `SaveService` 主体（`EntityKernel` / `ICharaSlotProjector` / `PackageShortIdRegistry` /
//! `VirtualCharaNoRegistry` / `EntityPayloadCodec` / `EntityIdImportPlan`）属实体内核与宿主
//! 装配面，不在本边界 crate；本文件只落三处无 IO、无可变全局的纯函数，供
//! `save_wiring` 与后续 save 运行时接线直接调用：
//!
//! 1. [`merge_chunks`]：激活分片 + 孤儿分片合并，组内/跨组 packageId 重复 fail-closed
//!    （`SaveService.kt:435-451`）；
//! 2. [`declarations_for_save`]：抓取侧 entity-ref 声明合并（激活包与继承声明一致才并，
//!    `SaveService.kt:397-409`）；
//! 3. [`reconcile_active_declarations`]：恢复侧激活包声明对账（缺声明/不一致拒绝恢复，
//!    `SaveService.kt:419-432`）。
//!
//! 错误统一归 [`SaveError`] 的 `InvalidStructure`（Kotlin 侧为 `IllegalArgumentException`，
//! 边界层用分类错误承载，消息只进诊断）。
//!
//! 锚：`save/SaveService.kt:99-115`（captureBundle 调用点）、`:397-451`（本文件三函数）。

use std::collections::{HashMap, HashSet};

use crate::entity_ref::EntityRefScope;
use crate::error::{ErrorKind, SaveError};
use crate::mod_save::PackageChunk;

/// packageId → (canonical key → 作用域) 的 entity-ref 声明图。
pub type EntityRefDeclMap = HashMap<String, HashMap<String, EntityRefScope>>;

fn structure_error(message: impl Into<String>) -> SaveError {
    SaveError::new(ErrorKind::InvalidStructure, 0, message)
}

fn noncanonical_error(message: impl Into<String>) -> SaveError {
    SaveError::new(ErrorKind::NonCanonical, 0, message)
}

/// 合并激活分片与孤儿分片（`SaveService.kt:435-451`）。
///
/// - 激活组内 packageId 重复 → 拒绝（宿主分类错了，不能让后写分片静默盖掉前一个）；
/// - 孤儿组内重复 → 拒绝；
/// - 同一 packageId 同时在两组 → 拒绝（一个包要么重新抓取要么原样透传，不能既新又旧）；
/// - 通过后按「激活在前、孤儿在后」拼接，载荷原样透传。
pub fn merge_chunks(active: Vec<PackageChunk>, orphan: Vec<PackageChunk>) -> Result<Vec<PackageChunk>, SaveError> {
    let mut active_ids: HashSet<&str> = HashSet::with_capacity(active.len() * 2);
    for chunk in &active {
        if !active_ids.insert(chunk.package_id.as_str()) {
            return Err(noncanonical_error(format!(
                "激活分片 packageId 重复: {}",
                chunk.package_id
            )));
        }
    }
    let mut orphan_ids: HashSet<&str> = HashSet::with_capacity(orphan.len() * 2);
    for chunk in &orphan {
        if !orphan_ids.insert(chunk.package_id.as_str()) {
            return Err(noncanonical_error(format!(
                "孤儿分片 packageId 重复: {}",
                chunk.package_id
            )));
        }
        if active_ids.contains(chunk.package_id.as_str()) {
            return Err(noncanonical_error(format!(
                "packageId [{}] 同时在激活组与孤儿组——一个包要么重新抓取要么原样透传，不能既新又旧",
                chunk.package_id
            )));
        }
    }
    let mut merged: Vec<PackageChunk> = Vec::with_capacity(active.len() + orphan.len());
    merged.extend(active);
    merged.extend(orphan);
    Ok(merged)
}

/// 抓取侧声明合并（`SaveService.kt:397-409`）。
///
/// 激活声明为空 → 原样返回继承声明（不产生空覆盖）；否则逐包校验：继承里已有同包声明时
/// 必须与激活声明**完全一致**（重激活包的声明漂移 = 存档不一致，拒绝），通过后
/// `inherited + active` 并集（重叠键已证相等，`extend` 等价于 Kotlin `+`）。
pub fn declarations_for_save(
    active: &EntityRefDeclMap,
    inherited: &EntityRefDeclMap,
) -> Result<EntityRefDeclMap, SaveError> {
    if active.is_empty() {
        return Ok(inherited.clone());
    }
    let mut package_ids: Vec<&String> = active.keys().collect();
    package_ids.sort();
    for package_id in package_ids {
        let refs = &active[package_id];
        if let Some(old) = inherited.get(package_id) {
            if old != refs {
                return Err(noncanonical_error(format!(
                    "包 [{package_id}] 重激活 entity-ref 声明不一致：旧={} 当前={}",
                    format_scope_map(old),
                    format_scope_map(refs)
                )));
            }
        }
    }
    let mut result = inherited.clone();
    for (package_id, refs) in active {
        result.insert(package_id.clone(), refs.clone());
    }
    Ok(result)
}

/// 恢复侧激活声明对账（`SaveService.kt:419-432`）。
///
/// 激活声明为空 → 直接通过（不校验存档）；逐包：
/// - 激活非空但存档缺该包声明 → 拒绝（激活包缺少 entity-ref 声明，无法证明变量槽重映射安全）；
/// - 存档有该包声明 → 必须与激活声明完全一致（含激活为空而存档非空的漂移情形）。
pub fn reconcile_active_declarations(
    saved: &EntityRefDeclMap,
    active: &EntityRefDeclMap,
) -> Result<(), SaveError> {
    if active.is_empty() {
        return Ok(());
    }
    let mut package_ids: Vec<&String> = active.keys().collect();
    package_ids.sort();
    for package_id in package_ids {
        let current = &active[package_id];
        match saved.get(package_id) {
            None => {
                if !current.is_empty() {
                    return Err(structure_error(format!(
                        "激活包 [{package_id}] 缺少 entity-ref 声明，拒绝恢复"
                    )));
                }
            }
            Some(old) => {
                if old != current {
                    return Err(noncanonical_error(format!(
                        "激活包 [{package_id}] entity-ref 声明不一致：存档={} 当前={}",
                        format_scope_map(old),
                        format_scope_map(current)
                    )));
                }
            }
        }
    }
    Ok(())
}

/// 错误诊断中的声明按 key 排序，避免 HashMap 随机种子改变首个失败包/字段文本。
fn format_scope_map(map: &HashMap<String, EntityRefScope>) -> String {
    let mut pairs: Vec<(&String, &EntityRefScope)> = map.iter().collect();
    pairs.sort_by_key(|(key, _)| key.as_str());
    format!("{pairs:?}")
}

#[cfg(test)]
mod deterministic_diagnostic_tests {
    use super::*;

    #[test]
    fn declaration_mismatch_errors_pick_lowest_package_and_sorted_fields_across_seeds() {
        let scope_map = |scope| HashMap::from([
            ("ZETA".to_string(), scope),
            ("ALPHA".to_string(), EntityRefScope::Normal),
        ]);
        let active = EntityRefDeclMap::from([
            ("pkg.zeta".to_string(), scope_map(EntityRefScope::Global)),
            ("pkg.alpha".to_string(), scope_map(EntityRefScope::Global)),
        ]);
        let saved = EntityRefDeclMap::from([
            ("pkg.zeta".to_string(), scope_map(EntityRefScope::Normal)),
            ("pkg.alpha".to_string(), scope_map(EntityRefScope::Normal)),
        ]);
        for _ in 0..12 {
            let first = declarations_for_save(&active, &saved).unwrap_err();
            assert!(first.message.contains("pkg.alpha"), "{}", first.message);
            assert!(first.message.find("ALPHA").unwrap() < first.message.find("ZETA").unwrap());
            let recovered = reconcile_active_declarations(&saved, &active).unwrap_err();
            assert!(recovered.message.contains("pkg.alpha"), "{}", recovered.message);
            assert!(recovered.message.find("ALPHA").unwrap() < recovered.message.find("ZETA").unwrap());
        }
    }

    #[test]
    fn duplicate_chunks_and_declaration_drift_use_noncanonical_kind() {
        let chunk = |id: &str| PackageChunk {
            package_id: id.to_string(),
            payload: vec![1],
        };
        let duplicate = merge_chunks(vec![chunk("pkg"), chunk("pkg")], Vec::new()).unwrap_err();
        assert_eq!(duplicate.kind, ErrorKind::NonCanonical, "{duplicate}");
        let both = merge_chunks(vec![chunk("pkg")], vec![chunk("pkg")]).unwrap_err();
        assert_eq!(both.kind, ErrorKind::NonCanonical, "{both}");

        let active = EntityRefDeclMap::from([(
            "pkg".to_string(),
            HashMap::from([("key".to_string(), EntityRefScope::Global)]),
        )]);
        let saved = EntityRefDeclMap::from([(
            "pkg".to_string(),
            HashMap::from([("key".to_string(), EntityRefScope::Normal)]),
        )]);
        let drift = declarations_for_save(&active, &saved).unwrap_err();
        assert_eq!(drift.kind, ErrorKind::NonCanonical, "{drift}");
        let reconciled = reconcile_active_declarations(&saved, &active).unwrap_err();
        assert_eq!(reconciled.kind, ErrorKind::NonCanonical, "{reconciled}");

        let missing = reconcile_active_declarations(&EntityRefDeclMap::new(), &active).unwrap_err();
        assert_eq!(missing.kind, ErrorKind::InvalidStructure, "{missing}");
    }
}
