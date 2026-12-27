//! W27-L4 定向单测：SAVEGAME/LOADGAME/SAVELOADGAME 的 headless 菜单宿主面。
//!
//! - `HeadlessGameMenu` 直接作为 `GameSave`：自动槽存/读 roundtrip（复用 FsGameSave 槽服务）。
//! - `Session::from_image_with_global_game_save_and_host` 接线：SYSTEM_TITLE 里的
//!   SAVEGAME 经 exec `h_save_load_game` → 钩子落盘，会话正常 Finished。
//!
//! 语义锚：C# FunctionIdentifier.cs:2956-2985；Kotlin StatementExecutor.kt:5260-5320。
#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusera_vm_exec::{
    FlatImage, FuncMeta, GameSave, ProgramBuilder, Site, NO_EXPR, OP_RETURN, OP_SAVE_LOAD_GAME,
};
use rusera_vm_session::{HeadlessGameMenu, Session, SessionOptions, SessionState};
use rusera_vm_store::VariableStore;

fn meta(name: &str, entry: u32, end: u32) -> FuncMeta {
    FuncMeta {
        name: name.to_string(),
        entry,
        end,
        local_int: 0,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    }
}

fn temp_root(tag: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    p.push(format!("w27-l4-menu-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&p).expect("create temp root");
    p
}

fn build_save_game_image() -> FlatImage {
    let mut b = ProgramBuilder::new();
    b.globals(0, 0);
    b.add_func(meta("SYSTEM_TITLE", 0, 2));
    b.add_stmt(OP_SAVE_LOAD_GAME, Site::SaveLoadGame { save: true });
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    b.finish().expect("valid image")
}

fn find_file_named(root: &Path, needle: &str) -> Option<PathBuf> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).ok()? {
            let path = entry.ok()?.path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.contains(needle))
            {
                return Some(path);
            }
        }
    }
    None
}

#[test]
fn headless_menu_save_load_roundtrip_through_auto_slot() {
    let root = temp_root("rt");
    let mut menu = HeadlessGameMenu::new(&root);
    let mut store = VariableStore::new_system(0);
    store.write_int("RESULT", &[0], 123).expect("write RESULT");

    menu.save_game(&store).expect("save_game");
    assert_eq!(menu.save_game_calls, 1);

    store.write_int("RESULT", &[0], 0).expect("reset RESULT");
    menu.load_game(&mut store).expect("load_game");
    assert_eq!(menu.load_game_calls, 1);
    assert_eq!(store.read_int("RESULT", &[0]).expect("read RESULT"), 123);
}

#[test]
fn session_dispatches_savegame_to_headless_menu_and_finishes() {
    let root = temp_root("session");
    let menu = HeadlessGameMenu::new(&root);
    let opts = SessionOptions {
        entry: "SYSTEM_TITLE".to_string(),
        max_instructions: 100_000,
        ..SessionOptions::default()
    };
    let mut session = Session::from_image_with_global_game_save_and_host(
        build_save_game_image(),
        opts,
        None,
        Some(Box::new(menu)),
        |_| {},
    )
    .expect("session opens");

    assert_eq!(session.state(), SessionState::Finished);
    // 自动槽 99 的档文件已落盘（save99.sav，可能在 save/ 子目录）。
    assert!(
        find_file_named(&root, "save99").is_some(),
        "expected auto-slot file save99* under {}",
        root.display()
    );
}
