//! W21-L4 Golden lane：DELCHARA 真删除（左移压缩 + 尾槽清零 + 计数递减）
//! 与角色族 COPYCHARA / SWAPCHARA / ADDCOPYCHARA 的 store 层定向单测。
//!
//! 语义锚：
//! - DELCHARA：C# `VariableEvaluator.cs:1241-1249`（OoR 判定 + Dispose + RemoveAt）；
//!   Kotlin `VariableStore.deleteCharacter`（VariableStore.kt:2320-2326）→
//!   `CharacterTable.removeAt`（CharacterTable.kt:164-169, 229-244）。
//! - COPYCHARA：Kotlin `VariableStore.kt:2441-2449` → `CharacterTable.copy`（CharacterTable.kt:171-183）。
//! - SWAPCHARA：Kotlin `VariableStore.kt:2472-2488` → `CharacterTable.swap`（CharacterTable.kt:273-287）。
//! - ADDCOPYCHARA：Kotlin `VariableStore.kt:2458-2465`；C# `VariableEvaluator.cs:1368-1376`。
//!
//! 注意：C# `Process.cs:1614-1660` 是 ARRAYSHIFT，不是 DELCHARA（契约锚点订正）。

use rusera_vm_store::{ErbStr, StoreFault, VariableStore};

fn three_slots() -> VariableStore {
    let mut s = VariableStore::new_system(4);
    s.add_chara_slot().unwrap(); // 0
    s.add_chara_slot().unwrap(); // 1
    s.add_chara_slot().unwrap(); // 2
    s.write_int("MARK", &[0, 0], 11).unwrap();
    s.write_int("MARK", &[1, 0], 22).unwrap();
    s.write_int("MARK", &[2, 0], 33).unwrap();
    s.write_int("MARK", &[2, 1], 333).unwrap();
    s.write_str("NAME", &[0], &ErbStr::from_str("A")).unwrap();
    s.write_str("NAME", &[1], &ErbStr::from_str("B")).unwrap();
    s.write_str("NAME", &[2], &ErbStr::from_str("C")).unwrap();
    s
}

#[test]
fn delete_character_middle_shifts_left_zeroes_tail_and_decrements() {
    let mut s = three_slots();
    assert_eq!(s.active_chara_count(), 3);

    s.delete_character(1).unwrap();

    assert_eq!(s.active_chara_count(), 2);
    // 左移：旧 0 保留，旧 2 落到 1（含同一槽的第 2 个元素，验证按行整体移动）。
    assert_eq!(s.read_int("MARK", &[0, 0]).unwrap(), 11);
    assert_eq!(s.read_int("MARK", &[1, 0]).unwrap(), 33);
    assert_eq!(s.read_int("MARK", &[1, 1]).unwrap(), 333);
    // 字符串银行同步左移。
    assert_eq!(s.read_str("NAME", &[0]).unwrap(), &ErbStr::from_str("A"));
    assert_eq!(s.read_str("NAME", &[1]).unwrap(), &ErbStr::from_str("C"));
    // 尾槽（旧 active-1=2）随左移后已不在活跃登记内：官方 CharacterList.Count=2，
    // 角色位闸 arg1 拒读 pos=2（C# CharaVariableToken.cs:58）；尾行清零是内部行为。
    assert!(matches!(
        s.read_int("MARK", &[2, 0]),
        Err(StoreFault::CharaOor { arg_no: 1, val: 2, .. })
    ));
    assert!(matches!(s.read_int("MARK", &[2, 1]), Err(StoreFault::CharaOor { .. })));
    assert!(matches!(s.read_str("NAME", &[2]), Err(StoreFault::CharaOor { .. })));
}

#[test]
fn delete_character_first_and_last() {
    // 删首槽：整体左移。
    let mut s = three_slots();
    s.delete_character(0).unwrap();
    assert_eq!(s.active_chara_count(), 2);
    assert_eq!(s.read_int("MARK", &[0, 0]).unwrap(), 22);
    assert_eq!(s.read_int("MARK", &[1, 0]).unwrap(), 33);
    assert_eq!(s.read_str("NAME", &[0]).unwrap(), &ErbStr::from_str("B"));
    assert_eq!(s.read_str("NAME", &[1]).unwrap(), &ErbStr::from_str("C"));

    // 删末槽：不移动，仅清零尾行并递减。
    let mut s = three_slots();
    s.delete_character(2).unwrap();
    assert_eq!(s.active_chara_count(), 2);
    assert_eq!(s.read_int("MARK", &[0, 0]).unwrap(), 11);
    assert_eq!(s.read_int("MARK", &[1, 0]).unwrap(), 22);
    // 删末槽后 active=2，pos=2 已非活跃登记，角色位闸 arg1 拒读（C# CharaVariableToken.cs:58）。
    assert!(matches!(
        s.read_int("MARK", &[2, 0]),
        Err(StoreFault::CharaOor { arg_no: 1, val: 2, .. })
    ));
    assert!(matches!(s.read_str("NAME", &[2]), Err(StoreFault::CharaOor { .. })));
}

#[test]
fn delete_character_oor_rejected_before_mutation() {
    let mut s = three_slots();
    // 负数。
    assert!(matches!(
        s.delete_character(-1),
        Err(StoreFault::CharaOor { .. })
    ));
    // 等于活动数（越界）。
    assert!(matches!(
        s.delete_character(3),
        Err(StoreFault::CharaOor { .. })
    ));
    // 远超容量。
    assert!(matches!(
        s.delete_character(99),
        Err(StoreFault::CharaOor { .. })
    ));
    // 失败后状态不变。
    assert_eq!(s.active_chara_count(), 3);
    assert_eq!(s.read_int("MARK", &[1, 0]).unwrap(), 22);
}

#[test]
fn delete_then_add_reuses_compacted_slot() {
    let mut s = three_slots();
    s.delete_character(0).unwrap(); // active 3→2，槽 0=旧1，槽1=旧2
    assert_eq!(s.active_chara_count(), 2);
    // 追加复用 pos=2（新尾位），add_chara_slot 先清零。
    let pos = s.add_chara_slot().unwrap();
    assert_eq!(pos, 2);
    assert_eq!(s.active_chara_count(), 3);
    assert_eq!(s.read_int("MARK", &[2, 0]).unwrap(), 0);
    assert_eq!(s.read_str("NAME", &[2]).unwrap(), &ErbStr::empty());
    // 既有压缩结果不受影响。
    assert_eq!(s.read_int("MARK", &[0, 0]).unwrap(), 22);
    assert_eq!(s.read_int("MARK", &[1, 0]).unwrap(), 33);
}

#[test]
fn copy_character_overwrites_target_and_validates_bounds() {
    let mut s = three_slots();
    s.copy_character(0, 1).unwrap();
    assert_eq!(s.active_chara_count(), 3);
    assert_eq!(s.read_int("MARK", &[1, 0]).unwrap(), 11);
    assert_eq!(s.read_str("NAME", &[1]).unwrap(), &ErbStr::from_str("A"));
    // 源不变。
    assert_eq!(s.read_int("MARK", &[0, 0]).unwrap(), 11);

    // 同位幂等。
    s.copy_character(2, 2).unwrap();
    assert_eq!(s.read_int("MARK", &[2, 0]).unwrap(), 33);

    // 越界（源/目标）。
    assert!(matches!(s.copy_character(3, 0), Err(StoreFault::CharaOor { .. })));
    assert!(matches!(s.copy_character(0, 3), Err(StoreFault::CharaOor { .. })));
    assert!(matches!(s.copy_character(-1, 0), Err(StoreFault::CharaOor { .. })));
}

#[test]
fn swap_characters_exchanges_rows_and_validates_bounds() {
    let mut s = three_slots();
    s.swap_characters(0, 1).unwrap();
    assert_eq!(s.active_chara_count(), 3);
    assert_eq!(s.read_int("MARK", &[0, 0]).unwrap(), 22);
    assert_eq!(s.read_int("MARK", &[1, 0]).unwrap(), 11);
    assert_eq!(s.read_str("NAME", &[0]).unwrap(), &ErbStr::from_str("B"));
    assert_eq!(s.read_str("NAME", &[1]).unwrap(), &ErbStr::from_str("A"));

    // 同位幂等。
    s.swap_characters(2, 2).unwrap();
    assert_eq!(s.read_int("MARK", &[2, 0]).unwrap(), 33);

    assert!(matches!(s.swap_characters(0, 3), Err(StoreFault::CharaOor { .. })));
    assert!(matches!(s.swap_characters(99, 0), Err(StoreFault::CharaOor { .. })));
}

#[test]
fn add_copy_character_validates_source_before_append_and_copies() {
    let mut s = three_slots();
    let pos = s.add_copy_character(0).unwrap();
    assert_eq!(pos, 3);
    assert_eq!(s.active_chara_count(), 4);
    // 新尾位是源 0 的副本。
    assert_eq!(s.read_int("MARK", &[3, 0]).unwrap(), 11);
    assert_eq!(s.read_str("NAME", &[3]).unwrap(), &ErbStr::from_str("A"));
    // 既有槽不变。
    assert_eq!(s.read_int("MARK", &[0, 0]).unwrap(), 11);

    // 源越界：判界先于追加，活动数不变。
    let before = s.active_chara_count();
    assert!(matches!(
        s.add_copy_character(99),
        Err(StoreFault::CharaOor { .. })
    ));
    assert!(matches!(
        s.add_copy_character(-1),
        Err(StoreFault::CharaOor { .. })
    ));
    assert_eq!(s.active_chara_count(), before);
}
