//! W28-L4 定向测试：ModuleLinkOrder Kahn 就绪优先级定序 + 版本/环/缺包裁决。
//! 语义锚：ModuleLinkOrder.kt:76（plan）/ :181（版本裁决）/ :215（Kahn）。

use rusera_vm_patch::model::ModuleDescriptor;
use rusera_vm_patch::{LinkOrder, ModuleLinkOrder};

fn pkg(id: &str, version: &str, requires: &[&str], load_after: &[&str]) -> ModuleDescriptor {
    ModuleDescriptor {
        package_id: id.to_string(),
        version: version.to_string(),
        requires: requires.iter().map(|s| s.to_string()).collect(),
        load_after: load_after.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    }
}

fn ids(order: &[&ModuleDescriptor]) -> Vec<String> {
    order.iter().map(|p| p.package_id.clone()).collect()
}

#[test]
fn hard_dependency_forces_dep_first() {
    let packages = vec![pkg("A", "1.0.0", &["B"], &[]), pkg("B", "1.0.0", &[], &[])];
    let order = ModuleLinkOrder::plan(&packages).unwrap();
    assert_eq!(ids(&order), vec!["B", "A"]);
}

#[test]
fn preferred_order_breaks_tie_between_independent_packages() {
    let packages = vec![pkg("A", "1.0.0", &[], &[]), pkg("B", "1.0.0", &[], &[])];
    let order = ModuleLinkOrder::plan_with(&packages, &LinkOrder::new(vec!["B".into(), "A".into()])).unwrap();
    assert_eq!(ids(&order), vec!["B", "A"]);
}

#[test]
fn load_after_is_soft_ordering() {
    let packages = vec![pkg("A", "1.0.0", &[], &["B"]), pkg("B", "1.0.0", &[], &[])];
    let order = ModuleLinkOrder::plan(&packages).unwrap();
    assert_eq!(ids(&order), vec!["B", "A"]);
}

#[test]
fn dependency_cycle_rejected_with_attribution() {
    let packages = vec![pkg("A", "1.0.0", &["B"], &[]), pkg("B", "1.0.0", &["A"], &[])];
    let err = ModuleLinkOrder::plan(&packages).unwrap_err();
    assert!(!err.package_ids.is_empty());
    assert!(err.message.contains("依赖环"));
}

#[test]
fn missing_hard_dependency_attributed_to_declarer_only() {
    let packages = vec![pkg("A", "1.0.0", &["GHOST"], &[])];
    let err = ModuleLinkOrder::plan(&packages).unwrap_err();
    assert_eq!(err.package_ids, vec!["A".to_string()]);
    assert!(err.message.contains("缺少硬依赖"));
}

#[test]
fn requires_version_range_enforced_both_sides() {
    let ok = vec![
        pkg("A", "1.0.0", &["B@[1.0.0,2.0.0]"], &[]),
        pkg("B", "1.5.0", &[], &[]),
    ];
    assert_eq!(ids(&ModuleLinkOrder::plan(&ok).unwrap()), vec!["B", "A"]);

    let bad = vec![
        pkg("A", "1.0.0", &["B@[1.0.0,2.0.0]"], &[]),
        pkg("B", "3.0.0", &[], &[]),
    ];
    let err = ModuleLinkOrder::plan(&bad).unwrap_err();
    assert!(err.package_ids.contains(&"A".to_string()));
    assert!(err.package_ids.contains(&"B".to_string()));
    assert!(err.message.contains("版本越界"));
}

#[test]
fn self_require_and_duplicate_package_rejected() {
    let self_dep = vec![pkg("A", "1.0.0", &["A"], &[])];
    assert!(ModuleLinkOrder::plan(&self_dep).is_err());

    let dup = vec![pkg("A", "1.0.0", &[], &[]), pkg("A", "2.0.0", &[], &[])];
    let err = ModuleLinkOrder::plan(&dup).unwrap_err();
    assert_eq!(err.package_ids, vec!["A".to_string()]);
}

#[test]
fn empty_combo_and_duplicate_preference_rejected() {
    assert!(ModuleLinkOrder::plan(&[]).unwrap().is_empty());
    let bad_pref = LinkOrder::new(vec!["A".into(), "A".into()]);
    assert!(ModuleLinkOrder::plan_with(&[], &bad_pref).is_err());
}
