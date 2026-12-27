//! 事件注册表的**四桶执行序派生视图**（移植 `core/code/EventRegistry.kt`，W28-R2-L3 r12）。
//!
//! 与 Kotlin 一致，本类型**不另存第二份事件列表**：成员集合与顺序只由
//! [`crate::symbol_catalog::SymbolCatalog::events`]（链接序一对多）与候选 meta 上的
//! ONLY/PRI/LATER/SINGLE 旗标派生。事件不参与覆盖，同名事件的全部物理定义按链接序保留。
//!
//! 四桶执行序（`spec: LabelDictionary.cs:90-105` 分桶 + `CalledFunction.cs:228-243`
//! ShiftNext 逐桶推进）：`ONLY(0) → PRI(1) → NORMAL(2) → LATER(3)`，同桶内保链接序。
//! 并列加桶（在册 B23）：C# 对同一 label 是四个平行 if，`#PRI`+`#LATER` 成员落两桶、
//! 被派发两次；本模块的 [`event_buckets`] 逐字复刻该派生口径（`proc/FuncMeta.kt:232-237`）。
//!
//! 运行期派发（l4 session/exec）尚未接本核；此处先落纯函数与定向测试，供 l4 事件主循环
//! 与 runtime 链接桥在需要时直接构造。语义权威：`code/EventRegistry.kt`、`proc/FuncMeta.kt:43-50,232-237`。

use std::collections::BTreeMap;

use crate::java_unicode_upper::uppercase_str;
use crate::symbol_catalog::{CatalogFuncMeta, SymbolCatalog};

/// 桶位常量（`EventRegistry.kt` 四桶序；`FuncMeta.kt` BUCKET_*）。
pub const BUCKET_ONLY: u8 = 0;
pub const BUCKET_PRI: u8 = 1;
pub const BUCKET_NORMAL: u8 = 2;
pub const BUCKET_LATER: u8 = 3;

/// 一个事件成员：物理下标 + 桶位 + ONLY/SINGLE 旗标 + 归属包（诊断）。
/// 锚：`EventRegistry.kt` `class Member`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventMember {
    /// 合并后 Program 的物理函数下标（= `SymbolCatalog` 候选 index）。
    pub physical_index: i32,
    /// 落桶位（0/1/2/3）；同一成员的多桶展开各带一条。
    pub bucket: u8,
    /// 事件 `#ONLY` 旗标（随成员带出，运行期不反推 bucket==0）。
    pub is_only: bool,
    /// 事件 `#SINGLE` 终止旗标（执行器读到返回 1 即截断本桶余员）。
    pub is_single: bool,
    /// 归属 packageId（base 用 `·base·`）。
    pub owner_package_id: String,
}

/// 事件名（大写归一）→ 四桶展开后的成员列表（桶序稳定排序）。
/// 锚：`EventRegistry.kt` `byKey`。
#[derive(Debug, Clone, Default)]
pub struct EventRegistry {
    by_key: BTreeMap<String, Vec<EventMember>>,
}

impl EventRegistry {
    /// 从链接产物 LSC 派生事件注册表。
    ///
    /// 与 Kotlin `EventRegistry.of(catalog)` 同口径：
    /// - 候选物理下标重复 / 事件绑定为空 / 绑定物理下标不在候选集 / 候选非事件函数，
    ///   均属 LSC 与候选表脱节的装配错误，返回 `Err`（Kotlin 侧抛 `IllegalArgumentException`）；
    /// - 一个成员按 [`event_buckets`] 展开成多条 [`EventMember`]（PRI+LATER 双桶），
    ///   再按桶位稳定排序（同桶保链接序）。
    pub fn from_catalog(catalog: &SymbolCatalog) -> Result<EventRegistry, String> {
        let mut meta_by_index: std::collections::HashMap<i32, &CatalogFuncMeta> =
            std::collections::HashMap::with_capacity(catalog.candidates.len());
        for c in &catalog.candidates {
            if meta_by_index.insert(c.meta.index, &c.meta).is_some() {
                return Err(format!("候选物理下标重复: {}", c.meta.index));
            }
        }

        let mut out: BTreeMap<String, Vec<EventMember>> = BTreeMap::new();
        // HashMap 迭代序随机；错误选择必须按规范事件名排序后确定性报告。
        let mut event_keys: Vec<&String> = catalog.events.keys().collect();
        event_keys.sort();
        for key in event_keys {
            let bindings = &catalog.events[key];
            if bindings.is_empty() {
                return Err(format!("事件 {key} 的成员表为空（LSC 事件视图损坏）"));
            }
            let mut members: Vec<EventMember> = Vec::with_capacity(bindings.len() * 2);
            for b in bindings {
                let meta = meta_by_index.get(&b.physical_index).ok_or_else(|| {
                    format!(
                        "事件 {key} 的成员物理下标 {} 不在候选集里（LSC 与候选表脱节）",
                        b.physical_index
                    )
                })?;
                if !meta.is_event {
                    return Err(format!(
                        "事件 {key} 的成员 {} 不是事件函数（LSC 事件视图污染）",
                        meta.key
                    ));
                }
                for bucket in event_buckets(meta.is_only, meta.is_pri, meta.is_later) {
                    members.push(EventMember {
                        physical_index: b.physical_index,
                        bucket,
                        is_only: meta.is_only,
                        is_single: meta.is_single,
                        owner_package_id: b.owner_package_id.clone(),
                    });
                }
            }
            // 稳定排序：成员已按链接序进入，同一成员的多条展开来自同一桶集合，
            // 桶内相对次序仍由链接序决定（与 Kotlin `members.sortBy { it.bucket }` 同形）。
            members.sort_by_key(|m| m.bucket);
            out.insert(key.clone(), members);
        }
        Ok(EventRegistry { by_key: out })
    }

    /// 事件键集合（大写归一，BTree 确定性序）。锚：`EventRegistry.eventKeys`。
    pub fn event_keys(&self) -> Vec<&str> {
        self.by_key.keys().map(String::as_str).collect()
    }

    /// 事件名的执行序成员（四桶序，同桶链接序）；非事件名或未知名返回空表。
    /// 锚：`EventRegistry.membersOf`。
    pub fn members_of(&self, key: &str) -> &[EventMember] {
        let upper = uppercase_str(key);
        self.by_key
            .get(&upper)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// 该事件成员里是否有 SINGLE 旗标（HAS_SINGLE 类查询面；未知名 false）。
    /// 锚：`EventRegistry.hasSingle`。
    pub fn has_single(&self, key: &str) -> bool {
        self.members_of(key).iter().any(|m| m.is_single)
    }
}

/// 事件执行桶集合派生（逐字对齐 `proc/FuncMeta.kt:232-237` 的四个平行 if）。
///
/// - 无旗标 → `[NORMAL]`；`#PRI` → `[PRI]`；`#LATER` → `[LATER]`；
/// - `#PRI`+`#LATER` 同体 → `[PRI, LATER]`（守卫 `!isPri && !isLater` 使它不进 NORMAL）；
/// - `#ONLY` → `[ONLY, NORMAL]`（解析期 `#ONLY` 清掉 PRI/LATER，正常语料 ONLY 必带 NORMAL）。
///
/// 返回桶位按 ONLY→PRI→NORMAL→LATER 的派生顺序（与 Kotlin `buildList` 追加序一致）。
pub fn event_buckets(is_only: bool, is_pri: bool, is_later: bool) -> Vec<u8> {
    let mut buckets = Vec::with_capacity(2);
    if is_only {
        buckets.push(BUCKET_ONLY);
    }
    if is_pri {
        buckets.push(BUCKET_PRI);
    }
    if !is_pri && !is_later {
        buckets.push(BUCKET_NORMAL);
    }
    if is_later {
        buckets.push(BUCKET_LATER);
    }
    buckets
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::symbol_catalog::{ResolverPolicy, SymbolCandidate};
    use std::collections::HashMap;

    fn event_candidate(index: i32, key: &str, owner: &str) -> SymbolCandidate {
        let mut c = SymbolCandidate::new(
            CatalogFuncMeta::new(index, key, key).as_event(),
            owner,
        );
        c.meta.def_index = index;
        c
    }

    #[test]
    fn event_buckets_match_four_parallel_if_semantics() {
        assert_eq!(event_buckets(false, false, false), vec![BUCKET_NORMAL]);
        assert_eq!(event_buckets(false, true, false), vec![BUCKET_PRI]);
        assert_eq!(event_buckets(false, false, true), vec![BUCKET_LATER]);
        // PRI + LATER 并列双桶，不进 NORMAL。
        assert_eq!(
            event_buckets(false, true, true),
            vec![BUCKET_PRI, BUCKET_LATER]
        );
        // ONLY 落桶 0 与桶 2（解析期清 PRI/LATER，故 NORMAL 守卫成立）。
        assert_eq!(event_buckets(true, false, false), vec![BUCKET_ONLY, BUCKET_NORMAL]);
        // 原始 getter 纯旗标口径：ONLY+PRI 同体时 [0,1]（NORMAL 被 PRI 守卫挡掉）。
        assert_eq!(event_buckets(true, true, false), vec![BUCKET_ONLY, BUCKET_PRI]);
    }

    #[test]
    fn from_catalog_expands_orders_buckets_and_carries_flags() {
        // idx0：ONLY + SINGLE（base）；idx1：PRI + LATER（mod，双桶）。
        let mut c0 = event_candidate(0, "EVFIRST", "base");
        c0.meta.is_only = true;
        c0.meta.is_single = true;
        let mut c1 = event_candidate(1, "EVFIRST", "mod");
        c1.meta.is_pri = true;
        c1.meta.is_later = true;

        let catalog = SymbolCatalog::build(
            vec![c0, c1],
            ResolverPolicy::LegacyLastWins,
            &HashMap::new(),
            |_| {},
        )
        .expect("catalog build");
        let registry = EventRegistry::from_catalog(&catalog).expect("registry derive");

        assert_eq!(registry.event_keys(), vec!["EVFIRST"]);
        let members = registry.members_of("evfirst"); // 大写归一查询
        // idx0 → 桶 0、2；idx1 → 桶 1、3；稳定排序后桶序 0,1,2,3。
        assert_eq!(
            members.iter().map(|m| (m.physical_index, m.bucket)).collect::<Vec<_>>(),
            vec![(0, 0), (1, 1), (0, 2), (1, 3)]
        );
        assert!(members[0].is_only);
        assert!(members[0].is_single);
        assert_eq!(members[0].owner_package_id, "base");
        assert_eq!(members[1].owner_package_id, "mod");
        assert!(registry.has_single("EVFIRST"));
        // 未知名返回空表且无 SINGLE。
        assert!(registry.members_of("NOPE").is_empty());
        assert!(!registry.has_single("NOPE"));
    }

    #[test]
    fn from_catalog_rejects_binding_missing_candidate() {
        let mut catalog = SymbolCatalog::default();
        catalog.events.insert(
            "EV".to_string(),
            vec![crate::symbol_catalog::FunctionBinding {
                key: "EV".to_string(),
                physical_index: 99,
                kind: crate::symbol_catalog::SymbolKind::Event,
                owner_package_id: "base".to_string(),
                signature_hash: String::new(),
            }],
        );
        let err = EventRegistry::from_catalog(&catalog).expect_err("脱节候选必须拒绝");
        assert!(err.contains("不在候选集"), "{}", err);
    }
}
