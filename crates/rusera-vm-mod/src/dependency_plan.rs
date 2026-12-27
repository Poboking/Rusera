//! Kotlin→Rust 移植：`mod/ModDependencyPlan.kt:100`（mod 依赖装载规划：稳定拓扑 + fail-closed 拒载）。
//!
//! 纯裁决，不碰注册项/生命周期。步骤（全 fail-closed，不部分装载）：
//! 1. 批内重复 packageId 保留 legacy 行为（原样返回，交宿主循环 require 硬失败）；
//! 2. 缺依赖（不在本批且非已启用 entry）→ 拒载；
//! 3. 成环（Tarjan SCC，大小>1 或自环）→ 成员全拒；
//! 4. 传递闭包：依赖被拒者一并拒载；
//! 5. 剩余节点 Kahn 稳定拓扑（每步取声明序最靠前的入度 0 节点）。
//!
//! Rust 适配：Kotlin 的 `EraMod`/`ModRuntimeHost.Entry`/`ModStorageStore` 以最小输入视图
//! （[`ModDependencyInput`]、[`InstalledEntry`]、`deactivate` 闭包）解耦，规划本体不依赖运行时。
//!
//! 锚：`ModDependencyPlan.kt:22`（缺依赖异常）、`:30`（成环异常）、`:42`（不可用异常）、
//! `:59`（ModInstallPlan）、`:100`（planModInstall）、`:139`（rejectCycles）、
//! `:162`（传递闭包）、`:192`（稳定拓扑）、`:223`（Tarjan SCC）。

use std::collections::{HashMap, HashSet};

/// 一个待装载 mod 的规划输入（packageId + 声明依赖）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModDependencyInput {
    pub package_id: String,
    pub requires: Vec<String>,
}

impl ModDependencyInput {
    pub fn new(package_id: impl Into<String>, requires: Vec<String>) -> Self {
        Self { package_id: package_id.into(), requires }
    }
}

/// 已装载 entry 的运行时视图（`ModRuntimeHost.Entry` 的规划期最小面）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InstalledEntry {
    pub enabled: bool,
    pub shut_down: bool,
    pub failure: Option<String>,
}

impl InstalledEntry {
    pub fn active(&self) -> bool {
        self.enabled && !self.shut_down
    }
}

/// 规划期拒载原因（三族异常合并；`ModDependencyPlan.kt:22/30/42`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModDependencyFailure {
    /// 依赖不在本次装载集合、已停用或未成功启用（`:22`）。
    Missing { package_id: String, missing_dependency: String },
    /// 依赖成环（含自环），环上成员全部拒载（`:30`）。
    Cycle { package_id: String, cycle: Vec<String> },
    /// 依赖的 mod 未成功启用（版本门/onLoad/onEnable 失败）（`:42`）。
    Unavailable { package_id: String, dependency: String, cause: Option<String> },
}

impl std::fmt::Display for ModDependencyFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ModDependencyFailure::Missing { package_id, missing_dependency } => write!(
                f,
                "mod {package_id} 缺少依赖 {missing_dependency}（不在本次装载集合、已停用或未成功启用）"
            ),
            ModDependencyFailure::Cycle { package_id, cycle } => write!(
                f,
                "mod {package_id} 依赖成环，本 mod 不装载：{}",
                cycle.join(" -> ")
            ),
            ModDependencyFailure::Unavailable { package_id, dependency, cause } => write!(
                f,
                "mod {package_id} 依赖的 {dependency} 未成功启用{}",
                cause.as_ref().map(|c| format!("（根因 {c}）")).unwrap_or_default()
            ),
        }
    }
}

/// 规划期拒载报告项（`ModRuntimeState(packageId, active=false, failure)` 同形）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModRejection {
    pub package_id: String,
    pub active: bool,
    pub failure: String,
}

/// 一次性装载规划（`ModInstallPlan.kt:59`）。
#[derive(Debug, Clone)]
pub struct ModInstallPlan {
    /// 稳定拓扑序（依赖先于依赖者）。
    pub ordered: Vec<String>,
    /// 规划期已判定拒载的报告项（按载体声明序）。
    pub rejected: Vec<ModRejection>,
    requires_by_package: HashMap<String, Vec<String>>,
}

impl ModInstallPlan {
    /// 依赖者装载前的运行时复查（`ModInstallPlan.kt:71`）：全部依赖已启用返回 None，
    /// 否则返回带首个未满足依赖名的失败原因。
    pub fn dependency_failure(
        &self,
        package_id: &str,
        installed: &HashMap<String, InstalledEntry>,
    ) -> Option<ModDependencyFailure> {
        for dependency in self.requires_by_package.get(package_id).into_iter().flatten() {
            let active = installed.get(dependency).map(InstalledEntry::active).unwrap_or(false);
            if active {
                continue;
            }
            let entry = installed.get(dependency);
            return Some(ModDependencyFailure::Unavailable {
                package_id: package_id.to_string(),
                dependency: dependency.clone(),
                cause: entry.and_then(|e| e.failure.clone()),
            });
        }
        None
    }
}

/// 由载体声明表算一次装载规划（`planModInstall`，`ModDependencyPlan.kt:100`）。
///
/// `deactivate` 回调在规划期拒载时调用（对应 Kotlin `storage.deactivate(packageId)`：
/// 数据段留下、本会话不启用）。
pub fn plan_mod_install(
    mods: Vec<ModDependencyInput>,
    installed: &HashMap<String, InstalledEntry>,
    mut deactivate: impl FnMut(&str),
) -> ModInstallPlan {
    let ids: Vec<String> = mods.iter().map(|m| m.package_id.clone()).collect();
    let requires_by_package: HashMap<String, Vec<String>> =
        mods.iter().map(|m| (m.package_id.clone(), m.requires.clone())).collect();
    // 1. 批内重复：保留 legacy 行为（宿主循环 require 在装到第二项时才 abort）。
    if ids.len() != ids.iter().collect::<HashSet<_>>().len() {
        return ModInstallPlan {
            ordered: ids,
            rejected: Vec::new(),
            // 批内重复仍须保留依赖表；否则宿主逐项复查处会把确定性硬失败错判为无依赖。
            requires_by_package,
        };
    }
    let batch_ids: HashSet<String> = ids.iter().cloned().collect();
    let mut rejections: HashMap<String, ModDependencyFailure> = HashMap::new();

    // 2. 缺依赖：本批之外也没有「已启用且未关闭」的 entry。
    for m in &mods {
        let missing = m.requires.iter().find(|dep| {
            !batch_ids.contains(*dep) && !installed.get(*dep).map(InstalledEntry::active).unwrap_or(false)
        });
        if let Some(dep) = missing {
            rejections.insert(
                m.package_id.clone(),
                ModDependencyFailure::Missing {
                    package_id: m.package_id.clone(),
                    missing_dependency: dep.clone(),
                },
            );
        }
    }

    // 3. 成环（只在未被缺依赖拒掉的边上找 SCC）。
    let eligible: HashSet<String> = batch_ids.difference(&rejections.keys().cloned().collect()).cloned().collect();
    reject_cycles(&ids, &eligible, &requires_by_package, &mut rejections);

    // 4. 传递闭包：依赖被拒 ⇒ 依赖者一并拒载（fixpoint）。
    reject_dependents_of_rejected(&mods, &mut rejections);

    // 5. 剩余节点稳定拓扑排序。
    let accepted: Vec<ModDependencyInput> =
        mods.iter().filter(|m| !rejections.contains_key(&m.package_id)).cloned().collect();
    let ordered = stable_topological_order(&accepted, &requires_by_package);
    debug_assert_eq!(ordered.len(), accepted.len(), "依赖规划丢失节点");

    let rejected: Vec<ModRejection> = mods
        .iter()
        .filter(|m| rejections.contains_key(&m.package_id))
        .map(|m| {
            deactivate(&m.package_id);
            ModRejection {
                package_id: m.package_id.clone(),
                active: false,
                failure: rejections[&m.package_id].to_string(),
            }
        })
        .collect();

    ModInstallPlan { ordered, rejected, requires_by_package }
}

/// Tarjan SCC：大小 >1 或自环 ⇒ 成员全拒（`ModDependencyPlan.kt:139`）。
/// 从 SCC 成员沿真实依赖边找一条回到起点的有向环；成员顺序仅用于选择起点。
fn real_cycle_from(start: &str, graph: &HashMap<String, Vec<String>>) -> Option<Vec<String>> {
    fn dfs(
        start: &str,
        current: &str,
        graph: &HashMap<String, Vec<String>>,
        path: &mut Vec<String>,
    ) -> bool {
        for next in graph.get(current).into_iter().flatten() {
            if next == start {
                path.push(start.to_string());
                return true;
            }
            if path.iter().any(|seen| seen == next) {
                continue;
            }
            path.push(next.clone());
            if dfs(start, next, graph, path) {
                return true;
            }
            path.pop();
        }
        false
    }
    let mut path = vec![start.to_string()];
    dfs(start, start, graph, &mut path).then_some(path)
}

fn reject_cycles(
    declaration_order: &[String],
    eligible: &HashSet<String>,
    requires_by_package: &HashMap<String, Vec<String>>,
    rejections: &mut HashMap<String, ModDependencyFailure>,
) {
    let graph: HashMap<String, Vec<String>> = eligible
        .iter()
        .map(|id| {
            let deps = requires_by_package
                .get(id)
                .into_iter()
                .flatten()
                .filter(|d| eligible.contains(*d))
                .cloned()
                .collect::<Vec<_>>();
            (id.clone(), dedup_preserve(deps))
        })
        .collect();

    for component in strongly_connected_components(eligible, &graph) {
        let self_loop = component.len() == 1
            && graph.get(&component[0]).map(|d| d.contains(&component[0])).unwrap_or(false);
        if component.len() <= 1 && !self_loop {
            continue;
        }
        let members: Vec<String> = declaration_order
            .iter()
            .filter(|id| component.contains(*id))
            .cloned()
            .collect();
        let cycle = real_cycle_from(&members[0], &graph)
            .unwrap_or_else(|| {
                let mut fallback = members.clone();
                fallback.push(members[0].clone());
                fallback
            });
        for id in &members {
            rejections.insert(
                id.clone(),
                ModDependencyFailure::Cycle { package_id: id.clone(), cycle: cycle.clone() },
            );
        }
    }
}

/// 传递闭包 fixpoint（`ModDependencyPlan.kt:162`）。
fn reject_dependents_of_rejected(mods: &[ModDependencyInput], rejections: &mut HashMap<String, ModDependencyFailure>) {
    let mut changed = true;
    while changed {
        let newly: Vec<(String, String)> = mods
            .iter()
            .filter(|m| !rejections.contains_key(&m.package_id))
            .filter_map(|m| {
                m.requires
                    .iter()
                    .find(|dep| rejections.contains_key(*dep))
                    .map(|dep| (m.package_id.clone(), dep.clone()))
            })
            .collect();
        changed = !newly.is_empty();
        for (package_id, rejected_dependency) in newly {
            let cause = rejections.get(&rejected_dependency).map(|e| e.to_string());
            rejections.insert(
                package_id.clone(),
                ModDependencyFailure::Unavailable { package_id, dependency: rejected_dependency, cause },
            );
        }
    }
}

/// Kahn 稳定拓扑：每步取声明序最靠前的入度 0 节点（`ModDependencyPlan.kt:192`）。
fn stable_topological_order(
    accepted: &[ModDependencyInput],
    requires_by_package: &HashMap<String, Vec<String>>,
) -> Vec<String> {
    let by_package: HashMap<&str, &ModDependencyInput> =
        accepted.iter().map(|m| (m.package_id.as_str(), m)).collect();
    let declaration_index: HashMap<&str, usize> = accepted
        .iter()
        .enumerate()
        .map(|(i, m)| (m.package_id.as_str(), i))
        .collect();

    let mut pending: HashMap<String, usize> = HashMap::new();
    let mut dependents: HashMap<String, Vec<String>> = HashMap::new();
    for m in accepted {
        let deps: Vec<String> = requires_by_package
            .get(&m.package_id)
            .into_iter()
            .flatten()
            .filter(|d| by_package.contains_key(d.as_str()) && d.as_str() != m.package_id.as_str())
            .cloned()
            .collect::<Vec<_>>();
        let deps = dedup_preserve(deps);
        pending.insert(m.package_id.clone(), deps.len());
        for dep in deps {
            dependents.entry(dep).or_default().push(m.package_id.clone());
        }
    }

    let mut ready: Vec<String> = accepted
        .iter()
        .filter(|m| pending[&m.package_id] == 0)
        .map(|m| m.package_id.clone())
        .collect();
    let mut ordered = Vec::with_capacity(accepted.len());
    while !ready.is_empty() {
        let pos = ready
            .iter()
            .enumerate()
            .min_by_key(|(_, id)| declaration_index[id.as_str()])
            .map(|(i, _)| i)
            .unwrap();
        let package_id = ready.remove(pos);
        ordered.push(package_id.clone());
        if let Some(deps) = dependents.get(&package_id) {
            for dep in deps {
                if let Some(remaining) = pending.get_mut(dep) {
                    *remaining -= 1;
                    if *remaining == 0 {
                        ready.push(dep.clone());
                    }
                }
            }
        }
    }
    ordered
}

/// Tarjan 递归状态；共享图只读借用，其余可变字段由单个 `visit(&str)` 方法访问。
struct TarjanState<'a> {
    index_of: HashMap<String, usize>,
    low_link: HashMap<String, usize>,
    on_stack: HashSet<String>,
    stack: Vec<String>,
    components: Vec<Vec<String>>,
    edges: &'a HashMap<String, Vec<String>>,
    next_index: usize,
}

impl TarjanState<'_> {
    fn visit(&mut self, node: &str) {
        self.index_of.insert(node.to_string(), self.next_index);
        self.low_link.insert(node.to_string(), self.next_index);
        self.next_index += 1;
        self.stack.push(node.to_string());
        self.on_stack.insert(node.to_string());

        if let Some(nexts) = self.edges.get(node) {
            for next in nexts {
                if !self.index_of.contains_key(next) {
                    self.visit(next);
                    let li = self.low_link[node].min(self.low_link[next]);
                    self.low_link.insert(node.to_string(), li);
                } else if self.on_stack.contains(next) {
                    let li = self.low_link[node].min(self.index_of[next]);
                    self.low_link.insert(node.to_string(), li);
                }
            }
        }

        if self.low_link[node] != self.index_of[node] {
            return;
        }
        let mut component = Vec::new();
        loop {
            let member = self.stack.pop().unwrap();
            component.push(member.clone());
            if member == node {
                break;
            }
        }
        self.components.push(component);
    }
}

/// Tarjan 强连通分量（`ModDependencyPlan.kt:223`；mod 数为个位数，递归安全）。
fn strongly_connected_components(nodes: &HashSet<String>, edges: &HashMap<String, Vec<String>>) -> Vec<Vec<String>> {
    let mut tarjan = TarjanState {
        index_of: HashMap::new(),
        low_link: HashMap::new(),
        on_stack: HashSet::new(),
        stack: Vec::new(),
        components: Vec::new(),
        edges,
        next_index: 0,
    };
    let mut sorted_nodes: Vec<&String> = nodes.iter().collect();
    sorted_nodes.sort();
    for node in sorted_nodes {
        if !tarjan.index_of.contains_key(node) {
            tarjan.visit(node);
        }
    }
    tarjan.components
}
fn dedup_preserve(v: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for item in v {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mods(pairs: Vec<(&str, Vec<&str>)>) -> Vec<ModDependencyInput> {
        pairs
            .into_iter()
            .map(|(id, req)| ModDependencyInput::new(id, req.into_iter().map(str::to_string).collect()))
            .collect()
    }

    #[test]
    fn stable_topological_order_and_missing_rejection() {
        let mut deactivated = Vec::new();
        let plan = plan_mod_install(
            mods(vec![("a", vec!["b"]), ("b", vec![]), ("c", vec!["ghost"])]),
            &HashMap::new(),
            |id| deactivated.push(id.to_string()),
        );
        assert_eq!(plan.ordered, vec!["b".to_string(), "a".to_string()]);
        assert_eq!(plan.rejected.len(), 1);
        assert_eq!(plan.rejected[0].package_id, "c");
        assert!(!plan.rejected[0].active);
        assert!(plan.rejected[0].failure.contains("缺少依赖 ghost"));
        assert_eq!(deactivated, vec!["c".to_string()]);
    }

    #[test]
    fn cycle_rejects_all_members_and_self_loop() {
        let plan = plan_mod_install(
            mods(vec![("a", vec!["b"]), ("b", vec!["a"]), ("d", vec!["d"])]),
            &HashMap::new(),
            |_| {},
        );
        let rejected: HashSet<String> = plan.rejected.iter().map(|r| r.package_id.clone()).collect();
        assert!(rejected.contains("a"));
        assert!(rejected.contains("b"));
        assert!(rejected.contains("d"));
        let cycle_msg = plan.rejected.iter().find(|r| r.package_id == "a").unwrap();
        assert!(cycle_msg.failure.contains("a -> b -> a"));
        assert!(plan.ordered.is_empty());
    }

    #[test]
    fn transitive_closure_and_runtime_dependency_failure() {
        let plan = plan_mod_install(
            mods(vec![("a", vec!["b"]), ("b", vec!["c"]), ("c", vec!["ghost"])]),
            &HashMap::new(),
            |_| {},
        );
        let rejected: HashSet<String> = plan.rejected.iter().map(|r| r.package_id.clone()).collect();
        assert!(rejected.contains("c"));
        assert!(rejected.contains("b"));
        assert!(rejected.contains("a"));

        // 运行时复查：b 已装但被停用 ⇒ a 拿到 Unavailable。
        let mut installed = HashMap::new();
        installed.insert("b".to_string(), InstalledEntry { enabled: true, shut_down: true, failure: None });
        let failure = plan.dependency_failure("a", &installed).unwrap();
        match failure {
            ModDependencyFailure::Unavailable { dependency, .. } => assert_eq!(dependency, "b"),
            other => panic!("unexpected {other:?}"),
        }
        // b 活跃 ⇒ 无失败。
        installed.insert("b".to_string(), InstalledEntry { enabled: true, shut_down: false, failure: None });
        assert!(plan.dependency_failure("a", &installed).is_none());
    }

    #[test]
    fn duplicate_batch_still_exposes_dependencies_to_runtime_recheck() {
        let plan = plan_mod_install(
            mods(vec![("dup", vec!["missing"]), ("dup", vec!["missing"])]),
            &HashMap::new(),
            |_| {},
        );
        assert_eq!(plan.ordered.len(), 2);
        let failure = plan.dependency_failure("dup", &HashMap::new()).unwrap();
        match failure {
            ModDependencyFailure::Unavailable { dependency, .. } => assert_eq!(dependency, "missing"),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn cycle_diagnostic_follows_real_dependency_edges_not_declaration_order() {
        let plan = plan_mod_install(
            mods(vec![("a", vec!["b"]), ("c", vec!["a"]), ("b", vec!["c"])]),
            &HashMap::new(),
            |_| {},
        );
        let failure = plan.rejected.iter().find(|r| r.package_id == "a").unwrap();
        assert!(failure.failure.contains("a -> b -> c -> a"), "{}", failure.failure);
        assert!(!failure.failure.contains("a -> c -> b -> a"));
    }
}
