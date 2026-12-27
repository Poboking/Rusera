//! SAVEVAR 子集高层入口端到端（`FsGameSave::save_var_named`）。
//!
//! bridge 层 `var_names` 过滤已有内存 round-trip（`bridge.rs` 的
//! `var_subset_capture_filters_by_name_and_apply_writes_only_selected`）；本测试覆盖生产 FS 钩子：
//! store 快照 → `save_var_named` 子集落 `dat/var_<name>.dat` → `load_var` 按 entry 键名对称写回，
//! 未选变量不被覆盖。
#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use rusera_vm_exec::GameSave;
use rusera_vm_save::FsGameSave;
use rusera_vm_store::{make_def, system_defs, ErbStr, Storage, VariableStore};

static COUNTER: AtomicU32 = AtomicU32::new(0);

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "rusera-w28-l5-savevar-subset-{}-{tag}-{n}",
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

/// 两个用户变量（USR_INT 一维、USR_STR 一维），返回 store 与各自 def id。
fn user_var_store() -> (VariableStore, u32, u32) {
    let mut defs = system_defs();
    let base = defs.len() as u32;
    let col_int = defs
        .iter()
        .filter(|d| d.storage == Storage::GInt1)
        .map(|d| d.index + 1)
        .max()
        .unwrap_or(0);
    let col_str = defs
        .iter()
        .filter(|d| d.storage == Storage::GStr1)
        .map(|d| d.index + 1)
        .max()
        .unwrap_or(0);
    let mut int_def = make_def("USR_INT", Storage::GInt1, col_int, &[4], true);
    int_def.is_user = true;
    let mut str_def = make_def("USR_STR", Storage::GStr1, col_str, &[3], true);
    str_def.is_user = true;
    defs.push(int_def);
    defs.push(str_def);
    let store = VariableStore::from_defs(defs, 0);
    (store, base, base + 1)
}

#[test]
fn save_var_named_writes_only_selected_and_load_maps_by_key() {
    let root = TempRoot::new("var-subset");
    let mut game = FsGameSave::new(root.path());

    let (mut src, i_int, i_str) = user_var_store();
    src.write_int_def(i_int, &[0], 11).unwrap();
    src.write_str_def(i_str, &[0], &ErbStr::from_str("keep")).unwrap();

    // 只选 USR_INT 落盘（USR_STR 被 var_names 过滤，不进 dat）。
    game.save_var_named("sub", "mes", &["USR_INT".to_string()], &src)
        .expect("save_var_named");
    let file = root.path().join("dat").join("var_sub.dat");
    assert!(file.is_file(), "dat/var_sub.dat must exist");

    // 读回全新 store：USR_INT=11；USR_STR 不在档内，保持默认空串（未被 src 的 "keep" 覆盖）。
    let (mut dst, d_int, d_str) = user_var_store();
    assert_eq!(game.load_var("sub", &mut dst), 1);
    assert_eq!(dst.read_int_def(d_int, &[0]).unwrap(), 11);
    assert!(
        dst.read_str_def(d_str, &[0]).unwrap().units().is_empty(),
        "未选的 USR_STR 不应被写回"
    );
}
