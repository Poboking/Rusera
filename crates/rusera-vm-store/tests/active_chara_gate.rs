//! W23-L2：角色位闸「容量 vs 活跃登记」对齐定向回归。
//!
//! 官方语义：C# `CharaVariableToken.cs:58`
//! `arguments[0] >= varData.CharacterList.Count`；Kotlin `VariableStore.kt:1241`
//! `pos >= characters.count`。角色位闸 arg1 必须用**活跃登记数**，不是 SoA 预分配容量。
//!
//! 另锁死 CSTR:140 的性质：它是 arg2 数组维槽越界（CSTR dim=100，
//! `ConstantData.cs:248-251,508-510,598`），对齐角色位闸不得放宽维槽闸。

use rusera_vm_store::{ErbStr, StoreFault, VariableStore};

#[test]
fn chara_position_gate_uses_active_count_not_capacity() {
    let mut s = VariableStore::new_system(4); // 预分配容量 4，活跃登记 0
    assert_eq!(s.chara_count(), 4);
    assert_eq!(s.active_chara_count(), 0);

    // 活跃 0：即便容量为 4，pos0 也被角色位闸拒（官方 CharacterList.Count=0）。
    let e = s.write_int("CFLAG", &[0, 0], 1).unwrap_err();
    assert!(matches!(e, StoreFault::CharaOor { arg_no: 1, val: 0, .. }), "{e:?}");

    // 激活 2 槽：pos0/1 放行；pos2 虽在预分配容量内，仍按活跃数拒。
    s.add_chara_slot().unwrap();
    s.add_chara_slot().unwrap();
    assert_eq!(s.active_chara_count(), 2);
    s.write_int("CFLAG", &[0, 0], 11).unwrap();
    s.write_int("CFLAG", &[1, 0], 22).unwrap();
    assert_eq!(s.read_int("CFLAG", &[0, 0]).unwrap(), 11);
    assert_eq!(s.read_int("CFLAG", &[1, 0]).unwrap(), 22);
    let e = s.read_int("CFLAG", &[2, 0]).unwrap_err();
    assert!(matches!(e, StoreFault::CharaOor { arg_no: 1, val: 2, .. }), "{e:?}");

    // 再激活一槽：pos2 立即放行（活跃数随 ADDCHARA 增长，容量不变）。
    s.add_chara_slot().unwrap();
    assert_eq!(s.active_chara_count(), 3);
    assert_eq!(s.chara_count(), 4);
    s.write_int("CFLAG", &[2, 0], 33).unwrap();
    assert_eq!(s.read_int("CFLAG", &[2, 0]).unwrap(), 33);

    // 负下标始终 arg1 越界。
    let e = s.read_int("CFLAG", &[-1, 0]).unwrap_err();
    assert!(matches!(e, StoreFault::CharaOor { arg_no: 1, val: -1, .. }), "{e:?}");
}

#[test]
fn cstr_dimension_gate_arg2_stays_strict_at_140() {
    let mut s = VariableStore::new_system(4);
    for _ in 0..2 {
        s.add_chara_slot().unwrap();
    }
    // CSTR dim=100：arg2=140 是官方同形维槽越界（不是角色位），不得借对齐放宽。
    let e = s
        .write_str("CSTR", &[0, 140], &ErbStr::from_str("x"))
        .unwrap_err();
    assert!(matches!(e, StoreFault::CharaOor { arg_no: 2, val: 140, .. }), "{e:?}");
    let e = s.read_str("CSTR", &[0, 140]).unwrap_err();
    assert!(matches!(e, StoreFault::CharaOor { arg_no: 2, val: 140, .. }), "{e:?}");

    // 界内槽 99 正常读写。
    s.write_str("CSTR", &[0, 99], &ErbStr::from_str("ok")).unwrap();
    assert_eq!(s.read_str("CSTR", &[0, 99]).unwrap().to_string(), "ok");
}
