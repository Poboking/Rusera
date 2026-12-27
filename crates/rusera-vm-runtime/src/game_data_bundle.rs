//! 运行期 CSV/数据装载统一入口（Kotlin `data/csv/GameDataLoader.loadBase` 的 Rust 组装侧）。
//!
//! 顺序对齐 `GameDataLoader.kt:106-122`（轻量 loadBase 口径，不含角色模板 CharaCsvLoader）：
//! 1. `VariableSize.csv`（`load_variable_sizes_with_status`，先于名字表，maxDataList 以调和后尺寸为准）；
//! 2. `GameBase.csv`（`load_game_base_with_status`）；
//! 3. 29 槽系统 CSV 名字表 + 用户 ERD 字典（`load_keyword_tables_with_sizes`，复用已装载 sizes，不重复读 VariableSize）。
//!
//! 本文件只做装配与告警归并（铁律 11：一段行为只落在拥有它的层）；尺寸校验在 `rusera-vm-store`、
//! GameBase 解析在 [`crate::game_base`]、名字表/ERD 在 [`crate::keyword_tables`]，此处不复制语义。
//! 禁改侧（session/driver/legacy/save）目前仍手工分别组合三者；l4/l1 可在切换点改调本入口，
//! 本路不擅自改禁改调用点。

use std::collections::HashMap;
use std::path::Path;

use rusera_vm_exec::{FlatStmtSource, GameBaseConsts, KeywordTables, KeywordVarMeta};
use rusera_vm_store::VariableSizes;

use crate::game_base::load_game_base_with_status;
use crate::keyword_tables::{
    load_keyword_tables_with_sizes_inner, ErdPrefetch, ErdSourcePrefetch, KeywordFoldTables,
    KeywordLoadReport,
};
use crate::var_size::load_variable_sizes_with_fold;

/// 一次游戏根 CSV/数据装载的组装产物（loadBase 轻量口径：sizes + gameBase + 关键字表）。
#[derive(Debug)]
pub struct GameDataBundle {
    /// 调和后的变量尺寸（含 `max_data_list` 29 槽容量）。
    pub sizes: VariableSizes,
    /// `VariableSize.csv` 是否真实存在并被读取（缺失时 sizes 为内置默认）。
    pub variable_size_found: bool,
    /// `<game_root>/CSV` 目录是否存在（Kotlin loadBase 缺目录返回 null；Rust 侧 infallible，用此位区分）。
    pub csv_dir_present: bool,
    /// `GameBase.csv` 常量（缺失时为默认空 GAMEBASE）。
    pub game_base: GameBaseConsts,
    /// 29 槽系统名字表 + 用户 ERD 关键字字典。
    pub keywords: KeywordTables,
    /// `#DIM` 装载期 `VARSIZE` 折叠快照（大写名 → 各维长度，与 sizes 同批 CSV 投影）。
    pub var_sizes: HashMap<String, Vec<i64>>,
    /// `#DIM` 装载期 `GETNUM` 折叠投影（大写表/ERD 键 → 关键字 → 编号）。
    pub keyword_fold: KeywordFoldTables,
    /// 关键字装载报告（计数 + 归并后的全部告警：尺寸 → GameBase → 名字表/ERD）。
    pub report: KeywordLoadReport,
}

impl GameDataBundle {
    /// 归并后的全部装载告警（顺序：VariableSize → GameBase → CSV/ERD 名字表）。
    pub fn warnings(&self) -> &[String] {
        &self.report.warnings
    }
}

/// 统一装载入口：sizes → gameBase → 关键字表（CSV + ERD），告警按 Kotlin 顺序归并。
///
/// - `use_erd`：是否装载 `<root>/ERB` 目录下递归的 `.erd` 用户字典（调用侧通常先经 [`crate::read_use_erd_config`] 读 `emuera.config`）。
/// - `decls`：已注册用户变量的关键字元数据（来自 `ProgramImage::keyword_var_decls()`）；`use_erd=false` 时可传 `&[]`。
/// - `erd_prefetch`：可选的 ERD 并行预取结果（`keyword_tables::ErdSourcePrefetch`，经
///   `load_keyword_tables_with_sizes` 同源装载；装配实现见本模块 `load_game_data_bundle_inner`）。
pub fn load_game_data_bundle(
    game_root: &Path,
    use_erd: bool,
    decls: &[KeywordVarMeta],
    erd_prefetch: Option<ErdSourcePrefetch>,
) -> GameDataBundle {
    load_game_data_bundle_inner(
        game_root,
        use_erd,
        decls,
        erd_prefetch.map(ErdPrefetch::Ready),
    )
}

/// 同 [`load_game_data_bundle`]，但 ERD 发现以后台句柄传入；join 发生在 ERD
/// 工作线程内，与 CSV 表构建并行（生产主链 `RuntimeBoot::open` 使用，避免 bundle 前显式阻塞）。
pub fn load_game_data_bundle_with_erd_handle(
    game_root: &Path,
    use_erd: bool,
    decls: &[KeywordVarMeta],
    erd_handle: Option<std::thread::JoinHandle<ErdSourcePrefetch>>,
) -> GameDataBundle {
    load_game_data_bundle_inner(
        game_root,
        use_erd,
        decls,
        erd_handle.map(ErdPrefetch::Handle),
    )
}

fn load_game_data_bundle_inner(
    game_root: &Path,
    use_erd: bool,
    decls: &[KeywordVarMeta],
    erd: Option<ErdPrefetch>,
) -> GameDataBundle {
    let fixed = decls.to_vec();
    load_game_data_bundle_resolved(game_root, use_erd, erd, move |_sizes, _var_sizes| fixed)
}

/// 同 [`load_game_data_bundle_with_erd_handle`]，但允许在 VariableSize 装载完成后、名字表/ERD
/// 装载之前根据真实尺寸投影声明：全局 `#DIM` 的 `VARSIZE(...)` 维度不再用空 seed 漏载。
pub(crate) fn load_game_data_bundle_resolved_with_erd_handle<F>(
    game_root: &Path,
    use_erd: bool,
    erd_handle: Option<std::thread::JoinHandle<ErdSourcePrefetch>>,
    resolve_decls: F,
) -> GameDataBundle
where
    F: FnOnce(&VariableSizes, &HashMap<String, Vec<i64>>) -> Vec<KeywordVarMeta>,
{
    load_game_data_bundle_resolved(
        game_root,
        use_erd,
        erd_handle.map(ErdPrefetch::Handle),
        resolve_decls,
    )
}

fn load_game_data_bundle_resolved<F>(
    game_root: &Path,
    use_erd: bool,
    erd: Option<ErdPrefetch>,
    resolve_decls: F,
) -> GameDataBundle
where
    F: FnOnce(&VariableSizes, &HashMap<String, Vec<i64>>) -> Vec<KeywordVarMeta>,
{
    let csv_dir_present = game_root.join("CSV").is_dir();

    // 1) VariableSize.csv（只载一次；名字表 extent 直接复用调和后的 sizes；同时投影 VARSIZE 快照）。
    let mut size_warnings = Vec::new();
    let (sizes, variable_size_found, var_sizes) =
        load_variable_sizes_with_fold(game_root, &mut size_warnings);

    // 2) GameBase.csv。
    let (game_base, gamebase_warnings) = load_game_base_with_status(game_root);

    // 3) 29 槽 CSV 名字表 + ERD（复用 sizes；ERD 发现句柄在 ERD 工作线程内 join，与 CSV 并行；投影 GETNUM 表）。
    let resolved_decls = resolve_decls(&sizes, &var_sizes);
    let (keywords, mut report, keyword_fold) =
        load_keyword_tables_with_sizes_inner(game_root, use_erd, &resolved_decls, &sizes, erd);

    // 告警顺序对齐 Kotlin GameDataLoader.loadBase：尺寸 → GameBase → 名字表/ERD。
    let mut all_warnings = size_warnings;
    all_warnings.extend(gamebase_warnings);
    all_warnings.extend(report.warnings.drain(..));
    report.warnings = all_warnings;

    GameDataBundle {
        sizes,
        variable_size_found,
        csv_dir_present,
        game_base,
        keywords,
        var_sizes,
        keyword_fold,
        report,
    }
}

/// 便携入口：从镜像取 `keyword_var_decls()`，免去调用方先收集声明。
pub fn load_game_data_bundle_from_image<S: FlatStmtSource + ?Sized>(
    game_root: &Path,
    use_erd: bool,
    image: &S,
    erd_prefetch: Option<ErdSourcePrefetch>,
) -> GameDataBundle {
    load_game_data_bundle(game_root, use_erd, &image.keyword_var_decls(), erd_prefetch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempRoot;
    use std::fs;

    #[test]
    fn missing_root_is_default_bundle_without_panic() {
        let root = TempRoot::new("missing");
        let b = load_game_data_bundle(root.path(), false, &[], None);
        assert!(!b.csv_dir_present);
        assert!(!b.variable_size_found);
        assert_eq!(b.game_base, GameBaseConsts::default());
        assert_eq!(b.report.csv_files, 0);
        assert_eq!(b.report.csv_tables, 0);
        assert!(b.warnings().is_empty());
    }

    #[test]
    fn mini_csv_bundle_loads_sizes_gamebase_and_keywords() {
        let root = TempRoot::new("mini");
        // ITEMNAME 槽位 6：现有 var_size 测试已证 max_data_list[6] 被调到 1200。
        root.write("CSV/VariableSize.csv", b"ITEMNAME,1200\n");
        root.write("CSV/GameBase.csv", "コード,7\nタイトル,束\n".as_bytes());
        root.write(
            "CSV/Item.csv",
            b"0,\xe3\x82\xa2\xe3\x82\xa4\xe3\x83\x86\xe3\x83\xa0A\n",
        );
        let b = load_game_data_bundle(root.path(), false, &[], None);
        assert!(b.csv_dir_present);
        assert!(b.variable_size_found);
        assert_eq!(b.sizes.max_data_list[6], 1200);
        assert_eq!(b.game_base.game_code, 7);
        assert_eq!(b.game_base.title, "束");
        assert_eq!(b.report.csv_files, 1, "仅 Item.csv 属 29 槽系统表");
        assert_eq!(b.report.csv_tables, 1);
        assert!(!b.report.use_erd);
        assert!(b.warnings().is_empty(), "{:?}", b.warnings());
    }

    #[test]
    fn warnings_are_aggregated_size_then_keyword() {
        let root = TempRoot::new("order");
        // FLAG,0 被 store 拒绝（尺寸告警）；ITEMNAME 给槽 6 容量，让 Item.csv 走到行解析。
        root.write("CSV/VariableSize.csv", b"FLAG,0\nITEMNAME,1200\n");
        root.write("CSV/Item.csv", b"BAD,\xe5\x90\x8d\xe7\xa7\xb0\n");
        let b = load_game_data_bundle(root.path(), false, &[], None);
        let size_pos = b
            .warnings()
            .iter()
            .position(|w| w.contains("数组长度无法为 0"))
            .expect("应有尺寸告警");
        let kw_pos = b
            .warnings()
            .iter()
            .position(|w| w.to_ascii_uppercase().contains("ITEM.CSV(6)"))
            .expect("应有 Item.csv 行告警");
        assert!(
            size_pos < kw_pos,
            "告警顺序应为尺寸先于名字表: {:?}",
            b.warnings()
        );
    }
}
