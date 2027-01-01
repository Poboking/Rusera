//! [W21-L5] L5 Vars：EVENT* 基名私有变量的「函数体引用」归属消歧。
//!
//! 背景（不重编/替换 erbc.v1，golden sha 钉死、资产只读）：
//! `program.meta` 的 `private-dim "EVENTEND" "SEMEN_POISON_PLUS" ...` 的 function key
//! 只有基名，而同名 `@EVENTEND` 在 `meta.functions` 里有多个（index 2389 / 6240 / 122295…，
//! 分别是 Add_Banquet.ERB:931、イベント関連/AFTERTRA.ERB:4、`·event-entry·` 合成桩）。
//! 旧 `FunctionLookup::resolve("EVENTEND")` 按 meta 顺序返回首个候选（≈2389），真正持有
//! 私有变量的 `@EVENTEND`（6240）拿不到 plan，函数体引用于是报
//! `cannot be resolved ... no private-dim in the owning function`。
//!
//! 裁决法：遍历每个候选函数 pc 区间内的段 3 语句记录，收集 `ExprNode::VarRef` 名与
//! `VARSET`/`REF` 直接变量名；仅当候选函数体实际引用该私有变量名时才把 dim 绑到它。
//! 反例审计：无关兄弟 `@EVENTEND`（如 2389 Add_Banquet 不引用 `SEMEN_POISON_PLUS`）不会
//! 凭空多出该私有槽；`LIQUOR_DRINKERS` 这类只在 2389 体出现的 dim 也不会被错绑到 6240。
//!
//! 语义锚（C# 私有变量作用域）：私有 `#DIM` 仅在声明它的函数体内可见，
//! `VariableData.cs` 的 `Private*VariableToken` 随函数 `ScopeIn/ScopeOut` 压栈/弹栈
//! （`MinorShift.Emuera.GameData.Variable/VariableData.cs`）。

use std::collections::{HashMap, HashSet};

use rusera_vm_ir::meta::PrivateDim;
use rusera_vm_ir::program::{ArgBody, ExprNode, Program, Stmt, StmtBody};

use crate::FunctionLookup;

/// fi -> 该函数体引用到的变量名（大写）。只扫描真正需要的函数（少量旧侧车/REF 归属）。
#[derive(Default)]
pub(crate) struct BodyRefIndex {
    names: HashMap<usize, HashSet<String>>,
    /// fi -> 函数体内经 `REF X = Y` 显式绑定的 REF 变量名（大写）。
    bound_refs: HashMap<usize, HashSet<String>>,
}

impl BodyRefIndex {
    /// 仅扫描 `needed_fis` 指定的函数体（段 3 语句池），建「函数 → 引用变量名集合」索引。
    pub(crate) fn build_with(
        prog: &Program<'_>,
        mapped: Option<&rusera_vm_ir::MappedStmtPool>,
        needed_fis: &[usize],
    ) -> Result<Self, String> {
        let func_count = prog.functions.len();
        let mut names: HashMap<usize, HashSet<String>> = HashMap::with_capacity(needed_fis.len());
        let mut bound_refs: HashMap<usize, HashSet<String>> =
            HashMap::with_capacity(needed_fis.len());
        let Some(pool) = prog.stmts.as_ref() else {
            return Ok(Self { names, bound_refs });
        };
        let code_len = prog.code.len() as u32;
        let entries: Vec<u32> = prog.functions.iter().map(|f| f.entry_pc as u32).collect();
        let ends = crate::compute_function_ends(&entries, code_len);
        let mut targets: Vec<usize> = needed_fis
            .iter()
            .copied()
            .filter(|&fi| fi < func_count)
            .collect();
        targets.sort_unstable();
        targets.dedup();
        if targets.is_empty() {
            return Ok(Self { names, bound_refs });
        }
        let workers = std::thread::available_parallelism()
            .map(|p| p.get())
            .unwrap_or(4)
            .min(8)
            .max(1)
            .min(targets.len());
        let chunk = (targets.len() + workers - 1) / workers;
        std::thread::scope(|scope| -> Result<(), String> {
            let mut handles = Vec::with_capacity(workers);
            for c in 0..workers {
                let lo = c * chunk;
                let hi = (lo + chunk).min(targets.len());
                if lo >= hi {
                    continue;
                }
                let (targets, entries, ends, prog, pool) = (&targets, &entries, &ends, prog, pool);
                handles.push(scope.spawn(
                    move || -> Result<Vec<(usize, HashSet<String>, HashSet<String>)>, String> {
                        let mut out: Vec<(usize, HashSet<String>, HashSet<String>)> =
                            Vec::with_capacity(hi - lo);
                        for &fi in &targets[lo..hi] {
                            let mut set = HashSet::new();
                            let mut bound = HashSet::new();
                            let ep = entries[fi];
                            let end = ends[fi];
                            for pc in ep..end {
                                let Some(ins) = prog.code.get(pc as usize) else {
                                    break;
                                };
                                if crate::is_stmt_marker_opcode(ins.op) && ins.a >= 0 {
                                    if let Some(m) = mapped {
                                        let stmt = m.decode_stmt(ins.a as u32)?;
                                        let src = PoolSrc::Mapped { m };
                                        collect_stmt(&stmt, src, &mut set, &mut bound);
                                    } else if let Some(stmt) = pool.stmts.get(ins.a as usize) {
                                        let src = PoolSrc::Owned {
                                            nodes: pool.nodes.as_slice(),
                                            strings: pool.strings.as_slice(),
                                        };
                                        collect_stmt(stmt, src, &mut set, &mut bound);
                                    }
                                }
                            }
                            out.push((fi, set, bound));
                        }
                        Ok(out)
                    },
                ));
            }
            for handle in handles {
                let part = handle
                    .join()
                    .map_err(|e| format!("body-ref worker panicked: {e:?}"))??;
                for (fi, set, bound) in part {
                    if !set.is_empty() {
                        names.insert(fi, set);
                    }
                    if !bound.is_empty() {
                        bound_refs.insert(fi, bound);
                    }
                }
            }
            Ok(())
        })?;
        Ok(Self { names, bound_refs })
    }

    pub(crate) fn references(&self, fi: usize, name: &str) -> bool {
        self.names
            .get(&fi)
            .is_some_and(|s| s.contains(&name.to_ascii_uppercase()))
    }

    /// 该函数体内是否存在 `REF <name> = <src>` 显式绑定语句（ArgBody::Ref）。
    pub(crate) fn is_ref_bound(&self, fi: usize, name: &str) -> bool {
        self.bound_refs
            .get(&fi)
            .is_some_and(|s| s.contains(&name.to_ascii_uppercase()))
    }
}

/// 为基名 key 的私有 dim 裁决归属函数 fi。
///
/// 1. key 无多候选 → 退回 [`FunctionLookup::resolve`]（旧行为，含 `#label` 直映）。
/// 2. 多候选但仅一个候选函数体引用 `dim.name` → 绑它（体引用探测，精确消歧）。
/// 3. 多个候选都引用 → 优先真实源文件函数（`position` 非 `·` 开头的合成 event-entry 桩），
///    再取最小 fi（确定性兜底）。
/// 4. 没有候选引用（死声明 / 扫描盲区）→ 退回旧 `resolve` 首候选，避免对存量非 EVENT 键回归。
pub(crate) fn resolve_private_owner(
    prog: &Program<'_>,
    lookup: &FunctionLookup<'_, '_>,
    refs: &BodyRefIndex,
    key: &str,
    name: &str,
) -> Option<usize> {
    let cands = lookup.candidates(key);
    if cands.is_empty() {
        return lookup.resolve(prog, key);
    }
    // meta 候选 → prog 函数下标（index 直映 + `#def_index` 后缀匹配，与 resolve 第一遍同口径）。
    let mut prog_fis: Vec<(usize, bool)> = Vec::with_capacity(cands.len());
    for &(_, mi) in cands {
        let fm = &lookup.meta.functions[mi as usize];
        let idx = fm.index as usize;
        if idx < prog.functions.len()
            && FunctionLookup::prog_name_matches_meta(&prog.functions[idx].name, fm)
        {
            let synthetic = fm.position.starts_with('·');
            prog_fis.push((idx, synthetic));
        }
    }
    if prog_fis.is_empty() {
        return lookup.resolve(prog, key);
    }
    match select_owner(&prog_fis, refs, name) {
        Some(fi) => Some(fi),
        // 无体引用：保留旧首候选兜底（死声明不产生 gap；避免扫描盲区导致存量回归）。
        None => lookup.resolve(prog, key),
    }
}

/// `Program.meta.functions` 的 `def_index → meta 函数下标` 权威索引（L06-P3-7）。
///
/// 新侧车每个 `private-dim` 行尾带 `@<ownerDefIndex>`；该索引只按 `def_index` 精确查表，
/// 不读函数体引用、不按基名挑首个候选。重复 `def_index` 记为 `Err(())`，消费时 fail-closed。
/// 旧侧车（无 owner）不经过本索引，仍用 [`resolve_private_owner`] 的兼容路径。
pub(crate) struct OwnerDefIndex {
    /// 稀疏 `def_index` 通常连续：密集表 `0=缺省 / u32::MAX=重复 / 其余=mi+1` 只占约 0.5MB，
    /// 免去 13 万次 HashMap 桶分配；超界异常侧车才退回稀疏 HashMap。
    dense: Vec<u32>,
    sparse: Option<HashMap<u32, Result<usize, ()>>>,
}

impl OwnerDefIndex {
    pub(crate) fn new(meta: &rusera_vm_ir::BootMeta) -> Self {
        let max_def = meta.functions.iter().map(|f| f.def_index).max().unwrap_or(0);
        let dense_limit = (meta.functions.len() as u64 * 8).max(4096);
        if (max_def as u64) < dense_limit {
            let mut dense = vec![0u32; max_def as usize + 1];
            for (mi, fm) in meta.functions.iter().enumerate() {
                let slot = &mut dense[fm.def_index as usize];
                if *slot == 0 {
                    *slot = mi as u32 + 1;
                } else {
                    *slot = u32::MAX;
                }
            }
            Self { dense, sparse: None }
        } else {
            let mut by_def: HashMap<u32, Result<usize, ()>> =
                HashMap::with_capacity(meta.functions.len());
            for (mi, fm) in meta.functions.iter().enumerate() {
                by_def
                    .entry(fm.def_index)
                    .and_modify(|slot| *slot = Err(()))
                    .or_insert(Ok(mi));
            }
            Self { dense: Vec::new(), sparse: Some(by_def) }
        }
    }

    #[inline]
    fn lookup(&self, def_index: u32) -> Result<Option<usize>, ()> {
        if let Some(sparse) = &self.sparse {
            return match sparse.get(&def_index) {
                Some(Ok(mi)) => Ok(Some(*mi)),
                Some(Err(())) => Err(()),
                None => Ok(None),
            };
        }
        match self.dense.get(def_index as usize).copied() {
            Some(0) => Ok(None),
            Some(u32::MAX) => Err(()),
            Some(v) => Ok(Some((v - 1) as usize)),
            None => Ok(None),
        }
    }

    /// 权威归属：`dim.owner_def_index` 必须是 `functions` 中唯一的 `def_index`，
    /// 该 meta 函数的 `key` 必须等于声明的 `function_key`，且其 `index` 直映的
    /// `prog.functions[index]` 名字与 meta 记录一致。任一不符返回错误（绝不回退猜测）。
    pub(crate) fn resolve(
        &self,
        prog: &Program<'_>,
        lookup: &FunctionLookup<'_, '_>,
        dim: &PrivateDim,
        owner_def_index: u32,
    ) -> Result<Option<usize>, String> {
        let mi = match self.lookup(owner_def_index) {
            Ok(Some(mi)) => mi,
            Err(()) => {
                return Err(format!(
                    "private-dim `{}` 的 ownerDefIndex={} 在 functions 中不唯一",
                    dim.name, owner_def_index
                ))
            }
            Ok(None) => {
                return Err(format!(
                    "private-dim `{}` 的 ownerDefIndex={} 不在 functions 中",
                    dim.name, owner_def_index
                ))
            }
        };
        let fm = &lookup.meta.functions[mi];
        if !fm.key.eq_ignore_ascii_case(&dim.function_key) {
            return Err(format!(
                "private-dim `{}` 的 ownerDefIndex={} 指向函数 `{}`，与声明 function_key `{}` 不符",
                dim.name, owner_def_index, fm.key, dim.function_key
            ));
        }
        let idx = fm.index as usize;
        let Some(pf) = prog.functions.get(idx) else {
            return Err(format!(
                "private-dim `{}` 的 ownerDefIndex={} 指向 meta index={}，超出 Program 函数数 {}",
                dim.name,
                owner_def_index,
                fm.index,
                prog.functions.len()
            ));
        };
        if !FunctionLookup::prog_name_matches_meta(&pf.name, fm) {
            return Err(format!(
                "private-dim `{}` 的 ownerDefIndex={} 指向函数 `{}`@{idx}，Program 名 `{}` 不一致",
                dim.name, owner_def_index, fm.key, pf.name
            ));
        }
        Ok(Some(idx))
    }
}

/// 纯归属选择器（不依赖 `Program`/`FunctionLookup`，便于反例审计单测）。
///
/// - 单候选：直接归它。
/// - 多候选且仅一个函数体引用 `name`：归该候选（精确消歧）。
/// - 多候选都引用：优先真实源文件函数（`synthetic=false`），再取最小 fi（确定性）。
/// - 无候选或无任何体引用：返回 `None`，由调用方退回旧 `FunctionLookup::resolve` 首候选。
///
/// 反例审计不变量：对一个被某兄弟函数体引用的私有名，结果**只可能**是实际引用它的候选；
/// 无关兄弟（体引用集合不含该名）永远不会被选中，因此不会在其 `by_func` 表凭空多出私有槽。
pub(crate) fn select_owner(
    candidates: &[(usize, bool)],
    refs: &BodyRefIndex,
    name: &str,
) -> Option<usize> {
    if candidates.is_empty() {
        return None;
    }
    if candidates.len() == 1 {
        return Some(candidates[0].0);
    }
    let mut hit: Vec<(usize, bool)> = candidates
        .iter()
        .copied()
        .filter(|&(fi, _)| refs.references(fi, name))
        .collect();
    if hit.len() == 1 {
        return Some(hit[0].0);
    }
    if hit.len() > 1 {
        hit.sort_by(|&(a, sa), &(b, sb)| sa.cmp(&sb).then(a.cmp(&b)));
        return Some(hit[0].0);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index_with(names: Vec<Vec<&str>>) -> BodyRefIndex {
        BodyRefIndex {
            names: names
                .into_iter()
                .enumerate()
                .map(|(i, v)| {
                    (
                        i,
                        v.into_iter().map(|s| s.to_ascii_uppercase()).collect(),
                    )
                })
                .collect(),
            bound_refs: HashMap::new(),
        }
    }

    /// 真实资产 EVENTEND 三候选的反例审计（fi 为 meta→prog 直映后的下标）：
    /// 2389=Add_Banquet.ERB:931（LIQUOR_DRINKERS），6240=AFTERTRA.ERB:4（SEMEN_POISON_PLUS 等），
    /// 122295=`·event-entry·` 合成桩（不引用这些名）。
    #[test]
    fn eventend_siblings_do_not_invent_private_slots() {
        // fi 命名空间与 BodyRefIndex.names 下标一致（合成测试用连续小 fi；真实资产为
        // 2389/6240/122295，由 m1_coverage 真实读数与只读探针交叉验证）。
        let refs = index_with(vec![
            vec!["LIQUOR_DRINKERS"],
            vec!["SEMEN_POISON_PLUS", "L_TSP_CARD_BONUS", "YANUSHI"],
            vec![],
        ]);
        let candidates = vec![(0usize, false), (1, false), (2, true)];

        // 真正持有 SEMEN_POISON_PLUS 的是 fi=1；无关兄弟 fi=0/2 不得被选中。
        assert_eq!(
            select_owner(&candidates, &refs, "SEMEN_POISON_PLUS"),
            Some(1)
        );
        assert_eq!(
            select_owner(&candidates, &refs, "L_TSP_CARD_BONUS"),
            Some(1)
        );
        assert_eq!(select_owner(&candidates, &refs, "YANUSHI"), Some(1));
        // 只在 fi=0 体出现的 LIQUOR_DRINKERS 不得错绑到 fi=1。
        assert_eq!(select_owner(&candidates, &refs, "LIQUOR_DRINKERS"), Some(0));
        // 合成桩 fi=2 对这些名零引用，永不入选。
        assert_ne!(
            select_owner(&candidates, &refs, "SEMEN_POISON_PLUS"),
            Some(2)
        );
        assert_ne!(select_owner(&candidates, &refs, "LIQUOR_DRINKERS"), Some(2));
        // 无任何候选引用的死名 → None（调用方退回旧 resolve，不凭空指定兄弟）。
        assert_eq!(select_owner(&candidates, &refs, "NEVER_REFERENCED"), None);
    }

    #[test]
    fn multiple_hit_prefers_real_source_then_min_fi() {
        let refs = index_with(vec![vec!["DUP"], vec!["DUP"], vec!["DUP"]]);
        // fi=0 是合成桩，fi=1/2 是真实源文件；都引用 DUP 时优先非合成，再取最小 fi=1。
        let candidates = vec![(0usize, true), (1, false), (2, false)];
        assert_eq!(select_owner(&candidates, &refs, "DUP"), Some(1));

        // 仅合成桩命中时仍可归它（无真实候选）。
        let only_synth = vec![(0usize, true)];
        assert_eq!(select_owner(&only_synth, &refs, "DUP"), Some(0));
    }

    #[test]
    fn single_candidate_always_owns() {
        let refs = index_with(vec![vec![]]);
        assert_eq!(select_owner(&[(42usize, false)], &refs, "ANY"), Some(42));
        assert_eq!(select_owner(&[], &refs, "ANY"), None);
    }
}

#[derive(Clone, Copy)]
enum PoolSrc<'a> {
    Owned {
        nodes: &'a [ExprNode],
        strings: &'a [String],
    },
    Mapped {
        m: &'a rusera_vm_ir::MappedStmtPool,
    },
}

impl<'a> PoolSrc<'a> {
    #[inline]
    fn get_str(self, id: usize) -> Option<&'a str> {
        match self {
            PoolSrc::Owned { strings, .. } => strings.get(id).map(String::as_str),
            PoolSrc::Mapped { m } => m.get_str(id),
        }
    }
}

fn collect_stmt(
    stmt: &Stmt,
    src: PoolSrc<'_>,
    out: &mut HashSet<String>,
    bound: &mut HashSet<String>,
) {
    match &stmt.body {
        StmtBody::Assign { dest, .. } => walk_node(src, *dest, out),
        StmtBody::One(v) => {
            // 标签感知：12 ELSE_IF / 15 SELECT_CASE / 23 WHILE / 26 LOOP / 33 RETURN_F 的 One
            // 是表达式节点；5 JUMP / 6 CALL / 7 CALL_F / 9 METHOD / 37 DATA 的 One 是名/标签串，
            // 不是变量引用，跳过（避免把调用名误当私有变量名）。
            if matches!(stmt.tag, 12 | 15 | 23 | 26 | 33) {
                walk_node(src, *v, out);
            }
        }
        StmtBody::If { cond, .. } => walk_node(src, *cond, out),
        StmtBody::Case(items) => {
            for it in items {
                walk_node(src, it.left, out);
                walk_node(src, it.right, out);
            }
        }
        StmtBody::Returns(vs) => vs.iter().for_each(|v| walk_node(src, *v, out)),
        // FUNC_LABEL / GOTO_LABEL / SHARP 的类字段是标签名或 `#` 关键字，不是变量引用。
        StmtBody::FuncLabel { .. } | StmtBody::GotoLabel { .. } | StmtBody::Sharp { .. } => {}
        StmtBody::Print { .. } | StmtBody::NoFields => {}
    }
    if let Some(arg) = &stmt.arg {
        collect_arg(&arg.body, src, out, bound);
    }
}

fn collect_arg(
    body: &ArgBody,
    src: PoolSrc<'_>,
    out: &mut HashSet<String>,
    bound: &mut HashSet<String>,
) {
    match body {
        ArgBody::Void => {}
        ArgBody::One(v) => walk_node(src, *v, out),
        ArgBody::ExprList(vs) => vs.iter().for_each(|v| walk_node(src, *v, out)),
        ArgBody::Types(vs) => vs.iter().for_each(|(_, v)| walk_node(src, *v, out)),
        ArgBody::VarArray { name, tail, .. } => {
            // VARSET/数组赋值目标：变量名直接存在段 3 串池（lvalue 不是 VarRef 节点）。
            push_pool_str(src, *name, out);
            walk_node(src, *tail, out);
        }
        ArgBody::Bit { dest, exprs } => {
            walk_node(src, *dest, out);
            exprs.iter().for_each(|v| walk_node(src, *v, out));
        }
        ArgBody::Cases(items) => {
            for it in items {
                walk_node(src, it.left, out);
                walk_node(src, it.right, out);
            }
        }
        ArgBody::Ref {
            ref_name,
            src_name,
            src_term,
            ..
        } => {
            // `REF X = Y`：ref_name 是被声明的引用变量名，src_name 是源变量名。
            push_pool_str(src, *ref_name, out);
            push_pool_str(src, *src_name, out);
            if let Some(n) = src.get_str(*ref_name as usize) {
                bound.insert(n.to_ascii_uppercase());
            }
            walk_node(src, *src_term, out);
        }
        ArgBody::ArraySort { dest, .. } => walk_node(src, *dest, out),
        ArgBody::Call {
            name,
            args,
            params,
        } => {
            // `callTriple` 三列都是表达式节点：name 是方法名（CALLSHARP 为 `StrLiteral`
            // 节点）、args 与 params 都是实参/形参表达式节点。
            walk_node(src, *name, out);
            args.iter().for_each(|v| walk_node(src, *v, out));
            params.iter().for_each(|v| walk_node(src, *v, out));
        }
        ArgBody::DtColumn { exprs, .. } => exprs.iter().for_each(|v| walk_node(src, *v, out)),
        ArgBody::PrintImg {
            name,
            nameb,
            namem,
            parts,
        } => {
            push_pool_str(src, *name, out);
            push_pool_str(src, *nameb, out);
            push_pool_str(src, *namem, out);
            if let Some(parts) = parts {
                for (v, _) in parts {
                    walk_node(src, *v, out);
                }
            }
        }
        ArgBody::Shape(vs) => vs.iter().for_each(|(v, _)| walk_node(src, *v, out)),
        ArgBody::SaveVar { term, .. } => walk_node(src, *term, out),
        ArgBody::Set { dest, term, .. } => {
            walk_node(src, *dest, out);
            walk_node(src, *term, out);
        }
        ArgBody::SetArray { dest, exprs, .. } => {
            walk_node(src, *dest, out);
            exprs.iter().for_each(|v| walk_node(src, *v, out));
        }
        ArgBody::SortChara { key, .. } => walk_node(src, *key, out),
        ArgBody::Times { dest, .. } => walk_node(src, *dest, out),
        ArgBody::HtmlLineEnd { term, .. } => walk_node(src, *term, out),
        ArgBody::U32x2(vs) => vs.iter().for_each(|v| walk_node(src, *v, out)),
        ArgBody::U32x3(vs) => vs.iter().for_each(|v| walk_node(src, *v, out)),
        ArgBody::U32x4(vs) => vs.iter().for_each(|v| walk_node(src, *v, out)),
        ArgBody::U32x5(vs) => vs.iter().for_each(|v| walk_node(src, *v, out)),
        ArgBody::U32x6(vs) => vs.iter().for_each(|v| walk_node(src, *v, out)),
    }
}

/// 递归 DFS 表达式节点（子节点下标严格小于父节点，见 `StmtPool::validate`），
/// 收集 `ExprNode::VarRef` 的变量名。
fn walk_node(src: PoolSrc<'_>, idx: u32, out: &mut HashSet<String>) {
    // 极简壳：段 3 节点不常驻，Mapped 路径从只读快照按需解单节点（owned 后即用即释）；
    // owned 路径仍零拷贝借用切片。两者产出逐字一致。
    let node: std::borrow::Cow<'_, ExprNode> = match src {
        PoolSrc::Owned { nodes, .. } => match nodes.get(idx as usize) {
            Some(n) => std::borrow::Cow::Borrowed(n),
            None => return,
        },
        PoolSrc::Mapped { m } => match m.decode_node(idx) {
            Ok(n) => std::borrow::Cow::Owned(n),
            Err(_) => return,
        },
    };
    if let ExprNode::VarRef { name, .. } = node.as_ref() {
        out.insert(name.to_ascii_uppercase());
    }
    for child in node.child_indices() {
        walk_node(src, child, out);
    }
}

fn push_pool_str(src: PoolSrc<'_>, idx: u32, out: &mut HashSet<String>) {
    if let Some(s) = src.get_str(idx as usize) {
        out.insert(s.to_ascii_uppercase());
    }
}
