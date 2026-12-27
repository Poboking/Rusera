//! W28-L3 `VariableStorePort` 端口层契约回归：对象安全、默认拒绝口径、单下标委托与 UTF-16 无损。

use std::collections::{HashMap, HashSet};

use rusera_vm_ports::variable_store::{
    EnumAction, EnumKind, UserFuncKind, VariableStorePort,
};
use rusera_vm_types::{ErbError, ErbStr};

#[derive(Default)]
struct MockStore {
    ints: HashMap<String, Vec<i64>>,
    strs: HashMap<String, Vec<ErbStr>>,
    defined: Vec<String>,
    enums: HashMap<EnumKind, Vec<String>>,
}

impl VariableStorePort for MockStore {
    fn array_len(&self, name: &str) -> Result<i64, ErbError> {
        Ok(self
            .ints
            .get(name)
            .map(Vec::len)
            .or_else(|| self.strs.get(name).map(Vec::len))
            .unwrap_or(0) as i64)
    }

    fn write_int_var(&mut self, name: &str, index: i64, value: i64) -> Result<(), ErbError> {
        let values = self.ints.entry(name.to_string()).or_default();
        if values.len() <= index as usize {
            values.resize(index as usize + 1, 0);
        }
        values[index as usize] = value;
        Ok(())
    }

    fn write_str_var(&mut self, name: &str, index: i64, value: &ErbStr) -> Result<(), ErbError> {
        let values = self.strs.entry(name.to_string()).or_default();
        if values.len() <= index as usize {
            values.resize(index as usize + 1, ErbStr::empty());
        }
        values[index as usize] = value.clone();
        Ok(())
    }

    fn is_defined(&self, name: &str) -> Result<bool, ErbError> {
        Ok(self.defined.iter().any(|known| known.eq_ignore_ascii_case(name)))
    }

    fn enum_names(&self, kind: EnumKind) -> Result<Vec<String>, ErbError> {
        Ok(self.enums.get(&kind).cloned().unwrap_or_default())
    }
}

#[test]
fn trait_is_object_safe_and_required_methods_round_trip() {
    let mut boxed: Box<dyn VariableStorePort> = Box::new(MockStore::default());
    boxed.write_int_var("RESULT", 7, -99).unwrap();
    assert_eq!(boxed.array_len("RESULT").unwrap(), 8);
    let units = [0xD800, 0x0041, 0xDC00];
    let text = ErbStr::from_units(&units);
    boxed.write_str_var("RESULTS", 3, &text).unwrap();
    assert_eq!(boxed.array_len("RESULTS").unwrap(), 4);
    assert!(!boxed.is_defined("macroA").unwrap());
}

#[test]
fn optional_read_and_type_query_defaults_are_explicit_internal_errors() {
    let store = MockStore::default();
    for (error, at, detail) in [
        (
            store.read_int_var("RESULT", 0),
            "VariableStorePort::read_int_var",
            "该端口未实现整数数组读",
        ),
        (
            store.read_str_var("RESULTS", 0).map(|_| 0),
            "VariableStorePort::read_str_var",
            "该端口未实现字符串数组读",
        ),
        (
            store.array_is_str("RESULTS").map(|_| 0),
            "VariableStorePort::array_is_str",
            "该端口未实现数组元素类型查询",
        ),
    ] {
        match error {
            Err(ErbError::Internal { at: got_at, detail: got_detail }) => {
                assert_eq!(got_at, at);
                assert_eq!(got_detail, detail);
            }
            other => panic!("expected Internal at {at}, got {other:?}"),
        }
    }
    assert_eq!(store.user_function_kind("F").unwrap(), None);
    assert_eq!(store.doing_function().unwrap(), None);
}

#[test]
fn single_index_write_delegates_losslessly_and_other_shapes_reject() {
    let mut store = MockStore::default();
    // 孤立高/低代理项分别保留，不经 UTF-8/lossy 折叠。
    let units = [0xD800, 0x0041, 0xDC00, 0x3042];
    let value = ErbStr::from_units(&units);
    VariableStorePort::write_str_var_at(&mut store, "S", &[2], &value).unwrap();
    assert_eq!(store.strs["S"][2].units(), &units);
    assert_eq!(store.array_len("S").unwrap(), 3);

    for indices in [&[][..], &[0, 1][..]] {
        match VariableStorePort::write_str_var_at(&mut store, "S", indices, &value) {
            Err(ErbError::Internal { at, detail }) => {
                assert_eq!(at, "VariableStorePort::write_str_var_at");
                assert_eq!(detail, "S 多维/标量字符串写回未由该端口实现支持");
            }
            other => panic!("expected explicit unsupported internal error, got {other:?}"),
        }
    }
}

#[test]
fn enum_values_preserve_wire_order_source_order_and_kind_identity() {
    let mut store = MockStore::default();
    let names = vec!["B".to_string(), "A".to_string(), "M".to_string()];
    store.enums.insert(EnumKind::Variable, names.clone());
    store.defined = vec!["macroA".to_string()];
    let mut seen = HashSet::new();
    assert!(seen.insert(EnumKind::Variable));
    assert!(seen.insert(EnumKind::Macro));
    assert!(seen.insert(EnumKind::Function));
    assert_eq!(seen.len(), 3);
    assert_eq!(
        store.enum_names(EnumKind::Variable).unwrap(),
        names,
        "port returns source-table order; builtins filters without sorting"
    );
    assert!(store.enum_names(EnumKind::Macro).unwrap().is_empty());
    assert!(store.is_defined("MACROA").unwrap());

    let actions = [EnumAction::BeginsWith, EnumAction::EndsWith, EnumAction::With];
    assert_eq!(
        actions.map(|a| format!("{a:?}")),
        ["BeginsWith".to_string(), "EndsWith".to_string(), "With".to_string()]
    );
    let funcs = [UserFuncKind::Plain, UserFuncKind::IntMethod, UserFuncKind::StringMethod];
    assert_eq!(
        funcs.map(|f| format!("{f:?}")),
        [
            "Plain".to_string(),
            "IntMethod".to_string(),
            "StringMethod".to_string()
        ]
    );
}
