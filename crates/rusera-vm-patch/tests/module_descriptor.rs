//! W28-L4 定向测试：ModuleDescriptor 关键语义（requires 版本语法 / 覆盖政策 / 归一化 / 校验）。
//! 语义锚：ModuleDescriptor.kt:395-458（requires/版本）、:366-383（override/entity-ref）、:342-363（validate）。

use std::collections::HashSet;

use rusera_vm_patch::model::{ModuleDescriptor, OverridePolicy};

#[test]
fn requires_constraint_parses_bare_and_interval() {
    let bare = ModuleDescriptor::parse_requires_constraint("base").unwrap();
    assert_eq!(bare.package_id, "base");
    assert_eq!(bare.min_segments, None);
    assert_eq!(bare.max_segments, None);

    let range = ModuleDescriptor::parse_requires_constraint("base@[1.0.0,2.0.0]").unwrap();
    assert_eq!(range.package_id, "base");
    assert_eq!(range.min_segments, Some(vec![1, 0, 0]));
    assert_eq!(range.max_segments, Some(vec![2, 0, 0]));
}

#[test]
fn requires_constraint_rejects_malformed_and_inverted() {
    assert!(ModuleDescriptor::parse_requires_constraint("base@[1.0]").is_err()); // 缺逗号
    assert!(ModuleDescriptor::parse_requires_constraint("base@[2.0,1.0]").is_err()); // 下端>上端
    assert!(ModuleDescriptor::parse_requires_constraint("base@[1.0.0,2.0.0").is_err()); // 缺右括号
    assert!(ModuleDescriptor::parse_requires_constraint("@[1.0,2.0]").is_err()); // 空包名
    assert!(ModuleDescriptor::parse_requires_constraint("base@[1.02,2.0]").is_err()); // 前导零
}

#[test]
fn version_segments_compare_with_missing_zero_padding() {
    assert_eq!(ModuleDescriptor::compare_version_segments(&[1, 2], &[1, 2, 0]), 0);
    assert!(ModuleDescriptor::compare_version_segments(&[1, 0], &[1, 1]) < 0);
    assert!(ModuleDescriptor::compare_version_segments(&[2, 0], &[1, 9]) > 0);
    assert_eq!(ModuleDescriptor::parse_version_segments("1.0.0"), Some(vec![1, 0, 0]));
    assert_eq!(ModuleDescriptor::parse_version_segments("1.02"), None);
    assert_eq!(ModuleDescriptor::parse_version_segments(""), None);
}

#[test]
fn override_policy_and_entity_ref_normalization() {
    let mut d = ModuleDescriptor { package_id: "p".into(), ..Default::default() };
    d.override_functions = HashSet::from(["func_a".to_string()]);
    d.entity_refs = HashSet::from(["ref_x".to_string()]);

    assert_eq!(d.policy_for("FUNC_A"), OverridePolicy::Overwrite);
    assert_eq!(d.policy_for("other"), OverridePolicy::Forbid);
    assert!(d.normalized_override_keys().contains("FUNC_A"));
    assert!(d.normalized_entity_ref_keys().contains("REF_X"));
}

#[test]
fn validate_rejects_empty_package_and_negative_min_api() {
    let empty = ModuleDescriptor::default();
    assert!(empty.validate().is_err());

    let bad_api = ModuleDescriptor { package_id: "p".into(), min_api: -1, ..Default::default() };
    assert!(bad_api.validate().is_err());

    let ok = ModuleDescriptor { package_id: "p".into(), min_api: 0, ..Default::default() };
    assert!(ok.validate().is_ok());
}
