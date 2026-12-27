//! W28-L5r15 `FsSaveFacade` 生产组合门面 TempDir 端到端 round-trip。
//!
//! 覆盖 lead 目标①的四条可在 save crate 内闭环的腿：
//! - 槽位字节：保存 → 读回 → 覆盖写产生 `.bak` → 备份恢复 → 列表/删除；
//! - 全局档：字节级 round-trip + `sav/` 布局 + store 级 SAVEGLOBAL/LOADGLOBAL；
//! - 迁移：根目录 `save*.sav`/`global.sav` 搬进 `sav/`，二次执行幂等；
//! - 崩溃恢复：无 journal 时 `recover_slot` 安全返回 `NoJournal`（真实 NioSaveTransactionIo 装配）。
//!
//! 侧车跨设备分片存储属 host/desktop 端口（禁改面），不在本测试伪造。
#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use rusera_vm_save::fs_save_facade::FsSaveFacade;
use rusera_vm_save::migration::MigrationOutcome;
use rusera_vm_save::SaveExecutionResult;
use rusera_vm_store::VariableStore;

static COUNTER: AtomicU32 = AtomicU32::new(0);

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "rusera-w28-l5-facade-{}-{tag}-{n}",
            std::process::id()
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
fn slot_bytes_save_load_backup_restore_list_delete() {
    let root = TempRoot::new("slot");
    let mut facade = FsSaveFacade::new(root.path());

    let w1 = facade.save_slot_bytes(1, b"v1", 1).unwrap();
    assert_eq!(w1.slot, 1);
    assert_eq!(w1.bytes, 2);
    assert!(w1.backup_path.is_none(), "首写无旧档可备份");
    assert_eq!(
        facade.load_slot_bytes(1).unwrap().as_deref(),
        Some(&b"v1"[..])
    );

    // 覆盖写：旧 v1 轮转成 save01.sav.bak，新字节读回。
    let w2 = facade.save_slot_bytes(1, b"v2-longer", 1).unwrap();
    assert!(w2.backup_path.is_some(), "覆盖写应产生备份路径");
    assert_eq!(
        facade.load_slot_bytes(1).unwrap().as_deref(),
        Some(&b"v2-longer"[..])
    );
    let bak = root.path().join("save01.sav.bak");
    assert!(bak.is_file(), "备份代文件应存在");
    assert_eq!(fs::read(&bak).unwrap(), b"v1");

    // 备份恢复：目标回到 v1。
    assert!(facade.restore_slot_backup(1).unwrap());
    assert_eq!(
        facade.load_slot_bytes(1).unwrap().as_deref(),
        Some(&b"v1"[..])
    );

    // 列表 / 删除。
    let slots = facade.list_slots().unwrap();
    assert_eq!(slots.iter().map(|s| s.id).collect::<Vec<_>>(), vec![1]);
    assert!(facade.delete_slot(1).unwrap());
    assert_eq!(facade.load_slot_bytes(1).unwrap(), None);
    assert!(!root.path().join("save01.sav").exists());
}

#[test]
fn global_bytes_roundtrip_and_sav_folder_layout() {
    let root = TempRoot::new("global");
    let facade = FsSaveFacade::new(root.path()); // 默认 use_save_folder=false
    let report = facade.save_global_bytes(b"GLOBAL-BYTES").unwrap();
    assert!(report.atomic, "全局字节写走原子快路");
    assert_eq!(
        facade.load_global_bytes().unwrap().as_deref(),
        Some(&b"GLOBAL-BYTES"[..])
    );
    assert!(root.path().join("global.sav").is_file());

    // 开 sav 文件夹：global 落 sav/global.sav。
    let root2 = TempRoot::new("global-sav");
    fs::write(
        root2.path().join("emuera.config"),
        "USE SAV FOLDER:YES\n",
    )
    .unwrap();
    let facade2 = FsSaveFacade::new(root2.path());
    facade2.save_global_bytes(b"G2").unwrap();
    assert!(root2.path().join("sav").join("global.sav").is_file());
    assert_eq!(
        facade2.load_global_bytes().unwrap().as_deref(),
        Some(&b"G2"[..])
    );
}

#[test]
fn global_store_save_load_through_facade() {
    let root = TempRoot::new("gstore");
    fs::write(
        root.path().join("emuera.config"),
        "USE THE BINARY FORMAT FOR SAVING DATA:YES\n",
    )
    .unwrap();
    let mut facade = FsSaveFacade::new(root.path());

    let mut src = VariableStore::new_system(1);
    let id = src.def_id("GLOBAL").expect("GLOBAL sysvar def");
    src.write_int_def(id, &[0], 777).unwrap();
    facade.save_global_store(&src).unwrap();

    let mut dst = VariableStore::new_system(1);
    assert!(facade.load_global_store(&mut dst));
    assert_eq!(dst.read_int_def(id, &[0]).unwrap(), 777);
}

#[test]
fn migrate_moves_root_saves_into_sav_folder_and_is_idempotent() {
    let root = TempRoot::new("migrate");
    fs::write(
        root.path().join("emuera.config"),
        "USE SAV FOLDER:YES\n",
    )
    .unwrap();
    fs::write(root.path().join("save01.sav"), b"slot").unwrap();
    fs::write(root.path().join("global.sav"), b"global").unwrap();

    let facade = FsSaveFacade::new(root.path());
    let result = facade.migrate_save_folder(&|_, _| true);
    assert_eq!(result.outcome, MigrationOutcome::Completed);
    assert!(root.path().join("sav").join("save01.sav").is_file());
    assert!(root.path().join("sav").join("global.sav").is_file());
    assert!(!root.path().join("save01.sav").exists());
    assert!(!root.path().join("global.sav").exists());

    // 幂等：sav/ 已存在 → FolderAlreadyExists，不再搬运。
    let again = facade.migrate_save_folder(&|_, _| true);
    assert_eq!(again.outcome, MigrationOutcome::FolderAlreadyExists);
}

#[test]
fn recover_slot_without_journal_is_noop() {
    let root = TempRoot::new("recover");
    let facade = FsSaveFacade::new(root.path());
    // 无 saveNN.sav.journal：recover_and_execute 安全返回 NoJournal（旧档原样）。
    let result = facade
        .recover_slot(7, &|_| "0".repeat(64))
        .expect("recover no-journal");
    assert_eq!(result, SaveExecutionResult::NoJournal);
}

#[test]
fn recover_slot_reads_dot_journal_not_dot_rt2() {
    let root = TempRoot::new("recover-journal");
    let facade = FsSaveFacade::new(root.path());
    // 垃圾字节落在 .journal（事务后缀）：recover 解码失败 → TornJournal → 隔离改名，
    // 返回 TornQuarantined（证明门面找的是 .journal）。若误拼 .rt2，.journal 被忽略 → NoJournal。
    fs::write(root.path().join("save00.sav.journal"), b"not-a-journal").unwrap();
    let result = facade
        .recover_slot(0, &|_| "0".repeat(64))
        .expect("recover torn journal");
    assert!(
        matches!(result, SaveExecutionResult::TornQuarantined { .. }),
        "垃圾 .journal 应走撕裂隔离，实际 {result:?}"
    );
    // 原 journal 已被隔离改名（.torn 后缀），不再以 .journal 存在。
    assert!(!root.path().join("save00.sav.journal").exists());
    assert!(
        fs::read_dir(root.path())
            .unwrap()
            .any(|e| {
                e.unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("save00.sav.journal.torn")
            }),
        "应留下 .torn 隔离件"
    );
}

#[test]
fn recover_slot_uses_sav_directory_when_use_save_folder_is_enabled() {
    let root = TempRoot::new("recover-sav-folder");
    fs::write(root.path().join("emuera.config"), "USE SAV FOLDER:YES\n").unwrap();
    let sav = root.path().join("sav");
    fs::create_dir_all(&sav).unwrap();
    fs::write(sav.join("save03.sav.journal"), b"torn-in-sav").unwrap();
    // 根目录同名垃圾 journal 是旧路径的诱饵；恢复必须只看配置指向的 sav/。
    fs::write(root.path().join("save00.sav.journal"), b"decoy-root").unwrap();
    let facade = FsSaveFacade::new(root.path());
    assert!(facade.config().use_save_folder);
    let result = facade
        .recover_slot(3, &|_| "0".repeat(64))
        .expect("recover sav journal");
    assert!(matches!(result, SaveExecutionResult::TornQuarantined { .. }), "{result:?}");
    assert!(!sav.join("save03.sav.journal").exists());
    assert!(fs::read_dir(&sav).unwrap().any(|entry| {
        entry.unwrap().file_name().to_string_lossy().starts_with("save03.sav.journal.torn")
    }));
    assert!(root.path().join("save00.sav.journal").exists(), "不相关根目录文件不得被碰");
}

#[test]
fn separate_seed_and_write_roots_share_one_config_for_slots_global_migration_and_recovery() {
    let seed = TempRoot::new("separate-seed");
    let write = TempRoot::new("separate-write");
    fs::write(seed.path().join("emuera.config"), "USE SAV FOLDER:YES\n").unwrap();
    fs::write(write.path().join("save02.sav"), b"legacy-slot").unwrap();

    let mut facade =
        FsSaveFacade::try_new_with_write_root(seed.path(), write.path()).unwrap();
    assert_eq!(facade.seed_root(), seed.path());
    assert_eq!(facade.root(), write.path());
    assert!(facade.config().use_save_folder);
    assert_eq!(facade.global_path(), write.path().join("sav").join("global.sav"));
    assert_eq!(facade.config_error(), None);

    // 迁移必须读写写根，不能把只读种子根当存档目录。
    let migration = facade.migrate_save_folder(&|_, _| true);
    assert_eq!(migration.outcome, MigrationOutcome::Completed);
    assert_eq!(fs::read(write.path().join("sav").join("save02.sav")).unwrap(), b"legacy-slot");

    facade.save_slot_bytes(1, b"slot-one", 1).unwrap();
    assert_eq!(fs::read(write.path().join("sav").join("save01.sav")).unwrap(), b"slot-one");
    assert_eq!(facade.load_slot_bytes(1).unwrap().as_deref(), Some(&b"slot-one"[..]));

    facade.save_global_bytes(b"global-one").unwrap();
    assert_eq!(fs::read(write.path().join("sav").join("global.sav")).unwrap(), b"global-one");
    assert_eq!(facade.load_global_bytes().unwrap().as_deref(), Some(&b"global-one"[..]));

    fs::write(write.path().join("sav").join("save00.sav.journal"), b"not-a-journal").unwrap();
    let recovered = facade.recover_slot(0, &|_| "0".repeat(64)).unwrap();
    assert!(matches!(recovered, SaveExecutionResult::TornQuarantined { .. }), "{recovered:?}");
    assert!(!seed.path().join("sav").exists(), "种子根必须保持只读，槽位/全局/迁移均未落到此处");
}

#[test]
fn config_io_failure_is_classified_and_blocks_facade_operations() {
    let root = TempRoot::new("bad-config");
    fs::create_dir(root.path().join("emuera.config")).unwrap();
    let error = match FsSaveFacade::try_new(root.path()) {
        Err(error) => error,
        Ok(_) => panic!("配置路径为目录时必须返回分类读错误"),
    };
    assert_eq!(error.kind, rusera_vm_save::ErrorKind::Io, "{error}");
    assert!(error.to_string().contains("emuera.config"), "{error}");

    let mut facade = FsSaveFacade::new(root.path());
    assert!(facade.config_error().is_some());
    let error = facade.save_slot_bytes(1, b"must-not-write", 1).unwrap_err();
    assert!(error.to_string().contains("emuera.config"), "{error}");
    assert!(!root.path().join("save01.sav").exists());
    assert!(facade.save_global_bytes(b"x").is_err());
    assert!(facade.load_global_bytes().is_err());
    let migrated = facade.migrate_save_folder(&|_, _| true);
    assert_eq!(migrated.outcome, MigrationOutcome::ConfigError);
    assert!(migrated.moved.is_empty());
    assert!(migrated.notice.is_some());
}
