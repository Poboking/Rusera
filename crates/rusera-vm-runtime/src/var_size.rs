//! `VariableSize.csv` 磁盘装载（`VariableSizeLoader.load`，`VariableSizeLoader.kt:55-66`）。
//!
//! 语义全在 `rusera-vm-store` 的 `var_size`（`VariableSizes` / `change_one` /
//! `decide_actual_array_size`）；本文件只做 `CsvLoader` 同口径的文件定位与启用行读取：
//! - `<game_root>/CSV/VariableSize.csv`（大小写不敏感，`CsvLoader.resolveFile` 同口径）；
//! - 文件缺失 = 无操作（出厂默认尺寸、无告警，`VariableSizeLoader.kt:61` 的 `?: return`）；
//! - 读取/解码失败 → 告警 `VariableSize.csv: 打开文件失败（无法识别编码或读取错误），已跳过`
//!   （`CsvLoader.kt:208-219`），随后仍对（未变更的）表跑 `decideActualArraySize`（无效果）。

use std::collections::HashMap;
use std::path::Path;

use rusera_vm_store::layout::system_defs_with_sizes;
use rusera_vm_store::VariableSizes;
use rusera_vm_vars::DimVarSizes;

use crate::keyword_tables::{read_enabled_lines, resolve_file};

/// 从游戏根装载尺寸配置。返回 `(sizes, file_found)`；任何告警进 `warnings`。
pub fn load_variable_sizes_with_status(
    game_root: &Path,
    warnings: &mut Vec<String>,
) -> (VariableSizes, bool) {
    let (sizes, found, _fold) = load_variable_sizes_with_fold(game_root, warnings);
    (sizes, found)
}

/// 同 [`load_variable_sizes_with_status`]，额外返回 `#DIM` 装载期 `VARSIZE` 折叠用的
/// 大写名 → 各维长度快照（与 `sizes` 同批 CSV 行投影，不二次读盘）。
///
/// 权威运行期容量仍以 store [`VariableSizes`]（含 `decide_actual_array_size` 主/名数组联动）
/// 为准；此快照只供装载期维度表达式静态折叠（`DimVarSizes::snapshot_from_entries` 归一）。
/// 语料当前 0 个 `VARSIZE` 维度命中，store registry 投影留待 session 装配侧接线（TODO(verify)）。
pub fn load_variable_sizes_with_fold(
    game_root: &Path,
    warnings: &mut Vec<String>,
) -> (VariableSizes, bool, HashMap<String, Vec<i64>>) {
    let mut sizes = VariableSizes::default();
    let csv_dir = game_root.join("CSV");
    let path = match resolve_file(&csv_dir, "VariableSize.csv") {
        Ok(Some(path)) => path,
        Ok(None) => return (sizes, false, HashMap::new()),
        Err(err) => {
            warnings.push(format!(
                "VariableSize.csv: 无法枚举 CSV 目录（{:?}: {err}），已回退默认尺寸",
                err.kind()
            ));
            return (sizes, false, HashMap::new());
        }
    };
    let lines = read_enabled_lines(&path, "VariableSize.csv", warnings);
    for raw in &lines {
        sizes.change_one(raw, warnings);
    }
    sizes.decide_actual_array_size(warnings);
    let fold = fold_snapshot_from_sizes(&sizes);
    (sizes, true, fold)
}

/// 从已校验并跑完主/名字表联动的 `VariableSizes` 投影装载期折叠快照。
///
/// `system_defs_with_sizes` 是 store 对运行期变量布局的唯一公开投影；直接从它取
/// `name/rank/dims`，不再旁路解析 CSV 原文（旁路会保留被 `change_one` 拒绝的行，
/// 也看不到 `decide_actual_array_size` 的联动结果）。标量以空 dims 入册，使
/// `VARSIZE(标量)` 保持原版 `GetLength` 失败口径。
pub fn fold_snapshot_from_sizes(sizes: &VariableSizes) -> HashMap<String, Vec<i64>> {
    DimVarSizes::snapshot_from_entries(system_defs_with_sizes(sizes).into_iter().map(|def| {
        let dims = (0..def.rank as usize)
            .filter_map(|i| def.dims.get(i).copied())
            .map(i64::from)
            .collect();
        (def.name, dims)
    }))
}

/// 从游戏根装载尺寸配置；文件缺失时返回 `None`（等价出厂默认，调用方按需取默认）。
pub fn load_variable_sizes(game_root: &Path, warnings: &mut Vec<String>) -> Option<VariableSizes> {
    let (sizes, found) = load_variable_sizes_with_status(game_root, warnings);
    found.then_some(sizes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempRoot(std::path::PathBuf);

    impl TempRoot {
        fn new(tag: &str) -> Self {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("rusera-varsize-{tag}-{}-{n}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
        fn write(&self, rel: &str, bytes: &[u8]) {
            let p = self.0.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(p, bytes).unwrap();
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn loads_bom_csv_and_missing_file_is_silent_default() {
        let root = TempRoot::new("bom");
        let mut text = Vec::from(&[0xEFu8, 0xBB, 0xBF][..]);
        text.extend_from_slice("; 注释\r\nITEMNAME,1200\r\nSTR,20001\r\nLOCALF,-1\r\n".as_bytes());
        root.write("CSV/variablesize.csv", &text);
        let mut warnings = Vec::new();
        let (sizes, found) = load_variable_sizes_with_status(root.path(), &mut warnings);
        assert!(found);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(sizes.max_data_list[6], 1200);
        assert_eq!(sizes.int1d[60], 1200);
        assert_eq!(sizes.str1d[1], 20001);
        assert_eq!(sizes.max_data_list[10], 20001);
        assert_eq!(sizes.float1d[0], 0);

        let missing = TempRoot::new("missing");
        let mut warnings = Vec::new();
        let (dflt, found) = load_variable_sizes_with_status(missing.path(), &mut warnings);
        assert!(!found);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(dflt, VariableSizes::default());
        assert!(load_variable_sizes(missing.path(), &mut warnings).is_none());
        assert!(warnings.is_empty());
    }

    #[test]
    fn loader_warnings_flow_through_and_bad_encoding_skips_file() {
        let root = TempRoot::new("warn");
        root.write("CSV/VariableSize.csv", b"FLAG,0\nNOPE,5\nFLAG,5\n");
        let mut warnings = Vec::new();
        let (sizes, found) = load_variable_sizes_with_status(root.path(), &mut warnings);
        assert!(found);
        assert_eq!(sizes.int1d[3], 10000);
        assert!(warnings.len() >= 3, "{warnings:?}");
        assert!(warnings[0].contains("数组长度无法为 0"), "{warnings:?}");

        let bad = TempRoot::new("bad");
        bad.write("CSV/VariableSize.csv", &[0xFF, 0xFF, 0xFF, 0xFF]);
        let mut warnings = Vec::new();
        let (sizes, found) = load_variable_sizes_with_status(bad.path(), &mut warnings);
        assert!(found, "文件存在但解码失败也要报错并回默认");
        assert_eq!(sizes, VariableSizes::default());
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].contains("无法识别编码"),
            "解码失败应与 IO 打开失败区分: {warnings:?}"
        );
    }

    #[test]
    fn fold_snapshot_projects_validated_and_linked_sizes_not_raw_rows() {
        let root = TempRoot::new("fold");
        root.write(
            "CSV/VariableSize.csv",
            b"FLAG,123\r\nFLAG,0\r\nSTRNAME,1200\r\nPALAM,777\r\n",
        );
        let mut warnings = Vec::new();
        let (sizes, found, fold) = load_variable_sizes_with_fold(root.path(), &mut warnings);
        assert!(found);
        assert_eq!(
            sizes.int1d[3], 123,
            "rejected FLAG,0 must not overwrite 123"
        );
        assert_eq!(fold.get("FLAG"), Some(&vec![123]));
        assert_eq!(fold.get("STRNAME"), Some(&vec![1200]));
        assert_eq!(
            fold.get("STR"),
            Some(&vec![1200]),
            "linked main table must reflect decide_actual_array_size"
        );
        assert_eq!(fold.get("PALAM"), Some(&vec![777]));
        assert!(warnings.iter().any(|w| w.contains("数组长度无法为 0")));
    }
}
