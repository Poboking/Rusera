//! K5 ownership ledger acceptance: one row per live `BUILTINS` row plus the
//! specs-only names, generated from the live export (`ownership.tsv`).
//!
//! Counts are pinned so drift in the registry or in the pure dispatch list
//! fails loudly instead of silently shrinking coverage.

use rusera_vm_builtins::{handler_group, supported_ids};
use rusera_vm_tables::{BuiltinId, BUILTINS};
use std::collections::{BTreeMap, BTreeSet};

const LEDGER: &str = include_str!("../src/pure/ownership.tsv");

fn rows() -> Vec<(&'static str, &'static str, &'static str)> {
    LEDGER
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let mut it = l.split('\t');
            let name = it.next().expect("name");
            let owner = it.next().expect("owner");
            let source = it.next().expect("source");
            assert!(it.next().is_none(), "extra columns in {l}");
            (name, owner, source)
        })
        .collect()
}

#[test]
fn ledger_counts_and_owner_totals() {
    let r = rows();
    let mut by_owner: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, owner, _) in &r {
        *by_owner.entry(*owner).or_default() += 1;
    }
    // 340 live table entries + 3 specs-only names (MAP_VALUES,
    // DISABLE_INPUT_MACRO, ENABLE_INPUT_MACRO) absent from the live table.
    assert_eq!(BUILTINS.len(), 340);
    assert_eq!(by_owner.get("pure_impl"), Some(&57));
    assert_eq!(by_owner.get("m3c_stateful"), Some(&156));
    assert_eq!(by_owner.get("host"), Some(&127));
    // The specs/live table define no compile-only builtin: the key never appears.
    assert_eq!(by_owner.get("compile_only").copied().unwrap_or(0), 0);
    assert_eq!(by_owner.get("yaml_only"), Some(&3));
    let table_owners: usize = ["pure_impl", "m3c_stateful", "host", "compile_only"]
        .iter()
        .map(|o| by_owner.get(o).copied().unwrap_or(0))
        .sum();
    assert_eq!(table_owners, BUILTINS.len());
    assert_eq!(r.len(), BUILTINS.len() + 3);
}

#[test]
fn ledger_matches_live_table_names_one_to_one() {
    let r = rows();
    let table_rows: Vec<_> = r.iter().filter(|(_, _, s)| *s == "table").collect();
    assert_eq!(table_rows.len(), BUILTINS.len());
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut table_names: BTreeSet<&str> = BTreeSet::new();
    for row in BUILTINS {
        table_names.insert(row.name);
        assert!(seen.insert(row.name), "duplicate TSV row for {}", row.name);
    }
    for (name, _, source) in &table_rows {
        assert_eq!(*source, "table");
        assert!(
            table_names.contains(*name),
            "ledger row {name} is not a live BUILTINS entry"
        );
    }
    let yaml_only: BTreeSet<&str> = r
        .iter()
        .filter(|(_, _, s)| *s == "specs-only")
        .map(|(n, _, _)| *n)
        .collect();
    assert_eq!(
        yaml_only,
        BTreeSet::from([
            "DISABLE_INPUT_MACRO",
            "ENABLE_INPUT_MACRO",
            "MAP_VALUES"
        ])
    );
    for name in &yaml_only {
        assert!(!table_names.contains(*name), "{name} unexpectedly in table");
    }
}

#[test]
fn pure_impl_rows_are_exactly_the_dispatch_supported_set() {
    let r = rows();
    let ledger_pure: BTreeSet<&str> = r
        .iter()
        .filter(|(_, o, _)| *o == "pure_impl")
        .map(|(n, _, _)| *n)
        .collect();
    let mut live_supported: BTreeSet<&str> = BTreeSet::new();
    for (i, row) in BUILTINS.iter().enumerate() {
        let id = BuiltinId(i as u16);
        let has_group = handler_group(id).is_some();
        assert_eq!(
            has_group,
            ledger_pure.contains(row.name),
            "{}: handler_group disagree with ledger",
            row.name
        );
    }
    let ids = supported_ids();
assert_eq!(ids.len(), 57);
    for id in &ids {
        live_supported.insert(id.row().expect("row").name);
    }
    assert_eq!(live_supported, ledger_pure);
}

#[test]
fn ledger_has_no_duplicate_names_and_owners_are_known() {
    let r = rows();
    let mut names: BTreeSet<&str> = BTreeSet::new();
    for (n, o, _) in &r {
        assert!(names.insert(*n), "duplicate name {n}");
        assert!(
            matches!(
                *o,
                "pure_impl" | "m3c_stateful" | "host" | "compile_only" | "yaml_only"
            ),
            "unknown owner {o} for {n}"
        );
    }
}
