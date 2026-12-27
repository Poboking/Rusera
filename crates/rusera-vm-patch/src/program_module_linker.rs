//! 程序级 patch 链接编排器（移植 `core/patch/ModuleLinker.kt` 的 kernel 程序装配面）。
//!
//! 与既有 [`crate::linker::ModuleLinker`]（ERBM **容器级**链接：manifest/依赖/声明域）不同，
//! 本模块面向**零基线 kernel 程序**：base `Program` + 若干模块程序 → 合并函数窗口、LSC 候选、
//! 胜者目录、未解析导入残桩、函数记录 rebase 与指令字拼接。它复用：
//! - [`crate::link_candidate_assembler`]：窗口稠密分配 + 候选下标改写；
//! - [`crate::missing_call_stub`]：未解析导入的 3 指令残桩；
//! - [`crate::linkable_module`]：零基线模块形状契约（runtime 桥接实现）；
//! - `rusera-vm-ir::symbol_catalog::SymbolCatalog`：胜者/super/dispatch 纯构建。
//!
//! 主链已落地：
//! - 字级重写在排序/候选/LSC/残桩窗口确定后执行（`link_with_order` 第 4b 步）：池操作数按
//!   窗口机械平移，`_CALL.a` 经 [`crate::call_relocation::resolve_call`] 决议
//!   （super/外部/内部/缺名折残桩），见 [`crate::instruction_rewriter`]；外部导入在 catalog
//!   建成后经 `resolve_external_imports` 两阶段预解析为胜者物理下标（sibling 真实绑定）；
//! - 模块序支持 [`crate::link_order::ModuleLinkOrder`] 依赖策略拓扑（`link_with_order`），
//!   缺 descriptor 时回退 packageId 字典序；
//! - 产物 [`LinkedProgramImage`] 可经 [`LinkedProgramImage::into_code_builder`] /
//!   [`LinkedProgramImage::into_program`] 写回 ir 构建器（常量/串/函数直写，绕过按名去重）。
//!
//! 生产 Mod 分发走 ERBM manifest + 容器级 [`crate::linker::ModuleLinker`]，本程序级链接器
//! 服务零基线模块合并与旧补丁兼容路径。
//!
//! 语义锚：`ModuleLinker.kt:104-260`（link 主流程）、`:263-330`（残桩合成）、
//! `LinkCandidateAssembler.kt`（候选）、`MissingCallStub.kt`（残桩字）。

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

use rusera_vm_ir::program::{CodeBuilder, ExprNode, ExprPool, FuncInfo, Inst, Program, StmtPool};
use rusera_vm_ir::program_overlay::{merge_expr_pools, merge_stmt_pools};
use rusera_vm_ir::symbol_catalog::{ResolverPolicy, SymbolCatalog};

use crate::link_candidate_assembler::{
    assemble, base_candidates, function_starts_for, CandidateMeta, ModuleCandidateSource,
    SymbolCandidate,
};
use crate::instruction_rewriter::{
    rewrite_function_words, RewriteContext, RewriteOffsets, VecImportTable,
};
use crate::link_order::{LinkOrder, ModuleLinkOrder};
use crate::link_validation::{
    check_pool_index_bounds, require_jump_targets, JumpFunctionLike, PoolBoundsView,
};
use crate::missing_call_stub::{self, WORDS as STUB_WORDS};
use crate::model::ModuleDescriptor;
use crate::call_relocation::{ImportTableView, SuperCatalog};
use crate::import_table::resolve_external_imports;

/// 池计数（long/string/expr/statement 四池；code/function 另有窗口）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PoolCounts {
    pub long: usize,
    pub string: usize,
    pub expr: usize,
    pub statement: usize,
}

/// 合并后函数记录（链接期装配面；对齐 kernel `FunctionInfo` 消费字段）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedFunctionRecord {
    pub name: String,
    /// 合并空间绝对入口 pc（模块函数已加指令窗口偏移）。
    pub entry_pc: i32,
    pub arity: i32,
    pub slot_count: i32,
    pub labels: Vec<(String, i32)>,
    pub param_names: Vec<String>,
}

impl LinkedFunctionRecord {
    pub fn new(name: impl Into<String>, entry_pc: i32) -> Self {
        Self {
            name: name.into(),
            entry_pc,
            arity: 0,
            slot_count: 1,
            labels: Vec::new(),
            param_names: Vec::new(),
        }
    }
}

impl JumpFunctionLike for LinkedFunctionRecord {
    fn name(&self) -> &str {
        &self.name
    }
    fn entry_pc(&self) -> i32 {
        self.entry_pc
    }
    fn label_pcs(&self) -> &[(String, i32)] {
        &self.labels
    }
}

/// 模块程序输入（零基线；runtime 桥接层从 `rusera_vm_ir::program::Program` 转换）。
#[derive(Debug, Clone)]
pub struct ProgramModuleInput {
    pub package_id: String,
    /// 模块指令字（4 字/条，零基线）。
    pub code_words: Vec<i32>,
    pub functions: Vec<LinkedFunctionRecord>,
    pub pools: PoolCounts,
    /// 与 functions 同序同长的候选元数据（index 为模块内 0 基稠密下标）。
    pub candidate_metas: Vec<CandidateMeta>,
    /// 模块外部导入名（`_CALL` 目标，原文；链接器大写去重判未解析）。
    pub external_calls: Vec<String>,
    /// 显式 OVERWRITE 声明的规范键。
    pub declared_overrides: Vec<String>,
    /// 完整签名指纹（键 → hash；未提供 = 空串）。
    pub signature_hashes: BTreeMap<String, String>,
    /// 可选 manifest 描述符（requires/loadAfter 依赖策略序注入）；缺省走 packageId 字典序。
    pub descriptor: Option<ModuleDescriptor>,
    /// 可选外部导入表（`_CALL` 负哨兵决议用）；None 时链接器注入空导入表，
    /// 外部哨兵因槽越域在重写期 fail-closed。
    pub import_table: Option<VecImportTable>,
    /// 模块常量池值（写回 CodeBuilder 用；缺省空）。
    pub constants: Vec<i64>,
    /// 模块段 0 串池值。
    pub strings: Vec<String>,
    /// 模块段 2 表达式池值（零基局部下标；链接期按窗口重基后写回）。
    pub expr_pool: Option<ExprPool>,
    /// 模块段 3 语句池值。
    pub stmt_pool: Option<StmtPool>,
}

impl ModuleCandidateSource for ProgramModuleInput {
    fn package_id(&self) -> &str {
        &self.package_id
    }
    fn functions(&self) -> &[CandidateMeta] {
        &self.candidate_metas
    }
    fn declared_override(&self, key: &str) -> bool {
        let wanted = crate::model::NamePolicy::canonical(key);
        self.declared_overrides
            .iter()
            .any(|k| crate::model::NamePolicy::canonical(k) == wanted)
    }
    fn signature_hash_of(&self, key: &str) -> String {
        self.signature_hashes.get(key).cloned().unwrap_or_default()
    }
}

/// base 程序输入（恒第 0 窗口，下标原值即绝对）。
#[derive(Debug, Clone)]
pub struct BaseProgramInput {
    pub function_count: usize,
    pub instruction_count: usize,
    pub code_words: Vec<i32>,
    pub functions: Vec<LinkedFunctionRecord>,
    pub pools: PoolCounts,
    pub candidate_metas: Vec<CandidateMeta>,
    /// base 常量池值（写回 CodeBuilder 用；缺省空）。
    pub constants: Vec<i64>,
    /// base 段 0 串池值。
    pub strings: Vec<String>,
    /// base 段 2 表达式池值（绝对下标，基线）。
    pub expr_pool: Option<ExprPool>,
    /// base 段 3 语句池值。
    pub stmt_pool: Option<StmtPool>,
}

/// 链接产物（确定性装配镜像；runtime 据此写回 kernel `Program`/`CodeBuilder`）。
#[derive(Debug, Clone)]
pub struct LinkedProgramImage {
    pub code_words: Vec<i32>,
    pub functions: Vec<LinkedFunctionRecord>,
    /// 实际链接序（依赖策略拓扑或 packageId 字典序）。
    pub module_order: Vec<String>,
    /// 各模块在绝对函数下标空间的起点（base 恒第 0）。
    pub function_starts: Vec<i32>,
    /// 各模块在绝对指令 pc 空间的起点（base 恒第 0）。
    pub instruction_bases: Vec<i32>,
    /// 各模块池窗口起点（long/string/expr/statement）。
    pub pool_bases: Vec<PoolCounts>,
    pub stub_count: usize,
    /// 残桩表达式池追加名（按残桩序；expr 下标 = expr_base + i）。
    pub stub_exprs: Vec<String>,
    /// 合并候选（base + 模块，已改写绝对下标）。
    pub candidates: Vec<SymbolCandidate>,
    /// LSC 胜者目录（ir 纯构建）。
    pub catalog: SymbolCatalog,
    pub has_overrides: bool,
    /// 合并后的常量池值（base + 模块，按窗口序）。
    pub constants: Vec<i64>,
    /// 合并后的段 0 串池值。
    pub strings: Vec<String>,
    /// 合并后的段 2 表达式池（base → 模块按链接序重基折叠）。
    pub expr_pool: Option<ExprPool>,
    /// 合并后的段 3 语句池。
    pub stmt_pool: Option<StmtPool>,
}

/// 链接错误（形状病态 / 窗口溢出 / 目录构建失败）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramLinkError(pub String);

impl std::fmt::Display for ProgramLinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for ProgramLinkError {}

/// 程序级链接器（无状态；所有输入显式传入，确定性输出）。
pub struct ProgramModuleLinker;

impl ProgramModuleLinker {
    /// 链接 base + 零基线模块。
    ///
    /// 流程锚：`ModuleLinker.kt:104-260`：
    /// 1. 形状校验（base/模块元数据稠密、指令字 4 对齐、函数入口在模块窗口内）；
    /// 2. 模块排序（[`Self::link_with_order`] 可注入依赖策略序；缺省 packageId 字典序）+ 窗口分配；
    /// 3. 候选装配（base 候选 + 模块候选改写）→ LSC 目录；
    /// 4. 未解析导入大写去重排序 → 残桩合成（指令字/函数记录/候选/表达式名）；
    /// 5. 模块函数记录按指令窗口 rebase，拼接代码字与函数表。
    pub fn link(
        base: BaseProgramInput,
        modules: Vec<ProgramModuleInput>,
        policy: ResolverPolicy,
    ) -> Result<LinkedProgramImage, ProgramLinkError> {
        Self::link_with_order(base, modules, policy, None)
    }

    /// 同 [`Self::link`]，但可注入显式链接序配置（`LinkOrder` 偏好 + 模块 descriptor 的
    /// requires/loadAfter 依赖拓扑）。
    ///
    /// 排序裁决（对齐 `ModuleLinkOrder.kt`）：
    /// - 所有模块都带 `descriptor`：走 [`ModuleLinkOrder::plan_with`]（硬依赖/loadAfter 拓扑 +
    ///   显式偏好 Kahn 优先级），按规划序重排；
    /// - 全部缺 descriptor 且未给 order：回退 packageId 字典序（零基线 DTO 直连测试/无 manifest 场景）；
    /// - 给了 `order` 但有模块缺 descriptor：fail-closed（显式序需要依赖图）。
    pub fn link_with_order(
        base: BaseProgramInput,
        mut modules: Vec<ProgramModuleInput>,
        policy: ResolverPolicy,
        order: Option<&LinkOrder>,
    ) -> Result<LinkedProgramImage, ProgramLinkError> {
        validate_base(&base)?;
        for m in &modules {
            validate_module(m)?;
            validate_module_bounds(m)?;
        }
        // 2. 排序：依赖策略拓扑优先，否则 packageId 规范序。
        let all_described = modules.iter().all(|m| m.descriptor.is_some());
        if all_described {
            let descriptors: Vec<ModuleDescriptor> =
                modules.iter().map(|m| m.descriptor.clone().expect("all_described")).collect();
            let planned = ModuleLinkOrder::plan_with(&descriptors, order.unwrap_or(&LinkOrder::default()))
                .map_err(|e| ProgramLinkError(e.to_string()))?;
            let rank: HashMap<String, usize> = planned
                .iter()
                .enumerate()
                .map(|(i, d)| (d.package_id.clone(), i))
                .collect();
            modules.sort_by_key(|m| rank.get(&m.package_id).copied().unwrap_or(usize::MAX));
        } else if order.is_some() {
            return Err(ProgramLinkError(
                "显式 link_order 要求所有模块携带 ModuleDescriptor（requires/loadAfter 依赖图）".into(),
            ));
        } else {
            modules.sort_by(|a, b| a.package_id.cmp(&b.package_id));
        }
        let module_order: Vec<String> = modules.iter().map(|m| m.package_id.clone()).collect();

        let function_starts = function_starts_for(base.function_count, &modules)
            .map_err(|e| ProgramLinkError(e.0))?;
        let mut instruction_bases = Vec::with_capacity(modules.len());
        let mut pool_bases = Vec::with_capacity(modules.len());
        let mut instr_acc = base.instruction_count as i64;
        let mut pool_acc = base.pools;
        for m in &modules {
            instruction_bases.push(instr_acc as i32);
            pool_bases.push(pool_acc);
            instr_acc += (m.code_words.len() / 4) as i64;
            pool_acc.long += m.pools.long;
            pool_acc.string += m.pools.string;
            pool_acc.expr += m.pools.expr;
            pool_acc.statement += m.pools.statement;
        }

        // 3. 候选 + LSC。
        let base_cands = base_candidates(&base.candidate_metas, "·base·", &|_| String::new());
        let module_cands = assemble(&modules, &function_starts)
            .map_err(|e| ProgramLinkError(e.to_string()))?;
        let mut candidates = base_cands;
        candidates.extend(module_cands);
        let ir_candidates = to_ir_candidates(&candidates);
        let catalog = SymbolCatalog::build(ir_candidates, policy, &Default::default(), |_| {})
            .map_err(ProgramLinkError)?;

        // 4. 两阶段 LSC 外部导入绑定（对齐 ModuleLinker.kt:171-174 → ExternalImportTable.kt:121-173）：
        // catalog 建成后，按各模块哨兵槽位序（注入表 import_index 优先，否则 external_calls 序）
        // 经 resolve_external_imports 把 externalCalls 预解析为 resolved=胜者物理下标 / unresolved；
        // 4b 重写只认这张最终 PackageImports，sibling 提供者调用由此真实物理绑定（不再只走残桩）。
        let packages: Vec<(String, Vec<String>)> = modules
            .iter()
            .map(|m| (m.package_id.clone(), slot_ordered_external_names(m)))
            .collect();
        let external_table = resolve_external_imports(
            &packages,
            |key| catalog.winner_index_of(key),
            |key| {
                catalog
                    .event_members_of(key)
                    .iter()
                    .map(|b| b.physical_index)
                    .collect()
            },
            |_| {},
        )
        .map_err(|e| ProgramLinkError(e.to_string()))?;

        // 未解析导入（缺非事件胜者 / 事件名）→ 残桩；键集与重写器 MissingByName 同源。
        let mut unresolved: BTreeMap<String, String> = BTreeMap::new();
        for pkg_id in external_table.package_ids() {
            if let Some(pkg) = external_table.imports_of(pkg_id) {
                for u in &pkg.unresolved {
                    unresolved
                        .entry(u.key.clone())
                        .or_insert_with(|| u.name.clone());
                }
            }
        }
        let stub_fn_base = base.function_count + modules.iter().map(|m| m.functions.len()).sum::<usize>();
        let stub_instr_base = base.instruction_count + modules.iter().map(|m| m.code_words.len() / 4).sum::<usize>();
        let stub_expr_base = base.pools.expr + modules.iter().map(|m| m.pools.expr).sum::<usize>();

        // 4b. 字级重写：池操作数按窗口平移；_CALL 经 LSC/导入表决议，缺名折合成残桩下标。
        let mut stub_index_by_name: BTreeMap<String, i32> = BTreeMap::new();
        for (i, key) in unresolved.keys().enumerate() {
            stub_index_by_name.insert(key.clone(), (stub_fn_base + i) as i32);
        }
        let stub_resolver = |name: &str| -> Option<i32> {
            let key = rusera_vm_ir::java_unicode_upper::uppercase_str(name);
            stub_index_by_name.get(&key).copied()
        };
        for (mi, m) in modules.iter_mut().enumerate() {
            let pool = pool_bases[mi];
            let fn_base = function_starts[mi];
            let offsets = RewriteOffsets {
                constant: pool.long as i64,
                string: pool.string as i64,
                expr: pool.expr as i64,
                statement: pool.statement as i64,
                function: fn_base as i64,
            };
            // 最终 LSC 解析出的本包导入表（resolved 物理下标 / unresolved 名）；无声明时为空表。
            let imports: Option<&dyn ImportTableView> =
                external_table.imports_of(&m.package_id).map(|p| p as &dyn ImportTableView);
            let instr_count = m.code_words.len() / 4;
            let mut entries: Vec<(usize, i32)> = m
                .functions
                .iter()
                .enumerate()
                .map(|(fi, f)| (f.entry_pc.max(0) as usize, fn_base + fi as i32))
                .collect();
            entries.sort_by_key(|(pc, _)| *pc);
            let mut cursor = 0usize;
            for (idx, (start_pc, abs_fn)) in entries.iter().enumerate() {
                let start = (*start_pc).min(instr_count);
                if start > cursor {
                    rewrite_slice(
                        &mut m.code_words[cursor * 4..start * 4],
                        &m.package_id,
                        offsets,
                        -1,
                        imports,
                        &catalog,
                        Some(&stub_resolver),
                    )?;
                }
                let end = entries
                    .get(idx + 1)
                    .map(|(n, _)| (*n).min(instr_count))
                    .unwrap_or(instr_count);
                if end > start {
                    rewrite_slice(
                        &mut m.code_words[start * 4..end * 4],
                        &m.package_id,
                        offsets,
                        *abs_fn,
                        imports,
                        &catalog,
                        Some(&stub_resolver),
                    )?;
                }
                cursor = end;
            }
            if cursor < instr_count {
                rewrite_slice(
                    &mut m.code_words[cursor * 4..instr_count * 4],
                    &m.package_id,
                    offsets,
                    -1,
                    imports,
                    &catalog,
                    Some(&stub_resolver),
                )?;
            }
        }

        let mut code_words: Vec<i32> = Vec::with_capacity(base.code_words.len()
            + modules.iter().map(|m| m.code_words.len()).sum::<usize>()
            + unresolved.len() * STUB_WORDS);
        code_words.extend_from_slice(&base.code_words);
        let mut functions: Vec<LinkedFunctionRecord> = Vec::with_capacity(
            base.functions.len() + modules.iter().map(|m| m.functions.len()).sum::<usize>()
                + unresolved.len(),
        );
        functions.extend(base.functions.iter().cloned());

        // 4. 模块函数 rebase + 代码字拼接（base → 模块；残桩最后落尾，pc 窗口才一致）。
        for (mi, m) in modules.iter().enumerate() {
            let off = instruction_bases[mi];
            for f in &m.functions {
                let mut rebased = f.clone();
                rebased.entry_pc += off;
                for (_, pc) in &mut rebased.labels {
                    *pc += off;
                }
                functions.push(rebased);
            }
            code_words.extend_from_slice(&m.code_words);
        }

        // 5. 未解析导入 → 残桩（落代码/函数表尾；entry 按 base+模块指令窗口计算）。
        let mut stub_exprs = Vec::with_capacity(unresolved.len());
        let mut stub_candidates: Vec<SymbolCandidate> = Vec::new();
        for (i, (key, raw)) in unresolved.iter().enumerate() {
            let expr_index = (stub_expr_base + i) as i32;
            code_words.extend_from_slice(&missing_call_stub::words(expr_index));
            let entry_pc = (stub_instr_base + i * missing_call_stub::INSTRUCTIONS) as i32;
            // 函数记录用保留前缀的合成名，运行期按原缺失名解析时不会命中残桩自身。
            let synthetic = format!("{}{}", missing_call_stub::KEY_PREFIX, key);
            functions.push(LinkedFunctionRecord::new(synthetic, entry_pc));
            let meta = missing_call_stub::func_meta(
                (stub_fn_base + i) as i32,
                key,
                key,
            );
            stub_candidates.push(SymbolCandidate::new(meta, missing_call_stub::OWNER_ID));
            stub_exprs.push(raw.clone());
        }
        candidates.extend(stub_candidates);
        let has_overrides = catalog.has_overrides();

        // 常量/串池按窗口序累积（base → 模块）；expr/stmt 池在同函数下方按链接序折叠重基并写回。
        let mut merged_constants: Vec<i64> = Vec::new();
        merged_constants.extend_from_slice(&base.constants);
        let mut merged_strings: Vec<String> = base.strings.clone();
        for m in &modules {
            merged_constants.extend_from_slice(&m.constants);
            merged_strings.extend(m.strings.iter().cloned());
        }

        // 段 2/3 池按链接序折叠重基（base → 模块）；None 段跳过，首个 Some 直接作基线。
        let mut merged_expr: Option<ExprPool> = base.expr_pool.clone();
        let mut merged_stmt: Option<StmtPool> = base.stmt_pool.clone();
        for m in &modules {
            if let Some(pool) = &m.expr_pool {
                merged_expr = Some(match merged_expr.take() {
                    Some(acc) => merge_expr_pools(&acc, pool),
                    None => pool.clone(),
                });
            }
            if let Some(pool) = &m.stmt_pool {
                merged_stmt = Some(match merged_stmt.take() {
                    Some(acc) => merge_stmt_pools(&acc, pool),
                    None => pool.clone(),
                });
            }
        }
        if !stub_exprs.is_empty() {
            let pool = merged_expr.get_or_insert_with(ExprPool::default);
            for (i, raw) in stub_exprs.iter().enumerate() {
                let expected = stub_expr_base + i;
                if pool.roots.len() != expected {
                    return Err(ProgramLinkError(format!(
                        "残桩表达式窗口错位：期望 expr 根 {expected}，实际 {}",
                        pool.roots.len()
                    )));
                }
                let node = u32::try_from(pool.nodes.len()).map_err(|_| {
                    ProgramLinkError("残桩表达式节点下标溢出 u32".to_string())
                })?;
                pool.nodes.push(ExprNode::StrLiteral {
                    value: raw.clone(),
                    line: 0,
                    col: 0,
                });
                pool.roots.push(node);
            }
        }

        // 出口级自检（对齐 ModuleLinker.kt:344-345）：拼接产物全指令流池判界（残留负
        // `_CALL.a` 即拒）+ 跳转归属（拼后逐函数合法）。残桩 `_EVAL_STR` 引用的表达式在
        // `stub_exprs`（追加于模块池之后），故 expr 计数须含残桩条目。
        check_pool_index_bounds(
            &PoolBoundsView {
                code_words: &code_words,
                function_count: functions.len(),
                constant_count: pool_acc.long,
                string_count: pool_acc.string,
                expr_count: pool_acc.expr + stub_exprs.len(),
                statement_count: pool_acc.statement,
            },
            false,
        )
        .map_err(|e| ProgramLinkError(e.0))?;
        require_jump_targets(&code_words, &functions).map_err(|e| ProgramLinkError(e.0))?;

        Ok(LinkedProgramImage {
            code_words,
            functions,
            module_order,
            function_starts,
            instruction_bases,
            pool_bases,
            stub_count: unresolved.len(),
            stub_exprs,
            candidates,
            catalog,
            has_overrides,
            constants: merged_constants,
            strings: merged_strings,
            expr_pool: merged_expr,
            stmt_pool: merged_stmt,
        })
    }
}

impl LinkedProgramImage {
    /// 把链接镜像写回 ir [`CodeBuilder`]：代码字转指令、常量/串/函数直写（保留合并绝对下标，
    /// 绕过 `declare_function` 按名去重以容纳 override 胜者并存）。
    pub fn into_code_builder(self) -> Result<CodeBuilder, ProgramLinkError> {
        let mut b = CodeBuilder::new();
        for c in &self.constants {
            b.append_constant_direct(*c).map_err(ProgramLinkError)?;
        }
        for s in &self.strings {
            b.append_string_direct(s.clone()).map_err(ProgramLinkError)?;
        }
        let mut insts = Vec::with_capacity(self.code_words.len() / 4);
        for w in self.code_words.chunks_exact(4) {
            insts.push(Inst::new(w[0], w[1], w[2], w[3]));
        }
        let lines = vec![-1; insts.len()];
        b.append_code(insts, lines).map_err(ProgramLinkError)?;
        for f in &self.functions {
            b.append_function_direct(FuncInfo {
                name: Cow::Owned(f.name.clone()),
                entry_pc: f.entry_pc,
                arity: f.arity,
                slot_count: f.slot_count,
                labels: f
                    .labels
                    .iter()
                    .map(|(n, pc)| (Cow::Owned(n.clone()), *pc))
                    .collect(),
                param_names: f.param_names.iter().map(|n| Cow::Owned(n.clone())).collect(),
            }).map_err(ProgramLinkError)?;
        }
        // 段 2/3 池直写（合并池已全局重基；append_direct 保留绝对下标，绕过结构去重）。
        if let Some(pool) = self.expr_pool {
            b.append_expr_pool_direct(pool);
        }
        if let Some(pool) = self.stmt_pool {
            b.append_stmt_pool_direct(pool);
        }
        Ok(b)
    }

    /// 写回并收尾成 [`Program`]（`entry_function` 通常为 base 入口 0）。
    pub fn into_program(self, entry_function: u32) -> Result<Program<'static>, ProgramLinkError> {
        let b = self.into_code_builder()?;
        b.build(entry_function).map_err(ProgramLinkError)
    }
}

/// 候选 patch DTO → ir LSC 候选（字段一一对应）。
fn to_ir_candidates(
    cs: &[SymbolCandidate],
) -> Vec<rusera_vm_ir::symbol_catalog::SymbolCandidate> {
    cs.iter()
        .map(|c| rusera_vm_ir::symbol_catalog::SymbolCandidate {
            meta: rusera_vm_ir::symbol_catalog::CatalogFuncMeta {
                index: c.meta.index,
                key: c.meta.key.clone(),
                name: c.meta.name.clone(),
                def_index: c.meta.def_index,
                is_event: c.meta.is_event,
                is_method: c.meta.is_method,
                is_only: c.meta.is_only,
                is_pri: c.meta.is_pri,
                is_later: c.meta.is_later,
                is_single: c.meta.is_single,
            },
            declared_override: c.declared_override,
            owner_package_id: c.owner_package_id.clone(),
            signature_hash: c.signature_hash.clone(),
        })
        .collect()
}

/// 重写一段函数指令切片并把决议错误归一到链接错误。
fn rewrite_slice(
    words: &mut [i32],
    package_id: &str,
    offsets: RewriteOffsets,
    containing_function: i32,
    imports: Option<&dyn ImportTableView>,
    catalog: &dyn SuperCatalog,
    stub_resolver: Option<&dyn Fn(&str) -> Option<i32>>,
) -> Result<(), ProgramLinkError> {
    rewrite_function_words(
        words,
        &RewriteContext {
            package_id,
            offsets,
            containing_function,
            imports,
            catalog,
            stub_resolver,
        },
    )
    .map_err(|e| ProgramLinkError(e.0))?;
    Ok(())
}

/// 哨兵槽位序的外部导入名：注入表条目按 `import_index`（= 哨兵解码 extIdx）排序取名；
/// 无注入表（或空表）时回退 `external_calls` 列表序（manifest / 直接 DTO 已按槽位序）。
fn slot_ordered_external_names(m: &ProgramModuleInput) -> Vec<String> {
    if let Some(t) = &m.import_table {
        if !t.entries.is_empty() {
            let mut slots: Vec<(i32, String)> = t
                .entries
                .iter()
                .map(|e| (e.import_index, e.name.clone()))
                .collect();
            slots.sort_by_key(|(idx, _)| *idx);
            return slots.into_iter().map(|(_, name)| name).collect();
        }
    }
    m.external_calls.clone()
}

fn validate_base(base: &BaseProgramInput) -> Result<(), ProgramLinkError> {
    if base.functions.len() != base.function_count {
        return Err(ProgramLinkError(format!(
            "base 函数记录 {} 条与 function_count={} 不一致",
            base.functions.len(),
            base.function_count
        )));
    }
    if base.candidate_metas.len() != base.function_count {
        return Err(ProgramLinkError(format!(
            "base 候选元数据 {} 条与函数表 {} 条不同长",
            base.candidate_metas.len(),
            base.function_count
        )));
    }
    for (i, m) in base.candidate_metas.iter().enumerate() {
        if m.index != i as i32 {
            return Err(ProgramLinkError(format!(
                "base candidate_metas[{i}].index={} 非稠密 0 基",
                m.index
            )));
        }
    }
    if base.code_words.len() % 4 != 0 {
        return Err(ProgramLinkError(format!(
            "base 代码字 {} 个不是 4 的倍数（指令字对齐）",
            base.code_words.len()
        )));
    }
    // base 是零基线最终形态：不允许 `_CALL` 负哨兵（allow=false），池/跳转同口径判界。
    check_pool_index_bounds(
        &PoolBoundsView {
            code_words: &base.code_words,
            function_count: base.functions.len(),
            constant_count: base.pools.long,
            string_count: base.pools.string,
            expr_count: base.pools.expr,
            statement_count: base.pools.statement,
        },
        false,
    )
    .map_err(|e| ProgramLinkError(e.0))?;
    require_jump_targets(&base.code_words, &base.functions).map_err(|e| ProgramLinkError(e.0))?;
    Ok(())
}

/// 模块级预检（对齐 `ModuleLinker.kt:251-252`）：池面按模块自身计数判界，`_CALL.a` 负哨兵
/// 是未链接形态的合法状态（allow=true）；跳转目标必须落在模块函数区间内。
fn validate_module_bounds(m: &ProgramModuleInput) -> Result<(), ProgramLinkError> {
    check_pool_index_bounds(
        &PoolBoundsView {
            code_words: &m.code_words,
            function_count: m.functions.len(),
            constant_count: m.pools.long,
            string_count: m.pools.string,
            expr_count: m.pools.expr,
            statement_count: m.pools.statement,
        },
        true,
    )
    .map_err(|e| ProgramLinkError(e.0))?;
    require_jump_targets(&m.code_words, &m.functions).map_err(|e| ProgramLinkError(e.0))?;
    Ok(())
}

fn validate_module(m: &ProgramModuleInput) -> Result<(), ProgramLinkError> {
    if let Some(table) = &m.import_table {
        table
            .entries()
            .map_err(|e| ProgramLinkError(format!("模块 [{}] 注入导入表非法：{e}", m.package_id)))?;
    }
    if m.candidate_metas.len() != m.functions.len() {
        return Err(ProgramLinkError(format!(
            "模块 [{}] 候选元数据 {} 条与函数记录 {} 条不同长",
            m.package_id,
            m.candidate_metas.len(),
            m.functions.len()
        )));
    }
    for (i, meta) in m.candidate_metas.iter().enumerate() {
        if meta.index != i as i32 {
            return Err(ProgramLinkError(format!(
                "模块 [{}] candidate_metas[{i}].index={} 非模块内稠密下标",
                m.package_id, meta.index
            )));
        }
    }
    if m.code_words.len() % 4 != 0 {
        return Err(ProgramLinkError(format!(
            "模块 [{}] 代码字 {} 个不是 4 的倍数",
            m.package_id,
            m.code_words.len()
        )));
    }
    let instr_count = (m.code_words.len() / 4) as i32;
    for f in &m.functions {
        if f.entry_pc < 0 || f.entry_pc >= instr_count {
            return Err(ProgramLinkError(format!(
                "模块 [{}] 函数 {} entry_pc={} 越出模块指令窗口 [0,{instr_count})",
                m.package_id, f.name, f.entry_pc
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(i: i32, key: &str) -> CandidateMeta {
        CandidateMeta::new(i, key, key)
    }

    fn base() -> BaseProgramInput {
        BaseProgramInput {
            function_count: 1,
            instruction_count: 1,
            code_words: vec![23, -1, 0, 0],
            functions: vec![LinkedFunctionRecord::new("BASE", 0)],
            pools: PoolCounts::default(),
            candidate_metas: vec![meta(0, "BASEF")],
            constants: vec![],
            strings: vec![],
            expr_pool: None,
            stmt_pool: None,
        }
    }

    fn module(pkg: &str, fn_name: &str, entry: i32, calls: Vec<&str>) -> ProgramModuleInput {
        ProgramModuleInput {
            package_id: pkg.to_string(),
            code_words: vec![23, -1, 0, 0],
            functions: vec![LinkedFunctionRecord::new(fn_name, entry)],
            pools: PoolCounts {
                string: 1,
                ..Default::default()
            },
            candidate_metas: vec![meta(0, fn_name)],
            external_calls: calls.into_iter().map(str::to_string).collect(),
            declared_overrides: vec![],
            signature_hashes: Default::default(),
            descriptor: None,
            import_table: None,
            constants: vec![],
            strings: vec![],
            expr_pool: None,
            stmt_pool: None,
        }
    }

    #[test]
    fn link_merges_and_writes_back_expr_stmt_pools() {
        use rusera_vm_ir::program::{Stmt, StmtBody};
        let mut b = base();
        b.expr_pool = Some(ExprPool {
            strings: vec!["b".to_string()],
            nodes: vec![],
            roots: vec![0],
        });
        b.stmt_pool = Some(StmtPool {
            strings: vec![],
            nodes: vec![],
            stmts: vec![Stmt {
                tag: 1,
                line: 0,
                raw: 0,
                code: 0,
                body: StmtBody::NoFields,
                arg: None,
            }],
        });
        let mut m = module("pkg", "MODF", 0, vec![]);
        m.expr_pool = Some(ExprPool {
            strings: vec!["m".to_string()],
            nodes: vec![],
            roots: vec![0],
        });
        m.stmt_pool = Some(StmtPool {
            strings: vec![],
            nodes: vec![],
            stmts: vec![Stmt {
                tag: 2,
                line: 0,
                raw: 0,
                code: 0,
                body: StmtBody::NoFields,
                arg: None,
            }],
        });

        let img = ProgramModuleLinker::link(b, vec![m], ResolverPolicy::LegacyLastWins).unwrap();
        let ep = img.expr_pool.as_ref().expect("expr 池折叠");
        assert_eq!(ep.roots, vec![0, 0]);
        assert_eq!(ep.strings, vec!["b", "m"]);
        let sp = img.stmt_pool.as_ref().expect("stmt 池折叠");
        assert_eq!(sp.stmts.len(), 2);

        // 写回 CodeBuilder → Program：段 2/3 不再丢。
        let out = img.into_program(0).unwrap();
        assert_eq!(out.exprs.as_ref().unwrap().roots.len(), 2);
        assert_eq!(out.exprs.as_ref().unwrap().strings, vec!["b", "m"]);
        assert_eq!(out.stmts.as_ref().unwrap().stmts.len(), 2);
    }

    #[test]
    fn orders_modules_and_allocates_windows() {
        let img = ProgramModuleLinker::link(
            base(),
            vec![module("z-mod", "Z", 0, vec![]), module("a-mod", "A", 0, vec![])],
            ResolverPolicy::LegacyLastWins,
        )
        .unwrap();
        assert_eq!(img.module_order, vec!["a-mod", "z-mod"]);
        assert_eq!(img.function_starts, vec![1, 2]);
        assert_eq!(img.instruction_bases, vec![1, 2]);
        assert_eq!(img.pool_bases[0].string, 0);
        assert_eq!(img.pool_bases[1].string, 1);
    }

    #[test]
    fn unresolved_import_becomes_stub_and_resolved_does_not() {
        let m = module("mod", "A", 0, vec!["BASEF", "MISSING_X"]);
        // BASEF 由 base 提供（catalog winner=0）；MISSING_X 未解析。
        let img = ProgramModuleLinker::link(base(), vec![m], ResolverPolicy::LegacyLastWins).unwrap();
        assert_eq!(img.stub_count, 1);
        assert_eq!(img.stub_exprs, vec!["MISSING_X"]);
        // 残桩指令字 12 个追加在模块代码之后（base 4 + module 4 + stub 12）。
        assert_eq!(img.code_words.len(), 4 + 4 + STUB_WORDS);
        // 残桩函数入口 = base 指令 1 + 模块指令 1 + 0*3 = 2。
        let stub = img.functions.last().unwrap();
        assert_eq!(stub.entry_pc, 2);
        assert_eq!(
            stub.name,
            format!("{}{}", missing_call_stub::KEY_PREFIX, "MISSING_X")
        );
        // 残桩 _EVAL_STR 的 expr 下标必须真落在写回产物的表达式池内（不能只数代码长度）。
        let out = img.into_program(0).unwrap();
        let exprs = out.exprs.as_ref().expect("未解析导入应写回残桩表达式池");
        assert_eq!(exprs.roots.len(), 1);
        assert_eq!(exprs.roots[0], 0);
        assert!(exprs.roots[0] < exprs.nodes.len() as u32, "stub expr 下标必须在节点池内");
    }

    #[test]
    fn try_super_without_parent_folds_to_nop_in_program_link() {
        let mut m = module("mod", "A", 0, vec![]);
        m.code_words = vec![
            22,
            crate::call_relocation::TRY_CALL_SUPER_SENTINEL,
            9,
            7,
            23,
            -1,
            0,
            0,
        ];
        let img = ProgramModuleLinker::link(base(), vec![m], ResolverPolicy::LegacyLastWins).unwrap();
        assert_eq!(&img.code_words[4..8], &[0, 0, 0, 0]);
        assert_eq!(&img.code_words[8..12], &[23, -1, 0, 0]);
    }

    #[test]
    fn explicit_order_requires_descriptors_fail_closed() {
        let m = module("mod", "A", 0, vec![]);
        let err = ProgramModuleLinker::link_with_order(
            base(),
            vec![m],
            ResolverPolicy::LegacyLastWins,
            Some(&LinkOrder::new(vec!["mod".to_string()])),
        )
        .unwrap_err();
        assert!(err.0.contains("ModuleDescriptor"));
    }

    #[test]
    fn module_function_entry_rebased_by_instruction_offset() {
        let img = ProgramModuleLinker::link(
            base(),
            vec![module("mod", "A", 0, vec![])],
            ResolverPolicy::LegacyLastWins,
        )
        .unwrap();
        // base 1 条指令；模块函数 entry 0 → 绝对 1。
        let rebased = img.functions.iter().find(|f| f.name == "A").unwrap();
        assert_eq!(rebased.entry_pc, 1);
    }

    #[test]
    fn link_rewrites_internal_call_and_pool_slots() {
        let mut b = base();
        b.pools.long = 2; // base 常量池 2 条 → 模块常量槽 base=2
        let mut m = module("mod", "A", 0, vec![]);
        m.code_words = vec![2, 0, 3, 0, 22, 0, 0, 0]; // _SET_INT b=3；_CALL a=0
        m.pools.long = 4; // 模块常量池 4 条（b=3 模块内合法）
        let img = ProgramModuleLinker::link(b, vec![m], ResolverPolicy::LegacyLastWins).unwrap();
        // base 4 字原样；模块 _SET_INT b 3+2=5；_CALL a 0+函数窗 1=1。
        assert_eq!(
            img.code_words,
            vec![23, -1, 0, 0, 2, 0, 5, 0, 22, 1, 0, 0]
        );
    }

    #[test]
    fn link_rewrites_external_missing_call_to_stub_index() {
        use crate::instruction_rewriter::{ImportTableEntry, VecImportTable};
        let mut m = module("mod", "A", 0, vec!["MISSING_X"]);
        m.code_words = vec![22, -1, 0, 0]; // _CALL a=-1 → 外部哨兵 extIdx=0
        m.import_table = Some(VecImportTable {
            entries: vec![ImportTableEntry {
                name: "MISSING_X".to_string(),
                import_index: 0,
                physical_index: -1,
                resolved: false,
            }],
        });
        let img = ProgramModuleLinker::link(base(), vec![m], ResolverPolicy::LegacyLastWins).unwrap();
        assert_eq!(img.stub_count, 1);
        // base 函数 1 + 模块函数 1 → 残桩函数下标 2；模块 _CALL.a 改写为 2。
        assert_eq!(img.code_words[5], 2);
        assert_eq!(
            img.functions.last().unwrap().name,
            format!("{}{}", missing_call_stub::KEY_PREFIX, "MISSING_X")
        );
    }

    #[test]
    fn external_call_to_sibling_module_binds_physical_index() {
        // mod-a 调 HELPER_B（mod-b 提供）：最终 LSC 胜者=2，必须物理绑定而非残桩。
        let mut caller = module("mod-a", "CALLER_A", 0, vec!["HELPER_B"]);
        caller.code_words = vec![22, -1, 0, 0, 23, -1, 0, 0]; // _CALL extIdx0；RET
        let provider = module("mod-b", "HELPER_B", 0, vec![]);
        let img = ProgramModuleLinker::link(
            base(),
            vec![caller, provider],
            ResolverPolicy::LegacyLastWins,
        )
        .unwrap();
        assert_eq!(img.stub_count, 0);
        assert_eq!(img.catalog.winner_index_of("HELPER_B"), 2);
        let helper_abs = img
            .functions
            .iter()
            .position(|f| f.name == "HELPER_B")
            .expect("HELPER_B 函数记录") as i32;
        let call = img
            .code_words
            .chunks_exact(4)
            .find(|w| w[0] == 22)
            .expect("存在 _CALL");
        assert_eq!(call[1], helper_abs); // 物理调用，不是残桩下标
    }

    #[test]
    fn linked_image_writes_back_to_program() {
        let mut b = base();
        b.constants = vec![10, 20];
        b.strings = vec!["S".to_string()];
        let mut m = module("mod", "A", 0, vec![]);
        m.constants = vec![30];
        m.strings = vec!["T".to_string()];
        m.pools.long = 1; // _SET_INT b=0 引用模块常量池第 0 条
        m.code_words = vec![2, 0, 0, 0, 23, -1, 0, 0]; // _SET_INT b=0；RET
        let img = ProgramModuleLinker::link(b, vec![m], ResolverPolicy::LegacyLastWins).unwrap();
        let prog = img.into_program(0).unwrap();
        assert_eq!(prog.constants, vec![10, 20, 30]);
        assert_eq!(
            prog.strings.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            vec!["S", "T"]
        );
        assert_eq!(prog.functions.len(), 2);
        assert_eq!(prog.code.len(), 3); // base 1 + module 2
    }

    #[test]
    fn link_rejects_module_pool_oob_and_jump_oob() {
        // 池下标越界：_SET_INT(2) b=9，模块常量池仅 1 条。
        let mut bad_pool = module("mod", "A", 0, vec![]);
        bad_pool.code_words = vec![2, 0, 9, 0];
        bad_pool.pools.long = 1;
        let err = ProgramModuleLinker::link(base(), vec![bad_pool], ResolverPolicy::LegacyLastWins)
            .unwrap_err();
        assert!(err.0.contains("越界"), "{}", err.0);

        // 跳转目标越出函数区间：_JUMP(19) a=100 → 目标 101，函数区间 [0,1)。
        let mut bad_jump = module("mod", "A", 0, vec![]);
        bad_jump.code_words = vec![19, 100, 0, 0];
        let err = ProgramModuleLinker::link(base(), vec![bad_jump], ResolverPolicy::LegacyLastWins)
            .unwrap_err();
        assert!(err.0.contains("跳转目标"), "{}", err.0);
    }
}
