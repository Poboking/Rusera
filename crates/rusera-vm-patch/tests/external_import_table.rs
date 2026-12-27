//! W26-L5 `patch/ExternalImportTable.kt` 定向单测（LSC 解析 / S9 未解析 / 形状 fail-closed）。
use rusera_vm_patch::{resolve_external_imports, ImportEntryView};

fn winner(key: &str) -> i32 {
    match key {
        "FOO" => 10,
        "BAZ" => 20,
        _ => -1,
    }
}

fn events(key: &str) -> Vec<i32> {
    if key == "BAR" {
        vec![5]
    } else {
        vec![]
    }
}

#[test]
fn resolves_winners_and_records_event_unresolved() {
    let packages = vec![(
        "pkgA".to_string(),
        vec!["FOO".to_string(), "bar".to_string(), "BAZ".to_string()],
    )];
    let mut diags = Vec::new();
    let table = resolve_external_imports(
        &packages,
        winner,
        events,
        |m| diags.push(m.to_string()),
    )
    .unwrap();

    assert_eq!(table.package_ids(), vec!["pkgA"]);
    let pkg = table.imports_of("pkgA").unwrap();
    assert_eq!(pkg.imports.len(), 2);
    assert_eq!(pkg.physical_indices(), vec![10, 20]);
    assert_eq!(pkg.import_of("foo").unwrap().physical_index, 10); // 忽略大小写
    assert!(pkg.import_of("BAR").is_none()); // 未解析不进 by_key

    // 哨兵槽位按 import_index 查找（含穿插的未解析槽）。
    assert!(matches!(pkg.entry_at(0), Some(ImportEntryView::Resolved { physical_index: 10, .. })));
    assert!(matches!(pkg.entry_at(1), Some(ImportEntryView::Unresolved { name, .. }) if name == "bar"));
    assert!(matches!(pkg.entry_at(2), Some(ImportEntryView::Resolved { physical_index: 20, .. })));
    assert!(pkg.entry_at(99).is_none());

    assert_eq!(table.physical_index_of("pkgA", "FOO"), Some(10));
    assert_eq!(table.import_index_of("pkgA", "baz"), Some(2));
    assert_eq!(table.physical_index_of("missing", "FOO"), None);
    assert_eq!(diags.len(), 1);
    assert!(diags[0].contains("bar"));
}

#[test]
fn missing_provider_is_unresolved_without_rejecting_group() {
    let packages = vec![("p".to_string(), vec!["NOPE".to_string()])];
    let table = resolve_external_imports(&packages, winner, events, |_| {}).unwrap();
    let pkg = table.imports_of("p").unwrap();
    assert_eq!(pkg.imports.len(), 0);
    assert_eq!(pkg.unresolved.len(), 1);
    assert!(pkg.unresolved[0].reason.contains("没有任何非事件函数"));
}

#[test]
fn shape_pathologies_reject_whole_group() {
    // 空白名
    let err = resolve_external_imports(
        &[("p".to_string(), vec!["  ".to_string()])],
        winner, events, |_| {},
    )
    .unwrap_err();
    assert!(err.reason.contains("第 0 项为空"));

    // 忽略大小写重复
    let err = resolve_external_imports(
        &[("p".to_string(), vec!["FOO".to_string(), "foo".to_string()])],
        winner, events, |_| {},
    )
    .unwrap_err();
    assert!(err.reason.contains("重复导入"));

    // packageId 重复
    let err = resolve_external_imports(
        &[
            ("p".to_string(), vec!["FOO".to_string()]),
            ("p".to_string(), vec!["BAZ".to_string()]),
        ],
        winner, events, |_| {},
    )
    .unwrap_err();
    assert!(err.reason.contains("packageId") && err.reason.contains("重复"), "{}", err.reason);
}

#[test]
fn package_keys_are_canonical_while_raw_id_is_preserved() {
    let table = resolve_external_imports(
        &[(" pkgA ".to_string(), vec!["FOO".to_string()])],
        winner, events, |_| {},
    ).unwrap();
    // 查表统一规范键（trim+大写），展示键仍是原始 packageId。
    assert_eq!(table.package_ids(), vec![" pkgA "]);
    for query in [" pkgA ", "PKGA", "pkga"] {
        let p = table.imports_of(query).expect("规范等价的包查询应命中");
        assert_eq!(p.package_id, " pkgA ");
        assert_eq!(table.physical_index_of(query, "foo"), Some(10));
        assert_eq!(table.import_index_of(query, "FOO"), Some(0));
    }
    // 规范等价的不同原文包 ID 按重复拒绝（不能形成两张互相遮蔽的表）。
    let err = resolve_external_imports(
        &[("pkgA".to_string(), vec![]), ("PKGA".to_string(), vec![])],
        winner, events, |_| {},
    ).unwrap_err();
    assert!(err.reason.contains("重复"));
}
