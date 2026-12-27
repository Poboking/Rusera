//! LSC（Linked Symbol Catalog）数据模型与纯构建器（移植 `core/code/SymbolCatalog.kt`，ABI-7）。
//!
//! 链接期 Resolve 一次产出本目录，FunctionTable / functionDispatch / EventRegistry 四个视图
//! 全部从同一份 LSC 派生、运行期只读。本模块是**纯函数构建器**（无 IO、无运行期状态），
//! 真正的链接器装配（池拼接/指令重定位/元数据 rebase）在 `rusera-vm-patch` 程序级链接器与
//! runtime 桥接层。
//!
//! 语义锚（Kotlin 权威源，只读）：
//! - 候选/绑定/异常模型：`SymbolCatalog.kt:47-114`；
//! - `build` 胜者/super/dispatch 构建：`:187-251`；
//! - 物理下标闸：`:254-264`；切面归一：`:267-283`；dispatch 幂等自检：`:286-304`；
//! - MODERN 撞名三态告警放行（2026-11-23 KI 改判）：`:314-344`；
//! - 读面（winner/entry/ordered/hasOverrides/events/super）：`:133-172`。
//!
//! 与 Kotlin 的差异：Kotlin `TextCase.upper` 走 Java Unicode 大写；Rust 侧用本 crate
//! [`crate::java_unicode_upper::uppercase_str`]（同口径移植）。

use std::collections::HashMap;

/// 符号类别。事件不参与覆盖；方法（`#FUNCTION` 族）v1 不开放覆盖但同走胜者解析。
/// 锚：`SymbolCatalog.kt:48`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    Function,
    Method,
    Event,
}

/// Resolve 政策参数（`SymbolCatalog.kt:51-62`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResolverPolicy {
    /// 普通函数 last-wins（真实注册序）、官方 bug 全复刻。
    #[default]
    LegacyLastWins,
    /// 默认唯一符号；覆盖须显式声明，否则告警放行（KI-2 改判后生产不拒绝）。
    Modern,
}

/// 候选函数元数据的 ir 侧最小投影（对齐 Kotlin `core/proc/FuncMeta.kt` 链接消费面）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogFuncMeta {
    /// 合并后 Program 的物理下标（候选列表序即链接序）。
    pub index: i32,
    /// 大写归一键（FuncMeta 构造契约：key 已 IGNORE CASE 归一）。
    pub key: String,
    /// 原文函数名。
    pub name: String,
    /// 装载序号（事件同桶内按它升序执行）；链接形态随 index 一起改写。
    pub def_index: i32,
    /// 是否事件标签（事件不参与覆盖、进 events 一对多视图）。
    pub is_event: bool,
    /// 是否 `#FUNCTION` 方法族。
    pub is_method: bool,
    /// 事件 `#ONLY` 旗标（`proc/FuncMeta.kt:43-44`；落桶 0 与桶 2）。
    pub is_only: bool,
    /// 事件 `#PRI` 旗标（`FuncMeta.kt:45-46`；落桶 1）。
    pub is_pri: bool,
    /// 事件 `#LATER` 旗标（`FuncMeta.kt:47-48`；落桶 3）。
    pub is_later: bool,
    /// 事件 `#SINGLE` 终止旗标（`FuncMeta.kt:49-50`；执行器读到返回 1 截断同桶余员）。
    pub is_single: bool,
}

impl CatalogFuncMeta {
    pub fn new(index: i32, key: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            index,
            key: key.into(),
            name: name.into(),
            def_index: index,
            is_event: false,
            is_method: false,
            is_only: false,
            is_pri: false,
            is_later: false,
            is_single: false,
        }
    }

    pub fn with_def_index(mut self, def_index: i32) -> Self {
        self.def_index = def_index;
        self
    }

    pub fn as_event(mut self) -> Self {
        self.is_event = true;
        self
    }

    pub fn as_method(mut self) -> Self {
        self.is_method = true;
        self
    }

    /// 标记事件 `#ONLY`（事件四桶派生用，见 `crate::event_registry`）。
    pub fn as_only(mut self) -> Self {
        self.is_only = true;
        self
    }

    /// 标记事件 `#PRI`。
    pub fn as_pri(mut self) -> Self {
        self.is_pri = true;
        self
    }

    /// 标记事件 `#LATER`。
    pub fn as_later(mut self) -> Self {
        self.is_later = true;
        self
    }

    /// 标记事件 `#SINGLE` 终止旗标。
    pub fn as_single(mut self) -> Self {
        self.is_single = true;
        self
    }
}

/// 一个待解析的符号候选（物理函数）。锚：`SymbolCatalog.kt:68-81`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolCandidate {
    pub meta: CatalogFuncMeta,
    /// Modern profile：是否显式声明覆盖同名前实现。
    pub declared_override: bool,
    /// 归属 packageId（base 用 `·base·`）。
    pub owner_package_id: String,
    /// 完整调用签名指纹（M2-5 导出）；空串 = 未提供。
    pub signature_hash: String,
}

impl SymbolCandidate {
    pub fn new(meta: CatalogFuncMeta, owner_package_id: impl Into<String>) -> Self {
        Self {
            meta,
            declared_override: false,
            owner_package_id: owner_package_id.into(),
            signature_hash: String::new(),
        }
    }
}

/// LSC 的一条胜者绑定（canonicalName → 物理下标）。锚：`SymbolCatalog.kt:84-91`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionBinding {
    pub key: String,
    pub physical_index: i32,
    pub kind: SymbolKind,
    pub owner_package_id: String,
    pub signature_hash: String,
}

/// 链接期一次生成、运行期只读的符号目录。锚：`SymbolCatalog.kt:123-132`。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SymbolCatalog {
    pub candidates: Vec<SymbolCandidate>,
    /// 规范键 → 非事件胜者（一名一胜者）。
    pub bindings: HashMap<String, FunctionBinding>,
    /// 规范事件名 → 全部物理实现（链接序，一对多）。
    pub events: HashMap<String, Vec<FunctionBinding>>,
    /// physicalIdx → 实际跳转目标（切面链头 ?: 胜者 ?: 自身；事件恒等）。
    pub dispatch: Vec<i32>,
    /// physicalIdx → 前一同名实现物理下标（无则 -1）。
    pub super_chain: Vec<i32>,
    /// `bindings` 规范键的只读胜者缓存；由 build/Default 派生，查询热路径不再临时 uppercase 分配。
    bindings_winner_upper: HashMap<Box<str>, i32>,
}

impl SymbolCatalog {
    /// 规范键的胜者物理下标；无绑定（含事件键）返回 -1。锚：`:134-135`。
    pub fn winner_index_of(&self, key: &str) -> i32 {
        if let Some(&winner) = self.bindings_winner_upper.get(key) {
            return winner;
        }
        // 非规范调用方才承担大写分配；候选键通常已是 upper key，命中快路零分配。
        self.bindings_winner_upper
            .get(crate::java_unicode_upper::uppercase_str(key).as_str())
            .copied()
            .unwrap_or(-1)
    }

    /// `HAS_OVERRIDES` 旗标：最终 dispatch 存在非恒等项（不是「装了 Mod」）。锚：`:154-158`。
    pub fn has_overrides(&self) -> bool {
        self.dispatch
            .iter()
            .enumerate()
            .any(|(i, &d)| d != i as i32)
    }

    /// 事件名的全部成员（链接序）；非事件或未知名返回空表。锚：`:161-162`。
    pub fn event_members_of(&self, key: &str) -> Vec<FunctionBinding> {
        self.events
            .get(&crate::java_unicode_upper::uppercase_str(key))
            .cloned()
            .unwrap_or_default()
    }

    /// CALL_SUPER 目标：该物理实现的前一实现；无则 -1。锚：`:165-166`。
    pub fn super_index_of(&self, physical_index: i32) -> i32 {
        if physical_index >= 0 && (physical_index as usize) < self.super_chain.len() {
            self.super_chain[physical_index as usize]
        } else {
            -1
        }
    }

    /// 纯构建：候选按链接序解析胜者、super 链与 dispatch 表。
    ///
    /// - `aspect_heads`：目标规范键 → 切面 wrapper 物理下标（v1 恒空，ABI-v2 预留）；
    /// - `diagnostics`：覆盖裁决告警收集口（KI-2 改判后撞名三态告警放行，不拒绝）。
    ///
    /// 物理下标须非负且互异；dispatch/super_chain 长度 = 最大下标 + 1。
    /// 锚：`SymbolCatalog.kt:187-251`。
    pub fn build(
        candidates: Vec<SymbolCandidate>,
        policy: ResolverPolicy,
        aspect_heads: &HashMap<String, i32>,
        mut diagnostics: impl FnMut(&str),
    ) -> Result<SymbolCatalog, String> {
        let size = require_distinct_indices(&candidates)?;

        let mut dispatch = vec![0i32; size];
        for (i, d) in dispatch.iter_mut().enumerate() {
            *d = i as i32;
        }
        let mut super_chain = vec![-1i32; size];
        let mut winners: HashMap<String, i32> = HashMap::new();
        let mut bindings: HashMap<String, FunctionBinding> = HashMap::new();
        let mut events: HashMap<String, Vec<FunctionBinding>> = HashMap::new();

        for c in &candidates {
            let phys = c.meta.index;
            if c.meta.is_event {
                events
                    .entry(c.meta.key.clone())
                    .or_default()
                    .push(FunctionBinding {
                        key: c.meta.key.clone(),
                        physical_index: phys,
                        kind: SymbolKind::Event,
                        owner_package_id: if c.owner_package_id.is_empty() {
                            "?".to_string()
                        } else {
                            c.owner_package_id.clone()
                        },
                        signature_hash: String::new(),
                    });
                continue;
            }
            let key = c.meta.key.clone();
            let kind = if c.meta.is_method {
                SymbolKind::Method
            } else {
                SymbolKind::Function
            };
            let owner = if c.owner_package_id.is_empty() {
                "?".to_string()
            } else {
                c.owner_package_id.clone()
            };
            if let Some(&prev) = winners.get(&key) {
                if policy == ResolverPolicy::Modern {
                    let prev_candidate = candidates
                        .iter()
                        .find(|x| x.meta.index == prev)
                        .expect("prev 下标来自既有候选");
                    report_override_verdict(&key, prev_candidate, c, &mut diagnostics);
                }
                super_chain[phys as usize] = prev;
            }
            winners.insert(key.clone(), phys);
            bindings.insert(
                key,
                FunctionBinding {
                    key: c.meta.key.clone(),
                    physical_index: phys,
                    kind,
                    owner_package_id: owner,
                    signature_hash: c.signature_hash.clone(),
                },
            );
        }

        let normalized_aspects = normalize_aspect_heads(aspect_heads, &candidates, size)?;
        finalize_dispatch(
            &mut dispatch,
            &candidates,
            &normalized_aspects,
            &winners,
        )?;

        let bindings_winner_upper = bindings
            .iter()
            .map(|(key, binding)| (key.as_str().into(), binding.physical_index))
            .collect();
        Ok(SymbolCatalog {
            candidates,
            bindings,
            events,
            dispatch,
            super_chain,
            bindings_winner_upper,
        })
    }
}

/// 候选物理下标闸：非负、互异；返回 dispatch/super_chain 表长（最大下标 + 1）。
/// 锚：`SymbolCatalog.kt:254-264`。
fn require_distinct_indices(candidates: &[SymbolCandidate]) -> Result<usize, String> {
    let mut size = 0usize;
    let mut seen = std::collections::HashSet::new();
    for c in candidates {
        let idx = c.meta.index;
        if idx < 0 {
            return Err(format!("物理下标为负: {} -> {idx}", c.meta.key));
        }
        if !seen.insert(idx) {
            return Err(format!("物理下标重复: {idx}"));
        }
        if (idx as usize) + 1 > size {
            size = (idx as usize) + 1;
        }
    }
    Ok(size)
}

/// 切面链头归一 + 越界/身份闸（v1 恒空映射；ABI-v2 预留）。锚：`:267-283`。
fn normalize_aspect_heads(
    aspect_heads: &HashMap<String, i32>,
    candidates: &[SymbolCandidate],
    size: usize,
) -> Result<HashMap<String, i32>, String> {
    let mut normalized = HashMap::new();
    let mut ordered: Vec<(&String, &i32)> = aspect_heads.iter().collect();
    ordered.sort_by(|a, b| a.0.cmp(b.0));
    for (key, head) in ordered {
        let head = *head;
        let norm = crate::java_unicode_upper::uppercase_str(key);
        if !(0..size as i32).contains(&head) {
            return Err(format!("切面链头下标越界: {key} -> {head}"));
        }
        let head_candidate = candidates.iter().find(|c| c.meta.index == head);
        match head_candidate {
            Some(c) if !c.meta.is_event => {
                if normalized.insert(norm.clone(), head).is_some() {
                    return Err(format!(
                        "切面链头规范键碰撞：{key} 归一为 {norm} 后重复声明（拒绝依赖 HashMap 顺序覆盖）"
                    ));
                }
            }
            _ => {
                return Err(format!(
                    "切面链头必须是已注册的非事件函数: {key} -> {head}"
                ));
            }
        }
    }
    Ok(normalized)
}

/// dispatch 填充（切面链头 ?: 胜者 ?: 自身；事件恒等）+ 分派幂等自检。锚：`:286-304`。
fn finalize_dispatch(
    dispatch: &mut [i32],
    candidates: &[SymbolCandidate],
    normalized_aspects: &HashMap<String, i32>,
    winners: &HashMap<String, i32>,
) -> Result<(), String> {
    for c in candidates {
        if c.meta.is_event {
            continue;
        }
        let target = normalized_aspects
            .get(&c.meta.key)
            .copied()
            .or_else(|| winners.get(&c.meta.key).copied())
            .unwrap_or(c.meta.index);
        dispatch[c.meta.index as usize] = target;
    }
    for i in 0..dispatch.len() {
        let target = dispatch[i];
        if dispatch[target as usize] != target {
            return Err(format!(
                "分派幂等不变量被破坏: dispatch[{i}]={target} 但 dispatch[{target}]={}",
                dispatch[target as usize]
            ));
        }
    }
    Ok(())
}

/// MODERN 档撞名覆盖裁决（KI-2 改判：三态全告警放行，last-wins 照常、SUPER 链照建）。
/// 锚：`SymbolCatalog.kt:314-344`。
fn report_override_verdict(
    key: &str,
    prev_candidate: &SymbolCandidate,
    overriding: &SymbolCandidate,
    diagnostics: &mut impl FnMut(&str),
) {
    let prev_sig = &prev_candidate.signature_hash;
    let new_sig = &overriding.signature_hash;
    let prev_owner = if prev_candidate.owner_package_id.is_empty() {
        "?"
    } else {
        &prev_candidate.owner_package_id
    };
    let owner = if overriding.owner_package_id.is_empty() {
        "?"
    } else {
        &overriding.owner_package_id
    };
    if !overriding.declared_override {
        diagnostics(&format!(
            "符号 @{key} 重名且未声明覆盖，按 last-wins 放行（提供者: {prev_owner} → {owner}；原版语义 = 后装载者胜出，spec: LabelDictionary.cs:107-113）"
        ));
    } else if prev_sig.is_empty() || new_sig.is_empty() {
        diagnostics(&format!(
            "覆盖 @{key} 的签名指纹缺失（{prev_owner}: {} / {owner}: {}），按 last-wins 放行但 ABI 未校验——覆盖后的调用点若形参/返回通道不兼容，报错在运行期，请向口上作者反馈",
            prev_sig.is_empty(),
            new_sig.is_empty()
        ));
    } else if prev_sig != new_sig {
        diagnostics(&format!(
            "覆盖 @{key} 的签名不一致（前 {prev_sig} / 后 {new_sig}），按 last-wins 放行但 ABI 未校验——覆盖后的调用点若形参/返回通道不兼容，报错在运行期，请向口上作者反馈"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(index: i32, key: &str, owner: &str) -> SymbolCandidate {
        SymbolCandidate::new(CatalogFuncMeta::new(index, key, key), owner)
    }

    #[test]
    fn legacy_last_wins_builds_super_chain_and_nonidentity_dispatch() {
        let c1 = cand(0, "FOO", "base");
        let c2 = cand(1, "FOO", "mod");
        let cat = SymbolCatalog::build(vec![c1, c2], ResolverPolicy::LegacyLastWins, &HashMap::new(), |_| {})
            .unwrap();
        assert_eq!(cat.winner_index_of("foo"), 1);
        assert_eq!(cat.super_index_of(1), 0);
        assert_eq!(cat.super_index_of(0), -1);
        assert!(cat.has_overrides());
        assert_eq!(cat.dispatch[1], 1);
    }

    #[test]
    fn event_members_kept_in_link_order_and_not_winners() {
        let mut e1 = cand(0, "EV", "a");
        e1.meta.is_event = true;
        let mut e2 = cand(1, "EV", "b");
        e2.meta.is_event = true;
        let cat = SymbolCatalog::build(vec![e1, e2], ResolverPolicy::LegacyLastWins, &HashMap::new(), |_| {})
            .unwrap();
        assert_eq!(cat.winner_index_of("EV"), -1);
        let members = cat.event_members_of("ev");
        assert_eq!(members.len(), 2);
        assert_eq!(members[0].physical_index, 0);
        assert_eq!(members[1].physical_index, 1);
        assert!(!cat.has_overrides());
    }

    #[test]
    fn modern_undeclared_override_warns_but_keeps_last_wins() {
        let c1 = cand(0, "BAR", "base");
        let c2 = cand(1, "BAR", "mod"); // declared_override = false
        let mut warnings = Vec::new();
        let cat = SymbolCatalog::build(
            vec![c1, c2],
            ResolverPolicy::Modern,
            &HashMap::new(),
            |m| warnings.push(m.to_string()),
        )
        .unwrap();
        assert_eq!(cat.winner_index_of("BAR"), 1);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("未声明覆盖"));
    }

    #[test]
    fn single_candidate_dispatch_identity_and_idempotent() {
        let cat = SymbolCatalog::build(
            vec![cand(3, "BAZ", "base")],
            ResolverPolicy::LegacyLastWins,
            &HashMap::new(),
            |_| {},
        )
        .unwrap();
        assert_eq!(cat.dispatch, vec![0, 1, 2, 3]);
        assert!(!cat.has_overrides());
        assert_eq!(cat.super_index_of(3), -1);
        assert_eq!(cat.super_index_of(3), -1);
    }

    #[test]
    fn duplicate_physical_index_rejected() {
        let err = SymbolCatalog::build(
            vec![cand(1, "A", "a"), cand(1, "B", "b")],
            ResolverPolicy::LegacyLastWins,
            &HashMap::new(),
            |_| {},
        );
        assert!(err.is_err());
    }

    #[test]
    fn normalized_aspect_head_collision_is_rejected_not_hash_order_overwritten() {
        let mut heads = HashMap::new();
        heads.insert("foo".to_string(), 0);
        heads.insert("FOO".to_string(), 0);
        let err = SymbolCatalog::build(
            vec![cand(0, "A", "a")],
            ResolverPolicy::LegacyLastWins,
            &heads,
            |_| {},
        )
        .unwrap_err();
        assert!(err.contains("规范键碰撞"), "{err}");
    }

    #[test]
    fn aspect_head_out_of_range_and_event_identity_are_rejected() {
        let mut heads = HashMap::new();
        heads.insert("FOO".to_string(), 1);
        let err = normalize_aspect_heads(&heads, &[cand(0, "FOO", "a")], 1).unwrap_err();
        assert!(err.contains("切面链头下标越界"), "{err}");
        assert!(err.contains("FOO -> 1"), "{err}");
        let mut event = cand(0, "EV", "a");
        event.meta.is_event = true;
        heads.clear();
        heads.insert("EV".to_string(), 0);
        let err = normalize_aspect_heads(&heads, &[event], 1).unwrap_err();
        assert!(err.contains("必须是已注册的非事件函数"), "{err}");
        heads.insert("EV".to_string(), -1);
        let negative = normalize_aspect_heads(&heads, &[cand(0, "EV", "a")], 1).unwrap_err();
        assert!(negative.contains("下标越界"), "{negative}");
    }

    #[test]
    fn finalize_dispatch_detects_non_idempotent_cycle() {
        let candidates = vec![cand(0, "A", "a"), cand(1, "B", "b")];
        let winners = HashMap::from([("A".to_string(), 0), ("B".to_string(), 1)]);
        let aspects = HashMap::from([("A".to_string(), 1), ("B".to_string(), 0)]);
        let mut dispatch = vec![0, 1];
        let err = finalize_dispatch(&mut dispatch, &candidates, &aspects, &winners).unwrap_err();
        assert!(err.contains("分派幂等不变量被破坏"), "{err}");
        assert_eq!(dispatch, vec![1, 0], "两目标相互指回，均非恒等");
    }

    #[test]
    fn three_level_super_chain_links_every_override_to_immediate_predecessor() {
        let cat = SymbolCatalog::build(
            vec![cand(0, "FOO", "base"), cand(1, "FOO", "m1"), cand(2, "FOO", "m2")],
            ResolverPolicy::LegacyLastWins,
            &HashMap::new(),
            |_| {},
        ).unwrap();
        assert_eq!(cat.winner_index_of("foo"), 2);
        assert_eq!([cat.super_index_of(0), cat.super_index_of(1), cat.super_index_of(2)], [-1, 0, 1]);
        assert_eq!(cat.super_index_of(2), 1, "m2 的 super 是紧邻前驱 m1");
    }

    #[test]
    fn modern_declared_override_emits_missing_and_mismatched_signature_warnings() {
        let mut base = cand(0, "FOO", "base");
        let mut over = cand(1, "FOO", "mod");
        base.declared_override = true;
        over.declared_override = true;
        let mut warnings = Vec::new();
        SymbolCatalog::build(vec![base.clone(), over.clone()], ResolverPolicy::Modern, &HashMap::new(), |m| warnings.push(m.to_string())).unwrap();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("签名指纹缺失"), "{}", warnings[0]);
        assert!(warnings[0].contains("base: true / mod: true"), "两空指纹均可归因: {}", warnings[0]);
        base.signature_hash = "sigA".to_string();
        over.signature_hash = "sigB".to_string();
        warnings.clear();
        SymbolCatalog::build(vec![base, over], ResolverPolicy::Modern, &HashMap::new(), |m| warnings.push(m.to_string())).unwrap();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("签名不一致"), "{}", warnings[0]);
        assert!(warnings[0].contains("sigA") && warnings[0].contains("sigB"), "{}", warnings[0]);
    }
}
