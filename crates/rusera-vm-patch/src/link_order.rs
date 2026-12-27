//! W28-L4：Kotlin `core/patch/ModuleLinkOrder.kt` 完整 Rust 移植。
//!
//! 链接请求级显式排序配置 [`LinkOrder`] 与纯算法定序器 [`ModuleLinkOrder`]。
//! 语义冻结（Kotlin KDoc:11-41）：就绪队列按 `(显式排序位置, packageId)` 出队的
//! Kahn 优先级，不是对完整偏好排列做最小调整；requires 硬依赖（含 `pkg@[min,max]`
//! 版本裁决）与 loadAfter 软序始终优先于偏好；依赖环/缺包/重复整组拒绝。
//!
//! 锚：`core-vm/src/jvmMain/kotlin/com/rusera/port/core/patch/ModuleLinkOrder.kt:76`。

use std::collections::{HashMap, HashSet};

use crate::model::{ModuleDescriptor, RequiresConstraint};

/// 链接请求级显式排序配置（ModuleLinkOrder.kt:43）。
///
/// 不进 ModuleDescriptor、不进 manifest 文本；同一个 Mod 在不同组合里可有不同偏好。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkOrder {
    /// 有序 ID 列表（靠前者在同时就绪时优先出队）；空 = 全部走 packageId 规范序。
    pub preferred_package_ids: Vec<String>,
}

impl LinkOrder {
    pub fn new(preferred_package_ids: Vec<String>) -> Self {
        Self { preferred_package_ids }
    }
}

/// 链接组合无法定序（ModuleLinkOrder.kt:254）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkOrderException {
    pub message: String,
    /// 本次拒载可归因的盘上包名（空 = 无可靠包级归因，如配置内重复）。
    pub package_ids: Vec<String>,
}

impl LinkOrderException {
    pub fn new(message: impl Into<String>, package_ids: Vec<String>) -> Self {
        Self { message: message.into(), package_ids }
    }
}

impl std::fmt::Display for LinkOrderException {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for LinkOrderException {}

/// 模块链接序裁决（ModuleLinkOrder.kt:76）。纯算法、无 IO。
pub struct ModuleLinkOrder;

impl ModuleLinkOrder {
    /// 缺省配置：全部走 packageId 规范序（ModuleLinkOrder.kt:79）。
    pub fn plan<'a>(packages: &'a [ModuleDescriptor]) -> Result<Vec<&'a ModuleDescriptor>, LinkOrderException> {
        Self::plan_with(packages, &LinkOrder::default())
    }

    /// 按 requires/loadAfter 求规范拓扑序；`link_order` 是唯一显式排序输入
    /// （ModuleLinkOrder.kt:91）。
    pub fn plan_with<'a>(
        packages: &'a [ModuleDescriptor],
        link_order: &LinkOrder,
    ) -> Result<Vec<&'a ModuleDescriptor>, LinkOrderException> {
        // 先校验配置：即便空组合也不接受含重复 ID 的排序配置（fail-closed）。
        let ranks = preferred_ranks(link_order)?;
        if packages.is_empty() {
            return Ok(Vec::new());
        }
        let index_by_id = index_by_id_of(packages)?;
        let graph = build_graph(packages, &index_by_id)?;
        topo_order(packages, &ranks, graph)
    }
}

/// 配置内重复 ID 整组拒绝（ModuleLinkOrder.kt:100-111）。
fn preferred_ranks(link_order: &LinkOrder) -> Result<HashMap<String, usize>, LinkOrderException> {
    let mut ranks = HashMap::with_capacity(link_order.preferred_package_ids.len() * 2);
    for (rank, id) in link_order.preferred_package_ids.iter().enumerate() {
        if let Some(previous) = ranks.insert(id.clone(), rank) {
            return Err(LinkOrderException::new(
                format!("显式排序配置里 packageId 重复：[{id}]（位置 {previous} 与 {rank}）"),
                Vec::new(),
            ));
        }
    }
    Ok(ranks)
}

/// 组合内 packageId 重复拒绝（ModuleLinkOrder.kt:113-125）。
fn index_by_id_of(packages: &[ModuleDescriptor]) -> Result<HashMap<String, usize>, LinkOrderException> {
    let mut index_by_id = HashMap::with_capacity(packages.len() * 2);
    for (i, p) in packages.iter().enumerate() {
        if let Some(existing) = index_by_id.insert(p.package_id.clone(), i) {
            return Err(LinkOrderException::new(
                format!("链接组合里 packageId 重复：{}（下标 {existing} 与 {i}）", p.package_id),
                vec![p.package_id.clone()],
            ));
        }
    }
    Ok(index_by_id)
}

/// 依赖图邻接表；`indegree` 被 topo_order 原地消费（ModuleLinkOrder.kt:128）。
struct Graph {
    indegree: Vec<usize>,
    dependents: Vec<Vec<usize>>,
}

fn build_graph(
    packages: &[ModuleDescriptor],
    index_by_id: &HashMap<String, usize>,
) -> Result<Graph, LinkOrderException> {
    let n = packages.len();
    let mut indegree = vec![0usize; n];
    let mut dependents = vec![Vec::<usize>::new(); n];
    let mut edge_seen = HashSet::new();

    let add_edge = |from: usize, to: usize,
                        indegree: &mut Vec<usize>,
                        dependents: &mut Vec<Vec<usize>>,
                        edge_seen: &mut HashSet<(u64, u64)>| {
        let edge = (from as u64, to as u64);
        if edge_seen.insert(edge) {
            dependents[from].push(to);
            indegree[to] += 1;
        }
    };

    for (i, p) in packages.iter().enumerate() {
        for entry in &p.requires {
            // 条目语法已在 ModuleDescriptor 构造期 fail-closed；这里重放解析必成功，
            // 失败只可能来自外部未校验描述符，按整组拒绝处理（不 panic）。
            let constraint = ModuleDescriptor::parse_requires_constraint(entry).map_err(|e| {
                LinkOrderException::new(
                    format!("包 [{}] 的 requires 条目无法解析：{entry}（{e}）", p.package_id),
                    vec![p.package_id.clone()],
                )
            })?;
            let Some(&j) = index_by_id.get(&constraint.package_id) else {
                // 归因只给声明方：被缺目标不在组合里，写它的 canonical 行等于替不存在的包报装载失败。
                return Err(LinkOrderException::new(
                    format!(
                        "包 [{}] 缺少硬依赖 [{}]（组合里没有这个包，拒绝强跑）",
                        p.package_id, constraint.package_id
                    ),
                    vec![p.package_id.clone()],
                ));
            };
            require_not_self(&p.package_id, j, i, "requires")?;
            check_requires_version(p, &constraint, &packages[j])?;
            add_edge(j, i, &mut indegree, &mut dependents, &mut edge_seen);
        }
        for after in &p.load_after {
            let Some(&j) = index_by_id.get(after) else { continue };
            require_not_self(&p.package_id, j, i, "loadAfter")?;
            add_edge(j, i, &mut indegree, &mut dependents, &mut edge_seen);
        }
    }
    Ok(Graph { indegree, dependents })
}

/// 版本裁决（ModuleLinkOrder.kt:181-203）：存在性通过后、入边之前。
fn check_requires_version(
    dependent: &ModuleDescriptor,
    constraint: &RequiresConstraint,
    target: &ModuleDescriptor,
) -> Result<(), LinkOrderException> {
    let Some(min) = &constraint.min_segments else { return Ok(()) };
    let max = constraint.max_segments.as_ref().expect("双闭区间两端点成对（解析保证）");
    let actual_raw = &target.version;
    let actual = ModuleDescriptor::parse_version_segments(actual_raw);
    let interval = format!("[{},{}]", min.iter().map(|x| x.to_string()).collect::<Vec<_>>().join("."),
                           max.iter().map(|x| x.to_string()).collect::<Vec<_>>().join("."));
    let verdict = match actual {
        None => "被依赖方版本为空或不可解析".to_string(),
        Some(ref a)
            if ModuleDescriptor::compare_version_segments(a, min) < 0
                || ModuleDescriptor::compare_version_segments(a, max) > 0 =>
        {
            "版本越界".to_string()
        }
        Some(_) => return Ok(()),
    };
    // 版本区间不匹配是双方组合的问题：两边都在组合里、都因整链拒载装不上，各自一条 canonical 行。
    Err(LinkOrderException::new(
        format!(
            "包 [{}] 硬依赖 [{}] 版本区间 {interval}，实际 [{actual_raw}] —— {verdict}，拒绝强跑",
            dependent.package_id, target.package_id
        ),
        vec![dependent.package_id.clone(), target.package_id.clone()],
    ))
}

fn require_not_self(id: &str, from: usize, to: usize, kind: &str) -> Result<(), LinkOrderException> {
    if from == to {
        return Err(LinkOrderException::new(
            format!("包 [{id}] 的 {kind} 指向自身（依赖环）"),
            vec![id.to_string()],
        ));
    }
    Ok(())
}

/// Kahn 就绪优先级拓扑（ModuleLinkOrder.kt:215-244）。
fn topo_order<'a>(
    packages: &'a [ModuleDescriptor],
    ranks: &HashMap<String, usize>,
    graph: Graph,
) -> Result<Vec<&'a ModuleDescriptor>, LinkOrderException> {
    let n = packages.len();
    let mut indegree = graph.indegree;
    let dependents = graph.dependents;
    let mut ready: Vec<usize> = (0..n).filter(|&i| indegree[i] == 0).collect();
    let mut out: Vec<&'a ModuleDescriptor> = Vec::with_capacity(n);

    while !ready.is_empty() {
        // 键 = (显式排序位置, packageId)；输入下标不参与比较；依赖边靠 indegree 保证优先。
        let i = *ready
            .iter()
            .min_by(|&&a, &&b| {
                let ra = ranks.get(&packages[a].package_id).copied().unwrap_or(usize::MAX);
                let rb = ranks.get(&packages[b].package_id).copied().unwrap_or(usize::MAX);
                ra.cmp(&rb).then_with(|| packages[a].package_id.cmp(&packages[b].package_id))
            })
            .expect("ready 非空");
        let pos = ready.iter().position(|&x| x == i).expect("i in ready");
        ready.remove(pos);
        out.push(&packages[i]);
        for &dep in &dependents[i] {
            indegree[dep] -= 1;
            if indegree[dep] == 0 {
                ready.push(dep);
            }
        }
    }

    if out.len() != n {
        let blocked: Vec<String> = (0..n)
            .filter(|&i| indegree[i] > 0)
            .map(|i| packages[i].package_id.clone())
            .collect();
        // 环上每个包都在组合里、都装不上 ⇒ 逐包可归因。
        return Err(LinkOrderException::new(
            format!("模块依赖环：{}", blocked.join(", ")),
            blocked,
        ));
    }
    Ok(out)
}
