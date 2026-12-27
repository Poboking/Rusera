//! W23-L3 perf 定向：`FsCharacterPort` 并行装载的跨文件合并顺序守护。
//!
//! 优化把 `CHARA*.csv` 的 read+decode+load 按排序后文件均分 scoped 线程，主线程按
//! 块序/块内文件序 `extend` 合并。旧串行对同一共享 `HashMap` 逐文件 `load_file`，
//! flush 用无条件 `templates.insert`（`character_port.rs` `load_file`），故跨文件重复
//! NO 为「排序后后文件覆盖前文件」。本用例让同一 NO=1 出现在 CHARA0/1/2 三个文件，断言
//! 最终 NAME 来自排序最后文件 CHARA2；仅在 CHARA3 出现的唯一 NO=77 不丢失。
//! 语义锚：Kotlin `CharaCsvLoader.kt:54-391`（Rust 移植装载，无逐行 C# 对应，TODO(verify)）。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusera_vm_save::character_port::FsCharacterPort;
use rusera_vm_exec::KeywordTables;
use rusera_vm_ports::host_state::{CharCsvStrField, CharacterPort};
use rusera_vm_store::VariableSizes;

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_root(tag: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "w23-l3-char-{tag}-{}-{n}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(dir.join("CSV")).unwrap();
    dir
}

fn write_csv(root: &std::path::Path, name: &str, body: &str) {
    fs::write(root.join("CSV").join(name), body.as_bytes()).unwrap();
}

#[test]
fn parallel_char_merge_keeps_sorted_last_file_wins_and_unique_nos() {
    let root = temp_root("merge");
    // 同一 NO=1 跨三文件；排序后 CHARA2 最后，应覆盖为 Third。
    write_csv(&root, "CHARA0.csv", "NO,1\nNAME,First\n");
    write_csv(&root, "CHARA1.csv", "NO,1\nNAME,Second\n");
    write_csv(&root, "CHARA2.csv", "NO,1\nNAME,Third\n");
    // 单文件只认首个 NO 块（重复 NO 行跳过），故唯一 NO=77 放独立文件 CHARA3。
    write_csv(&root, "CHARA3.csv", "NO,77\nNAME,Unique\n");

    let mut port = FsCharacterPort::new(&root, &KeywordTables::new(), &VariableSizes::default());

    assert!(port.exist_csv(1, 0).unwrap(), "NO=1 应存在");
    assert_eq!(
        port.csv_str(CharCsvStrField::Name, 1, 0).unwrap().unwrap(),
        rusera_vm_store::ErbStr::from_str("Third"),
        "跨文件重复 NO 必须按排序文件序 last-wins（并行 extend 与旧串行 insert 同序）"
    );
    assert!(port.exist_csv(77, 0).unwrap(), "仅在 CHARA3 的 NO=77 不得因并行分块丢失");
    assert_eq!(
        port.csv_str(CharCsvStrField::Name, 77, 0).unwrap().unwrap(),
        rusera_vm_store::ErbStr::from_str("Unique")
    );

    let _ = fs::remove_dir_all(&root);
}
