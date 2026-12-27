//! W14 Lane B：角色槽生命周期存储层定向单测。
//!
//! 覆盖：ADDCHARA 新槽清零/计数、模板形态写入与界校验、clear_characters 清角色银行但
//! 不动全局 CONST、clear_chara_slot 按槽区间清理且不串邻槽。
//! 语义锚：Kotlin `VariableStore.addCharacter`（VariableStore.kt:2268-2299）、
//! `resetData`/`deleteAllCharacters`（VariableStore.kt:4373-4384）、
//! `CharacterTable` 清槽（CharacterTable.kt:338-344）；C# `VariableEvaluator.cs:1201-1249`。

use rusera_vm_store::{ErbStr, StoreFault, VariableStore};

#[test]
fn add_chara_slot_zeroes_new_slot_and_tracks_count() {
    let mut s = VariableStore::new_system(4);
    assert_eq!(s.active_chara_count(), 0);

    let p0 = s.add_chara_slot().unwrap();
    assert_eq!(p0, 0);
    assert_eq!(s.active_chara_count(), 1);
    s.write_int("MARK", &[0, 0], 111).unwrap();
    s.write_str("NAME", &[0], &ErbStr::from_str("Hero")).unwrap();

    let p1 = s.add_chara_slot().unwrap();
    assert_eq!(p1, 1);
    assert_eq!(s.active_chara_count(), 2);
    // 新槽清零：不串旧槽数据。
    assert_eq!(s.read_int("MARK", &[1, 0]).unwrap(), 0);
    assert_eq!(s.read_str("NAME", &[1]).unwrap(), &ErbStr::empty());
    // 旧槽保留。
    assert_eq!(s.read_int("MARK", &[0, 0]).unwrap(), 111);
    assert_eq!(s.read_str("NAME", &[0]).unwrap(), &ErbStr::from_str("Hero"));

    s.add_chara_slot().unwrap(); // 2
    s.add_chara_slot().unwrap(); // 3
    assert_eq!(s.active_chara_count(), 4);
    let err = s.add_chara_slot().unwrap_err();
    assert!(matches!(err, StoreFault::CharaOor { .. }), "got {err:?}");
}

#[test]
fn clear_characters_zeroes_chara_banks_but_keeps_global_const() {
    let mut s = VariableStore::new_system(4);
    s.add_chara_slot().unwrap();
    s.write_int("MARK", &[0, 0], 111).unwrap();
    s.write_int("EXP", &[0, 3], 7).unwrap();
    s.write_str("NAME", &[0], &ErbStr::from_str("Hero")).unwrap();
    s.write_str("CSTR", &[0, 0], &ErbStr::from_str("剣")).unwrap();
    // 全局变量（非角色银行）在 clear_characters 后必须保留——RESETDATA 回填 CONST 初值
    // 由 exec 层 global_int_init/str_init 负责，store 层 clear_characters 不得碰 g_* 银行。
    s.write_int("FLAG", &[0], 12345).unwrap();

    s.clear_characters();
    assert_eq!(s.active_chara_count(), 0);
    // 官方语义：clear/RESETDATA 后 CharacterList.Count=0，角色位闸 arg1 拒读
    // （C# CharaVariableToken.cs:58）；角色银行清零是内部行为，不再经活跃闸可读。
    assert!(matches!(
        s.read_int("MARK", &[0, 0]),
        Err(StoreFault::CharaOor { arg_no: 1, val: 0, .. })
    ));
    assert!(matches!(s.read_int("EXP", &[0, 3]), Err(StoreFault::CharaOor { .. })));
    assert!(matches!(s.read_str("NAME", &[0]), Err(StoreFault::CharaOor { .. })));
    assert!(matches!(s.read_str("CSTR", &[0, 0]), Err(StoreFault::CharaOor { .. })));
    // 全局变量（非角色银行）在 clear_characters 后必须保留。
    assert_eq!(s.read_int("FLAG", &[0]).unwrap(), 12345);
}

#[test]
fn clear_chara_slot_clears_one_interval_and_keeps_neighbor() {
    let mut s = VariableStore::new_system(4);
    s.add_chara_slot().unwrap(); // 0
    s.add_chara_slot().unwrap(); // 1
    s.write_int("MARK", &[0, 0], 111).unwrap();
    s.write_int("MARK", &[1, 0], 222).unwrap();

    s.clear_chara_slot(0).unwrap();
    assert_eq!(s.read_int("MARK", &[0, 0]).unwrap(), 0);
    assert_eq!(s.read_int("MARK", &[1, 0]).unwrap(), 222);

    // 越界：pos >= active(2)。
    assert!(matches!(
        s.clear_chara_slot(2),
        Err(StoreFault::CharaOor { .. })
    ));
    assert!(matches!(
        s.clear_chara_slot(99),
        Err(StoreFault::CharaOor { .. })
    ));
    // 本笔不做 DELCHARA 左移压缩/计数递减（待派发变体接线），活动计数保持 2。
    assert_eq!(s.active_chara_count(), 2);
}

#[test]
fn template_shaped_chara_writes_roundtrip_with_bounds() {
    let mut s = VariableStore::new_system(4);
    let pos = s.add_chara_slot().unwrap();
    let p = pos as i64;

    // 0 维角色整数 NO（Kotlin VariableStore.kt:2271）。
    s.write_int("NO", &[p], 10).unwrap();
    // BASE + MAXBASE 同源（VariableStore.kt:2278-2283）。
    s.write_int("BASE", &[p, 0], 50).unwrap();
    s.write_int("MAXBASE", &[p, 0], 50).unwrap();
    s.write_int("RELATION", &[p, 0], 3).unwrap();
    // 0 维角色字符串与 1 维 CSTR。
    s.write_str("CALLNAME", &[p], &ErbStr::from_str("英雄")).unwrap();
    s.write_str("CSTR", &[p, 2], &ErbStr::from_str("必殺")).unwrap();

    assert_eq!(s.read_int("NO", &[p]).unwrap(), 10);
    assert_eq!(s.read_int("BASE", &[p, 0]).unwrap(), 50);
    assert_eq!(s.read_int("MAXBASE", &[p, 0]).unwrap(), 50);
    assert_eq!(s.read_int("RELATION", &[p, 0]).unwrap(), 3);
    assert_eq!(
        s.read_str("CALLNAME", &[p]).unwrap(),
        &ErbStr::from_str("英雄")
    );
    assert_eq!(
        s.read_str("CSTR", &[p, 2]).unwrap(),
        &ErbStr::from_str("必殺")
    );

    // 越界分量被 store 拒绝（chara_int1d 界）。
    assert!(s.write_int("MARK", &[p, 10_000], 1).is_err());
    // 角色槽越界被拒绝。
    assert!(s.write_int("MARK", &[99, 0], 1).is_err());
}
