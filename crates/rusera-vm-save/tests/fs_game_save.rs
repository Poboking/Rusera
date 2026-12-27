//! W20-L1 `FsGameSave` 真实文件系统定向单测。
//!
//! 口径：
//! - 槽位 `save_slot`/`load_slot` 必须走 `slot_service`（SaveBridge 抓取/编码 + 门控 + 备份），
//!   落盘 `saveNN.sav`（`fs_port.rs`）；save→decode→encode 字节稳定，saveText 进档头 description。
//! - `DELDATA` 幂等删除；缺档 `LOADDATA` → `GameSaveError::Fault`（C# NotExistPath）。
//! - `SAVECHARA`/`LOADCHARA` 落 `dat/chara_<name>.dat`（CharVar=3），`SAVEVAR`/`LOADVAR` 落
//!   `dat/var_<name>.dat`（Var=2）；缺档读返回 0（C# RESULT=0）。
//! - `RESETGLOBAL` 不 panic。
//!
//! 临时目录隔离，不依赖真实游戏根；`load_game_base` 缺 GAMEBASE.CSV 时返回默认门控（0/0）。
#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use rusera_vm_exec::{GameSave, GameSaveError};
use rusera_vm_save::FsGameSave;
use rusera_vm_store::VariableStore;

static COUNTER: AtomicU32 = AtomicU32::new(0);

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "rusera-w20-l1-fsgamesave-{}-{}-{}",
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

fn store() -> VariableStore {
    VariableStore::new_system(2)
}

#[test]
fn slot_save_writes_save_nn_sav_with_savetext_and_codec_stable() {
    let root = TempRoot::new("slot");
    // 本用例断言 binary 档头 description；显式开 binary（无配置时 FsGameSave 随 config 默认走文本）。
    fs::write(
        root.path().join("emuera.config"),
        "USE THE BINARY FORMAT FOR SAVING DATA:TRUE\n",
    )
    .unwrap();
    let mut game = FsGameSave::new(root.path());
    let s = store();

    game.save_slot(3, "提示文本", &s).expect("save_slot");
    let file = root.path().join("save03.sav");
    assert!(file.is_file(), "save03.sav must exist");
    let bytes = fs::read(&file).unwrap();
    assert!(!bytes.is_empty());

    // saveText 进档头 description（C# SaveToStreamBinary 的 saveDataText）。
    let save = rusera_vm_save::decode(&bytes).expect("decode slot");
    match &save {
        rusera_vm_save::Save::Binary(b) => {
            let desc = String::from_utf16_lossy(&b.description.units);
            assert_eq!(desc, "提示文本");
        }
        other => panic!("expected binary save, got {other:?}"),
    }

    // save → decode → encode 稳定（canonical 重编码幂等）。
    let enc1 = save.encode();
    let save2 = rusera_vm_save::decode(&enc1).expect("re-decode");
    let enc2 = save2.encode();
    assert_eq!(enc1, enc2, "encode(decode(bytes)) must be stable");
}

#[test]
fn slot_load_roundtrip_and_missing_fault() {
    let root = TempRoot::new("load");
    let mut game = FsGameSave::new(root.path());
    let s = store();
    game.save_slot(1, "x", &s).expect("save");

    let mut loaded = store();
    game.load_slot(1, &mut loaded).expect("load existing slot");

    // 缺档 → Fault（exec 层映射 ExeEE/NotExistPath）。
    let mut empty = store();
    match game.load_slot(99, &mut empty) {
        Err(GameSaveError::Fault(msg)) => assert!(msg.contains("LOADDATA"), "{msg}"),
        other => panic!("expected Fault for missing slot, got {other:?}"),
    }
}

#[test]
fn delete_slot_is_idempotent() {
    let root = TempRoot::new("del");
    let mut game = FsGameSave::new(root.path());
    let s = store();
    game.save_slot(2, "x", &s).expect("save");
    assert!(root.path().join("save02.sav").is_file());

    game.delete_slot(2).expect("delete");
    assert!(!root.path().join("save02.sav").exists());
    // 缺档幂等（FsSavePort::delete 缺失返回 Ok(false)）。
    game.delete_slot(2).expect("delete missing is ok");
}

#[test]
fn chara_save_load_roundtrip_and_missing_zero() {
    let root = TempRoot::new("chara");
    let mut game = FsGameSave::new(root.path());
    let s = store();

    assert_eq!(game.save_chara("hero", "角色描述", &[0, 1], &s), 1);
    let file = root.path().join("dat").join("chara_hero.dat");
    assert!(file.is_file(), "dat/chara_hero.dat must exist");

    let mut loaded = store();
    assert_eq!(game.load_chara("hero", &mut loaded), 1);

    // 缺档 → RESULT=0（C# LoadChara VariableEvaluator.cs:2289-2292）。
    let mut empty = store();
    assert_eq!(game.load_chara("absent", &mut empty), 0);
}

#[test]
fn var_save_load_roundtrip_and_missing_zero() {
    let root = TempRoot::new("var");
    let mut game = FsGameSave::new(root.path());
    let s = store();

    game.save_var("myset", "变量描述", &[], &s).expect("save_var");
    let file = root.path().join("dat").join("var_myset.dat");
    assert!(file.is_file(), "dat/var_myset.dat must exist");

    let mut loaded = store();
    assert_eq!(game.load_var("myset", &mut loaded), 1);

    let mut empty = store();
    assert_eq!(game.load_var("absent", &mut empty), 0);
}

#[test]
fn reset_global_does_not_panic() {
    let root = TempRoot::new("reset");
    let mut game = FsGameSave::new(root.path());
    let mut s = store();
    game.reset_global(&mut s);
}

#[test]
fn unsafe_name_is_sanitized_to_prevent_traversal() {
    let root = TempRoot::new("sanitize");
    let mut game = FsGameSave::new(root.path());
    let s = store();
    // 含路径分隔符/穿越的名字不得逃出 dat/：分隔符被替换为 '_'，落盘为 dat/ 下的扁平文件名。
    assert_eq!(game.save_chara("../../evil", "m", &[], &s), 1);
    let dat = root.path().join("dat");
    assert!(dat.is_dir());
    let mut found = false;
    for entry in fs::read_dir(&dat).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        assert!(path.parent() == Some(dat.as_path()), "file escaped dat/: {path:?}");
        assert!(!name.contains('/') && !name.contains('\\'));
        assert!(name.starts_with("chara_"));
        found = true;
    }
    assert!(found, "expected a chara file under dat/");
    // 同一清洗规则下可往返。
    assert_eq!(game.load_chara("../../evil", &mut store()), 1);
}
