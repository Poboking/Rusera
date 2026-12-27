//! L17-P3-7 兼容证明：builtins 旧 `stateful::*` 路径与 ports 权威路径是同一 trait/同一枚举类型。

use rusera_vm_builtins::stateful::{
    EnumAction as LegacyEnumAction, EnumKind as LegacyEnumKind,
    UserFuncKind as LegacyUserFuncKind, VariableStorePort as LegacyVariableStorePort,
};
use rusera_vm_ports::variable_store::{
    EnumAction, EnumKind, UserFuncKind, VariableStorePort,
};
use rusera_vm_types::ErbError;

struct CanonicalOnly {
    last_int: i64,
}

// 只实现权威端口路径；旧路径兼容绑定必须直接看见同一实现。
impl VariableStorePort for CanonicalOnly {
    fn array_len(&self, _name: &str) -> Result<i64, ErbError> {
        Ok(1)
    }

    fn write_int_var(&mut self, _name: &str, _index: i64, value: i64) -> Result<(), ErbError> {
        self.last_int = value;
        Ok(())
    }

    fn write_str_var(
        &mut self,
        _name: &str,
        _index: i64,
        _value: &rusera_vm_types::ErbStr,
    ) -> Result<(), ErbError> {
        Ok(())
    }

    fn is_defined(&self, _name: &str) -> Result<bool, ErbError> {
        Ok(false)
    }

    fn enum_names(&self, _kind: EnumKind) -> Result<Vec<String>, ErbError> {
        Ok(Vec::new())
    }
}

fn write_through_legacy_path(port: &mut dyn LegacyVariableStorePort, value: i64) -> i64 {
    port.write_int_var("RESULT", 0, value).expect("write via legacy path");
    port.array_len("RESULT").expect("read len via legacy path")
}

#[test]
fn legacy_reexport_and_authoritative_path_are_identical_types() {
    let mut store = CanonicalOnly { last_int: 0 };
    assert_eq!(write_through_legacy_path(&mut store, 42), 1);
    assert_eq!(store.last_int, 42);

    let canonical: &mut dyn VariableStorePort = &mut store;
    // 两个 trait 对象类型若是不同 DefId，此处不能直接赋值/强制转换。
    let legacy: &mut dyn LegacyVariableStorePort = canonical;
    legacy.write_int_var("RESULT", 0, 77).unwrap();
    let canonical_again: &mut dyn VariableStorePort = legacy;
    assert_eq!(canonical_again.array_len("RESULT").unwrap(), 1);
    assert_eq!(store.last_int, 77);

    let kind: EnumKind = LegacyEnumKind::Function;
    assert_eq!(kind, EnumKind::Function);
    let legacy_kind: LegacyEnumKind = EnumKind::Macro;
    assert_eq!(legacy_kind, LegacyEnumKind::Macro);
    let action: EnumAction = LegacyEnumAction::With;
    assert_eq!(action, EnumAction::With);
    let legacy_action: LegacyEnumAction = EnumAction::EndsWith;
    assert_eq!(legacy_action, LegacyEnumAction::EndsWith);
    let func: UserFuncKind = LegacyUserFuncKind::StringMethod;
    assert_eq!(func, UserFuncKind::StringMethod);
    let legacy_func: LegacyUserFuncKind = UserFuncKind::IntMethod;
    assert_eq!(legacy_func, LegacyUserFuncKind::IntMethod);
}
