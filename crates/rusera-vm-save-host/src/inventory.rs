//! 逻辑存档单元（本体 + 伴生件）的形状知识，逐句移植自
//! `core-vm/src/jvmMain/kotlin/com/rusera/port/core/save/SidecarSaveInventory.kt:19-67`。
//!
//! 这一层只管文件名形状（不碰磁盘、不做删除决策），供 `migration` 模块的配对随迁与孤儿 GC
//! 共用同一份清单与后缀表；后缀表由 [`companion_paths`] 反推，不复制第二份后缀知识。

use crate::migration::{matches_save_pattern, GLOBAL_FILE};

/// 容器成员本体名之后的后缀：`saveNN.sav` → `saveNN.sav.rt2`（`SidecarSaveInventory.kt:22`）。
pub const CONTAINER_SUFFIX: &str = ".rt2";

/// [`companion_paths`] 的探针本体名：只为从唯一清单反推后缀表，无其他语义
/// （`SidecarSaveInventory.kt:25`）。
const PROBE_BODY: &str = "rusera-probe-body";

/// 一条逻辑存档单元的全部伴生件，顺序 = DELDATA 清序（`SidecarSaveInventory.kt:27-35`）。
pub fn companion_paths(body: &str) -> Vec<String> {
    vec![
        format!("{body}.journal"),
        format!("{body}.part"),
        format!("{body}.bak"),
        format!("{body}{CONTAINER_SUFFIX}.part"),
        format!("{body}{CONTAINER_SUFFIX}.bak"),
        container_path(body),
    ]
}

/// 伴生件后缀表：从 [`companion_paths`] 反推，先长后短 ⇒ `.rt2.part`、`.rt2.bak` 永远先于
/// `.part`、`.bak` 命中（`SidecarSaveInventory.kt:41-44`）。
fn companion_suffixes() -> Vec<String> {
    let mut suffixes: Vec<String> = companion_paths(PROBE_BODY)
        .into_iter()
        .map(|path| path[PROBE_BODY.len()..].to_string())
        .collect();
    // 稳定降序：长度相同的后缀互不为后缀（".journal" / ".rt2.bak"；".bak" / ".rt2"），
    // 谁先谁后不影响命中结果。
    suffixes.sort_by(|a, b| b.len().cmp(&a.len()));
    suffixes
}

/// 名字若是某逻辑存档单元的伴生件，给出其本体名；不是伴生件形状 ⇒ `None`
/// （`SidecarSaveInventory.kt:51-56`）。
///
/// 例：`save00.sav.rt2.bak` → `save00.sav`、`global.sav.journal` → `global.sav`、
/// `notes.sav.bak` → `notes.sav`（是否本体形状由 [`is_logical_save_body`] 另行把关）。
pub fn companion_body_of(name: &str) -> Option<String> {
    for suffix in companion_suffixes() {
        if name.len() > suffix.len() && name.ends_with(&suffix) {
            return Some(name[..name.len() - suffix.len()].to_string());
        }
    }
    None
}

/// 逻辑存档本体形状：`global.sav` 精确名，或 `save` 打头的 `*.sav`
/// （`SidecarSaveInventory.kt:62-63`；Config.cs:562-563）。
pub fn is_logical_save_body(name: &str) -> bool {
    name == GLOBAL_FILE || matches_save_pattern(name)
}

/// 本体名 → 容器成员名（`save00.sav` → `save00.sav.rt2`；`SidecarSaveInventory.kt:66`）。
pub fn container_path(body: &str) -> String {
    format!("{body}{CONTAINER_SUFFIX}")
}
