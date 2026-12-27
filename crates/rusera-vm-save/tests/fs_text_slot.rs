//! W28-L5 轮9：`FsGameSave` Normal 槽位按 `emuera.config` 的 `SystemSaveInBinary=false`
//! 走文本档写回（`saveNN.sav` 内容为 UTF-8 文本，`decode` 自动识别）并经 `load_slot` 读回。
//!
//! 文件名仍为 `save{slot:02}.sav`（C# 文本/二进制共用槽位扩展名；宿主若要独立文本名
//! 由 `FsSavePort` 文件名策略扩展，属外接缝）。CharVar/Var 独立 dat 容器固定 binary，不在此列。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use rusera_vm_exec::GameSave;
use rusera_vm_save::{decode, FsGameSave, Save};
use rusera_vm_store::VariableStore;

static COUNTER: AtomicU32 = AtomicU32::new(0);

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "rusera-w28-l5-fs-text-slot-{}-{}-{}",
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

#[test]
fn text_mode_slot_writes_text_and_loads_roundtrip() {
    let root = TempRoot::new("textslot");
    fs::write(
        root.path().join("emuera.config"),
        "USE THE BINARY FORMAT FOR SAVING DATA:FALSE\n",
    )
    .unwrap();

    let mut game = FsGameSave::new(root.path());
    let src = VariableStore::new_system(2);
    game.save_slot(7, "文本档", &src).expect("save_slot text");

    let file = root.path().join("save07.sav");
    assert!(file.is_file(), "文本模式仍落 save07.sav");
    let bytes = fs::read(&file).unwrap();

    let save = decode(&bytes).expect("decode text slot");
    assert!(matches!(save, Save::Text(_)), "config=FALSE 应产 Save::Text");
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("__EMUERA_1808_STRAT__"), "Normal 文本档缺 EMU_START 段标记");

    let mut dst = VariableStore::new_system(2);
    game.load_slot(7, &mut dst).expect("load_slot text roundtrip");
}

/// 一个用户整型变量 USR_INT（一维 [4]），返回 store 与其 def id。
fn float9_user_int_store() -> (VariableStore, u32) {
    use rusera_vm_store::{make_def, system_defs, Storage};
    let mut defs = system_defs();
    let base = defs.len() as u32;
    let col = defs
        .iter()
        .filter(|d| d.storage == Storage::GInt1)
        .map(|d| d.index + 1)
        .max()
        .unwrap_or(0);
    let mut int_def = make_def("USR_INT", Storage::GInt1, col, &[4], true);
    int_def.is_user = true;
    defs.push(int_def);
    (VariableStore::from_defs(defs, 0), base)
}

#[test]
fn float9_read_options_via_facade_builder_roundtrips_user_var() {
    // r18：FsGameSave::with_text_read_options 把 Float9 读选项送到 load_slot（宿主按 PC 4.981
    // 文本档注入；Kotlin SaveTextFormat.kt:629）。写档经 slot_service 用 Float9 段集产出。
    use rusera_vm_save::bridge::{BridgeOptions, SaveMeta};
    use rusera_vm_save::fs_port::FsSavePort;
    use rusera_vm_save::slot_service::{save_slot, BackupPolicy, SlotSaveRequest};
    use rusera_vm_save::{GameBaseData, TextExtensionSegments, TextReadOptions};

    let root = TempRoot::new("float9-facade");
    fs::write(
        root.path().join("emuera.config"),
        "USE THE BINARY FORMAT FOR SAVING DATA:FALSE\n",
    )
    .unwrap();

    let (mut src, iid) = float9_user_int_store();
    src.write_int_def(iid, &[0], 77).unwrap();

    let mut port = FsSavePort::new(root.path());
    let gb = GameBaseData::new(0, 0);
    let opts = BridgeOptions {
        system_save_in_binary: false,
        text_segments: TextExtensionSegments::Float9,
        ..BridgeOptions::default()
    };
    save_slot(
        &mut port,
        None,
        SlotSaveRequest {
            slot: 8,
            store: &src,
            game_base: &gb,
            meta: SaveMeta {
                unique_code: 0,
                script_version: 0,
                description: String::new(),
            },
            options: &opts,
            compress: false,
            backup: BackupPolicy::default(),
        },
    )
    .unwrap();

    let mut game = FsGameSave::new(root.path()).with_text_read_options(TextReadOptions {
        segments: TextExtensionSegments::Float9,
        ..Default::default()
    });
    let (mut dst, _) = float9_user_int_store();
    game.load_slot(8, &mut dst).expect("facade float9 load");
    assert_eq!(dst.read_int_def(iid, &[0]).unwrap(), 77);
}

#[test]
fn float9_builder_writes_and_reads_same_segment_layout_with_user_float() {
    use rusera_vm_save::{TextExtensionSegments, TextReadOptions};
    use rusera_vm_store::{make_def, system_defs, VarType};

    let root = TempRoot::new("float9-self");
    fs::write(
        root.path().join("emuera.config"),
        "USE THE BINARY FORMAT FOR SAVING DATA:FALSE\n",
    )
    .unwrap();
    let mut defs = system_defs();
    let col = defs
        .iter()
        .filter(|d| d.storage == rusera_vm_store::Storage::Float1)
        .map(|d| d.index + 1)
        .max()
        .unwrap_or(0);
    let mut float_def = make_def("USR_FLOAT9", rusera_vm_store::Storage::Float1, col, &[2], true);
    float_def.is_user = true;
    defs.push(float_def);
    let mut src = VariableStore::from_defs(defs, 0);
    let fid = src.def_id("USR_FLOAT9").unwrap();
    assert_eq!(src.def_by_id(fid).unwrap().typ, VarType::Float);
    src.write_real_def(fid, &[1], rusera_vm_store::ErbReal(12.25)).unwrap();

    let mut game = FsGameSave::new(root.path()).with_text_read_options(TextReadOptions {
        segments: TextExtensionSegments::Float9,
        ..Default::default()
    });
    game.save_slot(9, "float9 self roundtrip", &src).unwrap();
    let mut dst = VariableStore::from_defs(src.defs().to_vec(), 0);
    game.load_slot(9, &mut dst).expect("same instance must read its Float9 text save");
    assert_eq!(dst.read_real_def(fid, &[1]).unwrap().bits(), 12.25f64.to_bits());
}
