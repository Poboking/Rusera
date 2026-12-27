//! `SaveFolderMigration.kt:59-495` + `SidecarSaveInventory.kt:19-67` 的定向单测：
//! 九个结局出口、配对随迁、孤儿 GC、通配与伴生件形状，以及 `RootedMigrationIo` 的真磁盘落点。

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;

use rusera_vm_save::inventory::{
    companion_body_of, companion_paths, container_path, is_logical_save_body, CONTAINER_SUFFIX,
};
use rusera_vm_save::migration::{
    gc_orphan_sidecar_companions, matches_save_pattern, migrate, runs_orphan_gc, MigrationDialog,
    MigrationOutcome, MigrationResult, RootedMigrationIo, SaveFileIo, SaveFolderConfig,
    SaveFolderIo, MES_FAILED_CREATE_SAV_FOLDER, MES_FAILED_MOVE_SAV_FILES,
    MES_MISSING_SAV_FOLDER, MES_SAV_FOLDER_CREATED, TITLE_DATA_TRANSFER, TITLE_DATA_TRANSFER_FAILURE,
    TITLE_FOLDER_CREATION_FAILURE,
};

struct FakeIo {
    files: RefCell<BTreeSet<String>>,
    sav_exists: Cell<bool>,
    create_ok: Cell<bool>,
    fail_moves: RefCell<BTreeSet<String>>,
    can_enumerate: Cell<bool>,
}

impl FakeIo {
    fn new(names: &[&str]) -> Self {
        Self {
            files: RefCell::new(names.iter().map(|s| s.to_string()).collect()),
            sav_exists: Cell::new(false),
            create_ok: Cell::new(true),
            fail_moves: RefCell::new(BTreeSet::new()),
            can_enumerate: Cell::new(true),
        }
    }

    fn has(&self, name: &str) -> bool {
        self.files.borrow().contains(name)
    }

    fn names(&self) -> Vec<String> {
        self.files.borrow().iter().cloned().collect()
    }
}

impl SaveFileIo for FakeIo {
    fn exists(&self, rel: &str) -> bool {
        self.has(rel)
    }

    fn delete(&self, rel: &str) -> bool {
        self.files.borrow_mut().remove(rel)
    }
}

impl SaveFolderIo for FakeIo {
    fn save_folder_exists(&self) -> bool {
        self.sav_exists.get()
    }

    fn create_save_folder(&self) -> bool {
        if self.create_ok.get() {
            self.sav_exists.set(true);
        }
        self.create_ok.get()
    }

    fn root_save_file_names(&self) -> Vec<String> {
        self.names()
            .into_iter()
            .filter(|n| !n.contains('/') && matches_save_pattern(n))
            .collect()
    }

    fn root_file_names(&self) -> Vec<String> {
        if !self.can_enumerate.get() {
            return Vec::new();
        }
        self.names()
            .into_iter()
            .filter(|n| !n.contains('/'))
            .collect()
    }

    fn move_to_file(&self, from_rel: &str, to_rel: &str) -> bool {
        if self.fail_moves.borrow().contains(from_rel) {
            return false;
        }
        if !self.has(from_rel) || self.has(to_rel) {
            return false;
        }
        self.files.borrow_mut().remove(from_rel);
        self.files.borrow_mut().insert(to_rel.to_string());
        true
    }
}

fn ok_prompt(_: &str, _: &str) -> bool {
    true
}

fn no_prompt(_: &str, _: &str) -> bool {
    false
}

const SIX_COMPANIONS_AFTER_BODY: [&str; 6] = [
    ".journal",
    ".part",
    ".bak",
    ".rt2.part",
    ".rt2.bak",
    ".rt2",
];

#[test]
fn save_pattern_wildcard_cases() {
    for name in ["save.sav", "save00.sav", "save01.sav", "SAVE01.SAV", "Save1000.Sav", "savee.sav", "save😀.sav"] {
        assert!(matches_save_pattern(name), "{name} 应命中");
    }
    for name in [
        "global.sav",
        "save00.sav.rt2",
        "save00.sav.bak",
        "sav.sav",
        "sav/save00.sav",
        "save00.savv",
        "avesave.sav",
        "save00.dat",
        "save.sav ",
        "",
    ] {
        assert!(!matches_save_pattern(name), "{name} 不应命中");
    }
}

#[test]
fn inventory_shapes_and_longest_suffix_first() {
    assert_eq!(CONTAINER_SUFFIX, ".rt2");
    assert_eq!(
        companion_paths("save00.sav"),
        vec![
            "save00.sav.journal",
            "save00.sav.part",
            "save00.sav.bak",
            "save00.sav.rt2.part",
            "save00.sav.rt2.bak",
            "save00.sav.rt2",
        ]
    );
    for suffix in SIX_COMPANIONS_AFTER_BODY {
        let full = format!("save00.sav{suffix}");
        assert_eq!(companion_body_of(&full).as_deref(), Some("save00.sav"), "{full}");
    }
    // 最长后缀先命中：不能把 `save00.sav.rt2.bak` 反推成 `save00.sav`；`.rt2.part` 反推成本体。
    assert_eq!(companion_body_of("global.sav.journal").as_deref(), Some("global.sav"));
    assert_eq!(companion_body_of("notes.sav.bak").as_deref(), Some("notes.sav"));
    // 非伴生件形状 / 只剩后缀（本体为空）。
    for name in ["save00.sav", ".journal", ".rt2", "save00.sav.tmp", ""] {
        assert_eq!(companion_body_of(name), None, "{name}");
    }
    // 后缀剥离只剥一层：`x.rt2.rt2` 的本体是 `x.rt2`（Kotlin removeSuffix 同形）；
    // 它随后会被 is_logical_save_body 拒掉（不以 .sav 结尾）。
    assert_eq!(companion_body_of("save00.sav.rt2.rt2").as_deref(), Some("save00.sav.rt2"));
    assert!(!is_logical_save_body("save00.sav.rt2"));
    assert_eq!(container_path("save00.sav"), "save00.sav.rt2");

    assert!(is_logical_save_body("global.sav"));
    assert!(is_logical_save_body("save00.sav"));
    assert!(is_logical_save_body("SAVE00.SAV"));
    assert!(!is_logical_save_body("notes.sav"));
    assert!(!is_logical_save_body("global.sav.rt2"));
    assert!(!is_logical_save_body("save00.sav.bak"));
}

#[test]
fn switch_off_and_io_not_capable_touch_nothing() {
    let io = FakeIo::new(&["global.sav", "save00.sav"]);
    let off = SaveFolderConfig::new(false);
    let r = migrate(Some(&io), &off, &ok_prompt, None);
    assert_eq!(r, MigrationResult::simple(MigrationOutcome::SwitchOff));
    assert!(!io.sav_exists.get());
    assert!(io.has("global.sav"));

    let on = SaveFolderConfig::new(true);
    let r = migrate(None, &on, &ok_prompt, None);
    assert_eq!(r, MigrationResult::simple(MigrationOutcome::IoNotFolderCapable));
    assert_eq!(off.global_path(), "global.sav");
    assert_eq!(on.global_path(), "sav/global.sav");
}

#[test]
fn folder_already_exists_is_idempotent_but_gc_still_runs() {
    let io = FakeIo::new(&["save01.sav.bak", "save01.sav.rt2"]);
    io.sav_exists.set(true);
    let cfg = SaveFolderConfig::new(true);

    let r = migrate(Some(&io), &cfg, &no_prompt, None);
    assert_eq!(r, MigrationResult::simple(MigrationOutcome::FolderAlreadyExists));
    // 无门 ⇒ 一个伴生件都不碰。
    assert_eq!(io.names(), vec!["save01.sav.bak", "save01.sav.rt2"]);

    let r = migrate(Some(&io), &cfg, &no_prompt, Some(&|| true));
    assert_eq!(r, MigrationResult::simple(MigrationOutcome::FolderAlreadyExists));
    assert!(io.names().is_empty(), "孤儿侧车应被回收: {:?}", io.names());
}

#[test]
fn folder_create_failed_notice_and_no_move() {
    let io = FakeIo::new(&["global.sav", "save00.sav"]);
    io.create_ok.set(false);
    let r = migrate(Some(&io), &SaveFolderConfig::new(true), &ok_prompt, Some(&|| true));
    assert_eq!(r.outcome, MigrationOutcome::FolderCreateFailed);
    assert!(!r.files_moved());
    assert_eq!(r.failed_file, None);
    assert_eq!(
        r.notice,
        Some(MigrationDialog::new(
            TITLE_FOLDER_CREATION_FAILURE,
            MES_FAILED_CREATE_SAV_FOLDER
        ))
    );
    assert!(io.has("global.sav") && io.has("save00.sav"));
}

#[test]
fn nothing_to_move_is_silent_but_runs_orphan_gc() {
    // 没有可搬本体（无 global.sav、无 save*.sav）：只留孤儿侧车与不该碰的文件。
    let io2 = FakeIo::new(&["global.sav.rt2", "save02.sav.bak", "notes.sav.bak", "readme.txt"]);
    let seen: RefCell<Vec<(String, String)>> = RefCell::new(Vec::new());
    let prompt = |t: &str, m: &str| {
        seen.borrow_mut().push((t.to_string(), m.to_string()));
        true
    };
    let r = migrate(Some(&io2), &SaveFolderConfig::new(true), &prompt, Some(&|| true));
    assert_eq!(r, MigrationResult::simple(MigrationOutcome::NothingToMove));
    assert!(seen.borrow().is_empty(), "没东西可搬时连框都不弹");
    assert!(io2.sav_exists.get(), "目录已建");
    assert!(!io2.has("global.sav.rt2"));
    assert!(!io2.has("save02.sav.bak"));
    // notes.sav 不是逻辑本体形状；readme.txt 不是伴生件 ⇒ 都不动。
    assert!(io2.has("notes.sav.bak"));
    assert!(io2.has("readme.txt"));
    assert!(runs_orphan_gc(MigrationOutcome::NothingToMove));
}

#[test]
fn declined_keeps_files_in_root() {
    let io = FakeIo::new(&["global.sav", "save00.sav"]);
    let r = migrate(Some(&io), &SaveFolderConfig::new(true), &no_prompt, Some(&|| true));
    assert_eq!(r, MigrationResult::simple(MigrationOutcome::Declined));
    assert!(io.sav_exists.get());
    assert!(io.has("global.sav") && io.has("save00.sav"));
    assert_eq!(r.notice, None);
}

#[test]
fn folder_missing_during_prompt_yields_notice() {
    let io = FakeIo::new(&["global.sav"]);
    let prompt = |t: &str, m: &str| {
        assert_eq!((t, m), (TITLE_DATA_TRANSFER, MES_SAV_FOLDER_CREATED));
        // 模拟弹框期间目录被外部删掉。
        io.sav_exists.set(false);
        true
    };
    let r = migrate(Some(&io), &SaveFolderConfig::new(true), &prompt, None);
    assert_eq!(r.outcome, MigrationOutcome::FolderMissing);
    assert_eq!(
        r.notice,
        Some(MigrationDialog::new(
            TITLE_DATA_TRANSFER_FAILURE,
            MES_MISSING_SAV_FOLDER
        ))
    );
    assert!(io.has("global.sav"));
}

#[test]
fn completed_moves_global_then_saves_with_companions() {
    let io = FakeIo::new(&[
        "global.sav",
        "global.sav.rt2",
        "global.sav.journal",
        "save01.sav",
        "save01.sav.rt2",
        "save01.sav.rt2.bak",
        "save00.sav",
        "save00.sav.bak",
        "save00.sav.part",
        "save02.sav.rt2.bak", // 本体缺失的孤儿
        "notes.sav",
    ]);
    let seen: RefCell<Vec<(String, String)>> = RefCell::new(Vec::new());
    let prompt = |t: &str, m: &str| {
        seen.borrow_mut().push((t.to_string(), m.to_string()));
        true
    };
    let r = migrate(Some(&io), &SaveFolderConfig::new(true), &prompt, Some(&|| true));
    assert_eq!(r.outcome, MigrationOutcome::Completed);
    assert!(seen.borrow().iter().any(|(t, m)| t == TITLE_DATA_TRANSFER && m == MES_SAV_FOLDER_CREATED));
    // moved 只含原版本体清单（按名字升序：global 先、再枚举），不含伴生件。
    assert_eq!(
        r.moved,
        vec![
            "sav/global.sav".to_string(),
            "sav/save00.sav".to_string(),
            "sav/save01.sav".to_string(),
        ]
    );
    assert!(r.files_moved());
    assert_eq!(r.failed_file, None);
    assert_eq!(r.notice, None);
    // 本体与伴生件都在 sav 下、根下不留。
    for name in [
        "sav/global.sav",
        "sav/global.sav.rt2",
        "sav/global.sav.journal",
        "sav/save00.sav",
        "sav/save00.sav.bak",
        "sav/save00.sav.part",
        "sav/save01.sav",
        "sav/save01.sav.rt2",
        "sav/save01.sav.rt2.bak",
    ] {
        assert!(io.has(name), "缺少 {name}");
    }
    for name in ["global.sav", "save00.sav", "save01.sav", "save02.sav.rt2.bak"] {
        assert!(!io.has(name), "根下不应残留 {name}");
    }
    // 非逻辑本体 notes.sav 不在搬运面内。
    assert!(io.has("notes.sav"));
}

#[test]
fn move_failed_no_rollback_reports_partial_and_failed_file() {
    let io = FakeIo::new(&[
        "global.sav",
        "global.sav.rt2",
        "save00.sav",
        "save00.sav.bak",
        "save01.sav",
        "save01.sav.rt2",
    ]);
    io.fail_moves.borrow_mut().insert("save01.sav".to_string());
    let r = migrate(Some(&io), &SaveFolderConfig::new(true), &ok_prompt, Some(&|| false));
    assert_eq!(r.outcome, MigrationOutcome::MoveFailed);
    assert_eq!(
        r.moved,
        vec!["sav/global.sav".to_string(), "sav/save00.sav".to_string()]
    );
    assert_eq!(r.failed_file.as_deref(), Some("save01.sav"));
    assert_eq!(
        r.notice,
        Some(MigrationDialog::new(
            TITLE_DATA_TRANSFER_FAILURE,
            MES_FAILED_MOVE_SAV_FILES
        ))
    );
    // 已搬的不回滚；失败的本体与它的伴生件留在根（伴生件只在本体搬成后才随迁）。
    assert!(io.has("sav/global.sav") && io.has("sav/save00.sav"));
    assert!(io.has("save01.sav") && io.has("save01.sav.rt2"));
    assert!(!io.has("save01.sav.rt2.rt2"));
}

#[test]
fn companion_move_failure_keeps_sidecar_and_gc_does_not_eat_it() {
    let io = FakeIo::new(&["save00.sav", "save00.sav.rt2", "save00.sav.rt2.bak"]);
    io.fail_moves.borrow_mut().insert("save00.sav.rt2".to_string());
    let r = migrate(Some(&io), &SaveFolderConfig::new(true), &ok_prompt, Some(&|| true));
    assert_eq!(r.outcome, MigrationOutcome::Completed);
    assert_eq!(r.moved, vec!["sav/save00.sav".to_string()]);
    // 本体已进 sav；随迁失败的那件仍在根（其余伴生件按清单顺序照常随迁），
    // 且因本体在 sav 存在而**不是**孤儿 ⇒ GC 不删。
    assert!(io.has("sav/save00.sav"));
    assert!(io.has("save00.sav.rt2"));
    assert!(io.has("sav/save00.sav.rt2.bak"));
    assert!(!io.has("save00.sav.rt2.bak"));
}

#[test]
fn gc_orphan_rules_cover_both_directories_and_shape() {
    let io = FakeIo::new(&[
        "save00.sav",                // 根下本体存在
        "save00.sav.bak",            // → 非孤儿
        "save01.sav.rt2",            // 本体在 sav 下存在 → 非孤儿
        "global.sav.journal",        // 本体在 sav 存在 → 非孤儿
        "save02.sav.rt2.bak",        // 本体两处都缺 → 孤儿
        "notes.sav.bak",             // 本体名不是逻辑存档形状 → 不动
        "readme.txt",                // 不是伴生件 → 不动
        "sav/save01.sav",            // 目录内文件不参与根扫描
        "sav/global.sav",
    ]);
    let cfg = SaveFolderConfig::new(true);
    gc_orphan_sidecar_companions(&io, &cfg);
    assert!(io.has("save00.sav") && io.has("save00.sav.bak"));
    assert!(io.has("save01.sav.rt2"));
    assert!(io.has("global.sav.journal"));
    assert!(!io.has("save02.sav.rt2.bak"));
    assert!(io.has("notes.sav.bak"));
    assert!(io.has("readme.txt"));
    assert!(io.has("sav/save01.sav") && io.has("sav/global.sav"));
}

#[test]
fn gc_is_noop_when_host_cannot_enumerate() {
    let io = FakeIo::new(&["save02.sav.rt2"]);
    io.can_enumerate.set(false);
    gc_orphan_sidecar_companions(&io, &SaveFolderConfig::new(true));
    assert!(io.has("save02.sav.rt2"), "缺省空表 ⇒ 一步都不走");
}

#[test]
fn rooted_io_real_disk_migrates_and_never_overwrites() {
    let root = std::env::temp_dir().join(format!(
        "rusera-w2-save2-migration-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    for name in [
        "global.sav",
        "global.sav.rt2",
        "save00.sav",
        "save00.sav.bak",
        "save01.sav.rt2.bak",
    ] {
        std::fs::write(root.join(name), b"payload").unwrap();
    }
    // 同名目录不参与文件枚举。
    std::fs::create_dir_all(root.join("save.sav")).unwrap();

    let io = RootedMigrationIo::new(&root);
    assert_eq!(
        io.root_save_file_names(),
        vec!["global.sav".to_string(), "save00.sav".to_string()]
            .into_iter()
            .filter(|n| matches_save_pattern(n))
            .collect::<Vec<_>>()
    );
    assert!(io.root_file_names().contains(&"global.sav.rt2".to_string()));
    assert!(!io.root_file_names().contains(&"save.sav".to_string()));

    let r = migrate(Some(&io), &SaveFolderConfig::new(true), &ok_prompt, Some(&|| true));
    assert_eq!(r.outcome, MigrationOutcome::Completed);
    assert_eq!(r.moved, vec!["sav/global.sav".to_string(), "sav/save00.sav".to_string()]);
    for name in [
        "sav/global.sav",
        "sav/global.sav.rt2",
        "sav/save00.sav",
        "sav/save00.sav.bak",
    ] {
        assert!(root.join(name).is_file(), "缺少 {name}");
    }
    assert!(!root.join("global.sav").exists());
    assert!(!root.join("save00.sav").exists());
    // 孤儿 save01.sav.rt2.bak 被回收。
    assert!(!root.join("save01.sav.rt2.bak").exists());
    // 同名目录不动。
    assert!(root.join("save.sav").is_dir());

    // 不覆盖：目标已存在时 move_to_file 返回 false，源保留。
    std::fs::write(root.join("save03.sav"), b"new").unwrap();
    std::fs::write(root.join("sav/save03.sav"), b"old").unwrap();
    assert!(!io.move_to_file("save03.sav", "sav/save03.sav"));
    assert_eq!(std::fs::read(root.join("sav/save03.sav")).unwrap(), b"old");
    assert_eq!(std::fs::read(root.join("save03.sav")).unwrap(), b"new");

    // 第二次进入走 FolderAlreadyExists（幂等）。
    let again = migrate(Some(&io), &SaveFolderConfig::new(true), &no_prompt, None);
    assert_eq!(again, MigrationResult::simple(MigrationOutcome::FolderAlreadyExists));

    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn rooted_io_create_folder_fails_when_sav_is_a_regular_file() {
    let root = std::env::temp_dir().join(format!(
        "rusera-w2-save2-migration-file-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("sav"), b"i am a file").unwrap();
    std::fs::write(root.join("global.sav"), b"x").unwrap();
    let io = RootedMigrationIo::new(&root);
    assert!(!io.save_folder_exists());
    assert!(!io.create_save_folder());
    let r = migrate(Some(&io), &SaveFolderConfig::new(true), &ok_prompt, None);
    assert_eq!(r.outcome, MigrationOutcome::FolderCreateFailed);
    assert!(r.io_errors.iter().any(|issue| issue.operation == "create_dir_all"), "{r:?}");
    assert!(!r.io_errors.is_empty());
    assert!(io.exists("global.sav"));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn rooted_io_reports_unreadable_root_instead_of_silently_claiming_an_empty_directory() {
    let base = std::env::temp_dir().join(format!(
        "rusera-w2-save2-migration-unreadable-root-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&base).unwrap();
    // 把普通文件当迁移根：在 Windows/Linux 上 read_dir/metadata/create 子路径都返回真实 IO 错误。
    let root_file = base.join("not-a-directory");
    std::fs::write(&root_file, b"file-as-root").unwrap();
    let io = RootedMigrationIo::new(&root_file);
    assert!(io.root_file_names().is_empty());
    let direct = io.take_io_diagnostics();
    assert!(!direct.is_empty(), "不可枚举根不得只返回空表而无诊断");
    assert!(direct.iter().any(|issue| issue.operation == "read_dir"), "{direct:?}");
    assert!(direct.iter().all(|issue| !issue.message.is_empty() && issue.path.contains("not-a-directory")));
    assert!(io.take_io_diagnostics().is_empty(), "take 必须取走并清空缓冲");

    // 缺失文件/目录是正常语义，不应伪装成 IO 错误。
    let missing = io.delete("does-not-exist.sav");
    assert!(!missing);
    let absent_probe = RootedMigrationIo::new(&base);
    assert!(!absent_probe.exists("absent.sav"));
    assert!(absent_probe.take_io_diagnostics().is_empty());

    let result = migrate(Some(&io), &SaveFolderConfig::new(true), &ok_prompt, None);
    assert!(result.has_io_errors(), "失败结局必须携带真实 IO 诊断: {result:?}");
    assert!(result.io_errors.iter().all(|issue| !issue.message.is_empty()));
    assert!(result.io_errors.iter().any(|issue| matches!(issue.operation, "create_dir_all" | "metadata")));
    std::fs::remove_file(&root_file).unwrap();
    std::fs::remove_dir_all(&base).unwrap();
}
