//! W26-L5 `patch/CallRelocation.kt` + `CallSentinels` 定向单测。
use rusera_vm_patch::{
    external_index_of, external_sentinel, is_external_sentinel, resolve_call, CallOutcome,
    ImportEntryView, ImportTableView, SuperCatalog, CALL_SUPER_SENTINEL, IMPORT_INDEX_MAX,
    TRY_CALL_SUPER_SENTINEL,
};

struct FakeTable {
    resolved: Vec<(i32, String, i32)>,
    unresolved: Vec<(i32, String, String)>,
}

impl ImportTableView for FakeTable {
    fn entry_at(&self, ext_idx: i32) -> Option<ImportEntryView<'_>> {
        if let Some((_, name, phys)) = self.resolved.iter().find(|(i, _, _)| *i == ext_idx) {
            return Some(ImportEntryView::Resolved {
                name,
                import_index: ext_idx,
                physical_index: *phys,
            });
        }
        self.unresolved
            .iter()
            .find(|(i, _, _)| *i == ext_idx)
            .map(|(_, name, reason)| ImportEntryView::Unresolved {
                name,
                import_index: ext_idx,
                reason,
            })
    }
    fn entry_count(&self) -> usize {
        self.resolved.len() + self.unresolved.len()
    }
}

struct FakeCatalog {
    super_index: i32,
}
impl SuperCatalog for FakeCatalog {
    fn super_index_of(&self, _containing_function: i32) -> i32 {
        self.super_index
    }
}

#[test]
fn internal_call_applies_net_offset() {
    let cat = FakeCatalog { super_index: -1 };
    let out = resolve_call(5, 0, 10, None, &cat, "").unwrap();
    assert_eq!(out, CallOutcome::Internal { absolute_index: 15 });

    let err = resolve_call(i32::MAX, 0, 1, None, &cat, "f").unwrap_err();
    assert!(err.0.contains("越界"), "{}", err.0);
}

#[test]
fn super_call_hit_and_miss() {
    let hit = FakeCatalog { super_index: 42 };
    assert_eq!(
        resolve_call(CALL_SUPER_SENTINEL, 7, 0, None, &hit, "").unwrap(),
        CallOutcome::SuperCall { absolute_index: 42 }
    );
    let miss = FakeCatalog { super_index: -1 };
    assert!(resolve_call(CALL_SUPER_SENTINEL, 7, 0, None, &miss, "").is_err());

    // TRY 族：命中同 SuperCall，缺失折 NOP 不报错。
    assert_eq!(
        resolve_call(TRY_CALL_SUPER_SENTINEL, 7, 0, None, &hit, "").unwrap(),
        CallOutcome::SuperCall { absolute_index: 42 }
    );
    assert_eq!(
        resolve_call(TRY_CALL_SUPER_SENTINEL, 7, 0, None, &miss, "").unwrap(),
        CallOutcome::NoSuperNop
    );
}

#[test]
fn external_sentinel_resolves_to_physical_or_missing_by_name() {
    let cat = FakeCatalog { super_index: -1 };
    let table = FakeTable {
        resolved: vec![(0, "FOO".to_string(), 77)],
        unresolved: vec![(1, "BAR".to_string(), "event".to_string())],
    };
    let a0 = external_sentinel(0).unwrap();
    assert_eq!(a0, -1);
    assert_eq!(
        resolve_call(a0, 0, 0, Some(&table), &cat, "").unwrap(),
        CallOutcome::External { absolute_index: 77 }
    );
    let a1 = external_sentinel(1).unwrap();
    assert_eq!(
        resolve_call(a1, 0, 0, Some(&table), &cat, "").unwrap(),
        CallOutcome::MissingByName { name: "BAR".to_string() }
    );
}

#[test]
fn external_sentinel_without_table_or_out_of_range_rejected() {
    let cat = FakeCatalog { super_index: -1 };
    let a = external_sentinel(0).unwrap();
    assert!(resolve_call(a, 0, 0, None, &cat, "").is_err());

    let empty = FakeTable { resolved: vec![], unresolved: vec![] };
    let err = resolve_call(a, 0, 0, Some(&empty), &cat, "").unwrap_err();
    assert!(err.0.contains("越域"), "{}", err.0);
}

#[test]
fn sentinel_encode_decode_and_classification() {
    assert_eq!(external_sentinel(0).unwrap(), -1);
    assert_eq!(external_sentinel(IMPORT_INDEX_MAX).unwrap(), -(IMPORT_INDEX_MAX + 1));
    assert!(external_sentinel(IMPORT_INDEX_MAX + 1).is_err());

    assert!(!is_external_sentinel(CALL_SUPER_SENTINEL));
    assert!(!is_external_sentinel(TRY_CALL_SUPER_SENTINEL));
    assert!(is_external_sentinel(-1));
    assert_eq!(external_index_of(-1).unwrap(), 0);
    assert!(external_index_of(CALL_SUPER_SENTINEL).is_err());
}
