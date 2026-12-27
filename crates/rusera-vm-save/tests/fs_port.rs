//! `FsSavePort` 的定向单测：槽位命名/目录布局/错误族/文本档编码。
//!
//! 口径锚：`SaveDataProbe.kt`（`saveName` / `candidatePaths`）、`SaveConfig.kt`
//! （`saveFolderPrefix`）、`SaveRoundTripTest.kt`（save/load 槽位往返）。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use rusera_vm_ports::save::{SavePort, SavePortError};
use rusera_vm_save::fs_port::{FsSavePort, DEFAULT_TEXT_FILE};
use rusera_vm_save::probe::{candidate_paths, SaveFileKind};

static COUNTER: AtomicU32 = AtomicU32::new(0);

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "rusera-vm-save-fsport-{}-{}-{}",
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
fn slot_roundtrip_listing_exists_delete() {
    let root = TempRoot::new("roundtrip");
    let mut port = FsSavePort::new(root.path());
    assert_eq!(DEFAULT_TEXT_FILE, "save.sav");

    assert!(!port.exists(0).unwrap());
    assert_eq!(port.load_slot(0).unwrap(), None);
    assert!(!port.delete(0).unwrap());

    port.save_slot(0, b"slot-zero").unwrap();
    port.save_slot(2, b"slot-two-data").unwrap();
    port.save_slot(10, b"ten").unwrap();
    port.save_slot(2, b"overwritten").unwrap();

    // 缺省布局：写入 root/saveNN.sav（旧根目录）。
    assert!(root.path().join("save00.sav").is_file());
    assert!(root.path().join("save02.sav").is_file());
    assert!(root.path().join("save10.sav").is_file());

    assert_eq!(port.load_slot(0).unwrap().as_deref(), Some(&b"slot-zero"[..]));
    assert_eq!(port.load_slot(2).unwrap().as_deref(), Some(&b"overwritten"[..]));
    assert_eq!(port.load_slot(10).unwrap().as_deref(), Some(&b"ten"[..]));
    assert!(port.exists(2).unwrap());
    assert_eq!(port.load_slot(3).unwrap(), None);

    // 非槽位文件/目录不进入列表；id 升序、name 为磁盘文件名、bytes 为文件长度。
    fs::write(root.path().join("global.sav"), b"global").unwrap();
    fs::write(root.path().join("chara_00.dat"), b"chara").unwrap();
    fs::write(root.path().join("notes.txt"), b"notes").unwrap();
    fs::write(root.path().join("saveX.sav"), b"bad name").unwrap();
    fs::create_dir_all(root.path().join("save05.sav")).unwrap();
    let listed = port.list_slots().unwrap();
    assert_eq!(
        listed.iter().map(|s| (s.id, s.name.as_str(), s.bytes)).collect::<Vec<_>>(),
        vec![
            (0, "save00.sav", 9),
            (2, "save02.sav", 11),
            (10, "save10.sav", 3),
        ]
    );

    assert!(port.delete(2).unwrap());
    assert!(!port.delete(2).unwrap());
    assert_eq!(port.load_slot(2).unwrap(), None);
    assert_eq!(
        port.list_slots().unwrap().iter().map(|s| s.id).collect::<Vec<_>>(),
        vec![0, 10]
    );
}

#[test]
fn save_folder_layout_and_candidate_order() {
    let root = TempRoot::new("layout");

    // Some(true)：只读写 sav/ 子目录，缺目录时写入自动建。
    let mut folder = FsSavePort::new(root.path()).with_save_folder(true);
    assert_eq!(folder.load_slot(1).unwrap(), None);
    assert!(folder.list_slots().unwrap().is_empty());
    folder.save_slot(1, b"in-sav").unwrap();
    assert!(root.path().join("sav").join("save01.sav").is_file());
    assert_eq!(folder.load_slot(1).unwrap().as_deref(), Some(&b"in-sav"[..]));
    assert_eq!(
        folder.list_slots().unwrap(),
        vec![rusera_vm_ports::save::SaveSlot {
            id: 1,
            name: "save01.sav".to_string(),
            bytes: 6,
        }]
    );

    // Some(false)：只读写根目录，不受 sav/ 里的同名档干扰。
    let mut legacy = FsSavePort::new(root.path()).with_save_folder(false);
    assert_eq!(legacy.load_slot(1).unwrap(), None);
    legacy.save_slot(1, b"in-root").unwrap();
    assert_eq!(legacy.load_slot(1).unwrap().as_deref(), Some(&b"in-root"[..]));

    // None（缺省）：读取先根后 sav/，删除只删第一个命中的候选。
    let mut dual = FsSavePort::new(root.path());
    assert_eq!(dual.load_slot(1).unwrap().as_deref(), Some(&b"in-root"[..]));
    assert!(dual.exists(1).unwrap());
    assert!(dual.delete(1).unwrap());
    assert_eq!(dual.load_slot(1).unwrap().as_deref(), Some(&b"in-sav"[..]));
    assert!(dual.delete(1).unwrap());
    assert_eq!(dual.load_slot(1).unwrap(), None);

    // 缺省布局写入时落根目录。
    dual.save_slot(7, b"seven").unwrap();
    assert!(root.path().join("save07.sav").is_file());
    assert!(!root.path().join("sav").join("save07.sav").exists());

    // 候选顺序与 probe::candidate_paths 同口径（相对 root 的文件名后缀）。
    let root_str = root.path().to_string_lossy().replace('\\', "/");
    let probe_paths = candidate_paths(&root_str, SaveFileKind::Normal, 0, None);
    let port_paths: Vec<String> = dual
        .candidate_paths(0)
        .unwrap()
        .iter()
        .map(|p| p.strip_prefix(root.path()).unwrap().to_string_lossy().replace('\\', "/"))
        .collect();
    assert_eq!(port_paths, probe_paths);
}

#[test]
fn invalid_slot_is_rejected() {
    let root = TempRoot::new("invalid");
    let mut port = FsSavePort::new(root.path());
    assert_eq!(port.save_slot(-1, b"x"), Err(SavePortError::InvalidSlot(-1)));
    assert_eq!(port.load_slot(-2), Err(SavePortError::InvalidSlot(-2)));
    assert_eq!(port.exists(-3), Err(SavePortError::InvalidSlot(-3)));
    assert_eq!(port.delete(-4), Err(SavePortError::InvalidSlot(-4)));
    assert_eq!(port.candidate_paths(-5), Err(SavePortError::InvalidSlot(-5)));
}

#[test]
fn list_slots_keeps_first_candidate_and_sort_order_in_linear_time() {
    let root = TempRoot::new("dedup");
    fs::create_dir_all(root.path().join("sav")).unwrap();
    // Same id with two textual spellings: lexical order picks save03.sav first.
    fs::write(root.path().join("save3.sav"), b"short").unwrap();
    fs::write(root.path().join("save03.sav"), b"long-name").unwrap();
    // Root id 1 shadows sav/save1.sav under the default dual-directory layout.
    fs::write(root.path().join("save01.sav"), b"root").unwrap();
    fs::write(root.path().join("sav").join("save1.sav"), b"sub!").unwrap();
    fs::write(root.path().join("sav").join("save02.sav"), b"two").unwrap();

    let mut port = FsSavePort::new(root.path());
    assert_eq!(
        port.list_slots().unwrap(),
        vec![
            rusera_vm_ports::save::SaveSlot {
                id: 1,
                name: "save01.sav".to_string(),
                bytes: 4,
            },
            rusera_vm_ports::save::SaveSlot {
                id: 2,
                name: "save02.sav".to_string(),
                bytes: 3,
            },
            rusera_vm_ports::save::SaveSlot {
                id: 3,
                name: "save03.sav".to_string(),
                bytes: 9,
            },
        ]
    );
}

#[test]
fn io_failures_map_to_io_error_family() {
    let root = TempRoot::new("io");

    // 写槽：sav 是普通文件、无法建目录 → Io（不是 InvalidSlot）。
    fs::write(root.path().join("sav"), b"not a dir").unwrap();
    let mut blocked_write = FsSavePort::new(root.path()).with_save_folder(true);
    match blocked_write.save_slot(0, b"payload") {
        Err(SavePortError::Io(msg)) => {
            assert!(msg.contains("save_slot"), "op tag in message: {msg}");
        }
        other => panic!("expected Io, got {other:?}"),
    }

    // 读槽：候选路径是目录 → Io（不是 NotFound 的空结果）。
    let root2 = TempRoot::new("io-read");
    fs::create_dir_all(root2.path().join("save00.sav")).unwrap();
    let mut blocked_read = FsSavePort::new(root2.path()).with_save_folder(false);
    match blocked_read.load_slot(0) {
        Err(SavePortError::Io(msg)) => assert!(msg.contains("load_slot"), "{msg}"),
        other => panic!("expected Io, got {other:?}"),
    }
    match blocked_read.delete(0) {
        Err(SavePortError::Io(msg)) => assert!(msg.contains("delete"), "{msg}"),
        other => panic!("expected Io, got {other:?}"),
    }

    // 文本档落点是目录 → 写/读都 Io。
    let root3 = TempRoot::new("io-text");
    fs::create_dir_all(root3.path().join("legacy.sav")).unwrap();
    let mut text_port = FsSavePort::new(root3.path()).with_text_file("legacy.sav");
    assert!(matches!(text_port.text_save("x"), Err(SavePortError::Io(_))));
    assert!(matches!(text_port.text_load(), Err(SavePortError::Io(_))));
}

#[test]
fn text_slot_encoding_and_custom_name() {
    let root = TempRoot::new("text");
    let mut port = FsSavePort::new(root.path());
    assert_eq!(port.text_path(), root.path().join("save.sav"));
    assert_eq!(port.text_load().unwrap(), None);

    let content = "7153\n7\n测试描述\n";
    port.text_save(content).unwrap();
    assert_eq!(fs::read(root.path().join("save.sav")).unwrap(), content.as_bytes());
    assert_eq!(port.text_load().unwrap().as_deref(), Some(content));

    // 自定义文本档名。
    let mut custom = FsSavePort::new(root.path()).with_text_file("legacy.txt");
    assert_eq!(custom.text_path(), root.path().join("legacy.txt"));
    custom.text_save("custom-text").unwrap();
    assert_eq!(fs::read(root.path().join("legacy.txt")).unwrap(), b"custom-text");
    assert_eq!(custom.text_load().unwrap().as_deref(), Some("custom-text"));

    // BOM 口径：UTF-16LE BOM 的文本档按 UTF-16 解。
    let mut utf16 = vec![0xFF, 0xFE];
    for unit in "旧档".encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    fs::write(root.path().join("utf16.sav"), &utf16).unwrap();
    let mut u16port = FsSavePort::new(root.path()).with_text_file("utf16.sav");
    assert_eq!(u16port.text_load().unwrap().as_deref(), Some("旧档"));
}
