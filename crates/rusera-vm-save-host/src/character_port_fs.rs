//! CHARA CSV 宿主文件系统适配器（端口层；内核路径 `character_port.rs` 不含 `std::fs`）。
//!
//! 从 `<game_root>/CSV` 递归发现普通文件并并行读取字节；解析/模板/查询语义全部在
//! [`crate::character_port`]。本模块只负责 I/O，后续可直接迁到宿主适配 crate 或按 feature 关闭。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use rusera_vm_exec::KeywordTables;
use rusera_vm_store::VariableSizes;

use crate::character_port::{CharaCsvSource, CharaPrefetch, FsCharacterPort};

/// 宿主文件系统适配器（唯一触碰 `std::fs` 的 CHARA 装载实现）。
pub struct FsCharaCsvSource;

impl CharaCsvSource for FsCharaCsvSource {
    fn discover(&self, csv_dir: &Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        collect_files(csv_dir, &mut files);
        files
    }

    fn read(&self, path: &Path) -> Result<Vec<u8>, String> {
        fs::read(path).map_err(|error| format!("读取失败: {error}"))
    }
}

impl FsCharacterPort {
    /// 从宿主目录装载 CHARA CSV 模板（宿主便捷入口；等价 `CharaPrefetch::collect(root).build(...)`）。
    pub fn new(game_root: &Path, tables: &KeywordTables, sizes: &VariableSizes) -> Self {
        CharaPrefetch::collect(game_root).build(tables, sizes)
    }
}

impl CharaPrefetch {
    /// 递归收集 + 并行读入全部 chara CSV 字节（不解析）。
    pub fn collect(game_root: &Path) -> Self {
        Self::collect_with(game_root, &FsCharaCsvSource)
    }
}

/// 文件系统发现实现（read_dir 自带 file_type，仅重解析点/未知类型回退 metadata 跟随链接）。
fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut stack = vec![dir.to_path_buf()];
    let mut visited: HashSet<PathBuf> = HashSet::new();
    while let Some(d) = stack.pop() {
        let Ok(canonical) = fs::canonicalize(&d) else { continue };
        if !visited.insert(canonical) {
            continue; // junction/符号链接成环或重复指向同一目录，只遍历一次。
        }
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for entry in rd.flatten() {
            let p = entry.path();
            let ft = entry.file_type().ok();
            let is_dir = match &ft {
                Some(t) if t.is_dir() => true,
                Some(t) if t.is_symlink() => p.is_dir(),
                None => p.is_dir(),
                Some(_) => false,
            };
            let is_file = match &ft {
                Some(t) if t.is_file() => true,
                Some(t) if t.is_symlink() => p.is_file(),
                None => p.is_file(),
                Some(_) => false,
            };
            if is_dir {
                stack.push(p);
            } else if is_file {
                out.push(p);
            }
        }
    }
}
