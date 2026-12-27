//! W28-L1：PrintCharaData 的 host 侧显示数据缓存（渲染投影）。
//!
//! 背景：PRINT_ABL/TALENT/MARK/EXP/PALAM 的**字符串化算法**已在 exec 侧落地
//! （`rusera-vm-exec/src/w26_l4_print_chara_data.rs`，窄 trait `CharaDataReader` +
//! `character_data_string/character_param_string`，本 lane 禁改 exec）。本模块不复制算法，
//! 只提供 host 侧的**显示数据落点**：exec 派发槽（Q10 接线）把已格式化行与结构化条目
//! 发布进 [`CharaDisplayStore`]，desktop/present 渲染层按 `(target, kind)` 取最新快照。
//!
//! 语义锚（Kotlin 源 `core-vm/src/jvmMain/kotlin/com/rusera/port/core/sem/PrintCharaData.kt`）：
//! - 四家族骨架与 PALAM 进度条：`:43-81`、`:105-137`；
//! - 越界文案：`:24`（`试图引用一个不存在的注册角色`，越界判定在 exec 核内）。
//!
//! 接线现状（L35-P3-1/L35-P3-5）：exec 打印族经 `kernel_ports.rs` 的 `CharaDisplayPort`
//! 生产发布（`PRINT_ABL/TALENT/MARK/EXP` → `publish_chara_stat`，`PRINT_PALAM` →
//! `publish_chara_palam`）；session `kernel_adapters.rs::SessionCharaAdapter` 写入本 store。
//! 数据契约类型 `CharaDataKind` / `CharaStatEntry` / `CharaPalamEntry` 的权威定义在
//! `rusera-vm-ports`，本模块只 `pub use` 保持 host 公开路径与全部字段/派生语义不变。

#![forbid(unsafe_code)]

use std::collections::HashMap;

/// PRINT_ABL/TALENT/MARK/EXP/PALAM 五族显示数据类别。
///
/// **唯一权威定义在 `rusera_vm_ports::chara_kind::CharaDataKind`**；此处 re-export 保持
/// host 公开路径 `rusera_vm_host::{CharaDataKind, chara_display::CharaDataKind}` 与全部
/// 变体/派生语义不变（含 `Default = Abl`、`Hash` 作为 store 键）。
pub use rusera_vm_ports::CharaDataKind;

/// 一条角色数值显示条目（定义在 `rusera_vm_ports::chara_data`；此处 re-export 保持
/// `rusera_vm_host::{CharaStatEntry, chara_display::CharaStatEntry}` 旧路径同型）。
pub use rusera_vm_ports::chara_data::CharaStatEntry;

/// 一条 PALAM 进度条显示行（定义在 `rusera_vm_ports::chara_data`；此处 re-export 保持
/// `rusera_vm_host::{CharaPalamEntry, chara_display::CharaPalamEntry}` 旧路径同型）。
pub use rusera_vm_ports::chara_data::CharaPalamEntry;

/// 一个角色某一族的最新显示快照。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CharaDisplaySnapshot {
    pub target: i64,
    pub kind: CharaDataKind,
    /// exec 核产出的整行原文（渲染层可直接上屏，结构化字段供分色/布局）。
    pub raw_line: String,
    pub stats: Vec<CharaStatEntry>,
    pub palam: Vec<CharaPalamEntry>,
    /// 发布代次（store 单调递增）。
    pub generation: u64,
}

/// host 侧角色显示数据缓存（每会话一份；随存档/重启作废）。
#[derive(Clone, Debug, Default)]
pub struct CharaDisplayStore {
    latest: HashMap<(i64, CharaDataKind), CharaDisplaySnapshot>,
    generation: u64,
}

impl CharaDisplayStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// 全局发布代次（每次 publish +1）。
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// 发布 ABL/TALENT/MARK/EXP 一族快照；返回本次发布代次。
    pub fn publish_stat(
        &mut self,
        target: i64,
        kind: CharaDataKind,
        raw_line: impl Into<String>,
        stats: Vec<CharaStatEntry>,
    ) -> u64 {
        self.generation += 1;
        let snapshot = CharaDisplaySnapshot {
            target,
            kind,
            raw_line: raw_line.into(),
            stats,
            palam: Vec::new(),
            generation: self.generation,
        };
        self.latest.insert((target, kind), snapshot);
        self.generation
    }

    /// 发布 PALAM 快照；返回本次发布代次。
    pub fn publish_palam(
        &mut self,
        target: i64,
        raw_line: impl Into<String>,
        palam: Vec<CharaPalamEntry>,
    ) -> u64 {
        self.generation += 1;
        let snapshot = CharaDisplaySnapshot {
            target,
            kind: CharaDataKind::Palam,
            raw_line: raw_line.into(),
            stats: Vec::new(),
            palam,
            generation: self.generation,
        };
        self.latest.insert((target, CharaDataKind::Palam), snapshot);
        self.generation
    }

    /// 取某角色某族最新快照。
    pub fn get(&self, target: i64, kind: CharaDataKind) -> Option<&CharaDisplaySnapshot> {
        self.latest.get(&(target, kind))
    }

    /// 取某角色全部族快照（按发布代次升序）。
    pub fn latest_for_target(&self, target: i64) -> Vec<&CharaDisplaySnapshot> {
        let mut out: Vec<&CharaDisplaySnapshot> = self
            .latest
            .iter()
            .filter(|((t, _), _)| *t == target)
            .map(|(_, s)| s)
            .collect();
        out.sort_by_key(|s| s.generation);
        out
    }

    /// 全部角色/族快照（按发布代次升序；desktop 会话投影 present 面板用）。
    pub fn all_snapshots(&self) -> Vec<&CharaDisplaySnapshot> {
        let mut out: Vec<&CharaDisplaySnapshot> = self.latest.values().collect();
        out.sort_by_key(|s| s.generation);
        out
    }

    /// 清掉某角色的全部族快照（角色删除/读档重置）。
    pub fn clear_target(&mut self, target: i64) {
        self.latest.retain(|(t, _), _| *t != target);
    }

    /// 清空全部快照（会话关闭/读档）。
    pub fn clear(&mut self) {
        self.latest.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_stat_monotonic_and_overwrites_same_key() {
        let mut store = CharaDisplayStore::new();
        let g1 = store.publish_stat(
            0,
            CharaDataKind::Abl,
            "力LV10 ",
            vec![CharaStatEntry {
                name: "力".into(),
                value: 10,
                display: "力LV10 ".into(),
            }],
        );
        assert_eq!(g1, 1);
        let g2 = store.publish_stat(
            0,
            CharaDataKind::Abl,
            "力LV12 ",
            vec![CharaStatEntry {
                name: "力".into(),
                value: 12,
                display: "力LV12 ".into(),
            }],
        );
        assert_eq!(g2, 2);
        let snap = store.get(0, CharaDataKind::Abl).unwrap();
        assert_eq!(snap.raw_line, "力LV12 ");
        assert_eq!(snap.stats[0].value, 12);
        assert_eq!(snap.generation, 2);
    }

    #[test]
    fn palam_and_stat_coexist_per_target() {
        let mut store = CharaDisplayStore::new();
        store.publish_stat(0, CharaDataKind::Talent, "[剣]", vec![]);
        store.publish_palam(
            0,
            "体力[-----.....]     5",
            vec![CharaPalamEntry {
                name: "体力".into(),
                bar: "[-----.....]".into(),
                value_text: "     5".into(),
            }],
        );
        store.publish_stat(1, CharaDataKind::Exp, "経験1234 ", vec![]);
        assert_eq!(store.latest_for_target(0).len(), 2);
        assert_eq!(store.latest_for_target(1).len(), 1);
        assert!(store.get(0, CharaDataKind::Palam).is_some());
        assert!(store.get(1, CharaDataKind::Palam).is_none());
    }

    #[test]
    fn clear_target_keeps_other_characters() {
        let mut store = CharaDisplayStore::new();
        store.publish_stat(0, CharaDataKind::Abl, "a", vec![]);
        store.publish_stat(1, CharaDataKind::Abl, "b", vec![]);
        store.clear_target(0);
        assert!(store.get(0, CharaDataKind::Abl).is_none());
        assert!(store.get(1, CharaDataKind::Abl).is_some());
        store.clear();
        assert_eq!(store.generation(), 2, "代次单调不清零");
        assert!(store.latest_for_target(1).is_empty());
    }

    #[test]
    fn public_kind_is_ports_authority_and_default_snapshot_semantics_unchanged() {
        fn same_type(_: rusera_vm_ports::CharaDataKind, _: CharaDataKind) {}
        assert_eq!(CharaDataKind::default(), CharaDataKind::Abl);
        let default_snapshot = CharaDisplaySnapshot::default();
        assert_eq!(default_snapshot.kind, CharaDataKind::Abl);
        for kind in CharaDataKind::ALL {
            same_type(kind, kind);
            // 每个族都能作为 store 键独立发布/取回（Hash/Eq 派生语义保留）。
            let mut store = CharaDisplayStore::new();
            let g = store.publish_stat(7, kind, format!("{kind:?}"), vec![]);
            assert_eq!(g, 1);
            assert_eq!(store.get(7, kind).map(|s| s.kind), Some(kind));
        }
        assert_eq!(
            CharaDataKind::ALL.map(|k| k.default_title()),
            ["能力", "才能", "刻印", "经验", "参数"]
        );
    }
}
