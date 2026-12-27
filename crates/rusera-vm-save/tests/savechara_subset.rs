//! SAVECHARA 子集读写对称定向测试（读侧对齐 C# AddRange 追加语义）。
//!
//! 口径（r20 对齐 C# `VariableEvaluator.LoadChara`，`VariableEvaluator.cs:2663-2709`，
//! `CharacterList.AddRange` 在 `:2694`）：
//! - `save_chara(name, mes, charas)` 非空 charas 只抓取指定角色槽位（落盘 CharVar 块数=子集大小）；
//! - `load_chara` 把块按块序**追加到当前活跃角色表末尾**（基址 `active_chara_count()`），
//!   不按块内 `NO` 覆写、不覆盖既有角色；写前 `ensure_chara_capacity` 扩容并激活新槽；
//! - 空 charas 维持全量（w20 既有往返覆盖，本文件不重复）。
#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use rusera_vm_exec::GameSave;
use rusera_vm_save::{FsGameSave, Save};
use rusera_vm_store::VariableStore;

static COUNTER: AtomicU32 = AtomicU32::new(0);

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "rusera-w28-l5-chara-subset-{}-{}-{}",
            std::process::id(),
            tag,
            n
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp root");
        Self(path)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn three_chara_store() -> VariableStore {
    let mut store = VariableStore::new_system(3);
    for _ in 0..3 {
        store.add_chara_slot().expect("activate fixture chara slot");
    }
    store
}

#[test]
fn save_chara_subset_writes_only_selected_blocks_and_load_appends_to_end() {
    let root = TempRoot::new("subset");
    let mut game = FsGameSave::new(root.path());

    // 源 store：3 个角色，NO=槽位号；只选 pos=2 写档。
    let mut src = three_chara_store();
    for pos in 0..3i64 {
        src.write_int("NO", &[pos], pos).expect("write NO");
    }
    assert_eq!(game.save_chara("sub", "mes", &[2], &src), 1);

    let file = root.path().join("dat").join("chara_sub.dat");
    assert!(file.is_file(), "dat/chara_sub.dat must exist");
    let bytes = fs::read(&file).unwrap();
    let save = rusera_vm_save::decode(&bytes).expect("decode chara dat");
    let Save::Binary(binary) = &save else {
        panic!("expected binary CharVar");
    };
    match &binary.body {
        rusera_vm_save::BinaryBody::CharVar { characters, .. } => {
            assert_eq!(
                characters.len(),
                1,
                "subset capture must emit exactly one block"
            );
        }
        other => panic!("expected CharVar body, got {other:?}"),
    }

    // 目标 store：预置 3 个角色的哨兵 NO（100/101/102），模拟已有角色数据（容量=活跃=3）。
    let mut dst = three_chara_store();
    for (pos, no) in [(0i64, 100i64), (1, 101), (2, 102)] {
        dst.write_int("NO", &[pos], no).expect("seed sentinel NO");
    }
    assert_eq!(game.load_chara("sub", &mut dst), 1);

    // C# AddRange 追加：块追加到 pos3（base=3），原 pos0/1/2 哨兵不被覆盖；活跃数 3→4，
    // 容量经 ensure_chara_capacity 由 3 抬到 4。
    assert_eq!(dst.active_chara_count(), 4);
    assert_eq!(dst.chara_count(), 4);
    assert_eq!(dst.read_int("NO", &[0]).unwrap(), 100);
    assert_eq!(dst.read_int("NO", &[1]).unwrap(), 101);
    assert_eq!(dst.read_int("NO", &[2]).unwrap(), 102);
    // 块内 NO=2 随块写入追加槽位 pos3（SoA 角色位与 NO 变量值解耦）。
    assert_eq!(dst.read_int("NO", &[3]).unwrap(), 2);
}

#[test]
fn load_chara_appends_beyond_preallocated_capacity_and_grows() {
    let root = TempRoot::new("cap");
    let mut game = FsGameSave::new(root.path());

    // 源：3 角色，只存 pos=2（块内 NO=2）。
    let mut src = three_chara_store();
    for pos in 0..3i64 {
        src.write_int("NO", &[pos], pos).expect("write NO");
    }
    assert_eq!(game.save_chara("cap", "mes", &[2], &src), 1);

    // 目标：预分配容量仅 2、活跃 2（满），哨兵 NO=100/101。
    let mut dst = VariableStore::new_system(2);
    for _ in 0..2 {
        dst.add_chara_slot().expect("activate fixture chara slot");
    }
    for (pos, no) in [(0i64, 100i64), (1, 101)] {
        dst.write_int("NO", &[pos], no).expect("seed sentinel NO");
    }
    assert_eq!(dst.chara_count(), 2);
    assert_eq!(dst.active_chara_count(), 2);

    // 旧实现仅 set_active(3) 会因 n>容量返 CharaOor（load_chara 返 0）；
    // r20 先 ensure_chara_capacity(3) 扩容再激活，追加成功。
    assert_eq!(game.load_chara("cap", &mut dst), 1);

    assert_eq!(dst.active_chara_count(), 3);
    assert_eq!(dst.chara_count(), 3, "capacity must be grown to 3");
    assert_eq!(dst.read_int("NO", &[0]).unwrap(), 100);
    assert_eq!(dst.read_int("NO", &[1]).unwrap(), 101);
    assert_eq!(dst.read_int("NO", &[2]).unwrap(), 2);
}
